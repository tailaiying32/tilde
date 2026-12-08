//! The git buttons in the chat info panel: commit, push, open a pull request,
//! merge it, and pull main. Plain git and `gh` run as programs; the user
//! types every message, no AI is involved. See PLAN.md, "Git buttons".

use std::path::Path;

use serde::Serialize;

use crate::worktree::git;

/// A folder's git state, as the git section shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GitState {
    /// The current branch; None when detached.
    pub branch: Option<String>,
    /// The branch work merges into (usually main).
    pub base: Option<String>,
    /// Files with uncommitted changes (new ones too).
    pub changed: u32,
    /// The repo has an `origin` remote.
    pub has_remote: bool,
    /// The branch has an upstream to push to.
    pub upstream: bool,
    /// Commits not pushed: ahead of the upstream, or on no remote at all.
    pub ahead: u32,
    /// Commits on `origin/<base>` this branch doesn't have, as of the last fetch.
    pub behind: u32,
    /// Commits on the branch's upstream (`@{u}`) not yet pulled.
    pub behind_upstream: u32,
    /// A merge is half done (stopped on clashes).
    pub merging: bool,
    /// Files with unresolved clashes.
    pub clashes: Vec<String>,
    /// Commits this branch has that `origin/<base>` (else `<base>`) doesn't:
    /// none means there's nothing to open a pull request for.
    pub unmerged: u32,
    /// The current commit; a merged pull request with this head has landed it.
    pub head: String,
    /// The first line of the latest commit, for a pull request's title.
    pub last_subject: String,
    /// `gh` can open and merge pull requests here.
    pub github: bool,
}

/// How bringing a branch up to date with its base went.
#[derive(Debug, Clone, PartialEq)]
pub enum CatchUp {
    Clean,
    /// Stopped on clashes in these files; the merge is left half done.
    Clash(Vec<String>),
}

/// How syncing a branch with its `origin` counterpart went.
#[derive(Debug, Clone, PartialEq)]
pub enum SyncOutcome {
    Clean { pulled: u32, pushed: u32 },
    /// Pulling remote commits stopped on clashes; the merge is left half done.
    Clash(Vec<String>),
}

fn count(dir: &Path, range: &str) -> u32 {
    git(dir, ["rev-list", "--count", range])
        .ok()
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0)
}

fn exists(dir: &Path, rev: &str) -> bool {
    git(dir, ["rev-parse", "--verify", "-q", rev]).is_ok_and(|s| !s.is_empty())
}

/// The branch work merges into: `hint` (the branch the chat started from)
/// when it exists, else the remote's default, else main or master.
pub(crate) fn base_of(dir: &Path, hint: Option<&str>) -> Option<String> {
    if let Some(h) = hint.filter(|h| exists(dir, &format!("refs/heads/{h}")) || exists(dir, &format!("refs/remotes/origin/{h}"))) {
        return Some(h.to_string());
    }
    if let Ok(default) = git(dir, ["symbolic-ref", "--short", "-q", "refs/remotes/origin/HEAD"]) {
        if let Some(b) = default.strip_prefix("origin/") {
            return Some(b.to_string());
        }
    }
    ["main", "master"]
        .into_iter()
        .find(|b| exists(dir, &format!("refs/heads/{b}")))
        .map(str::to_string)
}

/// Files with unresolved clashes.
fn clashes(dir: &Path) -> Vec<String> {
    git(dir, ["diff", "--name-only", "--diff-filter=U"])
        .map(|out| out.lines().filter(|l| !l.is_empty()).map(str::to_string).collect())
        .unwrap_or_default()
}

/// The folder's git state. `base_hint`: the branch the chat started from.
pub fn state(dir: &Path, base_hint: Option<&str>, github: bool) -> Result<GitState, String> {
    let branch = git(dir, ["symbolic-ref", "--short", "-q", "HEAD"]).ok().filter(|b| !b.is_empty());
    let base = base_of(dir, base_hint);
    // No index lock: this also runs while the agent works in the folder.
    let changed = git(dir, ["--no-optional-locks", "status", "--porcelain"])?.lines().filter(|l| !l.is_empty()).count() as u32;
    let has_remote = git(dir, ["remote"])?.lines().any(|r| r == "origin");
    let upstream = exists(dir, "@{u}");
    let ahead = if upstream {
        count(dir, "@{u}..HEAD")
    } else if has_remote && exists(dir, "HEAD") {
        git(dir, ["rev-list", "--count", "HEAD", "--not", "--remotes=origin"])
            .ok()
            .and_then(|n| n.trim().parse().ok())
            .unwrap_or(0)
    } else {
        0
    };
    let behind = match &base {
        Some(b) if exists(dir, &format!("refs/remotes/origin/{b}")) => count(dir, &format!("HEAD..origin/{b}")),
        _ => 0,
    };
    let behind_upstream = if upstream { count(dir, "HEAD..@{u}") } else { 0 };
    let unmerged = match &base {
        Some(b) if exists(dir, &format!("refs/remotes/origin/{b}")) => count(dir, &format!("origin/{b}..HEAD")),
        Some(b) if exists(dir, &format!("refs/heads/{b}")) => count(dir, &format!("{b}..HEAD")),
        _ => 0,
    };
    let merging = exists(dir, "MERGE_HEAD");
    Ok(GitState {
        branch,
        base,
        changed,
        has_remote,
        upstream,
        ahead,
        behind,
        behind_upstream,
        merging,
        clashes: if merging { clashes(dir) } else { Vec::new() },
        unmerged,
        head: git(dir, ["rev-parse", "HEAD"]).unwrap_or_default(),
        last_subject: git(dir, ["log", "-1", "--format=%s"]).unwrap_or_default(),
        github: github && has_remote,
    })
}

/// Stages everything and commits it with the user's message. Returns the
/// new commit's short hash.
pub fn commit(dir: &Path, message: &str) -> Result<String, String> {
    let message = message.trim();
    if message.is_empty() {
        return Err("Type a commit message first".into());
    }
    git(dir, ["add", "-A"])?;
    git(dir, ["commit", "-q", "-m", message])?;
    git(dir, ["rev-parse", "--short", "HEAD"])
}

/// Pushes the branch to `origin` and sets it as the upstream.
pub fn push(dir: &Path, branch: &str) -> Result<(), String> {
    git(dir, ["push", "-q", "-u", "origin", branch]).map(|_| ())
}

fn remote_tracking_ref(dir: &Path, branch: &str) -> Option<String> {
    if exists(dir, "@{u}") {
        Some("@{u}".to_string())
    } else {
        let remote_branch = format!("origin/{branch}");
        exists(dir, &remote_branch).then_some(remote_branch)
    }
}

fn unpushed_commits(dir: &Path) -> u32 {
    if exists(dir, "@{u}") {
        count(dir, "@{u}..HEAD")
    } else if exists(dir, "HEAD") {
        git(dir, ["rev-list", "--count", "HEAD", "--not", "--remotes=origin"])
            .ok()
            .and_then(|n| n.trim().parse().ok())
            .unwrap_or(0)
    } else {
        0
    }
}

/// Fetches `origin`, merges any unpulled upstream commits into `branch` (leaving
/// clashes half-merged for the user to resolve or cancel), then pushes unpushed
/// commits (or sets upstream for a new branch).
pub fn sync(dir: &Path, branch: &str) -> Result<SyncOutcome, String> {
    git(dir, ["fetch", "-q", "origin"])?;
    let pulled = if let Some(remote_ref) = remote_tracking_ref(dir, branch) {
        let n = count(dir, &format!("HEAD..{remote_ref}"));
        if n > 0 {
            if let Err(e) = git(dir, ["merge", "-q", "--no-edit", &remote_ref]) {
                let files = clashes(dir);
                if files.is_empty() {
                    return Err(e);
                }
                return Ok(SyncOutcome::Clash(files));
            }
        }
        n
    } else {
        0
    };
    let pushed = unpushed_commits(dir);
    if pushed > 0 || !exists(dir, "@{u}") {
        push(dir, branch)?;
    }
    Ok(SyncOutcome::Clean { pulled, pushed })
}

/// Fetches `origin` and, if the branch is behind `origin/<base>`, merges that
/// in. On clashes the merge is left half done for the user to choose: ask
/// the agent to resolve it, or `abort_merge`.
pub fn catch_up(dir: &Path, base: &str) -> Result<CatchUp, String> {
    git(dir, ["fetch", "-q", "origin"])?;
    let theirs = format!("origin/{base}");
    if !exists(dir, &theirs) || count(dir, &format!("HEAD..{theirs}")) == 0 {
        return Ok(CatchUp::Clean);
    }
    match git(dir, ["merge", "-q", "--no-edit", &theirs]) {
        Ok(_) => Ok(CatchUp::Clean),
        Err(e) => {
            let files = clashes(dir);
            if files.is_empty() { Err(e) } else { Ok(CatchUp::Clash(files)) }
        }
    }
}

/// Undoes a half-done merge.
pub fn abort_merge(dir: &Path) -> Result<(), String> {
    git(dir, ["merge", "--abort"]).map(|_| ())
}

/// Fast-forwards the main folder to `origin/<base>`. Refuses when it is on
/// another branch or has uncommitted edits to tracked files.
pub fn pull_ff(repo_root: &Path, base: &str) -> Result<(), String> {
    let on = git(repo_root, ["symbolic-ref", "--short", "-q", "HEAD"]).unwrap_or_default();
    if on != base {
        let on = if on.is_empty() { "no branch".to_string() } else { on };
        return Err(format!("The main folder is on {on}, not {base}"));
    }
    if !git(repo_root, ["status", "--porcelain", "--untracked-files=no"])?.is_empty() {
        return Err("The main folder has uncommitted edits".into());
    }
    git(repo_root, ["pull", "-q", "--ff-only", "origin", base]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A scratch repo on `main` with one commit, pushed to a bare `origin`.
    struct Repo {
        dir: PathBuf,
        root: PathBuf,
        origin: PathBuf,
    }

    impl Repo {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("tilde-gitops-{}", uuid::Uuid::new_v4().simple()));
            std::fs::create_dir_all(&dir).unwrap();
            let dir = crate::worktree::canonical(&dir).unwrap();
            let root = dir.join("app");
            let origin = dir.join("origin.git");
            std::fs::create_dir_all(&root).unwrap();
            git(&dir, ["init", "-q", "--bare", "-b", "main", "origin.git"]).unwrap();
            let repo = Repo { dir, root, origin };
            repo.git(&["init", "-q", "-b", "main"]);
            repo.setup(&repo.root);
            repo.write("a.txt", "one\n");
            repo.git(&["add", "-A"]);
            repo.git(&["commit", "-qm", "init"]);
            repo.git(&["remote", "add", "origin", repo.origin.to_str().unwrap()]);
            repo.git(&["push", "-q", "-u", "origin", "main"]);
            repo
        }
        fn setup(&self, dir: &Path) {
            if dir.join(".git").exists() {
                for (k, v) in [("core.autocrlf", "false"), ("user.name", "t"), ("user.email", "t@t")] {
                    git(dir, ["config", k, v]).unwrap();
                }
            }
        }
        fn git(&self, args: &[&str]) -> String {
            git(&self.root, args).unwrap()
        }
        fn write(&self, rel: &str, text: &str) {
            std::fs::write(self.root.join(rel), text).unwrap();
        }
        /// A second clone that lands a commit on `branch` at origin.
        fn land_on(&self, branch: &str, file: &str, text: &str) {
            let other = self.dir.join(format!("other-{}", uuid::Uuid::new_v4().simple()));
            git(&self.dir, ["clone", "-q", "-b", branch, self.origin.to_str().unwrap(), other.to_str().unwrap()]).unwrap();
            self.setup(&other);
            std::fs::write(other.join(file), text).unwrap();
            git(&other, ["add", "-A"]).unwrap();
            git(&other, ["commit", "-qm", "theirs"]).unwrap();
            git(&other, ["push", "-q", "origin", branch]).unwrap();
        }
        /// A second clone that lands a commit on origin's main.
        fn land_on_main(&self, file: &str, text: &str) {
            self.land_on("main", file, text);
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn state_counts_changes_and_unpushed_commits() {
        let repo = Repo::new();
        repo.git(&["checkout", "-q", "-b", "feature"]);
        let s = state(&repo.root, Some("main"), true).unwrap();
        assert_eq!(s.branch.as_deref(), Some("feature"));
        assert_eq!(s.base.as_deref(), Some("main"));
        assert!(s.has_remote && !s.upstream && s.github);
        assert_eq!((s.changed, s.ahead, s.behind), (0, 0, 0));

        repo.write("a.txt", "two\n");
        repo.write("new.txt", "new\n");
        assert_eq!(state(&repo.root, Some("main"), true).unwrap().changed, 2);

        let hash = commit(&repo.root, "  Change a  ").unwrap();
        assert!(!hash.is_empty());
        let s = state(&repo.root, Some("main"), true).unwrap();
        assert_eq!((s.changed, s.ahead, s.unmerged), (0, 1, 1));
        assert_eq!(s.last_subject, "Change a");

        push(&repo.root, "feature").unwrap();
        let s = state(&repo.root, Some("main"), true).unwrap();
        assert!(s.upstream);
        assert_eq!(s.ahead, 0);
    }

    #[test]
    fn commit_needs_a_message_and_something_to_commit() {
        let repo = Repo::new();
        assert!(commit(&repo.root, "   ").is_err());
        assert!(commit(&repo.root, "nothing").is_err());
    }

    #[test]
    fn catch_up_merges_main_cleanly() {
        let repo = Repo::new();
        repo.git(&["checkout", "-q", "-b", "feature"]);
        repo.write("b.txt", "mine\n");
        commit(&repo.root, "mine").unwrap();
        repo.land_on_main("a.txt", "theirs\n");
        assert_eq!(catch_up(&repo.root, "main").unwrap(), CatchUp::Clean);
        let s = state(&repo.root, Some("main"), true).unwrap();
        assert_eq!(s.behind, 0);
        assert!(!s.merging);
    }

    #[test]
    fn catch_up_stops_on_clashes_and_abort_undoes_it() {
        let repo = Repo::new();
        repo.git(&["checkout", "-q", "-b", "feature"]);
        repo.write("a.txt", "mine\n");
        commit(&repo.root, "mine").unwrap();
        repo.land_on_main("a.txt", "theirs\n");
        assert_eq!(catch_up(&repo.root, "main").unwrap(), CatchUp::Clash(vec!["a.txt".into()]));
        let s = state(&repo.root, Some("main"), true).unwrap();
        assert!(s.merging);
        assert_eq!(s.clashes, vec!["a.txt".to_string()]);

        abort_merge(&repo.root).unwrap();
        let s = state(&repo.root, Some("main"), true).unwrap();
        assert!(!s.merging);
        assert_eq!(s.changed, 0);
    }

    #[test]
    fn pull_refuses_off_base_or_dirty_and_fast_forwards_otherwise() {
        let repo = Repo::new();
        repo.land_on_main("a.txt", "theirs\n");

        repo.git(&["checkout", "-q", "-b", "elsewhere"]);
        assert!(pull_ff(&repo.root, "main").unwrap_err().contains("elsewhere"));
        repo.git(&["checkout", "-q", "main"]);

        repo.write("a.txt", "dirty\n");
        assert!(pull_ff(&repo.root, "main").unwrap_err().contains("uncommitted"));
        repo.git(&["checkout", "--", "a.txt"]);

        pull_ff(&repo.root, "main").unwrap();
        assert_eq!(std::fs::read_to_string(repo.root.join("a.txt")).unwrap(), "theirs\n");
    }

    #[test]
    fn sync_pulls_merges_and_pushes_cleanly() {
        let repo = Repo::new();
        repo.git(&["checkout", "-q", "-b", "feature"]);
        repo.write("mine.txt", "mine\n");
        commit(&repo.root, "mine").unwrap();
        assert_eq!(sync(&repo.root, "feature").unwrap(), SyncOutcome::Clean { pulled: 0, pushed: 1 });
        let s = state(&repo.root, Some("main"), true).unwrap();
        assert!(s.upstream);
        assert_eq!((s.ahead, s.behind_upstream), (0, 0));

        repo.land_on("feature", "theirs.txt", "theirs\n");
        repo.write("mine2.txt", "mine2\n");
        commit(&repo.root, "mine2").unwrap();
        assert_eq!(sync(&repo.root, "feature").unwrap(), SyncOutcome::Clean { pulled: 1, pushed: 2 });
        let s = state(&repo.root, Some("main"), true).unwrap();
        assert_eq!((s.ahead, s.behind_upstream), (0, 0));
        assert_eq!(std::fs::read_to_string(repo.root.join("theirs.txt")).unwrap(), "theirs\n");
    }

    #[test]
    fn sync_stops_on_clashes_without_pushing() {
        let repo = Repo::new();
        repo.git(&["checkout", "-q", "-b", "feature"]);
        repo.write("shared.txt", "base\n");
        commit(&repo.root, "base").unwrap();
        push(&repo.root, "feature").unwrap();

        repo.land_on("feature", "shared.txt", "theirs\n");
        repo.write("shared.txt", "mine\n");
        commit(&repo.root, "mine").unwrap();

        assert_eq!(sync(&repo.root, "feature").unwrap(), SyncOutcome::Clash(vec!["shared.txt".into()]));
        let s = state(&repo.root, Some("main"), true).unwrap();
        assert!(s.merging);
        assert_eq!(s.clashes, vec!["shared.txt".to_string()]);
        assert_eq!(s.behind_upstream, 1);
        assert_eq!(s.ahead, 1);
    }
}
