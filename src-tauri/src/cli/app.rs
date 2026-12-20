//! The chat in a terminal: one loop that takes keys, the agent's events and
//! a clock tick, and draws the screen again after each. What a chat looks
//! like is `view.rs`; how it is drawn is `render.rs`; this file is the part
//! that talks to the session manager, and runs the terminal's own commands.

use std::collections::{HashMap, HashSet};
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossterm::event::{self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use tokio::sync::mpsc;

use super::agents::{self, Asked, Picks};
use super::commands::{self, Command, Own};
use super::core::{self, Core, shown_path};
use super::input::{Editor, Outcome};
use super::logo;
use super::menu::{self, Item, Menu, Picked};
use super::prompt::{Prompt, Reply, Step};
use super::render::{self, Palette, Screen};
use super::text::{Color, Line, Span, Style, clean, clip, width, wrap};
use super::tools;
use super::view::{Ask, AskKind, Maker, View};
use super::{Start, Which};
use crate::agent::{self, Agents, CURSOR};
use crate::chats::{age, short_id};
use crate::events::{AgentEvent, CommandInfo, Decision, Envelope, ModelInfo, SessionState};
use crate::sessions::SessionManager;
use crate::skills::{self, SkillInfo};
use crate::store::{SessionRow, Store, now_ms};
use crate::worktree::{self, PrInfo};
use crate::chat_lock;

/// How often the screen is drawn again while the agent works, for the
/// spinner and the clock beside it.
const TICK: Duration = Duration::from_millis(100);
/// How long the terminal's width must hold still before the chat is printed
/// again for it. Dragging a window's edge changes it many times a second.
const SETTLE: Duration = Duration::from_millis(80);
/// A second Ctrl+C within this long quits.
const QUIT_WINDOW: Duration = Duration::from_secs(2);
const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
/// How many of a saved chat's last messages are shown when it is opened.
const SHOWN_TURNS: usize = 3;
/// How many of the project's chats `/chats` lists.
const LISTED_CHATS: usize = 50;
/// An agent's commands are asked for again when the list is this old.
const COMMANDS_AGE: Duration = Duration::from_secs(30);
/// A usage limit this far spent is flagged under the message box.
const NEARLY_SPENT: f64 = 0.9;

const DIM: Style = Style::PLAIN.dim();

/// Runs a chat in this terminal until the user quits. Returns the process's
/// exit code.
pub async fn run(start: Start) -> i32 {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        eprintln!("tilde: this needs a terminal to run in. To send one message from a script: tilde -p <message>");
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
    if core.connected.is_empty() {
        eprintln!("tilde: no agent is connected yet. Open the Tilde app and connect one under Settings, Providers.");
        return 1;
    }
    let folder = match std::env::current_dir() {
        Ok(folder) => folder,
        Err(e) => {
            eprintln!("tilde: can't tell which folder this is: {e}");
            return 1;
        }
    };
    let project = core::project_for(&core.store, &folder);
    let chat = match core::chat_for(&core.store, &project, &start.which) {
        Ok(chat) => chat,
        Err(e) => {
            eprintln!("tilde: {e}");
            return 1;
        }
    };
    let picks = match &chat {
        Some(chat) => Picks::for_chat(&core.store, chat, &core.connected, &start.asked),
        None => Picks::for_new(&core.store, &core.connected, &start.asked),
    };
    let picks = match picks {
        Ok(picks) => picks,
        Err(e) => {
            eprintln!("tilde: {e}\nTry `tilde --help`.");
            return 2;
        }
    };

    // A crash must hand the terminal back as it was before it is reported.
    crate::log::install_panic_hook();
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        leave_raw();
        usual(info);
    }));

    let Core {
        store,
        sessions,
        agents,
        connected,
        events,
    } = core;
    let mut app = App::new(store, sessions.clone(), agents, connected, project, picks);
    let outcome = app.chat(events, start, chat).await;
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

/// A saved chat as read for the screen.
struct Loaded {
    chat: SessionRow,
    events: Vec<AgentEvent>,
    /// Who runs it right now, if the window or another terminal does.
    holder: Option<String>,
}

/// Something that ran off the loop came back.
enum Done {
    Failed(Failure),
    /// The branch (or commit) the chat's folder is on.
    Head(Option<String>),
    Models {
        agent: String,
        models: Result<Vec<ModelInfo>, String>,
    },
    /// The commands an agent takes here. `listed` is None for the first,
    /// quick answer: what is on disk, before the agent itself has answered.
    Commands {
        agent: String,
        skills: Vec<SkillInfo>,
        installed: Vec<CommandInfo>,
        listed: Option<Vec<CommandInfo>>,
    },
    SignedIn {
        agent: String,
        outcome: Result<(), String>,
    },
    Loaded(Result<Box<Loaded>, String>),
}

/// What the menu on screen picks.
enum Dialog {
    Chats(Vec<SessionRow>),
    /// An agent's models, then the other agents to move to.
    Model {
        agent: String,
        models: Vec<ModelInfo>,
        others: Vec<String>,
    },
    /// The effort levels of a model just picked, "default" first.
    Effort {
        agent: String,
        model: String,
        levels: Vec<String>,
    },
    /// The agent's modes, by ID.
    Mode(Vec<String>),
}

#[derive(PartialEq)]
enum Flow {
    Continue,
    Quit,
}

struct App {
    store: Arc<Store>,
    sessions: SessionManager,
    agents: Agents,
    /// The agents that can be used, in the order they are listed.
    connected: Vec<String>,
    chat_id: String,
    /// The chat has a row in the store: it was opened, or a message went out.
    saved: bool,
    /// The agent, model, effort and mode the next message goes out with.
    picks: Picks,
    /// The project of the folder the terminal is in: where `/new` starts a
    /// chat and whose chats `/chats` lists.
    home_project: PathBuf,
    /// The project of the chat on screen. Another one's when a chat was
    /// opened by an ID from `tilde list --all`.
    project: PathBuf,
    view: View,
    screen: Screen<io::Stdout>,
    editor: Editor,
    /// The question on screen, when the agent waits for an answer.
    prompt: Option<Prompt>,
    /// The list on screen, in the message box's place, and what it picks.
    menu: Option<(Menu, Dialog)>,
    /// The plan as the user edited it, for the request it belongs to.
    edited_plan: Option<(String, String)>,
    /// Lines waiting to be printed for good on the next draw.
    commit: Vec<Line>,
    /// What this run printed above the chat on screen, oldest first: the
    /// banner, the chats before this one, the rules between, this chat's
    /// heading. Kept to print again when the terminal changes width.
    above: Vec<Maker>,
    /// The terminal's columns and rows.
    size: (usize, usize),
    /// The terminal changed width at this time. Nothing is drawn until it
    /// has held still for `SETTLE`; then everything is printed again.
    resized: Option<Instant>,
    /// When the running turn began, for the clock.
    turn_started: Option<Instant>,
    /// A message went out and the agent hasn't said anything yet.
    starting: bool,
    /// Ctrl+C was pressed once, at this time.
    quit_armed: Option<Instant>,
    /// One line in the status line's place, until the next key.
    notice: Option<String>,
    frame: usize,
    done: mpsc::UnboundedSender<Done>,
    came_back: Option<mpsc::UnboundedReceiver<Done>>,
    /// Set while another program (an editor) has the terminal: the key
    /// thread then leaves the keyboard alone.
    paused: Arc<AtomicBool>,
    /// The branch the chat's folder is on, or its commit when on none.
    head: Option<String>,
    /// The terminal's title as last set.
    titled: Option<String>,
    /// Each agent's models as last listed.
    models: HashMap<String, Vec<ModelInfo>>,
    /// The agents whose models are being asked for.
    asking_models: HashSet<String>,
    /// Tilde's own skills.
    skills: Vec<SkillInfo>,
    /// Each agent's commands as it listed them, and the skills found on disk for it.
    listed: HashMap<String, Vec<CommandInfo>>,
    installed: HashMap<String, Vec<CommandInfo>>,
    /// When each agent's commands were last asked for.
    commands_asked: HashMap<String, Instant>,
    /// What `/` and `$` offer for the chat's agent.
    slash: Vec<Command>,
    dollar: Vec<Command>,
    /// The command the arrows are on, among those offered under the message box.
    offer_at: usize,
    /// Esc closed the offer: it stays closed until the text changes.
    offer_closed: bool,
    /// The arrows picked the command out: Enter runs it whatever it matched by.
    offer_picked: bool,
    /// Nothing of a chat is printed yet, only the banner: the next chat
    /// needs no rule to set it apart.
    fresh: bool,
}

impl App {
    fn new(store: Arc<Store>, sessions: SessionManager, agents: Agents, connected: Vec<String>, project: PathBuf, picks: Picks) -> Self {
        let size = crossterm::terminal::size().map(|(c, r)| (c as usize, r as usize)).unwrap_or((80, 24));
        let (done, came_back) = mpsc::unbounded_channel();
        let models = connected.iter().map(|agent| (agent.clone(), agents::cached_models(&store, agent))).collect();
        let mut app = App {
            store,
            sessions,
            agents,
            connected,
            chat_id: uuid::Uuid::new_v4().to_string(),
            saved: false,
            picks,
            view: View::new(columns(size), &project.to_string_lossy()),
            home_project: project.clone(),
            project,
            screen: Screen::new(io::stdout(), Palette::from_env()),
            editor: Editor::new(),
            prompt: None,
            menu: None,
            edited_plan: None,
            commit: Vec::new(),
            above: Vec::new(),
            size,
            resized: None,
            turn_started: None,
            starting: false,
            quit_armed: None,
            notice: None,
            frame: 0,
            done,
            came_back: Some(came_back),
            paused: Arc::default(),
            head: None,
            titled: None,
            models,
            asking_models: HashSet::new(),
            skills: Vec::new(),
            listed: HashMap::new(),
            installed: HashMap::new(),
            commands_asked: HashMap::new(),
            slash: Vec::new(),
            dollar: Vec::new(),
            offer_at: 0,
            offer_closed: false,
            offer_picked: false,
            fresh: true,
        };
        app.relist();
        app
    }

    /// The columns text may fill: one short of the terminal's, so a full
    /// line never sits on the last column, where terminals differ on when
    /// they wrap.
    fn width(&self) -> usize {
        columns(self.size)
    }

    /// A turn is running, or a message is on its way to start one.
    fn turn_running(&self) -> bool {
        self.starting || self.view.busy()
    }

    async fn chat(&mut self, mut events: mpsc::UnboundedReceiver<Envelope>, start: Start, saved: Option<SessionRow>) -> io::Result<()> {
        enter_raw()?;
        self.screen.keep_title()?;
        let mut keys = self.read_keys();
        let mut came_back = self.came_back.take().expect("the chat runs once");

        let agent = agent::label(&self.picks.agent).to_string();
        let on = match self.picks.model.as_str() {
            "default" => agent,
            model => format!("{agent} · {}", agents::model_name(&self.picks.agent, self.models_of(&self.picks.agent), model)),
        };
        let folder = shown_path(&self.home_project);
        self.put(move |columns| {
            let mut lines = logo::banner(env!("CARGO_PKG_VERSION"), &on, &folder, columns);
            lines.push(Line::empty());
            lines
        });

        let mut first = start.message.filter(|text| !text.trim().is_empty());
        if let Some(chat) = saved {
            let (store, sessions) = (self.store.clone(), self.sessions.clone());
            match tauri::async_runtime::spawn_blocking(move || load(&store, &sessions, chat)).await {
                Ok(Ok(loaded)) => self.opened(*loaded, None),
                Ok(Err(e)) => self.say_error(&e),
                Err(e) => self.say_error(&format!("Couldn't open the chat: {e}")),
            }
        } else if start.which == Which::Saved(None) {
            self.open_chats_menu();
            // What was to be sent waits in the box for the chat picked.
            if let Some(text) = first.take() {
                self.editor.set_text(&text);
            }
        }
        if let Some(text) = first {
            self.submit(text);
        }
        self.refresh_head();
        self.refresh_commands();
        if self.models_of(&self.picks.agent).is_empty() {
            self.refresh_models(&self.picks.agent.clone());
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
                Some(done) = came_back.recv() => self.on_done(done),
                _ = tick.tick() => {
                    if self.resized.is_some_and(|at| at.elapsed() >= SETTLE) {
                        self.reprint();
                    } else if self.turn_running() {
                        self.frame += 1;
                    } else {
                        continue;
                    }
                }
            }
            self.draw()?;
        }
        self.settle()?;
        self.screen.leave()?;
        self.screen.restore_title()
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
        // Events only come once the chat is in the store.
        self.saved = true;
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
                // The turn may have changed branch, or moved the chat to a worktree.
                self.refresh_head();
            }
            // The agent can change mode on its own: approving a plan leaves plan mode.
            AgentEvent::ModeChanged { mode } | AgentEvent::SessionStarted { mode: Some(mode), .. } => self.picks.mode = mode.clone(),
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

    fn on_done(&mut self, done: Done) {
        match done {
            Done::Failed(failure) => self.on_failure(failure),
            Done::Head(head) => self.head = head,
            Done::Models { agent, models } => self.on_models(agent, models),
            Done::Commands {
                agent,
                skills,
                installed,
                listed,
            } => {
                self.skills = skills;
                self.installed.insert(agent.clone(), installed);
                if let Some(listed) = listed {
                    self.listed.insert(agent.clone(), listed);
                }
                if agent == self.picks.agent {
                    self.relist();
                }
            }
            Done::SignedIn { agent, outcome } => match outcome {
                Ok(()) => self.say(&format!("signed in to {} · send your message again", agent::label(&agent))),
                Err(e) => self.say_error(&e),
            },
            Done::Loaded(Ok(loaded)) => {
                self.notice = None;
                match Picks::for_chat(&self.store, &loaded.chat, &self.connected, &Asked::default()) {
                    Ok(picks) => self.opened(*loaded, Some(picks)),
                    Err(e) => self.say_error(&sentence(&e)),
                }
            }
            Done::Loaded(Err(e)) => {
                self.notice = None;
                self.say_error(&e);
            }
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
        self.say_error(&failure.why);
    }

    /// The terminal changed size. A new height only moves what is on it up
    /// or down, and the next draw finds its place. A new width rewraps it,
    /// each terminal in its own way, so the rows can't be counted any more:
    /// everything is printed again once the width holds still. The same
    /// goes for a terminal now shorter than the live lines, whose top has
    /// scrolled out of reach.
    fn on_resize(&mut self, columns: usize, rows: usize) {
        if columns != self.size.0 || self.screen.live_rows() > rows {
            self.resized = Some(Instant::now());
        }
        self.size = (columns, rows);
        self.view.set_width(self.width());
    }

    /// Empties the terminal on the next draw and prints all of this run
    /// again, for the width the terminal has now.
    fn reprint(&mut self) {
        self.resized = None;
        let columns = self.width();
        self.commit = self.above.iter().flat_map(|make| make(columns)).collect();
        self.commit.extend(self.view.reprint());
        self.screen.wipe();
    }

    /// Before the terminal is handed on (to the shell, to an editor): a
    /// resize still waiting is dealt with now, since the rows on screen
    /// aren't where the last draw left them.
    fn settle(&mut self) -> io::Result<()> {
        if self.resized.is_some() {
            self.reprint();
            self.draw()?;
        }
        Ok(())
    }

    /// Prints lines of the app's own above the chat on screen, and keeps
    /// how they are made. `make` gives them for a width.
    fn put(&mut self, make: impl Fn(usize) -> Vec<Line> + Send + 'static) {
        self.commit.extend(make(self.width()));
        self.above.push(Box::new(make));
    }

    /// A line from the app in the chat.
    fn say(&mut self, text: &str) {
        let lines = self.view.note(text);
        self.commit.extend(lines);
    }

    fn say_error(&mut self, text: &str) {
        let lines = self.view.error(text);
        self.commit.extend(lines);
    }

    fn on_input(&mut self, event: Event) -> io::Result<Flow> {
        match event {
            Event::Resize(columns, rows) => self.on_resize(columns as usize, rows as usize),
            Event::Paste(text) => match &mut self.menu {
                Some((menu, _)) => menu.paste(&text),
                None => {
                    self.editor.insert(&text);
                    self.typed();
                }
            },
            Event::Key(key) if key.kind != KeyEventKind::Release => return self.on_key(key),
            _ => {}
        }
        Ok(Flow::Continue)
    }

    fn on_key(&mut self, key: KeyEvent) -> io::Result<Flow> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            // Ctrl+C closes a list, else clears what is typed, else stops the
            // turn, else quits on the second press.
            if self.menu.take().is_some() {
                // The list is closed: that is all this press does.
            } else if !self.editor.is_empty() {
                self.editor.clear();
                self.typed();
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

        // A list on screen takes every key.
        if let Some((menu, _)) = &mut self.menu {
            match menu.key(key) {
                Picked::Stay => {}
                Picked::Cancel => self.menu = None,
                Picked::Item(item) => {
                    if let Some((_, dialog)) = self.menu.take() {
                        self.picked(dialog, item);
                    }
                }
            }
            return Ok(Flow::Continue);
        }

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

        // Then the commands offered under the message box.
        let offer = self.offered().map(|(mark, matches)| {
            let at = self.offer_at.min(matches.len() - 1);
            // Enter takes the command the arrows are on when the user picked
            // it out, or when what is typed is the start of its name. One
            // found by a word in its description is only offered: what was
            // typed is sent as it is.
            let typed = &self.editor.text()[mark.len_utf8()..];
            let meant = self.offer_picked || commands::starts_with(matches[at], typed);
            (mark, matches.len(), at, matches[at].clone(), meant)
        });
        if let Some((mark, count, at, command, meant)) = offer {
            let fill = |app: &mut App| {
                app.editor.set_text(&format!("{mark}{} ", command.name));
                app.typed();
            };
            let step = |app: &mut App, to: usize| {
                app.offer_at = to;
                app.offer_picked = true;
            };
            match key.code {
                KeyCode::Up => step(self, if at == 0 { count - 1 } else { at - 1 }),
                KeyCode::Char('p') if ctrl => step(self, if at == 0 { count - 1 } else { at - 1 }),
                KeyCode::Down => step(self, (at + 1) % count),
                KeyCode::Char('n') if ctrl => step(self, (at + 1) % count),
                KeyCode::Tab => fill(self),
                KeyCode::Enter if !key.modifiers.is_empty() || !meant => return self.on_plain_key(key),
                // A skill, or a command that needs words after it, is filled
                // in to be finished; any other runs.
                KeyCode::Enter if mark == '$' || command.needs_more() => fill(self),
                KeyCode::Enter => {
                    self.editor.set_text(&format!("{mark}{}", command.name));
                    let text = self.editor.take();
                    self.typed();
                    return Ok(self.submit(text));
                }
                KeyCode::Esc => self.offer_closed = true,
                _ => return self.on_plain_key(key),
            }
            return Ok(Flow::Continue);
        }
        self.on_plain_key(key)
    }

    /// A key with no list, question or offer to take it: the message box's.
    fn on_plain_key(&mut self, key: KeyEvent) -> io::Result<Flow> {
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
                    self.typed();
                    if !text.trim().is_empty() {
                        return Ok(self.submit(text));
                    }
                }
                Outcome::Changed => self.typed(),
                Outcome::Ignored => {
                    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('d') && self.editor.is_empty() {
                        return Ok(Flow::Quit);
                    }
                }
            },
        }
        Ok(Flow::Continue)
    }

    /// The message box changed: the offer under it starts over.
    fn typed(&mut self) {
        self.offer_at = 0;
        self.offer_closed = false;
        self.offer_picked = false;
        // A command is being started: see that the list is fresh.
        if matches!(self.editor.text(), "/" | "$") && self.commands_asked.get(&self.picks.agent).is_none_or(|at| at.elapsed() > COMMANDS_AGE) {
            self.refresh_commands();
        }
    }

    /// The commands to offer under the message box, and the mark they start
    /// with: only while the start of a command is all that is typed.
    fn offered(&self) -> Option<(char, Vec<&Command>)> {
        if self.offer_closed || self.menu.is_some() || self.view.ask().is_some() {
            return None;
        }
        let (mark, typed) = commands::completing(&self.picks.agent, self.editor.text())?;
        let matches = commands::matching(if mark == '/' { &self.slash } else { &self.dollar }, typed);
        (!matches.is_empty()).then_some((mark, matches))
    }

    /// What the user sent: one of the terminal's own commands, or a message.
    fn submit(&mut self, text: String) -> Flow {
        if let Some((name, rest)) = commands::typed(&text) {
            if let Some(own) = commands::own(name) {
                return self.run_own(own, rest);
            }
            if let Some(why) = commands::screen_only(&self.picks.agent, &self.slash, &text) {
                self.say(&why);
                return Flow::Continue;
            }
        }
        self.send(text);
        Flow::Continue
    }

    fn run_own(&mut self, own: Own, rest: &str) -> Flow {
        match own {
            Own::Help => {
                let help = commands::help();
                let lines = self.view.own_lines(move |columns| help.lines().flat_map(|line| wrap(&Line::styled(line, DIM), columns)).collect());
                self.commit.extend(lines);
            }
            Own::Model if rest.is_empty() => self.open_model_menu(&self.picks.agent.clone()),
            Own::Model => self.pick_model_named(rest),
            Own::Mode if rest.is_empty() => self.open_mode_menu(),
            Own::Mode => match agents::mode_named(&self.picks.agent, rest) {
                Some(mode) => self.set_mode(mode),
                None => {
                    let listed = agents::modes(&self.picks.agent).iter().map(|(id, _)| *id).collect::<Vec<_>>().join(", ");
                    self.say(&format!("{} has no mode called {rest}. Its modes are: {listed}.", agent::label(&self.picks.agent)));
                }
            },
            Own::New if self.turn_running() => self.say("Stop the agent first (esc), then /new."),
            Own::New => self.new_chat(),
            Own::Chats if self.turn_running() => self.say("Stop the agent first (esc), then /chats."),
            Own::Chats => self.open_chats_menu(),
            Own::Rename if rest.is_empty() => self.say("Give the name: /rename <title>"),
            Own::Rename if !self.saved => self.say("Send a message first: a chat is named once it has one."),
            Own::Rename => match self.sessions.rename(&self.chat_id, rest) {
                Ok(()) => {
                    self.view.title = Some(rest.to_string());
                    self.say(&format!("named “{rest}”"));
                }
                Err(e) => self.say_error(&e),
            },
            Own::Login => self.login(),
            Own::Quit => return Flow::Quit,
        }
        Flow::Continue
    }

    /// Sends a message. Mid-turn it waits on screen until the agent takes it
    /// in; the core holds it until then.
    fn send(&mut self, text: String) {
        let message_id = uuid::Uuid::new_v4().to_string();
        self.fresh = false;
        if self.turn_running() {
            self.view.queue(&message_id, &text);
        } else {
            let lines = self.view.user_message(&text);
            self.commit.extend(lines);
            self.starting = true;
            self.turn_started = Some(Instant::now());
        }
        let sessions = self.sessions.clone();
        let (chat, project, picks) = (self.chat_id.clone(), self.project.clone(), self.picks.clone());
        let done = self.done.clone();
        // Starting an agent can take a while (a worktree brought back, say):
        // the screen stays live meanwhile.
        tauri::async_runtime::spawn(async move {
            let sent = sessions
                .send_message(&chat, &picks.agent, project, Some(picks.mode), Some(picks.model), Some(picks.effort), &text, &[], &message_id, &[])
                .await;
            if let Err(why) = sent {
                let _ = done.send(Done::Failed(Failure {
                    message: Some((message_id, text)),
                    why,
                }));
            }
        });
    }

    fn interrupt(&mut self) {
        // Nothing to stop yet when the agent is still starting; the next press finds it.
        let _ = self.sessions.interrupt(&self.chat_id);
    }

    /// Shift+Tab: the agent's next permission mode.
    fn next_mode(&mut self) {
        self.set_mode(agents::next_mode(&self.picks.agent, &self.picks.mode).to_string());
    }

    /// A running agent is switched at once; otherwise the next message
    /// starts it in the mode. Kept as the mode new chats start in.
    fn set_mode(&mut self, mode: String) {
        let _ = self.sessions.set_mode(&self.chat_id, &mode);
        agents::save_mode(&self.store, &mode);
        self.picks.mode = mode;
    }

    // ---- Chats ----

    /// Asks the chat's process to finish up, so the chat is free for the
    /// window and nothing of it runs on behind another chat.
    fn close_chat(&mut self) {
        if self.sessions.is_live(&self.chat_id) {
            self.sessions.close(&self.chat_id);
        }
    }

    /// Sets the chat that comes next apart from the one printed above it.
    /// Under the banner alone there is nothing to set it apart from.
    fn rule_off(&mut self) {
        if !self.fresh {
            self.put(|columns| vec![Line::empty(), render::rule(columns)]);
        }
        self.fresh = false;
    }

    /// What every chat on screen starts without. What the one before it
    /// printed stays above.
    fn clear_chat(&mut self, project: PathBuf) {
        let fresh = View::new(self.width(), &project.to_string_lossy());
        let before = std::mem::replace(&mut self.view, fresh).into_printed();
        self.above.push(Box::new(move |columns| before.lines(columns)));
        self.project = project;
        self.prompt = None;
        self.edited_plan = None;
        self.turn_started = None;
        self.starting = false;
        self.head = None;
    }

    /// `/new`: a new chat in the terminal's folder, with the picks as they are.
    fn new_chat(&mut self) {
        self.close_chat();
        self.chat_id = uuid::Uuid::new_v4().to_string();
        self.saved = false;
        self.clear_chat(self.home_project.clone());
        self.rule_off();
        self.say("new chat");
        self.refresh_head();
    }

    /// `/chats`: the project's other chats, newest first, to open one.
    fn open_chats_menu(&mut self) {
        match self.store.recent_chats(&self.home_project.to_string_lossy(), &self.chat_id, LISTED_CHATS) {
            Ok(chats) if chats.is_empty() => self.say("There are no other chats in this project yet."),
            Ok(chats) => {
                let menu = Menu::new("Open a chat", chat_items(&chats, now_ms()), "");
                self.menu = Some((menu, Dialog::Chats(chats)));
            }
            Err(e) => self.say_error(&e),
        }
    }

    /// Reads a saved chat off the loop; it comes back as `Done::Loaded`.
    fn open_saved(&mut self, chat: SessionRow) {
        // Said before the chat on screen is let go of.
        if let Err(e) = Picks::for_chat(&self.store, &chat, &self.connected, &Asked::default()) {
            self.say_error(&sentence(&e));
            return;
        }
        self.close_chat();
        self.notice = Some("Opening…".to_string());
        let (store, sessions, done) = (self.store.clone(), self.sessions.clone(), self.done.clone());
        tauri::async_runtime::spawn_blocking(move || {
            let _ = done.send(Done::Loaded(load(&store, &sessions, chat)));
        });
    }

    /// Puts a saved chat on screen: its last turns, and its state as it was
    /// left. `picks` is None for the chat the run started with, whose picks
    /// are set already.
    fn opened(&mut self, loaded: Loaded, picks: Option<Picks>) {
        let Loaded { chat, events, holder } = loaded;
        self.chat_id = chat.id.clone();
        self.saved = true;
        if let Some(picks) = picks {
            let moved = picks.agent != self.picks.agent;
            self.picks = picks;
            if moved {
                self.agent_changed();
            }
        }
        self.clear_chat(PathBuf::from(&chat.project_path));
        let (lines, earlier) = self.view.replay(&events, SHOWN_TURNS);
        self.view.title = Some(chat.title.clone());
        self.view.prs = chat.prs.clone();
        for said in self.view.said.clone() {
            self.editor.remember(&said);
        }

        self.rule_off();
        let title = clean(&chat.title);
        let about = format!("  {} · {}", short_id(&chat.id), age(now_ms(), chat.last_used_at));
        let more = !lines.is_empty();
        self.put(move |columns| heading(&title, &about, earlier, more, columns));
        self.commit.extend(lines);
        if let Some(holder) = holder {
            self.say(&chat_lock::busy_message(&holder));
        }
        self.sync_prompt();
        self.refresh_head();
    }

    // ---- Agent, model, effort, mode ----

    /// An agent's models as last listed. Empty until it has answered once.
    fn models_of(&self, agent: &str) -> &[ModelInfo] {
        self.models.get(agent).map(Vec::as_slice).unwrap_or_default()
    }

    /// The model the messages go out with, as the line under the box names it.
    fn model_shown(&self) -> Option<String> {
        let agent = &self.picks.agent;
        let model = match self.picks.model.as_str() {
            // The agent's own pick: what it said it runs, once it has.
            "default" => self.view.model.clone().filter(|model| !model.is_empty())?,
            model => agents::model_name(agent, self.models_of(agent), model),
        };
        Some(match self.picks.effort.as_str() {
            "default" => model,
            effort => format!("{model} ({effort})"),
        })
    }

    /// `/model`: the agent's models to pick from, and under them the other
    /// agents to move the chat to. The list shown is the last one read; it
    /// is read again meanwhile.
    fn open_model_menu(&mut self, agent: &str) {
        let models = listed_models(agent, self.models_of(agent));
        let others: Vec<String> = self.connected.iter().filter(|other| *other != agent).cloned().collect();
        let menu = Menu::new(model_title(agent, &models, None), model_items(&models, &others, &self.model_in_use(agent)), "");
        self.menu = Some((
            menu,
            Dialog::Model {
                agent: agent.to_string(),
                models,
                others,
            },
        ));
        self.refresh_models(agent);
    }

    /// The model picked for `agent`: the chat's when it runs on it, else the
    /// one last picked for it.
    fn model_in_use(&self, agent: &str) -> String {
        if agent == self.picks.agent { self.picks.model.clone() } else { agents::saved_model(&self.store, agent).0 }
    }

    fn open_effort_menu(&mut self, agent: String, model: &ModelInfo) {
        let in_use = if agent == self.picks.agent && model.value == self.picks.model {
            self.picks.effort.clone()
        } else {
            Some(agents::saved_model(&self.store, &agent).1).filter(|effort| model.efforts.contains(effort)).unwrap_or_else(|| "default".to_string())
        };
        let mut levels = vec!["default".to_string()];
        levels.extend(model.efforts.iter().cloned());
        let items = levels
            .iter()
            .map(|level| {
                let detail = match (&model.default_effort, level.as_str()) {
                    (Some(usual), "default") => format!("the model's own: {usual}"),
                    _ => String::new(),
                };
                Item {
                    current: *level == in_use,
                    ..Item::new(level.clone(), detail)
                }
            })
            .collect();
        let menu = Menu::new(format!("{} · effort", model.name), items, "");
        self.menu = Some((
            menu,
            Dialog::Effort {
                agent,
                model: model.value.clone(),
                levels,
            },
        ));
    }

    fn open_mode_menu(&mut self) {
        let agent = &self.picks.agent;
        let modes = agents::modes(agent);
        let items = modes
            .iter()
            .map(|(id, label)| Item {
                current: *id == self.picks.mode,
                ..Item::new(*label, if id == label { "" } else { *id })
            })
            .collect();
        let menu = Menu::new(format!("{} · mode", agent::label(agent)), items, "");
        self.menu = Some((menu, Dialog::Mode(modes.iter().map(|(id, _)| id.to_string()).collect())));
    }

    /// What was picked from the list on screen.
    fn picked(&mut self, dialog: Dialog, item: usize) {
        match dialog {
            Dialog::Chats(mut chats) => {
                if item < chats.len() {
                    self.open_saved(chats.swap_remove(item));
                }
            }
            Dialog::Model { agent, models, others } => match models.get(item) {
                Some(model) if model.efforts.is_empty() => self.set_model(agent, model.value.clone(), "default".to_string()),
                Some(model) => self.open_effort_menu(agent, model),
                None => {
                    if let Some(other) = others.get(item - models.len()) {
                        self.open_model_menu(other);
                    }
                }
            },
            Dialog::Effort { agent, model, levels } => {
                if let Some(level) = levels.get(item) {
                    self.set_model(agent, model, level.clone());
                }
            }
            Dialog::Mode(modes) => {
                if let Some(mode) = modes.get(item) {
                    self.set_mode(mode.clone());
                }
            }
        }
    }

    /// `/model <name>`: the model of the chat's agent that goes by `name`.
    fn pick_model_named(&mut self, name: &str) {
        let agent = self.picks.agent.clone();
        let models = listed_models(&agent, self.models_of(&agent));
        let wanted = name.to_lowercase();
        let is = |model: &&ModelInfo| model.value.to_lowercase() == wanted || model.name.to_lowercase() == wanted;
        let holds = |model: &&ModelInfo| model.value.to_lowercase().contains(&wanted) || model.name.to_lowercase().contains(&wanted);
        let found = models.iter().find(is).or_else(|| {
            let mut held = models.iter().filter(holds);
            // Part of a name is enough when only one model has it.
            held.next().filter(|_| held.next().is_none())
        });
        match found {
            Some(model) => {
                let effort = Some(self.picks.effort.clone()).filter(|effort| model.efforts.contains(effort)).unwrap_or_else(|| "default".to_string());
                self.set_model(agent, model.value.clone(), effort);
            }
            // Nothing to check it against: the agent says so if it has no such model.
            None if models.is_empty() => self.set_model(agent, name.to_string(), "default".to_string()),
            None => self.say(&format!("{} has no model that goes by {name}. /model lists them.", agent::label(&agent))),
        }
    }

    /// Takes a model (and with it, maybe another agent) for the messages
    /// from here on. A running agent is switched at once; a chat moves to
    /// another agent with its next message, which the core hands over.
    fn set_model(&mut self, agent: String, model: String, effort: String) {
        let moved = agent != self.picks.agent;
        if moved {
            let usual = agents::saved_mode(&self.store).unwrap_or_else(|| agents::default_mode(&agent).to_string());
            self.picks.mode = if self.saved { agents::started_mode(&agent, &usual) } else { agents::mode_for(&agent, &self.picks.mode, &usual) };
            self.picks.agent = agent;
        }
        self.picks.model = model;
        self.picks.effort = effort;
        if moved {
            self.agent_changed();
        } else {
            let _ = self.sessions.set_model(&self.chat_id, &self.picks.model);
            let _ = self.sessions.set_effort(&self.chat_id, &self.picks.effort);
        }
        // What the agent said it runs was said of the model before.
        self.view.model = None;
        agents::save_model(&self.store, &self.picks);
        let agent = &self.picks.agent;
        let mut words = format!("{} · {}", agent::label(agent), agents::model_name(agent, self.models_of(agent), &self.picks.model));
        if self.picks.effort != "default" {
            words.push_str(&format!(" · {} effort", self.picks.effort));
        }
        if moved && self.saved {
            words.push_str(" · from your next message");
        }
        self.notice = Some(words);
    }

    /// The chat is on another agent now: its commands are others.
    fn agent_changed(&mut self) {
        self.relist();
        self.refresh_commands();
        if self.models_of(&self.picks.agent).is_empty() {
            self.refresh_models(&self.picks.agent.clone());
        }
    }

    fn on_models(&mut self, agent: String, models: Result<Vec<ModelInfo>, String>) {
        self.asking_models.remove(&agent);
        let failed = match models {
            Ok(mut list) if !list.is_empty() => {
                // Cursor says a model's effort levels only for the ones asked
                // about: the levels read before stay known.
                if agent == CURSOR {
                    for model in list.iter_mut().filter(|model| model.efforts.is_empty()) {
                        if let Some(known) = self.models_of(&agent).iter().find(|known| known.value == model.value) {
                            model.efforts = known.efforts.clone();
                            model.default_effort = known.default_effort.clone();
                        }
                    }
                }
                agents::cache_models(&self.store, &agent, &list);
                self.models.insert(agent.clone(), list);
                None
            }
            Ok(_) => Some("it listed none".to_string()),
            Err(e) => Some(e),
        };
        // The list on screen, if it is this agent's, is the new one.
        let in_use = self.model_in_use(&agent);
        let fresh = listed_models(&agent, self.models_of(&agent));
        if let Some((menu, Dialog::Model { agent: shown, models, others })) = &mut self.menu
            && *shown == agent
        {
            menu.retitle(model_title(&agent, &fresh, failed.as_deref()));
            menu.set_items(model_items(&fresh, others, &in_use));
            *models = fresh;
        }
    }

    // ---- Off the loop ----

    /// Reads which branch the chat's folder is on. The folder is the
    /// chat's worktree when it has one that is there.
    fn refresh_head(&mut self) {
        let (store, chat, project, done) = (self.store.clone(), self.chat_id.clone(), self.project.clone(), self.done.clone());
        tauri::async_runtime::spawn_blocking(move || {
            let worktree = store.session(&chat).ok().flatten().and_then(|row| row.work_path).map(PathBuf::from).filter(|path| path.is_dir());
            let head = worktree::head_of(&worktree.unwrap_or(project)).map(|(branch, commit)| branch.unwrap_or_else(|| commit.chars().take(7).collect()));
            let _ = done.send(Done::Head(head));
        });
    }

    /// Asks the chat's agent for its commands here. What is on disk comes
    /// back at once; the agent's own answer takes a second or a few.
    fn refresh_commands(&mut self) {
        let agent = self.picks.agent.clone();
        self.commands_asked.insert(agent.clone(), Instant::now());
        let (skills, agents, folder, done) = (self.sessions.skills().clone(), self.agents.clone(), self.project.clone(), self.done.clone());
        tauri::async_runtime::spawn_blocking(move || {
            let installed = skills::discover_installed(&agent, &folder);
            let _ = done.send(Done::Commands {
                agent: agent.clone(),
                skills: skills.list(),
                installed: installed.clone(),
                listed: None,
            });
            let Ok((adapter, binary)) = agents.get(&agent) else { return };
            // Every agent lists some; none means it wasn't ready.
            if let Ok(mut listed) = adapter.list_commands(&binary, &folder)
                && !listed.is_empty()
            {
                skills::merge_installed(&mut listed, installed.clone());
                let _ = done.send(Done::Commands {
                    agent,
                    skills: skills.list(),
                    installed,
                    listed: Some(listed),
                });
            }
        });
    }

    /// What `/` and `$` offer, from the lists as they stand.
    fn relist(&mut self) {
        let agent = &self.picks.agent;
        let listed = self.listed.get(agent).map(Vec::as_slice).unwrap_or_default();
        let installed = self.installed.get(agent).map(Vec::as_slice).unwrap_or_default();
        self.slash = commands::slash_commands(agent, &self.skills, listed, installed);
        self.dollar = commands::dollar_skills(agent, &self.skills, listed, installed);
    }

    /// Asks an agent for its models. It takes seconds, and starts the
    /// agent's program: once at a time for each.
    fn refresh_models(&mut self, agent: &str) {
        let Ok((adapter, binary)) = self.agents.get(agent) else { return };
        if !self.asking_models.insert(agent.to_string()) {
            return;
        }
        // Cursor takes a second a model to say its effort levels: only the
        // one in use is asked about.
        let efforts_for = (agent == CURSOR).then(|| vec![self.model_in_use(agent)]);
        let (agent, done) = (agent.to_string(), self.done.clone());
        tauri::async_runtime::spawn_blocking(move || {
            let models = adapter.list_models(&binary, efforts_for.as_deref());
            let _ = done.send(Done::Models { agent, models });
        });
    }

    /// `/login`: the agent's own sign-in, which opens the browser.
    fn login(&mut self) {
        let agent = self.picks.agent.clone();
        match self.agents.get(&agent) {
            Ok((adapter, binary)) => {
                self.say(&format!("signing in to {} · finish it in the browser", agent::label(&agent)));
                let done = self.done.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let outcome = adapter.sign_in(&binary);
                    let _ = done.send(Done::SignedIn { agent, outcome });
                });
            }
            Err(e) => self.say_error(&e),
        }
    }

    // ---- Questions ----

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
                    self.say_error(&e);
                }
            }
            Reply::Worktree(choice) => {
                let sessions = self.sessions.clone();
                let (chat, request) = (self.chat_id.clone(), ask.request_id.clone());
                let done = self.done.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(why) = sessions.choose_worktree(&chat, &request, choice).await {
                        let _ = done.send(Done::Failed(Failure { message: None, why }));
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
            Err(e) => self.say_error(&e),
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

        self.settle()?;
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

    // ---- Drawing ----

    fn draw(&mut self) -> io::Result<()> {
        // Mid-resize the terminal is still rewrapping what it holds.
        if self.resized.is_some() {
            return Ok(());
        }
        let width = self.width();
        let rows = self.size.1;
        // The terminal's tab is named after the chat.
        let title = match self.view.title.as_deref().filter(|title| !title.trim().is_empty()) {
            Some(title) => format!("{title} · tilde"),
            None => "tilde".to_string(),
        };
        if self.titled.as_deref() != Some(title.as_str()) {
            self.screen.set_title(&title)?;
            self.titled = Some(title);
        }

        // A gap between what is printed for good and what is live.
        let mut live: Vec<Line> = vec![Line::empty()];
        live.extend(self.view.live(rows.saturating_sub(14).clamp(2, 10)));
        let ask = self.view.ask();
        if self.turn_running() && ask.is_none() {
            live.push(self.spinner_line());
        }
        live.push(render::rule(width));
        // The cursor sits in the message box; a list has none.
        let mut cursor = None;
        if let Some((menu, _)) = &self.menu {
            live.extend(menu.lines(width, rows.saturating_sub(12).clamp(3, 12)));
            live.push(render::rule(width));
            live.push(self.status_line(width));
        } else {
            if let (Some(prompt), Some(ask)) = (&self.prompt, ask) {
                live.extend(prompt.lines(ask, self.view.root(), width, rows.saturating_sub(16).clamp(3, 30)));
            }
            let layout = self.editor.layout(width, "> ", "  ");
            cursor = Some((live.len() + layout.cursor.0, layout.cursor.1));
            live.extend(layout.lines.iter().map(|line| Line::plain(line.as_str())));
            live.push(render::rule(width));
            match self.offered() {
                Some((mark, matches)) => live.extend(menu::offered(&matches, self.offer_at.min(matches.len() - 1), mark, width)),
                None => live.push(self.status_line(width)),
            }
        }

        // Never taller than the terminal: going up to its top would stop short.
        let cut = render::keep_last(&mut live, rows.saturating_sub(1).max(3));
        let cursor = cursor.map(|(row, column)| (row.saturating_sub(cut), column));
        let commit = std::mem::take(&mut self.commit);
        self.screen.draw(&commit, &live, cursor)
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
            Span::new(format!("{} ", SPINNER[self.frame % SPINNER.len()]), Style::PLAIN.fg(Color::Accent)),
            Span::new(format!("{verb}… {clock} · esc to stop"), DIM),
        ])
    }

    /// Under the message box: the agent, its model and mode, how full the
    /// context is, the branch, the chat's pull request, and a usage limit
    /// that is nearly spent. A notice takes its place until the next key.
    fn status_line(&self, width: usize) -> Line {
        if let Some(notice) = &self.notice {
            return Line::styled(clip(notice, width), Style::PLAIN.fg(Color::Yellow));
        }
        let agent = &self.picks.agent;
        let mut parts = vec![agent::label(agent).to_string()];
        parts.extend(self.model_shown());
        let mode = agents::mode_label(agent, &self.picks.mode);
        // The keys are the question's while one waits.
        let asked = self.menu.is_some() || self.view.ask().is_some_and(|ask| ask.kind != AskKind::Worktree);
        parts.push(if asked { mode } else { format!("{mode} (shift+tab)") });
        if let Some((used, max)) = self.view.context.filter(|(_, max)| *max > 0) {
            parts.push(format!("{}% context", used * 100 / max));
        }
        parts.extend(self.head.clone());
        parts.extend(pr_words(&self.view.prs));
        status(&parts, usage_warning(&self.view.usage).as_deref(), width)
    }
}

/// The columns text may fill in a terminal of `size`.
fn columns(size: (usize, usize)) -> usize {
    size.0.saturating_sub(1).max(20)
}

/// What a saved chat opens under: its title, with its ID and age (`about`),
/// and how many of its messages are left out. `more`: the chat follows.
fn heading(title: &str, about: &str, earlier: usize, more: bool, columns: usize) -> Vec<Line> {
    let title = clip(title, columns.saturating_sub(width(about)).max(8));
    let mut lines = vec![Line::new(vec![Span::new(title, Style::PLAIN.bold()), Span::new(about, DIM)])];
    if earlier > 0 {
        let plural = if earlier == 1 { "" } else { "s" };
        lines.push(Line::styled(format!("{earlier} earlier message{plural} not shown"), DIM));
    }
    if more {
        lines.push(Line::empty());
    }
    lines
}

/// Reads a saved chat for the screen. A long chat is a lot of rows: call it
/// off the loop.
fn load(store: &Store, sessions: &SessionManager, chat: SessionRow) -> Result<Box<Loaded>, String> {
    let events = store.events(&chat.id)?;
    let holder = sessions.held_elsewhere(&chat.id);
    Ok(Box::new(Loaded { chat, events, holder }))
}

/// An error worded for the command line ("this chat runs on…"), as a
/// sentence in the chat.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The project's chats as the list shows them: the title, then when it was
/// last used, its agent, and the start of its ID.
fn chat_items(chats: &[SessionRow], now: i64) -> Vec<Item> {
    chats
        .iter()
        .map(|chat| {
            let agent = if agent::ALL.contains(&chat.agent.as_str()) { agent::label(&chat.agent) } else { chat.agent.as_str() };
            Item::new(chat.title.clone(), format!("{} · {agent} · {}", age(now, chat.last_used_at), short_id(&chat.id)))
        })
        .collect()
}

/// An agent's models as the menu lists them: with the agent's own pick
/// first, when the agent lists no such entry itself. Empty while the agent
/// hasn't listed any.
fn listed_models(agent: &str, models: &[ModelInfo]) -> Vec<ModelInfo> {
    let mut out = Vec::new();
    if !models.is_empty() && !models.iter().any(|model| model.value == "default") {
        out.push(ModelInfo {
            value: "default".to_string(),
            name: agents::model_name(agent, &[], "default"),
            detail: Some(format!("{}'s own pick", agent::label(agent))),
            efforts: Vec::new(),
            default_effort: None,
        });
    }
    out.extend(models.iter().cloned());
    out
}

/// The model menu's heading: the agent, and how its list stands.
fn model_title(agent: &str, models: &[ModelInfo], failed: Option<&str>) -> String {
    let agent = agent::label(agent);
    match (models.is_empty(), failed) {
        (false, _) => format!("{agent} · model"),
        (true, None) => format!("{agent} · asking for its models…"),
        (true, Some(why)) => format!("{agent} · couldn't list its models: {}", why.lines().next().unwrap_or_default()),
    }
}

/// The model menu's rows: the models, then each other agent to move to.
fn model_items(models: &[ModelInfo], others: &[String], in_use: &str) -> Vec<Item> {
    let models = models.iter().map(|model| Item {
        current: model.value == in_use,
        ..Item::new(model.name.clone(), model.detail.clone().unwrap_or_default())
    });
    let others = others.iter().map(|agent| Item::new(format!("→ {}", agent::label(agent)), "another agent"));
    models.chain(others).collect()
}

/// A chat's pull requests in a few words, like "PR #42 merged": the latest
/// of those in the state that counts (`worktree::summary`).
fn pr_words(prs: &[PrInfo]) -> Option<String> {
    let state = worktree::summary(prs)?;
    let pr = prs.iter().rev().find(|pr| pr.state == state)?;
    Some(format!("PR #{} {state}", pr.number))
}

/// The usage limit that is nearly spent, the fullest first: "5h limit 93% used".
fn usage_warning(usage: &[(String, f64)]) -> Option<String> {
    let (window, spent) = usage.iter().filter(|(_, spent)| *spent >= NEARLY_SPENT).max_by(|a, b| a.1.total_cmp(&b.1))?;
    // The limits as Settings names them in the window.
    let name = match window.as_str() {
        "five_hour" => "5h".to_string(),
        "seven_day" => "weekly".to_string(),
        "seven_day_opus" => "weekly opus".to_string(),
        "seven_day_sonnet" => "weekly sonnet".to_string(),
        "seven_day_overage_included" => "weekly fable".to_string(),
        other => other.replace('_', " "),
    };
    Some(format!("{name} limit {}% used", (spent * 100.0).round().min(100.0) as u64))
}

/// The line under the message box: `parts` joined, cut to what fits beside
/// the warning, which is never the part cut.
fn status(parts: &[String], warning: Option<&str>, columns: usize) -> Line {
    let words = parts.join(" · ");
    match warning {
        Some(warning) if width(warning) + 12 <= columns => {
            let room = columns - width(warning) - 3;
            Line::new(vec![Span::new(format!("{} · ", clip(&words, room)), DIM), Span::new(warning, Style::PLAIN.fg(Color::Yellow))])
        }
        Some(warning) => Line::styled(clip(warning, columns), Style::PLAIN.fg(Color::Yellow)),
        None => Line::styled(clip(&words, columns), DIM),
    }
}

/// Seconds as a clock reads them: "42s", "3m 05s".
fn elapsed(seconds: u64) -> String {
    if seconds < 60 { format!("{seconds}s") } else { format!("{}m {:02}s", seconds / 60, seconds % 60) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{CLAUDE, CODEX};

    #[test]
    fn the_clock_reads_seconds_then_minutes() {
        assert_eq!(elapsed(42), "42s");
        assert_eq!(elapsed(185), "3m 05s");
    }

    fn model(value: &str, name: &str) -> ModelInfo {
        ModelInfo {
            value: value.into(),
            name: name.into(),
            detail: None,
            efforts: Vec::new(),
            default_effort: None,
        }
    }

    #[test]
    fn the_model_menu_lists_the_agents_own_pick_first_and_other_agents_last() {
        // An agent that lists its default is shown as it lists it.
        let claude = [model("default", "Default (Fable 5.2)"), model("opus", "Opus 5.5")];
        assert_eq!(listed_models(CLAUDE, &claude), claude);
        // One that doesn't gets the entry, under the name the window gives it.
        let cursor = listed_models(CURSOR, &[model("gpt-9", "GPT-9")]);
        assert_eq!(cursor.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Auto", "GPT-9"]);
        assert_eq!(cursor[0].value, "default");
        // Nothing listed yet: nothing to pick, and the heading says why.
        assert!(listed_models(CODEX, &[]).is_empty());
        assert_eq!(model_title(CODEX, &[], None), "Codex · asking for its models…");
        assert_eq!(model_title(CODEX, &[], Some("not signed in\nmore")), "Codex · couldn't list its models: not signed in");
        assert_eq!(model_title(CODEX, &cursor, Some("failed")), "Codex · model");

        let items = model_items(&claude, &[CODEX.to_string()], "opus");
        assert_eq!(items.iter().map(|item| item.label.as_str()).collect::<Vec<_>>(), ["Default (Fable 5.2)", "Opus 5.5", "→ Codex"]);
        assert_eq!(items.iter().map(|item| item.current).collect::<Vec<_>>(), [false, true, false]);
    }

    #[test]
    fn the_status_line_keeps_the_warning_and_cuts_the_rest() {
        let parts = ["Claude Code".to_string(), "ask before edits".to_string(), "40% context".to_string(), "main".to_string()];
        assert_eq!(status(&parts, None, 80).text(), "Claude Code · ask before edits · 40% context · main");
        assert_eq!(status(&parts, None, 30).text(), "Claude Code · ask before edit…");
        let warned = status(&parts, Some("5h limit 93% used"), 50);
        assert!(warned.text().ends_with(" · 5h limit 93% used") && warned.width() <= 50, "{:?}", warned.text());
        assert_eq!(status(&parts, Some("5h limit 93% used"), 24).text(), "5h limit 93% used");
        for columns in [20, 29, 30, 44, 80] {
            assert!(status(&parts, Some("5h limit 93% used"), columns).width() <= columns);
        }
    }

    #[test]
    fn a_limit_is_flagged_only_when_nearly_spent_and_the_fullest_wins() {
        let usage = |list: &[(&str, f64)]| list.iter().map(|(window, spent)| (window.to_string(), *spent)).collect::<Vec<_>>();
        assert_eq!(usage_warning(&usage(&[("five_hour", 0.5), ("seven_day", 0.89)])), None);
        assert_eq!(usage_warning(&usage(&[("five_hour", 0.93), ("seven_day", 0.2)])).as_deref(), Some("5h limit 93% used"));
        assert_eq!(usage_warning(&usage(&[("five_hour", 0.93), ("seven_day_opus", 1.2)])).as_deref(), Some("weekly opus limit 100% used"));
        assert_eq!(usage_warning(&usage(&[("some_new_limit", 0.95)])).as_deref(), Some("some new limit limit 95% used"));
    }

    #[test]
    fn the_pull_request_shown_is_the_latest_in_the_state_that_counts() {
        let pr = |number: i64, state: &str| PrInfo {
            number,
            state: state.into(),
            url: String::new(),
            head: String::new(),
            branch: String::new(),
        };
        assert_eq!(pr_words(&[]), None);
        assert_eq!(pr_words(&[pr(1, "merged"), pr(2, "open"), pr(3, "closed")]).as_deref(), Some("PR #2 open"));
        assert_eq!(pr_words(&[pr(1, "merged"), pr(4, "merged")]).as_deref(), Some("PR #4 merged"));
    }

    #[test]
    fn a_chat_is_listed_by_its_title_with_when_and_who_beside_it() {
        let chat = SessionRow {
            id: "a1b2c3d4-0000".into(),
            project_path: "/repo".into(),
            title: "Fix the test".into(),
            mode: "default".into(),
            model: "default".into(),
            effort: "default".into(),
            agent_session_id: None,
            last_used_at: 0,
            work_path: None,
            branch: None,
            wt_status: None,
            prs: Vec::new(),
            trashed_at: None,
            agent: CODEX.into(),
            former_paths: Vec::new(),
            pinned_at: None,
        };
        let items = chat_items(&[chat], 2 * 3_600_000);
        assert_eq!(items, [Item::new("Fix the test", "2 hours ago · Codex · a1b2c3d4")]);
    }

    #[test]
    fn an_error_from_the_command_line_reads_as_a_sentence_in_the_chat() {
        assert_eq!(sentence("this chat runs on Codex."), "This chat runs on Codex.");
        assert_eq!(sentence(""), "");
    }

    // ---- The chat itself, with a stand-in agent and nothing drawn ----

    use crate::home::Home;
    use crate::sessions::tests::Fake;

    struct Rig {
        app: App,
        fake: Arc<Fake>,
        store: Arc<Store>,
        events: mpsc::UnboundedReceiver<Envelope>,
        came_back: mpsc::UnboundedReceiver<Done>,
        dir: PathBuf,
    }

    /// The app over a scratch store, with the stand-in agent playing every
    /// agent in `connected`. `seed` runs on the store before the app reads it.
    fn rig_with(connected: &[&str], seed: impl FnOnce(&Store)) -> Rig {
        let dir = std::env::temp_dir().join(format!("tilde-cli-app-{}", uuid::Uuid::new_v4()));
        let store = Arc::new(Store::open(&dir).unwrap());
        seed(&store);
        let fake = Arc::new(Fake::default());
        let agents = Agents::default();
        for agent in connected {
            agents.add(agent, fake.clone(), Some(PathBuf::from(agent)));
        }
        let connected: Vec<String> = connected.iter().map(|agent| agent.to_string()).collect();
        let core = Core::with(store.clone(), agents, connected, dir.clone(), Home::new(dir.join("home")));
        let picks = Picks::for_new(&store, &core.connected, &Asked::default()).unwrap();
        let mut app = App::new(core.store, core.sessions, core.agents, core.connected, dir.join("repo"), picks);
        let came_back = app.came_back.take().unwrap();
        Rig {
            app,
            fake,
            store,
            events: core.events,
            came_back,
            dir,
        }
    }

    fn rig(connected: &[&str]) -> Rig {
        rig_with(connected, |_| {})
    }

    impl Rig {
        /// What was printed since the last look.
        fn printed(&mut self) -> String {
            std::mem::take(&mut self.app.commit).iter().map(Line::text).collect::<Vec<_>>().join("\n")
        }

        /// Waits until `ready`, taking in what the agent says and what comes
        /// back from off the loop meanwhile, as the loop does.
        async fn until(&mut self, what: &str, ready: impl Fn(&Rig) -> bool) {
            for _ in 0..500 {
                while let Ok(envelope) = self.events.try_recv() {
                    self.app.on_envelope(envelope);
                }
                while let Ok(done) = self.came_back.try_recv() {
                    self.app.on_done(done);
                }
                if ready(self) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("never happened: {what}");
        }

        /// The stand-in agent ends its turn.
        async fn turn_ends(&mut self) {
            self.fake.says(AgentEvent::TurnEnded { ok: true, duration_ms: None });
            self.fake.says(AgentEvent::Status { state: SessionState::Idle });
            self.until("the turn ended", |rig| !rig.app.turn_running()).await;
        }

        fn key(&mut self, code: KeyCode) -> Flow {
            self.app.on_key(KeyEvent::new(code, KeyModifiers::NONE)).unwrap()
        }

        fn type_in(&mut self, text: &str) {
            for c in text.chars() {
                self.key(KeyCode::Char(c));
            }
        }

        fn pick(&mut self, item: usize) {
            let (_, dialog) = self.app.menu.take().expect("a list is on screen");
            self.app.picked(dialog, item);
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[tokio::test]
    async fn the_terminals_own_commands_run_here_and_any_other_goes_to_the_agent() {
        let mut rig = rig(&[CLAUDE]);
        assert!(rig.app.submit("/mode plan".into()) == Flow::Continue);
        assert_eq!(rig.app.picks.mode, "plan");
        rig.app.submit("/mode auto-accept edits".into());
        assert_eq!(rig.app.picks.mode, "acceptEdits");
        // The mode is kept for the next chat; plan never was.
        assert_eq!(agents::saved_mode(&rig.store).as_deref(), Some("acceptEdits"));
        rig.app.submit("/mode nonsense".into());
        assert!(rig.printed().contains("Claude Code has no mode called nonsense"));
        rig.app.submit("/help".into());
        assert!(rig.printed().contains("/chats"));
        rig.app.submit("/rename Mine".into());
        assert!(rig.printed().contains("Send a message first"));
        assert!(rig.app.submit("/quit".into()) == Flow::Quit);
        assert!(rig.app.submit("/exit".into()) == Flow::Quit);
        assert!(rig.fake.told().is_empty(), "none of those is the agent's business");

        // A command that isn't the terminal's is a message like any other.
        rig.app.submit("/compact now".into());
        rig.until("the message went out", |rig| !rig.fake.told().is_empty()).await;
        assert_eq!(rig.fake.told(), ["say /compact now"]);
        // Set apart from the notes above it.
        assert_eq!(rig.printed(), "\n› /compact now");
        rig.turn_ends().await;

        // Once the chat is saved it can be named.
        rig.app.submit("/rename Mine".into());
        assert_eq!(rig.store.session(&rig.app.chat_id).unwrap().unwrap().title, "Mine");
        assert_eq!(rig.app.view.title.as_deref(), Some("Mine"));
    }

    #[tokio::test]
    async fn a_command_of_the_agents_own_screen_is_caught_not_sent() {
        let mut rig = rig(&[CODEX]);
        rig.app.submit("/diff".into());
        assert_eq!(rig.printed(), "· /diff only works in Codex's own program.");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(rig.fake.told().is_empty());
        assert!(!rig.app.turn_running());
    }

    #[tokio::test]
    async fn enter_runs_the_command_typed_and_sends_what_only_a_description_matched() {
        let mut rig = rig(&[CLAUDE]);
        let listed = vec![CommandInfo {
            name: "zzreview".into(),
            description: "Looks at the zzqword changes".into(),
            hint: None,
            aliases: Vec::new(),
            skill: false,
        }];
        rig.app.on_done(Done::Commands {
            agent: CLAUDE.into(),
            skills: Vec::new(),
            installed: Vec::new(),
            listed: Some(listed),
        });

        // The start of one of the terminal's own: Enter runs it.
        rig.type_in("/mod");
        assert_eq!(rig.app.offered().map(|(_, matches)| matches[0].name.clone()).as_deref(), Some("mode"));
        rig.key(KeyCode::Enter);
        assert!(matches!(rig.app.menu, Some((_, Dialog::Mode(_)))));
        assert!(rig.app.editor.is_empty());
        rig.key(KeyCode::Esc);
        assert!(rig.app.menu.is_none());

        // Tab fills a command in to be finished.
        rig.type_in("/ren");
        rig.key(KeyCode::Tab);
        assert_eq!(rig.app.editor.text(), "/rename ");
        assert!(rig.app.offered().is_none());
        rig.app.editor.clear();

        // Offered for a word in its description only: what was typed is sent.
        rig.type_in("/zzqword");
        assert_eq!(rig.app.offered().map(|(_, matches)| matches[0].name.clone()).as_deref(), Some("zzreview"));
        rig.key(KeyCode::Enter);
        rig.until("the message went out", |rig| !rig.fake.told().is_empty()).await;
        assert_eq!(rig.fake.told(), ["say /zzqword"]);
        rig.turn_ends().await;

        // Picked out with the arrows, it is the command meant.
        rig.type_in("/zzqword");
        rig.key(KeyCode::Down);
        rig.key(KeyCode::Enter);
        rig.until("the command went out", |rig| rig.fake.told().len() == 2).await;
        assert_eq!(rig.fake.told()[1], "say /zzreview");
    }

    #[tokio::test]
    async fn a_model_of_another_agent_moves_the_chat_there_with_the_next_message() {
        let gpt = ModelInfo {
            efforts: vec!["low".into(), "high".into()],
            default_effort: Some("low".into()),
            ..model("gpt-9", "GPT-9")
        };
        let mut rig = rig_with(&[CLAUDE, CODEX], |store| agents::cache_models(store, CODEX, &[gpt]));
        rig.app.submit("/mode acceptEdits".into());
        rig.app.submit("first".into());
        rig.until("the message went out", |rig| !rig.fake.told().is_empty()).await;
        rig.turn_ends().await;
        let chat = rig.app.chat_id.clone();
        assert_eq!(rig.store.session(&chat).unwrap().unwrap().agent, CLAUDE);

        // Claude Code's models aren't listed yet: only the other agent is offered.
        rig.app.submit("/model".into());
        assert!(matches!(&rig.app.menu, Some((_, Dialog::Model { agent, models, .. })) if agent == CLAUDE && models.is_empty()));
        rig.pick(0);
        // Codex's list, as last read: its own pick, then its models.
        assert!(matches!(&rig.app.menu, Some((_, Dialog::Model { agent, models, .. })) if agent == CODEX && models.len() == 2));
        rig.pick(1);
        assert!(matches!(&rig.app.menu, Some((_, Dialog::Effort { levels, .. })) if levels == &["default", "low", "high"]));
        rig.pick(2);
        assert!(rig.app.menu.is_none());
        // A chat that has started takes the new agent's own default mode.
        let picks = Picks { agent: CODEX.into(), model: "gpt-9".into(), effort: "high".into(), mode: "default".into() };
        assert_eq!(rig.app.picks, picks);
        assert!(rig.app.notice.as_deref().is_some_and(|notice| notice.contains("Codex · GPT-9 · high effort · from your next message")));
        // Kept for the next chat, with the mode the user picked.
        let next = Picks::for_new(&rig.store, &rig.app.connected, &Asked::default()).unwrap();
        assert_eq!((next.agent.as_str(), next.model.as_str(), next.effort.as_str()), (CODEX, "gpt-9", "high"));

        rig.app.submit("second".into());
        // The agent, the model and the effort are each written on their own.
        rig.until("the chat moved, with its model and effort", |rig| {
            let row = rig.store.session(&rig.app.chat_id).unwrap().unwrap();
            (row.agent.as_str(), row.model.as_str(), row.effort.as_str()) == (CODEX, "gpt-9", "high")
        })
        .await;
        assert_eq!(rig.app.chat_id, chat);
        rig.until("the switch is marked in the chat", |rig| rig.app.view.agent.as_deref() == Some(CODEX)).await;
        assert!(rig.printed().contains("→ Codex"));
    }

    #[tokio::test]
    async fn a_model_can_be_named_and_part_of_a_name_is_enough_when_one_has_it() {
        let models = [model("default", "Default (Fable 5.2)"), model("opus", "Opus 5.5"), model("sonnet", "Sonnet 5.5"), model("sonnet-old", "Sonnet 5")];
        let mut rig = rig_with(&[CLAUDE], |store| agents::cache_models(store, CLAUDE, &models));
        rig.app.submit("/model opus".into());
        assert_eq!(rig.app.picks.model, "opus");
        assert_eq!(rig.app.model_shown().as_deref(), Some("Opus 5.5"));
        rig.app.submit("/model Sonnet 5.5".into());
        assert_eq!(rig.app.picks.model, "sonnet");
        // Two models have "sonn" in them: neither is picked.
        rig.app.submit("/model sonn".into());
        assert_eq!(rig.app.picks.model, "sonnet");
        assert!(rig.printed().contains("no model that goes by sonn"));
        rig.app.submit("/model fable".into());
        assert_eq!(rig.app.picks.model, "default");
        // The agent's own pick is named once the agent says what it runs.
        assert_eq!(rig.app.model_shown(), None);
    }

    #[tokio::test]
    async fn login_runs_the_agents_own_sign_in_and_says_how_it_went() {
        let mut rig = rig(&[CLAUDE]);
        rig.app.submit("/login".into());
        assert!(rig.printed().contains("signing in to Claude Code"));
        rig.until("the sign-in came back", |rig| !rig.app.commit.is_empty()).await;
        assert!(rig.printed().contains("signed in to Claude Code"));
        assert!(rig.fake.told().is_empty());
    }

    #[tokio::test]
    async fn a_new_chat_and_another_chat_are_opened_only_between_turns() {
        let mut rig = rig(&[CLAUDE]);
        rig.app.submit("/chats".into());
        assert!(rig.printed().contains("no other chats in this project yet"));

        rig.app.submit("first question".into());
        rig.until("the message went out", |rig| !rig.fake.told().is_empty()).await;
        let first = rig.app.chat_id.clone();
        for command in ["/new", "/chats"] {
            rig.app.submit(command.into());
            assert!(rig.printed().contains("Stop the agent first"), "{command}");
            assert_eq!(rig.app.chat_id, first);
        }
        rig.fake.says(AgentEvent::AssistantBlock {
            message_id: "a1".into(),
            block: crate::events::Block::Text { text: "First answer.".into() },
            parent_tool_id: None,
        });
        rig.turn_ends().await;
        rig.printed();

        rig.app.submit("/new".into());
        assert_ne!(rig.app.chat_id, first);
        assert!(!rig.app.saved);
        assert!(rig.printed().ends_with("· new chat"));
        // The first chat's process was asked to finish up: the chat is free.
        rig.until("the first chat was let go of", |rig| !rig.app.sessions.is_live(&first)).await;

        rig.app.submit("/chats".into());
        assert!(matches!(&rig.app.menu, Some((_, Dialog::Chats(chats))) if chats.len() == 1 && chats[0].id == first));
        rig.pick(0);
        rig.until("the chat opened", |rig| rig.app.chat_id == first).await;
        let printed = rig.printed();
        assert!(printed.contains("› first question") && printed.contains("First answer."), "{printed}");
        assert!(rig.app.saved && !rig.app.turn_running());

        // What was said before is in the message box's history.
        rig.key(KeyCode::Up);
        assert_eq!(rig.app.editor.text(), "first question");
    }

    #[tokio::test]
    async fn a_new_width_prints_the_whole_run_again_and_a_new_height_does_not() {
        let mut rig = rig(&[CLAUDE]);
        // Whatever the terminal the tests run in is like, this one is 81 wide.
        rig.app.on_resize(81, 24);
        rig.app.reprint();
        rig.app.submit("first question".into());
        rig.until("the message went out", |rig| !rig.fake.told().is_empty()).await;
        rig.fake.says(AgentEvent::AssistantBlock {
            message_id: "a1".into(),
            block: crate::events::Block::Text {
                text: "A reply that is long enough to wrap once the terminal is made a good deal narrower.".into(),
            },
            parent_tool_id: None,
        });
        rig.turn_ends().await;
        let wide = rig.printed();
        assert_eq!(wide.lines().count(), 4, "{wide}");

        rig.app.on_resize(81, 30);
        assert!(rig.app.resized.is_none(), "a taller terminal rewraps nothing");

        rig.app.on_resize(41, 30);
        assert!(rig.app.resized.is_some());
        // What is said while the width settles is printed with the rest.
        rig.app.say("a note");
        rig.app.reprint();
        assert!(rig.app.resized.is_none());
        assert!(rig.app.commit.iter().all(|line| line.width() <= 40));
        let narrow = rig.printed();
        assert!(narrow.starts_with("› first question\n\nA reply that is long enough to wrap once\n"), "{narrow}");
        assert!(narrow.ends_with("narrower.\n\n· a note"), "{narrow}");

        // The chats before the one on screen are printed again too, with
        // the rule between and the heading a saved chat opens under.
        let first = rig.app.chat_id.clone();
        rig.app.submit("/new".into());
        rig.app.submit("/chats".into());
        rig.pick(0);
        rig.until("the chat opened", |rig| rig.app.chat_id == first).await;
        rig.app.on_resize(61, 30);
        rig.app.reprint();
        let all = rig.printed();
        let rule = "─".repeat(60);
        let parts: Vec<&str> = all.split(rule.as_str()).collect();
        assert_eq!(parts.len(), 3, "{all}");
        assert!(parts[0].starts_with("› first question\n\nA reply") && parts[0].ends_with("· a note\n\n"), "{all}");
        assert_eq!(parts[1], "\n· new chat\n\n", "{all}");
        assert!(parts[2].contains(&format!("  {} · just now\n\n› first question\n\nA reply", short_id(&first))) && parts[2].ends_with("narrower."), "{all}");
    }
}
