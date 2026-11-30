//! The git buttons in the chat info panel, for one chat: its folder's state,
//! and the actions the user clicks (commit, push, open a pull request, merge
//! it, pull main). The app runs them itself; the agent is told afterwards
//! with the chat's next message. See PLAN.md, "Git buttons".

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{SessionManager, blocking};
use crate::gitops::{self, CatchUp, GitState};
use crate::worktree::{self, PrInfo};

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitAction {
    Commit,
    Push,
    OpenPr,
    Merge,
    AbortMerge,
    PullMain,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitOutcome {
    Done { state: Option<GitState> },
    /// Merging the base in stopped on clashes in these files.
    Clash { files: Vec<String> },
}

/// Where a chat's git buttons act.
struct Place {
    /// The chat's folder: its worktree, or the project folder.
    folder: PathBuf,
    /// The main repo's top folder (the main folder).
    repo_root: PathBuf,
    /// The branch the chat started from.
    base_hint: Option<String>,
    prs: Vec<PrInfo>,
}

impl SessionManager {
    /// Where the chat's git buttons act. None outside a repo, or while its
    /// worktree is put away.
    async fn git_place(&self, session_id: &str) -> Result<Option<Place>, String> {
        let git = self.0.store.chat_git(session_id)?.ok_or("That chat no longer exists")?;
        if let Some(wt) = git.worktree.clone().filter(|_| git.status.is_some()) {
            if git.status.as_deref() != Some("live") || !wt.path.join(".git").exists() {
                return Ok(None);
            }
            return Ok(Some(Place {
                folder: wt.work_path(),
                repo_root: wt.repo_root.clone(),
                base_hint: wt.base_branch.clone().or(git.start_branch),
                prs: git.prs,
            }));
        }
        let folder = PathBuf::from(&git.project_path);
        let at = folder.clone();
        let Some((repo_root, _)) = blocking(move || worktree::repo_of(&at)).await else {
            return Ok(None);
        };
        Ok(Some(Place {
            folder,
            repo_root,
            base_hint: git.start_branch,
            prs: git.prs,
        }))
    }

    async fn read_state(place: &Place) -> Result<GitState, String> {
        let (folder, root, hint) = (place.folder.clone(), place.repo_root.clone(), place.base_hint.clone());
        blocking(move || gitops::state(&folder, hint.as_deref(), crate::github::can_ask(&root))).await
    }

    /// The chat's git state for its git section. None when it has none.
    pub async fn git_state(&self, session_id: &str) -> Result<Option<GitState>, String> {
        match self.git_place(session_id).await? {
            Some(place) => Self::read_state(&place).await.map(Some),
            None => Ok(None),
        }
    }

    /// Runs one git button for the chat. Refused while its agent is working.
    /// `text`: the commit message or pull request title; `body`: the pull
    /// request's body.
    pub async fn git_action(
        &self,
        session_id: &str,
        action: GitAction,
        text: Option<String>,
        body: Option<String>,
    ) -> Result<GitOutcome, String> {
        if self.is_busy(session_id) {
            return Err("The agent is working; wait for it to finish".into());
        }
        let place = self.git_place(session_id).await?.ok_or("This chat has no git folder right now")?;
        let state = Self::read_state(&place).await?;
        let folder = place.folder.clone();
        let base = state.base.clone();
        let need_base = || base.clone().ok_or_else(|| "There's no main branch to work against".to_string());
        let need_branch = || state.branch.clone().ok_or_else(|| "The folder is on no branch".to_string());

        let note = match action {
            GitAction::Commit => {
                let message = text.unwrap_or_default();
                let at = folder.clone();
                let msg = message.clone();
                let hash = blocking(move || gitops::commit(&at, &msg)).await?;
                format!("The user committed \"{}\" ({hash}) from the app.", message.trim())
            }
            GitAction::Push => {
                let branch = need_branch()?;
                let (at, b) = (folder.clone(), branch.clone());
                blocking(move || gitops::push(&at, &b)).await?;
                format!("The user pushed {branch} from the app.")
            }
            GitAction::OpenPr => {
                let (branch, base) = (need_branch()?, need_base()?);
                if branch == base {
                    return Err(format!("This folder is on {base} itself; there's nothing to open a pull request from"));
                }
                let (at, title, body) = (folder.clone(), text.unwrap_or_default(), body.unwrap_or_default());
                let (b, base_for) = (branch.clone(), base.clone());
                let url = blocking(move || crate::github::open_pr(&at, &base_for, &b, &title, &body)).await?;
                let lookup = self.0.pr_lookup.by_url.clone();
                let link = url.clone();
                let pr = blocking(move || lookup(&link)).await.ok().flatten();
                if let Some(pr) = &pr {
                    self.save_pr(session_id, pr);
                }
                match pr {
                    Some(pr) => format!("The user opened pull request #{} ({url}) from the app.", pr.number),
                    None => format!("The user opened a pull request ({url}) from the app."),
                }
            }
            GitAction::Merge => {
                let (branch, base) = (need_branch()?, need_base()?);
                if state.changed > 0 {
                    return Err("Commit the changes first".into());
                }
                let pr = place
                    .prs
                    .iter()
                    .rev()
                    .find(|pr| pr.branch == branch && matches!(pr.state.as_str(), "open" | "draft"))
                    .cloned()
                    .ok_or_else(|| format!("There's no open pull request for {branch}"))?;
                if pr.state == "draft" {
                    return Err(format!("Pull request #{} is a draft; mark it ready on GitHub first", pr.number));
                }
                let (at, base_for) = (folder.clone(), base.clone());
                if let CatchUp::Clash(files) = blocking(move || gitops::catch_up(&at, &base_for)).await? {
                    return Ok(GitOutcome::Clash { files });
                }
                let (at, b) = (folder.clone(), branch.clone());
                blocking(move || gitops::push(&at, &b)).await?;
                let at = folder.clone();
                let number = pr.number;
                blocking(move || crate::github::merge_pr(&at, number)).await?;
                self.refresh_prs(session_id).await;
                format!("The user merged pull request #{number} ({branch} into {base}) from the app.")
            }
            GitAction::AbortMerge => {
                let at = folder.clone();
                blocking(move || gitops::abort_merge(&at)).await?;
                format!(
                    "The user cancelled merging {} into this branch because of clashes.",
                    base.as_deref().unwrap_or("main")
                )
            }
            GitAction::PullMain => {
                let base = need_base()?;
                if self.main_folder_busy(&place.repo_root) {
                    return Err("A chat working in the main folder is mid-turn; try again when it's done".into());
                }
                let (root, base_for) = (place.repo_root.clone(), base.clone());
                blocking(move || gitops::pull_ff(&root, &base_for)).await?;
                format!("The user pulled {base} into the main folder from the app.")
            }
        };
        let _ = self.0.store.add_pending_note(session_id, &note);
        let state = match self.git_place(session_id).await? {
            Some(place) => Some(Self::read_state(&place).await?),
            None => None,
        };
        Ok(GitOutcome::Done { state })
    }

    /// Whether any chat working right in `repo_root` (no worktree) is mid-turn.
    fn main_folder_busy(&self, repo_root: &Path) -> bool {
        self.0
            .sessions
            .lock()
            .unwrap()
            .values()
            .any(|s| s.busy && s.repo_root.as_deref() == Some(repo_root))
    }
}
