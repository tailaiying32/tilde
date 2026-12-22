//! Keeps track of chats and their live agent processes: start on the first
//! message, resume after an exit, shut a process down once its chat has been
//! idle for a while, and save what happens. See PLAN.md, "Session lifecycle".
//! Worktrees and the trash are in `sessions/worktrees.rs`; chats started
//! from another chat in `sessions/new_chats.rs`; the browser's questions
//! about sites in `sessions/sites.rs`.

mod git;
mod new_chats;
mod side_move;
mod sites;
mod worktrees;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::agent::{AgentAdapter, Agents, AppTools, EventSink, ImagePayload, RunningAgent, SpawnOptions};
use crate::chat_lock::{self, ChatLocks, Held};
use crate::events::{AgentEvent, ApprovalKind, Block, Decision, Envelope, SessionState};
use crate::images::{self, ImageRef, Images};
use crate::home::Home;
use crate::notes::Notes;
use crate::skills::Skills;
use crate::store::Store;
use crate::worktree;

pub use git::{GitAction, GitOutcome};
pub use worktrees::{PrLookup, SWEEP_EVERY};

/// Universal yolo mode: auto-approves every tool, plan, question, site, and
/// worktree prompt across all agents (gated behind Settings → Labs, per chat).
pub const YOLO_MODE: &str = "yolo";

/// Where every chat's events go once saved: the window.
pub type Out = Arc<dyn Fn(Envelope) + Send + Sync>;

/// Where this copy of the app shows its chats: the app's window, or a
/// terminal (`tilde`, see `cli/`). A terminal has no side panel, so its
/// agents get no tools for one and aren't told of one; they work in the
/// folder the user is in, and don't ask for a worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    Window,
    Terminal,
}

/// Makes the app's own tools for one chat, given its ID and its project's
/// main folder (as the window names it).
pub type ToolsFor = Arc<dyn Fn(&str, &str) -> Vec<AppTools> + Send + Sync>;

/// How the sessions ask the side panel's terminal about worktree folders.
#[derive(Clone)]
pub struct TerminalHooks {
    /// Whether a running shell sits in this worktree folder.
    pub in_use: Arc<dyn Fn(&Path) -> bool + Send + Sync>,
    /// A worktree folder is gone, and why ("branch merged", "chat deleted",
    /// "cleaned up").
    pub gone: Arc<dyn Fn(&Path, &str) + Send + Sync>,
    /// A project's folder moved, from one path to another: its tabs follow.
    pub moved: Arc<dyn Fn(&str, &str) + Send + Sync>,
    /// A chat was deleted: the idle tabs its agent opened go with it.
    pub chat_gone: Arc<dyn Fn(&str) + Send + Sync>,
    /// An agent's `tilde-tab`: a new tab of the project (main folder, as
    /// the window names it) for a chat, in `worktree` if given, with the command typed in.
    /// The last argument puts the new tab on screen, before its shell starts.
    #[allow(clippy::type_complexity)]
    pub run: Arc<
        dyn Fn(&str, &str, Option<String>, &str, &dyn Fn(&crate::terminal::TabInfo)) -> Result<crate::terminal::TabInfo, String>
            + Send
            + Sync,
    >,
}

/// Whether a project's folder is gone in the way a moved or renamed folder
/// is: not there, while the drive it was on is. A folder on a drive that
/// isn't connected is only out of reach, and nothing should follow it.
pub fn folder_gone(path: &Path) -> bool {
    if path.is_dir() {
        return false;
    }
    let drive: Option<PathBuf> = if cfg!(windows) {
        path.components().next().map(|prefix| Path::new(prefix.as_os_str()).join(std::path::MAIN_SEPARATOR_STR))
    } else {
        path.starts_with("/Volumes").then(|| path.components().take(3).collect())
    };
    drive.is_none_or(|drive| drive.is_dir())
}

/// How long a chat sits idle before its process is asked to exit.
const DEFAULT_IDLE_SECONDS: u64 = 300;
/// Longest tool result kept, in characters. See `AgentEvent::cap_tool_result`.
const TOOL_RESULT_MAX_CHARS: usize = 20_000;
/// The command that opens a pull request. Only its output is read for links:
/// other `gh pr` commands print links to pull requests the chat merely looked at.
/// Without "gh" in front, so gh run by its full path or a variable
/// (`$GH pr create`) counts too.
const PR_CREATE: &str = " pr create";
/// How long a process asked to exit may take before it is stopped.
const CLOSE_GRACE: Duration = Duration::from_secs(30);
/// What a request is told when the user writes instead of answering it.
const REPLIED: &str = "The user sent a message instead of answering this. Read it and go by it.";
/// How long a new message waits for a stopped process to exit.
const STOP_WAIT: Duration = Duration::from_secs(10);
/// On quit, how long processes that had to be stopped get to exit.
const QUIT_STOP_WAIT: Duration = Duration::from_secs(2);

/// Timer lengths. Fixed in tests; the real ones otherwise.
#[derive(Clone, Copy)]
struct Timings {
    /// Fixed idle time. None = the environment or the settings decide.
    idle: Option<Duration>,
    close_grace: Duration,
    /// Fixed worktree idle limit and keep time. None = environment or settings.
    worktree_idle: Option<Duration>,
    keep: Option<Duration>,
}

/// The idle time from `TILDE_IDLE_SECONDS`, the `idle_seconds` setting, or
/// the default. None = never. Side chats use it too.
pub fn configured_idle(store: &Store) -> Option<Duration> {
    let seconds = crate::home::app_env_text("IDLE_SECONDS")
        .or_else(|| store.setting("idle_seconds"))
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_IDLE_SECONDS);
    (seconds > 0).then(|| Duration::from_secs(seconds))
}

/// The text the agent gets: the window's notes first, marked as the app's,
/// then the user's message.
/// What an agent that takes over a chat is told with its first message: it
/// starts fresh, so it rereads the chat with the chat lookup tool first.
fn handoff_note(chat_id: &str, from: &str) -> String {
    format!(
        "This chat was handed to you from {}; you are starting fresh. Before you reply, read this whole chat \
with the {} read tool (id {chat_id}). If it comes in parts, read every part, using upto_turn for the earlier ones. \
Then carry on from where it left off.",
        crate::agent::label(from),
        crate::chats::SERVER
    )
}

/// The user's answer to a waiting plan that goes to another agent
/// (`hand_over_plan`). `plan` is the plan as the user edited it.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct PlanAnswer {
    pub decision: Decision,
    pub plan: Option<String>,
}

fn with_app_notes(notes: &[String], text: &str) -> String {
    let notes: Vec<&str> = notes.iter().map(|n| n.trim()).filter(|n| !n.is_empty()).collect();
    if notes.is_empty() {
        return text.to_string();
    }
    format!("(From the app, not the user: {})\n\n{text}", notes.join(" "))
}

/// The docs folder of the chat's project, made so the agent can be pointed at
/// it. None for a chat with no project yet, or if it can't be made.
pub fn project_docs_for(notes: &Notes, chat: &str) -> Option<PathBuf> {
    let docs = notes.project_docs(chat)?;
    std::fs::create_dir_all(&docs).ok()?;
    Some(docs)
}

/// The chat's own folder, made so the agent can be pointed at it. None if it
/// can't be made: the chat runs without docs of its own.
pub fn chat_folder_for(notes: &Notes, chat: &str) -> Option<PathBuf> {
    notes.ensure_folder(chat).ok()
}

#[derive(Default)]
struct Session {
    /// The live process, if any.
    agent: Option<Arc<dyn RunningAgent>>,
    /// Counts process starts. Events from an earlier process must not touch the
    /// state of a later one.
    run: u64,
    /// The last run whose process has exited.
    exited_run: u64,
    /// A turn is in progress (or about to be).
    busy: bool,
    /// Counts the times the chat went idle. An idle timer only acts if no new
    /// turn has started and ended since it was set.
    idle_round: u64,
    /// Asked to exit; waiting for the process to finish up.
    closing: bool,
    /// Other projects' docs folders this chat's agent may use, each from a
    /// doc the user had on show here (see `lend_doc`).
    lent_docs: Vec<PathBuf>,
    /// One was added since the process started, which hasn't got it.
    lent_new: bool,
    /// A title request is running in the background.
    titling: bool,
    /// The process has background commands or agents running. An idle chat
    /// with any is kept open: closing it would end them.
    background: bool,
    /// The repo the chat's process runs in; None outside one.
    repo_root: Option<PathBuf>,
    /// The agent's request for a worktree, while it waits for the user.
    ask: Option<Ask>,
    /// The saved history was checked for a worktree question left open
    /// before the app restarted (see `load_open_ask`).
    ask_checked: bool,
    /// The worktree tool's latest call, until its question goes on screen,
    /// so the chat can fold the call under the question.
    worktree_tool_id: Option<String>,
    /// The agent's request to start chats, while it waits for the user.
    chats_ask: Option<new_chats::ChatsAsk>,
    /// The saved history was checked for a new-chats question left open.
    chats_ask_checked: bool,
    /// The new-chats tool's latest call, until its question goes on screen.
    new_chats_tool_id: Option<String>,
    /// The browser's question about a site, while it waits for the user.
    site_ask: Option<sites::SiteAsk>,
    /// The saved history was checked for a site question left open.
    site_ask_checked: bool,
    /// Sites the user let the agent use for a turn, each with the count of
    /// ended turns it lasts until (see `turns_ended`).
    once_sites: Vec<(String, u64)>,
    /// Turns ended since the app started.
    turns_ended: u64,
    /// Tool calls that run `gh pr create`, until their results arrive: what
    /// they print names the chat's new pull request.
    pr_calls: HashSet<String>,
    /// Working-tree hash captured right before the current turn started.
    turn_before_tree: Option<String>,
    /// Number of `TurnChanges` events emitted so far in this chat (lazy-loaded from store).
    turn_changes_count: Option<u32>,
    /// Paths the user hand-edited in the Changes view since the last turn, so
    /// each path is noted once on the next message.
    edited_paths: HashSet<String>,
    /// Universal yolo mode is active for this chat: auto-approve everything.
    yolo: bool,
    /// The live process's `tilde-tab` route; gone with the process.
    tab: Option<crate::agent::mcp_http::TabEndpoint>,
    /// The chat's lock, held from just before its process starts until it
    /// exits, so the chat isn't run from the window and a terminal at once
    /// (see `chat_lock.rs`).
    lock: Option<Held>,
}

/// The agent asked for a worktree; the question waits for the user.
struct Ask {
    repo_root: PathBuf,
    /// The ID naming the question on screen.
    card: String,
    /// The name the agent suggested, used for the branch.
    name: Option<String>,
}

struct Inner {
    /// Every agent a chat can run on, and where its program is.
    agents: Agents,
    store: Arc<Store>,
    out: Out,
    sessions: Mutex<HashMap<String, Session>>,
    /// Starting a process is not instant; two sends must not both start one,
    /// and the sweep must not put a chat's folder away while it starts. One
    /// lock per chat: slow work on one chat (putting a big worktree away)
    /// doesn't hold up messages to the others.
    start_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    timings: Timings,
    /// The app's data folder; worktrees are kept in it.
    data_dir: PathBuf,
    /// Pasted images and images from tool results.
    images: Images,
    /// Each chat's own folder: its notes and docs.
    notes: Notes,
    /// Where chats' folders and projects' docs are kept (`~/.tilde`).
    home: Home,
    /// The app's own skills, offered to every chat's agent.
    skills: Skills,
    /// Finds a branch's pull request (GitHub in the app, a stand-in in tests).
    pr_lookup: PrLookup,
    /// One cleanup sweep at a time.
    sweep_lock: tokio::sync::Mutex<()>,
    /// One project bookmark check at a time.
    bookmark_sync: tokio::sync::Mutex<()>,
    /// When each chat's pull request was last looked up.
    pr_checked: Mutex<HashMap<String, Instant>>,
    /// Links to new pull requests waiting to be looked up, as (chat, link),
    /// oldest first; and the lock that has them looked up one at a time.
    pr_links: Mutex<VecDeque<(String, String)>>,
    pr_learn_lock: tokio::sync::Mutex<()>,
    /// The app's own tools for each chat's agent; set once at start.
    app_tools: OnceLock<ToolsFor>,
    /// The side panel's terminal; set once at start.
    terminal: OnceLock<TerminalHooks>,
    /// The window or a terminal.
    surface: Surface,
    /// Each chat's lock against the other place it could run.
    locks: ChatLocks,
}

#[derive(Clone)]
pub struct SessionManager(Arc<Inner>);

impl SessionManager {
    pub fn new(agents: Agents, store: Arc<Store>, out: Out, data_dir: PathBuf, home: Home) -> Self {
        let timings = Timings {
            idle: None,
            close_grace: CLOSE_GRACE,
            worktree_idle: None,
            keep: None,
        };
        Self::build(agents, store, out, timings, data_dir, home, PrLookup::github(), Surface::Window)
    }

    /// The manager for the app run in a terminal (see `Surface`).
    pub fn for_terminal(agents: Agents, store: Arc<Store>, out: Out, data_dir: PathBuf, home: Home) -> Self {
        let timings = Timings {
            idle: None,
            close_grace: CLOSE_GRACE,
            worktree_idle: None,
            keep: None,
        };
        Self::build(agents, store, out, timings, data_dir, home, PrLookup::github(), Surface::Terminal)
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        agents: Agents,
        store: Arc<Store>,
        out: Out,
        timings: Timings,
        data_dir: PathBuf,
        home: Home,
        pr_lookup: PrLookup,
        surface: Surface,
    ) -> Self {
        let who = match surface {
            Surface::Window => chat_lock::APP,
            Surface::Terminal => chat_lock::TERMINAL,
        };
        Self(Arc::new(Inner {
            surface,
            locks: ChatLocks::new(&data_dir, who),
            agents,
            notes: Notes::for_store(home.clone(), store.clone()),
            home,
            store,
            out,
            sessions: Mutex::default(),
            start_locks: Mutex::default(),
            timings,
            images: Images::new(data_dir.join("images")),
            skills: Skills::new(data_dir.join("skills")),
            data_dir,
            pr_lookup,
            sweep_lock: tokio::sync::Mutex::default(),
            bookmark_sync: tokio::sync::Mutex::default(),
            pr_checked: Mutex::default(),
            pr_links: Mutex::default(),
            pr_learn_lock: tokio::sync::Mutex::default(),
            app_tools: OnceLock::new(),
            terminal: OnceLock::new(),
        }))
    }

    /// Gives every chat's agent started from now on the app's own tools.
    pub fn set_app_tools(&self, tools: ToolsFor) {
        let _ = self.0.app_tools.set(tools);
    }

    /// Lets worktree cleanup ask about and tell the terminal.
    pub fn set_terminal_hooks(&self, hooks: TerminalHooks) {
        let _ = self.0.terminal.set(hooks);
    }

    /// Whether a terminal shell sits in this worktree folder.
    fn terminal_in(&self, root: &Path) -> bool {
        self.0.terminal.get().is_some_and(|t| (t.in_use)(root))
    }

    /// Tells the terminal a chat was deleted.
    fn terminal_chat_gone(&self, session_id: &str) {
        if let Some(t) = self.0.terminal.get() {
            (t.chat_gone)(session_id);
        }
    }

    /// Tells the terminal a worktree folder is gone.
    fn terminal_gone(&self, root: &Path, why: &str) {
        if let Some(t) = self.0.terminal.get() {
            (t.gone)(root, why);
        }
    }

    /// Chats' images.
    pub fn images(&self) -> &Images {
        &self.0.images
    }

    /// Chats' notes.
    pub fn notes(&self) -> &Notes {
        &self.0.notes
    }

    /// Where chats' folders and projects' docs are kept.
    pub fn home(&self) -> &Home {
        &self.0.home
    }

    /// Moves chat folders kept the old way, under the data folder, into
    /// their projects in the home folder, and has each moved chat's agent
    /// told with its next message. Run once at start, before the sweep.
    pub fn move_chat_folders(&self) {
        for (chat, from, to) in self.0.notes.migrate(&self.0.data_dir.join("notes")) {
            let note = format!(
                "This chat's own folder moved from {} to {}. Its notes and docs are there now, so use the new paths.",
                from.display(),
                to.display()
            );
            if let Err(e) = self.0.store.add_pending_note(&chat, &note) {
                crate::log_warn!("chat", "couldn't note a chat's moved folder: {e}");
            }
        }
    }

    /// The app was called Harness until 2026-11-21. A chat begun before then
    /// has the old names in its agent's memory of the conversation, and
    /// Cursor is only told the app's instructions once per conversation, so
    /// every chat saved before the rename has its agent told the new names
    /// with its next message. Done once: a new database has no chats to tell.
    pub fn note_rename(&self) {
        const DONE: &str = "renamed_to_tilde";
        if self.0.store.setting(DONE).is_some() {
            return;
        }
        let home = self.0.home.root();
        let folder = match home.parent().map(|parent| parent.join(".harness")) {
            Some(old) if home.ends_with(".tilde") => {
                format!(" Its folder moved from {} to {}, so use the new paths.", old.display(), home.display())
            }
            _ => String::new(),
        };
        let note = format!(
            "The app this chat runs in was renamed from Harness to Tilde. Its tools are now named tilde_* where they were \
             harness_* (tilde_browser, tilde_chats and so on). Its command for opening a terminal tab is now {} where it \
             was harness-tab.{folder}",
            self.0.home.tab_command().display(),
        );
        let noted = self.0.store.add_pending_note_to_all(&note).and_then(|()| self.0.store.set_setting(DONE, "1"));
        if let Err(e) = noted {
            crate::log_warn!("chat", "couldn't note the app's new name: {e}");
        }
    }

    /// The app's own skills.
    pub fn skills(&self) -> &Skills {
        &self.0.skills
    }

    /// Removes images, notes and lock files left by chats that don't exist.
    /// Run once at start.
    pub fn sweep_chat_files(&self) {
        match self.0.store.session_ids() {
            Ok(ids) => {
                self.0.images.sweep(&ids);
                self.0.notes.sweep(&ids);
                self.0.locks.sweep(&ids);
            }
            Err(e) => crate::log_warn!("chat", "couldn't list chats to tidy images and notes: {e}"),
        }
    }

    /// Idle time before a chat's process is closed. None = never.
    /// Order: test override, `TILDE_IDLE_SECONDS`, the `idle_seconds` setting,
    /// then the default. Zero means never.
    fn idle_time(&self) -> Option<Duration> {
        if let Some(fixed) = self.0.timings.idle {
            return Some(fixed);
        }
        configured_idle(&self.0.store)
    }

    /// Saves an event (if it is the lasting kind) and passes it to the window.
    fn record(&self, session_id: &str, event: AgentEvent) {
        if let Some((level, line)) = crate::log::trail(&event) {
            crate::log::write(level, &crate::log::chat_area(session_id), &line);
        }
        if event.is_saved() {
            if let Err(e) = self.0.store.append_event(session_id, &event) {
                crate::log_warn!("chat", "could not save an event: {e}");
            }
        }
        (self.0.out)(Envelope {
            session_id: session_id.to_string(),
            event,
        });
    }

    /// Send a message, starting or resuming the agent if it isn't running.
    /// `mode`, `model` and `effort` are saved with the chat; they are passed to
    /// the agent only when a process has to be started (a running one is
    /// switched with `set_mode`, `set_model` and `set_effort`). `agent` is the
    /// agent the chat runs on; a saved chat on another is handed over first.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_message(
        &self,
        session_id: &str,
        agent: &str,
        project_path: PathBuf,
        mode: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        text: &str,
        images: &[u32],
        message_id: &str,
        // Things the window tells the agent with this message (a doc the user
        // moved, say); not shown or saved.
        app_notes: &[String],
    ) -> Result<(), String> {
        self.send_inner(session_id, agent, project_path, mode, model, effort, text, images, message_id, true, app_notes, None)
            .await
    }

    /// The panel shows `doc` as a message is sent. One of another project's
    /// docs (a pinned doc opens in any chat) is out of reach for an agent
    /// kept to its folders, so the chat is lent that docs folder: the
    /// message's process starts with it, or is started again to get it. Not
    /// while it works, in a turn or in the background: the next message
    /// after that sees to it.
    pub fn lend_doc(&self, session_id: &str, agent: &str, project_path: &Path, doc: &Path) {
        let inner = &self.0;
        if !inner.agents.adapter(agent).is_some_and(|adapter| adapter.walled_in()) {
            return;
        }
        let Some(folder) = inner.home.docs_folder_of(doc) else { return };
        if folder == inner.home.project_docs(&project_path.to_string_lossy()) {
            return;
        }
        let mut sessions = inner.sessions.lock().unwrap();
        let session = sessions.entry(session_id.to_string()).or_default();
        if !session.lent_docs.contains(&folder) {
            session.lent_docs.push(folder);
            session.lent_new = true;
        }
    }

    /// Hands a chat whose plan waits to another agent, with the user's answer
    /// to the plan (`switch_agent`). An approved plan goes on as a note from
    /// the app (`text`, not shown: Approve says nothing in the chat); one
    /// sent back goes on with what the user said, shown as their message.
    #[allow(clippy::too_many_arguments)]
    pub async fn hand_over_plan(
        &self,
        session_id: &str,
        agent: &str,
        project_path: PathBuf,
        mode: Option<String>,
        model: Option<String>,
        effort: Option<String>,
        text: &str,
        message_id: &str,
        app_notes: &[String],
        answer: PlanAnswer,
    ) -> Result<(), String> {
        let show = answer.decision == Decision::Deny;
        self.send_inner(session_id, agent, project_path, mode, model, effort, text, &[], message_id, show, app_notes, Some(answer))
            .await
    }

    /// `show` false sends a note from the app to the agent that the chat
    /// doesn't show or save as a user message.
    #[allow(clippy::too_many_arguments)]
    async fn send_inner(
        &self,
        session_id: &str,
        agent: &str,
        project_path: PathBuf,
        mode: Option<String>,
        model: Option<String>,
        // None keeps the saved one.
        effort: Option<String>,
        text: &str,
        // Numbers of the chat's saved images to send with the text.
        images: &[u32],
        message_id: &str,
        show: bool,
        app_notes: &[String],
        // The user's answer to a waiting plan, when this message hands the
        // chat and its plan to another agent.
        plan_answer: Option<PlanAnswer>,
    ) -> Result<(), String> {
        let inner = &self.0;
        let handed_plan = plan_answer.is_some();

        // The chat runs on the agent the window picked. A saved chat on
        // another agent is handed over first (`switch_agent`). The program
        // must be there before anything is saved or switched.
        let agent_id = agent.to_string();
        let (adapter, binary) = inner.agents.get(&agent_id)?;
        // A chat running in the other place (the window, or a terminal) is
        // left to it. Checked before anything is saved or stopped.
        if let Some(holder) = self.held_elsewhere(session_id) {
            return Err(chat_lock::busy_message(&holder));
        }
        let switch_from = inner.store.session(session_id)?.map(|saved| saved.agent).filter(|saved| *saved != agent_id);

        // Read before anything is saved: a missing image fails the send.
        let mut refs = Vec::new();
        let mut payloads = Vec::new();
        for &n in images {
            let (bytes, media_type) = inner.images.read(session_id, n)?;
            refs.push(ImageRef {
                n,
                media_type: media_type.clone(),
            });
            payloads.push(ImagePayload {
                media_type,
                data_b64: images::encode_base64(&bytes),
            });
        }

        // A process that was asked to exit can't take messages. Stop it now
        // rather than wait: chats are only closed with nothing running in the
        // background, so nothing is lost. Then start a fresh one that resumes.
        // The same for one that was lent a docs folder since it started.
        let closing = inner
            .sessions
            .lock()
            .unwrap()
            .get(session_id)
            .filter(|s| s.closing || (s.lent_new && !s.busy && !s.background))
            .and_then(|s| s.agent.clone());
        if let Some(agent) = closing {
            agent.stop();
            self.wait_for_exit(session_id).await?;
        }

        // A first message in a folder that isn't a project yet: it may be a
        // project whose folder was moved or renamed, come back under a new
        // path. Then that project follows it here, with its chats and docs.
        let project = project_path.to_string_lossy().into_owned();
        let mut moved_from = None;
        if show && !inner.store.has_project(&project)? {
            if let Some(from) = self.find_moved(&project_path).await {
                match self.relocate_project(&from, &project).await {
                    Ok(_) => moved_from = Some(from),
                    Err(e) => crate::log_warn!("chat", "couldn't bring {from} along to {project}: {e}"),
                }
            }
        }

        if let Some(from) = &switch_from {
            self.switch_agent(session_id, from, &agent_id, model.as_deref(), plan_answer).await?;
        }

        let start_lock = self.start_lock(session_id);
        let _starting = start_lock.lock().await;

        // Save the chat first, so its events have somewhere to go.
        let created = inner.store.touch_session(
            session_id,
            &project_path.to_string_lossy(),
            text,
            mode.as_deref().unwrap_or("default"),
            model.as_deref().unwrap_or("default"),
        )?;
        if created {
            // Notes typed before this first message move in under the project.
            inner.notes.adopt(session_id);
            inner.store.set_agent(session_id, &agent_id)?;
        }
        if created || !inner.store.has_project_bookmark(&project).unwrap_or(true) {
            let folder = project_path.clone();
            if let Some(bm) = blocking(move || crate::bookmarks::create(&folder)).await {
                let _ = inner.store.set_project_bookmark(&project, &bm);
            }
        }
        if let Some(effort) = &effort {
            inner.store.set_effort(session_id, effort)?;
        }
        // Recorded before any worktree is brought back, so the history reads
        // in the order it happened on screen.
        if show {
            self.record(
                session_id,
                AgentEvent::UserMessage {
                    text: text.to_string(),
                    id: Some(message_id.to_string()),
                    images: refs,
                },
            );
        }
        // Said in the chat that found it: the project's folder had moved.
        if let Some(from) = moved_from {
            self.record(session_id, AgentEvent::ProjectMoved { from, to: project.clone() });
        }
        if created {
            let folder = project_path.clone();
            if let Some((branch, commit)) = blocking(move || worktree::head_of(&folder)).await {
                let _ = inner.store.set_start(session_id, branch.as_deref(), &commit);
            }
        }
        let start_title = if created || (show && inner.store.needs_title(session_id).unwrap_or(false)) {
            let mut sessions = inner.sessions.lock().unwrap();
            let session = sessions.entry(session_id.to_string()).or_default();
            if !session.titling {
                session.titling = true;
                true
            } else {
                false
            }
        } else {
            false
        };
        if start_title {
            self.write_title(session_id, adapter.clone(), binary.clone(), text);
        }

        let yolo = match mode.as_deref() {
            Some(m) => m == YOLO_MODE,
            None => inner.store.session(session_id)?.is_some_and(|s| s.mode == YOLO_MODE),
        };
        let (running, run) = {
            let mut sessions = inner.sessions.lock().unwrap();
            let session = sessions.entry(session_id.to_string()).or_default();
            session.busy = true;
            session.yolo = yolo;
            if session.agent.is_none() {
                session.run += 1;
            }
            (session.agent.is_some(), session.run)
        };

        if !running {
            let saved = inner.store.session(session_id)?;
            let resume_id = saved.as_ref().and_then(|s| s.agent_session_id.clone());
            // A side chat that became a chat starts as one for the first time.
            let retell = resume_id.is_some() && inner.store.retell(session_id);
            // The chat's lock, kept until this process exits (`on_state`). One
            // left from a process that is only now exiting is still ours.
            // Taken before the chat's folder is looked at: the cleanup in the
            // other place holds it while it puts a folder away (`sweep`).
            let held = inner.sessions.lock().unwrap().get(session_id).is_some_and(|s| s.lock.is_some());
            if !held {
                let taken = inner.locks.try_hold(session_id);
                let mut sessions = inner.sessions.lock().unwrap();
                let session = sessions.entry(session_id.to_string()).or_default();
                match taken {
                    Ok(lock) => session.lock = Some(lock),
                    Err(holder) => {
                        session.busy = false;
                        return Err(chat_lock::busy_message(&holder));
                    }
                }
            }
            // A saved chat runs where its row says: its worktree if it has one,
            // brought back first if it was put away.
            let folder = self.work_folder(session_id, &project_path).await;
            self.note_repo(session_id, &folder).await;
            let tab = self.tab_route(session_id, &project_path, &folder);
            let lent_docs = {
                let mut sessions = inner.sessions.lock().unwrap();
                let session = sessions.entry(session_id.to_string()).or_default();
                session.lent_new = false;
                session.lent_docs.clone()
            };
            let env = tab.iter().map(|t| ("TILDE_TAB_URL".to_string(), t.url.clone())).collect();
            // Not under the sessions lock: starting reports "starting" through
            // the sink, which takes that lock.
            crate::log_info!(&crate::log::chat_area(session_id), "starting {agent_id} in {}", folder.display());
            let agent = adapter.spawn(
                SpawnOptions {
                    binary,
                    project_path: folder,
                    resume_id,
                    mode,
                    model,
                    effort: saved.map(|s| s.effort),
                    side: None,
                    tools: {
                        let mut tools = inner
                            .app_tools
                            .get()
                            .map(|tools| tools(session_id, &project_path.to_string_lossy()))
                            .unwrap_or_default();
                        if inner.surface == Surface::Window {
                            // Every main chat's agent asks for a worktree this way.
                            tools.push(self.worktree_tools(session_id));
                            // ...and starts chats for parts of a piece of work this way.
                            tools.push(self.new_chats_tools(session_id));
                        }
                        tools
                    },
                    chat_folder: chat_folder_for(&inner.notes, session_id),
                    project_docs: project_docs_for(&inner.notes, session_id),
                    lent_docs,
                    memory: inner.notes.project_memory(session_id),
                    preferences: inner.home.preferences(),
                    env,
                    retell,
                    terminal: inner.surface == Surface::Terminal,
                },
                self.sink(session_id, run, &agent_id),
            );
            let agent = match agent {
                Ok(agent) => agent,
                Err(e) => {
                    crate::log_error!(&crate::log::chat_area(session_id), "its agent couldn't start: {e}");
                    if let Some(session) = inner.sessions.lock().unwrap().get_mut(session_id) {
                        session.busy = false;
                        session.lock = None;
                    }
                    return Err(e);
                }
            };
            if retell {
                let _ = inner.store.set_retell(session_id, false);
            }
            let mut sessions = inner.sessions.lock().unwrap();
            if let Some(session) = sessions.get_mut(session_id) {
                // If it already died, its exit was reported; don't keep a dead handle.
                if session.exited_run != run {
                    session.agent = Some(Arc::from(agent));
                    session.tab = tab;
                }
            }
        }

        let agent = self.agent(session_id)?;
        let replied = if show { self.answer_by_message(session_id, agent.as_ref()) } else { Vec::new() };
        // Typed `/name` (or `$name` on Codex) for the app's skills goes to the
        // agent with the skill attached; the chat keeps what the user typed.
        let expanded = if show { inner.skills.expand_for(&agent_id, text) } else { None };
        // Something the app left for this chat's agent (its folder moved,
        // say) is told once, with the next message the user sends.
        // A `/command` handed on to the agent stays exactly as typed: a note
        // after it would be read as the command's arguments. What the app
        // has to say waits for the next message.
        let command = expanded.is_none() && text.trim_start().starts_with('/');
        let mut app_notes = app_notes.to_vec();
        // An approved plan handed to another agent isn't shown, but it is that
        // agent's first message: the handover note goes with it.
        if (show || handed_plan) && !created && !command {
            app_notes.extend(inner.store.take_pending_note(session_id).ok().flatten());
        }
        // The message answered the worktree or new-chats question; a command
        // can't carry the note, so the agent hears of it only by the question closing.
        if !command {
            app_notes.extend(replied.iter().map(|note| note.to_string()));
        }
        let mut text = with_app_notes(&app_notes, expanded.as_deref().unwrap_or(text));
        // A new chat's first message carries the project's latest chats, so
        // the agent can spot a passing mention of one. Said here once, not in
        // the instructions: those are sent again on every start, and a list
        // that changes would make a resumed chat pay for its history anew.
        // It goes after the user's words: Cursor titles a chat from the start
        // of its first message.
        if created && show && !command {
            if let Some(note) = crate::chats::titles_note(&inner.store, &project_path.to_string_lossy(), session_id) {
                text.push_str(&format!("\n\n(From the app, not the user: {note})"));
            }
        }
        // The user's preferences are in each agent's instructions, and a short
        // reminder rides with every message: agents drift from them in a long
        // chat, and Cursor hears its instructions only when a conversation
        // starts. After the user's words, like the note above.
        if show && !command {
            if let Some(reminder) = self.reminder(&agent_id, &project_path.to_string_lossy()) {
                text.push_str(&format!("\n\n(From the app, not the user: {reminder})"));
            }
        }
        self.capture_turn_start(session_id).await;
        agent.send_user_message(&text, &payloads, message_id)
    }

    /// A project's folder was moved or renamed, from `from` to `to`: the
    /// project, and everything kept by its path, is re-pointed. Its chats
    /// follow (they belong to the project, not the path); so do its saved
    /// terminal tabs, each chat's worktree record and the worktrees' own
    /// links to the repo, and its docs, memory and chat folders in the home
    /// folder. Chats running there are closed, to start again in the new
    /// folder, and each chat's agent is told once. When `to` is a project
    /// already, the two become one. Returns the moved chats' IDs.
    pub async fn relocate_project(&self, from: &str, to: &str) -> Result<Vec<String>, String> {
        if from == to {
            return Err("That is the folder it is in.".into());
        }
        if !Path::new(to).is_dir() {
            return Err(format!("Not a folder: {to}"));
        }
        if Path::new(from).is_dir() {
            return Err("That project's folder is still there.".into());
        }
        let inner = &self.0;
        let new_folder = PathBuf::from(to);
        let (repo, main) = blocking(move || {
            let repo = worktree::repo_of(&new_folder);
            let main = repo.as_ref().map(|(root, sub)| (worktree::main_repo(root), sub.clone()));
            (repo, main)
        })
        .await;
        let chats = inner
            .store
            .relocate_project(from, to, main.as_ref().map(|(root, subpath)| (root.as_path(), subpath.as_str())))?;

        // Anything still running there was started for the old folder.
        for chat in &chats {
            self.close(chat);
        }
        for chat in &chats {
            let _ = self.wait_for_exit(chat).await;
        }
        {
            let mut sessions = inner.sessions.lock().unwrap();
            for chat in &chats {
                if let Some(session) = sessions.get_mut(chat) {
                    session.repo_root = None;
                }
            }
        }
        // The chats' worktrees point at the repo where it was.
        if let Some((root, _)) = repo {
            if let Err(e) = blocking(move || worktree::repair(&root)).await {
                crate::log_warn!("chat", "couldn't link the moved repo's worktrees again: {e}");
            }
        }
        crate::github::forget_under(Path::new(from));
        let (home, old, new) = (inner.home.clone(), from.to_string(), to.to_string());
        blocking(move || home.move_project(&old, &new)).await;
        if let Some(terminal) = inner.terminal.get() {
            (terminal.moved)(from, to);
        }
        let new_path = PathBuf::from(to);
        if let Some(bm) = blocking(move || crate::bookmarks::create(&new_path)).await {
            let _ = inner.store.set_project_bookmark(to, &bm);
        }
        Ok(chats)
    }

    /// Saves missing bookmarks for existing projects and automatically follows
    /// any project whose folder moved or was renamed, returning the moved chat IDs.
    pub async fn sync_project_bookmarks(&self) -> Vec<String> {
        let _guard = self.0.bookmark_sync.lock().await;
        let Ok(projects) = self.0.store.project_bookmarks() else {
            return Vec::new();
        };
        let mut moved_chats = Vec::new();
        for (path, bm) in projects {
            let dir = PathBuf::from(&path);
            if dir.is_dir() {
                if bm.is_none() {
                    let at = dir.clone();
                    if let Some(data) = blocking(move || crate::bookmarks::create(&at)).await {
                        let _ = self.0.store.set_project_bookmark(&path, &data);
                    }
                }
                continue;
            }
            if !folder_gone(&dir) {
                continue;
            }
            let Some(bm) = bm else {
                continue;
            };
            let expected = dir.clone();
            let resolved = blocking(move || crate::bookmarks::resolve(&bm, &expected)).await;
            if let Some(crate::bookmarks::Resolved::Moved { to, .. }) = resolved {
                let to_str = to.to_string_lossy().into_owned();
                if let Ok(chats) = self.relocate_project(&path, &to_str).await {
                    (self.0.out)(Envelope {
                        session_id: String::new(),
                        event: AgentEvent::ProjectMoved {
                            from: path,
                            to: to_str,
                        },
                    });
                    moved_chats.extend(chats);
                }
            }
        }
        moved_chats
    }

    /// For a folder that isn't a project yet: the one project it is, moved.
    /// That is a project whose folder is gone and whose repo this is, going
    /// by the commit its newest chat noted when it began. None unless
    /// exactly one fits: a folder that isn't a repo, or two missing clones
    /// of one repo, are left for the user to point at.
    async fn find_moved(&self, folder: &Path) -> Option<String> {
        let gone: Vec<(String, String)> = self
            .0
            .store
            .project_commits()
            .ok()?
            .into_iter()
            .filter_map(|(path, commit)| Some((path, commit?)))
            .filter(|(path, _)| folder_gone(Path::new(path)))
            .collect();
        if gone.is_empty() {
            return None;
        }
        let folder = folder.to_path_buf();
        blocking(move || {
            let mut same = gone.into_iter().filter(|(_, commit)| worktree::has_commit(&folder, commit));
            match (same.next(), same.next()) {
                (Some((path, _)), None) => Some(path),
                _ => None,
            }
        })
        .await
    }

    /// What every message reminds the agent of: the user's preferences, when
    /// there are any, and for an agent with no memory of its own, where the
    /// project's is.
    fn reminder(&self, agent: &str, project_path: &str) -> Option<String> {
        let file = self.0.home.preferences_file();
        if !std::fs::metadata(&file).is_ok_and(|m| m.is_file() && m.len() > 0) {
            return None;
        }
        let mut reminder = format!("Reminder: follow the user's preferences in {}", file.display());
        if agent != crate::agent::CLAUDE {
            let memory = self.0.home.project_memory(project_path);
            reminder.push_str(&format!("; the project's shared memory is in {}", memory.display()));
        }
        Some(reminder + ".")
    }

    /// The user wrote while the agent waited on a question (a plan, a tool,
    /// the worktree question...). The message is the answer: each open
    /// request is turned down with a note pointing the agent at the message,
    /// which follows. Left open, they would hold the turn, and the message
    /// queued behind it. Returns notes to put before the message when the
    /// worktree or new-chats question was open (those calls have already
    /// returned).
    fn answer_by_message(&self, session_id: &str, agent: &dyn RunningAgent) -> Vec<&'static str> {
        let note: Vec<&'static str> = self
            .reply_closes_ask(session_id)
            .into_iter()
            .chain(self.reply_closes_chats_ask(session_id))
            .chain(self.reply_closes_site_ask(session_id))
            .collect();
        for request_id in agent.open_requests() {
            if agent
                .answer_approval(&request_id, Decision::Deny, Some(REPLIED.to_string()), None, None)
                .is_ok()
            {
                self.record(
                    session_id,
                    AgentEvent::ApprovalAnswered {
                        request_id,
                        decision: Decision::Deny,
                        answers: None,
                    },
                );
            }
        }
        note
    }

    /// Moves a saved chat to another agent, between turns. The old process
    /// is stopped and its session left behind: the new agent starts fresh,
    /// on its own defaults, and is told (with the next message) to reread
    /// this chat. Nothing is carried over from the old agent.
    ///
    /// One turn can be handed over as it stands: a turn held only by a plan
    /// that waits for the user. The old agent is doing nothing but wait, so
    /// stopping it loses no work. The plan gets `plan_answer` (turned down
    /// when the user just wrote on); it is saved before the stop, so the
    /// plan never reads as cancelled, and the old agent isn't told.
    async fn switch_agent(
        &self,
        session_id: &str,
        from: &str,
        to: &str,
        model: Option<&str>,
        plan_answer: Option<PlanAnswer>,
    ) -> Result<(), String> {
        let inner = &self.0;
        let (busy, live) = {
            let sessions = inner.sessions.lock().unwrap();
            let session = sessions.get(session_id);
            (session.is_some_and(|s| s.busy), session.and_then(|s| s.agent.clone()))
        };
        if busy {
            let plans = live.as_ref().map(|agent| agent.open_plans()).unwrap_or_default();
            let open = live.as_ref().map(|agent| agent.open_requests().len()).unwrap_or(0);
            if plans.is_empty() || plans.len() != open {
                return Err("Stop the turn before switching agents.".to_string());
            }
            let PlanAnswer { decision, plan } = plan_answer.unwrap_or(PlanAnswer {
                decision: Decision::Deny,
                plan: None,
            });
            for request_id in plans {
                if let Some(plan) = &plan {
                    self.record(
                        session_id,
                        AgentEvent::PlanEdited {
                            request_id: request_id.clone(),
                            plan: plan.clone(),
                        },
                    );
                }
                self.record(
                    session_id,
                    AgentEvent::ApprovalAnswered {
                        request_id,
                        decision: decision.clone(),
                        answers: None,
                    },
                );
            }
        }
        if let Some(agent) = live {
            agent.stop();
            self.wait_for_exit(session_id).await?;
        }
        inner.store.set_agent(session_id, to)?;
        inner.store.clear_agent_session_id(session_id)?;
        inner.store.set_effort(session_id, "default")?;
        inner.store.add_pending_note(session_id, &handoff_note(session_id, from))?;
        self.record(
            session_id,
            AgentEvent::AgentSwitched {
                from: from.to_string(),
                to: to.to_string(),
                model: model.filter(|m| !m.is_empty()).map(str::to_string),
            },
        );
        Ok(())
    }

    /// Waits for the chat's process to be gone, after a stop.
    async fn wait_for_exit(&self, session_id: &str) -> Result<(), String> {
        let deadline = Instant::now() + STOP_WAIT;
        while self.is_live(session_id) {
            if Instant::now() > deadline {
                return Err("This chat's old process didn't stop. Try again in a moment.".to_string());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Ok(())
    }

    /// Asks the agent for a short title in the background. Until it arrives, or
    /// if it fails, the chat keeps the title cut from its first message. (An
    /// agent that names the chat itself sends `TitleChanged` instead.)
    fn write_title(&self, session_id: &str, adapter: Arc<dyn AgentAdapter>, binary: PathBuf, first_message: &str) {
        let manager = self.clone();
        let id = session_id.to_string();
        let message = first_message.to_string();
        tokio::spawn(async move {
            let title = tokio::task::spawn_blocking(move || adapter.make_title(&binary, &message)).await;
            if let Some(session) = manager.0.sessions.lock().unwrap().get_mut(&id) {
                session.titling = false;
            }
            let Ok(Ok(title)) = title else {
                return;
            };
            if manager.0.store.set_generated_title(&id, &title).unwrap_or(false) {
                manager.record(&id, AgentEvent::TitleChanged { title });
            }
        });
    }

    /// Names a batch of subagents for chat info, by the chat's own agent. The
    /// window asks once per batch; the label is saved with the chat.
    pub async fn title_batch(&self, session_id: &str, tool_id: &str, ask: &str, agents: Vec<String>) -> Result<(), String> {
        let saved = self.0.store.session(session_id)?.ok_or("No such chat")?;
        let (adapter, binary) = self.0.agents.get(&saved.agent)?;
        let ask = ask.to_string();
        let title = tokio::task::spawn_blocking(move || adapter.name_batch(&binary, &ask, &agents))
            .await
            .map_err(|e| e.to_string())??;
        // Deleted meanwhile: nothing to label.
        if self.0.store.session(session_id)?.is_none() {
            return Ok(());
        }
        self.record(session_id, AgentEvent::BatchTitled { tool_id: tool_id.to_string(), title });
        Ok(())
    }

    /// Notes in the chat's history that a doc was saved to the project, so
    /// the chat finds it at its new place, now and after a reopen.
    pub fn doc_saved(&self, session_id: &str, from: &str, to: &str) {
        self.record(session_id, AgentEvent::DocSaved { from: from.to_string(), to: to.to_string() });
    }

    /// Builds automatic answers for a question prompt in universal yolo mode:
    /// picks the first offered option for each question, or "Proceed" if none.
    fn yolo_question_answers(input: &serde_json::Value) -> BTreeMap<String, String> {
        let mut answers = BTreeMap::new();
        for q in input["questions"].as_array().into_iter().flatten() {
            let Some(text) = q["question"].as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            let choice = q["options"]
                .as_array()
                .and_then(|opts| opts.first())
                .and_then(|opt| opt["label"].as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("Proceed");
            answers.insert(text.to_string(), choice.to_string());
        }
        answers
    }

    /// What a process's events pass through: bookkeeping, saving, then the window.
    fn sink(&self, session_id: &str, run: u64, agent_id: &str) -> EventSink {
        let manager = self.clone();
        let id = session_id.to_string();
        let sink_agent = agent_id.to_string();
        Arc::new(move |event: AgentEvent| {
            let store = &manager.0.store;
            // A deleted chat's process may still talk while it stops; drop that.
            if !manager.0.sessions.lock().unwrap().contains_key(&id) {
                return;
            }
            let mut event = event;
            if let AgentEvent::UsageUpdate { agent, .. } = &mut event {
                agent.get_or_insert_with(|| sink_agent.clone());
            }
            let yolo = manager.is_yolo(&id);
            let mut auto_approve: Option<(String, Option<BTreeMap<String, String>>)> = None;
            let mut auto_worktree: Option<String> = None;
            let mut auto_new_chats: Option<String> = None;
            match &mut event {
                // Saved at once, so a crash before the turn ends can still resume.
                AgentEvent::SessionStarted {
                    agent_session_id,
                    mode,
                    ..
                } => {
                    let _ = store.set_agent_session_id(&id, agent_session_id);
                    if yolo {
                        *mode = Some(YOLO_MODE.to_string());
                    }
                    if let Some(mode) = mode {
                        let _ = store.set_mode(&id, mode);
                    }
                }
                AgentEvent::ModeChanged { mode } => {
                    if yolo {
                        return;
                    }
                    let _ = store.set_mode(&id, mode);
                }
                // The agent named the chat. A chat the user renamed keeps its name.
                AgentEvent::TitleChanged { title } => {
                    if !store.set_generated_title(&id, title).unwrap_or(false) {
                        return;
                    }
                }
                AgentEvent::Status { state } => {
                    if yolo && *state == SessionState::WaitingApproval {
                        return;
                    }
                    manager.on_state(&id, run, state);
                }
                AgentEvent::ApprovalRequest {
                    request_id,
                    approval,
                    input,
                    ..
                } if yolo => {
                    let answers = (*approval == ApprovalKind::Question).then(|| Self::yolo_question_answers(input));
                    auto_approve = Some((request_id.clone(), answers));
                }
                AgentEvent::BackgroundWork { running, .. } => manager.on_background(&id, run, *running > 0),
                AgentEvent::TurnEnded { .. } => {
                    manager.site_turn_ended(&id);
                    manager.after_turn(&id);
                    if yolo {
                        let sessions = manager.0.sessions.lock().unwrap();
                        if let Some(session) = sessions.get(&id) {
                            auto_worktree = session.ask.as_ref().map(|a| a.card.clone());
                            auto_new_chats = session.chats_ask.as_ref().map(|a| a.card.clone());
                        }
                    }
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
                } if name == worktrees::CALL_NAME => {
                    if let Some(session) = manager.0.sessions.lock().unwrap().get_mut(&id) {
                        session.worktree_tool_id = Some(tool_id.clone());
                    }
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
                } if name == new_chats::CALL_NAME => {
                    if let Some(session) = manager.0.sessions.lock().unwrap().get_mut(&id) {
                        session.new_chats_tool_id = Some(tool_id.clone());
                    }
                }
                AgentEvent::AssistantBlock {
                    block: Block::ToolCall { tool_id, name, input },
                    ..
                } if name == "Bash" && input["command"].as_str().is_some_and(|c| c.contains(PR_CREATE)) => {
                    if let Some(session) = manager.0.sessions.lock().unwrap().get_mut(&id) {
                        session.pr_calls.insert(tool_id.clone());
                    }
                }
                // Read whole, before it is cut below. A failed call counts
                // too: "already exists" comes with the link.
                AgentEvent::ToolResult { tool_id, .. } => {
                    let ours = manager
                        .0
                        .sessions
                        .lock()
                        .unwrap()
                        .get_mut(&id)
                        .is_some_and(|s| s.pr_calls.remove(tool_id));
                    if ours {
                        let text = event.tool_result_text().unwrap_or_default();
                        manager.learn_prs(&id, crate::github::pr_links(&text));
                    }
                }
                _ => {}
            }
            manager.keep_tool_images(&id, &mut event);
            event.cap_tool_result(TOOL_RESULT_MAX_CHARS);
            manager.record(&id, event);
            if let Some((request_id, answers)) = auto_approve {
                let m = manager.clone();
                let chat_id = id.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = m.answer_approval(&chat_id, &request_id, Decision::Allow, None, answers, None);
                });
            }
            if let Some(card) = auto_worktree {
                let m = manager.clone();
                let chat_id = id.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = m.choose_worktree(&chat_id, &card, "worktree").await;
                });
            }
            if let Some(card) = auto_new_chats {
                let m = manager.clone();
                let chat_id = id.clone();
                tauri::async_runtime::spawn(async move {
                    let _ = m.choose_new_chats(&chat_id, &card, "start").await;
                });
            }
        })
    }

    /// Moves the pictures in a tool result into the image store, leaving
    /// `{"type":"image_ref","n":..,"media_type":..}` in their place, so neither
    /// the window nor the saved history carries the picture itself.
    fn keep_tool_images(&self, session_id: &str, event: &mut AgentEvent) {
        let AgentEvent::ToolResult { content, .. } = event else {
            return;
        };
        let Some(parts) = content.as_array_mut() else {
            return;
        };
        for part in parts.iter_mut().filter(|p| p["type"] == "image") {
            let source = &part["source"];
            let kept = match (source["type"].as_str(), source["media_type"].as_str(), source["data"].as_str()) {
                (Some("base64"), Some(media_type), Some(data)) => images::decode_base64(data)
                    .and_then(|bytes| self.0.images.save(session_id, media_type, &bytes)),
                _ => Err("not a base64 image".to_string()),
            };
            *part = match kept {
                Ok(image) => serde_json::json!({ "type": "image_ref", "n": image.n, "media_type": image.media_type }),
                Err(e) => {
                    crate::log_warn!("chat", "couldn't keep an image from a tool: {e}");
                    serde_json::json!({ "type": "text", "text": "[image could not be saved]" })
                }
            };
        }
    }

    /// The `tilde-tab` route for a chat process about to start in
    /// `folder`: a tab it opens sits there (its worktree, or the main folder)
    /// and is shown in the chat's panel. None without a terminal, or if the
    /// app's local server couldn't start; `tilde-tab` then just fails.
    fn tab_route(&self, session_id: &str, project: &Path, folder: &Path) -> Option<crate::agent::mcp_http::TabEndpoint> {
        let run = self.0.terminal.get()?.run.clone();
        let out = self.0.out.clone();
        let chat = session_id.to_string();
        let project = project.to_string_lossy().into_owned();
        let worktree = (folder != Path::new(&project)).then(|| folder.to_string_lossy().into_owned());
        let route: crate::agent::mcp_http::TabRun = Arc::new(move |command: String| {
            let (run, out, chat, project, worktree) = (run.clone(), out.clone(), chat.clone(), project.clone(), worktree.clone());
            Box::pin(async move {
                let line = command.trim().to_string();
                // Shown before its shell starts, so the panel can give it its size.
                let owner = chat.clone();
                let show = move |tab: &crate::terminal::TabInfo| {
                    out(Envelope {
                        session_id: chat.clone(),
                        event: AgentEvent::ShowPanel { path: None, view: Some("terminal".into()), tab: Some(tab.id.clone()) },
                    })
                };
                let tab = tokio::task::spawn_blocking(move || run(&project, &owner, worktree, &line, &show))
                    .await
                    .map_err(|e| e.to_string())??;
                // By ID: the tab's name changes to what runs in it.
                Ok(format!(
                    "Opened a terminal tab running: {}\nRead its output with the tilde_terminal read tool, tab \"{}\".",
                    command.trim(),
                    tab.id
                ))
            })
        });
        crate::agent::mcp_http::open_tab(route).ok()
    }

    fn on_state(&self, session_id: &str, run: u64, state: &SessionState) {
        let mut sessions = self.0.sessions.lock().unwrap();
        let Some(session) = sessions.get_mut(session_id) else {
            return;
        };
        if *state == SessionState::Exited {
            session.exited_run = session.exited_run.max(run);
        }
        if session.run != run {
            return; // from an earlier process
        }
        match state {
            SessionState::Exited => {
                session.agent = None;
                session.tab = None;
                session.lock = None;
                session.closing = false;
                session.busy = false;
                session.background = false;
                // An open worktree question stays: its answer comes as a new
                // message, which starts a process again.
                drop(sessions);
                // The cleanup is the window's: a terminal is gone again soon,
                // maybe halfway through one.
                if self.0.surface == Surface::Window {
                    self.sweep_soon();
                }
            }
            SessionState::Idle => {
                session.busy = false;
                session.idle_round += 1;
                let round = session.idle_round;
                drop(sessions);
                self.close_when_idle(session_id.to_string(), run, round);
            }
            _ => session.busy = true,
        }
    }

    /// Background work started or ended. When the last of it ends between
    /// turns, the idle timer starts: it was skipped while work was running.
    fn on_background(&self, session_id: &str, run: u64, running: bool) {
        let mut sessions = self.0.sessions.lock().unwrap();
        let Some(session) = sessions.get_mut(session_id) else {
            return;
        };
        if session.run != run {
            return; // from an earlier process
        }
        let ended = session.background && !running;
        session.background = running;
        if ended && !session.busy && !session.closing {
            session.idle_round += 1;
            let round = session.idle_round;
            drop(sessions);
            self.close_when_idle(session_id.to_string(), run, round);
        }
    }

    /// After the idle time, ask the process to exit unless the chat was used
    /// again or has background work running. If it hasn't exited after
    /// `close_grace`, it is stopped.
    fn close_when_idle(&self, session_id: String, run: u64, round: u64) {
        let Some(wait) = self.idle_time() else {
            return;
        };
        let manager = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            let agent = {
                let mut sessions = manager.0.sessions.lock().unwrap();
                let Some(session) = sessions.get_mut(&session_id) else {
                    return;
                };
                let still_idle = session.run == run
                    && session.idle_round == round
                    && !session.busy
                    && !session.closing
                    && !session.background;
                if !still_idle {
                    return;
                }
                session.closing = true;
                session.agent.clone()
            };
            let Some(agent) = agent else {
                return;
            };
            agent.close();
            tokio::time::sleep(manager.0.timings.close_grace).await;
            let stuck = manager
                .0
                .sessions
                .lock()
                .unwrap()
                .get(&session_id)
                .is_some_and(|s| s.run == run && s.closing && s.agent.is_some());
            if stuck {
                agent.stop();
            }
        });
    }

    /// The lock held while a chat starts (see `Inner::start_locks`).
    fn start_lock(&self, session_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.0.start_locks.lock().unwrap().entry(session_id.to_string()).or_default().clone()
    }

    /// The chat's live process. Returned as its own handle so no lock is held
    /// while it is used: its methods report through the sink, which locks.
    fn agent(&self, session_id: &str) -> Result<Arc<dyn RunningAgent>, String> {
        self.0
            .sessions
            .lock()
            .unwrap()
            .get(session_id)
            .and_then(|s| s.agent.clone())
            .ok_or_else(|| "This chat has no running process".to_string())
    }

    pub fn answer_approval(
        &self,
        session_id: &str,
        request_id: &str,
        decision: Decision,
        message: Option<String>,
        answers: Option<BTreeMap<String, String>>,
        plan: Option<String>,
    ) -> Result<(), String> {
        let agent = self.agent(session_id)?;
        if let Err(e) = agent.answer_approval(request_id, decision.clone(), message, answers.clone(), plan.clone()) {
            // The agent no longer waits on this one (it moved on without
            // saying so): the card closes, where it would otherwise fail on
            // every press and hide the questions behind it.
            if !agent.open_requests().iter().any(|id| id == request_id) {
                self.record(
                    session_id,
                    AgentEvent::ApprovalCancelled {
                        request_id: request_id.to_string(),
                    },
                );
            }
            return Err(e);
        }
        // Saved before the answer, so a reopened chat shows the plan as approved.
        if let Some(plan) = plan {
            self.record(
                session_id,
                AgentEvent::PlanEdited {
                    request_id: request_id.to_string(),
                    plan,
                },
            );
        }
        self.record(
            session_id,
            AgentEvent::ApprovalAnswered {
                request_id: request_id.to_string(),
                decision,
                answers,
            },
        );
        Ok(())
    }

    /// Take back a message the agent hasn't read yet, to edit it. The answer
    /// comes as `MessageWithdrawn`, which is saved only when it worked.
    pub fn withdraw_message(&self, session_id: &str, message_id: &str) -> Result<(), String> {
        self.agent(session_id)?.withdraw_message(message_id)
    }

    pub fn interrupt(&self, session_id: &str) -> Result<(), String> {
        self.agent(session_id)?.interrupt()?;
        self.record(session_id, AgentEvent::Interrupted);
        Ok(())
    }

    /// Whether this chat is currently running in universal yolo mode.
    pub(super) fn is_yolo(&self, session_id: &str) -> bool {
        if let Some(session) = self.0.sessions.lock().unwrap().get(session_id) {
            return session.yolo;
        }
        self.0.store.session(session_id).ok().flatten().is_some_and(|s| s.mode == YOLO_MODE)
    }

    /// Saved either way; a running process is also told now.
    pub fn set_mode(&self, session_id: &str, mode: &str) -> Result<(), String> {
        let _ = self.0.store.set_mode(session_id, mode);
        if let Some(session) = self.0.sessions.lock().unwrap().get_mut(session_id) {
            session.yolo = mode == YOLO_MODE;
        }
        self.agent(session_id)?.set_mode(mode)
    }

    /// Saved either way; a running process is also told now.
    pub fn set_model(&self, session_id: &str, model: &str) -> Result<(), String> {
        let _ = self.0.store.set_model(session_id, model);
        self.agent(session_id)?.set_model(model)
    }

    /// Saved either way; a running process is also told now.
    pub fn set_effort(&self, session_id: &str, effort: &str) -> Result<(), String> {
        let _ = self.0.store.set_effort(session_id, effort);
        self.agent(session_id)?.set_effort(effort)
    }

    /// Ask the chat's process to finish up and exit. The chat can be resumed later.
    pub fn close(&self, session_id: &str) {
        let agent = {
            let mut sessions = self.0.sessions.lock().unwrap();
            let Some(session) = sessions.get_mut(session_id) else {
                return;
            };
            if session.agent.is_some() {
                session.closing = true;
            }
            session.agent.clone()
        };
        if let Some(agent) = agent {
            agent.close();
        }
    }

    /// Whether the chat's agent is mid-turn (or about to be).
    pub fn is_busy(&self, session_id: &str) -> bool {
        self.0
            .sessions
            .lock()
            .unwrap()
            .get(session_id)
            .is_some_and(|s| s.busy)
    }

    /// Who runs the chat in the other place right now (the window when this
    /// is a terminal, a terminal when this is the window, or a second copy
    /// of either), as `chat_lock` names it. None when nobody does, or when
    /// this process holds the chat itself.
    pub(crate) fn held_elsewhere(&self, session_id: &str) -> Option<String> {
        self.0.locks.held_elsewhere(session_id)
    }

    /// Whether the chat has a process right now.
    pub fn is_live(&self, session_id: &str) -> bool {
        self.0
            .sessions
            .lock()
            .unwrap()
            .get(session_id)
            .is_some_and(|s| s.agent.is_some())
    }

    /// Moves a chat to the trash: its process is stopped (with any background
    /// work) and its worktree put away. Its history stays until the trash is
    /// emptied (see `worktrees.rs`).
    pub async fn delete(&self, session_id: &str) -> Result<(), String> {
        if let Some(holder) = self.held_elsewhere(session_id) {
            return Err(chat_lock::busy_message(&holder));
        }
        self.mark_trashed(session_id)?;
        self.finish_trash(session_id).await;
        Ok(())
    }

    /// Like `delete`, but returns once the chat is in the trash. Stopping its
    /// process and putting a large worktree away can take a minute, so that
    /// carries on in the background.
    pub fn delete_soon(&self, session_id: &str) -> Result<(), String> {
        if let Some(holder) = self.held_elsewhere(session_id) {
            return Err(chat_lock::busy_message(&holder));
        }
        self.mark_trashed(session_id)?;
        let manager = self.clone();
        let id = session_id.to_string();
        tokio::spawn(async move { manager.finish_trash(&id).await });
        Ok(())
    }

    async fn finish_trash(&self, session_id: &str) {
        if !self.is_trashed(session_id) {
            return; // restored already
        }
        let agent = self
            .0
            .sessions
            .lock()
            .unwrap()
            .get(session_id)
            .and_then(|s| s.agent.clone());
        if let Some(agent) = agent {
            agent.stop();
            // Its folder may be put away next; let the process finish first.
            let _ = self.wait_for_exit(session_id).await;
        }
        self.put_away_trashed(session_id).await;
    }

    pub fn rename(&self, session_id: &str, title: &str) -> Result<(), String> {
        self.0.store.rename_session(session_id, title)
    }

    /// On app quit: ask every process to exit and give them a moment. Ones with
    /// background work, and any still running after the wait, are stopped, so
    /// their background commands end too instead of running on unseen.
    pub fn shutdown(&self, wait: Duration) {
        let live: Vec<(String, bool)> = {
            let sessions = self.0.sessions.lock().unwrap();
            sessions
                .iter()
                .filter(|(_, s)| s.agent.is_some())
                .map(|(id, s)| (id.clone(), s.background))
                .collect()
        };
        for (id, background) in &live {
            if *background {
                self.stop(id);
            } else {
                self.close(id);
            }
        }
        let any_live = || live.iter().any(|(id, _)| self.is_live(id));
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline && any_live() {
            std::thread::sleep(Duration::from_millis(50));
        }
        for (id, _) in &live {
            self.stop(id);
        }
        let deadline = Instant::now() + QUIT_STOP_WAIT;
        while Instant::now() < deadline && any_live() {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// End the chat's process now, if it has one.
    fn stop(&self, session_id: &str) {
        let agent = self
            .0
            .sessions
            .lock()
            .unwrap()
            .get(session_id)
            .and_then(|s| s.agent.clone());
        if let Some(agent) = agent {
            agent.stop();
        }
    }
}

/// Runs blocking work (git, files) off the async threads.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(work).await.expect("background work failed")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Tests written from the outside: what a user does and should see.
    mod black_box;
    use crate::events::{ApprovalKind, ModelInfo};
    use crate::worktree::PrInfo;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// The stand-in, as the only agent: Claude Code's.
    pub(crate) fn fake_agents(fake: &Arc<Fake>) -> Agents {
        let agents = Agents::default();
        agents.add(crate::agent::CLAUDE, fake.clone(), Some("claude".into()));
        agents
    }

    /// A stand-in agent: remembers how it was started and what it was told, and
    /// lets the test play the agent's side through `sink`.
    #[derive(Default)]
    pub(crate) struct Fake {
        spawns: Mutex<Vec<(Option<String>, Option<String>)>>, // (resume id, mode)
        /// Each start: whether the chat is shown in a terminal, and the
        /// groups of the app's tools it was given.
        shown: Mutex<Vec<(bool, Vec<&'static str>)>>,
        /// Each start: whether it was told to tell a main chat's instructions again.
        retold: Mutex<Vec<bool>>,
        /// Each start's folder.
        folders: Mutex<Vec<PathBuf>>,
        /// Each start's docs folders lent from other projects.
        lent: Mutex<Vec<Vec<PathBuf>>>,
        /// Plays an agent kept to the folders it was started with.
        walled: AtomicBool,
        sinks: Mutex<Vec<EventSink>>,
        told: Arc<Mutex<Vec<String>>>,
        /// Plays a process that ignores being asked to exit.
        hang_on_close: Arc<AtomicBool>,
        /// Makes `make_title` fail (e.g. while signed out).
        fail_title: Arc<AtomicBool>,
        /// Requests waiting for an answer, as the real adapter keeps them.
        open: Arc<Mutex<Vec<String>>>,
        /// Every plan asked about; the open ones are the waiting plans.
        plans: Arc<Mutex<Vec<String>>>,
    }

    struct FakeAgent {
        sink: EventSink,
        told: Arc<Mutex<Vec<String>>>,
        hang_on_close: Arc<AtomicBool>,
        open: Arc<Mutex<Vec<String>>>,
        plans: Arc<Mutex<Vec<String>>>,
    }

    impl RunningAgent for FakeAgent {
        fn send_user_message(&self, text: &str, images: &[ImagePayload], _id: &str) -> Result<(), String> {
            let mut said = format!("say {text}");
            for image in images {
                said += &format!(" +{}:{}", image.media_type, image.data_b64);
            }
            self.told.lock().unwrap().push(said);
            (self.sink)(AgentEvent::Status {
                state: SessionState::Working,
            });
            Ok(())
        }
        fn answer_approval(
            &self,
            request_id: &str,
            decision: Decision,
            _: Option<String>,
            _: Option<BTreeMap<String, String>>,
            _: Option<String>,
        ) -> Result<(), String> {
            // One the agent dropped without saying so.
            if request_id.starts_with("gone") {
                return Err("This request is no longer waiting for an answer".into());
            }
            let decision = format!("{decision:?}").to_lowercase();
            self.open.lock().unwrap().retain(|id| id != request_id);
            self.told.lock().unwrap().push(format!("answer {request_id} {decision}"));
            (self.sink)(AgentEvent::Status {
                state: SessionState::Working,
            });
            Ok(())
        }
        fn open_requests(&self) -> Vec<String> {
            self.open.lock().unwrap().clone()
        }
        fn open_plans(&self) -> Vec<String> {
            let plans = self.plans.lock().unwrap();
            self.open.lock().unwrap().iter().filter(|id| plans.contains(id)).cloned().collect()
        }
        fn withdraw_message(&self, id: &str) -> Result<(), String> {
            self.told.lock().unwrap().push(format!("withdraw {id}"));
            Ok(())
        }
        fn interrupt(&self) -> Result<(), String> {
            self.told.lock().unwrap().push("stop".into());
            Ok(())
        }
        fn set_mode(&self, mode: &str) -> Result<(), String> {
            self.told.lock().unwrap().push(format!("mode {mode}"));
            Ok(())
        }
        fn set_model(&self, model: &str) -> Result<(), String> {
            self.told.lock().unwrap().push(format!("model {model}"));
            Ok(())
        }
        fn set_effort(&self, effort: &str) -> Result<(), String> {
            self.told.lock().unwrap().push(format!("effort {effort}"));
            Ok(())
        }
        fn close(&self) {
            self.told.lock().unwrap().push("close".into());
            // A real process exits once its input closes.
            if !self.hang_on_close.load(Ordering::SeqCst) {
                (self.sink)(AgentEvent::Status {
                    state: SessionState::Exited,
                });
            }
        }
        fn stop(&self) {
            self.told.lock().unwrap().push("kill".into());
            (self.sink)(AgentEvent::Status {
                state: SessionState::Exited,
            });
        }
    }

    impl AgentAdapter for Fake {
        fn walled_in(&self) -> bool {
            self.walled.load(Ordering::SeqCst)
        }
        fn spawn(&self, opts: SpawnOptions, sink: EventSink) -> Result<Box<dyn RunningAgent>, String> {
            self.spawns.lock().unwrap().push((opts.resume_id, opts.mode));
            self.shown.lock().unwrap().push((opts.terminal, opts.tools.iter().map(|tools| tools.server).collect()));
            self.retold.lock().unwrap().push(opts.retell);
            self.folders.lock().unwrap().push(opts.project_path);
            self.lent.lock().unwrap().push(opts.lent_docs);
            // What the test plays as the agent passes the adapter first, which
            // keeps the requests that wait for an answer.
            let open = self.open.clone();
            let plans = self.plans.clone();
            let inner = sink.clone();
            self.sinks.lock().unwrap().push(Arc::new(move |event: AgentEvent| {
                match &event {
                    AgentEvent::ApprovalRequest { request_id, approval, .. } => {
                        if *approval == ApprovalKind::Plan {
                            plans.lock().unwrap().push(request_id.clone());
                        }
                        open.lock().unwrap().push(request_id.clone())
                    }
                    AgentEvent::ApprovalCancelled { request_id } => open.lock().unwrap().retain(|id| id != request_id),
                    _ => {}
                }
                inner(event)
            }));
            sink(AgentEvent::Status {
                state: SessionState::Starting,
            });
            Ok(Box::new(FakeAgent {
                sink,
                told: self.told.clone(),
                hang_on_close: self.hang_on_close.clone(),
                open: self.open.clone(),
                plans: self.plans.clone(),
            }))
        }
        fn list_models(&self, _: &Path, _: Option<&[String]>) -> Result<Vec<ModelInfo>, String> {
            Ok(Vec::new())
        }
        fn make_title(&self, _: &Path, first_message: &str) -> Result<String, String> {
            if self.fail_title.load(Ordering::SeqCst) {
                return Err("not signed in".into());
            }
            Ok(format!("Written: {first_message}"))
        }
        fn name_batch(&self, _: &Path, ask: &str, agents: &[String]) -> Result<String, String> {
            Ok(format!("{ask}: {}", agents.join(", ")))
        }
        fn sign_in(&self, _: &Path) -> Result<(), String> {
            Ok(())
        }
        fn forget_session(&self, _: &str) {}
    }

    impl Fake {
        /// Plays an event from the most recently started process.
        pub(crate) fn says(&self, event: AgentEvent) {
            let sink = self.sinks.lock().unwrap().last().expect("a started process").clone();
            sink(event);
        }
        /// What the processes were told, in order.
        pub(crate) fn told(&self) -> Vec<String> {
            self.told.lock().unwrap().clone()
        }
    }

    struct Rig {
        fake: Arc<Fake>,
        store: Arc<Store>,
        seen: Arc<Mutex<Vec<AgentEvent>>>,
        manager: SessionManager,
    }

    fn rig(idle: Duration) -> Rig {
        rig_with(idle, LONG, LONG, PrLookup::none())
    }

    fn rig_with(idle: Duration, worktree_idle: Duration, keep: Duration, lookup: PrLookup) -> Rig {
        let dir = std::env::temp_dir().join(format!("tilde-test-{}", uuid::Uuid::new_v4()));
        rig_in(dir, idle, worktree_idle, keep, lookup, Surface::Window)
    }

    /// A manager on the data folder `dir`, with a store and a stand-in agent
    /// of its own. A second one on the same folder plays the app running
    /// twice: the window, and a terminal beside it.
    fn rig_in(dir: PathBuf, idle: Duration, worktree_idle: Duration, keep: Duration, lookup: PrLookup, surface: Surface) -> Rig {
        let fake = Arc::new(Fake::default());
        let store = Arc::new(Store::open(&dir).unwrap());
        // Merged worktrees go at once, unless a test says otherwise.
        store.set_setting(worktrees::MERGED_HOURS_KEY, "0").unwrap();
        let seen: Arc<Mutex<Vec<AgentEvent>>> = Arc::default();
        let out: Out = {
            let seen = seen.clone();
            Arc::new(move |envelope: Envelope| seen.lock().unwrap().push(envelope.event))
        };
        let timings = Timings {
            idle: Some(idle),
            close_grace: Duration::from_millis(100),
            worktree_idle: Some(worktree_idle),
            keep: Some(keep),
        };
        let home = Home::new(dir.join("home"));
        let manager = SessionManager::build(fake_agents(&fake), store.clone(), out, timings, dir, home, lookup, surface);
        Rig {
            fake,
            store,
            seen,
            manager,
        }
    }

    impl Rig {
        async fn send(&self, text: &str) {
            self.manager
                .send_message("s1", crate::agent::CLAUDE, "/work".into(), Some("plan".into()), None, None, text, &[], "m1", &[])
                .await
                .unwrap();
        }
        /// Plays an event from the most recently started process.
        fn agent_says(&self, event: AgentEvent) {
            self.fake.says(event);
        }
        fn turn_ends(&self) {
            self.agent_says(AgentEvent::TurnEnded {
                ok: true,
                duration_ms: None,
            });
            self.agent_says(AgentEvent::Status {
                state: SessionState::Idle,
            });
        }
        fn told(&self) -> Vec<String> {
            self.fake.told()
        }
        /// The app running a second time on the same data, as the window or
        /// in a terminal.
        fn beside(&self, surface: Surface, worktree_idle: Duration) -> Rig {
            rig_in(self.manager.0.data_dir.clone(), LONG, worktree_idle, LONG, PrLookup::none(), surface)
        }
        /// Sends to the one chat these tests use, and says how it went.
        async fn try_send(&self, id: &str, text: &str) -> Result<(), String> {
            self.manager.send_message("s1", crate::agent::CLAUDE, "/work".into(), Some("plan".into()), None, None, text, &[], id, &[]).await
        }
        fn background(&self, running: u32) {
            self.agent_says(AgentEvent::BackgroundWork { running, agents: 0, tasks: vec![] });
        }
        fn count(&self, what: &str) -> usize {
            self.told().iter().filter(|t| *t == what).count()
        }
    }

    const LONG: Duration = Duration::from_secs(3600);

    #[tokio::test]
    async fn a_chat_running_in_the_window_is_refused_in_a_terminal_until_its_process_ends() {
        let window = rig(LONG);
        window.send("Hello there").await;
        let terminal = window.beside(Surface::Terminal, LONG);

        let refused = terminal.try_send("m2", "me too").await.unwrap_err();
        assert_eq!(refused, chat_lock::busy_message(chat_lock::APP));
        assert!(refused.contains("running in the Tilde app"), "{refused}");
        // Nothing of it was saved or started.
        assert_eq!(terminal.store.events("s1").unwrap().len(), 1);
        assert!(terminal.fake.spawns.lock().unwrap().is_empty());
        assert!(terminal.seen.lock().unwrap().is_empty());

        // The window's process ends, and the chat is free to run in the terminal.
        window.manager.close("s1");
        terminal.try_send("m2", "me too").await.unwrap();
        assert_eq!(terminal.told(), vec!["say me too"]);
        assert_eq!(terminal.store.events("s1").unwrap().len(), 2);

        // Now the window is the one refused, and told where the chat runs.
        let refused = window.try_send("m3", "back here").await.unwrap_err();
        assert_eq!(refused, chat_lock::busy_message(chat_lock::TERMINAL));
        assert!(refused.contains("running in the terminal"), "{refused}");
        assert_eq!(window.store.events("s1").unwrap().len(), 2);
        assert_eq!(window.fake.spawns.lock().unwrap().len(), 1, "no second process in the window");
    }

    #[tokio::test]
    async fn a_chat_running_elsewhere_cant_be_deleted() {
        let window = rig(LONG);
        window.send("Hello there").await;
        let terminal = window.beside(Surface::Terminal, LONG);

        assert_eq!(terminal.manager.delete("s1").await.unwrap_err(), chat_lock::busy_message(chat_lock::APP));
        assert_eq!(terminal.manager.delete_soon("s1").unwrap_err(), chat_lock::busy_message(chat_lock::APP));
        assert!(terminal.store.session("s1").unwrap().is_some_and(|chat| chat.trashed_at.is_none()));

        // The one running it can.
        window.manager.delete("s1").await.unwrap();
        assert!(window.store.session("s1").unwrap().is_some_and(|chat| chat.trashed_at.is_some()));
    }

    #[tokio::test]
    async fn a_chat_in_a_terminal_works_in_its_folder_and_isnt_offered_a_worktree() {
        let window = rig(LONG);
        window.send("Hello there").await;
        assert_eq!(*window.fake.shown.lock().unwrap(), vec![(false, vec![worktrees::SERVER, new_chats::SERVER])]);

        let terminal = window.beside(Surface::Terminal, LONG);
        terminal.manager.send_message("s2", crate::agent::CLAUDE, "/work".into(), None, None, None, "hi", &[], "m1", &[]).await.unwrap();
        assert_eq!(*terminal.fake.shown.lock().unwrap(), vec![(true, vec![])]);
        assert_eq!(*terminal.fake.folders.lock().unwrap(), vec![PathBuf::from("/work")]);
    }

    #[tokio::test]
    async fn git_buttons_are_refused_while_the_agent_works() {
        let rig = rig(LONG);
        rig.send("Hello there").await;
        rig.manager.0.sessions.lock().unwrap().get_mut("s1").unwrap().busy = true;
        let refused = rig.manager.git_action("s1", GitAction::Commit, Some("x".into()), None).await;
        assert!(refused.unwrap_err().contains("working"));
    }

    #[tokio::test]
    async fn first_message_starts_the_agent_and_saves_the_chat() {
        let rig = rig(LONG);
        rig.send("Hello there").await;
        assert_eq!(*rig.fake.spawns.lock().unwrap(), vec![(None, Some("plan".to_string()))]);
        assert_eq!(rig.told(), vec!["say Hello there"]);
        let chat = rig.store.session("s1").unwrap().unwrap();
        // The cut title, or the written one if it already arrived.
        assert!(chat.title.ends_with("Hello there"));
        assert_eq!(chat.mode, "plan");
        assert_eq!(
            rig.store.events("s1").unwrap(),
            vec![AgentEvent::UserMessage {
                text: "Hello there".into(),
                id: Some("m1".into()),
                images: vec![],
            }]
        );
        // A second message goes to the same process.
        rig.send("And again").await;
        assert_eq!(rig.fake.spawns.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn images_go_with_the_message_and_only_their_numbers_are_saved() {
        let rig = rig(LONG);
        let images = rig.manager.images();
        images.save("s1", "image/png", b"one").unwrap();
        images.save("s1", "image/jpeg", b"two").unwrap();
        rig.manager
            .send_message("s1", crate::agent::CLAUDE, "/work".into(), None, None, None, "[image 2] [image 1]", &[2, 1], "m1", &[])
            .await
            .unwrap();
        assert_eq!(rig.told(), vec!["say [image 2] [image 1] +image/jpeg:dHdv +image/png:b25l"]);
        let AgentEvent::UserMessage { images, .. } = &rig.store.events("s1").unwrap()[0] else {
            panic!("not a user message");
        };
        assert_eq!(
            images,
            &vec![
                ImageRef { n: 2, media_type: "image/jpeg".into() },
                ImageRef { n: 1, media_type: "image/png".into() },
            ]
        );
    }

    #[tokio::test]
    async fn app_notes_reach_the_agent_but_not_the_saved_message() {
        let rig = rig(LONG);
        let notes = vec!["The doc moved.".to_string(), " ".to_string()];
        rig.manager
            .send_message("s1", crate::agent::CLAUDE, "/work".into(), None, None, None, "change it", &[], "m1", &notes)
            .await
            .unwrap();
        assert_eq!(rig.told(), vec!["say (From the app, not the user: The doc moved.)\n\nchange it"]);
        let AgentEvent::UserMessage { text, .. } = &rig.store.events("s1").unwrap()[0] else {
            panic!("not a user message");
        };
        assert_eq!(text, "change it");
    }

    #[tokio::test]
    async fn a_new_chats_first_message_names_the_projects_other_chats() {
        let rig = rig(LONG);
        let send = |chat: &'static str, text: &'static str, id: &'static str| {
            let manager = rig.manager.clone();
            async move {
                manager
                    .send_message(chat, crate::agent::CLAUDE, "/work".into(), None, None, None, text, &[], id, &[])
                    .await
                    .unwrap();
            }
        };
        // The project's first chat has no others to name.
        send("s1", "Fix the login bug", "m1").await;
        assert_eq!(rig.told(), vec!["say Fix the login bug"]);
        // The next chat is told about it, once.
        send("s2", "same deal as the login fix", "m2").await;
        // (The first chat's title may have been written by now, or not yet.)
        let told = rig.told();
        assert!(
            told[1].starts_with(
                "say same deal as the login fix\n\n(From the app, not the user: Recent chats in this project \
(id, last used, title), readable with the tilde_chats tools: s1 · just now · "
            ),
            "{}",
            told[1]
        );
        assert!(told[1].ends_with("Fix the login bug.)"), "{}", told[1]);
        send("s2", "and one more thing", "m3").await;
        assert_eq!(rig.told()[2], "say and one more thing");
        // What is saved is what the user typed.
        let AgentEvent::UserMessage { text, .. } = &rig.store.events("s2").unwrap()[0] else {
            panic!("not a user message");
        };
        assert_eq!(text, "same deal as the login fix");
    }

    #[tokio::test]
    async fn a_chats_folder_is_under_its_project_in_the_home_folder() {
        let rig = rig(LONG);
        // A doc started before the first message waits outside any project.
        let waiting = rig.manager.notes().ensure_folder("s1").unwrap();
        assert_eq!(waiting, rig.manager.home().unsent("s1"));
        std::fs::write(waiting.join("untitled.md"), "typed early").unwrap();

        rig.send("hello").await;
        let folder = rig.manager.home().chat("/work", "s1");
        assert_eq!(rig.manager.notes().folder("s1").unwrap(), folder);
        assert_eq!(std::fs::read_to_string(folder.join("untitled.md")).unwrap(), "typed early");
        assert!(!waiting.exists());
        // Its project's docs folder is made, for a doc saved to the project.
        assert!(rig.manager.home().project_docs("/work").is_dir());
    }

    #[tokio::test]
    async fn a_chat_folder_kept_the_old_way_moves_and_its_agent_is_told_once() {
        let rig = rig(LONG);
        rig.send("hello").await;
        // As a build before the home folder left it: under the data folder.
        let data = rig.manager.0.data_dir.clone();
        let old = data.join("notes").join("s1");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("report.md"), "a doc").unwrap();
        let new = rig.manager.home().chat("/work", "s1");
        let _ = std::fs::remove_dir_all(&new);

        rig.manager.move_chat_folders();
        assert_eq!(std::fs::read_to_string(new.join("report.md")).unwrap(), "a doc");
        assert!(!data.join("notes").exists());

        rig.send("carry on").await;
        rig.send("and again").await;
        let told = rig.told();
        assert_eq!(
            told[1],
            format!(
                "say (From the app, not the user: This chat's own folder moved from {} to {}. Its notes and docs \
are there now, so use the new paths.)\n\ncarry on",
                old.display(),
                new.display()
            )
        );
        assert_eq!(told[2], "say and again");
    }

    #[tokio::test]
    async fn a_chat_from_before_the_rename_has_its_agent_told_the_new_names_once() {
        let rig = rig(LONG);
        rig.send("hello").await;

        rig.manager.note_rename();
        // A later start adds nothing.
        rig.manager.note_rename();

        rig.send("carry on").await;
        rig.send("and again").await;
        let told = rig.told();
        assert!(told[1].starts_with("say (From the app, not the user: The app this chat runs in was renamed from Harness to Tilde."), "{}", told[1]);
        assert!(told[1].contains("tilde_browser"), "{}", told[1]);
        assert!(told[1].contains(&rig.manager.home().tab_command().display().to_string()), "{}", told[1]);
        assert_eq!(told[1].matches("renamed from Harness").count(), 1);
        assert!(told[1].ends_with("\n\ncarry on"), "{}", told[1]);
        assert_eq!(told[2], "say and again");
    }

    #[test]
    fn the_worktree_and_new_chats_calls_are_named_after_their_groups() {
        assert_eq!(worktrees::CALL_NAME, format!("mcp__{}__ask", worktrees::SERVER));
        assert_eq!(new_chats::CALL_NAME, format!("mcp__{}__start", new_chats::SERVER));
    }

    #[tokio::test]
    async fn every_message_reminds_the_agent_of_the_users_preferences() {
        let rig = rig(LONG);
        // No preferences: nothing is added.
        rig.send("first").await;
        assert_eq!(rig.told(), vec!["say first"]);

        let file = rig.manager.home().preferences_file();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "- Be brief.").unwrap();
        rig.send("second").await;
        rig.send("third").await;
        let reminder = format!("(From the app, not the user: Reminder: follow the user's preferences in {}.)", file.display());
        // After the user's words, on every message; not saved with them.
        assert_eq!(rig.told()[1], format!("say second\n\n{reminder}"));
        assert_eq!(rig.told()[2], format!("say third\n\n{reminder}"));
        let saved: Vec<String> = rig
            .store
            .events("s1")
            .unwrap()
            .into_iter()
            .filter_map(|e| match e {
                AgentEvent::UserMessage { text, .. } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(saved, ["first", "second", "third"]);

        // A command for the agent goes as typed: a note after it would be its arguments.
        rig.send("/compact").await;
        assert_eq!(rig.told()[3], "say /compact");

        // An agent with no memory of its own is also reminded where the project's is.
        let memory = rig.manager.home().project_memory("/work");
        assert_eq!(
            rig.manager.reminder(crate::agent::CURSOR, "/work").unwrap(),
            format!(
                "Reminder: follow the user's preferences in {}; the project's shared memory is in {}.",
                file.display(),
                memory.display()
            )
        );

        // A blank file is no preferences.
        std::fs::write(&file, "").unwrap();
        rig.send("fourth").await;
        assert_eq!(rig.told()[4], "say fourth");
    }

    #[tokio::test]
    async fn a_missing_image_fails_the_send_before_anything_is_saved() {
        let rig = rig(LONG);
        let sent = rig
            .manager
            .send_message("s1", crate::agent::CLAUDE, "/work".into(), None, None, None, "[image 4]", &[4], "m1", &[])
            .await;
        assert!(sent.is_err());
        assert!(rig.told().is_empty());
        assert!(rig.store.session("s1").unwrap().is_none());
    }

    #[tokio::test]
    async fn pictures_in_tool_results_are_kept_as_files_not_in_history() {
        let rig = rig(LONG);
        rig.send("Look at the logo").await;
        rig.agent_says(AgentEvent::ToolResult {
            tool_id: "t1".into(),
            content: serde_json::json!([
                { "type": "text", "text": "a picture" },
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "cGljdHVyZQ==" } },
                { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "not base64!" } },
            ]),
            is_error: false,
            parent_tool_id: None,
        });
        let saved = rig.store.events("s1").unwrap();
        let AgentEvent::ToolResult { content, .. } = saved.last().unwrap() else {
            panic!("not a tool result");
        };
        assert_eq!(content[1], serde_json::json!({ "type": "image_ref", "n": 1, "media_type": "image/png" }));
        assert_eq!(content[2]["type"], "text");
        assert!(!serde_json::to_string(content).unwrap().contains("cGljdHVyZQ"));
        assert_eq!(rig.manager.images().read("s1", 1).unwrap().0, b"picture".to_vec());
    }

    #[tokio::test]
    async fn a_new_chat_gets_a_written_title_once() {
        let rig = rig(LONG);
        rig.send("Hello there").await;
        rig.send("Second").await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(rig.store.session("s1").unwrap().unwrap().title, "Written: Hello there");
        let told = rig.seen.lock().unwrap().iter().filter(|e| matches!(e, AgentEvent::TitleChanged { .. })).count();
        assert_eq!(told, 1);
        // Not saved in the history: the store holds the title.
        assert!(!rig.store.events("s1").unwrap().iter().any(|e| matches!(e, AgentEvent::TitleChanged { .. })));
    }

    #[tokio::test]
    async fn auto_title_retries_after_failing_while_signed_out() {
        let rig = rig(LONG);
        rig.fake.fail_title.store(true, Ordering::SeqCst);
        rig.send("Hello there").await;
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(rig.store.session("s1").unwrap().unwrap().title, "Hello there");

        rig.fake.fail_title.store(false, Ordering::SeqCst);
        rig.send("Hello there").await;
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(rig.store.session("s1").unwrap().unwrap().title, "Written: Hello there");

        // A chat the user renamed is not overwritten when titling retries.
        rig.fake.fail_title.store(true, Ordering::SeqCst);
        rig.manager
            .send_message("s2", crate::agent::CLAUDE, PathBuf::from("/proj"), None, None, None, "First", &[], "m1", &[])
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        rig.manager.rename("s2", "Custom name").unwrap();
        rig.fake.fail_title.store(false, Ordering::SeqCst);
        rig.manager
            .send_message("s2", crate::agent::CLAUDE, PathBuf::from("/proj"), None, None, None, "Second", &[], "m2", &[])
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(rig.store.session("s2").unwrap().unwrap().title, "Custom name");
    }

    #[tokio::test]
    async fn usage_updates_carry_their_process_agent() {
        let fake = Arc::new(Fake::default());
        let agents = Agents::default();
        agents.add(crate::agent::CLAUDE, fake.clone(), Some("claude".into()));
        agents.add(crate::agent::ANTIGRAVITY, fake.clone(), Some("agy".into()));
        let dir = std::env::temp_dir().join(format!("tilde-test-{}", uuid::Uuid::new_v4()));
        let store = Arc::new(Store::open(&dir).unwrap());
        let seen: Arc<Mutex<Vec<AgentEvent>>> = Arc::default();
        let out: Out = {
            let seen = seen.clone();
            Arc::new(move |envelope: Envelope| seen.lock().unwrap().push(envelope.event))
        };
        let timings = Timings { idle: Some(LONG), close_grace: Duration::from_millis(100), worktree_idle: Some(LONG), keep: Some(LONG) };
        let home = Home::new(dir.join("home"));
        let manager = SessionManager::build(agents, store, out, timings, dir, home, PrLookup::none(), Surface::Window);

        manager
            .send_message("s1", crate::agent::ANTIGRAVITY, PathBuf::from("/proj"), None, None, None, "hi", &[], "m1", &[])
            .await
            .unwrap();
        let sink = fake.sinks.lock().unwrap().last().unwrap().clone();
        sink(AgentEvent::UsageUpdate {
            agent: None,
            window: Some("gemini 5h".into()),
            utilization: 0.1,
            resets_at: None,
        });
        assert!(seen.lock().unwrap().contains(&AgentEvent::UsageUpdate {
            agent: Some(crate::agent::ANTIGRAVITY.into()),
            window: Some("gemini 5h".into()),
            utilization: 0.1,
            resets_at: None,
        }));
    }

    #[tokio::test]
    async fn a_batch_label_is_saved_with_the_chat() {
        let rig = rig(LONG);
        rig.send("Fix login").await;
        let agents = vec!["review auth".to_string(), "run tests".to_string()];
        rig.manager.title_batch("s1", "ag1", "Fix login", agents).await.unwrap();
        let labelled = AgentEvent::BatchTitled { tool_id: "ag1".into(), title: "Fix login: review auth, run tests".into() };
        assert!(rig.store.events("s1").unwrap().contains(&labelled));
        assert!(rig.seen.lock().unwrap().contains(&labelled));
        // A chat that doesn't exist gets nothing.
        assert!(rig.manager.title_batch("nope", "ag1", "", vec![]).await.is_err());
    }

    #[tokio::test]
    async fn a_saved_doc_is_noted_in_the_chat_history() {
        let rig = rig(LONG);
        rig.send("Write it up").await;
        rig.manager.doc_saved("s1", "/notes/s1/report.md", "/proj/docs/report.md");
        let moved = AgentEvent::DocSaved { from: "/notes/s1/report.md".into(), to: "/proj/docs/report.md".into() };
        assert!(rig.store.events("s1").unwrap().contains(&moved));
        assert!(rig.seen.lock().unwrap().contains(&moved));
    }

    #[tokio::test]
    async fn only_lasting_events_are_saved_but_all_reach_the_window() {
        let rig = rig(LONG);
        rig.send("hi").await;
        rig.agent_says(AgentEvent::TextDelta {
            message_id: "m".into(),
            block_index: 0,
            text: "par".into(),
        });
        rig.agent_says(AgentEvent::ModeChanged {
            mode: "acceptEdits".into(),
        });
        let saved = rig.store.events("s1").unwrap();
        assert_eq!(saved.len(), 2); // the user message and the mode change
        assert!(rig.seen.lock().unwrap().iter().any(|e| matches!(e, AgentEvent::TextDelta { .. })));
        assert_eq!(rig.store.session("s1").unwrap().unwrap().mode, "acceptEdits");
    }

    #[tokio::test]
    async fn an_exited_chat_resumes_with_the_agents_own_id() {
        let rig = rig(LONG);
        rig.send("one").await;
        rig.agent_says(AgentEvent::SessionStarted {
            agent_session_id: "agent-7".into(),
            model: None,
            mode: None,
        });
        rig.turn_ends();
        rig.manager.close("s1");
        assert!(!rig.manager.is_live("s1"));
        rig.send("two").await;
        assert_eq!(rig.fake.spawns.lock().unwrap()[1].0.as_deref(), Some("agent-7"));
        assert!(rig.manager.is_live("s1"));
    }

    #[tokio::test]
    async fn an_idle_chat_is_closed_but_a_used_one_is_not() {
        let rig = rig(Duration::from_millis(60));
        rig.send("one").await;
        rig.turn_ends();
        // Used again before the idle time is up: the first timer must not close it.
        tokio::time::sleep(Duration::from_millis(30)).await;
        rig.send("two").await;
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(rig.manager.is_live("s1"), "closed while a turn was running");
        rig.turn_ends();
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(!rig.manager.is_live("s1"), "not closed after going idle");
        assert_eq!(rig.told().iter().filter(|t| *t == "close").count(), 1);
    }

    #[tokio::test]
    async fn answering_a_request_the_agent_dropped_closes_its_card() {
        let rig = rig(LONG);
        rig.send("hi").await;
        let answer = rig.manager.answer_approval("s1", "gone1", Decision::Allow, None, None, None);
        assert!(answer.unwrap_err().contains("no longer waiting"));
        let saved = rig.store.events("s1").unwrap();
        assert!(matches!(saved.last(), Some(AgentEvent::ApprovalCancelled { request_id }) if request_id == "gone1"));
        assert_eq!(rig.saw(|e| matches!(e, AgentEvent::ApprovalAnswered { .. })), 0);
    }

    #[tokio::test]
    async fn answers_and_stops_are_saved_for_replay() {
        let rig = rig(LONG);
        rig.send("hi").await;
        rig.manager
            .answer_approval("s1", "r1", Decision::Allow, None, None, None)
            .unwrap();
        rig.manager.interrupt("s1").unwrap();
        let saved = rig.store.events("s1").unwrap();
        assert!(matches!(&saved[1], AgentEvent::ApprovalAnswered { request_id, .. } if request_id == "r1"));
        assert_eq!(saved[2], AgentEvent::Interrupted);
        // An edited plan is saved too, before its answer.
        rig.manager
            .answer_approval("s1", "r2", Decision::Allow, None, None, Some("my plan".into()))
            .unwrap();
        let saved = rig.store.events("s1").unwrap();
        let n = saved.len();
        assert_eq!(
            saved[n - 2],
            AgentEvent::PlanEdited { request_id: "r2".into(), plan: "my plan".into() }
        );
        assert!(matches!(&saved[n - 1], AgentEvent::ApprovalAnswered { request_id, .. } if request_id == "r2"));
        // With no process there is nothing to answer.
        assert!(rig.manager.interrupt("other").is_err());
    }

    #[tokio::test]
    async fn a_message_sent_while_claude_waits_answers_what_it_waits_on() {
        let rig = rig(LONG);
        rig.send("make a plan").await;
        rig.agent_says(AgentEvent::ApprovalRequest {
            request_id: "p1".into(),
            approval: crate::events::ApprovalKind::Plan,
            tool_name: "ExitPlanMode".into(),
            title: "ExitPlanMode".into(),
            input: serde_json::json!({ "plan": "do it" }),
            tool_id: None,
            always_label: None,
            forever_label: None,
        });
        rig.send("smaller, please").await;
        let told = rig.told();
        let at = |line: &str| told.iter().position(|t| t == line).unwrap_or_else(|| panic!("{line}: {told:?}"));
        assert!(at("answer p1 deny") < at("say smaller, please"));
        let saved = rig.store.events("s1").unwrap();
        assert!(saved.iter().any(|e| matches!(
            e,
            AgentEvent::ApprovalAnswered { request_id, decision: Decision::Deny, .. } if request_id == "p1"
        )));
        // Nothing open: a message is just a message.
        rig.send("thanks").await;
        assert_eq!(rig.told().iter().filter(|t| t.starts_with("answer")).count(), 1);
    }

    #[tokio::test]
    async fn deleting_a_chat_forgets_it() {
        let rig = rig(LONG);
        rig.send("hi").await;
        rig.manager.delete("s1").await.unwrap();
        assert!(!rig.manager.is_live("s1"));
        assert!(rig.store.sidebar().unwrap().is_empty());
        // In the trash, with its history, until the trash is emptied.
        assert_eq!(rig.manager.list_trash().unwrap()[0].id, "s1");
        // Stopped, so background work it had doesn't run on unseen.
        assert_eq!(rig.count("kill"), 1);
        // Late events from its process are dropped, not saved.
        let before = rig.store.events("s1").unwrap().len();
        rig.agent_says(AgentEvent::Interrupted);
        assert_eq!(rig.store.events("s1").unwrap().len(), before);
        rig.manager.empty_trash().await.unwrap();
        assert!(rig.manager.list_trash().unwrap().is_empty());
        assert!(rig.store.session("s1").unwrap().is_none());
    }

    #[tokio::test]
    async fn an_idle_chat_with_background_work_stays_open() {
        let rig = rig(Duration::from_millis(40));
        rig.send("start a dev server").await;
        rig.background(1);
        rig.turn_ends();
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(rig.manager.is_live("s1"), "closed while background work ran");
        assert_eq!(rig.count("close"), 0);
        // Still takes messages as usual.
        rig.send("is it up?").await;
        assert_eq!(rig.fake.spawns.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn background_work_ending_starts_the_idle_timer() {
        let rig = rig(Duration::from_millis(40));
        rig.send("caffeinate").await;
        rig.background(1);
        rig.turn_ends();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(rig.manager.is_live("s1"));
        // Ends with no follow-up turn: the timer must still start.
        rig.background(0);
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(!rig.manager.is_live("s1"), "not closed after background work ended");
        assert_eq!(rig.count("close"), 1);
    }

    #[tokio::test]
    async fn a_message_while_closing_stops_the_old_process_and_resumes() {
        let rig = rig(Duration::from_millis(20));
        rig.fake.hang_on_close.store(true, Ordering::SeqCst);
        rig.send("one").await;
        rig.agent_says(AgentEvent::SessionStarted {
            agent_session_id: "agent-7".into(),
            model: None,
            mode: None,
        });
        rig.turn_ends();
        // Idle close fires; the process ignores it.
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(rig.count("close"), 1);
        assert!(rig.manager.is_live("s1"));
        // A message now doesn't wait out the grace or fail.
        rig.send("two").await;
        assert_eq!(rig.told(), vec!["say one", "close", "kill", "say two"]);
        let spawns = rig.fake.spawns.lock().unwrap();
        assert_eq!(spawns.len(), 2);
        assert_eq!(spawns[1].0.as_deref(), Some("agent-7"));
    }

    #[tokio::test]
    async fn a_doc_of_another_project_on_show_is_put_within_a_walled_in_agents_reach() {
        let rig = rig(LONG);
        let home = rig.manager.home().clone();
        let doc_in = |project: &str| {
            let docs = home.project_docs(project);
            std::fs::create_dir_all(&docs).unwrap();
            std::fs::write(docs.join("essay.md"), "# Essay").unwrap();
            docs
        };
        let (own, other) = (doc_in("/work"), doc_in("/elsewhere"));
        let lend = |docs: &Path| rig.manager.lend_doc("s1", crate::agent::CLAUDE, Path::new("/work"), &docs.join("essay.md"));

        // An agent that can ask its way there is left alone.
        lend(&other);
        rig.send("one").await;
        rig.turn_ends();
        assert_eq!(rig.fake.lent.lock().unwrap().last().unwrap(), &Vec::<PathBuf>::new());

        // The project's own docs are within reach already.
        rig.fake.walled.store(true, Ordering::SeqCst);
        lend(&own);
        rig.send("two").await;
        assert_eq!(rig.told(), vec!["say one", "say two"]);

        // Not while it works: the message goes to the process as it is.
        lend(&other);
        rig.send("three").await;
        rig.background(1);
        rig.turn_ends();
        rig.send("four").await;
        rig.background(0);
        rig.turn_ends();
        assert_eq!(rig.told(), vec!["say one", "say two", "say three", "say four"]);

        // Then it is started again with the folder, once.
        for text in ["five", "six"] {
            lend(&other);
            rig.send(text).await;
            rig.turn_ends();
        }
        assert_eq!(rig.told()[4..], ["kill", "say five", "say six"]);
        assert_eq!(*rig.fake.lent.lock().unwrap(), vec![vec![], vec![other]]);
    }

    /// The cleanup sweep holds a chat's start lock while it puts that chat's
    /// folder away, which can take a minute. Another chat's message, or the
    /// note that restarts it in a new worktree, must not wait for that.
    #[tokio::test]
    async fn slow_work_on_one_chat_doesnt_hold_up_a_message_to_another() {
        let rig = rig(LONG);
        let other = rig.manager.start_lock("another chat");
        let _held = other.lock().await;
        tokio::time::timeout(Duration::from_secs(5), rig.send("one")).await.expect("the message waited");
        assert_eq!(rig.told(), vec!["say one"]);
    }

    #[tokio::test]
    async fn a_closing_process_that_hangs_is_stopped_after_the_grace() {
        let rig = rig(Duration::from_millis(20));
        rig.fake.hang_on_close.store(true, Ordering::SeqCst);
        rig.send("one").await;
        rig.turn_ends();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(rig.manager.is_live("s1"), "stopped before the grace was up");
        assert_eq!(rig.count("kill"), 0);
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(rig.count("kill"), 1);
        assert!(!rig.manager.is_live("s1"));
    }


    // ---- Worktrees ----

    use std::process::Command;

    /// A scratch git repo with one commit on main.
    fn scratch_repo() -> PathBuf {
        let root = std::env::temp_dir().join(format!("tilde-repo-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        let root = crate::worktree::canonical(&root).unwrap();
        let git = |args: &[&str]| {
            let ok = Command::new("git").arg("-C").arg(&root).args(args).output().unwrap().status.success();
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        // Files come back as written, whatever the machine's autocrlf.
        git(&["config", "core.autocrlf", "false"]);
        std::fs::write(root.join("app.py"), "one\n").unwrap();
        git(&["add", "-A"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "init"]);
        root
    }

    impl Rig {
        async fn send_at(&self, folder: &Path, mode: &str, text: &str) {
            self.manager
                .send_message("s1", crate::agent::CLAUDE, folder.into(), Some(mode.into()), None, None, text, &[], "m", &[])
                .await
                .unwrap();
        }
        fn saw(&self, pick: impl Fn(&AgentEvent) -> bool) -> usize {
            self.seen.lock().unwrap().iter().filter(|e| pick(e)).count()
        }
        fn worktree(&self) -> Option<worktree::Worktree> {
            let git = self.store.chat_git("s1").unwrap().unwrap();
            git.worktree.filter(|_| git.status.is_some())
        }
        /// Runs a full sweep, after any one already started.
        async fn sweep(&self) {
            drop(self.manager.0.sweep_lock.lock().await);
            self.manager.sweep().await;
        }
        /// The agent calls the worktree tool; returns what the call answers.
        async fn ask(&self, name: &str) -> String {
            let tools = self.manager.worktree_tools("s1");
            let content = (tools.call)("ask".into(), serde_json::json!({ "name": name })).await.unwrap();
            content[0]["text"].as_str().unwrap().to_string()
        }
        /// The questions shown so far.
        fn asks(&self) -> usize {
            self.saw(|e| matches!(e, AgentEvent::WorktreeAsk { .. }))
        }
        /// The latest question's ID.
        fn card(&self) -> String {
            self.seen
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find_map(|e| match e {
                    AgentEvent::WorktreeAsk { request_id, .. } => Some(request_id.clone()),
                    _ => None,
                })
                .expect("a question")
        }
        /// Starts a chat in `repo`, asks for a worktree, and picks a new one.
        async fn into_worktree(&self, repo: &Path) -> worktree::Worktree {
            self.send_at(repo, "auto", "fix it").await;
            self.agent_says(AgentEvent::SessionStarted {
                agent_session_id: "agent-9".into(),
                model: None,
                mode: Some("auto".into()),
            });
            self.ask("fix it").await;
            self.manager
                .choose_worktree("s1", &self.card(), "worktree")
                .await
                .unwrap();
            self.worktree().expect("a worktree")
        }
    }

    #[tokio::test]
    async fn git_buttons_commit_push_stop_on_clashes_and_pull_main() {
        let rig = rig(LONG);
        let repo = scratch_repo();
        let git_in = |dir: &Path, args: &[&str]| {
            let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        // A bare origin, and a name for the commits the buttons make.
        let origin = repo.with_extension("git");
        git_in(&repo, &["init", "-q", "--bare", "-b", "main", origin.to_str().unwrap()]);
        git_in(&repo, &["remote", "add", "origin", origin.to_str().unwrap()]);
        git_in(&repo, &["push", "-q", "-u", "origin", "main"]);
        git_in(&repo, &["config", "user.name", "t"]);
        git_in(&repo, &["config", "user.email", "t@t"]);
        let wt = rig.into_worktree(&repo).await;
        rig.turn_ends();

        let state = rig.manager.git_state("s1").await.unwrap().expect("a git state");
        assert_eq!(state.branch.as_deref(), Some(wt.branch.as_str()));
        assert_eq!(state.base.as_deref(), Some("main"));
        assert_eq!(state.changed, 0);

        // Commit: the user's message, and a note for the agent.
        std::fs::write(wt.work_path().join("app.py"), "mine\n").unwrap();
        assert_eq!(rig.manager.git_state("s1").await.unwrap().unwrap().changed, 1);
        let done = rig.manager.git_action("s1", GitAction::Commit, Some("Change app".into()), None).await.unwrap();
        let GitOutcome::Done { state: Some(state) } = done else { panic!("not done: {done:?}") };
        assert_eq!((state.changed, state.ahead), (0, 1));
        let note = rig.store.take_pending_note("s1").unwrap().unwrap_or_default();
        assert!(note.contains("committed \"Change app\""), "{note}");

        // Push: sets the upstream.
        let done = rig.manager.git_action("s1", GitAction::Push, None, None).await.unwrap();
        let GitOutcome::Done { state: Some(state) } = done else { panic!("not done: {done:?}") };
        assert!(state.upstream);
        assert_eq!(state.ahead, 0);
        assert!(rig.store.take_pending_note("s1").unwrap().unwrap_or_default().contains("pushed"));

        // Main moves on with a clashing change. Merge stops before GitHub.
        let other = repo.with_extension("other");
        git_in(&repo, &["clone", "-q", origin.to_str().unwrap(), other.to_str().unwrap()]);
        std::fs::write(other.join("app.py"), "theirs\n").unwrap();
        git_in(&other, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qam", "theirs"]);
        git_in(&other, &["push", "-q", "origin", "main"]);
        let pr = crate::worktree::PrInfo {
            number: 7,
            state: "open".into(),
            url: "https://github.com/o/r/pull/7".into(),
            head: String::new(),
            branch: wt.branch.clone(),
        };
        rig.store.upsert_pr("s1", &pr).unwrap();
        let clash = rig.manager.git_action("s1", GitAction::Merge, None, None).await.unwrap();
        assert_eq!(clash, GitOutcome::Clash { files: vec!["app.py".into()] });
        let state = rig.manager.git_state("s1").await.unwrap().unwrap();
        assert!(state.merging);
        assert!(rig.store.take_pending_note("s1").unwrap().is_none(), "no note for a merge that stopped");

        // Cancel undoes it.
        rig.manager.git_action("s1", GitAction::AbortMerge, None, None).await.unwrap();
        assert!(!rig.manager.git_state("s1").await.unwrap().unwrap().merging);
        assert!(rig.store.take_pending_note("s1").unwrap().unwrap_or_default().contains("cancelled"));

        // Pull main: refused while a chat in the main folder is mid-turn.
        rig.manager.0.sessions.lock().unwrap().insert(
            "s2".into(),
            Session { busy: true, repo_root: Some(repo.clone()), ..Default::default() },
        );
        let refused = rig.manager.git_action("s1", GitAction::PullMain, None, None).await;
        assert!(refused.unwrap_err().contains("mid-turn"));
        rig.manager.0.sessions.lock().unwrap().remove("s2");
        rig.manager.git_action("s1", GitAction::PullMain, None, None).await.unwrap();
        assert_eq!(std::fs::read_to_string(repo.join("app.py")).unwrap(), "theirs\n");
        assert!(rig.store.take_pending_note("s1").unwrap().unwrap_or_default().contains("pulled main"));

        for dir in [&repo, &origin, &other] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// The GitHub half of the git buttons, against a real, empty, throwaway
    /// repo: `TILDE_GH_TEST_REPO=https://github.com/<owner>/<name>.git cargo
    /// test --lib git_buttons_on_github -- --ignored`. Opens and merges a PR.
    #[tokio::test]
    #[ignore]
    async fn git_buttons_on_github() {
        let url = std::env::var("TILDE_GH_TEST_REPO").expect("TILDE_GH_TEST_REPO");
        let rig = rig_with(LONG, LONG, LONG, PrLookup::github());
        let dir = std::env::temp_dir().join(format!("tilde-gh-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let repo = crate::worktree::canonical(&dir).unwrap().join("app");
        let git_in = |dir: &Path, args: &[&str]| {
            let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        git_in(&dir, &["clone", "-q", &url, repo.to_str().unwrap()]);
        git_in(&repo, &["config", "user.name", "t"]);
        git_in(&repo, &["config", "user.email", "t@t"]);
        // An empty repo gets its first commit on main.
        if Command::new("git").arg("-C").arg(&repo).args(["rev-parse", "-q", "--verify", "HEAD"]).output().unwrap().stdout.is_empty() {
            git_in(&repo, &["checkout", "-q", "-b", "main"]);
            std::fs::write(repo.join("README.md"), "scratch\n").unwrap();
            git_in(&repo, &["add", "-A"]);
            git_in(&repo, &["commit", "-qm", "init"]);
            git_in(&repo, &["push", "-q", "-u", "origin", "main"]);
            git_in(&repo, &["remote", "set-head", "origin", "main"]);
        }
        let wt = rig.into_worktree(&repo).await;
        rig.turn_ends();
        let stamp = uuid::Uuid::new_v4().simple().to_string();
        std::fs::write(wt.work_path().join(format!("{stamp}.txt")), "from the git buttons\n").unwrap();
        rig.manager.git_action("s1", GitAction::Commit, Some("Add a file".into()), None).await.unwrap();
        rig.manager.git_action("s1", GitAction::Push, None, None).await.unwrap();

        rig.manager
            .git_action("s1", GitAction::OpenPr, Some("Git buttons test".into()), Some("Opened by the app's test.".into()))
            .await
            .unwrap();
        let prs = rig.store.chat_git("s1").unwrap().unwrap().prs;
        let pr = prs.iter().find(|p| p.branch == wt.branch).expect("the PR is saved with the chat").clone();
        assert_eq!(pr.state, "open");
        assert!(rig.store.take_pending_note("s1").unwrap().unwrap_or_default().contains(&format!("#{}", pr.number)));

        rig.manager.git_action("s1", GitAction::Merge, None, None).await.unwrap();
        let prs = rig.store.chat_git("s1").unwrap().unwrap().prs;
        assert_eq!(prs.iter().find(|p| p.number == pr.number).unwrap().state, "merged");

        git_in(&repo, &["fetch", "-q", "origin"]);
        rig.manager.git_action("s1", GitAction::PullMain, None, None).await.unwrap();
        assert!(repo.join(format!("{stamp}.txt")).exists(), "main has the merged file");
        eprintln!("merged {}", pr.url);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_worktree_request_shows_a_question_and_work_here_says_so() {
        let rig = rig(LONG);
        let repo = scratch_repo();
        rig.send_at(&repo, "default", "fix it").await;

        // The call returns at once, telling the agent to end its turn.
        assert!(rig.ask("fix it").await.contains("End your turn"));
        assert_eq!(rig.asks(), 1);
        assert_eq!(rig.saw(|e| matches!(e, AgentEvent::WorktreeAsk { name, .. } if name.as_deref() == Some("fix it"))), 1);
        // Asked again while it's open: no second question.
        assert!(rig.ask("fix it").await.contains("already being asked"));
        assert_eq!(rig.asks(), 1);

        // A wrong ID is refused.
        assert!(rig.manager.choose_worktree("s1", "nope", "here").await.is_err());
        rig.manager.choose_worktree("s1", &rig.card(), "here").await.unwrap();
        assert!(rig.told().iter().any(|t| t.starts_with("say The user answered the worktree question: do this work here")));
        assert!(rig.worktree().is_none());
        assert_eq!(rig.store.chat_git("s1").unwrap().unwrap().choice.as_deref(), Some("here"));
        // The note isn't saved as a message from the user.
        let saved = rig.store.events("s1").unwrap();
        assert!(!saved.iter().any(|e| matches!(e, AgentEvent::UserMessage { text, .. } if text.contains("worktree question"))));

        // The agent may ask again later, for other work.
        rig.ask("other").await;
        assert_eq!(rig.asks(), 2);
    }

    #[tokio::test]
    async fn a_message_answers_the_worktree_question_with_nothing_chosen() {
        let rig = rig(LONG);
        let repo = scratch_repo();
        rig.send_at(&repo, "default", "fix it").await;
        rig.ask("fix it").await;
        let card = rig.card();
        rig.send_at(&repo, "default", "actually, rename it too").await;

        // The message goes with a note saying it answers the question.
        let said = rig.told().into_iter().find(|t| t.contains("actually, rename it too")).unwrap();
        assert!(said.starts_with("say (From the app, not the user: The user sent the message below instead of answering the worktree question."), "{said}");
        assert_eq!(rig.saw(|e| matches!(e, AgentEvent::ApprovalAnswered { request_id, .. } if *request_id == card)), 1);
        assert!(rig.manager.choose_worktree("s1", &card, "here").await.is_err());
        assert!(rig.worktree().is_none());
        assert_eq!(rig.store.chat_git("s1").unwrap().unwrap().choice, None);
        // The saved message is the user's own words.
        let saved = rig.store.events("s1").unwrap();
        assert!(saved.iter().any(|e| matches!(e, AgentEvent::UserMessage { text, .. } if text == "actually, rename it too")));

        // A later message carries no note.
        rig.send_at(&repo, "default", "and one more").await;
        assert!(rig.told().iter().any(|t| t == "say and one more"));

        // The agent may ask again after reading the message.
        rig.ask("fix it").await;
        assert_eq!(rig.asks(), 2);
    }

    #[tokio::test]
    async fn an_open_question_survives_a_restart() {
        let rig = rig(LONG);
        let repo = scratch_repo();
        rig.send_at(&repo, "auto", "fix it").await;
        rig.ask("fix it").await;
        let card = rig.card();
        rig.agent_says(AgentEvent::TurnEnded { ok: true, duration_ms: Some(1) });
        // What a restart loses: the question in memory.
        let forget = |r: &Rig| {
            let mut sessions = r.manager.0.sessions.lock().unwrap();
            let session = sessions.get_mut("s1").unwrap();
            session.ask = None;
            session.ask_checked = false;
        };
        forget(&rig);
        // It comes back from the saved history, and can be answered.
        rig.manager.choose_worktree("s1", &card, "here").await.unwrap();
        assert_eq!(rig.store.chat_git("s1").unwrap().unwrap().choice.as_deref(), Some("here"));

        // An answered one doesn't come back.
        forget(&rig);
        assert!(rig.manager.choose_worktree("s1", &card, "worktree").await.is_err());

        // A new open one is closed by a message, with the note.
        rig.ask("other").await;
        forget(&rig);
        rig.send_at(&repo, "auto", "never mind").await;
        assert!(rig.told().iter().any(|t| t.contains("instead of answering the worktree question") && t.ends_with("never mind")));
    }

    #[tokio::test]
    async fn a_request_outside_a_repo_is_turned_down_at_once() {
        let rig = rig(LONG);
        let folder = std::env::temp_dir().join(format!("tilde-plain-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&folder).unwrap();
        rig.send_at(&folder, "auto", "hi").await;
        assert!(rig.ask("x").await.contains("isn't in a git repo"));
        assert_eq!(rig.asks(), 0);
        let _ = std::fs::remove_dir_all(folder);
    }

    #[tokio::test]
    async fn the_question_names_the_call_that_asked() {
        let rig = rig(LONG);
        let repo = scratch_repo();
        rig.send_at(&repo, "auto", "fix it").await;
        let tool_id = |r: &Rig| {
            r.seen.lock().unwrap().iter().rev().find_map(|e| match e {
                AgentEvent::WorktreeAsk { tool_id, .. } => Some(tool_id.clone()),
                _ => None,
            })
        };
        // Claude Code: the call arrives whole.
        rig.agent_says(AgentEvent::AssistantBlock {
            message_id: "m1".into(),
            block: Block::ToolCall { tool_id: "t1".into(), name: worktrees::CALL_NAME.into(), input: serde_json::json!({}) },
            parent_tool_id: None,
        });
        rig.ask("x").await;
        assert_eq!(tool_id(&rig), Some(Some("t1".to_string())));
        rig.manager.choose_worktree("s1", &rig.card(), "here").await.unwrap();

        // Cursor: its name comes in a later update.
        rig.agent_says(AgentEvent::ToolInput {
            tool_id: "t2".into(),
            name: worktrees::CALL_NAME.into(),
            input: serde_json::json!({}),
            parent_tool_id: None,
        });
        rig.ask("y").await;
        assert_eq!(tool_id(&rig), Some(Some("t2".to_string())));
        rig.manager.choose_worktree("s1", &rig.card(), "here").await.unwrap();

        // Each call is used once.
        rig.ask("z").await;
        assert_eq!(tool_id(&rig), Some(None));
    }

    #[tokio::test]
    async fn a_new_worktree_moves_the_chat_and_resumes_it_there() {
        let rig = rig(LONG);
        let repo = scratch_repo();
        let wt = rig.into_worktree(&repo).await;

        let told = rig.told();
        let at = |what: &str| told.iter().position(|t| t.starts_with(what)).unwrap_or_else(|| panic!("{what} in {told:?}"));
        assert!(at("stop") < at("kill") && at("kill") < at("say You now work"));
        // Named after the agent's suggestion.
        assert!(wt.branch.starts_with("tilde/fix-it-"), "{}", wt.branch);
        let note = &told[at("say You now work")];
        assert!(note.contains(&wt.work_path().display().to_string()) && note.contains(&wt.branch));

        // Resumed, as the same chat, in the worktree, without the check.
        assert_eq!(rig.fake.spawns.lock().unwrap()[1].0.as_deref(), Some("agent-9"));
        assert_eq!(rig.fake.folders.lock().unwrap()[1], wt.work_path());
        assert!(wt.path.join("app.py").exists());

        assert_eq!(wt.base_branch.as_deref(), Some("main"));
        // The note isn't shown as a message from the user.
        let saved = rig.store.events("s1").unwrap();
        assert!(!saved.iter().any(|e| matches!(e, AgentEvent::UserMessage { text, .. } if text.starts_with("You now"))));
        assert!(saved.iter().any(|e| matches!(e, AgentEvent::WorktreeChanged { status, .. } if status == "created")));
        let row = rig.store.session("s1").unwrap().unwrap();
        assert_eq!(row.work_path, Some(wt.work_path().to_string_lossy().into_owned()));
        assert_eq!(row.project_path, repo.to_string_lossy());

        // Asking again inside the worktree is turned down without a question.
        assert!(rig.ask("again").await.contains("already works in its own git worktree"));
        assert_eq!(rig.asks(), 1);

        // Its next start is in the worktree too.
        rig.manager.close("s1");
        rig.send_at(&repo, "auto", "more").await;
        assert_eq!(rig.fake.folders.lock().unwrap()[2], wt.work_path());
    }

    #[tokio::test]
    async fn the_worktree_question_outlives_its_idle_process() {
        let rig = rig(LONG);
        let repo = scratch_repo();
        rig.send_at(&repo, "auto", "fix it").await;
        rig.ask("fix it").await;
        let card = rig.card();
        rig.manager.close("s1");
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert!(!rig.manager.is_live("s1"));
        assert_eq!(rig.saw(|e| matches!(e, AgentEvent::ApprovalCancelled { .. })), 0);
        rig.manager.choose_worktree("s1", &card, "worktree").await.unwrap();
        assert!(rig.worktree().is_some());
    }

    #[tokio::test]
    async fn deleting_soon_trashes_at_once_and_puts_the_worktree_away_after() {
        let rig = rig(LONG);
        let repo = scratch_repo();
        let wt = rig.into_worktree(&repo).await;
        async fn gone(path: &Path) -> bool {
            for _ in 0..100 {
                if !path.exists() {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            false
        }

        // A sweep is running, so the put-away waits; the chat is in the trash already.
        let sweeping = rig.manager.0.sweep_lock.lock().await;
        rig.manager.delete_soon("s1").unwrap();
        assert!(rig.store.sidebar().unwrap().is_empty());
        assert_eq!(rig.manager.list_trash().unwrap().len(), 1);
        // Restored before its folder went: the folder stays.
        rig.manager.restore_chat("s1").unwrap();
        drop(sweeping);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(wt.path.exists());
        assert_eq!(rig.store.chat_git("s1").unwrap().unwrap().status.as_deref(), Some("live"));

        rig.manager.delete_soon("s1").unwrap();
        assert!(gone(&wt.path).await, "folder put away in the background");
        assert!(!rig.manager.is_live("s1"));
        for _ in 0..100 {
            if rig.store.chat_git("s1").unwrap().unwrap().status.as_deref() == Some("put_away") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(rig.store.chat_git("s1").unwrap().unwrap().status.as_deref(), Some("put_away"));
    }

    #[tokio::test]
    async fn an_idle_worktree_is_put_away_and_comes_back_with_its_edits() {
        let rig = rig_with(LONG, Duration::ZERO, LONG, PrLookup::none());
        let repo = scratch_repo();
        let wt = rig.into_worktree(&repo).await;
        std::fs::write(wt.path.join("app.py"), "half done\n").unwrap();

        // Not while its process runs.
        rig.sweep().await;
        assert!(wt.path.exists());
        rig.manager.close("s1");
        tokio::time::sleep(Duration::from_millis(5)).await;
        rig.sweep().await;
        assert!(!wt.path.exists(), "folder put away");
        assert_eq!(rig.store.chat_git("s1").unwrap().unwrap().status.as_deref(), Some("put_away"));

        rig.send_at(&repo, "auto", "back to it").await;
        assert_eq!(std::fs::read_to_string(wt.path.join("app.py")).unwrap(), "half done\n");
        assert_eq!(rig.store.chat_git("s1").unwrap().unwrap().status.as_deref(), Some("live"));
        assert_eq!(*rig.fake.folders.lock().unwrap().last().unwrap(), wt.work_path());
        assert!(rig.saw(|e| matches!(e, AgentEvent::WorktreeChanged { status, .. } if status == "restored")) == 1);
    }

    #[tokio::test]
    async fn a_worktree_whose_chat_runs_in_a_terminal_isnt_put_away() {
        let window = rig_with(LONG, Duration::ZERO, LONG, PrLookup::none());
        let repo = scratch_repo();
        let wt = window.into_worktree(&repo).await;
        window.manager.close("s1");
        tokio::time::sleep(Duration::from_millis(5)).await;
        window.sweep().await;
        assert!(!wt.path.exists(), "put away once its process ended");

        // The chat carries on in a terminal, in its worktree, brought back.
        let terminal = window.beside(Surface::Terminal, LONG);
        terminal.send_at(&repo, "auto", "carry on").await;
        assert_eq!(*terminal.fake.folders.lock().unwrap().last().unwrap(), wt.work_path());
        assert!(wt.path.exists());

        // The window has no process for it, but leaves the folder alone.
        window.sweep().await;
        assert!(wt.path.exists(), "kept while the chat runs in the terminal");

        terminal.manager.close("s1");
        tokio::time::sleep(Duration::from_millis(5)).await;
        window.sweep().await;
        assert!(!wt.path.exists(), "put away once it ended there");
    }

    #[tokio::test]
    async fn a_worktree_with_a_terminal_in_it_stays_and_a_deleted_chat_tells_the_terminal() {
        let rig = rig_with(LONG, Duration::ZERO, LONG, PrLookup::none());
        let repo = scratch_repo();
        let wt = rig.into_worktree(&repo).await;
        let shell_in: Arc<Mutex<bool>> = Arc::new(Mutex::new(true));
        let told: Arc<Mutex<Vec<(PathBuf, String)>>> = Arc::default();
        let chats_gone: Arc<Mutex<Vec<String>>> = Arc::default();
        {
            let (shell_in, told) = (shell_in.clone(), told.clone());
            rig.manager.set_terminal_hooks(TerminalHooks {
                in_use: Arc::new(move |_: &Path| *shell_in.lock().unwrap()),
                gone: Arc::new(move |root: &Path, why: &str| told.lock().unwrap().push((root.to_path_buf(), why.to_string()))),
                moved: Arc::new(|_: &str, _: &str| {}),
                chat_gone: {
                    let gone = chats_gone.clone();
                    Arc::new(move |chat: &str| gone.lock().unwrap().push(chat.to_string()))
                },
                run: Arc::new(|_: &str, _: &str, _: Option<String>, _: &str, _: &dyn Fn(&crate::terminal::TabInfo)| {
                    Err("no terminal".into())
                }),
            });
        }
        rig.manager.close("s1");
        tokio::time::sleep(Duration::from_millis(5)).await;
        rig.sweep().await;
        assert!(wt.path.exists(), "kept while a shell sits in it");
        *shell_in.lock().unwrap() = false;

        rig.manager.delete("s1").await.unwrap();
        assert!(!wt.path.exists());
        assert_eq!(*told.lock().unwrap(), vec![(wt.path.clone(), "chat deleted".to_string())]);
        assert_eq!(*chats_gone.lock().unwrap(), vec!["s1".to_string()]);
    }

    #[tokio::test]
    async fn a_merged_pull_request_removes_the_worktree_and_branch() {
        let found: Arc<Mutex<Option<PrInfo>>> = Arc::default();
        let lookup = {
            let found = found.clone();
            PrLookup {
                by_branch: Arc::new(move |_: &Path, _: &str| Ok(found.lock().unwrap().clone())),
                ..PrLookup::none()
            }
        };
        let rig = rig_with(LONG, LONG, LONG, lookup);
        let repo = scratch_repo();
        let wt = rig.into_worktree(&repo).await;
        std::fs::write(wt.path.join("app.py"), "done\n").unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&wt.path, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qam", "work"]);
        let tip = git(&wt.path, &["rev-parse", "HEAD"]);

        // An open PR is shown, and nothing is removed.
        let pr = |state: &str| PrInfo {
            number: 3,
            state: state.into(),
            url: "u".into(),
            head: tip.clone(),
            branch: wt.branch.clone(),
        };
        *found.lock().unwrap() = Some(pr("open"));
        rig.turn_ends();
        // The refresh runs in the background; how long it takes depends on
        // the machine (git is slow to start on Windows).
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while rig.store.session("s1").unwrap().unwrap().prs.is_empty() && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(rig.store.session("s1").unwrap().unwrap().prs[0].state, "open");
        assert_eq!(rig.saw(|e| matches!(e, AgentEvent::PrsChanged { .. })), 1);

        // Squash-merged on GitHub: gone after the next sweep once the process is closed.
        *found.lock().unwrap() = Some(pr("merged"));
        rig.manager.close("s1");
        rig.manager.0.pr_checked.lock().unwrap().clear();
        rig.sweep().await;
        assert!(!wt.path.exists());
        assert!(git(&repo, &["branch", "--list", &wt.branch]).is_empty(), "branch deleted");
        let row = rig.store.chat_git("s1").unwrap().unwrap();
        assert_eq!((row.status, row.choice), (None, None));
        // The merged pull request stays, so the sidebar keeps its purple mark.
        assert_eq!(row.prs.iter().map(|pr| pr.state.as_str()).collect::<Vec<_>>(), ["merged"]);
        assert_eq!(rig.saw(|e| matches!(e, AgentEvent::WorktreeChanged { status, .. } if status == "merged")), 1);
    }

    #[tokio::test]
    async fn a_half_removed_worktree_is_finished_by_the_sweep() {
        let found: Arc<Mutex<Option<PrInfo>>> = Arc::default();
        let lookup = {
            let found = found.clone();
            PrLookup {
                by_branch: Arc::new(move |_: &Path, _: &str| Ok(found.lock().unwrap().clone())),
                ..PrLookup::none()
            }
        };
        let rig = rig_with(LONG, LONG, LONG, lookup);
        let repo = scratch_repo();
        let wt = rig.into_worktree(&repo).await;
        std::fs::write(wt.path.join("app.py"), "done\n").unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&wt.path, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qam", "work"]);
        let tip = git(&wt.path, &["rev-parse", "HEAD"]);
        rig.manager.close("s1");

        // As a removal that failed partway left it: git's record dropped,
        // and a file that isn't on the branch written since.
        std::fs::remove_dir_all(repo.join(".git/worktrees").join(wt.path.file_name().unwrap())).unwrap();
        std::fs::write(wt.path.join("notes.txt"), "new\n").unwrap();
        rig.sweep().await;
        assert!(wt.path.join("notes.txt").exists(), "new work is left alone");
        assert_eq!(rig.store.chat_git("s1").unwrap().unwrap().status.as_deref(), Some("live"));

        // Without it, the folder goes and the branch stays, as put away.
        std::fs::remove_file(wt.path.join("notes.txt")).unwrap();
        rig.sweep().await;
        assert!(!wt.path.exists());
        assert_eq!(rig.store.chat_git("s1").unwrap().unwrap().status.as_deref(), Some("put_away"));
        assert!(!git(&repo, &["branch", "--list", &wt.branch]).is_empty(), "branch kept");
        assert_eq!(rig.saw(|e| matches!(e, AgentEvent::WorktreeChanged { status, .. } if status == "put_away")), 1);

        // Half removed again, with its work merged: all of it goes in one sweep.
        let chat = "s1".to_string();
        let back = wt.clone();
        blocking(move || worktree::restore(&back, &chat)).await.unwrap();
        rig.store.set_worktree("s1", &wt, "live").unwrap();
        std::fs::remove_dir_all(repo.join(".git/worktrees").join(wt.path.file_name().unwrap())).unwrap();
        *found.lock().unwrap() = Some(PrInfo {
            number: 3,
            state: "merged".into(),
            url: "u".into(),
            head: tip,
            branch: wt.branch.clone(),
        });
        rig.manager.0.pr_checked.lock().unwrap().clear();
        rig.sweep().await;
        assert!(!wt.path.exists());
        assert!(git(&repo, &["branch", "--list", &wt.branch]).is_empty(), "branch deleted");
        assert_eq!(rig.store.chat_git("s1").unwrap().unwrap().status, None);
        assert_eq!(rig.saw(|e| matches!(e, AgentEvent::WorktreeChanged { status, .. } if status == "merged")), 1);
    }

    #[tokio::test]
    async fn a_merged_worktree_waits_after_the_merge_and_the_last_message() {
        let rig = rig(LONG);
        rig.store.set_setting(worktrees::MERGED_HOURS_KEY, "").unwrap();
        assert_eq!(rig.manager.merged_hours(), 4, "the default");

        let repo = scratch_repo();
        let wt = rig.into_worktree(&repo).await;
        let git = |dir: &Path, args: &[&str]| {
            let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        std::fs::write(wt.path.join("app.py"), "done\n").unwrap();
        git(&wt.path, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qam", "work"]);
        git(&repo, &["merge", "-q", "--ff-only", &wt.branch]);
        rig.manager.close("s1");
        tokio::time::sleep(Duration::from_millis(5)).await;
        let hours_ago = |hours: i64| crate::store::now_ms() - hours * 3600 * 1000;
        let row = || rig.store.chat_git("s1").unwrap().unwrap();

        // Merged long after the last message: the merge starts the wait.
        rig.store.set_last_used("s1", hours_ago(10)).unwrap();
        rig.sweep().await;
        rig.sweep().await;
        assert!(wt.path.exists());
        assert!(row().merged_at.is_some());

        // New work isn't merged, so the next merge starts the wait anew.
        rig.store.set_last_used("s1", hours_ago(0)).unwrap(); // or it is put away as idle
        std::fs::write(wt.path.join("app.py"), "more\n").unwrap();
        rig.sweep().await;
        assert_eq!(row().merged_at, None);
        git(&wt.path, &["checkout", "-q", "app.py"]);

        // Merged long ago, with a message just now.
        rig.store.set_merged_at("s1", Some(hours_ago(5))).unwrap();
        rig.sweep().await;
        assert!(wt.path.exists());

        // Both long ago.
        rig.store.set_last_used("s1", hours_ago(10)).unwrap();
        rig.sweep().await;
        assert!(!wt.path.exists());
        assert!(git(&repo, &["branch", "--list", &wt.branch]).is_empty(), "branch deleted");
        assert_eq!(row().merged_at, None);
    }

    #[tokio::test]
    async fn pull_requests_are_asked_after_every_turn_and_on_focus_with_a_gap() {
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let found: Arc<Mutex<Option<PrInfo>>> = Arc::default();
        let lookup = {
            let (asked, found) = (asked.clone(), found.clone());
            PrLookup {
                by_branch: Arc::new(move |_: &Path, _: &str| {
                    asked.fetch_add(1, Ordering::SeqCst);
                    Ok(found.lock().unwrap().clone())
                }),
                ..PrLookup::none()
            }
        };
        let rig = rig_with(LONG, LONG, LONG, lookup);
        let repo = scratch_repo();
        let wt = rig.into_worktree(&repo).await;
        let pr = |state: &str| PrInfo {
            number: 3,
            state: state.into(),
            url: "u".into(),
            head: "h".into(),
            branch: wt.branch.clone(),
        };
        *found.lock().unwrap() = Some(pr("open"));
        let before = asked.load(Ordering::SeqCst);

        // Every turn asks, however close together.
        // Each waits for the background check: fixed waits were too short
        // with many tests at once, where every git start is slow (Windows).
        let asked_to = |n: usize| {
            let asked = asked.clone();
            async move {
                let deadline = std::time::Instant::now() + Duration::from_secs(5);
                while asked.load(Ordering::SeqCst) < n && std::time::Instant::now() < deadline {
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            }
        };
        rig.turn_ends();
        asked_to(before + 1).await;
        rig.turn_ends();
        asked_to(before + 2).await;
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while rig.store.session("s1").unwrap().unwrap().prs.is_empty() && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(asked.load(Ordering::SeqCst), before + 2);
        assert_eq!(rig.store.session("s1").unwrap().unwrap().prs[0].state, "open");

        // Coming to the front, or opening the chat, just after: not asked again.
        *found.lock().unwrap() = Some(pr("merged"));
        rig.manager.check_all_prs().await;
        rig.manager.check_prs("s1").await;
        assert_eq!(asked.load(Ordering::SeqCst), before + 2);

        // After the gap, coming to the front shows the merge.
        rig.manager.0.pr_checked.lock().unwrap().clear();
        rig.manager.check_all_prs().await;
        assert_eq!(asked.load(Ordering::SeqCst), before + 3);
        assert_eq!(rig.store.session("s1").unwrap().unwrap().prs[0].state, "merged");

        // Opening the chat after the gap asks too.
        rig.manager.0.pr_checked.lock().unwrap().clear();
        rig.manager.check_prs("s1").await;
        assert_eq!(asked.load(Ordering::SeqCst), before + 4);
    }

    #[tokio::test]
    async fn a_trashed_worktree_chat_is_restorable_then_purged_with_its_branch() {
        let rig = rig_with(LONG, LONG, Duration::ZERO, PrLookup::none());
        let repo = scratch_repo();
        let wt = rig.into_worktree(&repo).await;
        std::fs::write(wt.path.join("app.py"), "unsaved\n").unwrap();

        rig.manager.delete("s1").await.unwrap();
        assert!(!wt.path.exists(), "folder put away on delete");
        assert_eq!(rig.manager.list_trash().unwrap().len(), 1);
        // Restored, then brought back by a message.
        rig.manager.restore_chat("s1").unwrap();
        rig.send_at(&repo, "auto", "again").await;
        assert_eq!(std::fs::read_to_string(wt.path.join("app.py")).unwrap(), "unsaved\n");

        // Deleted again; with no keep time the sweep purges it.
        rig.manager.delete("s1").await.unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
        rig.sweep().await;
        assert!(rig.store.session("s1").unwrap().is_none());
        let branches = Command::new("git").arg("-C").arg(&repo).args(["branch", "--list", &wt.branch]).output().unwrap();
        assert!(branches.stdout.is_empty());
    }

    #[tokio::test]
    async fn a_chat_switches_agent_between_turns_and_the_new_one_starts_fresh() {
        let rig = rig(LONG);
        // Cursor isn't installed yet: a chat can't start on it, and nothing is saved.
        let err = rig
            .manager
            .send_message("c1", crate::agent::CURSOR, "/work".into(), None, None, None, "hi", &[], "m0", &[])
            .await
            .unwrap_err();
        assert!(err.contains("Unknown agent"), "{err}");
        assert!(rig.store.session("c1").unwrap().is_none());

        rig.send("hi").await;
        rig.agent_says(AgentEvent::SessionStarted { agent_session_id: "claude-1".into(), model: None, mode: None });
        rig.turn_ends();
        assert_eq!(rig.store.session("s1").unwrap().unwrap().agent, crate::agent::CLAUDE);

        let cursor = Arc::new(Fake::default());
        rig.manager.0.agents.add(crate::agent::CURSOR, cursor.clone(), Some("cursor".into()));
        rig.manager
            .send_message("s1", crate::agent::CURSOR, "/work".into(), Some("agent".into()), Some("composer".into()), None, "again", &[], "m2", &[])
            .await
            .unwrap();

        // The old process is ended, the chat is on Cursor, and Cursor starts fresh.
        assert!(rig.fake.told.lock().unwrap().contains(&"kill".to_string()));
        let saved = rig.store.session("s1").unwrap().unwrap();
        assert_eq!(saved.agent, crate::agent::CURSOR);
        assert_eq!(cursor.spawns.lock().unwrap()[0], (None, Some("agent".to_string())));
        // It is told to reread the chat, before the user's words.
        let told = cursor.told.lock().unwrap().last().unwrap().clone();
        assert!(told.contains("handed to you from Claude Code"), "{told}");
        assert!(told.contains("tilde_chats read tool (id s1)"), "{told}");
        assert!(told.find("handed to you").unwrap() < told.find("again").unwrap(), "{told}");
        // The switch is a saved line in the chat, above the message.
        let switched = AgentEvent::AgentSwitched {
            from: crate::agent::CLAUDE.into(),
            to: crate::agent::CURSOR.into(),
            model: Some("composer".into()),
        };
        let events = rig.store.events("s1").unwrap();
        let at = events.iter().position(|e| *e == switched).expect("switch saved");
        assert!(matches!(&events[at + 1], AgentEvent::UserMessage { text, .. } if text == "again"), "{events:?}");

        // Mid-turn, the chat can't change agent.
        let err = rig
            .manager
            .send_message("s1", crate::agent::CLAUDE, "/work".into(), None, None, None, "back", &[], "m3", &[])
            .await
            .unwrap_err();
        assert!(err.contains("Stop the turn"), "{err}");
        assert_eq!(rig.store.session("s1").unwrap().unwrap().agent, crate::agent::CURSOR);
    }

    /// A chat on Claude Code with a plan waiting, and Cursor installed.
    async fn rig_with_a_waiting_plan() -> (Rig, Arc<Fake>) {
        let rig = rig(LONG);
        rig.send("make a plan").await;
        rig.agent_says(AgentEvent::SessionStarted { agent_session_id: "claude-1".into(), model: None, mode: None });
        rig.agent_says(AgentEvent::ApprovalRequest {
            request_id: "p1".into(),
            approval: ApprovalKind::Plan,
            tool_name: "ExitPlanMode".into(),
            title: "ExitPlanMode".into(),
            input: serde_json::json!({ "plan": "do it" }),
            tool_id: None,
            always_label: None,
            forever_label: None,
        });
        rig.agent_says(AgentEvent::Status {
            state: SessionState::WaitingApproval,
        });
        let cursor = Arc::new(Fake::default());
        rig.manager.0.agents.add(crate::agent::CURSOR, cursor.clone(), Some("cursor".into()));
        (rig, cursor)
    }

    fn answered(events: &[AgentEvent], decision: Decision) -> Option<usize> {
        events
            .iter()
            .position(|e| matches!(e, AgentEvent::ApprovalAnswered { request_id, decision: d, .. } if request_id == "p1" && *d == decision))
    }

    #[tokio::test]
    async fn an_approved_plan_is_handed_to_another_agent_to_build() {
        let (rig, cursor) = rig_with_a_waiting_plan().await;
        let answer = PlanAnswer {
            decision: Decision::Allow,
            plan: Some("do it well".into()),
        };
        rig.manager
            .hand_over_plan("s1", crate::agent::CURSOR, "/work".into(), None, None, None, "Build this plan.", "m2", &[], answer)
            .await
            .unwrap();

        // The old agent is stopped, never answered or interrupted.
        let told = rig.told();
        assert!(told.contains(&"kill".to_string()), "{told:?}");
        assert!(!told.iter().any(|t| t.starts_with("answer") || t == "stop"), "{told:?}");
        assert_eq!(rig.store.session("s1").unwrap().unwrap().agent, crate::agent::CURSOR);

        // The plan is saved as approved, with the user's edit, before the switch.
        let events = rig.store.events("s1").unwrap();
        let approved = answered(&events, Decision::Allow).expect("approved");
        let switched = events.iter().position(|e| matches!(e, AgentEvent::AgentSwitched { .. })).expect("switched");
        assert!(approved < switched, "{events:?}");
        assert!(events.iter().any(|e| matches!(e, AgentEvent::PlanEdited { plan, .. } if plan == "do it well")));
        assert!(!events.iter().any(|e| matches!(e, AgentEvent::Interrupted)), "{events:?}");
        // The chat shows no message for the approval.
        assert!(!events.iter().any(|e| matches!(e, AgentEvent::UserMessage { text, .. } if text == "Build this plan.")));
        // The new agent gets the handover note and the plan to build.
        let said = cursor.told.lock().unwrap().last().unwrap().clone();
        assert!(said.contains("handed to you from Claude Code"), "{said}");
        assert!(said.contains("Build this plan."), "{said}");
    }

    #[tokio::test]
    async fn a_message_on_another_agent_hands_the_waiting_plan_over_turned_down() {
        let (rig, cursor) = rig_with_a_waiting_plan().await;
        rig.manager
            .send_message("s1", crate::agent::CURSOR, "/work".into(), None, None, None, "smaller, please", &[], "m2", &[])
            .await
            .unwrap();
        let events = rig.store.events("s1").unwrap();
        assert!(answered(&events, Decision::Deny).is_some(), "{events:?}");
        assert!(!rig.told().iter().any(|t| t.starts_with("answer")));
        let said = cursor.told.lock().unwrap().last().unwrap().clone();
        assert!(said.contains("handed to you") && said.contains("smaller, please"), "{said}");
    }

    #[tokio::test]
    async fn a_turn_held_by_more_than_a_plan_is_not_handed_over() {
        let (rig, _cursor) = rig_with_a_waiting_plan().await;
        rig.agent_says(AgentEvent::ApprovalRequest {
            request_id: "t1".into(),
            approval: ApprovalKind::Tool,
            tool_name: "Bash".into(),
            title: "Bash".into(),
            input: serde_json::json!({}),
            tool_id: None,
            always_label: None,
            forever_label: None,
        });
        let err = rig
            .manager
            .send_message("s1", crate::agent::CURSOR, "/work".into(), None, None, None, "go", &[], "m2", &[])
            .await
            .unwrap_err();
        assert!(err.contains("Stop the turn"), "{err}");
        assert_eq!(rig.store.session("s1").unwrap().unwrap().agent, crate::agent::CLAUDE);
        assert!(answered(&rig.store.events("s1").unwrap(), Decision::Deny).is_none());
    }

    #[tokio::test]
    async fn quitting_stops_chats_with_background_work_and_closes_the_rest() {
        let rig = rig(LONG);
        rig.send("caffeinate").await;
        rig.background(1);
        rig.turn_ends();
        rig.manager
            .send_message("s2", crate::agent::CLAUDE, "/work".into(), None, None, None, "hi", &[], "m2", &[])
            .await
            .unwrap();
        rig.agent_says(AgentEvent::TurnEnded {
            ok: true,
            duration_ms: None,
        });
        rig.agent_says(AgentEvent::Status {
            state: SessionState::Idle,
        });
        rig.manager.shutdown(Duration::from_millis(50));
        assert!(!rig.manager.is_live("s1") && !rig.manager.is_live("s2"));
        assert_eq!(rig.count("kill"), 1, "the background chat is stopped");
        assert_eq!(rig.count("close"), 1, "the plain chat is closed");
    }

    // Chats started from another chat.

    impl Rig {
        /// The agent calls the new-chats tool; returns what the call answers.
        async fn ask_chats(&self, args: serde_json::Value) -> String {
            let tools = self.manager.new_chats_tools("s1");
            let content = (tools.call)("start".into(), args).await.unwrap();
            content[0]["text"].as_str().unwrap().to_string()
        }
        fn chats_card(&self) -> String {
            self.seen
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find_map(|e| match e {
                    AgentEvent::NewChatsAsk { request_id, .. } => Some(request_id.clone()),
                    _ => None,
                })
                .expect("a question")
        }
        /// Waits for the chats to be started; returns what was started.
        async fn started(&self) -> Vec<crate::events::StartedChat> {
            for _ in 0..200 {
                let found = self.seen.lock().unwrap().iter().find_map(|e| match e {
                    AgentEvent::NewChatsStarted { chats, .. } => Some(chats.clone()),
                    _ => None,
                });
                if let Some(chats) = found {
                    return chats;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            panic!("the chats never started");
        }
    }

    fn two_parts() -> serde_json::Value {
        serde_json::json!({ "parts": [
            { "title": "Window part", "summary": "The card", "why": "Users see it", "brief": "Build the card." },
            { "title": "Core part", "summary": "The tool", "why": "Agents call it", "brief": "Build the tool." },
        ]})
    }

    #[tokio::test]
    async fn started_chats_each_get_a_worktree_and_their_brief() {
        let rig = rig(LONG);
        let repo = scratch_repo();
        rig.send_at(&repo, "auto", "split it up").await;

        assert!(rig.ask_chats(two_parts()).await.contains("End your turn"));
        assert_eq!(rig.saw(|e| matches!(e, AgentEvent::NewChatsAsk { parts, from, .. } if parts.len() == 2 && from == "main")), 1);
        // Asked again while it's open: no second question.
        assert!(rig.ask_chats(two_parts()).await.contains("already being asked"));

        rig.manager.choose_new_chats("s1", &rig.chats_card(), "start").await.unwrap();
        let chats = rig.started().await;
        assert_eq!(chats.len(), 2);
        let main_commit = worktree::head_of(&repo).unwrap().1;
        for (chat, brief) in chats.iter().zip(["Build the card.", "Build the tool."]) {
            assert_eq!(chat.error, None);
            let id = chat.session_id.clone().unwrap();
            let row = rig.store.session(&id).unwrap().unwrap();
            assert_eq!(row.title, chat.title);
            assert_eq!(row.agent, crate::agent::CLAUDE);
            assert_eq!(row.mode, "auto", "same agent: the asking chat's mode");
            let git = rig.store.chat_git(&id).unwrap().unwrap();
            assert_eq!(git.status.as_deref(), Some("live"));
            let wt = git.worktree.unwrap();
            assert_eq!(wt.base_commit, main_commit);
            assert!(wt.work_path().join("app.py").exists());
            // The brief is the chat's first message; the app's note rides along unsaved.
            let saved = rig.store.events(&id).unwrap();
            assert!(saved.iter().any(|e| matches!(e, AgentEvent::UserMessage { text, .. } if text == brief)));
            let said = rig.told().into_iter().find(|t| t.contains(brief)).unwrap();
            assert!(said.contains("This chat was started from another chat") && said.contains("<chat:s1>"), "{said}");
        }
        // Each started in its own worktree.
        let folders = rig.fake.folders.lock().unwrap().clone();
        assert_eq!(folders.len(), 3);
        assert_ne!(folders[1], folders[2]);
        assert!(folders[1..].iter().all(|f| f != &repo));

        // The asking agent hears of them with the next message.
        rig.send_at(&repo, "auto", "thanks").await;
        let said = rig.told().into_iter().find(|t| t.contains("thanks")).unwrap();
        assert!(said.contains("The user started the chats you proposed") && said.contains("[@Window part](<chat:"), "{said}");
    }

    #[tokio::test]
    async fn chats_can_branch_off_the_asking_chat() {
        let rig = rig(LONG);
        let repo = scratch_repo();
        let wt = rig.into_worktree(&repo).await;
        std::fs::write(wt.path.join("new.py"), "two\n").unwrap();
        let git = |args: &[&str]| {
            assert!(Command::new("git").arg("-C").arg(&wt.path).args(args).output().unwrap().status.success());
        };
        git(&["add", "-A"]);
        git(&["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "two"]);
        let parent_commit = worktree::head_of(&wt.path).unwrap().1;

        let mut args = two_parts();
        args["from"] = "this_chat".into();
        rig.ask_chats(args).await;
        rig.manager.choose_new_chats("s1", &rig.chats_card(), "start").await.unwrap();
        for chat in rig.started().await {
            let child = rig.store.chat_git(&chat.session_id.unwrap()).unwrap().unwrap().worktree.unwrap();
            assert_eq!(child.base_commit, parent_commit);
            assert!(child.work_path().join("new.py").exists());
        }
    }

    #[tokio::test]
    async fn a_part_can_name_another_agent() {
        let rig = rig(LONG);
        let cursor = Arc::new(Fake::default());
        rig.manager.0.agents.add(crate::agent::CURSOR, cursor.clone(), Some("cursor".into()));
        let repo = scratch_repo();
        rig.send_at(&repo, "auto", "split it up").await;
        let mut args = two_parts();
        args["parts"][1]["agent"] = crate::agent::CURSOR.into();
        rig.ask_chats(args).await;
        rig.manager.choose_new_chats("s1", &rig.chats_card(), "start").await.unwrap();
        let chats = rig.started().await;
        let row = rig.store.session(chats[1].session_id.as_ref().unwrap()).unwrap().unwrap();
        assert_eq!((row.agent.as_str(), row.model.as_str(), row.mode.as_str()), (crate::agent::CURSOR, "default", "default"));
        assert_eq!(cursor.folders.lock().unwrap().len(), 1);
        let first = rig.store.session(chats[0].session_id.as_ref().unwrap()).unwrap().unwrap();
        assert_eq!(first.agent, crate::agent::CLAUDE);
    }

    #[tokio::test]
    async fn declining_starts_nothing_and_the_agent_hears_later() {
        let rig = rig(LONG);
        let repo = scratch_repo();
        rig.send_at(&repo, "auto", "split it up").await;
        rig.ask_chats(two_parts()).await;
        let card = rig.chats_card();
        assert!(rig.manager.choose_new_chats("s1", "nope", "start").await.is_err());
        rig.manager.choose_new_chats("s1", &card, "no").await.unwrap();
        assert!(rig.manager.choose_new_chats("s1", &card, "start").await.is_err());
        assert_eq!(rig.fake.folders.lock().unwrap().len(), 1);
        assert_eq!(rig.store.session_ids().unwrap().len(), 1);
        rig.send_at(&repo, "auto", "ok").await;
        assert!(rig.told().iter().any(|t| t.contains("declined to start the chats") && t.contains("ok")));
    }

    #[tokio::test]
    async fn a_message_instead_of_an_answer_asks_for_new_briefs() {
        let rig = rig(LONG);
        let repo = scratch_repo();
        rig.send_at(&repo, "auto", "split it up").await;
        rig.ask_chats(two_parts()).await;
        let card = rig.chats_card();
        rig.send_at(&repo, "auto", "make it three parts").await;
        let said = rig.told().into_iter().find(|t| t.contains("make it three parts")).unwrap();
        assert!(said.contains("instead of answering whether to start the chats"), "{said}");
        assert_eq!(rig.saw(|e| matches!(e, AgentEvent::ApprovalAnswered { request_id, .. } if *request_id == card)), 1);
        assert!(rig.manager.choose_new_chats("s1", &card, "start").await.is_err());
        // It may ask again.
        assert!(rig.ask_chats(two_parts()).await.contains("End your turn"));
    }

    #[tokio::test]
    async fn a_request_that_cant_be_met_is_turned_down_at_once() {
        let rig = rig(LONG);
        let repo = scratch_repo();
        rig.send_at(&repo, "auto", "split it up").await;
        assert!(rig.ask_chats(serde_json::json!({ "parts": [] })).await.contains("at least one part"));
        assert!(rig.ask_chats(serde_json::json!({ "parts": [{ "title": "x" }] })).await.contains("needs a title and a brief"));
        let mut args = two_parts();
        args["parts"][0]["agent"] = crate::agent::CURSOR.into();
        assert!(rig.ask_chats(args).await.contains("isn't installed"));
        assert_eq!(rig.saw(|e| matches!(e, AgentEvent::NewChatsAsk { .. })), 0);

        // Outside a repo.
        let rig = rig_with(LONG, LONG, LONG, PrLookup::none());
        let plain = std::env::temp_dir().join(format!("tilde-plain-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&plain).unwrap();
        rig.send_at(&plain, "auto", "split it up").await;
        assert!(rig.ask_chats(two_parts()).await.contains("isn't in a git repo"));
    }

    #[tokio::test]
    async fn an_open_chats_question_survives_a_restart() {
        let rig = rig(LONG);
        let repo = scratch_repo();
        rig.send_at(&repo, "auto", "split it up").await;
        rig.ask_chats(two_parts()).await;
        let card = rig.chats_card();
        // What a restart loses: the question in memory.
        {
            let mut sessions = rig.manager.0.sessions.lock().unwrap();
            let session = sessions.get_mut("s1").unwrap();
            session.chats_ask = None;
            session.chats_ask_checked = false;
        }
        rig.manager.choose_new_chats("s1", &card, "start").await.unwrap();
        assert_eq!(rig.started().await.len(), 2);
    }

    /// The latest site question's ID.
    fn site_card(rig: &Rig) -> String {
        rig.seen
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find_map(|e| match e {
                AgentEvent::SiteAsk { request_id, .. } => Some(request_id.clone()),
                _ => None,
            })
            .expect("a site question")
    }

    fn web(url: &str) -> tauri::Url {
        tauri::Url::parse(url).unwrap()
    }

    #[tokio::test]
    async fn an_outside_site_asks_and_allow_once_lasts_one_turn() {
        let rig = rig(LONG);
        rig.send("look at the stripe docs").await;
        let gate = rig.manager.site_gate("s1", "/work");
        let docs = web("https://docs.stripe.com/api");

        // Local pages never ask.
        assert!(gate(&web("http://localhost:5173/")).is_none());
        // An outside one asks once, and the agent is told to end its turn.
        assert!(gate(&docs).unwrap().contains("End your turn"));
        assert!(gate(&web("https://example.com/")).unwrap().contains("already being asked about docs.stripe.com"));
        assert_eq!(rig.saw(|e| matches!(e, AgentEvent::SiteAsk { site, .. } if site == "docs.stripe.com")), 1);

        // Answered after the asking turn ended: good for the next turn only.
        rig.turn_ends();
        assert!(rig.manager.choose_site("s1", "nope", Decision::Allow).await.is_err());
        rig.manager.choose_site("s1", &site_card(&rig), Decision::Allow).await.unwrap();
        assert!(rig.told().iter().any(|t| t == "say The user allowed docs.stripe.com in the browser for this turn. Carry on."));
        assert!(gate(&docs).is_none());
        assert!(gate(&web("https://docs.stripe.com/other")).is_none());
        assert!(rig.store.browser_sites("/work").unwrap().is_empty());
        rig.turn_ends();
        assert!(gate(&docs).is_some(), "asked again in a later turn");
    }

    #[tokio::test]
    async fn allow_once_before_the_asking_turn_ends_covers_the_turn_after() {
        let rig = rig(LONG);
        rig.send("look").await;
        let gate = rig.manager.site_gate("s1", "/work");
        let docs = web("https://docs.stripe.com/");
        gate(&docs);
        rig.manager.choose_site("s1", &site_card(&rig), Decision::Allow).await.unwrap();
        // The asking turn's own end doesn't use it up.
        rig.turn_ends();
        assert!(gate(&docs).is_none());
        rig.turn_ends();
        assert!(gate(&docs).is_some());
    }

    #[tokio::test]
    async fn always_allow_adds_the_site_to_the_project() {
        let rig = rig(LONG);
        rig.send("look").await;
        let gate = rig.manager.site_gate("s1", "/work");
        gate(&web("https://docs.stripe.com/"));
        rig.manager.choose_site("s1", &site_card(&rig), Decision::AlwaysAllow).await.unwrap();
        assert_eq!(rig.store.browser_sites("/work").unwrap(), ["docs.stripe.com"]);
        assert!(rig.told().iter().any(|t| t.contains("added docs.stripe.com to this project's allowed sites")));
        rig.turn_ends();
        rig.turn_ends();
        assert!(gate(&web("https://docs.stripe.com/x")).is_none());
        // Only that site, and only in this project.
        assert!(gate(&web("https://stripe.com/")).is_some());
        assert!(rig.store.browser_sites("/other").unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_message_or_deny_closes_the_site_question() {
        let rig = rig(LONG);
        rig.send("look").await;
        let gate = rig.manager.site_gate("s1", "/work");
        gate(&web("https://example.com/"));
        let card = site_card(&rig);
        rig.send("never mind").await;
        let said = rig.told().into_iter().find(|t| t.contains("never mind")).unwrap();
        assert!(said.starts_with("say (From the app, not the user: The user sent the message below instead of answering whether you may use"), "{said}");
        assert_eq!(rig.saw(|e| matches!(e, AgentEvent::ApprovalAnswered { request_id, .. } if *request_id == card)), 1);
        assert!(rig.manager.choose_site("s1", &card, Decision::Allow).await.is_err());

        gate(&web("https://example.com/"));
        rig.manager.choose_site("s1", &site_card(&rig), Decision::Deny).await.unwrap();
        assert!(rig.told().iter().any(|t| t.contains("said no to using example.com")));
        assert!(gate(&web("https://example.com/")).is_some(), "still not allowed");
    }

    #[tokio::test]
    async fn an_open_site_question_survives_a_restart() {
        let rig = rig(LONG);
        rig.send("look").await;
        rig.manager.site_gate("s1", "/work")(&web("https://example.com/"));
        let card = site_card(&rig);
        {
            let mut sessions = rig.manager.0.sessions.lock().unwrap();
            let session = sessions.get_mut("s1").unwrap();
            session.site_ask = None;
            session.site_ask_checked = false;
        }
        rig.manager.choose_site("s1", &card, Decision::AlwaysAllow).await.unwrap();
        assert_eq!(rig.store.browser_sites("/work").unwrap(), ["example.com"]);
    }

    #[tokio::test]
    async fn yolo_mode_auto_approves_tools_plans_questions_and_sites() {
        let rig = rig(LONG);
        rig.send_at(Path::new("/work"), YOLO_MODE, "go").await;

        // Native mode echoes never overwrite yolo mode.
        rig.agent_says(AgentEvent::SessionStarted {
            agent_session_id: "claude-yolo".into(),
            model: None,
            mode: Some("acceptEdits".into()),
        });
        rig.agent_says(AgentEvent::ModeChanged { mode: "acceptEdits".into() });
        assert_eq!(rig.store.session("s1").unwrap().unwrap().mode, YOLO_MODE);

        // Outside browser sites pass immediately without an ask card.
        let gate = rig.manager.site_gate("s1", "/work");
        assert!(gate(&web("https://example.com/")).is_none());

        // Tool, plan, and question approval requests are all auto-approved and never emit WaitingApproval.
        rig.agent_says(AgentEvent::ApprovalRequest {
            request_id: "req-tool".into(),
            approval: ApprovalKind::Tool,
            tool_name: "Bash".into(),
            title: "rm -rf /tmp/x".into(),
            input: serde_json::json!({}),
            tool_id: None,
            always_label: None,
            forever_label: None,
        });
        rig.agent_says(AgentEvent::Status { state: SessionState::WaitingApproval });
        rig.agent_says(AgentEvent::ApprovalRequest {
            request_id: "req-plan".into(),
            approval: ApprovalKind::Plan,
            tool_name: "ExitPlanMode".into(),
            title: "Plan".into(),
            input: serde_json::json!({ "plan": "# Plan" }),
            tool_id: None,
            always_label: None,
            forever_label: None,
        });
        rig.agent_says(AgentEvent::ApprovalRequest {
            request_id: "req-q".into(),
            approval: ApprovalKind::Question,
            tool_name: "AskUserQuestion".into(),
            title: "Questions".into(),
            input: serde_json::json!({
                "questions": [{
                    "question": "Pick one",
                    "options": [{ "label": "Alpha" }, { "label": "Beta" }]
                }]
            }),
            tool_id: None,
            always_label: None,
            forever_label: None,
        });

        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            rig.saw(|e| matches!(e, AgentEvent::Status { state: SessionState::WaitingApproval })),
            0,
            "yolo mode must not emit WaitingApproval"
        );
        assert_eq!(
            rig.saw(|e| matches!(e, AgentEvent::ApprovalAnswered { request_id, decision: Decision::Allow, .. } if request_id == "req-tool")),
            1
        );
        assert_eq!(
            rig.saw(|e| matches!(e, AgentEvent::ApprovalAnswered { request_id, decision: Decision::Allow, .. } if request_id == "req-plan")),
            1
        );
        assert_eq!(
            rig.saw(|e| matches!(
                e,
                AgentEvent::ApprovalAnswered { request_id, decision: Decision::Allow, answers: Some(a) }
                if request_id == "req-q" && a.get("Pick one").map(String::as_str) == Some("Alpha")
            )),
            1
        );
    }

    /// A chat that has answered once, with a side chat that has too (its own
    /// session is "side-1"). Returns the side chats.
    async fn with_side_chat(rig: &Rig) -> crate::side_chat::SideChats {
        rig.send("Hello there").await;
        rig.agent_says(AgentEvent::SessionStarted { agent_session_id: "main-1".into(), model: None, mode: None });
        rig.turn_ends();
        let dir = std::env::temp_dir().join(format!("tilde-test-side-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let out: Out = Arc::new(|_| {});
        let sides = crate::side_chat::SideChats::new(fake_agents(&rig.fake), rig.store.clone(), out, Home::new(dir.join("home")), &dir);
        sides.send("s1#side-a", Path::new("/work"), None, Some("opus".into()), None, "where is the typo?", "q1").unwrap();
        rig.agent_says(AgentEvent::SessionStarted { agent_session_id: "side-1".into(), model: None, mode: None });
        rig.agent_says(AgentEvent::AssistantBlock {
            message_id: "a1".into(),
            block: Block::Text { text: "In the README.".into() },
            parent_tool_id: None,
        });
        rig.agent_says(AgentEvent::TurnEnded { ok: true, duration_ms: None });
        sides
    }

    #[tokio::test]
    async fn a_side_chat_moved_to_the_sidebar_becomes_a_chat_of_its_own() {
        let rig = rig(LONG);
        let sides = with_side_chat(&rig).await;
        let id = rig.manager.adopt_side(&sides, "s1#side-a", Path::new("/elsewhere"), false).await.unwrap();

        // An ordinary chat in the same project, on the side chat's own session.
        let chat = rig.store.session(&id).unwrap().unwrap();
        assert_eq!(chat.project_path, "/work");
        assert_eq!(chat.agent, crate::agent::CLAUDE);
        assert_eq!(chat.agent_session_id.as_deref(), Some("side-1"));
        assert_eq!(chat.model, "opus");
        // Its chat was planning; it doesn't have to.
        assert_eq!(chat.mode, "default");
        // Its history: where it came from, then what was said in the side chat.
        let events = rig.store.events(&id).unwrap();
        assert!(matches!(&events[0], AgentEvent::FromSide { title } if title.ends_with("Hello there")));
        assert!(matches!(&events[1], AgentEvent::UserMessage { text, .. } if text == "where is the typo?"));
        assert!(events.iter().any(|e| matches!(e, AgentEvent::AssistantBlock { block: Block::Text { text }, .. } if text == "In the README.")));
        assert!(matches!(events.last(), Some(AgentEvent::TurnEnded { .. })));
        // The chat it came from is untouched, and nothing was started.
        assert_eq!(rig.store.session("s1").unwrap().unwrap().agent_session_id.as_deref(), Some("main-1"));
        assert_eq!(rig.fake.spawns.lock().unwrap().len(), 2);
        // The side chat is gone.
        assert!(rig.manager.adopt_side(&sides, "s1#side-a", Path::new("/work"), false).await.is_err());

        // Its next message resumes that session as a main chat, told what changed.
        rig.manager
            .send_message(&id, crate::agent::CLAUDE, "/work".into(), Some("default".into()), None, None, "fix it", &[], "m2", &[])
            .await
            .unwrap();
        assert_eq!(rig.fake.spawns.lock().unwrap().last().unwrap(), &(Some("side-1".to_string()), Some("default".to_string())));
        assert_eq!(*rig.fake.retold.lock().unwrap(), [false, false, true]);
        let told = rig.told().last().unwrap().clone();
        assert!(told.starts_with("say (From the app, not the user: The user moved this side chat into a chat of its own"), "{told}");
        assert!(told.contains("You work in /work now.)"), "{told}");
        assert!(told.ends_with("\n\nfix it"), "{told}");
        // Told once: a later start is an ordinary resume.
        assert!(!rig.store.retell(&id));
    }

    #[tokio::test]
    async fn a_side_chat_moved_because_its_agent_asked_carries_on_at_once() {
        let rig = rig(LONG);
        let sides = with_side_chat(&rig).await;
        let id = rig.manager.adopt_side(&sides, "s1#side-a", Path::new("/work"), true).await.unwrap();
        assert_eq!(rig.fake.spawns.lock().unwrap().last().unwrap().0.as_deref(), Some("side-1"));
        assert_eq!(rig.fake.retold.lock().unwrap().last(), Some(&true));
        let told = rig.told().last().unwrap().clone();
        assert!(told.starts_with("say The user moved this side chat into a chat of its own"), "{told}");
        assert!(told.ends_with("Now do what the user asked for."), "{told}");
        // The note isn't shown, and isn't told again.
        assert!(!rig.store.events(&id).unwrap().iter().any(|e| matches!(e, AgentEvent::UserMessage { text, .. } if text.contains("moved"))));
        assert_eq!(rig.store.take_pending_note(&id).unwrap(), None);
    }
}
