//! Lists to pick from: a menu that takes the message box's place (chats,
//! models, modes), and the few commands offered under the box while one is
//! typed. Nothing here touches the terminal.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::commands::Command;
use super::text::{Color, Line, Span, Style, clean, clip, width};

const DIM: Style = Style::PLAIN.dim();
const PICKED: Style = Style::PLAIN.fg(Color::Accent);

/// Commands offered at a time under the message box.
pub const OFFERED: usize = 6;
/// The most columns a command's name (and what it takes) gets there.
const NAMES: usize = 34;

/// One thing to pick.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Item {
    pub label: String,
    /// More about it, shown dim beside the label.
    pub detail: String,
    /// The one in use now.
    pub current: bool,
}

impl Item {
    pub fn new(label: impl Into<String>, detail: impl Into<String>) -> Self {
        Item {
            label: label.into(),
            detail: detail.into(),
            current: false,
        }
    }
}

/// What a key did to the menu.
#[derive(Debug, Clone, PartialEq)]
pub enum Picked {
    /// Nothing yet; draw again.
    Stay,
    /// This item, by its place in the list the menu was given.
    Item(usize),
    /// Closed without a pick.
    Cancel,
}

pub struct Menu {
    title: String,
    items: Vec<Item>,
    /// What is typed to narrow the list.
    filter: String,
    /// The row the arrows are on, among the items shown.
    at: usize,
    /// What to say while the list is empty.
    empty: String,
}

impl Menu {
    /// A menu over `items`, starting on the one in use. `empty` is shown
    /// while there are none (the list is on its way, or there is nothing).
    pub fn new(title: impl Into<String>, items: Vec<Item>, empty: impl Into<String>) -> Self {
        let at = items.iter().position(|item| item.current).unwrap_or(0);
        Menu {
            title: title.into(),
            items,
            filter: String::new(),
            at,
            empty: empty.into(),
        }
    }

    pub fn retitle(&mut self, title: impl Into<String>) {
        self.title = title.into();
    }

    /// The list arrived, or was read again: the arrows stay on the item
    /// they were on if it is still there.
    pub fn set_items(&mut self, items: Vec<Item>) {
        let on = self.shown().get(self.at).map(|&i| self.items[i].label.clone());
        let untouched = self.at == 0 && self.filter.is_empty();
        self.items = items;
        let shown = self.shown();
        self.at = on
            .and_then(|label| shown.iter().position(|&i| self.items[i].label == label))
            // Nothing was picked out yet: start on the one in use.
            .or_else(|| untouched.then(|| shown.iter().position(|&i| self.items[i].current)).flatten())
            .unwrap_or(0);
    }

    /// The places in `items` of those the filter lets through.
    fn shown(&self) -> Vec<usize> {
        let wanted = self.filter.to_lowercase();
        self.items
            .iter()
            .enumerate()
            .filter(|(_, item)| wanted.is_empty() || item.label.to_lowercase().contains(&wanted) || item.detail.to_lowercase().contains(&wanted))
            .map(|(i, _)| i)
            .collect()
    }

    pub fn key(&mut self, key: KeyEvent) -> Picked {
        if key.kind == KeyEventKind::Release {
            return Picked::Stay;
        }
        let shown = self.shown();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let last = shown.len().saturating_sub(1);
        match key.code {
            KeyCode::Esc if !self.filter.is_empty() => {
                self.filter.clear();
                self.at = 0;
            }
            KeyCode::Esc => return Picked::Cancel,
            KeyCode::Enter => {
                if let Some(&item) = shown.get(self.at) {
                    return Picked::Item(item);
                }
            }
            KeyCode::Up => self.at = if self.at == 0 { last } else { self.at - 1 },
            KeyCode::Char('p') if ctrl => self.at = if self.at == 0 { last } else { self.at - 1 },
            KeyCode::Down | KeyCode::Tab => self.at = if self.at >= last { 0 } else { self.at + 1 },
            KeyCode::Char('n') if ctrl => self.at = if self.at >= last { 0 } else { self.at + 1 },
            KeyCode::PageUp => self.at = self.at.saturating_sub(8),
            KeyCode::PageDown => self.at = (self.at + 8).min(last),
            KeyCode::Home => self.at = 0,
            KeyCode::End => self.at = last,
            KeyCode::Backspace => {
                self.filter.pop();
                self.at = 0;
            }
            KeyCode::Char(c) if !ctrl && !key.modifiers.contains(KeyModifiers::ALT) => {
                self.filter.push(c);
                self.at = 0;
            }
            _ => {}
        }
        Picked::Stay
    }

    /// Text pasted into the menu narrows it, as typing does.
    pub fn paste(&mut self, text: &str) {
        self.filter.push_str(clean(text.lines().next().unwrap_or_default()).trim());
        self.at = 0;
    }

    /// The menu as drawn, in at most `rows` rows of items and `columns` wide.
    pub fn lines(&self, columns: usize, rows: usize) -> Vec<Line> {
        let mut title = vec![Span::new(clip(&self.title, columns), Style::PLAIN.bold())];
        if !self.filter.is_empty() {
            let room = columns.saturating_sub(width(&self.title) + 3);
            title.push(Span::new(format!(" · {}", clip(&self.filter, room)), DIM));
        }
        let mut out = vec![Line::new(title)];

        let shown = self.shown();
        if shown.is_empty() {
            let words = if self.items.is_empty() { self.empty.as_str() } else { "Nothing matches" };
            out.push(Line::styled(clip(&format!("  {words}"), columns), DIM));
        }
        let (from, to) = window(shown.len(), self.at, rows.max(1));
        if from > 0 {
            out.push(Line::styled(format!("  ↑ {from} more"), DIM));
        }
        // Details line up in a column, unless the labels need the room.
        let label_room = columns.saturating_sub(2);
        let column = shown[from..to].iter().map(|&i| width(&self.items[i].label)).max().unwrap_or(0).min(label_room * 3 / 5);
        for (row, &i) in shown[from..to].iter().enumerate() {
            let item = &self.items[i];
            let picked = from + row == self.at;
            let style = if picked { PICKED } else { Style::PLAIN };
            let label = clip(&clean(&item.label), label_room);
            let mut spans = vec![Span::new(if picked { "› " } else { "  " }, style)];
            let used = 2 + width(&label).max(column);
            let pad = column.saturating_sub(width(&label));
            spans.push(Span::new(label, style));
            let mut detail = clean(&item.detail);
            if item.current {
                detail = if detail.is_empty() { "in use".to_string() } else { format!("{detail} · in use") };
            }
            if !detail.is_empty() && columns > used + 2 + 6 {
                spans.push(Span::new(format!("{}  {}", " ".repeat(pad), clip(&detail, columns - used - 2)), DIM));
            }
            out.push(Line::new(spans));
        }
        if to < shown.len() {
            out.push(Line::styled(format!("  ↓ {} more", shown.len() - to), DIM));
        }
        out.push(Line::styled(clip("type to narrow · enter to pick · esc to close", columns), DIM));
        out
    }
}

/// The part of a list of `len` shown in `rows` rows, so that `at` is in it.
fn window(len: usize, at: usize, rows: usize) -> (usize, usize) {
    if len <= rows {
        return (0, len);
    }
    let from = at.saturating_sub(rows / 2).min(len - rows);
    (from, from + rows)
}

/// The commands offered under the message box while one is typed: at most
/// `OFFERED` of `matches`, around the one the arrows are on (`at`). `mark`
/// is what a command starts with here, `/` or `$`.
pub fn offered(matches: &[&Command], at: usize, mark: char, columns: usize) -> Vec<Line> {
    let (from, to) = window(matches.len(), at, OFFERED);
    let room = columns.saturating_sub(2);
    // The names' column: wide enough for most, never most of the row.
    let widest = (room * 3 / 5).min(NAMES);
    let names: Vec<String> = matches[from..to]
        .iter()
        .map(|command| {
            let name = format!("{mark}{}", command.name);
            // What a command takes is shown where there is room for it.
            match &command.hint {
                Some(hint) if width(&name) + 1 + width(hint) <= widest => format!("{name} {hint}"),
                _ => clip(&name, widest.max(8)),
            }
        })
        .collect();
    let column = names.iter().map(|name| width(name)).max().unwrap_or(0);
    let mut out: Vec<Line> = names
        .iter()
        .zip(&matches[from..to])
        .enumerate()
        .map(|(row, (name, command))| {
            let picked = from + row == at;
            let style = if picked { PICKED } else { Style::PLAIN };
            let name = clip(&clean(name), room);
            let used = 2 + width(&name).max(column);
            let pad = column.saturating_sub(width(&name));
            let mut spans = vec![Span::new(if picked { "› " } else { "  " }, style), Span::new(name, style)];
            let description = clean(command.description.lines().next().unwrap_or_default());
            if !description.is_empty() && columns > used + 2 + 6 {
                spans.push(Span::new(format!("{}  {}", " ".repeat(pad), clip(&description, columns - used - 2)), DIM));
            }
            Line::new(spans)
        })
        .collect();
    if matches.len() > OFFERED {
        out.push(Line::styled(clip(&format!("  {} of {} · ↑↓ for more", at + 1, matches.len()), columns), DIM));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn menu(labels: &[&str]) -> Menu {
        Menu::new("Pick one", labels.iter().map(|label| Item::new(*label, "")).collect(), "Nothing here")
    }

    fn text(lines: &[Line]) -> String {
        lines.iter().map(Line::text).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn the_arrows_go_round_and_enter_picks() {
        let mut menu = menu(&["one", "two", "three"]);
        assert_eq!(menu.key(press(KeyCode::Down)), Picked::Stay);
        assert_eq!(menu.key(press(KeyCode::Enter)), Picked::Item(1));
        menu.key(press(KeyCode::Down));
        menu.key(press(KeyCode::Down));
        assert_eq!(menu.key(press(KeyCode::Enter)), Picked::Item(0));
        menu.key(press(KeyCode::Up));
        assert_eq!(menu.key(press(KeyCode::Enter)), Picked::Item(2));
        assert_eq!(menu.key(press(KeyCode::Esc)), Picked::Cancel);
    }

    #[test]
    fn it_starts_on_the_one_in_use() {
        let mut items = vec![Item::new("one", ""), Item::new("two", ""), Item::new("three", "")];
        items[2].current = true;
        let mut menu = Menu::new("Pick one", items, "");
        assert!(text(&menu.lines(40, 10)).contains("› three  in use"));
        assert_eq!(menu.key(press(KeyCode::Enter)), Picked::Item(2));
    }

    #[test]
    fn typing_narrows_the_list_and_the_pick_is_its_place_in_the_whole_list() {
        let mut menu = Menu::new(
            "Pick a chat",
            vec![Item::new("Fix the test", "2 hours ago"), Item::new("Write the docs", "3 days ago"), Item::new("Fix the build", "just now")],
            "",
        );
        for c in "fix".chars() {
            menu.key(press(KeyCode::Char(c)));
        }
        let shown = text(&menu.lines(60, 10));
        assert!(shown.contains("Pick a chat · fix") && shown.contains("Fix the build") && !shown.contains("Write the docs"), "{shown}");
        menu.key(press(KeyCode::Down));
        assert_eq!(menu.key(press(KeyCode::Enter)), Picked::Item(2));
        // The detail is searched too; Esc first clears what was typed.
        assert_eq!(menu.key(press(KeyCode::Esc)), Picked::Stay);
        for c in "days".chars() {
            menu.key(press(KeyCode::Char(c)));
        }
        assert_eq!(menu.key(press(KeyCode::Enter)), Picked::Item(1));
        menu.key(press(KeyCode::Char('z')));
        assert!(text(&menu.lines(60, 10)).contains("Nothing matches"));
        assert_eq!(menu.key(press(KeyCode::Enter)), Picked::Stay);
    }

    #[test]
    fn a_long_list_shows_the_rows_around_the_arrows() {
        let labels: Vec<String> = (1..=30).map(|n| format!("item {n}")).collect();
        let mut menu = menu(&labels.iter().map(String::as_str).collect::<Vec<_>>());
        let shown = text(&menu.lines(40, 5));
        assert!(shown.contains("› item 1\n") && shown.contains("item 5") && !shown.contains("item 6") && shown.contains("↓ 25 more"), "{shown}");
        for _ in 0..12 {
            menu.key(press(KeyCode::Down));
        }
        let shown = text(&menu.lines(40, 5));
        assert!(shown.contains("› item 13") && shown.contains("↑ 10 more") && shown.contains("↓ 15 more"), "{shown}");
        menu.key(press(KeyCode::End));
        let shown = text(&menu.lines(40, 5));
        assert!(shown.contains("› item 30") && !shown.contains('↓'), "{shown}");
    }

    #[test]
    fn every_row_fits_however_narrow_the_terminal() {
        let mut items = vec![
            Item::new("A chat with a very long title that goes on and on and on", "2 hours ago · Claude Code · a1b2c3d4"),
            Item::new("短い", "たった今"),
        ];
        items[0].current = true;
        let menu = Menu::new("Open a chat from this project", items, "");
        for columns in [20, 31, 47, 80] {
            for line in menu.lines(columns, 10) {
                assert!(line.width() <= columns, "{columns}: {:?}", line.text());
            }
        }
    }

    #[test]
    fn an_empty_list_says_why_and_a_list_that_arrives_starts_on_the_one_in_use() {
        let mut menu = Menu::new("Model", Vec::new(), "Asking Claude Code for its models…");
        assert!(text(&menu.lines(60, 10)).contains("Asking Claude Code for its models…"));
        let mut items = vec![Item::new("Opus", ""), Item::new("Sonnet", "")];
        items[1].current = true;
        menu.set_items(items.clone());
        assert_eq!(menu.key(press(KeyCode::Enter)), Picked::Item(1));
        // Read again while the arrows are on another: they stay on it.
        menu.key(press(KeyCode::Up));
        items.insert(0, Item::new("Fable", ""));
        menu.set_items(items);
        assert_eq!(menu.key(press(KeyCode::Enter)), Picked::Item(1));
    }

    fn command(name: &str, description: &str) -> Command {
        Command {
            name: name.into(),
            description: description.into(),
            hint: None,
            aliases: Vec::new(),
            own: None,
        }
    }

    #[test]
    fn commands_are_offered_six_at_a_time_around_the_arrows() {
        let list: Vec<Command> = (1..=9).map(|n| command(&format!("cmd{n}"), "Does a thing")).collect();
        let matches: Vec<&Command> = list.iter().collect();
        let shown = text(&offered(&matches, 0, '/', 60));
        assert!(shown.starts_with("› /cmd1  Does a thing") && shown.contains("/cmd6") && !shown.contains("/cmd7") && shown.contains("1 of 9"), "{shown}");
        let shown = text(&offered(&matches, 8, '/', 60));
        assert!(shown.contains("› /cmd9") && !shown.contains("/cmd3\n"), "{shown}");
        // A few need no count under them.
        let shown = text(&offered(&matches[..2], 1, '$', 60));
        assert_eq!(shown, "  $cmd1  Does a thing\n› $cmd2  Does a thing");
        for line in offered(&matches, 3, '/', 22) {
            assert!(line.width() <= 22, "{:?}", line.text());
        }
    }

    #[test]
    fn a_long_hint_is_left_out_and_a_long_name_cut_so_descriptions_stay_in_view() {
        let mut long_hint = command("setup", "Sets things up");
        long_hint.hint = Some("[--request-id <uuid>] (--wizard posture=… scope=… depth=…)".into());
        let mut short_hint = command("mode", "Permission mode");
        short_hint.hint = Some("[mode]".into());
        let long_name = command("a-plugin-with-a-long-name:and-a-skill-with-one-too", "Does a thing");
        let list = [long_hint, short_hint, long_name];
        let matches: Vec<&Command> = list.iter().collect();
        let lines = offered(&matches, 0, '/', 100);
        let shown = text(&lines);
        assert!(shown.contains("› /setup") && !shown.contains("--request-id"), "{shown}");
        assert!(shown.contains("/mode [mode]"), "{shown}");
        assert!(shown.contains("/a-plugin-with-a-long-name:and-a-…  Does a thing"), "{shown}");
        // Every description starts in one column, in the row's first half.
        let starts: Vec<usize> = ["Sets things up", "Permission mode", "Does a thing"].iter().zip(&lines).map(|(words, line)| width(&line.text()[..line.text().find(words).unwrap()])).collect();
        assert!(starts.iter().all(|at| *at == starts[0] && *at < 50), "{starts:?}");
    }
}
