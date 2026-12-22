//! The app's backend as a terminal runs it: the same store, agents and
//! session manager as the window's (see `run` in `lib.rs`), with no window
//! and none of the side panel's tools. Chat events come out of a channel.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::sync::mpsc;

use crate::agent::antigravity::AntigravityAdapter;
use crate::agent::claude_code::ClaudeCodeAdapter;
use crate::agent::codex::CodexAdapter;
use crate::agent::cursor::CursorAdapter;
use crate::agent::{self, Agents};
use crate::chats::{self, Chats};
use crate::events::Envelope;
use crate::home::{self, Home};
use crate::notes::Notes;
use crate::sessions::{Out, SessionManager};
use crate::store::{SessionRow, Store};
use crate::{log, setup, skills};

use super::Which;

pub struct Core {
    pub store: Arc<Store>,
    pub sessions: SessionManager,
    /// Every agent and where its program is, for what is asked of an agent
    /// outside a chat: its models, its commands, signing in.
    pub agents: Agents,
    /// The connected agents whose programs were found, in `agent::ALL`'s order.
    pub connected: Vec<String>,
    /// Every chat's events, as the window gets them.
    pub events: mpsc::UnboundedReceiver<Envelope>,
}

impl Core {
    /// Opens the user's data and finds their agents. Looks through the
    /// user's shell for the agents' programs, so call it off the main thread.
    pub fn start() -> Result<Core, String> {
        let dir = data_dir()?;
        let store = Arc::new(Store::open(&dir)?);
        let home = Home::resolve(&dir);
        log::init(&home.logs_dir());
        crate::log_info!("cli", "started {} in a terminal", env!("CARGO_PKG_VERSION"));

        let agents = Agents::default();
        agents.add(agent::CLAUDE, Arc::new(ClaudeCodeAdapter), None);
        agents.add(agent::CURSOR, Arc::new(CursorAdapter), None);
        agents.add(agent::CODEX, Arc::new(CodexAdapter), None);
        agents.add(agent::ANTIGRAVITY, Arc::new(AntigravityAdapter), None);
        // Someone who never opened the window has connected nothing, and
        // nothing is saved for them here: the window's first run still asks.
        let fresh = setup::load_connected_agents(&store).is_none()
            && store.sidebar().unwrap_or_default().is_empty()
            && store.trash().unwrap_or_default().is_empty();
        let connected = if fresh { Vec::new() } else { setup::check(&store, &agents, None)?.agents };
        Ok(Self::with(store, agents, connected, dir, home))
    }

    /// The backend over a store and agents already made (tests bring their own).
    pub fn with(store: Arc<Store>, agents: Agents, connected: Vec<String>, dir: PathBuf, home: Home) -> Core {
        let (tx, events) = mpsc::unbounded_channel();
        let out: Out = Arc::new(move |envelope: Envelope| {
            let _ = tx.send(envelope);
        });
        let sessions = SessionManager::for_terminal(agents.clone(), store.clone(), out, dir, home);
        // Of the app's own tools, a terminal has the ones that need no side
        // panel: the project's earlier chats, and the imported skills.
        let chats = Chats::new(store.clone(), Arc::new(Notes::for_store(sessions.home().clone(), store.clone())));
        let skills = sessions.skills().clone();
        sessions.set_app_tools(Arc::new(move |chat_id: &str, project: &str| {
            let mut tools = vec![chats::app_tools(&chats, chat_id, project)];
            tools.extend(skills::app_tools(&skills));
            tools
        }));
        Core {
            store,
            sessions,
            agents,
            connected,
            events,
        }
    }
}

/// The folder Tilde keeps its data in: the window's own, so both see the
/// same chats.
pub fn data_dir() -> Result<PathBuf, String> {
    match home::app_env("DATA_DIR") {
        Some(dir) => Ok(PathBuf::from(dir)),
        None => Ok(home::data_folder(&home::system_data_dir().ok_or("Can't find the folder Tilde keeps its data in")?)),
    }
}

/// The saved chat a run opens, or None for a new one. A chat is looked for
/// in `project` first; an ID from `tilde list --all` finds its chat in any
/// project, and the chat then runs in its own.
pub fn chat_for(store: &Store, project: &Path, which: &Which) -> Result<Option<SessionRow>, String> {
    let project = project.to_string_lossy();
    match which {
        Which::New | Which::Saved(None) => Ok(None),
        Which::Latest => match store.recent_chats(&project, "", 1)?.pop() {
            Some(chat) => Ok(Some(chat)),
            None => Err("there is no chat in this folder's project yet.".to_string()),
        },
        Which::Saved(Some(id)) => {
            let id = id.trim().to_lowercase();
            if let Ok(chat) = store.find_chat(&project, &id, "") {
                return Ok(Some(chat));
            }
            let mut found: Vec<SessionRow> = store.sidebar()?.into_iter().flat_map(|p| p.sessions).filter(|chat| chat.id.starts_with(&id)).collect();
            match found.len() {
                0 => Err(format!("no chat's ID starts with {id}. `tilde list --all` shows them.")),
                1 => Ok(found.pop()),
                _ => Err(format!("more than one chat's ID starts with {id}. Give more of it.")),
            }
        }
    }
}

/// A folder as the shell would show it: the home folder as `~`.
pub fn shown_path(path: &Path) -> String {
    match home::user_home().and_then(|home| path.strip_prefix(&home).ok().map(Path::to_path_buf)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => path.display().to_string(),
    }
}

/// The project a chat started in `folder` belongs to: `folder` itself, or
/// the nearest folder above it that is a project already, so `tilde` typed
/// deep inside a repo joins that repo's chats. The user's home folder and
/// what is above it only count when `folder` is that very folder: a project
/// made of the home folder once must not swallow everything under it.
pub fn project_for(store: &Store, folder: &Path) -> PathBuf {
    let home = home::user_home();
    let known = |path: &Path| store.has_project(&path.to_string_lossy()).unwrap_or(false);
    folder
        .ancestors()
        .take_while(|above| *above == folder || !home.as_deref().is_some_and(|home| home.starts_with(above)))
        .find(|above| known(above))
        .unwrap_or(folder)
        .to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_chat_is_found_by_the_start_of_its_id_here_or_in_another_project() {
        let dir = std::env::temp_dir().join(format!("tilde-cli-core-{}", uuid::Uuid::new_v4()));
        let store = Store::open(&dir).unwrap();
        let (here, there) = (Path::new("/repo/here"), Path::new("/repo/there"));
        assert_eq!(chat_for(&store, here, &Which::New), Ok(None));
        assert!(chat_for(&store, here, &Which::Latest).unwrap_err().contains("no chat"));

        store.touch_session("aaaa1111-0000", "/repo/here", "first", "default", "default").unwrap();
        store.touch_session("aaaa2222-0000", "/repo/here", "second", "default", "default").unwrap();
        store.touch_session("bbbb3333-0000", "/repo/there", "elsewhere", "default", "default").unwrap();
        let found = |which: Which| chat_for(&store, here, &which).map(|chat| chat.map(|chat| chat.title));

        assert_eq!(found(Which::Saved(Some("aaaa1".into()))), Ok(Some("first".into())));
        assert_eq!(found(Which::Saved(Some("AAAA2222".into()))), Ok(Some("second".into())));
        // Another project's chat, by an ID no chat here starts with.
        assert_eq!(found(Which::Saved(Some("bbbb".into()))), Ok(Some("elsewhere".into())));
        assert!(found(Which::Saved(Some("aaaa".into()))).unwrap_err().contains("more than one"));
        assert!(found(Which::Saved(Some("cccc".into()))).unwrap_err().contains("no chat's ID starts with cccc"));
        // Without an ID the user picks from a list: nothing is opened yet.
        assert_eq!(found(Which::Saved(None)), Ok(None));
        assert_eq!(chat_for(&store, there, &Which::Latest).unwrap().unwrap().title, "elsewhere");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_under_home_is_shown_with_a_tilde() {
        let Some(home) = home::user_home() else {
            return;
        };
        assert_eq!(shown_path(&home), "~");
        assert_eq!(shown_path(&home.join("code")), format!("~{}code", std::path::MAIN_SEPARATOR));
        let outside = if cfg!(windows) { r"Q:\elsewhere" } else { "/elsewhere" };
        assert_eq!(shown_path(Path::new(outside)), outside);
    }

    #[test]
    fn a_folder_inside_a_project_joins_it() {
        let dir = std::env::temp_dir().join(format!("tilde-cli-core-{}", uuid::Uuid::new_v4()));
        let store = Store::open(&dir).unwrap();
        let repo = dir.join("repo");
        let deep = repo.join("src").join("lib");
        std::fs::create_dir_all(&deep).unwrap();
        // No project yet: the folder itself.
        assert_eq!(project_for(&store, &deep), deep);

        store.touch_session("chat-1", &repo.to_string_lossy(), "hi", "default", "default").unwrap();
        assert_eq!(project_for(&store, &deep), repo);
        assert_eq!(project_for(&store, &repo), repo);
        // A folder beside it is its own.
        assert_eq!(project_for(&store, &dir.join("other")), dir.join("other"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The whole backend with a stand-in agent and no terminal: a message
    /// goes out, and what the agent says comes back through the channel and
    /// reads as a chat, up to the end of the turn.
    #[tokio::test]
    async fn a_message_runs_a_turn_and_the_reply_comes_out_as_a_chat() {
        use super::super::view::View;
        use crate::events::{AgentEvent, Block, SessionState};
        use crate::sessions::tests::{Fake, fake_agents};

        let dir = std::env::temp_dir().join(format!("tilde-cli-core-{}", uuid::Uuid::new_v4()));
        let store = Arc::new(Store::open(&dir).unwrap());
        let fake = Arc::new(Fake::default());
        let home = Home::new(dir.join("home"));
        let mut core = Core::with(store.clone(), fake_agents(&fake), vec![agent::CLAUDE.to_string()], dir.clone(), home);
        let repo = dir.join("repo");

        let mut view = View::new(60, &repo.to_string_lossy());
        let mut printed = view.user_message("What is in here?");
        core.sessions
            .send_message("c1", agent::CLAUDE, repo.clone(), Some("default".into()), Some("default".into()), None, "What is in here?", &[], "m1", &[])
            .await
            .unwrap();
        assert_eq!(fake.told(), vec!["say What is in here?"]);

        let read = repo.join("notes.md").to_string_lossy().into_owned();
        fake.says(AgentEvent::AssistantBlock {
            message_id: "a1".into(),
            block: Block::ToolCall {
                tool_id: "t1".into(),
                name: "Read".into(),
                input: serde_json::json!({ "file_path": read }),
            },
            parent_tool_id: None,
        });
        fake.says(AgentEvent::ToolResult {
            tool_id: "t1".into(),
            content: serde_json::json!("# Notes"),
            is_error: false,
            parent_tool_id: None,
        });
        fake.says(AgentEvent::AssistantBlock {
            message_id: "a2".into(),
            block: Block::Text { text: "Only **notes.md**.".into() },
            parent_tool_id: None,
        });
        fake.says(AgentEvent::TurnEnded { ok: true, duration_ms: None });
        fake.says(AgentEvent::Status { state: SessionState::Idle });

        let mut ended = false;
        while let Ok(envelope) = core.events.try_recv() {
            assert_eq!(envelope.session_id, "c1");
            ended |= matches!(envelope.event, AgentEvent::TurnEnded { ok: true, .. });
            printed.extend(view.handle(&envelope.event, false));
        }
        assert!(ended, "the turn's end came out");
        assert!(!view.busy());
        let shown = printed.iter().map(|line| line.text()).collect::<Vec<_>>().join("\n");
        let (asked, read, said) = (shown.find("What is in here?"), shown.find("notes.md"), shown.find("Only notes.md."));
        assert!(asked < read && read < said && asked.is_some(), "{shown}");

        // The chat is saved as the window saves one, in the folder it was sent from.
        let chat = store.session("c1").unwrap().unwrap();
        assert_eq!(chat.project_path, repo.to_string_lossy());
        assert!(store.events("c1").unwrap().len() >= 4);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
