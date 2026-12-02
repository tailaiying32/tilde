//! Git diffs, per-turn working-tree snapshots, and safe live-file editing for
//! the Changes panel view. Plain git runs as a program; no AI is involved.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::gitops;
use crate::worktree::{git, git_cmd, resolve};

/// Git's well-known empty tree hash, used when a repo has no commits yet.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// Files over these limits start collapsed until the user asks to expand them.
const LARGE_LINES: u32 = 1_500;
const LARGE_BYTES: u64 = 150_000;
const LOCKFILE_LINES: u32 = 300;
/// Total changed lines eagerly returned in a multi-file diff before remaining files defer until scrolled into view.
const MAX_EAGER_LINES: u32 = 4_000;
/// Line/patch limits in multi-file diffs so minified or huge generated blobs never freeze the UI.
const MAX_LINE_BYTES: usize = 4_000;
const MAX_FILE_PATCH_BYTES: usize = 200_000;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DiffScope {
    Uncommitted,
    Branch,
    Turn { before_tree: String, after_tree: String },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TurnStats {
    pub files: u32,
    pub added: u32,
    pub removed: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DiffResult {
    pub scope: String,
    pub base_label: Option<String>,
    pub editable: bool,
    pub files: Vec<DiffFile>,
    pub total_added: u32,
    pub total_removed: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DiffFile {
    pub path: String,
    pub old_path: Option<String>,
    pub status: String,
    pub binary: bool,
    pub large: bool,
    #[serde(default)]
    pub deferred: bool,
    pub added: u32,
    pub removed: u32,
    pub hunks: Vec<DiffHunk>,
    pub file_mtime_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DiffHunk {
    pub header: String,
    pub old_start: u32,
    pub old_count: u32,
    pub new_start: u32,
    pub new_count: u32,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DiffLine {
    pub kind: String,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LineMark {
    pub line: u32,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RepoFile {
    pub path: String,
    pub text: String,
    pub mtime_ms: Option<u64>,
    pub changed_lines: Vec<LineMark>,
}

fn git_raw<I, S>(dir: &Path, args: I) -> Result<String, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = git_cmd(dir);
    cmd.args(args);
    let out = cmd.output().map_err(|e| format!("Could not run git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!("git: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// Top folder of the worktree or repo containing `dir`.
pub fn repo_top(dir: &Path) -> Result<PathBuf, String> {
    let top = git(dir, ["rev-parse", "--show-toplevel"])?;
    if top.is_empty() {
        return Err("Not inside a git repository".into());
    }
    Ok(PathBuf::from(top))
}

/// Hidden ref anchoring all turn snapshots for a chat so git gc keeps them.
fn turn_ref(chat_id: &str) -> String {
    format!("refs/tilde/turns/{chat_id}")
}

/// Captures the working folder (tracked + untracked, respecting `.gitignore`)
/// as a git tree object using a temporary index. Never modifies the repo's
/// real staging area, HEAD, or git status.
pub fn snapshot_tree(dir: &Path) -> Result<String, String> {
    let top = repo_top(dir)?;
    let git_dir = PathBuf::from(git(&top, ["rev-parse", "--absolute-git-dir"])?);
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let index = git_dir.join(format!("tilde-snap-{}-{seq}", std::process::id()));
    struct Remove<'a>(&'a Path);
    impl Drop for Remove<'_> {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.0);
        }
    }
    let _cleanup = Remove(&index);

    let with_index = |args: &[&str]| -> Result<String, String> {
        let mut cmd = git_cmd(&top);
        cmd.env("GIT_INDEX_FILE", &index).args(args);
        let out = cmd.output().map_err(|e| format!("Could not run git: {e}"))?;
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).trim_end_matches(['\n', '\r']).to_string())
        } else {
            Err(format!("git: {}", String::from_utf8_lossy(&out.stderr).trim()))
        }
    };

    if resolve(&top, "HEAD").is_some() {
        with_index(&["read-tree", "HEAD"])?;
    }
    with_index(&["add", "-A"])?;
    with_index(&["write-tree"])
}

/// Anchors `before_tree` and `after_tree` under the chat's single hidden ref
/// `refs/tilde/turns/<chat_id>` so git gc never prunes them while the chat lives.
pub fn anchor_turn(dir: &Path, chat_id: &str, before_tree: &str, after_tree: &str) -> Result<(), String> {
    let top = repo_top(dir)?;
    let name = turn_ref(chat_id);
    let mut parent = resolve(&top, &name);

    for (label, tree) in [("before", before_tree), ("after", after_tree)] {
        let mut args: Vec<&str> = vec![
            "-c",
            "user.name=Tilde",
            "-c",
            "user.email=tilde@localhost",
            "commit-tree",
            tree,
        ];
        if let Some(p) = parent.as_deref() {
            args.push("-p");
            args.push(p);
        }
        let msg = format!("Tilde turn snapshot ({label})");
        args.push("-m");
        args.push(&msg);
        let commit = git(&top, &args)?;
        parent = Some(commit);
    }

    if let Some(tip) = parent {
        git(&top, ["update-ref", &name, &tip])?;
    }
    Ok(())
}

/// Drops a chat's hidden turn-snapshot ref so git gc can reclaim its objects.
pub fn drop_turn_refs(repo_root: &Path, chat_id: &str) {
    let _ = git(repo_root, ["update-ref", "-d", &turn_ref(chat_id)]);
}

/// Summarizes file/line counts between two tree hashes.
pub fn turn_summary(dir: &Path, before_tree: &str, after_tree: &str) -> Result<TurnStats, String> {
    if before_tree == after_tree {
        return Ok(TurnStats { files: 0, added: 0, removed: 0 });
    }
    let top = repo_top(dir)?;
    let raw = git_raw(&top, ["-c", "core.quotePath=false", "diff", "--numstat", "-M", "-z", before_tree, after_tree])?;
    let stats = parse_numstat_z(&raw);
    let mut added = 0u32;
    let mut removed = 0u32;
    for entry in stats.values() {
        added = added.saturating_add(entry.added);
        removed = removed.saturating_add(entry.removed);
    }
    Ok(TurnStats {
        files: stats.len() as u32,
        added,
        removed,
    })
}

fn tree_exists(dir: &Path, hash: &str) -> bool {
    !hash.is_empty()
        && hash.chars().all(|c| c.is_ascii_hexdigit())
        && git(dir, ["cat-file", "-e", &format!("{hash}^{{tree}}")]).is_ok()
}

fn is_lockfile(path: &str) -> bool {
    let name = Path::new(path).file_name().and_then(|s| s.to_str()).unwrap_or("");
    matches!(
        name,
        "package-lock.json"
            | "yarn.lock"
            | "pnpm-lock.yaml"
            | "Cargo.lock"
            | "Gemfile.lock"
            | "poetry.lock"
            | "uv.lock"
            | "composer.lock"
            | "bun.lock"
            | "bun.lockb"
    )
}

fn file_mtime_ms(path: &Path) -> Option<u64> {
    std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as u64)
}

fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// Resolves the `(from_tree, to_tree, scope_label, base_label, editable)` tuple
/// for a given `DiffScope`.
fn resolve_scope(
    top: &Path,
    base_hint: Option<&str>,
    scope: &DiffScope,
) -> Result<(String, String, &'static str, Option<String>, bool), String> {
    match scope {
        DiffScope::Uncommitted => {
            let from = resolve(top, "HEAD^{tree}").unwrap_or_else(|| EMPTY_TREE.to_string());
            let to = snapshot_tree(top)?;
            Ok((from, to, "uncommitted", None, true))
        }
        DiffScope::Branch => {
            let base = gitops::base_of(top, base_hint);
            let from = if let Some(b) = &base {
                let target = if resolve(top, &format!("refs/remotes/origin/{b}")).is_some() {
                    format!("origin/{b}")
                } else {
                    b.clone()
                };
                if resolve(top, "HEAD").is_some() {
                    git(top, ["merge-base", &target, "HEAD"])
                        .ok()
                        .and_then(|c| resolve(top, &format!("{c}^{{tree}}")))
                        .or_else(|| resolve(top, &format!("{target}^{{tree}}")))
                        .unwrap_or_else(|| EMPTY_TREE.to_string())
                } else {
                    EMPTY_TREE.to_string()
                }
            } else {
                resolve(top, "HEAD^{tree}").unwrap_or_else(|| EMPTY_TREE.to_string())
            };
            let to = snapshot_tree(top)?;
            Ok((from, to, "branch", base, true))
        }
        DiffScope::Turn { before_tree, after_tree } => {
            if !tree_exists(top, before_tree) || !tree_exists(top, after_tree) {
                return Err("Turn snapshot is no longer available".into());
            }
            let editable = snapshot_tree(top).ok().as_deref() == Some(after_tree.as_str());
            Ok((before_tree.clone(), after_tree.clone(), "turn", None, editable))
        }
    }
}

/// Computes the diff for `scope`. When `single_file` is `Some(path)`, computes
/// hunks for that single path even if it would normally be marked `large`.
/// `whole_file` shows every line of the files around their changes, not just
/// the three lines either side.
pub fn compute_diff(
    dir: &Path,
    base_hint: Option<&str>,
    scope: &DiffScope,
    single_file: Option<&str>,
    whole_file: bool,
) -> Result<DiffResult, String> {
    let top = repo_top(dir)?;
    let (from, to, scope_label, base_label, editable) = resolve_scope(&top, base_hint, scope)?;

    if from == to {
        return Ok(DiffResult {
            scope: scope_label.into(),
            base_label,
            editable,
            files: Vec::new(),
            total_added: 0,
            total_removed: 0,
        });
    }

    let status_raw = git_raw(
        &top,
        ["-c", "core.quotePath=false", "diff", "--name-status", "-M", "-z", &from, &to],
    )?;
    let entries = parse_name_status_z(&status_raw);
    let numstat_raw = git_raw(
        &top,
        ["-c", "core.quotePath=false", "diff", "--numstat", "-M", "-z", &from, &to],
    )?;
    let stats = parse_numstat_z(&numstat_raw);

    let mut files: Vec<DiffFile> = Vec::with_capacity(entries.len());
    let mut paths_to_diff: Vec<String> = Vec::new();
    let mut total_added = 0u32;
    let mut total_removed = 0u32;
    let mut eager_lines = 0u32;

    for entry in entries {
        if let Some(only) = single_file {
            if entry.path != only {
                continue;
            }
        }
        let stat = stats.get(&entry.path).cloned().unwrap_or_default();
        total_added = total_added.saturating_add(stat.added);
        total_removed = total_removed.saturating_add(stat.removed);

        let disk_path = top.join(&entry.path);
        let mtime = if entry.status != "deleted" { file_mtime_ms(&disk_path) } else { None };
        let changed_lines = stat.added.saturating_add(stat.removed);
        let is_large = if single_file.is_some() {
            false
        } else {
            changed_lines > LARGE_LINES
                || (is_lockfile(&entry.path) && changed_lines > LOCKFILE_LINES)
                || (entry.status != "deleted" && !stat.binary && file_size(&disk_path) > LARGE_BYTES)
        };
        let is_deferred = if single_file.is_none() && !stat.binary && !is_large {
            let cost = changed_lines.max(1);
            if eager_lines > 0 && eager_lines.saturating_add(cost) > MAX_EAGER_LINES {
                true
            } else {
                eager_lines = eager_lines.saturating_add(cost);
                false
            }
        } else {
            false
        };

        if !stat.binary && !is_large && !is_deferred {
            if let Some(old) = &entry.old_path {
                paths_to_diff.push(old.clone());
            }
            paths_to_diff.push(entry.path.clone());
        }

        files.push(DiffFile {
            path: entry.path,
            old_path: entry.old_path,
            status: entry.status,
            binary: stat.binary,
            large: is_large,
            deferred: is_deferred,
            added: stat.added,
            removed: stat.removed,
            hunks: Vec::new(),
            file_mtime_ms: mtime,
        });
    }

    if !paths_to_diff.is_empty() {
        let mut args: Vec<String> = vec![
            "-c".into(),
            "core.quotePath=false".into(),
            "diff".into(),
            "--no-color".into(),
            "--no-ext-diff".into(),
            "-M".into(),
            if whole_file { "-U1000000".into() } else { "-U3".into() },
            from,
            to,
            "--".into(),
        ];
        // Deduplicate while preserving order
        let mut seen = HashSet::new();
        for p in paths_to_diff {
            if seen.insert(p.clone()) {
                args.push(p);
            }
        }
        let patch = git_raw(&top, &args)?;
        let mut parsed = parse_unified_diff(&patch);
        for file in &mut files {
            if let Some(p) = parsed.remove(&file.path) {
                if p.binary {
                    file.binary = true;
                    file.hunks.clear();
                } else if single_file.is_none() && exceeds_patch_limits(&p.hunks) {
                    file.large = true;
                    file.hunks.clear();
                } else {
                    file.hunks = p.hunks;
                }
            }
        }
    }

    Ok(DiffResult {
        scope: scope_label.into(),
        base_label,
        editable,
        files,
        total_added,
        total_removed,
    })
}

fn exceeds_patch_limits(hunks: &[DiffHunk]) -> bool {
    let mut total_bytes = 0usize;
    for h in hunks {
        for l in &h.lines {
            if l.text.len() > MAX_LINE_BYTES {
                return true;
            }
            total_bytes = total_bytes.saturating_add(l.text.len());
            if total_bytes > MAX_FILE_PATCH_BYTES {
                return true;
            }
        }
    }
    false
}

/// Validates that `rel_path` stays strictly inside `top`, returning the safe path.
fn safe_repo_path(top: &Path, rel_path: &str) -> Result<PathBuf, String> {
    let rel = Path::new(rel_path);
    if rel.is_absolute() || rel_path.is_empty() {
        return Err("Invalid file path".into());
    }
    for comp in rel.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            _ => return Err("Path escapes repository".into()),
        }
    }
    let root = top.canonicalize().map_err(|e| format!("Repository unavailable: {e}"))?;
    let target = root.join(rel);
    // Check canonical target (or its parent for newly created paths) stays inside root.
    let check = if target.exists() {
        target.canonicalize().map_err(|e| format!("Could not resolve path: {e}"))?
    } else {
        let parent = target.parent().ok_or("Invalid path")?;
        parent.canonicalize().map_err(|e| format!("Could not resolve parent: {e}"))?
    };
    if !check.starts_with(&root) {
        return Err("Path escapes repository".into());
    }
    Ok(target)
}

/// Reads a live file in the repo along with which lines are added/modified in `scope`.
pub fn read_repo_file(
    dir: &Path,
    base_hint: Option<&str>,
    rel_path: &str,
    scope: &DiffScope,
) -> Result<RepoFile, String> {
    let top = repo_top(dir)?;
    let full = safe_repo_path(&top, rel_path)?;
    let bytes = std::fs::read(&full).map_err(|e| format!("Could not read {rel_path}: {e}"))?;
    if bytes.contains(&0) {
        return Err("Binary files cannot be edited here".into());
    }
    let text = String::from_utf8(bytes).map_err(|_| "File is not valid UTF-8".to_string())?;
    let mtime_ms = file_mtime_ms(&full);

    let changed_lines = match resolve_scope(&top, base_hint, scope) {
        Ok((from, to, _, _, _)) if from != to => {
            let patch = git_raw(
                &top,
                ["-c", "core.quotePath=false", "diff", "--no-color", "--no-ext-diff", "-U0", &from, &to, "--", rel_path],
            )
            .unwrap_or_default();
            parse_changed_line_marks(&patch)
        }
        _ => Vec::new(),
    };

    Ok(RepoFile {
        path: rel_path.to_string(),
        text,
        mtime_ms,
        changed_lines,
    })
}

fn check_mtime(path: &Path, expected_mtime_ms: Option<u64>) -> Result<(), String> {
    if let (Some(expected), Some(actual)) = (expected_mtime_ms, file_mtime_ms(path)) {
        if expected != actual {
            return Err("File changed on disk since it was opened; refresh before saving.".into());
        }
    }
    Ok(())
}

fn write_atomic(path: &Path, content: &str) -> Result<u64, String> {
    let parent = path.parent().ok_or("Invalid file path")?;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".tilde-edit-{}-{seq}.tmp", std::process::id()));
    std::fs::write(&tmp, content.as_bytes()).map_err(|e| format!("Could not write file: {e}"))?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Could not save file: {e}"));
    }
    Ok(file_mtime_ms(path).unwrap_or(0))
}

/// Writes the full contents of a live file inside the repo.
pub fn write_repo_file(
    dir: &Path,
    rel_path: &str,
    text: &str,
    expected_mtime_ms: Option<u64>,
) -> Result<u64, String> {
    let top = repo_top(dir)?;
    let full = safe_repo_path(&top, rel_path)?;
    check_mtime(&full, expected_mtime_ms)?;
    // Preserve CRLF if the existing file used CRLF.
    let use_crlf = std::fs::read(&full)
        .ok()
        .is_some_and(|b| b.windows(2).any(|w| w == b"\r\n"));
    let out = if use_crlf {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        text.to_string()
    };
    write_atomic(&full, &out)
}

/// Replaces 1-based lines `new_start .. new_start + old_line_count` in a live
/// file with `replacement_lines`, preserving line endings and trailing newline.
pub fn patch_repo_hunk(
    dir: &Path,
    rel_path: &str,
    new_start: u32,
    old_line_count: u32,
    replacement_lines: &[String],
    expected_mtime_ms: Option<u64>,
) -> Result<u64, String> {
    let top = repo_top(dir)?;
    let full = safe_repo_path(&top, rel_path)?;
    check_mtime(&full, expected_mtime_ms)?;

    let raw = std::fs::read_to_string(&full).map_err(|e| format!("Could not read {rel_path}: {e}"))?;
    let use_crlf = raw.contains("\r\n");
    let had_trailing_nl = raw.ends_with('\n');
    let normalized = raw.replace("\r\n", "\n");

    let mut lines: Vec<String> = if normalized.is_empty() {
        Vec::new()
    } else {
        let trimmed = normalized.strip_suffix('\n').unwrap_or(&normalized);
        trimmed.split('\n').map(str::to_string).collect()
    };

    let start_idx = if new_start == 0 {
        0
    } else {
        (new_start - 1) as usize
    };
    let end_idx = start_idx.saturating_add(old_line_count as usize);
    if start_idx > lines.len() || end_idx > lines.len() {
        return Err("Hunk range no longer matches the file on disk; refresh before saving.".into());
    }

    lines.splice(start_idx..end_idx, replacement_lines.iter().cloned());

    let sep = if use_crlf { "\r\n" } else { "\n" };
    let mut joined = lines.join(sep);
    if !lines.is_empty() && (had_trailing_nl || normalized.is_empty()) {
        joined.push_str(sep);
    }
    write_atomic(&full, &joined)
}

// ---- Parsers for git diff outputs ----

#[derive(Debug, Clone)]
struct StatusEntry {
    path: String,
    old_path: Option<String>,
    status: String,
}

fn parse_name_status_z(raw: &str) -> Vec<StatusEntry> {
    let parts: Vec<&str> = raw.split('\0').collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < parts.len() {
        let code = parts[i];
        if code.is_empty() {
            i += 1;
            continue;
        }
        let kind = code.as_bytes()[0] as char;
        match kind {
            'R' | 'C' => {
                if i + 2 < parts.len() {
                    out.push(StatusEntry {
                        old_path: Some(parts[i + 1].to_string()),
                        path: parts[i + 2].to_string(),
                        status: "renamed".into(),
                    });
                    i += 3;
                } else {
                    break;
                }
            }
            'A' | 'M' | 'D' | 'T' | 'U' => {
                if i + 1 < parts.len() {
                    let status = match kind {
                        'A' => "added",
                        'D' => "deleted",
                        _ => "modified",
                    };
                    out.push(StatusEntry {
                        path: parts[i + 1].to_string(),
                        old_path: None,
                        status: status.into(),
                    });
                    i += 2;
                } else {
                    break;
                }
            }
            _ => {
                i += 1;
            }
        }
    }
    out
}

#[derive(Debug, Clone, Default)]
struct NumstatEntry {
    added: u32,
    removed: u32,
    binary: bool,
}

fn parse_numstat_z(raw: &str) -> HashMap<String, NumstatEntry> {
    let parts: Vec<&str> = raw.split('\0').collect();
    let mut out = HashMap::new();
    let mut i = 0;
    while i < parts.len() {
        let rec = parts[i];
        if rec.is_empty() {
            i += 1;
            continue;
        }
        let mut fields = rec.splitn(3, '\t');
        let Some(add_s) = fields.next() else {
            i += 1;
            continue;
        };
        let Some(del_s) = fields.next() else {
            i += 1;
            continue;
        };
        let Some(rest) = fields.next() else {
            i += 1;
            continue;
        };
        let entry = if add_s == "-" || del_s == "-" {
            NumstatEntry { added: 0, removed: 0, binary: true }
        } else {
            NumstatEntry {
                added: add_s.parse().unwrap_or(0),
                removed: del_s.parse().unwrap_or(0),
                binary: false,
            }
        };
        if rest.is_empty() {
            // Rename format in `diff --numstat -z`: "<add>\t<del>\t\0<old>\0<new>\0"
            if i + 2 < parts.len() {
                let new_path = parts[i + 2].to_string();
                out.insert(new_path, entry);
                i += 3;
            } else {
                break;
            }
        } else {
            out.insert(rest.to_string(), entry);
            i += 1;
        }
    }
    out
}

#[derive(Default)]
struct ParsedFilePatch {
    binary: bool,
    hunks: Vec<DiffHunk>,
}

fn parse_hunk_range(part: &str) -> (u32, u32) {
    let clean = part.trim_start_matches(['-', '+']);
    if let Some((start, count)) = clean.split_once(',') {
        (start.parse().unwrap_or(0), count.parse().unwrap_or(0))
    } else {
        (clean.parse().unwrap_or(0), 1)
    }
}

fn parse_hunk_header(line: &str) -> Option<(u32, u32, u32, u32)> {
    let rest = line.strip_prefix("@@ ")?;
    let (ranges, _) = rest.split_once(" @@")?;
    let mut parts = ranges.split_whitespace();
    let old_part = parts.next()?;
    let new_part = parts.next()?;
    let (old_start, old_count) = parse_hunk_range(old_part);
    let (new_start, new_count) = parse_hunk_range(new_part);
    Some((old_start, old_count, new_start, new_count))
}

fn parse_unified_diff(patch: &str) -> HashMap<String, ParsedFilePatch> {
    let mut out: HashMap<String, ParsedFilePatch> = HashMap::new();
    let mut current_path: Option<String> = None;
    let mut current_patch = ParsedFilePatch::default();
    let mut old_ln = 0u32;
    let mut new_ln = 0u32;
    let mut in_hunk = false;

    let flush = |out: &mut HashMap<String, ParsedFilePatch>,
                 path: &mut Option<String>,
                 patch_data: &mut ParsedFilePatch| {
        if let Some(p) = path.take() {
            out.insert(p, std::mem::take(patch_data));
        }
    };

    for raw_line in patch.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(rest) = line.strip_prefix("diff --git ") {
            flush(&mut out, &mut current_path, &mut current_patch);
            in_hunk = false;
            // Fallback path from `a/... b/...` before `+++ b/...` or `rename to ...` arrives.
            if let Some((_, b_part)) = rest.split_once(" b/") {
                current_path = Some(b_part.to_string());
            }
            continue;
        }
        if let Some(to) = line.strip_prefix("rename to ") {
            current_path = Some(to.to_string());
            continue;
        }
        if let Some(p) = line.strip_prefix("+++ b/") {
            current_path = Some(p.to_string());
            continue;
        }
        if line == "+++ /dev/null" {
            // Deleted file: keep path from `--- a/...` or `diff --git`
            continue;
        }
        if let Some(p) = line.strip_prefix("--- a/") {
            if current_path.is_none() {
                current_path = Some(p.to_string());
            }
            continue;
        }
        if line.starts_with("Binary files ") || line == "GIT binary patch" {
            current_patch.binary = true;
            in_hunk = false;
            continue;
        }
        if line.starts_with("@@ ") {
            if let Some((os, oc, ns, nc)) = parse_hunk_header(line) {
                old_ln = os;
                new_ln = ns;
                in_hunk = true;
                current_patch.hunks.push(DiffHunk {
                    header: line.to_string(),
                    old_start: os,
                    old_count: oc,
                    new_start: ns,
                    new_count: nc,
                    lines: Vec::new(),
                });
            }
            continue;
        }
        if !in_hunk {
            continue;
        }
        if line.starts_with("\\ No newline at end of file") {
            continue;
        }
        let Some(hunk) = current_patch.hunks.last_mut() else {
            continue;
        };
        if let Some(text) = line.strip_prefix('+') {
            hunk.lines.push(DiffLine {
                kind: "add".into(),
                old_line: None,
                new_line: Some(new_ln),
                text: text.to_string(),
            });
            new_ln += 1;
        } else if let Some(text) = line.strip_prefix('-') {
            hunk.lines.push(DiffLine {
                kind: "del".into(),
                old_line: Some(old_ln),
                new_line: None,
                text: text.to_string(),
            });
            old_ln += 1;
        } else if let Some(text) = line.strip_prefix(' ') {
            hunk.lines.push(DiffLine {
                kind: "context".into(),
                old_line: Some(old_ln),
                new_line: Some(new_ln),
                text: text.to_string(),
            });
            old_ln += 1;
            new_ln += 1;
        }
    }
    flush(&mut out, &mut current_path, &mut current_patch);
    out
}

fn parse_changed_line_marks(patch: &str) -> Vec<LineMark> {
    let mut marks = Vec::new();
    for line in patch.lines() {
        if let Some((_, old_count, new_start, new_count)) = parse_hunk_header(line) {
            if new_count == 0 {
                continue;
            }
            let kind = if old_count == 0 { "add" } else { "mod" };
            for ln in new_start..new_start + new_count {
                marks.push(LineMark {
                    line: ln,
                    kind: kind.into(),
                });
            }
        }
    }
    marks
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Repo {
        root: PathBuf,
    }

    impl Repo {
        fn new(name: &str) -> Self {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!("tilde-diff-{name}-{}-{seq}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            git(&root, ["init", "-b", "main"]).unwrap();
            git(&root, ["config", "user.name", "Test"]).unwrap();
            git(&root, ["config", "user.email", "test@example.com"]).unwrap();
            std::fs::write(root.join("a.txt"), "one\ntwo\nthree\nfour\nfive\n").unwrap();
            git(&root, ["add", "-A"]).unwrap();
            git(&root, ["commit", "-m", "initial"]).unwrap();
            Self { root }
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn uncommitted_includes_modified_and_untracked_without_touching_index() {
        let repo = Repo::new("uncommitted");
        std::fs::write(repo.root.join("a.txt"), "one\nTWO\nthree\nfour\nfive\n").unwrap();
        std::fs::write(repo.root.join("new.txt"), "hello\nworld\n").unwrap();

        let diff = compute_diff(&repo.root, Some("main"), &DiffScope::Uncommitted, None, false).unwrap();
        assert_eq!(diff.scope, "uncommitted");
        assert!(diff.editable);
        assert_eq!(diff.files.len(), 2);

        let a = diff.files.iter().find(|f| f.path == "a.txt").unwrap();
        assert_eq!(a.status, "modified");
        assert_eq!(a.added, 1);
        assert_eq!(a.removed, 1);
        assert_eq!(a.hunks.len(), 1);
        assert!(a.hunks[0].lines.iter().any(|l| l.kind == "add" && l.text == "TWO" && l.new_line == Some(2)));
        assert!(a.hunks[0].lines.iter().any(|l| l.kind == "del" && l.text == "two" && l.old_line == Some(2)));

        let new_f = diff.files.iter().find(|f| f.path == "new.txt").unwrap();
        assert_eq!(new_f.status, "added");
        assert_eq!(new_f.added, 2);

        // Real index must still have new.txt untracked ("??").
        let status = git(&repo.root, ["status", "--porcelain"]).unwrap();
        assert!(status.contains("?? new.txt"), "expected untracked file in real index, got: {status}");
    }

    #[test]
    fn branch_diff_includes_committed_and_uncommitted_changes() {
        let repo = Repo::new("branch");
        git(&repo.root, ["checkout", "-b", "feat"]).unwrap();
        std::fs::write(repo.root.join("a.txt"), "one\nTWO\nthree\nfour\nfive\n").unwrap();
        git(&repo.root, ["add", "-A"]).unwrap();
        git(&repo.root, ["commit", "-m", "feat commit"]).unwrap();
        std::fs::write(repo.root.join("b.txt"), "extra\n").unwrap();

        let diff = compute_diff(&repo.root, Some("main"), &DiffScope::Branch, None, false).unwrap();
        assert_eq!(diff.base_label.as_deref(), Some("main"));
        assert_eq!(diff.files.len(), 2);
        assert!(diff.files.iter().any(|f| f.path == "a.txt"));
        assert!(diff.files.iter().any(|f| f.path == "b.txt" && f.status == "added"));
    }

    #[test]
    fn turn_snapshots_anchor_diff_and_cleanup() {
        let repo = Repo::new("turn");
        let before = snapshot_tree(&repo.root).unwrap();
        std::fs::write(repo.root.join("a.txt"), "one\ntwo\nTHREE\nfour\nfive\n").unwrap();
        let after = snapshot_tree(&repo.root).unwrap();
        anchor_turn(&repo.root, "chat-1", &before, &after).unwrap();

        assert!(resolve(&repo.root, &turn_ref("chat-1")).is_some());
        let stats = turn_summary(&repo.root, &before, &after).unwrap();
        assert_eq!(stats, TurnStats { files: 1, added: 1, removed: 1 });

        let live_turn = compute_diff(
            &repo.root,
            Some("main"),
            &DiffScope::Turn { before_tree: before.clone(), after_tree: after.clone() },
            None,
            false,
        )
        .unwrap();
        assert!(live_turn.editable);
        assert_eq!(live_turn.files.len(), 1);

        // Once disk moves on, the historical turn becomes read-only.
        std::fs::write(repo.root.join("a.txt"), "one\ntwo\nTHREE\nFOUR\nfive\n").unwrap();
        let old_turn = compute_diff(
            &repo.root,
            Some("main"),
            &DiffScope::Turn { before_tree: before, after_tree: after },
            None,
            false,
        )
        .unwrap();
        assert!(!old_turn.editable);

        drop_turn_refs(&repo.root, "chat-1");
        assert!(resolve(&repo.root, &turn_ref("chat-1")).is_none());
    }

    #[test]
    fn handles_renames_and_binary_files() {
        let repo = Repo::new("rename-bin");
        std::fs::rename(repo.root.join("a.txt"), repo.root.join("renamed.txt")).unwrap();
        std::fs::write(repo.root.join("img.bin"), [0u8, 159, 146, 150, 0, 1, 2]).unwrap();

        let diff = compute_diff(&repo.root, Some("main"), &DiffScope::Uncommitted, None, false).unwrap();
        let ren = diff.files.iter().find(|f| f.path == "renamed.txt").unwrap();
        assert_eq!(ren.status, "renamed");
        assert_eq!(ren.old_path.as_deref(), Some("a.txt"));

        let bin = diff.files.iter().find(|f| f.path == "img.bin").unwrap();
        assert!(bin.binary);
        assert!(bin.hunks.is_empty());
    }

    #[test]
    fn patch_hunk_and_write_file_enforce_mtime_and_containment() {
        let repo = Repo::new("edit");
        let file = read_repo_file(&repo.root, Some("main"), "a.txt", &DiffScope::Uncommitted).unwrap();
        let mtime = file.mtime_ms;

        // Replace lines 2..4 ("two", "three") with "TWO", "THREE", "EXTRA"
        let new_mtime = patch_repo_hunk(
            &repo.root,
            "a.txt",
            2,
            2,
            &["TWO".into(), "THREE".into(), "EXTRA".into()],
            mtime,
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(repo.root.join("a.txt")).unwrap(),
            "one\nTWO\nTHREE\nEXTRA\nfour\nfive\n"
        );

        // Stale mtime is rejected
        let stale = write_repo_file(&repo.root, "a.txt", "overwrite\n", Some(1));
        assert!(stale.is_err());

        // Path traversal is rejected
        let escape = write_repo_file(&repo.root, "../outside.txt", "bad\n", None);
        assert!(escape.is_err());

        // Fresh mtime succeeds
        write_repo_file(&repo.root, "a.txt", "fresh\n", Some(new_mtime)).unwrap();
        assert_eq!(std::fs::read_to_string(repo.root.join("a.txt")).unwrap(), "fresh\n");
    }

    #[test]
    fn marks_one_line_minified_files_large_and_defers_overflow_files() {
        let repo = Repo::new("large-deferred");
        // Single-line 200KB minified bundle must be caught as large even with only 1 changed line.
        let minified = format!("var a='{}';\n", "x".repeat(200_000));
        std::fs::write(repo.root.join("bundle.min.js"), minified).unwrap();

        // Four 1,200-line files: each under LARGE_LINES (1,500), but together over MAX_EAGER_LINES (4,000).
        let chunk: String = (0..1_200).map(|i| format!("line {i}\n")).collect();
        for name in ["f1.txt", "f2.txt", "f3.txt", "f4.txt"] {
            std::fs::write(repo.root.join(name), &chunk).unwrap();
        }

        let diff = compute_diff(&repo.root, Some("main"), &DiffScope::Uncommitted, None, false).unwrap();
        let min = diff.files.iter().find(|f| f.path == "bundle.min.js").unwrap();
        assert!(min.large && min.hunks.is_empty());

        let f1 = diff.files.iter().find(|f| f.path == "f1.txt").unwrap();
        let f4 = diff.files.iter().find(|f| f.path == "f4.txt").unwrap();
        assert!(!f1.deferred && !f1.hunks.is_empty());
        assert!(f4.deferred && f4.hunks.is_empty());

        // Single-file demand loads both large and deferred files cleanly.
        let single_min = compute_diff(&repo.root, Some("main"), &DiffScope::Uncommitted, Some("bundle.min.js"), false).unwrap();
        assert!(!single_min.files[0].large && !single_min.files[0].hunks.is_empty());
        let single_f4 = compute_diff(&repo.root, Some("main"), &DiffScope::Uncommitted, Some("f4.txt"), false).unwrap();
        assert!(!single_f4.files[0].deferred && !single_f4.files[0].hunks.is_empty());
    }
}
