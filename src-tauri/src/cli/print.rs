//! The runs that print and leave: `tilde list`, and `tilde -p`, which sends
//! one message and prints the reply for a script (or a person) to read. No
//! raw mode and no drawing: the reply goes to standard output as the agent
//! wrote it, and what the agent did goes to standard error, one line a step.

use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc;

use super::agents::Picks;
use super::core::{self, Core};
use super::text::clean;
use super::view::OWN_QUESTION;
use super::{Start, tools};
use crate::chats::{age, short_id};
use crate::events::{AgentEvent, ApprovalKind, Block, Decision, Envelope, SessionState};
use crate::sessions::SessionManager;
use crate::store::{ProjectRow, Store, now_ms};
use crate::{agent, chat_lock};

/// What the agent is told when it asks to do something nobody can allow.
const NOBODY_TO_ALLOW: &str = "This run is not interactive, so nobody can approve this. Go on without it if you can, and say what you left undone.";
/// What the agent is told when it asks the user something.
const NOBODY_TO_ANSWER: &str = "This run is not interactive, so nobody can answer. Use your best judgment.";
/// What the agent is told when its plan waits for approval.
const NOBODY_TO_APPROVE: &str = "This run is not interactive, so nobody can approve the plan. The user has it now: end your turn here.";
/// How long a stopped turn gets to end by itself.
const STOP_WAIT: Duration = Duration::from_secs(3);
/// The exit code of a run the user stopped, as shells count it.
const STOPPED: i32 = 130;

/// `tilde list`: the chats of this folder's project, or of every project.
pub fn list(all: bool) -> i32 {
    let listed = || -> Result<Vec<String>, String> {
        let store = Store::open(&core::data_dir()?)?;
        let folder = std::env::current_dir().map_err(|e| format!("can't tell which folder this is: {e}"))?;
        let project = core::project_for(&store, &folder);
        Ok(chat_list(&store.sidebar()?, (!all).then_some(project.as_path()), now_ms()))
    };
    match listed() {
        Ok(lines) => {
            let mut out = io::stdout().lock();
            for line in lines {
                // A closed pipe (`tilde list | head`) is no error.
                if writeln!(out, "{line}").is_err() {
                    break;
                }
            }
            0
        }
        Err(e) => {
            eprintln!("tilde: {e}");
            1
        }
    }
}

/// The chats as listed, newest first: the start of each ID (what `tilde
/// resume` takes), how long ago it was used, its agent and its title. With
/// `only`, that project's chats; else every project's, under its folder.
fn chat_list(projects: &[ProjectRow], only: Option<&Path>, now: i64) -> Vec<String> {
    let rows = |project: &ProjectRow, indent: &str| -> Vec<String> {
        let ages: Vec<String> = project.sessions.iter().map(|chat| age(now, chat.last_used_at)).collect();
        let agents: Vec<&str> = project.sessions.iter().map(|chat| agent_name(&chat.agent)).collect();
        let (age_width, agent_width) = (ages.iter().map(String::len).max().unwrap_or(0), agents.iter().map(|a| a.len()).max().unwrap_or(0));
        project
            .sessions
            .iter()
            .zip(ages.iter().zip(&agents))
            .map(|(chat, (age, agent))| format!("{indent}{}  {age:<age_width$}  {agent:<agent_width$}  {}", short_id(&chat.id), clean(&chat.title)))
            .collect()
    };
    match only {
        Some(folder) => match projects.iter().find(|project| Path::new(&project.path) == folder).filter(|project| !project.sessions.is_empty()) {
            Some(project) => rows(project, ""),
            None => vec!["No chats in this folder's project yet. `tilde list --all` lists every project's.".to_string()],
        },
        None => {
            let mut out = Vec::new();
            for project in projects.iter().filter(|project| !project.sessions.is_empty()) {
                if !out.is_empty() {
                    out.push(String::new());
                }
                out.push(core::shown_path(Path::new(&project.path)));
                out.extend(rows(project, "  "));
            }
            if out.is_empty() {
                out.push("No chats yet.".to_string());
            }
            out
        }
    }
}

fn agent_name(agent: &str) -> &str {
    if agent::ALL.contains(&agent) { agent::label(agent) } else { agent }
}

/// `tilde -p`: sends the message, prints what comes of it, and returns the
/// exit code: 0 when the turn went well, 1 when it didn't, 130 when stopped.
pub async fn run(start: Start) -> i32 {
    let Some(message) = start.message.clone().filter(|m| !m.trim().is_empty()).or_else(piped) else {
        eprintln!("tilde: -p needs a message, as words or through a pipe.\nTry `tilde --help`.");
        return 2;
    };
    let core = match tauri::async_runtime::spawn_blocking(Core::start).await {
        Ok(Ok(core)) => core,
        Ok(Err(e)) => return failed(&e),
        Err(e) => return failed(&format!("couldn't start: {e}")),
    };
    let folder = match std::env::current_dir() {
        Ok(folder) => folder,
        Err(e) => return failed(&format!("can't tell which folder this is: {e}")),
    };
    let project = core::project_for(&core.store, &folder);
    let chat = match core::chat_for(&core.store, &project, &start.which) {
        Ok(chat) => chat,
        Err(e) => return failed(&e),
    };
    let (chat_id, project, picks) = match &chat {
        Some(chat) => (chat.id.clone(), PathBuf::from(&chat.project_path), Picks::for_chat(&core.store, chat, &core.connected, &start.asked)),
        None => (uuid::Uuid::new_v4().to_string(), project, Picks::for_new(&core.store, &core.connected, &start.asked)),
    };
    let picks = match picks {
        Ok(picks) => picks,
        Err(e) => return failed(&e),
    };
    // Said here, before the agents are looked up again inside the send.
    if let Some(holder) = core.sessions.held_elsewhere(&chat_id) {
        return failed(&chat_lock::busy_message(&holder));
    }

    let Core { sessions, mut events, .. } = core;
    let message_id = uuid::Uuid::new_v4().to_string();
    let sent = sessions
        .send_message(&chat_id, &picks.agent, project, Some(picks.mode), Some(picks.model), Some(picks.effort), &message, &[], &message_id, &[])
        .await;
    let code = match sent {
        Ok(()) => follow(&sessions, &mut events, &chat_id).await,
        Err(e) => failed(&e),
    };
    let _ = tauri::async_runtime::spawn_blocking(move || sessions.shutdown(crate::QUIT_WAIT)).await;
    code
}

fn failed(why: &str) -> i32 {
    eprintln!("tilde: {why}");
    1
}

/// The message as piped in (`git diff | tilde -p`), if anything was.
fn piped() -> Option<String> {
    if io::stdin().is_terminal() {
        return None;
    }
    let mut text = String::new();
    io::stdin().read_to_string(&mut text).ok()?;
    (!text.trim().is_empty()).then_some(text)
}

/// Prints the chat's events until the turn is over. Ctrl+C stops the turn.
async fn follow(sessions: &SessionManager, events: &mut mpsc::UnboundedReceiver<Envelope>, chat_id: &str) -> i32 {
    let mut printer = Printer::new(io::stdout(), io::stderr());
    // Set once the user pressed Ctrl+C: when to stop waiting for the turn to end.
    let mut stop_by: Option<tokio::time::Instant> = None;
    loop {
        let waited_out = async {
            match stop_by {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            envelope = events.recv() => {
                let Some(envelope) = envelope else { return 1 };
                if envelope.session_id != chat_id {
                    continue;
                }
                match printer.take(&envelope.event) {
                    Next::Go => {}
                    Next::Deny { request_id, message } => {
                        let _ = sessions.answer_approval(chat_id, &request_id, Decision::Deny, Some(message.to_string()), None, None);
                    }
                    Next::StayHere { request_id } => {
                        let (sessions, chat) = (sessions.clone(), chat_id.to_string());
                        tauri::async_runtime::spawn(async move {
                            let _ = sessions.choose_worktree(&chat, &request_id, "here").await;
                        });
                    }
                    Next::End { ok } => return if stop_by.is_some() { STOPPED } else if ok { 0 } else { 1 },
                }
            }
            _ = tokio::signal::ctrl_c() => {
                // The agent's program got the same signal from the terminal
                // and may be gone already; a second press doesn't wait for it.
                if stop_by.is_some() || sessions.interrupt(chat_id).is_err() {
                    return STOPPED;
                }
                stop_by = Some(tokio::time::Instant::now() + STOP_WAIT);
            }
            _ = waited_out => return STOPPED,
        }
    }
}

/// What the run does next, after an event.
#[derive(Debug, PartialEq)]
enum Next {
    Go,
    /// The agent asked for something only a person can give: say no, with why.
    Deny { request_id: String, message: &'static str },
    /// The worktree question, from a chat begun in the window: work here.
    StayHere { request_id: String },
    /// The turn is over.
    End { ok: bool },
}

/// Writes a turn as it happens: the reply's text to `out`, a line for each
/// thing the agent did to `err`.
struct Printer<O: Write, E: Write> {
    out: O,
    err: E,
    /// Text blocks streaming in, as (message, block, bytes written).
    streams: Vec<(String, u64, usize)>,
    /// Tool calls whose results aren't in, as (ID, name, input).
    calls: Vec<(String, String, Value)>,
    /// Tool calls that were refused: said once, when they were.
    refused: Vec<String>,
    /// Text was written: the next block starts after a blank line.
    wrote: bool,
    /// The agent got going: its process ending now ends the run.
    started: bool,
}

impl<O: Write, E: Write> Printer<O, E> {
    fn new(out: O, err: E) -> Self {
        Printer {
            out,
            err,
            streams: Vec::new(),
            calls: Vec::new(),
            refused: Vec::new(),
            wrote: false,
            started: false,
        }
    }

    fn take(&mut self, event: &AgentEvent) -> Next {
        match event {
            AgentEvent::TextDelta { message_id, block_index, text } => {
                let at = match self.streams.iter().position(|(m, b, _)| m == message_id && b == block_index) {
                    Some(at) => at,
                    None => {
                        self.gap();
                        self.streams.push((message_id.clone(), *block_index, 0));
                        self.streams.len() - 1
                    }
                };
                self.streams[at].2 += text.len();
                self.say(text);
            }
            AgentEvent::AssistantBlock { parent_tool_id: Some(_), .. } => {} // a subagent's step
            AgentEvent::AssistantBlock { message_id, block, .. } => match block {
                Block::Text { text } => {
                    // The finished block is the final truth; what streamed in is its start.
                    let written = match self.streams.iter().position(|(m, _, _)| m == message_id) {
                        Some(at) => self.streams.remove(at).2,
                        None if text.trim().is_empty() => return Next::Go,
                        None => {
                            self.gap();
                            0
                        }
                    };
                    let rest = text.get(written..).unwrap_or_default();
                    let end = if text.ends_with('\n') { "" } else { "\n" };
                    self.say(&format!("{rest}{end}"));
                }
                Block::ToolCall { tool_id, name, input } => {
                    let name = tools::current_tool_name(name);
                    if !OWN_QUESTION.contains(&name.as_str()) {
                        self.calls.push((tool_id.clone(), name, input.clone()));
                    }
                }
                Block::Thinking { .. } => {}
            },
            AgentEvent::ToolInput { parent_tool_id: None, tool_id, name, input } => {
                if let Some(call) = self.calls.iter_mut().find(|(id, _, _)| id == tool_id) {
                    call.1 = tools::current_tool_name(name);
                    call.2 = input.clone();
                }
            }
            AgentEvent::ToolResult { parent_tool_id: None, tool_id, is_error, .. } => {
                if let Some(at) = self.calls.iter().position(|(id, _, _)| id == tool_id) {
                    let (id, name, input) = self.calls.remove(at);
                    // A call that was refused never ran: that was said already.
                    if !self.refused.contains(&id) {
                        let how = if *is_error { " (failed)" } else { "" };
                        self.note(&format!("{}{how}", tools::past(&name, &input)));
                    }
                }
            }

            AgentEvent::ApprovalRequest {
                request_id,
                approval,
                tool_name,
                title,
                input,
                tool_id,
                ..
            } => {
                let message = match approval {
                    ApprovalKind::Tool => {
                        // "Write p.txt", or the request's own words when the call names nothing.
                        let (tool, target) = tools::title(&tools::current_tool_name(tool_name), input, "");
                        let what = if target.is_empty() { title.clone() } else { format!("{tool} {target}") };
                        self.note(&format!("refused, with nobody to ask: {what}. Pick a mode that allows it with --mode."));
                        self.refused.extend(tool_id.clone());
                        NOBODY_TO_ALLOW
                    }
                    ApprovalKind::Question => {
                        self.note("the agent had a question, with nobody to ask");
                        NOBODY_TO_ANSWER
                    }
                    ApprovalKind::Plan => {
                        // The plan is what the run was for: it is the reply.
                        let (plan, _) = tools::plan_of(input);
                        if !plan.trim().is_empty() {
                            self.gap();
                            self.say(&format!("{}\n", plan.trim_end()));
                        }
                        NOBODY_TO_APPROVE
                    }
                };
                return Next::Deny {
                    request_id: request_id.clone(),
                    message,
                };
            }
            AgentEvent::WorktreeAsk { request_id, .. } => {
                return Next::StayHere {
                    request_id: request_id.clone(),
                };
            }

            AgentEvent::Error { message } => self.note(&format!("error: {message}")),
            AgentEvent::SignInNeeded { message } => {
                self.note(&format!("error: {message}"));
                self.note("Sign in from the Tilde app, or run `tilde` and type /login.");
                return Next::End { ok: false };
            }
            AgentEvent::Status { state } => match state {
                SessionState::Starting | SessionState::Working | SessionState::WaitingApproval => self.started = true,
                // The agent's program ended mid-turn without saying how it went.
                SessionState::Exited if self.started => return Next::End { ok: false },
                _ => {}
            },
            AgentEvent::TurnEnded { ok, .. } => return Next::End { ok: *ok },
            _ => {}
        }
        Next::Go
    }

    /// A blank line between one block of text and the next.
    fn gap(&mut self) {
        if self.wrote {
            self.say("\n");
        }
    }

    /// The reply's own text, as the agent wrote it. A closed pipe ends
    /// nothing: the turn still runs to its end.
    fn say(&mut self, text: &str) {
        let _ = self.out.write_all(text.as_bytes());
        let _ = self.out.flush();
        self.wrote = true;
    }

    /// One line about what the agent did.
    fn note(&mut self, text: &str) {
        let _ = writeln!(self.err, "· {}", clean(text.lines().next().unwrap_or_default()));
        let _ = self.err.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::SessionRow;
    use serde_json::json;

    fn printer() -> Printer<Vec<u8>, Vec<u8>> {
        Printer::new(Vec::new(), Vec::new())
    }

    fn shown(printer: &Printer<Vec<u8>, Vec<u8>>) -> (String, String) {
        (String::from_utf8(printer.out.clone()).unwrap(), String::from_utf8(printer.err.clone()).unwrap())
    }

    fn delta(message: &str, text: &str) -> AgentEvent {
        AgentEvent::TextDelta {
            message_id: message.into(),
            block_index: 0,
            text: text.into(),
        }
    }

    fn block(message: &str, text: &str) -> AgentEvent {
        AgentEvent::AssistantBlock {
            message_id: message.into(),
            block: Block::Text { text: text.into() },
            parent_tool_id: None,
        }
    }

    fn call(id: &str, name: &str, input: Value) -> AgentEvent {
        AgentEvent::AssistantBlock {
            message_id: "m".into(),
            block: Block::ToolCall {
                tool_id: id.into(),
                name: name.into(),
                input,
            },
            parent_tool_id: None,
        }
    }

    fn result(id: &str, is_error: bool) -> AgentEvent {
        AgentEvent::ToolResult {
            tool_id: id.into(),
            content: json!("output"),
            is_error,
            parent_tool_id: None,
        }
    }

    #[test]
    fn the_reply_goes_out_once_whether_it_streams_or_comes_whole() {
        let mut printer = printer();
        for event in [delta("m1", "Hel"), delta("m1", "lo."), block("m1", "Hello."), block("m2", "Second block.\n"), delta("m3", "Third")] {
            assert_eq!(printer.take(&event), Next::Go);
        }
        assert_eq!(printer.take(&AgentEvent::TurnEnded { ok: true, duration_ms: None }), Next::End { ok: true });
        assert_eq!(shown(&printer), ("Hello.\n\nSecond block.\n\nThird".to_string(), String::new()));
    }

    #[test]
    fn a_block_that_ends_differently_than_it_streamed_gets_its_real_end() {
        let mut printer = printer();
        printer.take(&delta("m1", "The answer is"));
        printer.take(&block("m1", "The answer is 42."));
        assert_eq!(shown(&printer).0, "The answer is 42.\n");
        // An empty block prints nothing, not even a gap.
        printer.take(&block("m2", "  "));
        printer.take(&block("m3", "Next."));
        assert_eq!(shown(&printer).0, "The answer is 42.\n\nNext.\n");
    }

    #[test]
    fn what_the_agent_did_goes_to_standard_error_one_line_a_step() {
        let mut printer = printer();
        printer.take(&call("t1", "Read", json!({ "file_path": "/repo/notes.md" })));
        printer.take(&result("t1", false));
        printer.take(&call("t2", "Bash", json!({ "command": "npm test" })));
        printer.take(&result("t2", true));
        // A subagent's steps and Tilde's own questions get no line.
        printer.take(&AgentEvent::ToolResult {
            tool_id: "t9".into(),
            content: json!(""),
            is_error: false,
            parent_tool_id: Some("t0".into()),
        });
        printer.take(&call("t3", "AskUserQuestion", json!({})));
        printer.take(&result("t3", false));
        let (out, err) = shown(&printer);
        assert_eq!(out, "");
        let lines: Vec<&str> = err.lines().collect();
        assert_eq!(lines.len(), 2, "{err}");
        assert!(lines[0].starts_with("· ") && lines[0].contains("notes.md"), "{err}");
        assert!(lines[1].contains("npm test") && lines[1].ends_with("(failed)"), "{err}");
    }

    #[test]
    fn with_nobody_to_ask_a_request_is_refused_and_says_so() {
        let mut printer = printer();
        let ask = |approval: ApprovalKind, input: Value| AgentEvent::ApprovalRequest {
            request_id: "r1".into(),
            approval,
            tool_name: "Edit".into(),
            title: "Edit app.py".into(),
            input,
            tool_id: Some("t1".into()),
            always_label: None,
            forever_label: None,
        };
        // The call it asks about, then the request, then the call's result: one line in all.
        printer.take(&call("t1", "Edit", json!({ "file_path": "/repo/app.py" })));
        let next = printer.take(&ask(ApprovalKind::Tool, json!({ "file_path": "/repo/app.py" })));
        assert_eq!(next, Next::Deny { request_id: "r1".into(), message: NOBODY_TO_ALLOW });
        printer.take(&result("t1", true));
        assert_eq!(shown(&printer).1, "· refused, with nobody to ask: Edit /repo/app.py. Pick a mode that allows it with --mode.\n");
        let next = printer.take(&ask(ApprovalKind::Question, json!({})));
        assert_eq!(next, Next::Deny { request_id: "r1".into(), message: NOBODY_TO_ANSWER });
        let (out, err) = shown(&printer);
        assert_eq!(out, "");
        assert!(err.contains("had a question"), "{err}");

        // A plan is the reply itself: it goes to standard output.
        let next = printer.take(&ask(ApprovalKind::Plan, json!({ "plan": "1. Do it\n2. Check it" })));
        assert_eq!(next, Next::Deny { request_id: "r1".into(), message: NOBODY_TO_APPROVE });
        assert_eq!(shown(&printer).0, "1. Do it\n2. Check it\n");
    }

    #[test]
    fn a_run_ends_with_the_turn_or_when_the_agent_dies_mid_turn() {
        let status = |state: SessionState| AgentEvent::Status { state };
        let mut printer = printer();
        // An agent not running yet is no end.
        assert_eq!(printer.take(&status(SessionState::Exited)), Next::Go);
        assert_eq!(printer.take(&status(SessionState::Working)), Next::Go);
        assert_eq!(printer.take(&AgentEvent::TurnEnded { ok: false, duration_ms: None }), Next::End { ok: false });

        let mut printer = self::printer();
        printer.take(&status(SessionState::Starting));
        assert_eq!(printer.take(&status(SessionState::Exited)), Next::End { ok: false });

        let mut printer = self::printer();
        let next = printer.take(&AgentEvent::SignInNeeded { message: "Not signed in".into() });
        assert_eq!(next, Next::End { ok: false });
        assert!(shown(&printer).1.contains("Not signed in") && shown(&printer).1.contains("/login"));

        let mut printer = self::printer();
        let next = printer.take(&AgentEvent::WorktreeAsk {
            request_id: "w1".into(),
            repo_root: "/repo".into(),
            tool_id: None,
            name: None,
        });
        assert_eq!(next, Next::StayHere { request_id: "w1".into() });
    }

    fn chat(id: &str, title: &str, agent: &str, last_used_at: i64) -> SessionRow {
        SessionRow {
            id: id.into(),
            project_path: String::new(),
            title: title.into(),
            mode: "default".into(),
            model: "default".into(),
            effort: "default".into(),
            agent_session_id: None,
            last_used_at,
            work_path: None,
            branch: None,
            wt_status: None,
            prs: Vec::new(),
            trashed_at: None,
            agent: agent.into(),
            former_paths: Vec::new(),
            pinned_at: None,
        }
    }

    fn project(path: &str, sessions: Vec<SessionRow>) -> ProjectRow {
        ProjectRow {
            id: path.into(),
            path: path.into(),
            sessions,
            missing: false,
        }
    }

    #[test]
    fn chats_are_listed_by_id_age_agent_and_title_in_columns() {
        let now = 10 * 24 * 3_600_000;
        let projects = [
            project(
                "/code/app",
                vec![
                    chat("a1b2c3d4-0000-0000", "Fix the failing test", agent::CLAUDE, now - 2 * 3_600_000),
                    chat("e5f6a7b8-0000-0000", "Write the docs", agent::CODEX, now - 3 * 24 * 3_600_000),
                ],
            ),
            project("/code/empty", Vec::new()),
            project("/code/other", vec![chat("0a0b0c0d-0000-0000", "Elsewhere", agent::CURSOR, now)]),
        ];
        assert_eq!(
            chat_list(&projects, Some(Path::new("/code/app")), now),
            ["a1b2c3d4  2 hours ago  Claude Code  Fix the failing test", "e5f6a7b8  3 days ago   Codex        Write the docs"]
        );
        assert_eq!(
            chat_list(&projects, None, now),
            [
                "/code/app",
                "  a1b2c3d4  2 hours ago  Claude Code  Fix the failing test",
                "  e5f6a7b8  3 days ago   Codex        Write the docs",
                "",
                "/code/other",
                "  0a0b0c0d  just now  Cursor  Elsewhere",
            ]
        );
        assert!(chat_list(&projects, Some(Path::new("/code/empty")), now)[0].starts_with("No chats in this folder's project yet"));
        assert!(chat_list(&projects, Some(Path::new("/code/unknown")), now)[0].starts_with("No chats in this folder's project yet"));
        assert_eq!(chat_list(&[], None, now), ["No chats yet."]);
    }
}
