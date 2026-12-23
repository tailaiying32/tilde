//! Cursor's command-line agent (`agent`, also installed as `cursor-agent`),
//! driven over ACP (`agent acp`; see `acp.rs`). Tested on Cursor CLI
//! 2026.11.13; what it sends is in PLAN.md, "Cursor over ACP".

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::acp::{self, AcpConfig, Compact, Dialect, Intro, Tool};
use super::acp_sync::{self, SmallAsk, SyncRpc, effort_levels, model_option};
use super::claude_code::{BATCH_PROMPT, batch_input};
#[cfg(test)]
use super::acp_sync::parse_commands;
use super::{
    AgentAdapter, EventSink, RunningAgent, SideCopy, SpawnOptions, copy_database, cursor_context, cursor_usage, plain_id,
};
use crate::events::{AgentEvent, CommandInfo, ModelInfo};

pub struct CursorAdapter;

/// How Cursor's ACP differs: its own plan request and field names, and no
/// system prompt (the app's instructions go in the first prompt).
pub static DIALECT: Dialect = Dialect {
    name_tool: name_and_input,
    own_tool,
    is_plan: |_| false,
    clean_output: |text| text,
    build_mode: "agent",
    plan_instruction: PLAN_INSTRUCTION,
    intro: Intro::FirstPrompt,
    session_meta: |_| Value::Null,
    pick_default_model: true,
    forms: false,
    print_commands: &[],
    compact: Compact::Summary,
    trust_folder: Some(trust_folder),
};

/// ACP mode in a folder of the app's own (listing models, naming a batch).
/// Cursor opens a conversation only in a folder the user trusts; these hold
/// nothing, so there is nothing to ask about. Never for a project's folder:
/// that is the user's to trust (see `trust_folder`).
const ACP_IN_OWN_FOLDER: &[&str] = &["--trust", "acp"];
/// How long Cursor may take to start and note that a folder is trusted.
const TRUST_TIMEOUT: Duration = Duration::from_secs(30);

/// Has Cursor remember that the user trusts `folder`, for good and with the
/// folders inside it. It has no call for that, but started with `--trust` it
/// saves it before it answers `initialize`, and a process already running
/// sees it on its next try (tested on CLI 2026.12.15).
fn trust_folder(binary: &Path, folder: &Path) -> Result<(), String> {
    let mut rpc = SyncRpc::start(binary, ACP_IN_OWN_FOLDER, "Cursor", folder)?;
    rpc.initialize(client_meta(), Instant::now() + TRUST_TIMEOUT).map(|_| ())
}

/// The app's own empty folder for jobs that open a conversation and send nothing.
fn own_folder() -> Result<PathBuf, String> {
    let folder = std::env::temp_dir().join("tilde-cursor-models");
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    Ok(folder)
}

/// How a plan reaches the app's approve card: Cursor's own plan request,
/// which only plan mode has. Its SwitchMode tool gets it there (tested on
/// CLI 2026.11.19: asked to plan first, it switched and called createPlan).
const PLAN_INSTRUCTION: &str = "When you present a plan for the user to approve before building, \
present it with CreatePlan, switching to plan mode with SwitchMode first if you are not in it. Don't \
write the plan only in the chat: the app shows a CreatePlan plan with approve buttons and tells you \
when to build.";

/// Asks for plain model ids with names, and each model's effort levels as
/// options of their own, instead of one id per combination.
fn client_meta() -> Value {
    // `subagents`: each subagent runs as its own session, announced on the
    // chat's session (`subagent_spawned`, `subagent_state_update`).
    json!({ "parameterizedModelPicker": true, "subagents": true })
}

/// How long listing the models may take in all (one call per model).
const LIST_TIMEOUT: Duration = Duration::from_secs(90);
/// How long listing the commands may take, from start to Cursor's list.
const COMMANDS_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a batch label may take (about 6 s on Cursor CLI 2026.11.19).
const LABEL_TIMEOUT: Duration = Duration::from_secs(60);
/// How long `agent login` may wait for the user in the browser.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);

impl AgentAdapter for CursorAdapter {
    fn spawn(&self, opts: SpawnOptions, sink: EventSink) -> Result<Box<dyn RunningAgent>, String> {
        let mut opts = opts;
        let side = opts.side.is_some();
        // A side chat answers in Ask mode: no edits, no commands.
        if side {
            opts.mode = Some("ask".to_string());
        }
        let config = AcpConfig {
            label: "Cursor",
            args: vec!["acp".to_string()],
            client_meta: client_meta(),
            dialect: &DIALECT,
            side,
        };
        let sink = if side { sink } else { with_readings(opts.binary.clone(), sink) };
        acp::spawn(opts.binary.clone(), config, opts, sink)
    }

    /// Starts a short-lived process, opens a conversation in an empty folder
    /// (nothing is sent, so nothing is spent) and reads every model, Auto
    /// first. Which ones the menu shows is the user's pick, in Settings. A
    /// model's effort levels only show once it is picked, so each model in
    /// `efforts_for` is picked in turn (about a second each); the model that
    /// was current is put back after, since Cursor starts every new session on
    /// the last one.
    fn list_models(&self, binary: &Path, efforts_for: Option<&[String]>) -> Result<Vec<ModelInfo>, String> {
        let folder = own_folder()?;
        let mut rpc = SyncRpc::start(binary, ACP_IN_OWN_FOLDER, "Cursor", &folder)?;
        let deadline = Instant::now() + LIST_TIMEOUT;
        let session = rpc.open_session(client_meta(), &folder, deadline)?;
        let session_id = session["sessionId"].as_str().ok_or("Cursor started no conversation")?.to_string();
        let model_option = model_option(&session["configOptions"]).ok_or("Cursor listed no models")?;
        let current = model_option["currentValue"].as_str().map(str::to_owned);
        let listed: Vec<(String, String)> = model_option["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|o| {
                let value = o["value"].as_str()?.to_string();
                let name = o["name"].as_str().unwrap_or(&value).to_string();
                Some((value, name))
            })
            .collect();
        let mut listed = listed;
        listed.sort_by_key(|(value, _)| value != "default");

        let mut models = Vec::new();
        for (value, name) in listed {
            let mut info = ModelInfo {
                value: value.clone(),
                name,
                detail: None,
                efforts: Vec::new(),
                default_effort: None,
            };
            if efforts_for.is_some_and(|wanted| !wanted.contains(&value)) {
                models.push(info);
                continue;
            }
            let picked = rpc.call(
                "session/set_config_option",
                json!({ "sessionId": session_id, "configId": "model", "value": value }),
                deadline,
            );
            if let Ok(reply) = picked {
                if let Some((levels, default)) = effort_levels(&reply["configOptions"]) {
                    info.efforts = levels;
                    info.default_effort = default;
                }
            }
            models.push(info);
        }
        if let Some(current) = current {
            let _ = rpc.call(
                "session/set_config_option",
                json!({ "sessionId": session_id, "configId": "model", "value": current }),
                deadline,
            );
        }
        Ok(models)
    }

    /// Cursor sends its commands right after a conversation opens. `/compact`
    /// is the app's doing (see `Compact::Summary`), so it is added here.
    fn list_commands(&self, binary: &Path, folder: &Path) -> Result<Vec<CommandInfo>, String> {
        let mut commands = acp_sync::list_commands(binary, &["acp"], "Cursor", client_meta(), folder, COMMANDS_TIMEOUT)?;
        commands.retain(|c| !acp::SUMMARY_COMMANDS.contains(&c.name.as_str()));
        let [name, aliases @ ..] = acp::SUMMARY_COMMANDS;
        commands.push(CommandInfo {
            name: name.to_string(),
            description: "Summarize the conversation to free up context".to_string(),
            hint: None,
            aliases: aliases.iter().map(|a| a.to_string()).collect(),
            skill: false,
        });
        Ok(commands)
    }

    /// Cursor names each conversation itself (`session_info_update`), which
    /// the chat takes as its title; no model call is needed.
    fn make_title(&self, _binary: &Path, _first_message: &str) -> Result<String, String> {
        Err("Cursor writes its own titles".to_string())
    }

    /// One prompt on Auto in Ask mode. Cursor has no system prompt, so the
    /// instructions lead the prompt.
    fn name_batch(&self, binary: &Path, ask: &str, agents: &[String]) -> Result<String, String> {
        let how = SmallAsk {
            label: "Cursor",
            args: ACP_IN_OWN_FOLDER,
            client_meta: client_meta(),
            model: |_| Some("default".to_string()),
            mode: Some("ask"),
            put_model_back: true,
            timeout: LABEL_TIMEOUT,
        };
        let prompt = format!("{BATCH_PROMPT}\n\n{}", batch_input(ask, agents));
        acp_sync::small_answer(binary, &how, &prompt, |id| self.forget_session(id))
    }

    fn is_signed_in(&self, binary: &Path) -> Option<bool> {
        let folder = own_folder().ok()?;
        let mut rpc = SyncRpc::start(binary, ACP_IN_OWN_FOLDER, "Cursor", &folder).ok()?;
        let deadline = Instant::now() + Duration::from_secs(10);
        match rpc.open_session(client_meta(), &folder, deadline) {
            Ok(session) => {
                if let Some(id) = session["sessionId"].as_str() {
                    drop(rpc);
                    self.forget_session(id);
                }
                Some(true)
            }
            Err(e) => acp_sync::is_auth_error(&e).then_some(false),
        }
    }

    fn sign_in(&self, binary: &Path) -> Result<(), String> {
        acp_sync::sign_in(binary, &["login"], "Cursor", SIGN_IN_TIMEOUT)
    }

    fn forget_session(&self, agent_session_id: &str) {
        if let Some(folder) = sessions_folder().and_then(|f| session_folder(&f, agent_session_id)) {
            let _ = std::fs::remove_dir_all(folder);
        }
    }

    fn has_session(&self, agent_session_id: &str) -> bool {
        sessions_folder()
            .and_then(|f| session_folder(&f, agent_session_id))
            .is_some_and(|folder| folder.is_dir())
    }

    fn side_copy(&self) -> SideCopy {
        SideCopy::Files
    }

    fn copy_session(&self, agent_session_id: &str) -> Result<String, String> {
        let folder = sessions_folder().ok_or("No home folder")?;
        copy_session_in(&folder, agent_session_id)
    }
}

/// How long after a turn Cursor may still be saving it.
const SAVE_WAIT: Duration = Duration::from_millis(500);

/// Adds what Cursor doesn't send over ACP, read when a chat starts and after
/// each turn: how full its context is, and the plan's usage limits.
fn with_readings(binary: PathBuf, sink: EventSink) -> EventSink {
    let session: Arc<Mutex<Option<String>>> = Arc::default();
    let shown: Arc<Mutex<Option<AgentEvent>>> = Arc::default();
    Arc::new(move |event| {
        let read = match &event {
            AgentEvent::SessionStarted { agent_session_id, .. } => {
                *session.lock().unwrap() = Some(agent_session_id.clone());
                true
            }
            AgentEvent::TurnEnded { .. } => true,
            _ => false,
        };
        sink(event);
        if !read {
            return;
        }
        cursor_usage::read_soon(&binary, &sink);
        let (session, shown, sink) = (session.clone(), shown.clone(), sink.clone());
        std::thread::spawn(move || {
            std::thread::sleep(SAVE_WAIT);
            let id = session.lock().unwrap().clone();
            let store = id.and_then(|id| Some(session_folder(&sessions_folder()?, &id)?.join("store.db")));
            let Some(reading) = store.and_then(|store| cursor_context::read(&store)) else { return };
            let before = shown.lock().unwrap().replace(reading.clone());
            if before.as_ref() != Some(&reading) {
                sink(reading);
            }
        });
    })
}

/// Where Cursor keeps the sessions its ACP server makes: a folder each,
/// `<config>/acp-sessions/<id>/`, holding `store.db` (the conversation) and
/// `meta.json` (its folder and title). `CURSOR_CONFIG_DIR` replaces
/// `~/.cursor`. Not documented; seen on Cursor CLI 2026.11.19.
fn sessions_folder() -> Option<PathBuf> {
    let config = std::env::var_os("CURSOR_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| crate::home::user_home().map(|home| home.join(".cursor")))?;
    Some(config.join("acp-sessions"))
}

/// A session's folder, for a plain ID only.
fn session_folder(sessions: &Path, id: &str) -> Option<PathBuf> {
    plain_id(id).then(|| sessions.join(id))
}

/// Copies a session's folder under a new ID: the database whole (with what
/// is still in its log, while the chat may be writing it), every other file
/// as is. Nothing inside names the session, so the copy loads as itself
/// (tested: the copy remembers the chat, and neither sees the other's
/// messages after).
fn copy_session_in(sessions: &Path, id: &str) -> Result<String, String> {
    let from = session_folder(sessions, id).ok_or("Not a session ID")?;
    if !from.join("store.db").is_file() {
        return Err(format!("Cursor has no saved session {id}"));
    }
    let new = uuid::Uuid::new_v4().to_string();
    let to = sessions.join(&new);
    let copied = (|| {
        std::fs::create_dir(&to).map_err(|e| e.to_string())?;
        copy_database(&from.join("store.db"), &to.join("store.db"))?;
        for entry in std::fs::read_dir(&from).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("store.db") || !entry.file_type().map_err(|e| e.to_string())?.is_file() {
                continue;
            }
            std::fs::copy(entry.path(), to.join(&name)).map_err(|e| e.to_string())?;
        }
        Ok::<(), String>(())
    })();
    match copied {
        Ok(()) => Ok(new),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&to);
            Err(e)
        }
    }
}

/// Whether a tool call is one of the app's own tools.
fn own_tool(tool: &Tool, own: &[String]) -> bool {
    let provider = tool.raw_input["providerIdentifier"].as_str();
    own.iter()
        .any(|server| provider == Some(server.as_str()) || tool.title.starts_with(&format!("{server}-")))
}

/// The app's name for a tool call and its input, in the shape the window
/// words Claude Code's tools in (`tools.ts`): "Bash" with `command`, "Read"
/// with `file_path`, and so on. Cursor's raw inputs were read live.
pub(crate) fn name_and_input(tool: &Tool, _own: &[String]) -> (String, Value) {
    let raw = &tool.raw_input;
    let path = raw["path"].as_str().unwrap_or_default();
    let named = |name: &str, input: Value| (name.to_string(), input);
    if let Some(provider) = raw["providerIdentifier"].as_str() {
        let tool_name = raw["toolName"].as_str().unwrap_or_default();
        return named(&format!("mcp__{provider}__{tool_name}"), raw["args"].clone());
    }
    match raw["_toolName"].as_str() {
        Some("createPlan") => return named("ExitPlanMode", json!({ "plan": raw["plan"] })),
        Some("todoWrite") | Some("updateTodos") => return named("TodoWrite", raw.clone()),
        // A subagent, worded and followed like Claude Code's.
        Some("task") => {
            return named(
                "Agent",
                json!({ "description": raw["description"], "prompt": raw["prompt"] }),
            );
        }
        _ => {}
    }
    match tool.kind.as_str() {
        "execute" => named("Bash", json!({ "command": raw["command"] })),
        "read" => named("Read", json!({ "file_path": path })),
        "edit" => named("Edit", json!({ "file_path": path })),
        "delete" => named("Delete", json!({ "file_path": path })),
        "move" => named("Move", json!({ "file_path": path })),
        "search" if tool.title.starts_with("Find") => {
            named("Glob", json!({ "pattern": raw["pattern"], "path": raw["path"] }))
        }
        "search" => named("Grep", json!({ "pattern": raw["pattern"], "path": raw["path"] })),
        "fetch" => {
            if raw["url"].is_string() {
                named("WebFetch", json!({ "url": raw["url"] }))
            } else {
                named("WebSearch", json!({ "query": raw["query"].as_str().unwrap_or(&tool.title) }))
            }
        }
        _ => {
            let title = tool.title.trim();
            named(if title.is_empty() { "a tool" } else { title }, raw.clone())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_levels_come_from_the_thought_level_option() {
        let options = json!([
            { "id": "model", "category": "model", "currentValue": "gpt-5.5", "options": [] },
            { "id": "reasoning", "category": "thought_level", "currentValue": "medium",
              "options": [{ "value": "low" }, { "value": "medium" }, { "value": "high" }] },
            { "id": "fast", "category": "model_config", "currentValue": "false", "options": [] },
        ]);
        assert_eq!(
            effort_levels(&options),
            Some((vec!["low".into(), "medium".into(), "high".into()], Some("medium".into())))
        );
        assert_eq!(effort_levels(&json!([])), None);
    }

    #[test]
    fn commands_come_from_the_update() {
        let update = json!({ "sessionUpdate": "available_commands_update", "availableCommands": [
            { "name": "autopilot", "description": "Keep a PR merge-ready. (builtin skill)" },
            { "name": "shell", "description": "Runs the rest as a shell command.", "input": { "hint": "command" } },
            { "description": "No name, so skipped" },
        ]});
        assert_eq!(
            parse_commands(&update),
            vec![
                CommandInfo {
                    name: "autopilot".into(),
                    description: "Keep a PR merge-ready. (builtin skill)".into(),
                    hint: None,
                    aliases: vec![],
                    skill: false,
                },
                CommandInfo {
                    name: "shell".into(),
                    description: "Runs the rest as a shell command.".into(),
                    hint: Some("command".into()),
                    aliases: vec![],
                    skill: false,
                },
            ]
        );
    }

    /// The models and the sign-in check, from the installed Cursor:
    /// `cargo test live_cursor_lists_models -- --ignored --nocapture`. Spends nothing.
    #[test]
    #[ignore]
    fn live_cursor_lists_models() {
        let binary = crate::locate::find_cursor().expect("Cursor's CLI is installed");
        let models = CursorAdapter.list_models(&binary, Some(&[])).unwrap();
        eprintln!("{} models, first {:?}", models.len(), models.first());
        assert!(models.len() > 1);
        assert_eq!(CursorAdapter.is_signed_in(&binary), Some(true));
    }

    /// A folder Cursor hasn't seen is refused, then trusted, then taken by the
    /// same process: `cargo test live_cursor_trust -- --ignored`. Spends nothing.
    #[test]
    #[ignore]
    fn live_cursor_trusts_a_folder_once_told() {
        let binary = crate::locate::find_cursor().expect("Cursor's CLI is installed");
        let folder = std::env::temp_dir().join(format!("tilde-live-trust-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut rpc = SyncRpc::start(&binary, &["acp"], "Cursor", &folder).unwrap();
        let refused = rpc.open_session(client_meta(), &folder, deadline).unwrap_err();
        assert!(refused.contains(acp::TRUST_REQUIRED), "{refused}");
        trust_folder(&binary, &folder).unwrap();
        let new = rpc.call("session/new", json!({ "cwd": folder.to_string_lossy(), "mcpServers": [] }), deadline).unwrap();
        CursorAdapter.forget_session(new["sessionId"].as_str().unwrap());
        drop(rpc);
        let _ = std::fs::remove_dir_all(folder);
    }

    /// A real chat, compacted: `cargo test live_compact -- --ignored --nocapture`.
    /// Spends a few short messages.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn live_compact() {
        let folder = std::env::temp_dir().join(format!("tilde-live-compact-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let sink: EventSink = Arc::new(move |e| drop(tx.send(e)));
        let opts = SpawnOptions {
            binary: crate::home::user_home().unwrap().join(".local/bin/cursor-agent"),
            project_path: folder.clone(),
            resume_id: None,
            mode: None,
            model: None,
            effort: None,
            side: None,
            tools: Vec::new(),
            chat_folder: None,
            project_docs: None,
            lent_docs: Vec::new(),
            memory: None,
            preferences: None,
            env: Vec::new(),
            retell: false,
            terminal: false,
        };
        let agent = CursorAdapter.spawn(opts, sink).unwrap();
        let mut sessions = Vec::new();
        for (n, text) in ["The secret word is PELICAN. Reply with only ok.", "/compact", "What is the secret word?"].iter().enumerate() {
            agent.send_user_message(text, &[], &format!("m{n}")).unwrap();
            println!("> {text}");
            // Until the reading that follows the turn.
            let mut ended = false;
            let mut said = String::new();
            loop {
                let event = tokio::time::timeout(Duration::from_secs(120), rx.recv()).await.unwrap().unwrap();
                match &event {
                    AgentEvent::TextDelta { text, .. } => said.push_str(text),
                    AgentEvent::TurnEnded { .. } => ended = true,
                    AgentEvent::SessionStarted { agent_session_id, .. } => sessions.push(agent_session_id.clone()),
                    _ => {}
                }
                if !matches!(event, AgentEvent::TextDelta { .. }) {
                    println!("  {event:?}");
                }
                if ended && matches!(event, AgentEvent::ContextUsage { .. }) {
                    break;
                }
            }
            println!("  said: {said}");
            match n {
                1 => assert!(said.is_empty() && sessions.len() == 2, "{said} {sessions:?}"),
                2 => assert!(said.contains("PELICAN"), "{said}"),
                _ => {}
            }
        }
        agent.stop();
        for id in sessions {
            CursorAdapter.forget_session(&id);
        }
        let _ = std::fs::remove_dir_all(folder);
    }

    /// A chat in a folder Cursor hasn't seen asks once, starts on a yes, and the
    /// next one there doesn't ask: `cargo test live_cursor_chat -- --ignored`.
    /// Sends no message, so it spends nothing.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn live_cursor_chat_asks_for_trust_once() {
        let binary = crate::locate::find_cursor().expect("Cursor's CLI is installed");
        let folder = std::env::temp_dir().join(format!("tilde-live-trust-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        for asks_expected in [1, 0] {
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            let sink: EventSink = Arc::new(move |e| drop(tx.send(e)));
            let opts = SpawnOptions {
                binary: binary.clone(),
                project_path: folder.clone(),
                resume_id: None,
                mode: None,
                model: None,
                effort: None,
                side: None,
                tools: Vec::new(),
                chat_folder: None,
                project_docs: None,
                lent_docs: Vec::new(),
                memory: None,
                preferences: None,
                env: Vec::new(),
                retell: false,
                terminal: false,
            };
            let agent = CursorAdapter.spawn(opts, sink).unwrap();
            let mut asks = 0;
            let id = loop {
                match tokio::time::timeout(Duration::from_secs(60), rx.recv()).await.unwrap().unwrap() {
                    AgentEvent::ApprovalRequest { request_id, input, .. } => {
                        asks += 1;
                        let q = &input["questions"][0];
                        let text = |v: &Value| v.as_str().unwrap().to_string();
                        let answers = [(text(&q["question"]), text(&q["options"][0]["label"]))].into();
                        agent.answer_approval(&request_id, crate::events::Decision::Allow, None, Some(answers), None).unwrap();
                    }
                    AgentEvent::SessionStarted { agent_session_id, .. } => break agent_session_id,
                    AgentEvent::Error { message } => panic!("{message}"),
                    _ => {}
                }
            };
            agent.stop();
            CursorAdapter.forget_session(&id);
            assert_eq!(asks, asks_expected);
        }
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn a_session_is_copied_whole_under_a_new_id_and_a_bad_id_is_refused() {
        let sessions = std::env::temp_dir().join(format!("tilde-cursor-copy-{}", uuid::Uuid::new_v4()));
        let from = sessions.join("s-1");
        std::fs::create_dir_all(&from).unwrap();
        let db = rusqlite::Connection::open(from.join("store.db")).unwrap();
        db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE blobs (id TEXT, data TEXT); INSERT INTO blobs VALUES ('a', 'PELICAN');")
            .unwrap();
        std::fs::write(from.join("meta.json"), r#"{"title":"t"}"#).unwrap();

        // Copied while the database is still open, its rows still in the log.
        let new = copy_session_in(&sessions, "s-1").unwrap();
        drop(db);
        let copy = sessions.join(&new);
        let word: String = rusqlite::Connection::open(copy.join("store.db"))
            .unwrap()
            .query_row("SELECT data FROM blobs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(word, "PELICAN");
        assert_eq!(std::fs::read_to_string(copy.join("meta.json")).unwrap(), r#"{"title":"t"}"#);

        for bad in ["../s-1", "s-1/..", "", "missing"] {
            assert!(copy_session_in(&sessions, bad).is_err(), "{bad}");
        }
        // Nothing half-made left behind.
        assert_eq!(std::fs::read_dir(&sessions).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(sessions);
    }
}
