//! A side chat moved to the sidebar: it becomes an ordinary chat. The side
//! chat's own session with its agent (the copy it made of its chat) is the
//! new chat's session, so the agent keeps everything it knew; what was said
//! in the side chat is the new chat's history, under a line saying where it
//! came from. Nothing links the two chats after that. The user can do this
//! at any time; the agent asks for it when it is asked for work a side chat
//! can't do (`side_chat::SERVER`). See PLAN.md, "Side chat to sidebar".

use std::path::Path;

use super::{SessionManager, blocking};
use crate::events::AgentEvent;
use crate::side_chat::{self, SideChats};
use crate::worktree;

/// Added to the note when the user moved the side chat because its agent
/// asked: the request that needed it is still waiting.
const GO_ON: &str = "Now do what the user asked for.";

/// What the agent is told once it runs as a chat of its own. `read_in`: the
/// folder the side chat read files in, when it was another chat's worktree.
fn moved_note(folder: &Path, read_in: Option<&Path>) -> String {
    let mut note = format!(
        "The user moved this side chat into a chat of its own, so it is an ordinary chat now. What you were \
         told about being a side chat no longer holds: you can change files and run commands, and needn't \
         answer briefly. You work in {} now.",
        folder.display()
    );
    if let Some(read_in) = read_in {
        note.push_str(&format!(
            " The files you read before were in {}, the worktree of the chat this one came from: read them \
             again here before you rely on them, and change nothing there.",
            read_in.display()
        ));
    }
    note
}

impl SessionManager {
    /// Makes a chat of a side chat and returns the new chat's ID.
    /// `project_path` is the window's word for the project, used when the
    /// side chat's chat was never saved. `go_on`: the agent asked for this
    /// and waits, so it is told at once and carries on; otherwise it hears
    /// with the user's next message.
    pub async fn adopt_side(
        &self,
        sides: &SideChats,
        side_id: &str,
        project_path: &Path,
        go_on: bool,
    ) -> Result<String, String> {
        let store = &self.0.store;
        let parent = side_chat::chat_of(side_id)?.to_string();
        let parent_row = store.session(&parent)?;
        let project = match &parent_row {
            Some(row) => row.project_path.clone(),
            None => project_path.to_string_lossy().into_owned(),
        };
        // Where the side chat read files: its chat's worktree while that is there.
        let read_in = store
            .chat_git(&parent)
            .ok()
            .flatten()
            .and_then(|g| g.worktree.filter(|_| g.status.as_deref() == Some("live")))
            .map(|wt| wt.work_path())
            .filter(|path| path.as_path() != Path::new(&project));

        let taken = sides.take(side_id).await?;
        // The chat's own picks carry over when it runs on the same agent. A
        // chat that was planning doesn't make its side chat plan too.
        let same = parent_row.as_ref().filter(|row| row.agent == taken.agent);
        let mode = same.map(|row| row.mode.as_str()).filter(|mode| *mode != "plan").unwrap_or("default").to_string();
        let model = taken.model.clone().or_else(|| same.map(|row| row.model.clone())).unwrap_or_else(|| "default".into());
        let effort = taken.effort.clone().or_else(|| same.map(|row| row.effort.clone()));

        let id = uuid::Uuid::new_v4().to_string();
        let saved = (|| {
            store.touch_session(&id, &project, &taken.first, &mode, &model)?;
            store.set_agent(&id, &taken.agent)?;
            store.set_agent_session_id(&id, &taken.agent_session_id)?;
            if let Some(effort) = &effort {
                store.set_effort(&id, effort)?;
            }
            if let Some(title) = &taken.title {
                store.set_generated_title(&id, title)?;
            }
            store.set_retell(&id, true)?;
            let title = parent_row.as_ref().map(|row| row.title.clone()).unwrap_or_default();
            store.append_event(&id, &AgentEvent::FromSide { title })?;
            for event in &taken.log {
                store.append_event(&id, event)?;
            }
            Ok::<(), String>(())
        })();
        if let Err(e) = saved {
            // Nothing half made is left behind.
            let _ = store.delete_session(&id);
            sides.discard(&taken);
            return Err(e);
        }
        crate::log_info!(&crate::log::chat_area(&id), "made from a side chat of {parent}");

        // Like any new chat, it starts from where the project's folder is now.
        let folder = Path::new(&project).to_path_buf();
        if let Some((branch, commit)) = blocking(move || worktree::head_of(&folder)).await {
            let _ = store.set_start(&id, branch.as_deref(), &commit);
        }
        // Moved before its title came: written now, from the same question.
        if taken.title.is_none() {
            if let Ok((adapter, binary)) = self.0.agents.get(&taken.agent) {
                self.0.sessions.lock().unwrap().entry(id.clone()).or_default().titling = true;
                self.write_title(&id, adapter, binary, &taken.first);
            }
        }

        let note = moved_note(Path::new(&project), read_in.as_deref());
        if go_on {
            match self.send_note(&id, &format!("{note} {GO_ON}")).await {
                Ok(()) => return Ok(id),
                // The chat is there all the same; the agent hears with the next message.
                Err(e) => crate::log_warn!(&crate::log::chat_area(&id), "couldn't carry on after the move: {e}"),
            }
        }
        store.add_pending_note(&id, &note)?;
        Ok(id)
    }
}
