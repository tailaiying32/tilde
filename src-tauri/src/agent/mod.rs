//! The boundary between the app and any coding agent. Each agent is one
//! adapter here: `claude_code` (Claude Code's own channel), `codex` (Codex's
//! app-server), and `antigravity` and `cursor` (both over ACP, see `acp`).

pub mod acp;
pub(crate) mod acp_sync;
pub mod antigravity;
pub mod claude_code;
pub mod codex;
pub mod cursor;
mod cursor_context;
mod cursor_usage;
pub(crate) mod job;
pub mod mcp_http;
pub(crate) mod rpc;

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};

use crate::home::Preferences;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::events::{AgentEvent, CommandInfo, Decision, ModelInfo};

/// Agent IDs, as saved with each chat.
pub const CLAUDE: &str = "claude-code";
pub const CURSOR: &str = "cursor";
pub const CODEX: &str = "codex";
pub const ANTIGRAVITY: &str = "antigravity";

/// Every agent, in the order the app lists them: the most used first, and
/// Cursor (the longest model list) last.
pub const ALL: [&str; 4] = [CLAUDE, CODEX, ANTIGRAVITY, CURSOR];

/// What the user sees an agent called.
pub fn label(agent: &str) -> &'static str {
    match agent {
        CURSOR => "Cursor",
        CODEX => "Codex",
        ANTIGRAVITY => "Antigravity",
        _ => "Claude Code",
    }
}

/// Every agent the app knows, with where its program was found (None = not
/// installed, or not looked for yet).
#[derive(Clone, Default)]
pub struct Agents(Arc<Mutex<BTreeMap<String, (Arc<dyn AgentAdapter>, Option<PathBuf>)>>>);

impl Agents {
    pub fn add(&self, id: &str, adapter: Arc<dyn AgentAdapter>, binary: Option<PathBuf>) {
        self.0.lock().unwrap().insert(id.to_string(), (adapter, binary));
    }

    pub fn set_binary(&self, id: &str, binary: Option<PathBuf>) {
        if let Some(entry) = self.0.lock().unwrap().get_mut(id) {
            entry.1 = binary;
        }
    }

    /// The agents whose program was found, in `ALL`'s order.
    pub fn installed(&self) -> Vec<String> {
        let agents = self.0.lock().unwrap();
        let mut found: Vec<String> =
            agents.iter().filter(|(_, (_, binary))| binary.is_some()).map(|(id, _)| id.clone()).collect();
        found.sort_by_key(|id| ALL.iter().position(|a| a == id).unwrap_or(ALL.len()));
        found
    }

    /// The agent, installed or not: enough to delete what it saved.
    pub fn adapter(&self, id: &str) -> Option<Arc<dyn AgentAdapter>> {
        self.0.lock().unwrap().get(id).map(|(adapter, _)| adapter.clone())
    }

    /// The binary path configured for `id`, if any.
    pub fn binary(&self, id: &str) -> Option<PathBuf> {
        self.0.lock().unwrap().get(id).and_then(|(_, binary)| binary.clone())
    }

    /// The agent and its program, or why it can't be used.
    pub fn get(&self, id: &str) -> Result<(Arc<dyn AgentAdapter>, PathBuf), String> {
        let agents = self.0.lock().unwrap();
        let (adapter, binary) = agents.get(id).ok_or_else(|| format!("Unknown agent: {id}"))?;
        let binary = binary.clone().ok_or_else(|| format!("{} couldn't be found", label(id)))?;
        Ok((adapter.clone(), binary))
    }
}

/// Where an adapter delivers events. Called from background tasks.
pub type EventSink = Arc<dyn Fn(AgentEvent) + Send + Sync>;

pub struct SpawnOptions {
    /// Path to the agent's program.
    pub binary: PathBuf,
    /// Folder the agent works in.
    pub project_path: PathBuf,
    /// The agent's own session ID, to pick an earlier chat back up.
    pub resume_id: Option<String>,
    /// Permission mode to start in ("default", "acceptEdits", "plan"). None = the agent's default.
    pub mode: Option<String>,
    /// Model to start on: an alias such as "opus" or a full name. None or "default" = the agent's default.
    pub model: Option<String>,
    /// Effort level to start on ("low" ... "max"). None or "default" = the agent's default for the model.
    pub effort: Option<String>,
    /// Set for a side chat: a read-only conversation that starts as a copy of a chat.
    pub side: Option<SideOptions>,
    /// Tools the app itself offers this chat (the side panel's browser and
    /// terminal), one group per server.
    pub tools: Vec<AppTools>,
    /// The chat's own folder, where its docs go (the agent's and the ones
    /// the user starts in the side panel). The agent is told where it is and
    /// may read it, and a main chat may write there too.
    pub chat_folder: Option<PathBuf>,
    /// The docs folder of the chat's project, in the app's home folder: where
    /// a doc saved to the project goes, shared by all the project's chats.
    /// The agent is told where it is and may read it, and a main chat may
    /// write it too.
    pub project_docs: Option<PathBuf>,
    /// Docs folders of other projects, each with a doc the user has had on
    /// show beside this chat (a pinned doc opens in any chat). Only for an
    /// agent that can't ask its way to them (`AgentAdapter::walled_in`).
    pub lent_docs: Vec<PathBuf>,
    /// The memory folder of the chat's project, in the app's home folder:
    /// one memory for every agent that works on the project. An agent with a
    /// memory of its own is made to keep it there; one without is told where
    /// it is and how a note is written (`memory_instruction`).
    pub memory: Option<PathBuf>,
    /// The user's working preferences, for the agent's instructions
    /// (`preferences_instruction`). None when the user has none.
    pub preferences: Option<Preferences>,
    /// Extra environment for the agent's process, which its shell commands
    /// inherit: `TILDE_TAB_URL` for `tilde-tab` in a main chat.
    pub env: Vec<(String, String)>,
    /// The conversation resumed (`resume_id`) was a side chat until now and
    /// has only heard a side chat's instructions. An agent told its
    /// instructions once, with a conversation's first message (Cursor), is
    /// told a main chat's with this start's first message.
    pub retell: bool,
    /// The chat is shown in a terminal (`tilde`, see `cli/`), not the app's
    /// window: there is no side panel, so the instructions don't speak of one.
    pub terminal: bool,
}

/// The user's working preferences as an agent is told them: standing
/// instructions that outrank its defaults, for every agent alike. An agent's
/// own file for these (Claude Code's `CLAUDE.md`) reaches only that agent.
pub fn preferences_instruction(preferences: &Preferences) -> String {
    format!(
        "The user's own standing instructions, kept in {}. Follow them exactly; where they differ from \
your defaults, they win. Pass the ones that matter on to any helper agent you start.\n{}",
        preferences.path.display(),
        preferences.text
    )
}

/// How many lines of the memory's index an agent is given.
const MEMORY_INDEX_LINES: usize = 200;

/// For an agent with no memory of its own: where the project's memory is,
/// how a note is written, and what the index holds now. The format is the one
/// Claude Code keeps, since it writes to the same folder.
pub fn memory_instruction(folder: &Path) -> String {
    let index = std::fs::read_to_string(folder.join("MEMORY.md")).unwrap_or_default();
    let index: Vec<&str> = index.lines().take(MEMORY_INDEX_LINES).collect();
    let index = match index.join("\n").trim() {
        "" => "(empty)".to_string(),
        text => text.to_string(),
    };
    format!(
        "This project has a shared memory in {}, used by every agent that works on it. MEMORY.md there is \
the index: one line per note, `- [Title](file.md) — what it's about`. Each note is one markdown file with \
frontmatter (`name`, `description`, and `metadata.type`: user, feedback, project or reference) and then the \
fact. When the user asks you to remember something, or you learn something that will matter in later chats, \
write or update a note there and keep its line in MEMORY.md; look for a note that already covers it before \
making a new one. Read a note when its line looks relevant. The index now:\n{index}",
        folder.display()
    )
}

/// Where the chat's docs are, for the agent's instructions. `writable`: a
/// main chat writes docs there; a side chat can't change files.
/// `project_docs` is where the project's saved docs are. `terminal`: the chat
/// is shown in a terminal, where no doc opens by itself.
pub fn docs_instruction(folder: &Path, project_docs: Option<&Path>, writable: bool, terminal: bool) -> String {
    if writable {
        return docs_rule(folder, project_docs, terminal);
    }
    let own = format!(
        "This chat's docs (markdown and HTML files) are in {}. Read them when the user mentions them. Don't write to them.",
        folder.display()
    );
    match project_docs {
        Some(docs) => format!("{own} The project's saved docs are in {}.", docs.display()),
        None => own,
    }
}

/// Where docs go: markdown files in the chat's folder, which the side panel
/// shows as tabs (`trackDocument` in the window; read from disk for this
/// folder, so any agent's edits show). An HTML file there is a doc too, shown
/// as the live page it makes. Told to every agent that can write.
/// A doc saved to the project goes to the project's docs folder in the app's
/// home folder, never into the repo unless the user asks for exactly that.
/// In a terminal there are no tabs: the agent names the file's path instead.
fn docs_rule(folder: &Path, project_docs: Option<&Path>, terminal: bool) -> String {
    let saving = match project_docs {
        Some(docs) => format!(
            "When the user asks to save a doc to the project, write it into the project's docs folder, {}, \
delete the old file, and keep editing the new one. That folder is outside the repo and shared by every \
chat of this project, so look there when the user mentions a doc that isn't in this chat. Put a doc into \
the repo itself only when the user asks for that in so many words.",
            docs.display()
        ),
        None => "When the user asks to save a doc to the project, write it into the project's docs/ folder \
(or wherever the project clearly keeps docs), delete the old file, and keep editing the new one."
            .to_string(),
    };
    if terminal {
        return format!(
            "The folder {} is this chat's own and sits outside the project. When you write something \
for the user to read or keep (notes, a write-up, a summary, a draft, a report, a doc), write it there as \
a new markdown file named for what it holds (say, project-notes.md) instead of in the chat. Start every \
doc with a `# Title` line. The user reads this chat in a terminal, where nothing opens by itself: reply \
with one short line, then the file's full path on a line of its own. For something best shown as a \
rendered page (a UI prototype, a mockup, an interactive demo), write one self-contained .html file there \
instead, with a `<title>`, and give its path the same way. The user can edit any doc at any time, so \
read a doc again before you change it, and change only what they asked for. Here \"docs\" and \"the \
docs\" mean these files, never an online docs service, so \"put it in the docs\" means write it here. \
Answers, discussion and status updates stay in the chat. Change a doc later with your edit tool, not \
shell commands. These files need no worktree. {saving}",
            folder.display()
        );
    }
    format!(
        "The folder {} is this chat's own and sits outside the project. When you write something \
for the user to read or keep (notes, a write-up, a summary, a draft, a report, a doc), write it there as \
a new markdown file named for what it holds (say, project-notes.md) instead of in the chat. Start every \
doc with a `# Title` line: the app shows that heading as the doc's name, and the file name is only a \
fallback. It opens by itself as a tab \
in the app's docs panel. For something best shown as a rendered page (a UI prototype, a mockup, an \
interactive demo), write one self-contained .html file there instead, with a `<title>`: its tab shows \
it as a live page, with its styles applied and its scripts running. Reply with one short line that links the file by its full path, written as \
[name](<full path>) so spaces work; clicking it shows the tab. The user can also start docs there \
themselves and edit any doc at any time, so read a doc again before you change it, and change only what \
they asked for. When they say \"my notes\" or \"put this in my notes\", they mean the doc the side panel \
is showing (the app tells you which); if none is showing, write a new doc. In this app \"docs\", \"the docs\" and \"the docs panel\" mean these tabs, never an online docs \
service, so \"put it in the docs\" means write it here. Answers, discussion and status updates stay in \
the chat. Change a doc later with your edit tool, not shell commands. These files need no worktree. \
{saving}",
        folder.display()
    )
}

/// A running tool call's result: MCP content items, or an error message.
pub type ToolFuture = Pin<Box<dyn Future<Output = Result<Vec<Value>, String>> + Send>>;

/// Tools the app offers the agent, served by the app itself. Agent-agnostic:
/// the adapter decides how the agent reaches them.
#[derive(Clone)]
pub struct AppTools {
    /// The name the agent knows the group by.
    pub server: &'static str,
    /// A line added to the agent's instructions about when to use them.
    pub instruction: String,
    /// MCP tool definitions.
    pub list: Value,
    /// Runs a call: tool name and arguments.
    pub call: Arc<dyn Fn(String, Value) -> ToolFuture + Send + Sync>,
}

/// Answers one MCP JSON-RPC message for the app's own tools. None for a
/// notification, which gets no reply. Shared by every adapter: Claude Code
/// passes these over its control channel, ACP agents over HTTP.
pub async fn answer_mcp(tools: &AppTools, message: &Value) -> Option<Value> {
    let method = message["method"].as_str().unwrap_or_default();
    if message.get("id").is_none() || method.starts_with("notifications/") {
        return None;
    }
    let result = match method {
        "initialize" => Ok(serde_json::json!({
            "protocolVersion": message["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": tools.server, "version": env!("CARGO_PKG_VERSION") },
        })),
        "ping" => Ok(serde_json::json!({})),
        "tools/list" => Ok(serde_json::json!({ "tools": tools.list })),
        "tools/call" => {
            let name = message["params"]["name"].as_str().unwrap_or_default().to_string();
            let args = message["params"]["arguments"].clone();
            Ok(match (tools.call)(name, args).await {
                Ok(content) => serde_json::json!({ "content": content }),
                Err(error) => serde_json::json!({ "content": [{ "type": "text", "text": error }], "isError": true }),
            })
        }
        method => Err(serde_json::json!({ "code": -32601, "message": format!("Method not found: {method}") })),
    };
    let mut response = serde_json::json!({ "jsonrpc": "2.0", "id": message["id"] });
    match result {
        Ok(result) => response["result"] = result,
        Err(error) => response["error"] = error,
    }
    Some(response)
}

/// How a side chat starts.
#[derive(Clone, Debug, Default)]
pub struct SideOptions {
    /// The main chat's agent session ID, for an agent that copies it itself
    /// (`SideCopy::Fork`) on the side chat's first start. None when the main
    /// chat hasn't started one yet, or the app copied it already.
    pub fork_from: Option<String>,
    /// The side chat's first start (not a resume after an idle close): an
    /// agent that hears its instructions only with a new conversation's first
    /// message (Cursor) is told them now, though it loads a copy.
    pub first: bool,
}

/// How a side chat gets its copy of a chat's session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SideCopy {
    /// The agent copies it when it starts (`SideOptions::fork_from`).
    Fork,
    /// The app copies the saved session first (`copy_session`), then the
    /// side chat resumes the copy.
    Files,
    /// No copy: the side chat starts fresh and reads the chat with the app's
    /// earlier-chats tool.
    None,
}

/// Added to a side chat's instructions, for every agent.
pub const SIDE_INSTRUCTION: &str = "This is a side conversation about the chat above. The user asks \
quick questions here while the main chat carries on. You can read and search files but not change \
anything or run commands. Answer briefly.";

/// Whether an agent's session ID is plain enough to name a file by: letters,
/// digits and dashes only, so it can never reach outside a folder.
pub fn plain_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Copies a SQLite database whole, including what is still in its write-ahead
/// log, even while its owner has it open. `to` must not exist yet.
pub(crate) fn copy_database(from: &Path, to: &Path) -> Result<(), String> {
    let db = rusqlite::Connection::open_with_flags(from, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("Couldn't open {}: {e}", from.display()))?;
    db.execute("VACUUM INTO ?1", [to.to_string_lossy()])
        .map_err(|e| format!("Couldn't copy {}: {e}", from.display()))?;
    Ok(())
}

/// Copies a folder and everything in it. `to` must not exist yet.
pub(crate) fn copy_folder(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_folder(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// An image to send with a message.
pub struct ImagePayload {
    /// "image/png", "image/jpeg", "image/gif" or "image/webp".
    pub media_type: String,
    /// The image's bytes, base64-encoded.
    pub data_b64: String,
}

/// A live agent process. Every method only queues a message, so none of them block.
pub trait RunningAgent: Send + Sync {
    /// `id` names the message; `MessageSeen` carries it back when the agent takes the message in.
    fn send_user_message(&self, text: &str, images: &[ImagePayload], id: &str) -> Result<(), String>;
    /// `message` goes with a denial. `answers` goes with a question: each
    /// question's text mapped to the chosen answer. `plan` goes with an
    /// approved plan the user edited: the agent works from that text instead.
    fn answer_approval(
        &self,
        request_id: &str,
        decision: Decision,
        message: Option<String>,
        answers: Option<BTreeMap<String, String>>,
        plan: Option<String>,
    ) -> Result<(), String>;
    /// The requests still waiting for the user's answer, by request ID.
    fn open_requests(&self) -> Vec<String>;
    /// Those of them that are plans waiting for the user's answer.
    fn open_plans(&self) -> Vec<String> {
        Vec::new()
    }
    /// Take back a message sent mid-turn that the agent hasn't read yet. The
    /// answer comes as `MessageWithdrawn`.
    fn withdraw_message(&self, id: &str) -> Result<(), String>;
    /// Stop the current turn. The chat stays usable.
    fn interrupt(&self) -> Result<(), String>;
    fn set_mode(&self, mode: &str) -> Result<(), String>;
    /// Switch model for the turns that follow. "default" goes back to the agent's default.
    fn set_model(&self, model: &str) -> Result<(), String>;
    /// Switch effort level for the turns that follow.
    fn set_effort(&self, effort: &str) -> Result<(), String>;
    /// Ask the process to finish up and exit on its own.
    fn close(&self);
    /// End the process now. On Mac and Linux it is asked to terminate first, so
    /// it can end its own background commands; it is killed if still running
    /// 5 seconds later. On Windows it is killed at once, along with everything
    /// it started (see `job.rs`).
    fn stop(&self);
}

pub trait AgentAdapter: Send + Sync {
    /// Start the agent. Must be called from inside the async runtime.
    fn spawn(&self, opts: SpawnOptions, sink: EventSink) -> Result<Box<dyn RunningAgent>, String>;

    /// Whether the agent is kept to the folders it was started with: its
    /// commands elsewhere fail, with no question to the user. Such an agent
    /// is started again to reach a doc from another project.
    fn walled_in(&self) -> bool {
        false
    }

    /// The models the agent offers right now, in the order it lists them.
    /// `efforts_for` names the models whose effort levels to read when that
    /// takes a call per model (Cursor); None = all. Blocks for up to a few
    /// seconds; call it off the main thread.
    fn list_models(&self, binary: &Path, efforts_for: Option<&[String]>) -> Result<Vec<ModelInfo>, String>;

    /// The slash commands the agent takes in `folder` (its own, plus skills it
    /// finds there), as it reports them. Blocks for a second or a few; call
    /// it off the main thread. Empty if the agent doesn't say.
    fn list_commands(&self, _binary: &Path, _folder: &Path) -> Result<Vec<CommandInfo>, String> {
        Ok(Vec::new())
    }

    /// A short title for a chat that starts with `first_message`, written by a
    /// small model. Blocks for a few seconds; call it off the main thread.
    fn make_title(&self, binary: &Path, first_message: &str) -> Result<String, String>;

    /// A few words for what a batch of subagents is doing, from the user's
    /// message (may be empty) and each subagent's short task. Blocks like
    /// `make_title`. Agents without a small model to ask keep the default.
    fn name_batch(&self, _binary: &Path, _ask: &str, _agents: &[String]) -> Result<String, String> {
        Err("This agent can't name batches".to_string())
    }

    /// Best-effort login check before linking a provider.
    /// `Some(true)` = signed in, `Some(false)` = signed out (trigger `sign_in`),
    /// `None` = indeterminate (link without forcing browser login).
    fn is_signed_in(&self, _binary: &Path) -> Option<bool> {
        None
    }

    /// Sign the agent in, the way its own login command does (for Claude Code
    /// it opens the browser). Blocks until done; call it off the main thread.
    fn sign_in(&self, binary: &Path) -> Result<(), String>;

    /// Delete what the agent saved for a session, so it can't be resumed or
    /// listed. Used when a side chat ends. Failures are ignored.
    fn forget_session(&self, agent_session_id: &str);

    /// How a side chat gets its copy of a chat (see `SideCopy`).
    fn side_copy(&self) -> SideCopy {
        SideCopy::None
    }

    /// For `SideCopy::Files`: copy the saved session `agent_session_id` under
    /// a new ID, returned. Nothing is left behind when it fails.
    fn copy_session(&self, _agent_session_id: &str) -> Result<String, String> {
        Err("This agent's sessions can't be copied".to_string())
    }

    /// Whether the agent still has a session saved, so it can be resumed.
    /// Used before a side chat resumes its copy. Agents that can't tell say yes.
    fn has_session(&self, _agent_session_id: &str) -> bool {
        true
    }
}
