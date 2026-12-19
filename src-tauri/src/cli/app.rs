//! The chat in a terminal: one loop that takes keys, the agent's events and
//! a clock tick, and draws the screen again after each. What a chat looks
//! like is `view.rs`; how it is drawn is `render.rs`; this file is the part
//! that talks to the session manager.

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossterm::event::{self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use tokio::sync::mpsc;

use super::agents;
use super::core::{self, Core};
use super::input::{Editor, Outcome};
use super::prompt::{Prompt, Reply, Step};
use super::render::{self, Screen};
use super::text::{Color, Line, Span, Style, clip};
use super::tools;
use super::view::{Ask, AskKind, View};
use crate::agent;
use crate::events::{AgentEvent, Decision, Envelope, SessionState};
use crate::sessions::SessionManager;

/// How often the screen is drawn again while the agent works, for the
/// spinner and the clock beside it.
const TICK: Duration = Duration::from_millis(100);
/// A second Ctrl+C within this long quits.
const QUIT_WINDOW: Duration = Duration::from_secs(2);
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

const DIM: Style = Style::PLAIN.dim();

/// Runs a chat in this terminal until the user quits. `message`, if given,
/// is sent at once. Returns the process's exit code.
pub async fn run(message: Option<String>) -> i32 {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        eprintln!("tilde: this needs a terminal to run in.");
        return 2;
    }
    let core = match tauri::async_runtime::spawn_blocking(Core::start).await {
        Ok(Ok(core)) => core,
        Ok(Err(e)) => {
            eprintln!("tilde: {e}");
            return 1;
        }
        Err(e) => {
            eprintln!("tilde: couldn't start: {e}");
            return 1;
        }
    };
    let Some(agent) = core.connected.first().cloned() else {
        eprintln!("tilde: no agent is connected yet. Open the Tilde app and connect one under Settings, Providers.");
        return 1;
    };
    let folder = match std::env::current_dir() {
        Ok(folder) => folder,
        Err(e) => {
            eprintln!("tilde: can't tell which folder this is: {e}");
            return 1;
        }
    };
    let project = core::project_for(&core.store, &folder);

    // A crash must hand the terminal back as it was before it is reported.
    crate::log::install_panic_hook();
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        leave_raw();
        usual(info);
    }));

    let Core { sessions, events, .. } = core;
    let mut app = App::new(sessions.clone(), agent, project);
    let outcome = app.chat(events, message).await;
    leave_raw();
    // Each agent is asked to finish up, as when the window quits.
    let _ = tauri::async_runtime::spawn_blocking(move || sessions.shutdown(crate::QUIT_WAIT)).await;
    match outcome {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("tilde: {e}");
            1
        }
    }
}

/// Keys are taken one at a time, unprocessed, and a paste arrives whole.
fn enter_raw() -> io::Result<()> {
    enable_raw_mode()?;
    crossterm::execute!(io::stdout(), EnableBracketedPaste)
}

/// The terminal as the shell expects it: cooked, cursor shown.
fn leave_raw() {
    let mut out = io::stdout();
    let _ = crossterm::execute!(out, DisableBracketedPaste);
    let _ = out.write_all(b"\x1b[?25h");
    let _ = out.flush();
    let _ = disable_raw_mode();
}

/// A message that couldn't be sent, or another call that failed in the background.
struct Failure {
    /// The message, when it was one: its ID (it may be shown as waiting) and
    /// what it said.
    message: Option<(String, String)>,
    /// Why, as shown to the user.
    why: String,
}

#[derive(PartialEq)]
enum Flow {
    Continue,
    Quit,
}

struct App {
    sessions: SessionManager,
    chat_id: String,
    agent: String,
    /// The permission mode the next message goes out with.
    mode: String,
    project: PathBuf,
    view: View,
    screen: Screen<io::Stdout>,
    editor: Editor,
    /// The question on screen, when the agent waits for an answer.
    prompt: Option<Prompt>,
    /// The plan as the user edited it, for the request it belongs to.
    edited_plan: Option<(String, String)>,
    /// Lines waiting to be printed for good on the next draw.
    commit: Vec<Line>,
    /// The terminal's columns and rows.
    size: (usize, usize),
    /// When the running turn began, for the clock.
    turn_started: Option<Instant>,
    /// A message went out and the agent hasn't said anything yet.
    starting: bool,
    /// Ctrl+C was pressed once, at this time.
    quit_armed: Option<Instant>,
    /// One line in the status line's place, until the next key.
    notice: Option<String>,
    frame: usize,
    failures: mpsc::UnboundedSender<Failure>,
    failed: Option<mpsc::UnboundedReceiver<Failure>>,
    /// Set while another program (an editor) has the terminal: the key
    /// thread then leaves the keyboard alone.
    paused: Arc<AtomicBool>,
}

impl App {
    fn new(sessions: SessionManager, agent: String, project: PathBuf) -> Self {
        let size = crossterm::terminal::size().map(|(c, r)| (c as usize, r as usize)).unwrap_or((80, 24));
        let (failures, failed) = mpsc::unbounded_channel();
        let color = std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty());
        let mut app = App {
            sessions,
            chat_id: uuid::Uuid::new_v4().to_string(),
            mode: agents::default_mode(&agent).to_string(),
            agent,
            view: View::new(1, &project.to_string_lossy()),
            project,
            screen: Screen::new(io::stdout(), color),
            editor: Editor::new(),
            prompt: None,
            edited_plan: None,
            commit: Vec::new(),
            size,
            turn_started: None,
            starting: false,
            quit_armed: None,
            notice: None,
            frame: 0,
            failures,
            failed: Some(failed),
            paused: Arc::default(),
        };
        app.view.set_width(app.width());
        app
    }

    /// The columns text may fill: one short of the terminal's, so a full
    /// line never sits on the last column, where terminals differ on when
    /// they wrap.
    fn width(&self) -> usize {
        self.size.0.saturating_sub(1).max(20)
    }

    /// A turn is running, or a message is on its way to start one.
    fn turn_running(&self) -> bool {
        self.starting || self.view.busy()
    }

    async fn chat(&mut self, mut events: mpsc::UnboundedReceiver<Envelope>, first: Option<String>) -> io::Result<()> {
        enter_raw()?;
        let mut keys = self.read_keys();
        let mut failed = self.failed.take().expect("the chat runs once");
        let header = format!("tilde {} · {} · {}", env!("CARGO_PKG_VERSION"), agent::label(&self.agent), shown_path(&self.project));
        let lines = self.view.note(&header);
        self.commit.extend(lines);
        if let Some(text) = first.filter(|text| !text.trim().is_empty()) {
            self.send(text);
        }
        self.draw()?;

        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                Some(event) = keys.recv() => {
                    if self.on_input(event)? == Flow::Quit {
                        break;
                    }
                }
                Some(envelope) = events.recv() => {
                    self.on_envelope(envelope);
                    // A reply streams in as many small events: one draw for all that are in.
                    while let Ok(more) = events.try_recv() {
                        self.on_envelope(more);
                    }
                }
                Some(failure) = failed.recv() => self.on_failure(failure),
                _ = tick.tick() => {
                    if !self.turn_running() {
                        continue;
                    }
                    self.frame += 1;
                }
            }
            self.draw()?;
        }
        self.screen.leave()
    }

    /// Reads the keyboard on a thread of its own and hands each event to
    /// the loop. It polls rather than waits, so it can stand aside while an
    /// editor has the terminal (`paused`).
    fn read_keys(&self) -> mpsc::UnboundedReceiver<Event> {
        let (tx, rx) = mpsc::unbounded_channel();
        let paused = self.paused.clone();
        std::thread::spawn(move || {
            loop {
                if paused.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
                match event::poll(Duration::from_millis(50)) {
                    Ok(true) => match event::read() {
                        Ok(event) => {
                            if tx.send(event).is_err() {
                                return;
                            }
                        }
                        Err(_) => return,
                    },
                    Ok(false) => {}
                    Err(_) => return,
                }
            }
        });
        rx
    }

    fn on_envelope(&mut self, envelope: Envelope) {
        if envelope.session_id != self.chat_id {
            return;
        }
        match &envelope.event {
            AgentEvent::Status { state } => {
                self.starting = false;
                match state {
                    SessionState::Starting | SessionState::Working => {
                        self.turn_started.get_or_insert_with(Instant::now);
                    }
                    SessionState::Idle | SessionState::Exited => self.turn_started = None,
                    SessionState::WaitingApproval => {}
                }
            }
            AgentEvent::TurnEnded { .. } => {
                self.starting = false;
                self.turn_started = None;
            }
            // The agent can change mode on its own: approving a plan leaves plan mode.
            AgentEvent::ModeChanged { mode } | AgentEvent::SessionStarted { mode: Some(mode), .. } => self.mode = mode.clone(),
            _ => {}
        }
        let lines = self.view.handle(&envelope.event, false);
        self.commit.extend(lines);
        self.sync_prompt();
    }

    /// The question on screen follows the one the chat waits on.
    fn sync_prompt(&mut self) {
        match self.view.ask() {
            Some(ask) => {
                if self.prompt.as_ref().is_none_or(|prompt| prompt.request_id() != ask.request_id) {
                    self.prompt = Some(Prompt::new(ask));
                }
            }
            None => self.prompt = None,
        }
    }

    fn on_failure(&mut self, failure: Failure) {
        if let Some((id, said)) = failure.message {
            // It may be shown as waiting; it never reached the agent.
            self.view.handle(&AgentEvent::MessageWithdrawn { id, ok: true }, false);
            // Back in the box to send again, unless something else is typed by now.
            if self.editor.is_empty() {
                self.editor.set_text(&said);
            }
        }
        self.starting = false;
        if !self.view.busy() {
            self.turn_started = None;
        }
        let lines = self.view.error(&failure.why);
        self.commit.extend(lines);
    }

    fn on_input(&mut self, event: Event) -> io::Result<Flow> {
        match event {
            Event::Resize(columns, rows) => {
                self.size = (columns as usize, rows as usize);
                self.view.set_width(self.width());
                self.screen.resized(columns as usize);
            }
            Event::Paste(text) => self.editor.insert(&text),
            Event::Key(key) if key.kind != KeyEventKind::Release => return self.on_key(key),
            _ => {}
        }
        Ok(Flow::Continue)
    }

    fn on_key(&mut self, key: KeyEvent) -> io::Result<Flow> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            // Ctrl+C clears what is typed, else stops the turn, else quits on the second press.
            if !self.editor.is_empty() {
                self.editor.clear();
            } else if self.turn_running() {
                self.interrupt();
            } else if self.quit_armed.is_some_and(|at| at.elapsed() < QUIT_WINDOW) {
                return Ok(Flow::Quit);
            } else {
                self.quit_armed = Some(Instant::now());
                self.notice = Some("Press Ctrl+C again to quit".to_string());
            }
            return Ok(Flow::Continue);
        }
        self.quit_armed = None;
        self.notice = None;

        // The question on screen sees the key first.
        let step = match (self.prompt.as_mut(), self.view.ask()) {
            (Some(prompt), Some(ask)) => Some((prompt.key(ask, key, self.editor.text()), ask.clone())),
            _ => None,
        };
        match step {
            Some((Step::Redraw, _)) => return Ok(Flow::Continue),
            Some((Step::Took, _)) => {
                self.editor.clear();
                return Ok(Flow::Continue);
            }
            Some((Step::Done(reply), ask)) => {
                self.reply(&ask, reply)?;
                return Ok(Flow::Continue);
            }
            Some((Step::Pass, _)) | None => {}
        }

        match key.code {
            KeyCode::Esc => {
                if self.turn_running() {
                    self.interrupt();
                }
            }
            KeyCode::BackTab => self.next_mode(),
            _ => match self.editor.key(key) {
                Outcome::Submit => {
                    let text = self.editor.take();
                    if !text.trim().is_empty() {
                        self.send(text);
                    }
                }
                Outcome::Changed => {}
                Outcome::Ignored => {
                    if ctrl && key.code == KeyCode::Char('d') && self.editor.is_empty() {
                        return Ok(Flow::Quit);
                    }
                }
            },
        }
        Ok(Flow::Continue)
    }

    /// Sends a message. Mid-turn it waits on screen until the agent takes it
    /// in; the core holds it until then.
    fn send(&mut self, text: String) {
        let message_id = uuid::Uuid::new_v4().to_string();
        if self.turn_running() {
            self.view.queue(&message_id, &text);
        } else {
            let lines = self.view.user_message(&text);
            self.commit.extend(lines);
            self.starting = true;
            self.turn_started = Some(Instant::now());
        }
        let sessions = self.sessions.clone();
        let (chat, agent, project, mode) = (self.chat_id.clone(), self.agent.clone(), self.project.clone(), self.mode.clone());
        let failures = self.failures.clone();
        // Starting an agent can take a while (a worktree brought back, say):
        // the screen stays live meanwhile.
        tauri::async_runtime::spawn(async move {
            let sent = sessions
                .send_message(&chat, &agent, project, Some(mode), Some("default".to_string()), None, &text, &[], &message_id, &[])
                .await;
            if let Err(why) = sent {
                let _ = failures.send(Failure {
                    message: Some((message_id, text)),
                    why,
                });
            }
        });
    }

    fn interrupt(&mut self) {
        // Nothing to stop yet when the agent is still starting; the next press finds it.
        let _ = self.sessions.interrupt(&self.chat_id);
    }

    /// Shift+Tab: the agent's next permission mode. A running agent is
    /// switched at once; otherwise the next message starts it in the mode.
    fn next_mode(&mut self) {
        self.mode = agents::next_mode(&self.agent, &self.mode).to_string();
        let _ = self.sessions.set_mode(&self.chat_id, &self.mode);
    }

    /// Passes the user's answer to a question on.
    fn reply(&mut self, ask: &Ask, reply: Reply) -> io::Result<()> {
        match reply {
            Reply::Approval { decision, message, answers } => {
                // A plan the user edited goes with the answer: approved, the
                // agent builds from it; sent back, the agent sees what changed.
                let edited = self.edited_plan.take_if(|(request, _)| *request == ask.request_id).map(|(_, plan)| plan);
                let (message, plan) = match (edited, decision == Decision::Deny) {
                    (Some(plan), true) => (Some(format!("I edited the plan; here is my version:\n\n{plan}")), None),
                    (Some(plan), false) => (message, Some(plan)),
                    (None, _) => (message, None),
                };
                if let Err(e) = self.sessions.answer_approval(&self.chat_id, &ask.request_id, decision, message, answers, plan) {
                    let lines = self.view.error(&e);
                    self.commit.extend(lines);
                }
            }
            Reply::Worktree(choice) => {
                let sessions = self.sessions.clone();
                let (chat, request) = (self.chat_id.clone(), ask.request_id.clone());
                let failures = self.failures.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(why) = sessions.choose_worktree(&chat, &request, choice).await {
                        let _ = failures.send(Failure { message: None, why });
                    }
                });
            }
            Reply::EditPlan => self.edit_plan(ask)?,
        }
        Ok(())
    }

    /// Opens the waiting plan in the user's editor. What they save is kept
    /// for the answer; the question stays up, so approving is still theirs to do.
    fn edit_plan(&mut self, ask: &Ask) -> io::Result<()> {
        let current = match &self.edited_plan {
            Some((request, plan)) if *request == ask.request_id => plan.clone(),
            _ => tools::plan_of(&ask.input).0,
        };
        match self.edit_text(&current)? {
            Ok(edited) if edited.trim().is_empty() || edited == current => {
                self.notice = Some("The plan is as it was".to_string());
            }
            Ok(edited) => {
                self.edited_plan = Some((ask.request_id.clone(), edited));
                self.notice = Some("Plan edited · approve to build from your version".to_string());
            }
            Err(e) => {
                let lines = self.view.error(&e);
                self.commit.extend(lines);
            }
        }
        Ok(())
    }

    /// Hands the terminal to the user's editor with `text` in a file, and
    /// returns what they saved. The outer error is the terminal's; the inner
    /// one is the editor's (not found, or it failed).
    fn edit_text(&mut self, text: &str) -> io::Result<Result<String, String>> {
        let file = match tempfile::Builder::new().prefix("tilde-").suffix(".md").tempfile() {
            Ok(file) => file,
            Err(e) => return Ok(Err(format!("Couldn't make a file to edit: {e}"))),
        };
        if let Err(e) = std::fs::write(file.path(), text) {
            return Ok(Err(format!("Couldn't write the file to edit: {e}")));
        }
        let editor = ["VISUAL", "EDITOR"]
            .iter()
            .find_map(|name| std::env::var(name).ok().filter(|v| !v.trim().is_empty()))
            .unwrap_or_else(|| if cfg!(windows) { "notepad" } else { "vi" }.to_string());

        self.screen.leave()?;
        self.paused.store(true, Ordering::SeqCst);
        // Long enough for the key thread to finish the poll it is in.
        std::thread::sleep(Duration::from_millis(120));
        leave_raw();
        // Through the shell, so an editor set with arguments ("code -w") works.
        let status = if cfg!(windows) {
            std::process::Command::new("cmd").arg("/C").arg(format!("{editor} \"{}\"", file.path().display())).status()
        } else {
            std::process::Command::new("sh").arg("-c").arg(format!("{editor} \"$1\"")).arg("sh").arg(file.path()).status()
        };
        enter_raw()?;
        self.paused.store(false, Ordering::SeqCst);

        Ok(match status {
            Ok(status) if status.success() => std::fs::read_to_string(file.path()).map_err(|e| format!("Couldn't read the edited file: {e}")),
            Ok(status) => Err(format!("The editor ({editor}) ended with {status}; nothing was changed.")),
            Err(e) => Err(format!("Couldn't start the editor ({editor}): {e}")),
        })
    }

    fn draw(&mut self) -> io::Result<()> {
        let width = self.width();
        let rows = self.size.1;
        // A gap between what is printed for good and what is live.
        let mut live: Vec<Line> = vec![Line::empty()];
        live.extend(self.view.live(rows.saturating_sub(14).clamp(2, 10)));
        let ask = self.view.ask();
        if self.turn_running() && ask.is_none() {
            live.push(self.spinner_line());
        }
        live.push(render::rule(width));
        if let (Some(prompt), Some(ask)) = (&self.prompt, ask) {
            live.extend(prompt.lines(ask, self.view.root(), width, rows.saturating_sub(16).clamp(3, 30)));
        }
        let layout = self.editor.layout(width, "> ", "  ");
        let input_at = live.len();
        live.extend(layout.lines.iter().map(|line| Line::plain(line.as_str())));
        live.push(render::rule(width));
        live.push(self.status_line(width));

        // Never taller than the terminal: going up to its top would stop short.
        let cut = render::keep_last(&mut live, rows.saturating_sub(1).max(3));
        let cursor = ((input_at + layout.cursor.0).saturating_sub(cut), layout.cursor.1);
        let commit = std::mem::take(&mut self.commit);
        self.screen.draw(&commit, &live, Some(cursor))
    }

    fn spinner_line(&self) -> Line {
        let verb = if self.view.compacting {
            "Compacting"
        } else if self.starting {
            "Starting"
        } else {
            "Working"
        };
        let clock = self.turn_started.map(|at| elapsed(at.elapsed().as_secs())).unwrap_or_default();
        Line::new(vec![
            Span::new(format!("{} ", SPINNER[self.frame % SPINNER.len()]), Style::PLAIN.fg(Color::Cyan)),
            Span::new(format!("{verb}… {clock} · esc to stop"), DIM),
        ])
    }

    /// Under the message box: the agent, its model and mode, and how full
    /// the context is. A notice takes its place until the next key.
    fn status_line(&self, width: usize) -> Line {
        if let Some(notice) = &self.notice {
            return Line::styled(clip(notice, width), Style::PLAIN.fg(Color::Yellow));
        }
        let mut parts = vec![agent::label(&self.agent).to_string()];
        if let Some(model) = self.view.model.as_deref().filter(|model| !model.is_empty()) {
            parts.push(model.to_string());
        }
        let mode = agents::mode_label(&self.agent, &self.mode);
        let mode = if self.view.ask().is_some_and(|ask| ask.kind != AskKind::Worktree) { mode } else { format!("{mode} (shift+tab)") };
        parts.push(mode);
        if let Some((used, max)) = self.view.context.filter(|(_, max)| *max > 0) {
            parts.push(format!("{}% context", used * 100 / max));
        }
        Line::styled(clip(&parts.join(" · "), width), DIM)
    }
}

/// Seconds as a clock reads them: "42s", "3m 05s".
fn elapsed(seconds: u64) -> String {
    if seconds < 60 { format!("{seconds}s") } else { format!("{}m {:02}s", seconds / 60, seconds % 60) }
}

/// A folder as the shell would show it: the home folder as `~`.
fn shown_path(path: &Path) -> String {
    match crate::home::user_home().and_then(|home| path.strip_prefix(&home).ok().map(Path::to_path_buf)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_reads_seconds_then_minutes() {
        assert_eq!(elapsed(42), "42s");
        assert_eq!(elapsed(185), "3m 05s");
    }

    #[test]
    fn a_folder_under_home_is_shown_with_a_tilde() {
        let Some(home) = crate::home::user_home() else {
            return;
        };
        assert_eq!(shown_path(&home), "~");
        assert_eq!(shown_path(&home.join("code")), format!("~{}code", std::path::MAIN_SEPARATOR));
        let outside = if cfg!(windows) { r"Q:\elsewhere" } else { "/elsewhere" };
        assert_eq!(shown_path(Path::new(outside)), outside);
    }
}
