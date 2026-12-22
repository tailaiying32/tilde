//! The question under the chat: a tool call to allow, a plan to approve, the
//! agent's own questions, or the worktree question. It takes the message
//! box's place until it is answered. The window's version is
//! `src/lib/chat/ApprovalCard.svelte`.
//!
//! Choices are picked with the arrows and Enter, or by number. Text typed
//! instead is a message like any other: sending it answers the question for
//! the agent ("the user wrote instead of answering"), as it does in the
//! window. Only an agent's own question takes typed text as an answer.
//!
//! Nothing here touches the terminal.

use std::collections::BTreeMap;

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use serde_json::Value;

use super::text::{Color, Line, Span, Style, clean, clip, wrap_with};
use super::tools;
use super::view::{Ask, AskKind};
use crate::events::Decision;

/// What the agent is told when its questions are skipped, as the window says it.
const SKIPPED: &str = "The user skipped these questions. Use your best judgment.";
/// What "keep planning" says when nothing is typed, as the window says it.
const KEEP_PLANNING: &str = "Keep planning.";

const DIM: Style = Style::PLAIN.dim();
const BOLD: Style = Style::PLAIN.bold();

/// The user's answer, for the app to pass on.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    /// An answer to a tool call, plan or question (`answer_approval`).
    Approval {
        decision: Decision,
        message: Option<String>,
        answers: Option<BTreeMap<String, String>>,
    },
    /// "worktree" or "here" (`choose_worktree`).
    Worktree(&'static str),
    /// Open the plan in the user's editor, then approve what they saved.
    EditPlan,
}

/// What a key did to the question.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Not the question's key: the message box takes it.
    Pass,
    /// The question changed; draw again.
    Redraw,
    /// The question moved on and took what was typed: clear the message box.
    Took,
    /// Answered.
    Done(Reply),
}

/// One of the agent's questions.
struct Question {
    question: String,
    header: String,
    multi: bool,
    /// Each option's label and its description (may be empty).
    options: Vec<(String, String)>,
}

enum Pick {
    Decide(Decision),
    KeepPlanning,
    EditPlan,
    Worktree(&'static str),
}

pub struct Prompt {
    request_id: String,
    /// The choice the arrows are on.
    selected: usize,
    questions: Vec<Question>,
    /// The question being asked, for an agent's questions.
    at: usize,
    /// The answer given to each question so far.
    answers: Vec<String>,
    /// The options ticked in a pick-several question.
    ticked: Vec<String>,
}

impl Prompt {
    pub fn new(ask: &Ask) -> Self {
        let questions = if ask.kind == AskKind::Question { questions(&ask.input) } else { Vec::new() };
        Prompt {
            request_id: ask.request_id.clone(),
            selected: 0,
            questions,
            at: 0,
            answers: Vec::new(),
            ticked: Vec::new(),
        }
    }

    /// The request this was made for: a new request needs a new prompt.
    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    /// The choices offered right now, as text.
    fn choices(&self, ask: &Ask) -> Vec<(String, Option<Pick>)> {
        match ask.kind {
            AskKind::Tool => {
                let mut list = vec![("Yes".to_string(), Some(Pick::Decide(Decision::Allow)))];
                if let Some(label) = &ask.always_label {
                    list.push((label.clone(), Some(Pick::Decide(Decision::AlwaysAllow))));
                }
                if let Some(label) = &ask.forever_label {
                    list.push((label.clone(), Some(Pick::Decide(Decision::AllowForever))));
                }
                list.push(("No".to_string(), Some(Pick::Decide(Decision::Deny))));
                list
            }
            AskKind::Plan => {
                let mut list = vec![("Approve".to_string(), Some(Pick::Decide(Decision::Allow)))];
                if let Some(label) = &ask.always_label {
                    list.push((label.clone(), Some(Pick::Decide(Decision::AlwaysAllow))));
                }
                list.push(("Edit the plan first".to_string(), Some(Pick::EditPlan)));
                list.push(("Keep planning".to_string(), Some(Pick::KeepPlanning)));
                list
            }
            AskKind::Worktree => vec![
                ("A new worktree".to_string(), Some(Pick::Worktree("worktree"))),
                ("Here, in this folder".to_string(), Some(Pick::Worktree("here"))),
            ],
            AskKind::Question => match self.questions.get(self.at) {
                Some(question) => question
                    .options
                    .iter()
                    .map(|(label, about)| {
                        let tick = match (question.multi, self.ticked.contains(label)) {
                            (false, _) => "",
                            (true, true) => "[x] ",
                            (true, false) => "[ ] ",
                        };
                        let about = if about.is_empty() { String::new() } else { format!(" · {about}") };
                        (format!("{tick}{label}{about}"), None)
                    })
                    .collect(),
                None => Vec::new(),
            },
        }
    }

    /// The question as drawn, without the line the user types on. `root` is
    /// the project's folder, so a file is named from it. `rows` is the most
    /// lines a command or an edit's changes may take.
    pub fn lines(&self, ask: &Ask, root: &str, width: usize, rows: usize) -> Vec<Line> {
        let mut out = Vec::new();
        let wrapped = |text: &str, style: Style| wrap_with(&Line::styled(clean(text), style), width, &[], &[]);
        let hint = match ask.kind {
            AskKind::Tool => {
                let head = if ask.title.is_empty() { ask.tool_name.clone() } else { format!("{} · {}", ask.tool_name, ask.title) };
                out.extend(wrapped(&head, BOLD));
                out.extend(detail(ask, root, width, rows));
                "enter to pick · esc for no · or type what to do instead"
            }
            AskKind::Plan => {
                out.extend(wrapped("Build this plan?", BOLD));
                "enter to pick · or type what to change"
            }
            AskKind::Worktree => {
                let what = if ask.title.is_empty() { String::new() } else { format!(" · {}", ask.title) };
                out.extend(wrapped(&format!("Do this work in a new worktree?{what}"), BOLD));
                "enter to pick · or type a message instead"
            }
            AskKind::Question => {
                let Some(question) = self.questions.get(self.at) else {
                    return out;
                };
                if self.questions.len() > 1 || !question.header.is_empty() {
                    let count = format!("question {} of {}", self.at + 1, self.questions.len());
                    let head = if question.header.is_empty() { count } else { format!("{} · {count}", question.header) };
                    out.extend(wrapped(&head, DIM));
                }
                out.extend(wrapped(&question.question, BOLD));
                if question.multi {
                    "space to tick · enter when done · esc to skip · or type your own answer"
                } else {
                    "enter to pick · esc to skip · or type your own answer"
                }
            }
        };
        for (i, (label, _)) in self.choices(ask).iter().enumerate() {
            let on = i == self.selected;
            let mark = if on { "❯ " } else { "  " };
            let style = if on { Style::PLAIN.fg(Color::Accent) } else { Style::PLAIN };
            let first = [Span::new(format!("{mark}{}. ", i + 1), style)];
            let hang = [Span::plain("     ")];
            out.extend(wrap_with(&Line::styled(clean(label), style), width, &first, &hang));
        }
        out.extend(wrapped(hint, DIM));
        out
    }

    /// A key, before the message box sees it. `typed` is what the message
    /// box holds.
    pub fn key(&mut self, ask: &Ask, key: KeyEvent, typed: &str) -> Step {
        if key.kind == KeyEventKind::Release {
            return Step::Pass;
        }
        let count = self.choices(ask).len();
        let plain = key.modifiers.difference(KeyModifiers::SHIFT).is_empty();
        let nothing_typed = typed.trim().is_empty();
        match key.code {
            KeyCode::Up if plain && count > 0 => {
                self.selected = (self.selected + count - 1) % count;
                Step::Redraw
            }
            KeyCode::Down if plain && count > 0 => {
                self.selected = (self.selected + 1) % count;
                Step::Redraw
            }
            KeyCode::Char(c @ '1'..='9') if plain && nothing_typed => {
                let at = c as usize - '1' as usize;
                if at >= count {
                    return Step::Redraw;
                }
                self.selected = at;
                // A pick-several question only ticks; Enter moves on.
                if self.multi(ask) { self.tick() } else { self.pick(ask, at) }
            }
            KeyCode::Char(' ') if plain && nothing_typed && self.multi(ask) => self.tick(),
            KeyCode::Enter if key.modifiers.is_empty() => {
                if ask.kind == AskKind::Question {
                    self.answer(typed)
                } else if nothing_typed {
                    self.pick(ask, self.selected)
                } else {
                    // A message instead of an answer: the box sends it.
                    Step::Pass
                }
            }
            KeyCode::Esc => match ask.kind {
                AskKind::Tool => Step::Done(approval(Decision::Deny, None, None)),
                AskKind::Question => Step::Done(approval(Decision::Deny, Some(SKIPPED.to_string()), None)),
                AskKind::Plan | AskKind::Worktree => Step::Pass,
            },
            _ => Step::Pass,
        }
    }

    fn multi(&self, ask: &Ask) -> bool {
        ask.kind == AskKind::Question && self.questions.get(self.at).is_some_and(|q| q.multi)
    }

    /// Ticks or unticks the option the arrows are on.
    fn tick(&mut self) -> Step {
        let Some((label, _)) = self.questions.get(self.at).and_then(|q| q.options.get(self.selected)) else {
            return Step::Redraw;
        };
        match self.ticked.iter().position(|t| t == label) {
            Some(at) => {
                self.ticked.remove(at);
            }
            None => self.ticked.push(label.clone()),
        }
        Step::Redraw
    }

    /// The choice at `at` was taken.
    fn pick(&mut self, ask: &Ask, at: usize) -> Step {
        if ask.kind == AskKind::Question {
            self.selected = at;
            return self.answer("");
        }
        match self.choices(ask).into_iter().nth(at).and_then(|(_, pick)| pick) {
            Some(Pick::Decide(decision)) => Step::Done(approval(decision, None, None)),
            Some(Pick::KeepPlanning) => Step::Done(approval(Decision::Deny, Some(KEEP_PLANNING.to_string()), None)),
            Some(Pick::EditPlan) => Step::Done(Reply::EditPlan),
            Some(Pick::Worktree(choice)) => Step::Done(Reply::Worktree(choice)),
            None => Step::Redraw,
        }
    }

    /// Enter on one of the agent's questions: its answer is what is ticked
    /// (or the option the arrows are on, for a pick-one question) and what
    /// is typed, joined by ", " the way Claude Code wants it. Then the next
    /// question, or all the answers.
    fn answer(&mut self, typed: &str) -> Step {
        let Some(question) = self.questions.get(self.at) else {
            return Step::Done(approval(Decision::Deny, Some(SKIPPED.to_string()), None));
        };
        let typed = typed.trim();
        let mut parts: Vec<String> = if question.multi {
            // In the options' own order, not the order they were ticked in.
            question.options.iter().map(|(label, _)| label.clone()).filter(|label| self.ticked.contains(label)).collect()
        } else if typed.is_empty() {
            question.options.get(self.selected).map(|(label, _)| label.clone()).into_iter().collect()
        } else {
            Vec::new()
        };
        if !typed.is_empty() {
            parts.push(typed.to_string());
        }
        if parts.is_empty() {
            return Step::Redraw; // nothing picked yet
        }
        self.answers.push(parts.join(", "));
        self.at += 1;
        self.selected = 0;
        self.ticked.clear();
        if self.at < self.questions.len() {
            return Step::Took;
        }
        let answers: BTreeMap<String, String> =
            self.questions.iter().map(|q| q.question.clone()).zip(self.answers.iter().cloned()).collect();
        Step::Done(approval(Decision::Allow, None, Some(answers)))
    }
}

fn approval(decision: Decision, message: Option<String>, answers: Option<BTreeMap<String, String>>) -> Reply {
    Reply::Approval { decision, message, answers }
}

/// The agent's questions, as Claude Code's AskUserQuestion gives them:
/// `{ questions: [{ question, header, multiSelect, options: [{ label, description }] }] }`.
fn questions(input: &Value) -> Vec<Question> {
    let text = |value: &Value, key: &str| value[key].as_str().unwrap_or_default().to_string();
    input["questions"]
        .as_array()
        .map(|list| {
            list.iter()
                .map(|q| Question {
                    question: text(q, "question"),
                    header: text(q, "header"),
                    multi: q["multiSelect"].as_bool().unwrap_or(false),
                    options: q["options"]
                        .as_array()
                        .map(|options| options.iter().map(|o| (text(o, "label"), text(o, "description"))).collect())
                        .unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// What a tool call would do, under its heading: an edit's changed lines,
/// or a command in full. At most `rows` lines.
fn detail(ask: &Ask, root: &str, width: usize, rows: usize) -> Vec<Line> {
    let room = width.saturating_sub(4);
    let mut out = Vec::new();
    // What the call is about, as the window's card names it: the command in
    // full, or else the file (from the project's folder), address or pattern.
    if let Some(command) = ask.input["command"].as_str() {
        for line in command.lines() {
            out.push(Line::new(vec![Span::new("  $ ", DIM), Span::plain(clip(&clean(line), room))]));
        }
    } else {
        let (_, target) = tools::title(&ask.tool_name, &ask.input, root);
        // Not when the line above it already says as much.
        if !target.is_empty() && target != ask.title {
            out.push(Line::plain(format!("  {}", clip(&clean(&target), width.saturating_sub(2)))));
        }
    }
    let named = out.len();
    if let Some(lines) = tools::diff_lines(&ask.tool_name, &ask.input) {
        for line in &lines {
            let (sign, style) = if line.sign == '+' {
                ("  + ", Style::PLAIN.fg(Color::Green))
            } else {
                ("  - ", Style::PLAIN.fg(Color::Red))
            };
            out.push(Line::new(vec![Span::new(sign, style), Span::new(clip(&clean(&line.text), room), style)]));
        }
    }
    // The file's name doesn't count against an edit's lines.
    let rows = if out.len() > named && named == 1 { rows + 1 } else { rows };
    if out.len() > rows {
        let more = out.len() - rows;
        out.truncate(rows);
        out.push(Line::styled(format!("  … {more} more line{}", if more == 1 { "" } else { "s" }), DIM));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ask(kind: AskKind, input: Value) -> Ask {
        Ask {
            request_id: "r1".into(),
            kind,
            tool_name: "Bash".into(),
            title: "Run it".into(),
            input,
            tool_id: Some("t1".into()),
            always_label: Some("Always allow npm test:*".into()),
            forever_label: None,
        }
    }

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn shown(prompt: &Prompt, ask: &Ask) -> String {
        prompt.lines(ask, "/repo", 60, 10).iter().map(Line::text).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn a_tool_call_is_allowed_denied_or_always_allowed() {
        let ask = ask(AskKind::Tool, json!({ "command": "npm test" }));
        let mut prompt = Prompt::new(&ask);
        let text = shown(&prompt, &ask);
        assert!(text.contains("Bash · Run it"), "{text}");
        assert!(text.contains("$ npm test"), "{text}");
        assert!(text.contains("❯ 1. Yes") && text.contains("2. Always allow npm test:*") && text.contains("3. No"), "{text}");

        assert_eq!(prompt.key(&ask, press(KeyCode::Enter), ""), Step::Done(approval(Decision::Allow, None, None)));
        assert_eq!(prompt.key(&ask, press(KeyCode::Char('2')), ""), Step::Done(approval(Decision::AlwaysAllow, None, None)));
        assert_eq!(prompt.key(&ask, press(KeyCode::Esc), ""), Step::Done(approval(Decision::Deny, None, None)));

        let mut prompt = Prompt::new(&ask);
        assert_eq!(prompt.key(&ask, press(KeyCode::Up), ""), Step::Redraw);
        assert_eq!(prompt.key(&ask, press(KeyCode::Enter), ""), Step::Done(approval(Decision::Deny, None, None)));
    }

    #[test]
    fn typed_text_is_a_message_not_an_answer() {
        let ask = ask(AskKind::Tool, json!({ "command": "npm test" }));
        let mut prompt = Prompt::new(&ask);
        assert_eq!(prompt.key(&ask, press(KeyCode::Enter), "use yarn"), Step::Pass);
        // A digit goes into the text once something is typed.
        assert_eq!(prompt.key(&ask, press(KeyCode::Char('2')), "use yarn "), Step::Pass);
    }

    #[test]
    fn an_edit_shows_its_changed_lines_up_to_a_limit() {
        let mut edit = ask(AskKind::Tool, json!({ "file_path": "/repo/src/a.rs", "old_string": "a\nb\nc", "new_string": "x\ny\nz" }));
        edit.tool_name = "Edit".into();
        let prompt = Prompt::new(&edit);
        let text = prompt.lines(&edit, "/repo", 60, 4).iter().map(Line::text).collect::<Vec<_>>().join("\n");
        // The file is named from the project's folder, above its changes.
        assert!(text.contains("\n  src/a.rs\n  - a"), "{text}");
        assert!(text.contains("  - a") && text.contains("  + x"), "{text}");
        assert!(text.contains("2 more lines"), "{text}");
    }

    #[test]
    fn a_plan_is_approved_edited_or_sent_back() {
        let mut ask = ask(AskKind::Plan, json!({ "plan": "# Steps" }));
        ask.always_label = None;
        let mut prompt = Prompt::new(&ask);
        assert_eq!(prompt.key(&ask, press(KeyCode::Char('1')), ""), Step::Done(approval(Decision::Allow, None, None)));
        assert_eq!(prompt.key(&ask, press(KeyCode::Char('2')), ""), Step::Done(Reply::EditPlan));
        assert_eq!(
            prompt.key(&ask, press(KeyCode::Char('3')), ""),
            Step::Done(approval(Decision::Deny, Some(KEEP_PLANNING.into()), None))
        );
    }

    #[test]
    fn the_worktree_question_takes_one_of_two() {
        let ask = ask(AskKind::Worktree, json!("/repo"));
        let mut prompt = Prompt::new(&ask);
        assert_eq!(prompt.key(&ask, press(KeyCode::Char('2')), ""), Step::Done(Reply::Worktree("here")));
        assert_eq!(prompt.key(&ask, press(KeyCode::Char('1')), ""), Step::Done(Reply::Worktree("worktree")));
    }

    fn two_questions() -> Ask {
        ask(
            AskKind::Question,
            json!({ "questions": [
                { "question": "Which db?", "header": "Storage", "options": [{ "label": "SQLite", "description": "one file" }, { "label": "Postgres" }] },
                { "question": "Which extras?", "multiSelect": true, "options": [{ "label": "Auth" }, { "label": "Logs" }, { "label": "Cache" }] },
            ] }),
        )
    }

    #[test]
    fn questions_are_answered_one_by_one() {
        let ask = two_questions();
        let mut prompt = Prompt::new(&ask);
        let text = shown(&prompt, &ask);
        assert!(text.contains("Storage · question 1 of 2") && text.contains("1. SQLite · one file"), "{text}");

        assert_eq!(prompt.key(&ask, press(KeyCode::Char('2')), ""), Step::Took);
        // The second takes several: ticks, then Enter. Typed text is added.
        assert!(shown(&prompt, &ask).contains("[ ] Auth"));
        assert_eq!(prompt.key(&ask, press(KeyCode::Char('3')), ""), Step::Redraw);
        assert_eq!(prompt.key(&ask, press(KeyCode::Char(' ')), ""), Step::Redraw, "unticks Cache");
        assert_eq!(prompt.key(&ask, press(KeyCode::Char('3')), ""), Step::Redraw);
        assert_eq!(prompt.key(&ask, press(KeyCode::Char('1')), ""), Step::Redraw);
        assert!(shown(&prompt, &ask).contains("[x] Auth"));
        let done = prompt.key(&ask, press(KeyCode::Enter), "metrics");
        let answers = BTreeMap::from([
            ("Which db?".to_string(), "Postgres".to_string()),
            ("Which extras?".to_string(), "Auth, Cache, metrics".to_string()),
        ]);
        assert_eq!(done, Step::Done(approval(Decision::Allow, None, Some(answers))));
    }

    #[test]
    fn a_typed_answer_stands_in_for_an_option_and_esc_skips() {
        let ask = two_questions();
        let mut prompt = Prompt::new(&ask);
        assert_eq!(prompt.key(&ask, press(KeyCode::Enter), "MySQL"), Step::Took);
        assert_eq!(prompt.answers, ["MySQL"]);
        // Nothing ticked and nothing typed: Enter waits.
        assert_eq!(prompt.key(&ask, press(KeyCode::Enter), ""), Step::Redraw);
        assert_eq!(prompt.key(&ask, press(KeyCode::Esc), ""), Step::Done(approval(Decision::Deny, Some(SKIPPED.into()), None)));
    }
}
