//! Git worktrees for chats: make one, put it away (the folder goes, uncommitted
//! edits are kept in a hidden ref), bring it back, and tell when its branch is
//! merged. Everything here is plain git run as a program; no AI is involved.
//! See PLAN.md, "Worktrees".

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::locate;

/// A chat's worktree, as saved with the chat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Worktree {
    /// The main repo's top folder.
    pub repo_root: PathBuf,
    /// The chat's folder inside the repo ("" when it is the top folder).
    pub subpath: String,
    /// The worktree's own folder.
    pub path: PathBuf,
    pub branch: String,
    /// The commit the worktree started from.
    pub base_commit: String,
    /// The branch it started from, when there was one.
    pub base_branch: Option<String>,
    /// Other branches the folder has been on (see `follow`). Only these may be
    /// deleted along with `branch` once their pull requests have merged.
    #[serde(default)]
    pub seen: Vec<String>,
}

impl Worktree {
    /// Where the chat's agent runs: the same subfolder, inside the worktree.
    pub fn work_path(&self) -> PathBuf {
        if self.subpath.is_empty() {
            self.path.clone()
        } else {
            self.path.join(&self.subpath)
        }
    }
}

/// One of a chat's pull requests.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrInfo {
    pub number: i64,
    /// "open", "draft", "merged" or "closed".
    pub state: String,
    pub url: String,
    /// The PR's head commit.
    pub head: String,
    /// The branch it was opened from. Empty for one saved before this was kept.
    #[serde(default)]
    pub branch: String,
}

/// One state for a chat's whole set of pull requests: "open" while any is
/// open, else "draft" while any is a draft, else "merged" if any merged, else
/// "closed". None for no pull requests. The window has the same rule
/// (`prSummary` in paths.ts).
pub fn summary(prs: &[PrInfo]) -> Option<&'static str> {
    let any = |state: &str| prs.iter().any(|pr| pr.state == state);
    if prs.is_empty() {
        None
    } else if any("open") {
        Some("open")
    } else if any("draft") {
        Some("draft")
    } else if any("merged") {
        Some("merged")
    } else {
        Some("closed")
    }
}

/// Whether a worktree's work has landed, and how.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Merged {
    No,
    /// Its tip is part of a main branch.
    ByGit,
    /// Its pull request was merged with the same tip (covers squash merges,
    /// which git alone can't see).
    ByPr,
}

pub(crate) fn git_cmd(dir: &Path) -> Command {
    let mut cmd = Command::new(locate::git());
    cmd.arg("-C").arg(dir).env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

fn run(mut cmd: Command) -> Result<String, String> {
    let out = cmd.output().map_err(|e| format!("Could not run git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim_end_matches(['\n', '\r']).to_string())
    } else {
        Err(format!("git: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

pub(crate) fn git<I, S>(dir: &Path, args: I) -> Result<String, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut cmd = git_cmd(dir);
    cmd.args(args);
    run(cmd)
}

/// Whether the repo `folder` is in holds this commit. A project's folder that
/// was moved or renamed still does: how it is recognised at its new place.
pub fn has_commit(folder: &Path, commit: &str) -> bool {
    let plain = !commit.is_empty() && commit.chars().all(|c| c.is_ascii_hexdigit());
    plain && git(folder, ["cat-file", "-e", &format!("{commit}^{{commit}}")]).is_ok()
}

/// After the main repo moved: links its worktrees to it again. Run in the
/// repo at its new place, git finds each worktree by the path it kept.
pub fn repair(repo_root: &Path) -> Result<(), String> {
    git(repo_root, ["worktree", "repair"]).map(|_| ())
}

/// Whether `rev` names an existing object; its full ID if so.
pub(crate) fn resolve(dir: &Path, rev: &str) -> Option<String> {
    git(dir, ["rev-parse", "--verify", "-q", rev]).ok().filter(|s| !s.is_empty())
}

/// Where a chat's uncommitted edits wait while its folder is put away.
fn saved_ref(chat_id: &str) -> String {
    format!("refs/tilde/saved/{chat_id}")
}

/// Where they were kept when the app was called Harness. Edits saved then
/// are still found here; nothing new is written to it.
fn old_saved_ref(chat_id: &str) -> String {
    format!("refs/harness/saved/{chat_id}")
}

/// The ref a chat's saved edits are under, if it has any: the current name, else the old one.
fn found_saved_ref(repo_root: &Path, chat_id: &str) -> Option<String> {
    [saved_ref(chat_id), old_saved_ref(chat_id)].into_iter().find(|name| resolve(repo_root, name).is_some())
}

/// Deletes a chat's saved edits, under either name.
fn drop_saved_refs(repo_root: &Path, chat_id: &str) {
    for name in [saved_ref(chat_id), old_saved_ref(chat_id)] {
        let _ = git(repo_root, ["update-ref", "-d", &name]);
    }
}

/// `Path::canonicalize`, but without Windows' `\\?\` prefix. git can't take
/// that form (it fails with "could not create leading directories"), and the
/// paths are shown and compared as plain ones.
pub fn canonical(path: &Path) -> std::io::Result<PathBuf> {
    let full = path.canonicalize()?;
    #[cfg(windows)]
    {
        let text = full.to_string_lossy();
        if let Some(unc) = text.strip_prefix(r"\\?\UNC\") {
            return Ok(PathBuf::from(format!(r"\\{unc}")));
        }
        if let Some(plain) = text.strip_prefix(r"\\?\") {
            return Ok(PathBuf::from(plain));
        }
    }
    Ok(full)
}

/// The repo a folder belongs to: its top folder and the folder's place inside
/// it. None for a folder outside any repo.
pub fn repo_of(folder: &Path) -> Option<(PathBuf, String)> {
    let top = git(folder, ["rev-parse", "--show-toplevel"]).ok()?;
    let root = canonical(Path::new(&top)).ok()?;
    let folder = canonical(folder).ok()?;
    let sub = folder.strip_prefix(&root).ok()?.to_string_lossy().into_owned();
    Some((root, sub))
}

/// The main repo behind `root`, a repo's top folder: when that is itself a
/// worktree, the repo it was made from. A worktree never stands in for the
/// main repo, as it may be cleaned up while others made from it live on.
pub fn main_repo(root: &Path) -> PathBuf {
    if root.join(".git").is_dir() {
        return root.to_path_buf();
    }
    let main = || {
        let common = root.join(git(root, ["rev-parse", "--git-common-dir"]).ok()?);
        // A submodule's is inside the repo around it, and a bare repo has no
        // main folder: both stay as they are.
        if common.file_name()? != ".git" {
            return None;
        }
        canonical(common.parent()?).ok()
    };
    main().unwrap_or_else(|| root.to_path_buf())
}

/// The worktree with its repo put right, if another worktree was saved as it
/// (older builds did that for a worktree made from a worktree). None
/// when it is right already, or the main repo can't be told. `project` is
/// the chat's project folder, the last place to look.
pub fn with_main_repo(wt: &Worktree, project: &Path) -> Option<Worktree> {
    if wt.repo_root.join(".git").is_dir() {
        return None;
    }
    let found = |from: &Path| {
        if !from.join(".git").exists() {
            return None;
        }
        let root = main_repo(from);
        let right = root != wt.repo_root && root != wt.path && root.join(".git").is_dir();
        // Only the repo that has the branch: a wrong one would read as "the
        // branch was deleted", and cleanup would let the worktree go.
        (right && resolve(&root, &format!("refs/heads/{}", wt.branch)).is_some()).then_some(root)
    };
    let repo_root = found(&wt.path)
        .or_else(|| found(&wt.repo_root))
        .or_else(|| found(&repo_of(project)?.0))?;
    Some(Worktree { repo_root, ..wt.clone() })
}

/// The folder's current branch (None when detached) and commit. None outside a
/// repo or in one with no commits yet.
pub fn head_of(folder: &Path) -> Option<(Option<String>, String)> {
    let commit = resolve(folder, "HEAD")?;
    let branch = git(folder, ["symbolic-ref", "--short", "-q", "HEAD"])
        .ok()
        .filter(|b| !b.is_empty());
    Some((branch, commit))
}

/// A chat title as a branch-name piece: lowercase words joined by dashes.
fn slug(title: &str, max: usize) -> String {
    let mut out = String::new();
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
        if out.len() >= max {
            break;
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() { "chat".to_string() } else { out }
}

/// Makes a worktree for a chat on a new branch, then copies in the main
/// folder's ignored files (builds, packages, secrets).
///
/// It starts from the latest commit of `start_branch`, the branch the main
/// folder was on when the chat began, so another chat switching the main
/// folder's branch since then doesn't change where this one starts. If that
/// branch is gone: `start_commit`, then the main folder's current commit.
///
/// `repo_root` may be a worktree (a chat working in one); the new worktree
/// still belongs to the main repo.
pub fn create(
    repo_root: &Path,
    subpath: &str,
    title: &str,
    start_branch: Option<&str>,
    start_commit: Option<&str>,
    worktrees_dir: &Path,
) -> Result<Worktree, String> {
    let repo_root = &main_repo(repo_root);
    let from_branch = start_branch.and_then(|b| resolve(repo_root, &format!("refs/heads/{b}")).map(|c| (b, c)));
    let (base_branch, base_commit) = match from_branch {
        Some((b, c)) => (Some(b.to_string()), c),
        None => {
            let commit = start_commit
                .and_then(|c| resolve(repo_root, &format!("{c}^{{commit}}")))
                .or_else(|| resolve(repo_root, "HEAD"))
                .ok_or("This repo has no commits yet")?;
            (None, commit)
        }
    };
    let id: String = uuid::Uuid::new_v4().simple().to_string()[..6].to_string();
    let repo_name = repo_root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".to_string());
    let path = worktrees_dir.join(format!("{repo_name}-{id}"));
    let branch = format!("tilde/{}-{id}", slug(title, 30));
    std::fs::create_dir_all(worktrees_dir).map_err(|e| format!("Can't make the worktrees folder: {e}"))?;
    git(
        repo_root,
        [
            OsStr::new("worktree"),
            OsStr::new("add"),
            OsStr::new("-b"),
            OsStr::new(&branch),
            path.as_os_str(),
            OsStr::new(&base_commit),
        ],
    )?;
    copy_ignored(repo_root, &path);
    Ok(Worktree {
        repo_root: repo_root.to_path_buf(),
        subpath: subpath.to_string(),
        path,
        branch,
        base_commit,
        base_branch,
        seen: Vec::new(),
    })
}

/// The branch the worktree's folder is on. None when the folder is gone (put
/// away) or on no branch (detached).
pub fn current_branch(wt: &Worktree) -> Option<String> {
    if !wt.path.join(".git").exists() {
        return None;
    }
    git(&wt.path, ["symbolic-ref", "--short", "-q", "HEAD"])
        .ok()
        .filter(|b| !b.is_empty())
}

/// Whether the folder exists but is on no branch. Such a folder is left
/// alone: there is no branch to bring it back on.
pub fn is_detached(wt: &Worktree) -> bool {
    wt.path.join(".git").exists() && current_branch(wt).is_none()
}

/// The worktree as it is now, if its folder was switched to another branch
/// (a split task's next part). None when nothing changed.
///
/// The start commit moves too: to where the new branch forked from the first
/// merge target that exists. `is_merged` reads "tip equals start" as "no work
/// of its own", so a branch just cut from main isn't taken for merged work.
pub fn follow(wt: &Worktree) -> Option<Worktree> {
    let branch = current_branch(wt)?;
    if branch == wt.branch {
        return None;
    }
    let tip = resolve(&wt.repo_root, &format!("refs/heads/{branch}"))?;
    let mut next = wt.clone();
    next.seen.retain(|b| *b != branch);
    if !next.seen.contains(&wt.branch) {
        next.seen.push(wt.branch.clone());
    }
    next.branch = branch;
    next.base_commit = merge_targets(&next)
        .iter()
        .find_map(|target| git(&wt.repo_root, ["merge-base", &tip, target]).ok().filter(|c| !c.is_empty()))
        .unwrap_or(tip);
    Some(next)
}

/// Copies every file git ignores in `main` into the worktree: build output,
/// packages, and secrets like `.env`. On a Mac they are copy-on-write clones,
/// which take no space until changed. Where cloning fails (another drive),
/// single files are copied plainly and folders are skipped, as they are
/// usually large and can be rebuilt. Elsewhere (Windows) a folder is copied
/// when it is small (see `FOLDER_COPY_MAX`); on ReFS or a Dev Drive Windows
/// makes those copies block clones by itself.
///
/// Never copied: anything holding a nested repo or worktree (a `.git` in the
/// folder or one level down), since a copy of one would act on the original.
/// Best effort: a file that can't be copied is skipped.
pub fn copy_ignored(main: &Path, wt: &Path) {
    let Ok(list) = git(
        main,
        ["ls-files", "--others", "--ignored", "--exclude-standard", "--directory", "-z"],
    ) else {
        return;
    };
    for entry in list.split('\0').filter(|e| !e.is_empty()) {
        let is_dir = entry.ends_with('/');
        let rel = entry.trim_end_matches('/');
        let src = main.join(rel);
        let dst = wt.join(rel);
        if dst.symlink_metadata().is_ok() {
            continue;
        }
        if is_dir && holds_a_repo(&src) {
            continue;
        }
        if let Some(parent) = dst.parent() {
            if std::fs::create_dir_all(parent).is_err() {
                continue;
            }
        }
        if clone_path(&src, &dst) {
            continue;
        }
        if !is_dir {
            let _ = std::fs::copy(&src, &dst);
        } else if !cfg!(target_os = "macos") {
            let mut left = FOLDER_COPY_MAX;
            if within(&src, &mut left) {
                copy_folder(&src, &dst);
            }
        }
    }
}

/// The most an ignored folder may hold to be copied where it can't be
/// cloned: bytes, files. Bigger ones (`node_modules`, `target`) are rebuilt
/// faster than copied, and a copy would double their space.
#[cfg_attr(target_os = "macos", allow(dead_code))]
const FOLDER_COPY_MAX: (u64, u32) = (200 * 1024 * 1024, 20_000);

/// Whether `dir` fits in what is `left`, counting it off. Links aren't
/// followed (or counted).
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn within(dir: &Path, left: &mut (u64, u32)) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    for entry in entries.flatten() {
        let Ok(meta) = entry.path().symlink_metadata() else { continue };
        if meta.is_dir() {
            if !within(&entry.path(), left) {
                return false;
            }
        } else if meta.is_file() {
            if left.1 == 0 || left.0 < meta.len() {
                return false;
            }
            left.0 -= meta.len();
            left.1 -= 1;
        }
    }
    true
}

/// A plain copy of a folder: files and folders, not links. Best effort.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn copy_folder(src: &Path, dst: &Path) {
    if std::fs::create_dir_all(dst).is_err() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(src) else { return };
    for entry in entries.flatten() {
        let Ok(meta) = entry.path().symlink_metadata() else { continue };
        let to = dst.join(entry.file_name());
        if meta.is_dir() {
            copy_folder(&entry.path(), &to);
        } else if meta.is_file() {
            let _ = std::fs::copy(entry.path(), &to);
        }
    }
}

fn holds_a_repo(dir: &Path) -> bool {
    if dir.join(".git").exists() {
        return true;
    }
    std::fs::read_dir(dir)
        .map(|entries| entries.flatten().any(|e| e.path().join(".git").exists()))
        .unwrap_or(false)
}

/// A copy-on-write clone of a file or a whole folder. False if the system
/// can't (another drive, not APFS, not a Mac).
#[cfg(target_os = "macos")]
fn clone_path(src: &Path, dst: &Path) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    /// Copy a link as a link instead of what it points to.
    const CLONE_NOFOLLOW: u32 = 0x0001;
    let (Ok(src), Ok(dst)) = (
        CString::new(src.as_os_str().as_bytes()),
        CString::new(dst.as_os_str().as_bytes()),
    ) else {
        return false;
    };
    // SAFETY: two valid NUL-terminated paths; the call only reads them.
    unsafe { libc::clonefile(src.as_ptr(), dst.as_ptr(), CLONE_NOFOLLOW) == 0 }
}

#[cfg(not(target_os = "macos"))]
fn clone_path(_src: &Path, _dst: &Path) -> bool {
    false
}

/// Saves a worktree's uncommitted edits (changed, new and deleted files; not
/// ignored ones) under a hidden ref, without touching the branch or the
/// worktree's own staging area. Returns whether there was anything to save.
pub fn save_edits(wt: &Path, chat_id: &str) -> Result<bool, String> {
    let git_dir = PathBuf::from(git(wt, ["rev-parse", "--absolute-git-dir"])?);
    let index = git_dir.join("tilde-index");
    struct Remove<'a>(&'a Path);
    impl Drop for Remove<'_> {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.0);
        }
    }
    let _cleanup = Remove(&index);
    let with_index = |args: &[&str]| {
        let mut cmd = git_cmd(wt);
        cmd.env("GIT_INDEX_FILE", &index).args(args);
        run(cmd)
    };
    with_index(&["read-tree", "HEAD"])?;
    with_index(&["add", "-A"])?;
    let tree = with_index(&["write-tree"])?;
    if tree == git(wt, ["rev-parse", "HEAD^{tree}"])? {
        return Ok(false);
    }
    let commit = git(
        wt,
        [
            "-c",
            "user.name=Tilde",
            "-c",
            "user.email=tilde@localhost",
            "commit-tree",
            &tree,
            "-p",
            "HEAD",
            "-m",
            "Tilde: saved edits",
        ],
    )?;
    git(wt, ["update-ref", &saved_ref(chat_id), &commit])?;
    Ok(true)
}

/// Removes the worktree's folder after saving its uncommitted edits. The
/// branch stays. If saving fails, nothing is removed.
///
/// What a failed removal left (see `is_leftover`) is finished, unless it
/// holds work that isn't on the branch: git can't save edits from it.
pub fn put_away(wt: &Worktree, chat_id: &str) -> Result<(), String> {
    if is_leftover(wt) {
        if leftover_has_edits(wt)? {
            return Err(format!(
                "{} was half removed and has new files in it, so it is left alone",
                wt.path.display()
            ));
        }
        remove_folder(wt)?;
    } else if wt.path.join(".git").exists() {
        save_edits(&wt.path, chat_id)?;
        remove_folder(wt)?;
    }
    let _ = git(&wt.repo_root, ["worktree", "prune"]);
    Ok(())
}

/// Where folders being removed wait, inside the worktrees folder.
const REMOVING: &str = ".removing";

/// Removes the worktree's folder without saving anything: only for one whose
/// work is merged and has no uncommitted edits, or whose edits were just saved.
///
/// The folder is first moved aside, into `.removing` beside it, and deleted
/// from there. A move takes the folder whole or not at all. A delete in place
/// that fails partway (a dev server writing files back) leaves half a folder
/// that git no longer knows, which looks like one to protect. What can't be
/// deleted yet waits in `.removing` for `clear_removed`.
pub fn remove_folder(wt: &Worktree) -> Result<(), String> {
    if !wt.path.exists() {
        let _ = git(&wt.repo_root, ["worktree", "prune"]);
        return Ok(());
    }
    match move_aside(&wt.path) {
        Ok(aside) => {
            // Before the delete, which can take a while: the branch is free at once.
            let _ = git(&wt.repo_root, ["worktree", "prune"]);
            delete_aside(&aside, 3);
        }
        // It can't be moved (on Windows, while a program has it open): removed where it is.
        Err(_) => {
            let removed = git(
                &wt.repo_root,
                [OsStr::new("worktree"), OsStr::new("remove"), OsStr::new("--force"), wt.path.as_os_str()],
            );
            if let Err(e) = removed {
                // git drops its record even when the folder stays: the rest goes by hand.
                if !is_leftover(wt) {
                    return Err(e);
                }
                std::fs::remove_dir_all(&wt.path)
                    .map_err(|e| format!("Couldn't remove {}: {e}", wt.path.display()))?;
            }
            let _ = git(&wt.repo_root, ["worktree", "prune"]);
        }
    }
    Ok(())
}

/// Moves a folder into `.removing` beside it, under a name of its own.
fn move_aside(path: &Path) -> std::io::Result<PathBuf> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    let dir = parent.join(REMOVING);
    std::fs::create_dir_all(&dir)?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let aside = dir.join(format!("{}-{}", name.to_string_lossy(), &id[..6]));
    std::fs::rename(path, &aside)?;
    Ok(aside)
}

/// Deletes a folder that was moved aside, trying up to `tries` times: a
/// program still running in it may put a file back for a moment. Returns
/// whether it is gone.
fn delete_aside(aside: &Path, tries: u32) -> bool {
    let mut last = None;
    for attempt in 0..tries {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        match std::fs::remove_dir_all(aside) {
            Ok(()) => return true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
            Err(e) => last = Some(e),
        }
    }
    if let Some(e) = last {
        crate::log_warn!(
            "worktree",
            "couldn't finish removing {}: {e}. It will be tried again.",
            aside.display()
        );
    }
    false
}

/// Deletes what earlier removals couldn't (see `remove_folder`). Run by every sweep.
pub fn clear_removed(worktrees_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(worktrees_dir.join(REMOVING)) else {
        return;
    };
    for entry in entries.flatten() {
        delete_aside(&entry.path(), 1);
    }
}

/// The folders in the worktrees folder whose names aren't in `known`: no
/// chat points to them. An agent's own `git worktree add` there makes these.
pub fn strays(worktrees_dir: &Path, known: &std::collections::HashSet<std::ffi::OsString>) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(worktrees_dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.') && !known.contains(&e.file_name()))
        .map(|e| e.path())
        .collect()
}

/// What `clear_stray` did with a folder no chat points to.
#[derive(Debug, PartialEq)]
pub enum Stray {
    /// Used within the idle limit: not looked at further.
    Recent,
    Removed,
    /// Left alone, and why.
    Kept(&'static str),
}

/// Removes a folder no chat points to (see `strays`) once nothing has
/// happened in it for `idle`, if it is a worktree on a branch with nothing
/// uncommitted. Its branch stays, so no work is lost. Anything else is left
/// alone.
///
/// "Happened" is the folder changing, or git working in it (a commit, a
/// checkout or a status updates its record's files). An edit alone touches
/// neither, but an edit means uncommitted work, which keeps it anyway.
pub fn clear_stray(path: &Path, idle: std::time::Duration) -> Stray {
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let record = std::fs::read_to_string(path.join(".git"))
        .ok()
        .and_then(|text| text.trim().strip_prefix("gitdir:").map(|r| path.join(r.trim())));
    let Some(record) = record.filter(|r| r.is_dir()) else {
        return match modified(path).and_then(|t| t.elapsed().ok()) {
            Some(age) if age < idle => Stray::Recent,
            _ => Stray::Kept("it isn't a worktree git knows"),
        };
    };
    let last = [path.to_path_buf(), record.join("HEAD"), record.join("index"), record.join("logs").join("HEAD")]
        .iter()
        .filter_map(|p| modified(p))
        .max();
    if last.and_then(|t| t.elapsed().ok()).is_none_or(|age| age < idle) {
        return Stray::Recent;
    }
    let Ok(branch) = git(path, ["symbolic-ref", "-q", "--short", "HEAD"]) else {
        return Stray::Kept("it isn't on a branch");
    };
    match git(path, ["--no-optional-locks", "status", "--porcelain"]) {
        Ok(status) if status.trim().is_empty() => {}
        Ok(_) => return Stray::Kept("it has uncommitted edits"),
        Err(_) => return Stray::Kept("git couldn't read it"),
    }
    let Some(repo_root) = git(path, ["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .ok()
        .and_then(|common| PathBuf::from(common).parent().map(Path::to_path_buf))
    else {
        return Stray::Kept("its main repo wasn't found");
    };
    let wt = Worktree {
        repo_root,
        subpath: String::new(),
        path: path.to_path_buf(),
        branch,
        base_commit: String::new(),
        base_branch: None,
        seen: Vec::new(),
    };
    match remove_folder(&wt) {
        Ok(()) => Stray::Removed,
        Err(_) => Stray::Kept("it couldn't be removed"),
    }
}

/// Whether the worktree's folder is what a removal that failed partway left:
/// there, but no longer a worktree git knows. Its `.git` file is gone, or
/// names a record git has dropped (`git worktree remove` drops it even when
/// it can't delete the folder). Older builds removed folders in place and
/// left these; so does the fallback in `remove_folder`.
///
/// False when the main repo isn't there to tell by.
pub fn is_leftover(wt: &Worktree) -> bool {
    if !wt.path.is_dir() || !wt.repo_root.join(".git").is_dir() {
        return false;
    }
    let link = wt.path.join(".git");
    match link.symlink_metadata() {
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        // A repo of its own.
        Ok(meta) if meta.is_dir() => false,
        Ok(_) => match std::fs::read_to_string(&link) {
            Ok(text) => match text.trim().strip_prefix("gitdir:") {
                // Joined in case it is relative; an absolute one stands alone.
                Some(record) => !wt.path.join(record.trim()).exists(),
                None => false,
            },
            Err(_) => false,
        },
    }
}

/// Whether a leftover folder (see `is_leftover`) holds work that isn't on its
/// branch: a file that differs from the branch's, or a new one git wouldn't
/// ignore. Files the failed removal already took don't count.
///
/// The folder has no git record of its own, so it is read against the branch
/// in the main repo, with an index of its own. Ignore files the removal took
/// are put back first, or build output would read as new files.
pub fn leftover_has_edits(wt: &Worktree) -> Result<bool, String> {
    let tip = resolve(&wt.repo_root, &format!("refs/heads/{}", wt.branch))
        .ok_or_else(|| format!("The branch {} no longer exists", wt.branch))?;
    let git_dir = PathBuf::from(git(&wt.repo_root, ["rev-parse", "--absolute-git-dir"])?);
    let index = git_dir.join(format!("tilde-leftover-index-{}", uuid::Uuid::new_v4().simple()));
    struct Remove<'a>(&'a Path);
    impl Drop for Remove<'_> {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.0);
        }
    }
    let _cleanup = Remove(&index);
    let in_folder = |args: &[&str]| {
        let mut cmd = git_cmd(&wt.path);
        cmd.env("GIT_DIR", &git_dir)
            .env("GIT_WORK_TREE", &wt.path)
            .env("GIT_INDEX_FILE", &index)
            .args(args);
        run(cmd)
    };
    in_folder(&["read-tree", &tip])?;
    let tracked = in_folder(&["ls-files", "-z"])?;
    let ignore_files: Vec<&str> = tracked
        .split('\0')
        .filter(|f| *f == ".gitignore" || f.ends_with("/.gitignore"))
        .collect();
    if !ignore_files.is_empty() {
        // Only missing ones are written. It fails when any is there
        // already, having written the rest.
        let mut args = vec!["checkout-index", "-q", "--"];
        args.extend(ignore_files);
        let _ = in_folder(&args);
    }
    let status = in_folder(&["status", "--porcelain"])?;
    // Each line is "XY path": Y is the folder against the branch. A deleted
    // file (D) is what the removal took; anything else there is new work.
    Ok(status.lines().any(|line| !matches!(line.as_bytes().get(1), Some(b' ' | b'D') | None)))
}

/// Brings a put-away worktree back at the same place, with its saved edits as
/// uncommitted edits again and fresh copies of the main folder's ignored files.
pub fn restore(wt: &Worktree, chat_id: &str) -> Result<(), String> {
    let _ = git(&wt.repo_root, ["worktree", "prune"]);
    let leftover = is_leftover(wt);
    if wt.path.join(".git").exists() && !leftover {
        return Ok(()); // already there
    }
    if wt.path.exists() {
        // An empty folder is cleared, and so is what a failed removal left
        // with no new work in it; anything else is left alone.
        let cleared = std::fs::remove_dir(&wt.path).is_ok()
            || (leftover && leftover_has_edits(wt) == Ok(false) && remove_folder(wt).is_ok());
        if !cleared || wt.path.exists() {
            return Err(format!("Something is in the way at {}", wt.path.display()));
        }
    }
    if resolve(&wt.repo_root, &format!("refs/heads/{}", wt.branch)).is_none() {
        return Err(format!("This chat's branch {} no longer exists", wt.branch));
    }
    git(
        &wt.repo_root,
        [OsStr::new("worktree"), OsStr::new("add"), wt.path.as_os_str(), OsStr::new(&wt.branch)],
    )?;
    if let Some(saved) = found_saved_ref(&wt.repo_root, chat_id) {
        // No-overlay: files deleted before saving stay deleted.
        git(&wt.path, ["restore", "--source", &saved, "--worktree", "--", "."])?;
        drop_saved_refs(&wt.repo_root, chat_id);
    }
    copy_ignored(&wt.repo_root, &wt.path);
    Ok(())
}

/// The branches a worktree's work counts as merged into: the one it started
/// from, the remote's default, and main or master.
fn merge_targets(wt: &Worktree) -> Vec<String> {
    let mut targets = Vec::new();
    if let Some(b) = &wt.base_branch {
        targets.push(format!("refs/heads/{b}"));
    }
    if let Ok(remote_default) = git(&wt.repo_root, ["symbolic-ref", "-q", "refs/remotes/origin/HEAD"]) {
        targets.push(remote_default);
    }
    targets.push("refs/heads/main".to_string());
    targets.push("refs/heads/master".to_string());
    let own = format!("refs/heads/{}", wt.branch);
    targets.retain(|t| *t != own);
    targets.dedup();
    targets
}

/// Whether a put-away worktree has uncommitted edits waiting.
pub fn has_saved_edits(repo_root: &Path, chat_id: &str) -> bool {
    found_saved_ref(repo_root, chat_id).is_some()
}

/// Whether the worktree's work has landed. Never while any of the chat's
/// pull requests is open or a draft (a split task isn't done until every part
/// is), nor for a detached folder, a branch with no commits of its own, or
/// uncommitted edits (in the folder, or saved while put away for `chat_id`).
pub fn is_merged(wt: &Worktree, prs: &[PrInfo], chat_id: &str) -> Result<Merged, String> {
    let tip = resolve(&wt.repo_root, &format!("refs/heads/{}", wt.branch))
        .ok_or_else(|| format!("The branch {} no longer exists", wt.branch))?;
    if matches!(summary(prs), Some("open" | "draft")) || is_detached(wt) {
        return Ok(Merged::No);
    }
    if tip == wt.base_commit {
        return Ok(Merged::No);
    }
    if wt.path.join(".git").exists() && !git(&wt.path, ["status", "--porcelain"])?.is_empty() {
        return Ok(Merged::No);
    }
    if has_saved_edits(&wt.repo_root, chat_id) {
        return Ok(Merged::No);
    }
    for target in merge_targets(wt) {
        if resolve(&wt.repo_root, &target).is_some()
            && git(&wt.repo_root, ["merge-base", "--is-ancestor", &tip, &target]).is_ok()
        {
            return Ok(Merged::ByGit);
        }
    }
    // A pull request saved before branches were kept has none: it counts for
    // any branch, as the matching head commit is the real proof.
    let landed = |pr: &PrInfo| {
        pr.state == "merged" && pr.head == tip && (pr.branch.is_empty() || pr.branch == wt.branch)
    };
    if prs.iter().any(landed) {
        return Ok(Merged::ByPr);
    }
    Ok(Merged::No)
}

/// Deletes a worktree's branch and its saved edits. Only called once the work
/// has landed (checked by `is_merged`) or its time in the trash is up, so the
/// force delete is intended: git's own merged check looks only at the main
/// folder's current branch, and can't see squash merges.
pub fn drop_branch(repo_root: &Path, branch: &str, chat_id: &str) {
    let _ = git(repo_root, ["branch", "-D", branch]);
    drop_saved_refs(repo_root, chat_id);
    crate::diff::drop_turn_refs(repo_root, chat_id);
    let _ = git(repo_root, ["worktree", "prune"]);
}

/// Deletes the earlier branches of a finished split task: ones the folder was
/// on (`wt.seen`) whose pull request merged with the branch's tip as its head.
/// A branch with newer commits, or checked out in the main folder, stays.
/// Called after the folder is removed and `drop_branch` has run.
pub fn drop_landed_branches(wt: &Worktree, prs: &[PrInfo]) {
    let main_is_on = git(&wt.repo_root, ["symbolic-ref", "--short", "-q", "HEAD"]).ok();
    for branch in &wt.seen {
        if main_is_on.as_deref() == Some(branch.as_str()) {
            continue;
        }
        let Some(tip) = resolve(&wt.repo_root, &format!("refs/heads/{branch}")) else {
            continue;
        };
        if prs.iter().any(|pr| pr.state == "merged" && pr.branch == *branch && pr.head == tip) {
            let _ = git(&wt.repo_root, ["branch", "-D", branch]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch repo with one commit on `main`.
    struct Repo {
        root: PathBuf,
        dir: PathBuf,
    }

    impl Repo {
        fn new() -> Self {
            let dir = std::env::temp_dir()
                .join(format!("tilde-wt-{}", uuid::Uuid::new_v4().simple()))
                .canonicalize_or_create();
            let root = dir.join("app");
            std::fs::create_dir_all(&root).unwrap();
            let repo = Repo { root, dir };
            repo.git(&["init", "-q", "-b", "main"]);
            // Files come back as written, whatever the machine's autocrlf.
            repo.git(&["config", "core.autocrlf", "false"]);
            repo.git(&["config", "user.name", "t"]);
            repo.git(&["config", "user.email", "t@t"]);
            repo.write("app.py", "one\n");
            repo.write("old.txt", "old\n");
            repo.write(".gitignore", ".env\ntarget/\n");
            repo.git(&["add", "-A"]);
            repo.git(&["commit", "-qm", "init"]);
            repo
        }
        fn git(&self, args: &[&str]) -> String {
            git(&self.root, args).unwrap()
        }
        fn write(&self, rel: &str, text: &str) {
            let path = self.root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        fn worktrees(&self) -> PathBuf {
            self.dir.join("worktrees")
        }
        fn create(&self, start_branch: Option<&str>) -> Worktree {
            let (_, commit) = head_of(&self.root).unwrap();
            create(&self.root, "", "Fix the login bug!", start_branch, Some(&commit), &self.worktrees()).unwrap()
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    trait CanonicalizeOrCreate {
        fn canonicalize_or_create(self) -> PathBuf;
    }
    impl CanonicalizeOrCreate for PathBuf {
        fn canonicalize_or_create(self) -> PathBuf {
            std::fs::create_dir_all(&self).unwrap();
            canonical(&self).unwrap()
        }
    }

    fn commit_in(dir: &Path, file: &str, text: &str) {
        std::fs::write(dir.join(file), text).unwrap();
        git(dir, ["add", "-A"]).unwrap();
        git(dir, ["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "work"]).unwrap();
    }

    #[test]
    fn slugs_are_short_lowercase_words() {
        assert_eq!(slug("Fix the login bug!", 30), "fix-the-login-bug");
        assert_eq!(slug("  ***  ", 30), "chat");
        assert_eq!(slug("a very long title that goes on and on", 10), "a-very-lon");
    }

    #[test]
    fn repo_of_finds_the_top_and_the_subfolder() {
        let repo = Repo::new();
        repo.write("web/src/x.ts", "x");
        let (root, sub) = repo_of(&repo.root.join("web/src")).unwrap();
        assert_eq!(root, repo.root.clone());
        // In the platform's separators; compared as a path.
        assert_eq!(Path::new(&sub), Path::new("web/src"));
        assert!(repo_of(&repo.dir).is_none());
    }

    #[test]
    fn a_worktree_starts_from_the_chats_branch_even_after_a_switch() {
        let repo = Repo::new();
        // The chat began on main; another chat then switched the folder.
        repo.git(&["checkout", "-qb", "other"]);
        commit_in(&repo.root, "app.py", "other\n");
        // Main moved on since the chat began, too.
        repo.git(&["checkout", "-q", "main"]);
        commit_in(&repo.root, "app.py", "two\n");
        let main_tip = repo.git(&["rev-parse", "main"]);
        repo.git(&["checkout", "-q", "other"]);

        let wt = repo.create(Some("main"));
        assert_eq!(wt.base_commit, main_tip);
        assert_eq!(wt.base_branch.as_deref(), Some("main"));
        assert!(wt.branch.starts_with("tilde/fix-the-login-bug-"));
        assert_eq!(std::fs::read_to_string(wt.path.join("app.py")).unwrap(), "two\n");

        // A deleted start branch falls back to the commit.
        let wt2 = repo.create(Some("gone"));
        assert_eq!(wt2.base_branch, None);
    }

    #[test]
    fn a_worktree_made_from_a_worktree_belongs_to_the_main_repo() {
        let repo = Repo::new();
        let first = repo.create(Some("main"));
        commit_in(&first.path, "app.py", "first\n");
        let branch = first.branch.clone();
        let second = create(&first.path, "", "Second", Some(&branch), None, &repo.worktrees()).unwrap();
        assert_eq!(second.repo_root, repo.root);
        assert_eq!(second.base_branch, Some(branch));
        assert_eq!(std::fs::read_to_string(second.path.join("app.py")).unwrap(), "first\n");

        // The first one going leaves the second whole.
        remove_folder(&first).unwrap();
        drop_branch(&repo.root, &first.branch, "chat1");
        put_away(&second, "chat2").unwrap();
        restore(&second, "chat2").unwrap();
        assert!(second.path.join("app.py").exists());
    }

    #[test]
    fn a_worktree_saved_under_another_is_put_right() {
        let repo = Repo::new();
        let first = repo.create(Some("main"));
        let second = repo.create(Some("main"));
        assert_eq!(with_main_repo(&second, &repo.root), None, "right already");
        let wrong = Worktree { repo_root: first.path.clone(), ..second.clone() };
        assert_eq!(with_main_repo(&wrong, &first.path), Some(second.clone()), "while the other is there");

        remove_folder(&first).unwrap();
        assert_eq!(with_main_repo(&wrong, &first.path), Some(second.clone()), "by its own folder");
        put_away(&second, "chat2").unwrap();
        assert_eq!(with_main_repo(&wrong, &first.path), None, "nothing left to tell by");
        assert_eq!(with_main_repo(&wrong, &repo.root), Some(second.clone()), "by the project's folder");

        // A repo without the branch isn't it.
        drop_branch(&repo.root, &second.branch, "chat2");
        assert_eq!(with_main_repo(&wrong, &repo.root), None);
    }

    #[test]
    fn ignored_files_are_copied_but_nested_repos_are_not() {
        let repo = Repo::new();
        repo.write(".env", "SECRET=1\n");
        repo.write("target/debug/big.bin", "build output");
        // An ignored folder holding someone's worktree.
        repo.write(".gitignore", ".env\ntarget/\nnest/\n");
        repo.git(&["commit", "-qam", "ignore nest"]);
        repo.write("nest/wt/.git", "gitdir: /elsewhere");
        repo.write("nest/wt/file", "x");

        let wt = repo.create(Some("main"));
        assert_eq!(std::fs::read_to_string(wt.path.join(".env")).unwrap(), "SECRET=1\n");
        assert_eq!(
            std::fs::read_to_string(wt.path.join("target/debug/big.bin")).unwrap(),
            "build output"
        );
        assert!(!wt.path.join("nest").exists());
    }

    #[test]
    fn put_away_and_restore_keep_uncommitted_edits() {
        let repo = Repo::new();
        let wt = repo.create(Some("main"));
        std::fs::write(wt.path.join("app.py"), "changed\n").unwrap();
        std::fs::write(wt.path.join("new.txt"), "new\n").unwrap();
        std::fs::remove_file(wt.path.join("old.txt")).unwrap();
        repo.write(".env", "SECRET=2\n");
        let tip = repo.git(&["rev-parse", &wt.branch]);

        put_away(&wt, "chat1").unwrap();
        assert!(!wt.path.exists());
        // The branch is untouched; the edits wait in the hidden ref.
        assert_eq!(repo.git(&["rev-parse", &wt.branch]), tip);
        assert!(resolve(&repo.root, &saved_ref("chat1")).is_some());

        restore(&wt, "chat1").unwrap();
        assert_eq!(std::fs::read_to_string(wt.path.join("app.py")).unwrap(), "changed\n");
        assert_eq!(std::fs::read_to_string(wt.path.join("new.txt")).unwrap(), "new\n");
        assert!(!wt.path.join("old.txt").exists());
        assert_eq!(std::fs::read_to_string(wt.path.join(".env")).unwrap(), "SECRET=2\n");
        // Uncommitted again, and the hidden ref is gone.
        assert_eq!(repo.git(&["rev-parse", &wt.branch]), tip);
        assert!(!git(&wt.path, ["status", "--porcelain"]).unwrap().is_empty());
        assert!(resolve(&repo.root, &saved_ref("chat1")).is_none());
    }

    /// Leaves the worktree as a removal that failed partway does: git's
    /// record dropped, some files taken, build output still there.
    fn half_remove(repo: &Repo, wt: &Worktree) {
        std::fs::create_dir_all(wt.path.join("target")).unwrap();
        std::fs::write(wt.path.join("target/cache.bin"), "put back by a dev server").unwrap();
        std::fs::write(wt.path.join(".env"), "SECRET=1\n").unwrap();
        let record = repo.root.join(".git/worktrees").join(wt.path.file_name().unwrap());
        std::fs::remove_dir_all(record).unwrap();
        std::fs::remove_file(wt.path.join("old.txt")).unwrap();
        std::fs::remove_file(wt.path.join(".gitignore")).unwrap();
    }

    #[test]
    fn a_removed_folder_goes_whole_and_leaves_nothing_aside() {
        let repo = Repo::new();
        let wt = repo.create(Some("main"));
        assert!(!is_leftover(&wt));
        remove_folder(&wt).unwrap();
        assert!(!wt.path.exists());
        let aside = repo.worktrees().join(REMOVING);
        assert_eq!(std::fs::read_dir(&aside).unwrap().count(), 0);
        // The branch is free to delete: git no longer has it checked out.
        repo.git(&["branch", "-D", &wt.branch]);

        // What a removal couldn't delete goes with the next sweep.
        std::fs::create_dir_all(aside.join("app-123456/node_modules")).unwrap();
        std::fs::write(aside.join("app-123456/node_modules/x"), "x").unwrap();
        clear_removed(&repo.worktrees());
        assert_eq!(std::fs::read_dir(&aside).unwrap().count(), 0);
    }

    #[test]
    fn a_half_removed_folder_is_finished_and_comes_back_whole() {
        let repo = Repo::new();
        let wt = repo.create(Some("main"));
        commit_in(&wt.path, "app.py", "work\n");
        half_remove(&repo, &wt);
        assert!(is_leftover(&wt));
        // Its .git file still names the record git dropped: no branch to read.
        assert!(wt.path.join(".git").exists() && current_branch(&wt).is_none());
        assert_eq!(leftover_has_edits(&wt), Ok(false));

        put_away(&wt, "chat1").unwrap();
        assert!(!wt.path.exists());
        restore(&wt, "chat1").unwrap();
        assert!(!is_leftover(&wt));
        assert_eq!(std::fs::read_to_string(wt.path.join("app.py")).unwrap(), "work\n");
        assert!(wt.path.join("old.txt").exists());

        // With its .git file taken too, a message brings it straight back.
        half_remove(&repo, &wt);
        std::fs::remove_file(wt.path.join(".git")).unwrap();
        assert!(is_leftover(&wt));
        restore(&wt, "chat1").unwrap();
        assert!(!is_leftover(&wt) && wt.path.join("old.txt").exists());
        assert!(!wt.path.join("target").exists(), "the leftover build output went");
    }

    #[test]
    fn a_half_removed_folder_with_new_work_is_left_alone() {
        let repo = Repo::new();
        for (file, text) in [("notes.txt", "new\n"), ("app.py", "changed since\n")] {
            let wt = repo.create(Some("main"));
            half_remove(&repo, &wt);
            std::fs::write(wt.path.join(file), text).unwrap();
            assert_eq!(leftover_has_edits(&wt), Ok(true), "{file}");
            assert!(put_away(&wt, "chat1").is_err());
            assert!(restore(&wt, "chat1").unwrap_err().contains("in the way"));
            assert_eq!(std::fs::read_to_string(wt.path.join(file)).unwrap(), text);
        }
        // The main repo gone (a drive unplugged) says nothing about the folder.
        let wt = repo.create(Some("main"));
        let elsewhere = Worktree { repo_root: repo.dir.join("missing"), ..wt.clone() };
        assert!(!is_leftover(&elsewhere));
    }

    #[test]
    fn a_clean_worktree_is_put_away_without_a_saved_ref() {
        let repo = Repo::new();
        let wt = repo.create(Some("main"));
        put_away(&wt, "chat1").unwrap();
        assert!(resolve(&repo.root, &saved_ref("chat1")).is_none());
        restore(&wt, "chat1").unwrap();
        assert!(wt.path.join("app.py").exists());
    }

    #[test]
    fn edits_saved_under_the_old_name_are_still_restored() {
        let repo = Repo::new();
        let wt = repo.create(Some("main"));
        std::fs::write(wt.path.join("app.py"), "changed\n").unwrap();
        put_away(&wt, "chat1").unwrap();
        // As a build from before the rename left them.
        let saved = repo.git(&["rev-parse", &saved_ref("chat1")]);
        repo.git(&["update-ref", &old_saved_ref("chat1"), &saved]);
        repo.git(&["update-ref", "-d", &saved_ref("chat1")]);

        assert!(has_saved_edits(&repo.root, "chat1"));
        restore(&wt, "chat1").unwrap();
        assert_eq!(std::fs::read_to_string(wt.path.join("app.py")).unwrap(), "changed\n");
        assert!(!has_saved_edits(&repo.root, "chat1"));
        assert!(resolve(&repo.root, &old_saved_ref("chat1")).is_none());
    }

    #[test]
    fn dropping_a_branch_drops_edits_saved_under_the_old_name() {
        let repo = Repo::new();
        let wt = repo.create(Some("main"));
        std::fs::write(wt.path.join("app.py"), "changed\n").unwrap();
        put_away(&wt, "chat1").unwrap();
        let saved = repo.git(&["rev-parse", &saved_ref("chat1")]);
        repo.git(&["update-ref", &old_saved_ref("chat1"), &saved]);

        drop_branch(&repo.root, &wt.branch, "chat1");
        assert!(!has_saved_edits(&repo.root, "chat1"));
    }

    #[test]
    fn restore_fails_cleanly_when_the_branch_is_gone() {
        let repo = Repo::new();
        let wt = repo.create(Some("main"));
        put_away(&wt, "chat1").unwrap();
        drop_branch(&repo.root, &wt.branch, "chat1");
        assert!(restore(&wt, "chat1").unwrap_err().contains("no longer exists"));
    }

    fn pr(state: &str, head: &str) -> PrInfo {
        PrInfo {
            number: 1,
            state: state.into(),
            url: "u".into(),
            head: head.into(),
            branch: String::new(),
        }
    }

    #[test]
    fn merged_means_own_commits_that_landed() {
        let repo = Repo::new();
        let wt = repo.create(Some("main"));
        // No commits of its own: not merged, even though main contains it.
        assert_eq!(is_merged(&wt, &[], "chat1").unwrap(), Merged::No);

        commit_in(&wt.path, "app.py", "work\n");
        assert_eq!(is_merged(&wt, &[], "chat1").unwrap(), Merged::No);
        let tip = repo.git(&["rev-parse", &wt.branch]);

        // A squash-merged PR with the same head counts; a later commit doesn't.
        assert_eq!(is_merged(&wt, &[pr("merged", &tip)], "chat1").unwrap(), Merged::ByPr);
        assert_eq!(is_merged(&wt, &[pr("merged", "abc")], "chat1").unwrap(), Merged::No);
        assert_eq!(is_merged(&wt, &[pr("open", &tip)], "chat1").unwrap(), Merged::No);

        // Uncommitted edits keep it from counting.
        std::fs::write(wt.path.join("app.py"), "more\n").unwrap();
        assert_eq!(is_merged(&wt, &[pr("merged", &tip)], "chat1").unwrap(), Merged::No);
        git(&wt.path, ["checkout", "--", "."]).unwrap();

        // Merged into main with git.
        repo.git(&["merge", "-q", "--no-edit", &wt.branch]);
        assert_eq!(is_merged(&wt, &[], "chat1").unwrap(), Merged::ByGit);

        // Put away with uncommitted edits saved: not done, even though merged.
        std::fs::write(wt.path.join("left.txt"), "unfinished\n").unwrap();
        put_away(&wt, "chat1").unwrap();
        assert_eq!(is_merged(&wt, &[], "chat1").unwrap(), Merged::No);
        assert_eq!(is_merged(&wt, &[], "other-chat").unwrap(), Merged::ByGit);
        restore(&wt, "chat1").unwrap();
        std::fs::remove_file(wt.path.join("left.txt")).unwrap();

        // And once its folder is gone too.
        remove_folder(&wt).unwrap();
        assert_eq!(is_merged(&wt, &[], "chat1").unwrap(), Merged::ByGit);
        drop_branch(&repo.root, &wt.branch, "chat1");
        assert!(resolve(&repo.root, &format!("refs/heads/{}", wt.branch)).is_none());
    }

    #[test]
    fn an_open_part_or_a_detached_folder_is_never_merged() {
        let repo = Repo::new();
        let wt = repo.create(Some("main"));
        commit_in(&wt.path, "app.py", "work\n");
        let tip = repo.git(&["rev-parse", &wt.branch]);
        repo.git(&["merge", "-q", "--no-edit", &wt.branch]);
        assert_eq!(is_merged(&wt, &[pr("merged", &tip)], "c").unwrap(), Merged::ByGit);
        // Another part of the task is still open, or a draft.
        assert_eq!(is_merged(&wt, &[pr("merged", &tip), pr("open", "x")], "c").unwrap(), Merged::No);
        assert_eq!(is_merged(&wt, &[pr("merged", &tip), pr("draft", "x")], "c").unwrap(), Merged::No);
        assert_eq!(is_merged(&wt, &[pr("merged", &tip), pr("closed", "x")], "c").unwrap(), Merged::ByGit);
        // A pull request for another branch doesn't prove this one landed.
        let other = PrInfo { branch: "other".into(), ..pr("merged", &tip) };
        git(&wt.path, ["checkout", "-q", "--detach"]).unwrap();
        assert_eq!(is_merged(&wt, &[], "c").unwrap(), Merged::No, "detached");
        git(&wt.path, ["checkout", "-q", &wt.branch]).unwrap();
        repo.git(&["reset", "-q", "--hard", "HEAD~1"]);
        assert_eq!(is_merged(&wt, &[other], "c").unwrap(), Merged::No);
        let own = PrInfo { branch: wt.branch.clone(), ..pr("merged", &tip) };
        assert_eq!(is_merged(&wt, &[own], "c").unwrap(), Merged::ByPr);
    }

    #[test]
    fn the_folders_branch_is_followed() {
        let repo = Repo::new();
        let wt = repo.create(Some("main"));
        assert_eq!(follow(&wt), None, "still on its own branch");
        commit_in(&wt.path, "app.py", "part one\n");
        let fork = repo.git(&["rev-parse", "main"]);

        // Part two, stacked on part one.
        git(&wt.path, ["checkout", "-qb", "part-2"]).unwrap();
        let two = follow(&wt).unwrap();
        assert_eq!((two.branch.as_str(), two.base_commit.as_str()), ("part-2", fork.as_str()));
        assert_eq!(two.seen, vec![wt.branch.clone()]);
        assert_eq!(follow(&two), None);
        assert_eq!(is_merged(&two, &[], "c").unwrap(), Merged::No);

        // A fresh branch cut from main has no work of its own.
        git(&wt.path, ["checkout", "-qb", "fresh", "main"]).unwrap();
        let fresh = follow(&two).unwrap();
        assert_eq!(fresh.base_commit, fork);
        assert_eq!(fresh.seen, vec![wt.branch.clone(), "part-2".to_string()]);
        assert_eq!(is_merged(&fresh, &[], "c").unwrap(), Merged::No);

        // Put away and back: on the followed branch.
        put_away(&fresh, "c").unwrap();
        assert_eq!(follow(&fresh), None, "no folder, nothing to follow");
        restore(&fresh, "c").unwrap();
        assert_eq!(current_branch(&fresh).as_deref(), Some("fresh"));

        // Detached: nothing to follow.
        git(&wt.path, ["checkout", "-q", "--detach"]).unwrap();
        assert!(is_detached(&fresh));
        assert_eq!(follow(&fresh), None);
    }

    #[test]
    fn only_landed_branches_the_folder_was_on_are_deleted() {
        let repo = Repo::new();
        let wt = repo.create(Some("main"));
        let tip_of = |b: &str| repo.git(&["rev-parse", b]);
        let has = |b: &str| resolve(&repo.root, &format!("refs/heads/{b}")).is_some();
        let merged = |b: &str, head: &str| PrInfo { branch: b.into(), ..pr("merged", head) };
        commit_in(&wt.path, "app.py", "part one\n");
        for b in ["moved-on", "main-has-it", "no-pr", "never-on"] {
            git(&wt.path, ["checkout", "-qb", b]).unwrap();
        }
        git(&wt.path, ["checkout", "-qb", "last"]).unwrap();
        let mut now = wt.clone();
        now.branch = "last".into();
        now.seen = vec![wt.branch.clone(), "moved-on".into(), "main-has-it".into(), "no-pr".into()];
        let prs = vec![
            merged(&wt.branch, &tip_of(&wt.branch)),
            merged("moved-on", "an-older-commit"),
            merged("main-has-it", &tip_of("main-has-it")),
            merged("never-on", &tip_of("never-on")),
        ];
        remove_folder(&now).unwrap();
        repo.git(&["checkout", "-q", "main-has-it"]);
        drop_landed_branches(&now, &prs);
        assert!(!has(&wt.branch), "landed part deleted");
        assert!(has("moved-on"), "has commits past its pull request");
        assert!(has("main-has-it"), "checked out in the main folder");
        assert!(has("no-pr") && has("never-on") && has("last"));
    }

    #[test]
    fn a_subfolder_chat_works_in_the_same_subfolder() {
        let repo = Repo::new();
        repo.write("web/a.ts", "a");
        repo.git(&["add", "-A"]);
        repo.git(&["commit", "-qm", "web"]);
        let (root, sub) = repo_of(&repo.root.join("web")).unwrap();
        let wt = create(&root, &sub, "t", Some("main"), None, &repo.worktrees()).unwrap();
        assert!(wt.work_path().join("a.ts").exists());
    }

    #[test]
    fn folders_no_chat_points_to_are_removed_once_idle_and_clean() {
        use std::collections::HashSet;
        use std::time::Duration;
        let repo = Repo::new();
        let dir = repo.worktrees();
        std::fs::create_dir_all(&dir).unwrap();
        let add = |name: &str, branch: &str| {
            let path = dir.join(name);
            repo.git(&["worktree", "add", "-q", "-b", branch, path.to_str().unwrap()]);
            path
        };
        let chat = add("chat-1", "chat");
        let clean = add("clean", "clean");
        let edited = add("edited", "edited");
        std::fs::write(edited.join("app.py"), "changed\n").unwrap();
        let detached = dir.join("detached");
        repo.git(&["worktree", "add", "-q", "--detach", detached.to_str().unwrap()]);
        std::fs::create_dir_all(dir.join(".removing")).unwrap();

        let known: HashSet<_> = [std::ffi::OsString::from("chat-1")].into();
        let mut found = strays(&dir, &known);
        found.sort();
        assert_eq!(found, vec![clean.clone(), detached.clone(), edited.clone()]);

        // Just used: left alone.
        assert_eq!(clear_stray(&clean, Duration::from_secs(3600)), Stray::Recent);
        assert!(clean.exists());

        assert_eq!(clear_stray(&clean, Duration::ZERO), Stray::Removed);
        assert!(!clean.exists());
        assert!(repo.git(&["branch", "--list", "clean"]).contains("clean"), "its branch stays");
        assert_eq!(clear_stray(&edited, Duration::ZERO), Stray::Kept("it has uncommitted edits"));
        assert_eq!(clear_stray(&detached, Duration::ZERO), Stray::Kept("it isn't on a branch"));
        assert!(edited.exists() && detached.exists() && chat.exists());
    }
}
