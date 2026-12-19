//! What a chat looks like in a terminal. Events go in (`handle`); out come
//! the lines to print for good, which scroll away, and a little live state:
//! the reply still streaming in, the tool calls still running, the messages
//! still waiting, and the question waiting for an answer.
//!
//! The window's version of this is `handle` in `src/lib/state/chat.svelte.ts`.
//! A terminal can only add lines at the bottom, so nothing printed is changed
//! later: a tool call is printed when its result is in, and a message sent
//! mid-turn when the agent takes it in.
//!
//! What is printed is also kept, as what it says and not as lines
//! (`Printed`): a terminal that changes width leaves the old lines wrapped
//! for the width they had, so the chat is then printed again from the top.
//!
//! Nothing here touches the terminal, so it is tested with plain events.

use std::collections::HashSet;

use serde_json::Value;

use super::markdown;
use super::text::{Color, Line, Span, Style, clean, clip, wrap_with};
use super::tools;
use crate::agent;
use crate::events::{AgentEvent, ApprovalKind, Block, Decision, SessionState};
use crate::worktree::PrInfo;

/// Lines of a tool's output shown under its call.
const OUTPUT_LINES: usize = 5;
/// Lines of a thinking block shown.
const THINKING_LINES: usize = 3;

const DIM: Style = Style::PLAIN.dim();
const NOTE: Style = Style::PLAIN.dim();
const ERROR: Style = Style::PLAIN.fg(Color::Red);

/// Tool calls that are shown as a question of their own, which says how it
/// went, so they get no line as a call (`hasOwnCard` in `src/lib/tools.ts`).
pub(super) const OWN_QUESTION: [&str; 6] = [
    "ExitPlanMode",
    "AskUserQuestion",
    "mcp__tilde_worktree__ask",
    "EnterWorktree",
    "mcp__tilde_new_chats__start",
    "mcp__tilde_side__move",
];

/// What a question wants from the user.
#[derive(Debug, Clone, PartialEq)]
pub enum AskKind {
    /// Allow or deny a tool call.
    Tool,
    /// Approve a plan, or keep planning.
    Plan,
    /// Pick answers to the agent's questions.
    Question,
    /// A new worktree, or work here. Asked by the app's worktree tool, in a
    /// chat begun in the window.
    Worktree,
}

/// The question waiting for the user.
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub request_id: String,
    pub kind: AskKind,
    pub tool_name: String,
    pub title: String,
    pub input: Value,
    pub tool_id: Option<String>,
    pub always_label: Option<String>,
    pub forever_label: Option<String>,
}

/// A reply's text block while it streams in.
struct Stream {
    message_id: String,
    block_index: u64,
    text: String,
    /// How much of `text` is printed already, in bytes.
    printed: usize,
}

/// A tool call whose result isn't in yet.
struct Call {
    tool_id: String,
    name: String,
    input: Value,
}

/// A message sent while the agent worked, until the agent takes it in.
struct Queued {
    id: String,
    text: String,
}

/// What was printed last, to space the chat: text and messages stand apart,
/// tool calls and notes sit together.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    User,
    Text,
    Tool,
    Note,
}

/// Leaves a blank line before a new piece of the chat, unless it sits with
/// the one before (tool calls together, notes together).
fn space(last: &mut Option<Kind>, kind: Kind, out: &mut Vec<Line>) {
    if let Some(last) = *last {
        let together = last == kind && matches!(kind, Kind::Tool | Kind::Note);
        if !together {
            out.push(Line::empty());
        }
    }
    *last = Some(kind);
}

/// Makes lines of the app's own (its help, a chat's heading) for a width.
pub type Maker = Box<dyn Fn(usize) -> Vec<Line> + Send>;

/// How a tool call ended.
#[derive(Clone, Copy, PartialEq)]
enum How {
    Ran,
    Failed,
    /// The user said no to it.
    Skipped,
    /// The turn was over before its result came.
    Stopped,
}

/// A tool call that is over, as its line says it.
struct Ended {
    words: String,
    how: How,
    /// The lines an edit added and removed.
    edit: Option<(usize, usize)>,
    /// Its output's first lines, and how many more there were.
    output: Vec<String>,
    more: usize,
}

/// One thing printed for good.
enum Piece {
    User(String),
    /// A stretch of a reply, as markdown.
    Text(String),
    Thinking(String),
    Note(String, Style),
    Call(Ended),
    Own(Maker),
}

impl Piece {
    fn kind(&self) -> Kind {
        match self {
            Piece::User(_) => Kind::User,
            Piece::Text(_) | Piece::Own(_) => Kind::Text,
            Piece::Call(_) => Kind::Tool,
            Piece::Thinking(_) | Piece::Note(..) => Kind::Note,
        }
    }

    /// The piece's lines at `width`.
    fn lines(&self, width: usize, out: &mut Vec<Line>) {
        let hang = [Span::plain("  ")];
        match self {
            Piece::User(text) => {
                let mark = [Span::new("› ", Style::PLAIN.fg(Color::Accent).bold())];
                for (i, line) in text.lines().enumerate() {
                    let first: &[Span] = if i == 0 { &mark } else { &hang };
                    out.extend(wrap_with(&Line::styled(clean(line), Style::PLAIN.bold()), width, first, &hang));
                }
            }
            Piece::Text(markdown) => out.extend(markdown::render_for_good(markdown, width)),
            Piece::Thinking(text) => {
                let style = Style::PLAIN.dim().italic();
                let first = [Span::new("✻ ", style)];
                let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
                let mut lines = wrap_with(&Line::styled(clean(&words), style), width, &first, &hang);
                if lines.len() > THINKING_LINES {
                    lines.truncate(THINKING_LINES);
                    if let Some(last) = lines.last_mut() {
                        last.push(" …", style);
                    }
                }
                out.extend(lines);
            }
            // One line from the app: quiet, with a dot before it.
            Piece::Note(text, style) => {
                let first = [Span::new("· ", DIM)];
                for line in text.lines() {
                    out.extend(wrap_with(&Line::styled(clean(line), *style), width, &first, &hang));
                }
            }
            Piece::Call(call) => {
                let (mark, mark_style, style) = match call.how {
                    How::Skipped | How::Stopped => ("◦ ", DIM, DIM),
                    How::Failed => ("● ", ERROR, Style::PLAIN),
                    How::Ran => ("● ", Style::PLAIN.fg(Color::Green), Style::PLAIN),
                };
                let room = width.saturating_sub(4);
                let mut line = Line::new(vec![Span::plain("  "), Span::new(mark, mark_style), Span::new(clip(&call.words, room), style)]);
                if let Some((added, removed)) = call.edit {
                    line.push(format!("  +{added} −{removed}"), DIM);
                }
                out.push(line);
                for line in &call.output {
                    out.push(Line::new(vec![Span::new("    │ ", DIM), Span::new(clip(line, width.saturating_sub(7)), DIM)]));
                }
                if call.more > 0 {
                    let more = call.more;
                    out.push(Line::styled(format!("    │ … {more} more line{}", if more == 1 { "" } else { "s" }), DIM));
                }
            }
            Piece::Own(make) => out.extend(make(width)),
        }
    }
}

/// What a chat has printed for good, kept to print again at another width.
#[derive(Default)]
pub struct Printed(Vec<Piece>);

impl Printed {
    pub fn lines(&self, width: usize) -> Vec<Line> {
        let mut out = Vec::new();
        let mut last = None;
        for piece in &self.0 {
            space(&mut last, piece.kind(), &mut out);
            piece.lines(width, &mut out);
        }
        out
    }
}

pub struct View {
    width: usize,
    /// The project's folder, so tool lines can name files from it.
    root: String,
    streams: Vec<Stream>,
    calls: Vec<Call>,
    queued: Vec<Queued>,
    ask: Option<Ask>,
    /// Tool calls the user said no to; their lines say "skipped".
    declined: HashSet<String>,
    interrupted: bool,
    printed: Printed,
    last: Option<Kind>,
    pub state: Option<SessionState>,
    pub model: Option<String>,
    pub mode: Option<String>,
    /// Tokens used and the context window's size.
    pub context: Option<(u64, u64)>,
    pub title: Option<String>,
    pub compacting: bool,
    /// The agent the chat runs on, as the history says after a switch.
    pub agent: Option<String>,
    /// User messages seen while replaying, oldest first: the input's history.
    pub said: Vec<String>,
    /// The chat's pull requests, oldest first.
    pub prs: Vec<PrInfo>,
    /// How much of each usage limit is spent, 0 to 1, by the limit's name.
    pub usage: Vec<(String, f64)>,
}

impl View {
    pub fn new(width: usize, root: &str) -> Self {
        View {
            width: width.max(20),
            root: root.to_string(),
            streams: Vec::new(),
            calls: Vec::new(),
            queued: Vec::new(),
            ask: None,
            declined: HashSet::new(),
            interrupted: false,
            printed: Printed::default(),
            last: None,
            state: None,
            model: None,
            mode: None,
            context: None,
            title: None,
            compacting: false,
            agent: None,
            said: Vec::new(),
            prs: Vec::new(),
            usage: Vec::new(),
        }
    }

    /// Takes a saved chat's history in, and returns what to print of it: the
    /// last `turns` messages of the user's with what came of them, and how
    /// many earlier ones were left out. The chat is then as it was left: a
    /// question nobody answered is over, but the worktree question, which
    /// can still be answered.
    pub fn replay(&mut self, events: &[AgentEvent], turns: usize) -> (Vec<Line>, usize) {
        // A message taken back was never read: it isn't part of the chat.
        let withdrawn: HashSet<&str> = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::MessageWithdrawn { id, ok: true } => Some(id.as_str()),
                _ => None,
            })
            .collect();
        // What each event prints is kept as it goes (`printed`); the lines
        // are made once, at the end, for the part that is shown.
        let mut unused = Vec::new();
        // Where each of the user's messages starts in what is printed.
        let mut starts = Vec::new();
        for event in events {
            if let AgentEvent::UserMessage { id, .. } = event {
                if id.as_deref().is_some_and(|id| withdrawn.contains(id)) {
                    continue;
                }
                starts.push(self.printed.0.len());
            }
            self.handle(event, true);
        }
        self.flush(&mut unused);
        if self.ask.take_if(|ask| ask.kind != AskKind::Worktree).is_some() {
            self.print_note("a question here was left unanswered", NOTE, &mut unused);
        }
        self.interrupted = false;
        self.compacting = false;

        let earlier = starts.len().saturating_sub(turns);
        if earlier > 0 {
            self.printed.0.drain(..starts[earlier]);
        }
        (self.reprint(), earlier)
    }

    /// The terminal was resized: what is printed from now on fits the new width.
    pub fn set_width(&mut self, width: usize) {
        self.width = width.max(20);
    }

    /// All that the chat has printed, at the width it has now.
    pub fn reprint(&self) -> Vec<Line> {
        self.printed.lines(self.width)
    }

    /// What the chat has printed, once it is off the screen's live end: it
    /// is still up there, and is printed again with the rest after a resize.
    pub fn into_printed(self) -> Printed {
        self.printed
    }

    /// A turn is running, or about to.
    pub fn busy(&self) -> bool {
        matches!(self.state, Some(SessionState::Starting | SessionState::Working | SessionState::WaitingApproval))
    }

    /// The question waiting for the user, if one is.
    pub fn ask(&self) -> Option<&Ask> {
        self.ask.as_ref()
    }

    /// A message the user just sent, as printed. Sent mid-turn it waits
    /// instead (`queue`).
    pub fn user_message(&mut self, text: &str) -> Vec<Line> {
        let mut out = Vec::new();
        self.print_user(text, &mut out);
        out
    }

    /// A message sent while the agent works: shown as waiting until the agent
    /// takes it in (`MessageSeen`), then printed where it was read.
    pub fn queue(&mut self, id: &str, text: &str) {
        self.queued.push(Queued {
            id: id.to_string(),
            text: text.to_string(),
        });
    }

    /// A line from the app itself, not the agent: "stopped", a refusal.
    pub fn note(&mut self, text: &str) -> Vec<Line> {
        let mut out = Vec::new();
        self.print_note(text, NOTE, &mut out);
        out
    }

    /// Lines of the app's own (its help), set apart from what is around
    /// them. `make` gives them for a width.
    pub fn own_lines(&mut self, make: impl Fn(usize) -> Vec<Line> + Send + 'static) -> Vec<Line> {
        let mut out = Vec::new();
        self.put(Piece::Own(Box::new(make)), &mut out);
        out
    }

    /// Something went wrong outside the agent's own events (a send refused).
    pub fn error(&mut self, text: &str) -> Vec<Line> {
        let mut out = Vec::new();
        self.print_note(text, ERROR, &mut out);
        out
    }

    /// The lines under the chat that change as the agent works: the end of
    /// the reply streaming in (its last `tail` lines), the tool calls
    /// running, and the messages waiting.
    pub fn live(&self, tail: usize) -> Vec<Line> {
        let mut out: Vec<Line> = Vec::new();
        for stream in &self.streams {
            let rest = &stream.text[stream.printed..];
            if rest.trim().is_empty() {
                continue;
            }
            let lines = markdown::render(rest, self.width);
            let from = lines.len().saturating_sub(tail);
            out.extend(lines.into_iter().skip(from));
        }
        for call in &self.calls {
            let waiting = self.ask.as_ref().is_some_and(|ask| ask.tool_id.as_deref() == Some(call.tool_id.as_str()));
            let words = if waiting { tools::pending(&call.name, &call.input) } else { tools::present(&call.name, &call.input) };
            out.push(Line::new(vec![Span::new("  ◦ ", DIM), Span::new(clip(&clean(&words), self.width.saturating_sub(5)), DIM)]));
        }
        for queued in &self.queued {
            let first = queued.text.lines().next().unwrap_or_default();
            let words = clip(&clean(first), self.width.saturating_sub(12));
            out.push(Line::new(vec![Span::new("› ", DIM), Span::new(words, DIM), Span::new(" (waiting)", DIM)]));
        }
        out
    }

    /// Takes one event in. `replaying`: it comes from a saved chat's history,
    /// not from a live agent. Returns the lines to print for good.
    pub fn handle(&mut self, event: &AgentEvent, replaying: bool) -> Vec<Line> {
        let mut out = Vec::new();
        match event {
            AgentEvent::SessionStarted { model, mode, .. } => {
                self.model = model.clone();
                if let Some(mode) = mode {
                    self.mode = Some(mode.clone());
                }
            }
            AgentEvent::ModeChanged { mode } => self.mode = Some(mode.clone()),
            AgentEvent::Status { state } => {
                self.state = Some(state.clone());
                if *state == SessionState::Exited {
                    self.compacting = false;
                }
            }
            AgentEvent::ContextUsage { used, max, .. } => self.context = Some((*used, *max)),
            AgentEvent::TitleChanged { title } => self.title = Some(title.clone()),
            AgentEvent::PrsChanged { prs } => self.prs = prs.clone(),
            AgentEvent::UsageUpdate { window: Some(window), utilization, .. } => match self.usage.iter_mut().find(|(name, _)| name == window) {
                Some((_, spent)) => *spent = *utilization,
                None => self.usage.push((window.clone(), *utilization)),
            },
            AgentEvent::Compacting { active } => self.compacting = *active,

            AgentEvent::TextDelta { message_id, block_index, text } => {
                let at = match self.streams.iter().position(|s| s.message_id == *message_id && s.block_index == *block_index) {
                    Some(at) => at,
                    None => {
                        self.streams.push(Stream {
                            message_id: message_id.clone(),
                            block_index: *block_index,
                            text: String::new(),
                            printed: 0,
                        });
                        self.streams.len() - 1
                    }
                };
                self.streams[at].text.push_str(text);
                // Whole blocks are printed as they finish; the rest stays live.
                let stream = &self.streams[at];
                let upto = stream.printed + markdown::stable_prefix(&stream.text[stream.printed..]);
                if upto > stream.printed {
                    let piece = stream.text[stream.printed..upto].to_string();
                    self.streams[at].printed = upto;
                    self.print_text(&piece, &mut out);
                }
            }

            AgentEvent::AssistantBlock { parent_tool_id: Some(_), .. } => {} // a subagent's step
            AgentEvent::AssistantBlock { message_id, block, .. } => match block {
                Block::Text { text } => {
                    // The finished block is the final truth. What streamed in
                    // and was printed already is its start; the rest follows.
                    let live = self.streams.iter().position(|s| s.message_id == *message_id);
                    let printed = live.map(|at| self.streams.remove(at).printed).unwrap_or(0);
                    let rest = if text.is_char_boundary(printed) { &text[printed.min(text.len())..] } else { "" };
                    self.print_text(rest, &mut out);
                }
                Block::Thinking { text } => self.print_thinking(text, &mut out),
                Block::ToolCall { tool_id, name, input } => {
                    let name = tools::current_tool_name(name);
                    if !OWN_QUESTION.contains(&name.as_str()) {
                        self.calls.push(Call {
                            tool_id: tool_id.clone(),
                            name,
                            input: input.clone(),
                        });
                    }
                }
            },
            AgentEvent::ToolInput { parent_tool_id: None, tool_id, name, input } => {
                // The call was shown before its real name and input arrived.
                if let Some(call) = self.calls.iter_mut().find(|c| c.tool_id == *tool_id) {
                    call.name = tools::current_tool_name(name);
                    call.input = input.clone();
                }
            }
            AgentEvent::ToolResult { parent_tool_id: None, tool_id, content, is_error } => {
                if let Some(at) = self.calls.iter().position(|c| c.tool_id == *tool_id) {
                    let call = self.calls.remove(at);
                    self.print_call(&call, Some((content, *is_error)), &mut out);
                }
            }

            AgentEvent::ApprovalRequest {
                request_id,
                approval,
                tool_name,
                title,
                input,
                tool_id,
                always_label,
                forever_label,
            } => {
                let kind = match approval {
                    ApprovalKind::Tool => AskKind::Tool,
                    ApprovalKind::Plan => AskKind::Plan,
                    ApprovalKind::Question => AskKind::Question,
                };
                if kind == AskKind::Plan {
                    // The plan is the reply; the question under it only asks.
                    let (plan, _) = tools::plan_of(input);
                    self.print_note("plan", Style::PLAIN.bold(), &mut out);
                    self.print_text(&plan, &mut out);
                }
                self.ask = Some(Ask {
                    request_id: request_id.clone(),
                    kind,
                    tool_name: tools::current_tool_name(tool_name),
                    title: title.clone(),
                    input: input.clone(),
                    tool_id: tool_id.clone(),
                    always_label: always_label.clone(),
                    forever_label: forever_label.clone(),
                });
            }
            AgentEvent::ApprovalCancelled { request_id } => {
                if self.ask.as_ref().is_some_and(|ask| ask.request_id == *request_id) {
                    self.ask = None;
                    self.print_note("the request was withdrawn", NOTE, &mut out);
                }
            }
            AgentEvent::ApprovalAnswered { request_id, decision, answers } => {
                let Some(ask) = self.ask.take_if(|ask| ask.request_id == *request_id) else {
                    return out;
                };
                let denied = *decision == Decision::Deny;
                match ask.kind {
                    AskKind::Tool => {
                        if denied {
                            self.declined.extend(ask.tool_id);
                        }
                    }
                    AskKind::Plan => {
                        let how = match decision {
                            Decision::Allow => "plan approved",
                            Decision::AlwaysAllow | Decision::AllowForever => "plan approved · auto-accepting edits",
                            Decision::Deny => "kept planning",
                        };
                        self.print_note(how, NOTE, &mut out);
                    }
                    AskKind::Question => match answers {
                        Some(answers) if !denied => {
                            for (question, answer) in answers {
                                self.print_note(&format!("{question} → {answer}"), NOTE, &mut out);
                            }
                        }
                        _ => self.print_note("questions skipped", NOTE, &mut out),
                    },
                    AskKind::Worktree => {}
                }
            }

            AgentEvent::WorktreeAsk { request_id, repo_root, tool_id, name } => {
                self.ask = Some(Ask {
                    request_id: request_id.clone(),
                    kind: AskKind::Worktree,
                    tool_name: String::new(),
                    title: name.clone().unwrap_or_default(),
                    input: Value::String(repo_root.clone()),
                    tool_id: tool_id.clone(),
                    always_label: None,
                    forever_label: None,
                });
            }
            AgentEvent::WorktreeChosen { choice } => {
                self.ask.take_if(|ask| ask.kind == AskKind::Worktree);
                if choice == "here" {
                    self.print_note("working here, in this folder", NOTE, &mut out);
                }
            }
            AgentEvent::NewChatsAsk { .. } => {
                self.print_note("the agent asked to start separate chats · answer that in the Tilde app", NOTE, &mut out)
            }

            AgentEvent::Interrupted => self.interrupted = true,
            AgentEvent::TurnEnded { .. } => {
                self.flush(&mut out);
                // Nothing can wait for an answer once the turn is over, but
                // the worktree question: its answer comes as a message.
                self.ask.take_if(|ask| ask.kind != AskKind::Worktree);
                if self.interrupted {
                    self.print_note("stopped", NOTE, &mut out);
                }
                self.interrupted = false;
                self.compacting = false;
            }

            AgentEvent::UserMessage { text, .. } => {
                // Live, the message was printed when it was sent or read.
                if replaying {
                    self.said.push(text.clone());
                    self.print_user(text, &mut out);
                }
            }
            AgentEvent::MessageSeen { id } => {
                if let Some(at) = self.queued.iter().position(|q| q.id == *id) {
                    let queued = self.queued.remove(at);
                    self.print_user(&queued.text, &mut out);
                }
            }
            AgentEvent::MessageWithdrawn { id, ok: true } => self.queued.retain(|q| q.id != *id),

            AgentEvent::Error { message } => self.print_note(message, ERROR, &mut out),
            AgentEvent::SignInNeeded { message } => {
                self.print_note(message, ERROR, &mut out);
                self.print_note("Sign in from the Tilde app, or with the agent's own program, then send your message again.", NOTE, &mut out);
            }
            AgentEvent::Compacted { auto } => {
                self.print_note(if *auto { "compacted automatically" } else { "compacted" }, NOTE, &mut out)
            }
            AgentEvent::AgentSwitched { to, model, .. } => {
                self.agent = Some(to.clone());
                self.model = None;
                // The limits and the context read were the other agent's.
                self.usage.clear();
                self.context = None;
                let note = match model {
                    Some(model) => format!("→ {} · {model}", agent::label(to)),
                    None => format!("→ {}", agent::label(to)),
                };
                self.print_note(&note, NOTE, &mut out);
            }
            AgentEvent::ProjectMoved { from, .. } => self.print_note(
                &format!("this project's folder moved here from {from}; its chats and docs came along"),
                NOTE,
                &mut out,
            ),
            AgentEvent::WorktreeChanged { status, branch } => {
                let note = match status.as_str() {
                    "created" => format!("working in a new worktree · {}", branch.as_deref().unwrap_or_default()),
                    "restored" => "worktree brought back".to_string(),
                    "put_away" => "worktree put away while idle · edits kept; your next message brings it back".to_string(),
                    "merged" => "branch merged · worktree and branch removed".to_string(),
                    "gone" => "put-away worktree deleted".to_string(),
                    _ => return out,
                };
                self.print_note(&note, NOTE, &mut out);
            }
            AgentEvent::FromSide { title } => self.print_note(&format!("began as a side chat of “{title}”"), NOTE, &mut out),

            // The side panel's own, a subagent's steps, or state the terminal
            // doesn't show yet.
            _ => {}
        }
        out
    }

    /// Prints what is still live: the reply's unprinted end, and the tool
    /// calls that never got a result (a stopped turn leaves those).
    fn flush(&mut self, out: &mut Vec<Line>) {
        for stream in std::mem::take(&mut self.streams) {
            self.print_text(&stream.text[stream.printed..], out);
        }
        for call in std::mem::take(&mut self.calls) {
            self.print_call(&call, None, out);
        }
    }

    /// Prints a piece at the end of the chat, and keeps it.
    fn put(&mut self, piece: Piece, out: &mut Vec<Line>) {
        space(&mut self.last, piece.kind(), out);
        piece.lines(self.width, out);
        self.printed.0.push(piece);
    }

    fn print_user(&mut self, text: &str, out: &mut Vec<Line>) {
        self.put(Piece::User(text.to_string()), out);
    }

    fn print_text(&mut self, markdown: &str, out: &mut Vec<Line>) {
        if !markdown.trim().is_empty() {
            self.put(Piece::Text(markdown.to_string()), out);
        }
    }

    fn print_thinking(&mut self, text: &str, out: &mut Vec<Line>) {
        if !text.trim().is_empty() {
            self.put(Piece::Thinking(text.to_string()), out);
        }
    }

    fn print_note(&mut self, text: &str, style: Style, out: &mut Vec<Line>) {
        self.put(Piece::Note(text.to_string(), style), out);
    }

    /// A tool call, now that it is over: what it did, and for some its
    /// output's first lines. `result` is None for a call that never finished.
    fn print_call(&mut self, call: &Call, result: Option<(&Value, bool)>, out: &mut Vec<Line>) {
        let declined = self.declined.remove(&call.tool_id);
        let failed = result.is_some_and(|(_, is_error)| is_error) && !declined;
        let how = match (declined, failed, result.is_some()) {
            (true, _, _) => How::Skipped,
            (_, true, _) => How::Failed,
            (_, _, false) => How::Stopped,
            _ => How::Ran,
        };
        let mut words = tools::past(&call.name, &call.input);
        if declined {
            // "ran npm test" becomes "skipped npm test".
            let rest = words.split_once(char::is_whitespace).map(|(_, rest)| rest).unwrap_or_default();
            words = format!("skipped {rest}").trim_end().to_string();
        }
        let edit = tools::diff_lines(&call.name, &call.input).filter(|_| !declined && !failed).map(|lines| tools::edit_counts(&lines));
        let mut ended = Ended {
            words: clean(&words),
            how,
            edit,
            output: Vec::new(),
            more: 0,
        };
        if let Some((content, is_error)) = result
            && !declined
            && (is_error || tools::shows_output(&call.name, &call.input))
        {
            let text = tools::result_text(content);
            let shown: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
            ended.output = shown.iter().take(OUTPUT_LINES).map(|line| clean(line)).collect();
            ended.more = shown.len().saturating_sub(OUTPUT_LINES);
        }
        self.put(Piece::Call(ended), out);
    }

    /// The project's folder, as given at the start.
    pub fn root(&self) -> &str {
        &self.root
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(lines: &[Line]) -> String {
        lines.iter().map(Line::text).collect::<Vec<_>>().join("\n")
    }

    fn view() -> View {
        View::new(60, "/repo")
    }

    fn delta(text: &str) -> AgentEvent {
        AgentEvent::TextDelta {
            message_id: "m1".into(),
            block_index: 0,
            text: text.into(),
        }
    }

    fn block(text: &str) -> AgentEvent {
        AgentEvent::AssistantBlock {
            message_id: "m1".into(),
            block: Block::Text { text: text.into() },
            parent_tool_id: None,
        }
    }

    fn call(id: &str, name: &str, input: Value) -> AgentEvent {
        AgentEvent::AssistantBlock {
            message_id: "m1".into(),
            block: Block::ToolCall {
                tool_id: id.into(),
                name: name.into(),
                input,
            },
            parent_tool_id: None,
        }
    }

    fn result(id: &str, content: &str, is_error: bool) -> AgentEvent {
        AgentEvent::ToolResult {
            tool_id: id.into(),
            content: json!(content),
            is_error,
            parent_tool_id: None,
        }
    }

    fn turn_ended() -> AgentEvent {
        AgentEvent::TurnEnded {
            ok: true,
            duration_ms: None,
        }
    }

    #[test]
    fn a_reply_that_streams_in_is_printed_once_block_by_block() {
        let mut view = view();
        let mut printed = Vec::new();
        printed.extend(view.handle(&delta("First para"), false));
        assert!(printed.is_empty(), "nothing is final yet");
        assert_eq!(text(&view.live(5)), "First para");

        printed.extend(view.handle(&delta("graph.\n\nSecond "), false));
        assert_eq!(text(&printed), "First paragraph.");
        assert_eq!(text(&view.live(5)), "Second");

        printed.extend(view.handle(&block("First paragraph.\n\nSecond one."), false));
        assert_eq!(text(&printed), "First paragraph.\n\nSecond one.");
        assert!(view.live(5).is_empty());
    }

    #[test]
    fn a_reply_that_never_streamed_is_printed_whole() {
        let mut view = view();
        let printed = view.handle(&block("All at once."), false);
        assert_eq!(text(&printed), "All at once.");
    }

    #[test]
    fn a_tool_call_is_live_until_its_result_then_one_line() {
        let mut view = view();
        assert!(view.handle(&call("t1", "Read", json!({ "file_path": "/repo/src/a.rs" })), false).is_empty());
        assert!(text(&view.live(5)).contains("a.rs"), "{}", text(&view.live(5)));

        let printed = view.handle(&result("t1", "file text", false), false);
        assert_eq!(printed.len(), 1, "a read's output isn't shown: {}", text(&printed));
        assert!(text(&printed).contains("a.rs"));
        assert!(view.live(5).is_empty());
    }

    #[test]
    fn a_commands_output_shows_its_first_lines() {
        let mut view = view();
        view.handle(&call("t1", "Bash", json!({ "command": "ls" })), false);
        let printed = view.handle(&result("t1", "1\n2\n3\n4\n5\n6\n7", false), false);
        let shown = text(&printed);
        assert!(shown.contains("│ 5"), "{shown}");
        assert!(!shown.contains("│ 6"), "{shown}");
        assert!(shown.contains("2 more lines"), "{shown}");
    }

    #[test]
    fn a_failed_call_shows_why() {
        let mut view = view();
        view.handle(&call("t1", "Read", json!({ "file_path": "/repo/nope" })), false);
        let shown = text(&view.handle(&result("t1", "No such file", true), false));
        assert!(shown.contains("No such file"), "{shown}");
    }

    #[test]
    fn a_stopped_turn_prints_what_was_live_and_says_so() {
        let mut view = view();
        view.handle(&delta("Half a sent"), false);
        view.handle(&call("t1", "Bash", json!({ "command": "sleep 100" })), false);
        view.handle(&AgentEvent::Interrupted, false);
        let shown = text(&view.handle(&turn_ended(), false));
        assert!(shown.contains("Half a sent"), "{shown}");
        assert!(shown.contains("sleep 100"), "{shown}");
        assert!(shown.ends_with("· stopped"), "{shown}");
        assert!(view.live(5).is_empty());
    }

    #[test]
    fn a_message_sent_mid_turn_waits_then_lands_where_it_was_read() {
        let mut view = view();
        view.queue("u2", "and also this");
        assert!(text(&view.live(5)).contains("and also this (waiting)"));

        let mut printed = view.handle(&block("Done with the first thing."), false);
        printed.extend(view.handle(&AgentEvent::MessageSeen { id: "u2".into() }, false));
        assert_eq!(text(&printed), "Done with the first thing.\n\n› and also this");
        assert!(view.live(5).is_empty());
    }

    fn ask_to_run(view: &mut View) {
        view.handle(&call("t1", "Bash", json!({ "command": "rm -rf dist" })), false);
        view.handle(
            &AgentEvent::ApprovalRequest {
                request_id: "r1".into(),
                approval: ApprovalKind::Tool,
                tool_name: "Bash".into(),
                title: "Run rm -rf dist".into(),
                input: json!({ "command": "rm -rf dist" }),
                tool_id: Some("t1".into()),
                always_label: None,
                forever_label: None,
            },
            false,
        );
    }

    #[test]
    fn a_denied_call_is_printed_as_skipped() {
        let mut view = view();
        ask_to_run(&mut view);
        assert_eq!(view.ask().map(|a| a.request_id.as_str()), Some("r1"));
        assert!(text(&view.live(5)).contains("waiting to"), "{}", text(&view.live(5)));

        view.handle(
            &AgentEvent::ApprovalAnswered {
                request_id: "r1".into(),
                decision: Decision::Deny,
                answers: None,
            },
            false,
        );
        assert!(view.ask().is_none());
        let shown = text(&view.handle(&result("t1", "The user doesn't want to proceed", true), false));
        assert!(shown.contains("skipped"), "{shown}");
        assert!(!shown.contains("doesn't want"), "a skipped call shows no output: {shown}");
    }

    #[test]
    fn a_question_left_at_the_end_of_a_turn_is_dropped() {
        let mut view = view();
        ask_to_run(&mut view);
        view.handle(&turn_ended(), false);
        assert!(view.ask().is_none());
    }

    #[test]
    fn a_plan_is_printed_and_then_asked_about() {
        let mut view = view();
        let printed = view.handle(
            &AgentEvent::ApprovalRequest {
                request_id: "r1".into(),
                approval: ApprovalKind::Plan,
                tool_name: "ExitPlanMode".into(),
                title: "Plan".into(),
                input: json!({ "plan": "# Steps\n\n1. One\n2. Two" }),
                tool_id: None,
                always_label: None,
                forever_label: None,
            },
            false,
        );
        let shown = text(&printed);
        assert!(shown.contains("Steps") && shown.contains("2. Two"), "{shown}");
        assert_eq!(view.ask().map(|a| a.kind.clone()), Some(AskKind::Plan));

        let answered = view.handle(
            &AgentEvent::ApprovalAnswered {
                request_id: "r1".into(),
                decision: Decision::Allow,
                answers: None,
            },
            false,
        );
        assert_eq!(text(&answered), "\n· plan approved");
    }

    #[test]
    fn a_long_path_is_cut_while_it_streams_and_whole_once_printed() {
        let mut view = View::new(30, "/repo");
        let path = "/Users/me/.tilde/projects/app/chats/1234/project-notes.md";
        assert!(view.handle(&delta(&format!("The notes are at {path}")), false).is_empty());
        // Live, every row fits: the screen counts on it.
        let live = view.live(5);
        assert!(live.len() > 1 && live.iter().all(|line| line.width() <= 30), "{live:?}");
        // Printed for good, the path is one piece for the terminal to wrap.
        let printed = view.handle(&block(&format!("The notes are at {path}")), false);
        assert_eq!(text(&printed), format!("The notes are at\n{path}"));
    }

    #[test]
    fn a_saved_chat_replays_with_its_messages() {
        let mut view = view();
        let mut printed = Vec::new();
        for event in [
            AgentEvent::UserMessage {
                text: "hello".into(),
                id: Some("u1".into()),
                images: Vec::new(),
            },
            block("Hi there."),
            turn_ended(),
        ] {
            printed.extend(view.handle(&event, true));
        }
        assert_eq!(text(&printed), "› hello\n\nHi there.");
        assert_eq!(view.said, ["hello"]);
    }

    fn said(text: &str, id: &str) -> AgentEvent {
        AgentEvent::UserMessage {
            text: text.into(),
            id: Some(id.into()),
            images: Vec::new(),
        }
    }

    #[test]
    fn a_long_chat_opens_on_its_last_turns_and_says_how_many_came_before() {
        let mut view = view();
        let mut events = Vec::new();
        for n in 1..=5 {
            events.push(said(&format!("question {n}"), &format!("u{n}")));
            events.push(block(&format!("Answer {n}.")));
            events.push(turn_ended());
        }
        let (printed, earlier) = view.replay(&events, 2);
        assert_eq!(earlier, 3);
        assert_eq!(text(&printed), "› question 4\n\nAnswer 4.\n\n› question 5\n\nAnswer 5.");
        // The message box's history has them all.
        assert_eq!(view.said.len(), 5);

        // What is left out isn't kept to print again either.
        assert_eq!(text(&view.reprint()), text(&printed));

        // A short chat is shown whole.
        let mut view = self::view();
        let (printed, earlier) = view.replay(&events[..6], 3);
        assert_eq!(earlier, 0);
        assert!(text(&printed).starts_with("› question 1"));
    }

    #[test]
    fn a_chat_prints_again_as_it_was_and_rewrapped_for_another_width() {
        let mut view = view();
        let mut first = view.user_message("please look at the tests and tell me which of them are the slow ones");
        first.extend(view.handle(&block("The slow ones are the three that start a real server, and each of them waits for a port."), false));
        first.extend(view.handle(&call("t1", "Bash", serde_json::json!({ "command": "cargo test" })), false));
        first.extend(view.handle(&result("t1", "one\ntwo\nthree\nfour\nfive\nsix\nseven", false), false));
        first.extend(view.handle(&turn_ended(), false));
        first.extend(view.note("stopped"));
        first.extend(view.own_lines(|columns| vec![Line::plain("=".repeat(columns))]));
        assert!(first.iter().any(|line| line.width() > 30));
        assert_eq!(text(&view.reprint()), text(&first));

        view.set_width(30);
        let narrow = view.reprint();
        assert!(narrow.iter().all(|line| line.width() <= 30), "{}", text(&narrow));
        let narrow = text(&narrow);
        assert!(narrow.starts_with("› please look at the tests and\n  tell me which of them are\n  the slow ones\n\nThe slow ones"), "{narrow}");
        assert!(narrow.contains("    │ five\n    │ … 2 more lines\n\n· stopped\n\n"), "{narrow}");
        assert!(narrow.ends_with(&format!("\n{}", "=".repeat(30))), "{narrow}");

        // What comes next is spaced as if nothing had happened.
        assert_eq!(text(&view.note("again")), "\n· again");
    }

    #[test]
    fn a_message_taken_back_is_not_part_of_the_chat_replayed() {
        let mut view = view();
        let events = [
            said("first", "u1"),
            block("Working on it."),
            said("never mind this", "u2"),
            AgentEvent::MessageWithdrawn { id: "u2".into(), ok: true },
            turn_ended(),
        ];
        let (printed, earlier) = view.replay(&events, 3);
        assert_eq!(earlier, 0);
        assert_eq!(text(&printed), "› first\n\nWorking on it.");
        assert_eq!(view.said, ["first"]);
    }

    #[test]
    fn a_chat_left_mid_question_replays_as_unanswered_and_waits_for_nothing() {
        let mut view = view();
        let events = [
            said("edit it", "u1"),
            AgentEvent::AssistantBlock {
                message_id: "a1".into(),
                block: Block::ToolCall {
                    tool_id: "t1".into(),
                    name: "Edit".into(),
                    input: serde_json::json!({ "file_path": "/repo/app.py", "old_string": "a", "new_string": "b" }),
                },
                parent_tool_id: None,
            },
            AgentEvent::ApprovalRequest {
                request_id: "r1".into(),
                approval: ApprovalKind::Tool,
                tool_name: "Edit".into(),
                title: "Edit app.py".into(),
                input: serde_json::json!({ "file_path": "/repo/app.py" }),
                tool_id: Some("t1".into()),
                always_label: None,
                forever_label: None,
            },
        ];
        let (printed, _) = view.replay(&events, 3);
        let shown = text(&printed);
        assert!(shown.contains("app.py") && shown.ends_with("· a question here was left unanswered"), "{shown}");
        assert!(view.ask().is_none());
        assert!(view.live(5).is_empty());
        assert!(!view.busy());
    }

    #[test]
    fn the_worktree_question_can_still_be_answered_after_a_replay() {
        let mut view = view();
        let events = [
            said("build it", "u1"),
            AgentEvent::WorktreeAsk {
                request_id: "w1".into(),
                repo_root: "/repo".into(),
                tool_id: None,
                name: Some("build it".into()),
            },
            turn_ended(),
        ];
        view.replay(&events, 3);
        assert_eq!(view.ask().map(|ask| ask.kind.clone()), Some(AskKind::Worktree));
    }

    #[test]
    fn pull_requests_and_usage_are_kept_for_the_status_line() {
        let mut view = view();
        let usage = |window: &str, utilization: f64| AgentEvent::UsageUpdate {
            agent: None,
            window: Some(window.into()),
            utilization,
            resets_at: None,
        };
        view.handle(&usage("five_hour", 0.4), false);
        view.handle(&usage("seven_day", 0.2), false);
        view.handle(&usage("five_hour", 0.95), false);
        assert_eq!(view.usage, [("five_hour".to_string(), 0.95), ("seven_day".to_string(), 0.2)]);
        let pr = PrInfo {
            number: 12,
            state: "open".into(),
            url: "https://example.com/pr/12".into(),
            head: "abc".into(),
            branch: "fix".into(),
        };
        view.handle(&AgentEvent::PrsChanged { prs: vec![pr.clone()] }, false);
        assert_eq!(view.prs, [pr]);
    }

    #[test]
    fn a_subagents_steps_stay_out_of_the_chat() {
        let mut view = view();
        let printed = view.handle(
            &AgentEvent::AssistantBlock {
                message_id: "m9".into(),
                block: Block::Text { text: "inner".into() },
                parent_tool_id: Some("t1".into()),
            },
            false,
        );
        assert!(printed.is_empty());
    }

    #[test]
    fn tool_calls_sit_together_and_text_stands_apart() {
        let mut view = view();
        let mut printed = view.handle(&block("Looking."), false);
        for id in ["t1", "t2"] {
            view.handle(&call(id, "Read", json!({ "file_path": "/repo/a.rs" })), false);
            printed.extend(view.handle(&result(id, "", false), false));
        }
        printed.extend(view.handle(&block("Found it."), false));
        let blank: Vec<bool> = printed.iter().map(Line::is_blank).collect();
        assert_eq!(blank, [false, true, false, false, true, false]);
    }
}
