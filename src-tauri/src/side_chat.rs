//! Side chats: small read-only conversations beside a chat, opened with
//! `/btw` or the side chat view's +. A chat may have several, one per tab;
//! each runs on the chat's agent, starts as a copy of the chat as it is then
//! and goes its own way. The copy is the agent's own fork (Claude Code,
//! Codex), or a copy of its saved files the app makes (Cursor, Antigravity).
//! When neither works, the side chat starts fresh and reads the chat with
//! the app's earlier-chats tool first.
//! Nothing is saved by the app: a side chat's events go to the window under
//! its own id, `<chat id>#side-<tab>`, and are gone when it ends. Its process
//! closes after the same idle time as a chat's and resumes on the next
//! question, so a forgotten side chat costs no memory. Ending it deletes the
//! agent's saved copy too, and copies a crash left behind are deleted at the
//! next start. Each running Tilde keeps its own list of copies, so a second
//! one (a test build on the same data folder) never deletes the first's. If a
//! side chat's copy is gone anyway, asking it again fails with [`GONE`] and
//! the window moves the question to a new side chat.
//! A side chat can be moved to the sidebar, where it becomes a chat of its
//! own (`take`, then `SessionManager::adopt_side`): its copy is that chat's
//! session from then on, and what it said, kept here in memory until then,
//! is that chat's history. The user can do that at any time; the agent asks
//! for it, with the app's `tilde_side` tool, when it is asked for work that
//! needs changing files or running commands.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::agent::{AgentAdapter, Agents, AppTools, CLAUDE, EventSink, RunningAgent, SideCopy, SideOptions, SpawnOptions};
#[cfg(test)]
use crate::agent::ImagePayload;
use crate::events::{AgentEvent, Block, Decision, Envelope, SessionState};
use crate::home::Home;
use crate::notes::Notes;
use crate::sessions::{Out, configured_idle, chat_folder_for, project_docs_for};
use crate::store::Store;

/// Longest tool result kept in memory, as for chats.
const TOOL_RESULT_MAX_CHARS: usize = 20_000;
/// After a stop, how long to wait before deleting the saved copy, so the
/// process has ended and won't write it again.
const FORGET_AFTER: Duration = Duration::from_secs(7);
/// What separates a chat's id from its side chat's tab in a side chat's id.
const MARK: &str = "#side-";
/// The error when a side chat's saved copy was deleted while it sat idle; the
/// side chat is forgotten. The window knows this text (chat.svelte.ts).
pub const GONE: &str = "side chat gone";
/// The start of each running Tilde's list of copies: `side_copies-<pid>.json`.
/// An older build kept one shared `side_copies.json`.
const COPIES: &str = "side_copies";
/// Shown in a side chat that couldn't copy its chat and reads it instead.
const READS_INSTEAD: &str = "Couldn't copy the chat into this side chat, so it reads the chat first.";
/// How long a side chat's process gets to end before it becomes a chat. A
/// stopped process is killed after 5 seconds.
const STOP_WAIT: Duration = Duration::from_secs(10);

/// The app's tool group for every side chat: asking to become a chat of its own.
pub const SERVER: &str = "tilde_side";
const TOOL: &str = "move";
/// The name the window sees the call by, for every agent.
pub const CALL_NAME: &str = "mcp__tilde_side__move";
/// When to use it, in the instructions.
const WHEN: &str = "This side chat can't change files or run commands, but a chat of its own can. When the \
user asks for work that needs either (creating, editing or deleting a file, running something, committing), \
don't refuse and don't attempt it: call the move tool of the tilde_side server, which asks the user to move \
this side chat into a chat of its own, then end your turn with one line saying you asked. Never call it for \
a question you can answer by reading.";
/// The tool's own description, with the same rule (Cursor hears the
/// instructions only when a conversation starts).
const DESCRIPTION: &str = "Ask the user to move this read-only side chat into a chat of its own, where you \
can change files and run commands. Use it when the user asks for work that needs either, never for a \
question you can answer by reading. The user approves or declines.";
/// What the call returns once the question is on screen. It returns at once,
/// like the worktree tool: Cursor gives up on a tool call after 60 seconds.
const WAITING: &str = "The user is being asked whether to move this side chat into a chat of its own. End \
your turn now. If they agree you'll be told, and can do the work then.";
const ASKED_ALREADY: &str = "The user is already being asked about moving this side chat. End your turn now.";
/// Told with the user's next message after they chose to stay.
const DECLINED: &str = "The user chose to keep this as a side chat, so nothing here can change files or run \
commands. Answer in words.";
/// Told with the message the user wrote instead of answering.
const WROTE_INSTEAD: &str = "The user sent the message below instead of answering whether to move this \
side chat. It is still a side chat: go by the message, and ask again only if it still needs changes.";

/// What a side chat hands over when it becomes a chat of its own.
#[derive(Debug)]
pub struct Taken {
    /// The agent it ran on.
    pub agent: String,
    /// Its own session with that agent: the new chat's from now on.
    pub agent_session_id: String,
    /// Its written title, if it got one.
    pub title: Option<String>,
    /// Its first question.
    pub first: String,
    /// The model and effort it was last asked with, if any were picked.
    pub model: Option<String>,
    pub effort: Option<String>,
    /// What was said in it, as a chat's saved history holds it.
    pub log: Vec<AgentEvent>,
}

fn tools() -> Value {
    json!([{
        "name": TOOL,
        "description": DESCRIPTION,
        "inputSchema": {
            "type": "object",
            "properties": {
                "reason": {
                    "type": "string",
                    "description": "What you would do there, in under ten words. Shown to the user.",
                },
            },
        },
        // As with the worktree tool: Claude Code otherwise defers it.
        "_meta": { "anthropic/alwaysLoad": true },
    }])
}

/// The earlier-chats tool for a side chat that reads its chat: given the
/// chat's ID and project folder.
pub type ChatTools = Arc<dyn Fn(&str, &str) -> AppTools + Send + Sync>;

/// One agent session copied for a side chat, to delete when it ends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Copy {
    agent: String,
    id: String,
}

/// A list entry as saved: earlier builds listed Claude Code's copies by ID alone.
#[derive(Deserialize)]
#[serde(untagged)]
enum Listed {
    Copy(Copy),
    Plain(String),
}

impl From<Listed> for Copy {
    fn from(listed: Listed) -> Self {
        match listed {
            Listed::Copy(copy) => copy,
            Listed::Plain(id) => Copy { agent: CLAUDE.to_string(), id },
        }
    }
}

/// How a side chat's process starts.
enum Start {
    /// Its own session, after an idle close.
    Resume(String),
    /// The agent copies the chat's session itself.
    Fork(String),
    /// The app copied the chat's session; this is the copy.
    Copied(String),
    /// A new session. `read`: the chat has messages it can't see, so it
    /// reads them with the earlier-chats tool first.
    Fresh { read: bool },
}

/// The chat a side chat belongs to, from the side chat's id.
pub fn chat_of(side_id: &str) -> Result<&str, String> {
    match side_id.split_once(MARK) {
        Some((chat, tab)) if !chat.is_empty() && !tab.is_empty() && !tab.contains('#') => Ok(chat),
        _ => Err(format!("Not a side chat: {side_id}")),
    }
}

#[derive(Default)]
struct Side {
    agent: Option<Arc<dyn RunningAgent>>,
    /// The agent it runs on, fixed when it first starts: the chat's then.
    agent_id: Option<String>,
    /// The side chat's own session, once the agent has named it.
    agent_session_id: Option<String>,
    /// The latest process start; events from an older process are ignored.
    /// Unique across all side chats, so a reused id never matches an old process.
    run: u64,
    /// Counts turns started; an idle timer only acts if none started since.
    round: u64,
    /// The side chat got a written title.
    titled: bool,
    /// A title request is running in the background.
    titling: bool,
    /// The written title.
    title: Option<String>,
    /// Its first question, and the model and effort it was last asked with.
    first: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    /// A turn is in progress.
    busy: bool,
    /// What was said in it, as a chat's saved history would hold it: kept so
    /// it can become a chat of its own (`take`).
    log: Vec<AgentEvent>,
    /// The agent's request to become a chat of its own, while it waits for
    /// the user: the ID naming the question on screen.
    ask: Option<String>,
    /// The move tool's latest call, until its question goes on screen, so
    /// the side chat can fold the call under the question.
    move_tool_id: Option<String>,
    /// Something to tell the agent with the user's next message.
    note: Option<&'static str>,
    /// It is becoming a chat of its own: no more questions here.
    moving: bool,
}

struct Inner {
    agents: Agents,
    /// The earlier-chats tool, for side chats that read their chat.
    chat_tools: Mutex<Option<ChatTools>>,
    store: Arc<Store>,
    out: Out,
    /// The chats' notes: a side chat may read its chat's.
    notes: Notes,
    /// By side chat id.
    sides: Mutex<HashMap<String, Side>>,
    /// Side chats ended before their copy was named, with their agent: the
    /// copy is deleted when the name arrives.
    ended: Mutex<HashMap<String, String>>,
    next_run: AtomicU64,
    /// The agents' copies not yet deleted, kept on disk so a crash can't
    /// leave them behind for good.
    copies: Mutex<Vec<Copy>>,
    /// This process's list (`side_copies-<pid>.json`).
    copies_file: PathBuf,
    /// Fixed idle time for tests. None = the chats' setting.
    idle: Option<Option<Duration>>,
    forget_after: Duration,
    stop_wait: Duration,
}

#[derive(Clone)]
pub struct SideChats(Arc<Inner>);

impl SideChats {
    /// `dir` holds each running Tilde's list of the agent's copies still to
    /// delete. Lists left by a Tilde that is no longer running are deleted
    /// now, with their copies; a running one's are left alone.
    pub fn new(agents: Agents, store: Arc<Store>, out: Out, home: Home, dir: &Path) -> Self {
        let pid = std::process::id();
        let chats = Self(Arc::new(Inner {
            agents,
            chat_tools: Mutex::default(),
            notes: Notes::for_store(home, store.clone()),
            store,
            out,
            sides: Mutex::default(),
            ended: Mutex::default(),
            next_run: AtomicU64::new(1),
            copies: Mutex::default(),
            copies_file: dir.join(format!("{COPIES}-{pid}.json")),
            idle: None,
            forget_after: FORGET_AFTER,
            stop_wait: STOP_WAIT,
        }));
        chats.sweep(dir, pid);
        chats
    }

    fn idle_time(&self) -> Option<Duration> {
        self.0.idle.unwrap_or_else(|| configured_idle(&self.0.store))
    }

    /// Set once at startup: the earlier-chats tool.
    pub fn set_chat_tools(&self, tools: ChatTools) {
        *self.0.chat_tools.lock().unwrap() = Some(tools);
    }

    /// Ask a side chat something, starting it (or bringing it back after an
    /// idle close) when it has no process. A new side chat copies its chat,
    /// on the chat's agent; `agent` is the window's word for it, used only
    /// for a chat not saved yet.
    #[allow(clippy::too_many_arguments)]
    pub fn send(
        &self,
        side_id: &str,
        project_path: &Path,
        agent: Option<&str>,
        model: Option<String>,
        effort: Option<String>,
        text: &str,
        message_id: &str,
    ) -> Result<(), String> {
        let chat_id = chat_of(side_id)?;
        let saved = self.0.store.session(chat_id).ok().flatten();
        let recorded = self.0.sides.lock().unwrap().get(side_id).and_then(|s| s.agent_id.clone());
        let agent_id = recorded
            .or_else(|| saved.as_ref().map(|s| s.agent.clone()).filter(|a| !a.is_empty()))
            .or_else(|| agent.filter(|a| crate::agent::ALL.contains(a)).map(str::to_string))
            .unwrap_or_else(|| CLAUDE.to_string());
        let (adapter, binary) = self.0.agents.get(&agent_id)?;
        let (live, run, own_id, start_title, skipped, note) = {
            let mut sides = self.0.sides.lock().unwrap();
            if sides.get(side_id).is_some_and(|s| s.moving) {
                return Err("This side chat is moving to a chat of its own".to_string());
            }
            let side = sides.entry(side_id.to_string()).or_default();
            side.agent_id.get_or_insert_with(|| agent_id.clone());
            side.round += 1;
            if side.agent.is_none() {
                side.run = self.0.next_run.fetch_add(1, Ordering::Relaxed);
            }
            let start_title = !side.titled && !side.titling;
            if start_title {
                side.titling = true;
            }
            side.first.get_or_insert_with(|| text.to_string());
            if model.is_some() {
                side.model = model.clone();
            }
            if effort.is_some() {
                side.effort = effort.clone();
            }
            // A message instead of an answer closes the question to move.
            let skipped = side.ask.take();
            let note = if skipped.is_some() { Some(WROTE_INSTEAD) } else { side.note.take() };
            (side.agent.clone(), side.run, side.agent_session_id.clone(), start_title, skipped, note)
        };
        if start_title {
            self.write_title(side_id, adapter.clone(), binary.clone(), text);
        }
        if let Some(card) = skipped {
            (self.0.out)(Envelope {
                session_id: side_id.to_string(),
                event: AgentEvent::ApprovalAnswered {
                    request_id: card,
                    decision: Decision::Deny,
                    answers: None,
                },
            });
        }

        let asked = text;
        let mut text = match note {
            Some(note) => format!("(From the app, not the user: {note})\n\n{text}"),
            None => text.to_string(),
        };
        let agent = match live {
            Some(agent) => agent,
            None => {
                // Its copy was deleted while it sat idle (by hand, or by
                // something outside Tilde): it can't go on. Forgotten here;
                // the window starts a new side chat with the question.
                if let Some(own) = &own_id {
                    if !adapter.has_session(own) {
                        let mut sides = self.0.sides.lock().unwrap();
                        if sides.get(side_id).is_some_and(|s| s.run == run) {
                            sides.remove(side_id);
                        }
                        drop(sides);
                        self.forget(&agent_id, own);
                        return Err(GONE.to_string());
                    }
                }
                // Only the chat's session on this same agent can be copied:
                // a chat moved to another agent since has one of another kind.
                let fork_from = saved
                    .filter(|s| s.agent == agent_id)
                    .and_then(|s| s.agent_session_id);
                let start = match own_id {
                    Some(own) => Start::Resume(own),
                    None => self.first_start(chat_id, side_id, run, &agent_id, adapter.as_ref(), fork_from)?,
                };
                let (resume_id, side, read) = match start {
                    Start::Resume(own) => (Some(own), SideOptions { fork_from: None, first: false }, false),
                    Start::Fork(from) => (Some(from.clone()), SideOptions { fork_from: Some(from), first: true }, false),
                    Start::Copied(copy) => (Some(copy), SideOptions { fork_from: None, first: true }, false),
                    Start::Fresh { read } => (None, SideOptions { fork_from: None, first: true }, read),
                };
                // Every side chat can ask to become a chat of its own.
                let mut tools = vec![self.move_tools(side_id)];
                if read {
                    if let Some(chat_tools) = self.0.chat_tools.lock().unwrap().clone() {
                        tools.push(chat_tools(chat_id, &project_path.to_string_lossy()));
                    }
                    text = reads_first(chat_id, &text);
                    (self.0.out)(Envelope {
                        session_id: side_id.to_string(),
                        event: AgentEvent::Error {
                            message: READS_INSTEAD.to_string(),
                        },
                    });
                }
                // Not under the lock: starting reports through the sink, which takes it.
                let agent: Arc<dyn RunningAgent> = Arc::from(adapter.spawn(
                    SpawnOptions {
                        binary,
                        project_path: self.folder(chat_id, project_path),
                        resume_id,
                        mode: None,
                        model,
                        effort,
                        side: Some(side),
                        tools,
                        chat_folder: chat_folder_for(&self.0.notes, chat_id),
                        project_docs: project_docs_for(&self.0.notes, chat_id),
                        lent_docs: Vec::new(),
                        memory: self.0.notes.project_memory(chat_id),
                        preferences: self.0.notes.preferences(),
                        env: Vec::new(),
                        retell: false,
                        terminal: false,
                    },
                    self.sink(side_id, run),
                )?);
                let mut sides = self.0.sides.lock().unwrap();
                match sides.get_mut(side_id) {
                    Some(side) if side.run == run => side.agent = Some(agent.clone()),
                    // Ended while starting.
                    _ => {
                        agent.stop();
                        return Err("The side chat was ended".to_string());
                    }
                }
                agent
            }
        };
        // Kept as a chat's history would hold it, in case this becomes one.
        if let Some(side) = self.0.sides.lock().unwrap().get_mut(side_id).filter(|s| s.run == run) {
            side.busy = true;
            side.log.push(AgentEvent::UserMessage {
                text: asked.to_string(),
                id: Some(message_id.to_string()),
                images: Vec::new(),
            });
        }
        // Pictures are for the main chat; a side question is words only.
        agent.send_user_message(&text, &[], message_id)
    }

    /// The tool group every side chat gets: asking to become a chat of its own.
    fn move_tools(&self, side_id: &str) -> AppTools {
        let chats = self.clone();
        let id = side_id.to_string();
        AppTools {
            server: SERVER,
            instruction: WHEN.to_string(),
            list: tools(),
            call: Arc::new(move |tool, args| {
                let chats = chats.clone();
                let id = id.clone();
                Box::pin(async move {
                    if tool != TOOL {
                        return Err(format!("Unknown tool: {tool}"));
                    }
                    let text = chats.ask_move(&id, &args);
                    Ok(vec![json!({ "type": "text", "text": text })])
                })
            }),
        }
    }

    /// The agent asks to become a chat of its own. The question goes on
    /// screen and the call returns at once.
    fn ask_move(&self, side_id: &str, args: &Value) -> String {
        let reason = args["reason"].as_str().map(str::trim).filter(|r| !r.is_empty()).map(str::to_owned);
        let (card, tool_id) = {
            let mut sides = self.0.sides.lock().unwrap();
            let Some(side) = sides.get_mut(side_id).filter(|s| !s.moving) else {
                return "This side chat has ended.".to_string();
            };
            if side.ask.is_some() {
                return ASKED_ALREADY.to_string();
            }
            let card = uuid::Uuid::new_v4().to_string();
            side.ask = Some(card.clone());
            (card, side.move_tool_id.take())
        };
        (self.0.out)(Envelope {
            session_id: side_id.to_string(),
            event: AgentEvent::SideMoveAsk {
                request_id: card,
                tool_id,
                reason,
            },
        });
        WAITING.to_string()
    }

    /// The user chose to keep it a side chat: the question closes, and the
    /// agent hears of it with their next message.
    pub fn decline_move(&self, side_id: &str, request_id: &str) -> Result<(), String> {
        {
            let mut sides = self.0.sides.lock().unwrap();
            let side = sides
                .get_mut(side_id)
                .filter(|s| s.ask.as_deref() == Some(request_id))
                .ok_or("This question is no longer waiting for an answer")?;
            side.ask = None;
            side.note = Some(DECLINED);
        }
        (self.0.out)(Envelope {
            session_id: side_id.to_string(),
            event: AgentEvent::ApprovalAnswered {
                request_id: request_id.to_string(),
                decision: Decision::Deny,
                answers: None,
            },
        });
        Ok(())
    }

    /// Takes a side chat out of here so it can become a chat of its own: its
    /// process is stopped (a turn under way is cut short) and it is
    /// forgotten, but its copy is kept, off the list of copies to delete.
    /// One that has no session of its own yet has nothing to hand over.
    pub async fn take(&self, side_id: &str) -> Result<Taken, String> {
        let (agent, busy) = {
            let mut sides = self.0.sides.lock().unwrap();
            let side = sides.get_mut(side_id).ok_or("This side chat has ended")?;
            if side.moving {
                return Err("This side chat is already moving".to_string());
            }
            let Some(own) = &side.agent_session_id else {
                return Err(if side.agent.is_some() {
                    "This side chat is still starting. Try again in a moment.".to_string()
                } else {
                    "Ask this side chat something first: there is nothing to move yet.".to_string()
                });
            };
            // Its copy was deleted while it sat idle: a chat made of it couldn't go on.
            let agent_id = side.agent_id.as_deref().unwrap_or(CLAUDE);
            if side.agent.is_none() && self.0.agents.adapter(agent_id).is_some_and(|a| !a.has_session(own)) {
                return Err("This side chat's saved conversation is gone, so it can't be moved.".to_string());
            }
            side.moving = true;
            (side.agent.clone(), side.busy)
        };
        if let Some(agent) = agent {
            if busy {
                let _ = agent.interrupt();
            }
            agent.stop();
            // Its session is resumed by the new chat: wait until it is done writing it.
            let until = Instant::now() + self.0.stop_wait;
            loop {
                let ended = self.0.sides.lock().unwrap().get(side_id).is_none_or(|s| s.agent.is_none());
                if ended || Instant::now() >= until {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        let mut side = self.0.sides.lock().unwrap().remove(side_id).ok_or("This side chat has ended")?;
        let agent = side.agent_id.take().unwrap_or_else(|| CLAUDE.to_string());
        let agent_session_id = side.agent_session_id.take().ok_or("This side chat has ended")?;
        self.disown(&agent, &agent_session_id);
        if side.busy {
            side.log.push(AgentEvent::Interrupted);
        }
        Ok(Taken {
            agent,
            agent_session_id,
            title: side.title,
            first: side.first.unwrap_or_default(),
            model: side.model,
            effort: side.effort,
            log: side.log,
        })
    }

    /// Deletes the copy of a side chat that was taken but couldn't be made a chat.
    pub fn discard(&self, taken: &Taken) {
        self.forget(&taken.agent, &taken.agent_session_id);
    }

    /// How a side chat's first process gets its copy of the chat `fork_from`
    /// (the chat's session on this agent; None if it has none yet). A copy
    /// the app makes is the side chat's own session from here on.
    fn first_start(
        &self,
        chat_id: &str,
        side_id: &str,
        run: u64,
        agent_id: &str,
        adapter: &dyn AgentAdapter,
        fork_from: Option<String>,
    ) -> Result<Start, String> {
        let Some(from) = fork_from else {
            // Nothing to copy. A chat with no messages yet has nothing to
            // read either; one just moved to this agent has.
            let read = self.0.store.turn_count(chat_id).unwrap_or(0) > 0;
            return Ok(Start::Fresh { read });
        };
        if !adapter.has_session(&from) {
            return Ok(Start::Fresh { read: true });
        }
        match adapter.side_copy() {
            SideCopy::Fork => Ok(Start::Fork(from)),
            SideCopy::None => Ok(Start::Fresh { read: true }),
            SideCopy::Files => match adapter.copy_session(&from) {
                Ok(copy) => {
                    self.remember_copy(agent_id, &copy);
                    let mut sides = self.0.sides.lock().unwrap();
                    match sides.get_mut(side_id) {
                        Some(side) if side.run == run => {
                            side.agent_session_id = Some(copy.clone());
                            Ok(Start::Copied(copy))
                        }
                        // Ended while copying.
                        _ => {
                            drop(sides);
                            self.forget(agent_id, &copy);
                            Err("The side chat was ended".to_string())
                        }
                    }
                }
                Err(e) => {
                    crate::log_warn!("side-chat", "couldn't copy chat {chat_id} for a side chat: {e}");
                    Ok(Start::Fresh { read: true })
                }
            },
        }
    }

    /// Names the side chat from its first question, the way chats are named.
    /// The name only goes to the window; nothing is saved.
    fn write_title(&self, side_id: &str, adapter: Arc<dyn AgentAdapter>, binary: PathBuf, question: &str) {
        let chats = self.clone();
        let id = side_id.to_string();
        let question = question.to_string();
        tokio::spawn(async move {
            let title = tokio::task::spawn_blocking(move || adapter.make_title(&binary, &question)).await;
            let emit = {
                let mut sides = chats.0.sides.lock().unwrap();
                match sides.get_mut(&id) {
                    Some(side) => {
                        side.titling = false;
                        match title {
                            Ok(Ok(title)) => {
                                side.titled = true;
                                side.title = Some(title.clone());
                                Some(title)
                            }
                            _ => None,
                        }
                    }
                    // Ended meanwhile: nothing to name.
                    None => None,
                }
            };
            if let Some(title) = emit {
                (chats.0.out)(Envelope {
                    session_id: id,
                    event: AgentEvent::TitleChanged { title },
                });
            }
        });
    }

    /// Where the side chat reads: the chat's worktree while it is there, else
    /// its folder. A put-away worktree is not brought back for a side question.
    fn folder(&self, chat_id: &str, project_path: &Path) -> PathBuf {
        let git = self.0.store.chat_git(chat_id).ok().flatten();
        match git.and_then(|g| g.worktree.filter(|_| g.status.as_deref() == Some("live"))) {
            Some(wt) if wt.work_path().is_dir() => wt.work_path(),
            _ => project_path.to_path_buf(),
        }
    }

    /// Take back a message the side chat hasn't read yet; see `Sessions::withdraw_message`.
    pub fn withdraw_message(&self, side_id: &str, message_id: &str) -> Result<(), String> {
        let agent = self.0.sides.lock().unwrap().get(side_id).and_then(|s| s.agent.clone());
        agent.ok_or("This side chat isn't running")?.withdraw_message(message_id)
    }

    pub fn interrupt(&self, side_id: &str) -> Result<(), String> {
        let agent = self.0.sides.lock().unwrap().get(side_id).and_then(|s| s.agent.clone());
        match agent {
            Some(agent) => agent.interrupt(),
            None => Ok(()),
        }
    }

    /// Stop the side chat's process so the next question starts a fresh one
    /// (for example after signing in). Keeps the side chat and any valid copy.
    pub fn close(&self, side_id: &str) {
        let (agent, drop_copy) = {
            let mut sides = self.0.sides.lock().unwrap();
            let Some(side) = sides.get_mut(side_id) else {
                return;
            };
            // Bump `run` so the dying process's exit event won't clear a
            // fresh process started right after.
            if side.agent.is_some() {
                side.run = self.0.next_run.fetch_add(1, Ordering::Relaxed);
            }
            let drop_copy = match (&side.agent_id, &side.agent_session_id) {
                (Some(aid), Some(sid))
                    if self.0.agents.adapter(aid).is_some_and(|a| !a.has_session(sid)) =>
                {
                    side.agent_session_id.take().map(|id| (aid.clone(), id))
                }
                _ => None,
            };
            (side.agent.take(), drop_copy)
        };
        if let Some((aid, sid)) = drop_copy {
            self.forget(&aid, &sid);
        }
        if let Some(agent) = agent {
            agent.stop();
        }
    }

    /// End one side chat: stop its process and, once it has ended, delete
    /// the agent's saved copy.
    pub fn end(&self, side_id: &str) {
        let side = self.0.sides.lock().unwrap().remove(side_id);
        if let Some(side) = side {
            self.finish(side_id, side);
        }
    }

    /// End all of a chat's side chats, when the chat goes to the trash.
    pub fn end_chat(&self, chat_id: &str) {
        let ended: Vec<(String, Side)> = {
            let mut sides = self.0.sides.lock().unwrap();
            let ids: Vec<String> = sides.keys().filter(|id| chat_of(id) == Ok(chat_id)).cloned().collect();
            ids.into_iter().filter_map(|id| sides.remove(&id).map(|s| (id, s))).collect()
        };
        for (id, side) in ended {
            self.finish(&id, side);
        }
    }

    /// End every side chat, when a fresh window starts: the old window's
    /// side chats went with it.
    pub fn end_all(&self) {
        let ended: Vec<(String, Side)> = self.0.sides.lock().unwrap().drain().collect();
        for (id, side) in ended {
            self.finish(&id, side);
        }
    }

    fn finish(&self, side_id: &str, side: Side) {
        if let Some(agent) = &side.agent {
            agent.stop();
        }
        let agent_id = side.agent_id.unwrap_or_else(|| CLAUDE.to_string());
        match side.agent_session_id {
            Some(id) => {
                let wait = if side.agent.is_some() { self.0.forget_after } else { Duration::ZERO };
                self.forget_later(agent_id, id, wait);
            }
            // Its copy isn't named yet; delete it when the name arrives.
            None if side.agent.is_some() => {
                self.0.ended.lock().unwrap().insert(side_id.to_string(), agent_id);
            }
            None => {}
        }
    }

    /// On quit: stop every side chat and delete their saved copies. There is
    /// no time to wait for the processes, so a copy written while one ends
    /// may be left behind; the next start deletes it.
    pub fn shutdown(&self) {
        let sides: Vec<Side> = self.0.sides.lock().unwrap().drain().map(|(_, s)| s).collect();
        for side in &sides {
            if let Some(agent) = &side.agent {
                agent.stop();
            }
        }
        std::thread::sleep(Duration::from_millis(300));
        for side in sides {
            if let Some(id) = side.agent_session_id {
                self.forget(side.agent_id.as_deref().unwrap_or(CLAUDE), &id);
            }
        }
    }

    /// Deletes the copies listed by a Tilde that is no longer running (a
    /// list under this process's own id is an earlier one's, since this one
    /// has listed nothing yet), and those lists. A running Tilde's copies
    /// may still be in use, so they stay.
    fn sweep(&self, dir: &Path, pid: u32) {
        let Ok(files) = std::fs::read_dir(dir) else {
            return;
        };
        for file in files.flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            let Some(rest) = name.strip_prefix(COPIES).and_then(|r| r.strip_suffix(".json")) else {
                continue;
            };
            let owner = match rest {
                // The older shared list.
                "" => None,
                _ => match rest.strip_prefix('-').and_then(|p| p.parse::<u32>().ok()) {
                    Some(owner) => Some(owner),
                    None => continue,
                },
            };
            if owner.is_some_and(|owner| owner != pid && running(owner)) {
                continue;
            }
            let left: Vec<Listed> = std::fs::read_to_string(file.path())
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or_default();
            for copy in left.into_iter().map(Copy::from) {
                if let Some(adapter) = self.0.agents.adapter(&copy.agent) {
                    adapter.forget_session(&copy.id);
                }
            }
            let _ = std::fs::remove_file(file.path());
        }
    }

    fn remember_copy(&self, agent: &str, id: &str) {
        let copy = Copy { agent: agent.to_string(), id: id.to_string() };
        let mut copies = self.0.copies.lock().unwrap();
        if !copies.contains(&copy) {
            copies.push(copy);
            self.save_copies(&copies);
        }
    }

    fn forget(&self, agent: &str, id: &str) {
        if let Some(adapter) = self.0.agents.adapter(agent) {
            adapter.forget_session(id);
        }
        let mut copies = self.0.copies.lock().unwrap();
        copies.retain(|c| !(c.agent == agent && c.id == id));
        self.save_copies(&copies);
    }

    /// Takes a copy off the list of copies to delete, keeping it: it is a
    /// chat's session now.
    fn disown(&self, agent: &str, id: &str) {
        let mut copies = self.0.copies.lock().unwrap();
        copies.retain(|c| !(c.agent == agent && c.id == id));
        self.save_copies(&copies);
    }

    fn forget_later(&self, agent: String, id: String, wait: Duration) {
        let chats = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            chats.forget(&agent, &id);
        });
    }

    /// Written to a side file and moved into place, so a crash never leaves half a list.
    fn save_copies(&self, copies: &[Copy]) {
        let file = &self.0.copies_file;
        let tmp = file.with_extension("tmp");
        let Ok(text) = serde_json::to_string(copies) else {
            return;
        };
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, file);
        }
    }

    /// What a side process's events pass through on their way to the window.
    fn sink(&self, side_id: &str, run: u64) -> EventSink {
        let chats = self.clone();
        let id = side_id.to_string();
        Arc::new(move |mut event: AgentEvent| {
            {
                let mut sides = chats.0.sides.lock().unwrap();
                // Ended, or an older process: drop it.
                let Some(side) = sides.get_mut(&id).filter(|s| s.run == run) else {
                    drop(sides);
                    // Ended before its copy was named: now it can go.
                    if let AgentEvent::SessionStarted { agent_session_id, .. } = &event {
                        if let Some(agent) = chats.0.ended.lock().unwrap().remove(&id) {
                            chats.remember_copy(&agent, agent_session_id);
                            chats.forget_later(agent, agent_session_id.clone(), chats.0.forget_after);
                        }
                    }
                    return;
                };
                match &event {
                    AgentEvent::SessionStarted { agent_session_id, .. } => {
                        side.agent_session_id = Some(agent_session_id.clone());
                        let copy = agent_session_id.clone();
                        let agent = side.agent_id.clone().unwrap_or_else(|| CLAUDE.to_string());
                        drop(sides);
                        chats.remember_copy(&agent, &copy);
                    }
                    AgentEvent::TitleChanged { title } => {
                        side.titled = true;
                        side.title = Some(title.clone());
                    }
                    AgentEvent::Status {
                        state: SessionState::Exited,
                    } => side.agent = None,
                    AgentEvent::TurnEnded { .. } => {
                        side.busy = false;
                        let round = side.round;
                        drop(sides);
                        chats.close_when_idle(&id, run, round);
                    }
                    AgentEvent::AssistantBlock {
                        block: Block::ToolCall { tool_id, name, .. },
                        parent_tool_id: None,
                        ..
                    }
                    | AgentEvent::ToolInput {
                        tool_id,
                        name,
                        parent_tool_id: None,
                        ..
                    } if name == CALL_NAME => side.move_tool_id = Some(tool_id.clone()),
                    _ => {}
                }
            }
            event.cap_tool_result(TOOL_RESULT_MAX_CHARS);
            if event.is_saved() {
                if let Some(side) = chats.0.sides.lock().unwrap().get_mut(&id).filter(|s| s.run == run) {
                    side.log.push(event.clone());
                }
            }
            (chats.0.out)(Envelope {
                session_id: id.clone(),
                event,
            });
        })
    }

    /// After the idle time, close the process if no question came since. The
    /// side chat keeps its session, and the next question resumes it.
    fn close_when_idle(&self, side_id: &str, run: u64, round: u64) {
        let Some(idle) = self.idle_time() else {
            return;
        };
        let chats = self.clone();
        let id = side_id.to_string();
        tokio::spawn(async move {
            tokio::time::sleep(idle).await;
            let agent = {
                let sides = chats.0.sides.lock().unwrap();
                sides
                    .get(&id)
                    .filter(|s| s.run == run && s.round == round)
                    .and_then(|s| s.agent.clone())
            };
            if let Some(agent) = agent {
                agent.close();
            }
        });
    }
}

/// The first question of a side chat that couldn't copy its chat: told to
/// read the chat first, the way an agent that takes over a chat is.
fn reads_first(chat_id: &str, question: &str) -> String {
    format!(
        "(From the app, not the user: This is a side chat about chat {chat_id}, which you can't see yet. \
Before you answer, read that chat with the {} read tool (id {chat_id}). If it comes in parts, read every \
part, using upto_turn for the earlier ones.)\n\n{question}",
        crate::chats::SERVER
    )
}

/// Whether a process with this id is running.
#[cfg(unix)]
fn running(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // Signal 0 sends nothing; it only checks. EPERM: running, but not ours.
    let sent = unsafe { libc::kill(pid, 0) } == 0;
    sent || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Whether a process with this id is running: it opens, and hasn't exited.
#[cfg(windows)]
fn running(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: plain calls; the handle is checked and closed.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code) != 0;
        CloseHandle(handle);
        ok && code == STILL_ACTIVE as u32
    }
}

/// Not checked elsewhere: an earlier list is taken to be a dead one's.
#[cfg(not(any(unix, windows)))]
fn running(_: u32) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::{Decision, ModelInfo};
    use std::collections::BTreeMap;

    struct Fake {
        /// How it copies a chat; `copy_session` fails when `copy_fails`.
        copy: SideCopy,
        copy_fails: bool,
        /// Each start: (resume id, fork_from).
        spawns: Mutex<Vec<(Option<String>, Option<String>)>>,
        /// Each start: whether it was the side chat's first, and its app tool servers.
        starts: Mutex<Vec<(bool, Vec<String>)>>,
        /// The latest start's app tools.
        tools: Mutex<Vec<AppTools>>,
        sinks: Mutex<Vec<EventSink>>,
        told: Arc<Mutex<Vec<String>>>,
        forgotten: Mutex<Vec<String>>,
        /// Sessions deleted behind Tilde's back.
        missing: Mutex<Vec<String>>,
        /// Makes `make_title` fail (e.g. while signed out).
        fail_title: std::sync::atomic::AtomicBool,
    }

    impl Default for Fake {
        fn default() -> Self {
            Self::copying(SideCopy::Fork)
        }
    }

    impl Fake {
        fn copying(copy: SideCopy) -> Self {
            Self {
                copy,
                copy_fails: false,
                spawns: Mutex::default(),
                starts: Mutex::default(),
                tools: Mutex::default(),
                sinks: Mutex::default(),
                told: Arc::default(),
                forgotten: Mutex::default(),
                missing: Mutex::default(),
                fail_title: std::sync::atomic::AtomicBool::new(false),
            }
        }
    }

    struct FakeAgent {
        sink: EventSink,
        told: Arc<Mutex<Vec<String>>>,
    }

    impl RunningAgent for FakeAgent {
        fn send_user_message(&self, text: &str, _: &[ImagePayload], _: &str) -> Result<(), String> {
            self.told.lock().unwrap().push(format!("say {text}"));
            Ok(())
        }
        fn answer_approval(
            &self,
            _: &str,
            _: Decision,
            _: Option<String>,
            _: Option<BTreeMap<String, String>>,
            _: Option<String>,
        ) -> Result<(), String> {
            Ok(())
        }
        fn open_requests(&self) -> Vec<String> {
            Vec::new()
        }
        fn withdraw_message(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn interrupt(&self) -> Result<(), String> {
            self.told.lock().unwrap().push("interrupt".into());
            Ok(())
        }
        fn set_mode(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn set_model(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn set_effort(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn close(&self) {
            self.told.lock().unwrap().push("close".into());
            (self.sink)(AgentEvent::Status {
                state: SessionState::Exited,
            });
        }
        fn stop(&self) {
            self.told.lock().unwrap().push("stop".into());
            (self.sink)(AgentEvent::Status {
                state: SessionState::Exited,
            });
        }
    }

    impl AgentAdapter for Fake {
        fn spawn(&self, opts: SpawnOptions, sink: EventSink) -> Result<Box<dyn RunningAgent>, String> {
            let side = opts.side.expect("a side chat");
            self.spawns.lock().unwrap().push((opts.resume_id, side.fork_from));
            let tools = opts.tools.iter().map(|t| t.server.to_string()).collect();
            self.starts.lock().unwrap().push((side.first, tools));
            *self.tools.lock().unwrap() = opts.tools.clone();
            self.sinks.lock().unwrap().push(sink.clone());
            Ok(Box::new(FakeAgent {
                sink,
                told: self.told.clone(),
            }))
        }
        fn list_models(&self, _: &Path, _: Option<&[String]>) -> Result<Vec<ModelInfo>, String> {
            Ok(Vec::new())
        }
        fn make_title(&self, _: &Path, first: &str) -> Result<String, String> {
            if self.fail_title.load(Ordering::SeqCst) {
                return Err("not signed in".into());
            }
            Ok(format!("About {first}"))
        }
        fn sign_in(&self, _: &Path) -> Result<(), String> {
            Ok(())
        }
        fn forget_session(&self, id: &str) {
            self.forgotten.lock().unwrap().push(id.to_string());
        }
        fn has_session(&self, id: &str) -> bool {
            !self.missing.lock().unwrap().iter().any(|m| m == id) && !self.forgotten.lock().unwrap().iter().any(|f| f == id)
        }
        fn side_copy(&self) -> SideCopy {
            self.copy
        }
        fn copy_session(&self, id: &str) -> Result<String, String> {
            if self.copy_fails {
                return Err("no".into());
            }
            Ok(format!("copy-of-{id}"))
        }
    }

    struct Rig {
        fake: Arc<Fake>,
        chats: SideChats,
        seen: Arc<Mutex<Vec<Envelope>>>,
        dir: PathBuf,
    }

    fn rig(idle: Option<Duration>) -> Rig {
        rig_with(idle, Fake::default())
    }

    fn agents_with(id: &str, fake: Arc<Fake>) -> Agents {
        let agents = Agents::default();
        agents.add(id, fake, Some("agent".into()));
        agents
    }

    fn rig_with(idle: Option<Duration>, fake: Fake) -> Rig {
        let fake = Arc::new(fake);
        let dir = std::env::temp_dir().join(format!("tilde-side-{}", uuid::Uuid::new_v4()));
        let store = Arc::new(Store::open(&dir).unwrap());
        store.touch_session("c1", "/work", "hi", "default", "default").unwrap();
        store.set_agent_session_id("c1", "main-1").unwrap();
        let seen: Arc<Mutex<Vec<Envelope>>> = Arc::default();
        let out: Out = {
            let seen = seen.clone();
            Arc::new(move |e: Envelope| seen.lock().unwrap().push(e))
        };
        let mut chats = SideChats::new(
            agents_with(CLAUDE, fake.clone()),
            store,
            out,
            Home::new(dir.join("home")),
            &dir,
        );
        let inner = Arc::get_mut(&mut chats.0).unwrap();
        inner.idle = Some(idle);
        inner.forget_after = Duration::from_millis(10);
        inner.stop_wait = Duration::from_millis(200);
        Rig { fake, chats, seen, dir }
    }

    impl Rig {
        fn ask(&self, text: &str) {
            self.ask_in("c1#side-a", text);
        }
        fn ask_in(&self, side: &str, text: &str) {
            self.chats.send(side, Path::new("/work"), None, None, None, text, "m").unwrap();
        }
        /// Plays the latest process: it names its session and ends a turn.
        fn answers(&self, side_session: &str) {
            let sink = self.fake.sinks.lock().unwrap().last().unwrap().clone();
            sink(AgentEvent::SessionStarted {
                agent_session_id: side_session.into(),
                model: None,
                mode: None,
            });
            sink(AgentEvent::TurnEnded {
                ok: true,
                duration_ms: None,
            });
        }
        fn told(&self) -> Vec<String> {
            self.fake.told.lock().unwrap().clone()
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[tokio::test]
    async fn the_first_question_copies_the_chat_and_follow_ups_reuse_the_process() {
        let rig = rig(None);
        rig.ask("why?");
        rig.answers("side-1");
        rig.ask("and then?");
        assert_eq!(
            *rig.fake.spawns.lock().unwrap(),
            vec![(Some("main-1".into()), Some("main-1".into()))]
        );
        assert_eq!(rig.told(), vec!["say why?", "say and then?"]);
        // Everything reaches the window under the side chat's name.
        assert!(rig.seen.lock().unwrap().iter().all(|e| e.session_id == "c1#side-a"));
    }

    #[tokio::test]
    async fn after_an_idle_close_it_resumes_its_own_copy() {
        let rig = rig(Some(Duration::from_millis(20)));
        rig.ask("why?");
        rig.answers("side-1");
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(rig.told(), vec!["say why?", "close"]);
        rig.ask("and then?");
        let spawns = rig.fake.spawns.lock().unwrap().clone();
        assert_eq!(spawns.len(), 2);
        // Resumes the side chat's own session; copying again would lose it.
        assert_eq!(spawns[1].0.as_deref(), Some("side-1"));
    }

    #[tokio::test]
    async fn a_question_in_time_keeps_it_open() {
        let rig = rig(Some(Duration::from_millis(40)));
        rig.ask("why?");
        rig.answers("side-1");
        tokio::time::sleep(Duration::from_millis(10)).await;
        rig.ask("and then?");
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(!rig.told().contains(&"close".to_string()));
    }

    #[tokio::test]
    async fn ending_stops_it_and_forgets_the_copy() {
        let rig = rig(None);
        rig.ask("why?");
        rig.answers("side-1");
        rig.chats.end("c1#side-a");
        assert!(rig.told().contains(&"stop".to_string()));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(*rig.fake.forgotten.lock().unwrap(), vec!["side-1".to_string()]);
        // Late events from the stopped process are dropped.
        let before = rig.seen.lock().unwrap().len();
        let sink = rig.fake.sinks.lock().unwrap()[0].clone();
        sink(AgentEvent::TurnEnded {
            ok: true,
            duration_ms: None,
        });
        assert_eq!(rig.seen.lock().unwrap().len(), before);
    }

    #[tokio::test]
    async fn a_chat_with_nothing_to_copy_starts_fresh() {
        let rig = rig(None);
        rig.chats.send("new#side-a", Path::new("/work"), None, None, None, "hi", "m").unwrap();
        assert_eq!(*rig.fake.spawns.lock().unwrap(), vec![(None, None)]);
    }

    #[tokio::test]
    async fn the_first_question_names_it_once() {
        let rig = rig(None);
        rig.ask("why?");
        rig.answers("side-1");
        rig.ask("and then?");
        tokio::time::sleep(Duration::from_millis(50)).await;
        let titles: Vec<String> = rig
            .seen
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match &e.event {
                AgentEvent::TitleChanged { title } => Some(title.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(titles, vec!["About why?".to_string()]);
    }

    #[tokio::test]
    async fn close_stops_the_process_and_retries_fresh_and_titles_after_sign_in() {
        let rig = rig(None);
        rig.fake.fail_title.store(true, Ordering::SeqCst);
        rig.ask("why?");
        tokio::time::sleep(Duration::from_millis(60)).await;
        // Signed out: closing drops the stale process without ending the side chat.
        rig.chats.close("c1#side-a");
        rig.fake.fail_title.store(false, Ordering::SeqCst);
        rig.ask("why?");
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(rig.told(), vec!["say why?", "stop", "say why?"]);
        assert_eq!(rig.fake.spawns.lock().unwrap().len(), 2);
        let titles: Vec<String> = rig
            .seen
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match &e.event {
                AgentEvent::TitleChanged { title } => Some(title.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(titles, vec!["About why?".to_string()]);
    }

    fn forgotten(rig: &Rig) -> Vec<String> {
        rig.fake.forgotten.lock().unwrap().clone()
    }

    #[test]
    fn only_side_chat_ids_are_taken() {
        assert_eq!(chat_of("c1#side-a"), Ok("c1"));
        for bad in ["c1", "c1#side", "c1#side-", "#side-a", "c1#side-a#side-b"] {
            assert!(chat_of(bad).is_err(), "{bad}");
        }
        let rig = rig(None);
        assert!(rig.chats.send("c1", Path::new("/work"), None, None, None, "hi", "m").is_err());
    }

    #[tokio::test]
    async fn each_side_chat_copies_the_chat_and_runs_on_its_own() {
        let rig = rig(None);
        rig.ask_in("c1#side-a", "why?");
        rig.answers("side-1");
        rig.ask_in("c1#side-b", "how?");
        rig.answers("side-2");
        // Both copy the chat, not each other.
        assert_eq!(
            *rig.fake.spawns.lock().unwrap(),
            vec![(Some("main-1".into()), Some("main-1".into())), (Some("main-1".into()), Some("main-1".into()))]
        );
        let ids: Vec<String> = rig.seen.lock().unwrap().iter().map(|e| e.session_id.clone()).collect();
        assert!(ids.contains(&"c1#side-a".to_string()) && ids.contains(&"c1#side-b".to_string()));

        // Ending one leaves the other running.
        rig.chats.end("c1#side-a");
        rig.ask_in("c1#side-b", "and then?");
        assert_eq!(rig.fake.spawns.lock().unwrap().len(), 2);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(forgotten(&rig), vec!["side-1".to_string()]);
    }

    #[tokio::test]
    async fn trashing_a_chat_ends_only_its_side_chats() {
        let rig = rig(None);
        rig.ask_in("c1#side-a", "why?");
        rig.answers("side-1");
        rig.ask_in("c1#side-b", "how?");
        rig.answers("side-2");
        rig.ask_in("c2#side-a", "what?");
        rig.answers("side-3");
        rig.chats.end_chat("c1");
        tokio::time::sleep(Duration::from_millis(50)).await;
        let mut gone = forgotten(&rig);
        gone.sort();
        assert_eq!(gone, vec!["side-1".to_string(), "side-2".to_string()]);
        assert_eq!(rig.chats.0.sides.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_fresh_window_ends_every_side_chat() {
        let rig = rig(None);
        rig.ask_in("c1#side-a", "why?");
        rig.answers("side-1");
        rig.ask_in("c2#side-a", "what?");
        rig.answers("side-2");
        rig.chats.end_all();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(forgotten(&rig).len(), 2);
        assert!(rig.chats.0.sides.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_copy_named_after_its_side_chat_ended_is_still_deleted() {
        let rig = rig(None);
        rig.ask("why?");
        // Ended before the process said which session it copied into.
        rig.chats.end("c1#side-a");
        rig.answers("side-1");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(forgotten(&rig), vec!["side-1".to_string()]);
    }

    #[tokio::test]
    async fn a_new_side_chat_with_an_old_id_ignores_the_old_process() {
        let rig = rig(None);
        rig.ask("why?");
        let old = rig.fake.sinks.lock().unwrap()[0].clone();
        rig.chats.end("c1#side-a");
        rig.ask("again?");
        let before = rig.seen.lock().unwrap().len();
        old(AgentEvent::TurnEnded {
            ok: true,
            duration_ms: None,
        });
        assert_eq!(rig.seen.lock().unwrap().len(), before);
    }

    #[tokio::test]
    async fn copies_left_by_a_crash_are_deleted_at_the_next_start() {
        let rig = rig(None);
        rig.ask("why?");
        rig.answers("side-1");
        let file = rig.dir.join(format!("side_copies-{}.json", std::process::id()));
        let listed: Vec<Copy> = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(listed, vec![Copy { agent: CLAUDE.into(), id: "side-1".into() }]);

        // The app dies here; the next start reads the list.
        let fake = Arc::new(Fake::default());
        let store = Arc::new(Store::open(&rig.dir).unwrap());
        let _again = SideChats::new(agents_with(CLAUDE, fake.clone()), store, Arc::new(|_| {}), Home::new(rig.dir.join("home")), &rig.dir);
        assert_eq!(*fake.forgotten.lock().unwrap(), vec!["side-1".to_string()]);
        assert!(!file.exists());
    }

    #[tokio::test]
    async fn a_start_leaves_a_running_tildes_copies_alone() {
        let rig = rig(None);
        // A Tilde that has quit (an older build's shared list, and one that
        // ended), and one still running (pid 1 always is on Unix; Windows has
        // none, so a process that waits).
        let quick = if cfg!(windows) { ["cmd", "/c", "exit"] } else { ["sh", "-c", "true"] };
        let ended = {
            let mut child = std::process::Command::new(quick[0]).args(&quick[1..]).spawn().unwrap();
            child.wait().unwrap();
            child.id()
        };
        #[cfg(windows)]
        let mut waiting = std::process::Command::new("cmd")
            .args(["/c", "ping -n 30 127.0.0.1 >nul"])
            .spawn()
            .unwrap();
        #[cfg(windows)]
        let alive = waiting.id();
        #[cfg(not(windows))]
        let alive = 1;
        let list = |name: String, ids: &[&str]| {
            let file = rig.dir.join(name);
            std::fs::write(&file, serde_json::to_string(ids).unwrap()).unwrap();
            file
        };
        let old = list("side_copies.json".into(), &["old-1"]);
        let dead = list(format!("side_copies-{ended}.json"), &["dead-1"]);
        let live = list(format!("side_copies-{alive}.json"), &["live-1"]);

        let fake = Arc::new(Fake::default());
        let store = Arc::new(Store::open(&rig.dir).unwrap());
        let _again = SideChats::new(agents_with(CLAUDE, fake.clone()), store, Arc::new(|_| {}), Home::new(rig.dir.join("home")), &rig.dir);
        let mut gone = fake.forgotten.lock().unwrap().clone();
        gone.sort();
        assert_eq!(gone, vec!["dead-1".to_string(), "old-1".to_string()]);
        assert!(!old.exists() && !dead.exists());
        assert!(live.exists());
        #[cfg(windows)]
        let _ = waiting.kill();
    }

    #[tokio::test]
    async fn a_side_chat_whose_copy_was_deleted_is_forgotten() {
        let rig = rig(Some(Duration::from_millis(20)));
        rig.ask("why?");
        rig.answers("side-1");
        tokio::time::sleep(Duration::from_millis(60)).await;
        // Deleted while it sat idle.
        rig.fake.missing.lock().unwrap().push("side-1".into());
        let asked = rig.chats.send("c1#side-a", Path::new("/work"), None, None, None, "and then?", "m");
        assert_eq!(asked, Err(GONE.to_string()));
        // Nothing resumed; the side chat and its listing are gone.
        assert_eq!(rig.fake.spawns.lock().unwrap().len(), 1);
        assert!(rig.chats.0.sides.lock().unwrap().is_empty());
        assert!(rig.chats.0.copies.lock().unwrap().is_empty());
        // A new side chat with the same question copies the chat again.
        rig.ask_in("c1#side-b", "and then?");
        assert_eq!(rig.fake.spawns.lock().unwrap()[1], (Some("main-1".into()), Some("main-1".into())));
    }

    #[tokio::test]
    async fn a_deleted_copy_leaves_the_list() {
        let rig = rig(None);
        rig.ask("why?");
        rig.answers("side-1");
        rig.chats.end("c1#side-a");
        tokio::time::sleep(Duration::from_millis(50)).await;
        let listed: Vec<String> =
            serde_json::from_str(&std::fs::read_to_string(rig.chats.0.copies_file.clone()).unwrap()).unwrap();
        assert!(listed.is_empty());
    }

    fn errors(rig: &Rig) -> Vec<String> {
        rig.seen
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match &e.event {
                AgentEvent::Error { message } => Some(message.clone()),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn an_agent_whose_files_the_app_copies_resumes_the_copy_and_it_is_deleted_at_the_end() {
        let rig = rig_with(None, Fake::copying(SideCopy::Files));
        rig.ask("why?");
        // Its own session from the start: nothing for the agent to fork.
        assert_eq!(*rig.fake.spawns.lock().unwrap(), vec![(Some("copy-of-main-1".into()), None)]);
        assert_eq!(rig.fake.starts.lock().unwrap()[0], (true, vec![SERVER.to_string()]));
        rig.answers("copy-of-main-1");
        assert_eq!(rig.told(), vec!["say why?"]);
        rig.chats.end("c1#side-a");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(forgotten(&rig), vec!["copy-of-main-1".to_string()]);
    }

    #[tokio::test]
    async fn after_an_idle_close_a_copy_resumes_as_not_the_first_start() {
        let rig = rig_with(Some(Duration::from_millis(20)), Fake::copying(SideCopy::Files));
        rig.ask("why?");
        rig.answers("copy-of-main-1");
        tokio::time::sleep(Duration::from_millis(60)).await;
        rig.ask("and then?");
        assert_eq!(rig.fake.spawns.lock().unwrap()[1], (Some("copy-of-main-1".into()), None));
        assert!(!rig.fake.starts.lock().unwrap()[1].0);
    }

    #[tokio::test]
    async fn a_copy_that_fails_starts_fresh_and_reads_the_chat_first() {
        let mut fake = Fake::copying(SideCopy::Files);
        fake.copy_fails = true;
        let rig = rig_with(None, fake);
        let tools: ChatTools = Arc::new(|_: &str, _: &str| AppTools {
            server: crate::chats::SERVER,
            instruction: String::new(),
            list: serde_json::json!([]),
            call: Arc::new(|_, _| Box::pin(async { Ok(Vec::new()) })),
        });
        rig.chats.set_chat_tools(tools);
        rig.ask("why?");
        assert_eq!(*rig.fake.spawns.lock().unwrap(), vec![(None, None)]);
        assert_eq!(
            rig.fake.starts.lock().unwrap()[0],
            (true, vec![SERVER.to_string(), crate::chats::SERVER.to_string()])
        );
        let told = rig.told();
        assert!(told[0].starts_with("say (From the app, not the user: This is a side chat about chat c1"), "{told:?}");
        assert!(told[0].ends_with("\n\nwhy?"));
        assert_eq!(errors(&rig), vec![READS_INSTEAD.to_string()]);
    }

    #[tokio::test]
    async fn an_agent_that_cant_copy_reads_the_chat_and_so_does_a_chat_whose_session_is_gone() {
        let rig = rig_with(None, Fake::copying(SideCopy::None));
        rig.ask("why?");
        assert_eq!(*rig.fake.spawns.lock().unwrap(), vec![(None, None)]);
        assert!(rig.told()[0].contains("read tool (id c1)"));

        let gone = rig_with(None, Fake::default());
        gone.fake.missing.lock().unwrap().push("main-1".into());
        gone.ask("why?");
        assert_eq!(*gone.fake.spawns.lock().unwrap(), vec![(None, None)]);
        assert!(gone.told()[0].contains("read tool (id c1)"));
    }

    #[tokio::test]
    async fn a_side_chat_runs_on_its_chats_agent_and_keeps_it_after_the_chat_moves() {
        let claude = Arc::new(Fake::default());
        let codex = Arc::new(Fake::default());
        let agents = Agents::default();
        agents.add(CLAUDE, claude.clone(), Some("claude".into()));
        agents.add(crate::agent::CODEX, codex.clone(), Some("codex".into()));
        let dir = std::env::temp_dir().join(format!("tilde-side-{}", uuid::Uuid::new_v4()));
        let store = Arc::new(Store::open(&dir).unwrap());
        store.touch_session("c1", "/work", "hi", "default", "default").unwrap();
        store.set_agent("c1", crate::agent::CODEX).unwrap();
        store.set_agent_session_id("c1", "thread-1").unwrap();
        let mut chats = SideChats::new(agents, store.clone(), Arc::new(|_| {}), Home::new(dir.join("home")), &dir);
        Arc::get_mut(&mut chats.0).unwrap().idle = Some(Some(Duration::from_millis(20)));
        let send = |side: &str, agent: Option<&str>| chats.send(side, Path::new("/work"), agent, None, None, "q", "m").unwrap();

        // The window's word for the agent counts only for a chat not saved yet.
        send("c1#side-a", Some(CLAUDE));
        assert_eq!(*codex.spawns.lock().unwrap(), vec![(Some("thread-1".into()), Some("thread-1".into()))]);
        assert!(claude.spawns.lock().unwrap().is_empty());
        send("new#side-a", Some(crate::agent::CODEX));
        assert_eq!(codex.spawns.lock().unwrap().len(), 2);

        // The chat moves to Claude Code; the side chat stays on Codex.
        let sink = codex.sinks.lock().unwrap()[0].clone();
        sink(AgentEvent::SessionStarted { agent_session_id: "fork-1".into(), model: None, mode: None });
        sink(AgentEvent::TurnEnded { ok: true, duration_ms: None });
        tokio::time::sleep(Duration::from_millis(60)).await;
        store.set_agent("c1", CLAUDE).unwrap();
        send("c1#side-a", None);
        assert_eq!(codex.spawns.lock().unwrap()[2], (Some("fork-1".into()), None));
        assert!(claude.spawns.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Calls the move tool as the latest process's agent would.
    async fn asks_to_move(rig: &Rig, reason: &str) -> String {
        let tools = rig.fake.tools.lock().unwrap().iter().find(|t| t.server == SERVER).cloned().expect("the move tool");
        let said = (tools.call)(TOOL.to_string(), json!({ "reason": reason })).await.unwrap();
        said[0]["text"].as_str().unwrap().to_string()
    }

    fn events(rig: &Rig) -> Vec<AgentEvent> {
        rig.seen.lock().unwrap().iter().map(|e| e.event.clone()).collect()
    }

    #[tokio::test]
    async fn a_side_chat_taken_hands_over_its_copy_and_what_was_said() {
        let rig = rig(None);
        rig.ask("why?");
        rig.answers("side-1");
        // Its title is written in the background.
        tokio::time::sleep(Duration::from_millis(30)).await;
        rig.ask("and then?");

        // Taken mid-turn: the turn is cut short and the process stopped.
        let taken = rig.chats.take("c1#side-a").await.unwrap();
        assert_eq!(taken.agent, CLAUDE);
        assert_eq!(taken.agent_session_id, "side-1");
        assert_eq!(taken.first, "why?");
        assert_eq!(taken.title.as_deref(), Some("About why?"));
        let said: Vec<String> = taken
            .log
            .iter()
            .map(|e| match e {
                AgentEvent::UserMessage { text, .. } => format!("user {text}"),
                AgentEvent::SessionStarted { .. } => "started".into(),
                AgentEvent::TurnEnded { .. } => "ended".into(),
                AgentEvent::Interrupted => "stopped".into(),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(said, ["user why?", "started", "ended", "user and then?", "stopped"]);
        assert_eq!(rig.told(), ["say why?", "say and then?", "interrupt", "stop"]);

        // The copy is a chat's session now: never deleted, and off the list.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(forgotten(&rig).is_empty());
        rig.chats.shutdown();
        assert!(forgotten(&rig).is_empty());
        let listed = std::fs::read_to_string(rig.dir.join(format!("{COPIES}-{}.json", std::process::id()))).unwrap();
        assert_eq!(listed, "[]");

        // The side chat is gone: its id starts over as a new one.
        rig.ask("again?");
        assert_eq!(rig.fake.spawns.lock().unwrap().last().unwrap(), &(Some("main-1".into()), Some("main-1".into())));
    }

    #[tokio::test]
    async fn a_side_chat_with_no_copy_yet_has_nothing_to_hand_over() {
        let rig = rig(None);
        assert_eq!(rig.chats.take("c1#side-a").await.unwrap_err(), "This side chat has ended");
        // Asked, but its agent hasn't named its session yet.
        rig.ask("why?");
        let err = rig.chats.take("c1#side-a").await.unwrap_err();
        assert!(err.contains("still starting"), "{err}");
        // It stays usable, and can be taken once it has one.
        rig.answers("side-1");
        assert_eq!(rig.chats.take("c1#side-a").await.unwrap().agent_session_id, "side-1");
        // No questions while it moves, or after.
        assert!(rig.chats.take("c1#side-a").await.is_err());
    }

    #[tokio::test]
    async fn a_side_chat_whose_copy_is_gone_cant_be_taken() {
        let rig = rig(Some(Duration::from_millis(20)));
        rig.ask("why?");
        rig.answers("side-1");
        // Closed for being idle, then its copy deleted behind Tilde's back.
        tokio::time::sleep(Duration::from_millis(60)).await;
        rig.fake.missing.lock().unwrap().push("side-1".into());
        let err = rig.chats.take("c1#side-a").await.unwrap_err();
        assert!(err.contains("gone"), "{err}");
    }

    #[tokio::test]
    async fn a_copy_that_couldnt_become_a_chat_is_deleted() {
        let rig = rig(None);
        rig.ask("why?");
        rig.answers("side-1");
        let taken = rig.chats.take("c1#side-a").await.unwrap();
        rig.chats.discard(&taken);
        assert_eq!(forgotten(&rig), vec!["side-1".to_string()]);
    }

    #[tokio::test]
    async fn the_agent_asks_to_become_a_chat_and_the_user_may_decline() {
        let rig = rig(None);
        rig.ask("fix the typo");
        let sink = rig.fake.sinks.lock().unwrap().last().unwrap().clone();
        sink(AgentEvent::AssistantBlock {
            message_id: "a1".into(),
            block: Block::ToolCall { tool_id: "t1".into(), name: CALL_NAME.into(), input: json!({}) },
            parent_tool_id: None,
        });
        let said = asks_to_move(&rig, " fix the typo in README ").await;
        assert_eq!(said, WAITING);
        let ask = events(&rig)
            .into_iter()
            .find_map(|e| match e {
                AgentEvent::SideMoveAsk { request_id, tool_id, reason } => Some((request_id, tool_id, reason)),
                _ => None,
            })
            .expect("the question");
        assert_eq!((ask.1.as_deref(), ask.2.as_deref()), (Some("t1"), Some("fix the typo in README")));
        // Asked again while it waits: no second question.
        assert_eq!(asks_to_move(&rig, "again").await, ASKED_ALREADY);
        rig.answers("side-1");

        // "Not now": the question closes, and the agent hears with the next message.
        assert!(rig.chats.decline_move("c1#side-a", "other").is_err());
        rig.chats.decline_move("c1#side-a", &ask.0).unwrap();
        let closed = AgentEvent::ApprovalAnswered { request_id: ask.0.clone(), decision: Decision::Deny, answers: None };
        assert!(events(&rig).contains(&closed));
        assert!(rig.chats.decline_move("c1#side-a", &ask.0).is_err());
        rig.ask("then just explain it");
        assert_eq!(rig.told().last().unwrap(), &format!("say (From the app, not the user: {DECLINED})\n\nthen just explain it"));
        rig.ask("thanks");
        assert_eq!(rig.told().last().unwrap(), "say thanks");

        // The question isn't part of what a chat made from it would hold.
        let taken = rig.chats.take("c1#side-a").await.unwrap();
        assert!(!taken.log.iter().any(|e| matches!(e, AgentEvent::SideMoveAsk { .. })));
        assert!(taken.log.iter().any(|e| matches!(e, AgentEvent::UserMessage { text, .. } if text == "then just explain it")));
    }

    #[tokio::test]
    async fn a_message_instead_of_an_answer_closes_the_question_to_move() {
        let rig = rig(None);
        rig.ask("fix the typo");
        assert_eq!(asks_to_move(&rig, "").await, WAITING);
        rig.answers("side-1");
        rig.ask("no, where is it?");
        assert_eq!(rig.told().last().unwrap(), &format!("say (From the app, not the user: {WROTE_INSTEAD})\n\nno, where is it?"));
        let answered = events(&rig).iter().filter(|e| matches!(e, AgentEvent::ApprovalAnswered { decision: Decision::Deny, .. })).count();
        assert_eq!(answered, 1);
        // It may ask again later.
        assert_eq!(asks_to_move(&rig, "").await, WAITING);
    }
}
