//! The message box of the terminal chat: the text being typed, where the
//! cursor is in it, and the messages sent before. Nothing here touches the
//! terminal: the caller hands in keys and pasted text, and asks for the rows
//! to draw and where the cursor goes.
//!
//! The text only ever holds line breaks and characters that can be shown, and
//! the cursor moves one character at a time.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::text;

/// The most sent messages kept to go back to.
const HISTORY: usize = 200;

/// What a key did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Not a key the editor takes (Esc, Tab, Ctrl+C, Ctrl+D, a key release...). The caller decides.
    Ignored,
    /// The text or the cursor changed (or the key was taken and did nothing).
    Changed,
    /// Enter: the caller should take the text and send it.
    Submit,
}

/// The editor's lines as shown, and where the cursor is in them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// Display rows, each with its prefix, none wider than the width asked for.
    pub lines: Vec<String>,
    /// (row, column) of the cursor in `lines`, column in screen columns, prefix included.
    pub cursor: (usize, usize),
}

/// The text being typed, the cursor in it, and the messages sent before.
#[derive(Debug, Default)]
pub struct Editor {
    text: String,
    /// Where the next character goes: a byte offset into `text`, never inside a character.
    cursor: usize,
    /// The column Up and Down aim for, while they follow one another.
    column: Option<usize>,
    /// Sent messages, newest last.
    history: Vec<String>,
    /// Which history entry the text is, while one is on show.
    shown: Option<usize>,
    /// What was typed before going back through the history.
    draft: String,
}

/// What a key asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Type(char),
    NewLine,
    Submit,
    Left,
    Right,
    WordLeft,
    WordRight,
    LineStart,
    LineEnd,
    Up,
    Down,
    Backspace,
    Delete,
    DeleteWord,
    DeleteToLineStart,
    DeleteToLineEnd,
}

impl Editor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether there is no text at all.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Replaces the text and puts the cursor at its end. The text is cleaned the way a paste is.
    pub fn set_text(&mut self, text: &str) {
        self.clear();
        self.insert(text);
    }

    /// Empties the text. The history stays.
    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.column = None;
        self.shown = None;
        self.draft.clear();
    }

    /// The text, leaving the editor empty. Text that isn't blank is added to the history.
    pub fn take(&mut self) -> String {
        let text = std::mem::take(&mut self.text);
        self.clear();
        self.remember(&text);
        text
    }

    /// Adds a sent message to the history without it having been typed here (a chat reopened).
    /// Blank text, and the newest entry over again, are left out.
    pub fn remember(&mut self, text: &str) {
        let text = plain(text);
        if text.trim().is_empty() || self.history.last() == Some(&text) {
            return;
        }
        self.history.push(text);
        if self.history.len() > HISTORY {
            self.history.remove(0);
            self.shown = self.shown.map(|entry| entry.saturating_sub(1));
        }
    }

    /// Pasted text goes in at the cursor: `\r\n` and `\r` become `\n`, tabs become four spaces,
    /// other control characters are dropped.
    pub fn insert(&mut self, text: &str) {
        self.column = None;
        self.put(&plain(text));
    }

    /// Takes one key. Shift changes nothing except with Enter.
    pub fn key(&mut self, key: KeyEvent) -> Outcome {
        let Some(action) = action(key, self.text.is_empty()) else {
            return Outcome::Ignored;
        };
        // Up and Down keep their column only while they follow one another.
        let column = self.column.take();
        match action {
            Action::Submit => return Outcome::Submit,
            Action::Type(c) => self.insert(c.encode_utf8(&mut [0; 4])),
            Action::NewLine => self.put("\n"),
            Action::Left => self.cursor = self.before(),
            Action::Right => self.cursor = self.after(),
            Action::WordLeft => self.cursor = self.word_start(),
            Action::WordRight => self.cursor = self.word_end(),
            Action::LineStart => self.cursor = self.line_start(),
            Action::LineEnd => self.cursor = self.line_end(),
            Action::Up => self.up(column),
            Action::Down => self.down(column),
            Action::Backspace => self.cut(self.before(), self.cursor),
            Action::Delete => self.cut(self.cursor, self.after()),
            Action::DeleteWord => self.cut(self.word_start(), self.cursor),
            Action::DeleteToLineStart => self.cut(self.line_start(), self.cursor),
            // At the end of a line there is only the line break left to delete.
            Action::DeleteToLineEnd => self.cut(self.cursor, self.line_end().max(self.after())),
        }
        Outcome::Changed
    }

    /// The text as rows no wider than `width`, broken between characters, never at words, so
    /// the cursor's place is exact. `first` goes before the first row and `rest` before every
    /// other. A cursor at the end of a full row is shown at the start of the next one. Rows
    /// only come out wider when `width` has no room for a character beside the prefix.
    pub fn layout(&self, width: usize, first: &str, rest: &str) -> Layout {
        let (first_width, rest_width) = (text::width(first), text::width(rest));
        let prefix_width = |row: usize| if row == 0 { first_width } else { rest_width };
        // Room for at least one character beside the prefix, however narrow the terminal.
        let room = |row: usize| width.saturating_sub(prefix_width(row)).max(1);

        // The rows above the one being filled, the row being filled, and the columns of text in it.
        let mut lines: Vec<String> = Vec::new();
        let mut row = first.to_string();
        let mut used = 0;
        let mut cursor = (0, 0);
        let mut at = 0;
        for (number, line) in self.text.split('\n').enumerate() {
            if number > 0 {
                lines.push(std::mem::replace(&mut row, rest.to_string()));
                used = 0;
            }
            for c in line.chars() {
                let w = char_width(c);
                // A character that doesn't fit, a wide one included, starts the next row.
                if w > 0 && used > 0 && used + w > room(lines.len()) {
                    lines.push(std::mem::replace(&mut row, rest.to_string()));
                    used = 0;
                }
                if at == self.cursor {
                    cursor = (lines.len(), used);
                }
                row.push(c);
                used += w;
                at += c.len_utf8();
            }
            if at == self.cursor {
                // After the last character of a full row: a row of its own, so the terminal's
                // cursor never sits past the last column.
                if used >= room(lines.len()) {
                    lines.push(std::mem::replace(&mut row, rest.to_string()));
                    used = 0;
                }
                cursor = (lines.len(), used);
            }
            // The line break.
            at += 1;
        }
        lines.push(row);

        // Kept inside the width even when the terminal is too narrow for the prefix.
        cursor.1 = (cursor.1 + prefix_width(cursor.0)).min(width.saturating_sub(1));
        Layout { lines, cursor }
    }

    /// Puts `text` in at the cursor, which ends up after it. What is on show stops being a
    /// history entry.
    fn put(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.text.insert_str(self.cursor, text);
        self.cursor += text.len();
        self.shown = None;
    }

    /// Deletes the text between two offsets and puts the cursor there. What is on show stops
    /// being a history entry.
    fn cut(&mut self, from: usize, to: usize) {
        if from >= to {
            return;
        }
        self.text.replace_range(from..to, "");
        self.cursor = from;
        self.shown = None;
    }

    /// One character back from the cursor.
    fn before(&self) -> usize {
        self.text[..self.cursor].char_indices().next_back().map_or(0, |(at, _)| at)
    }

    /// One character on from the cursor.
    fn after(&self) -> usize {
        self.text[self.cursor..].chars().next().map_or(self.cursor, |c| self.cursor + c.len_utf8())
    }

    /// The start of the line the cursor is on.
    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map_or(0, |at| at + 1)
    }

    /// The end of the line the cursor is on, before its line break.
    fn line_end(&self) -> usize {
        self.text[self.cursor..].find('\n').map_or(self.text.len(), |at| self.cursor + at)
    }

    /// The start of the word before the cursor, past any spaces and punctuation between.
    fn word_start(&self) -> usize {
        let before = self.text[..self.cursor].trim_end_matches(|c| !in_word(c));
        before.trim_end_matches(in_word).len()
    }

    /// The end of the word after the cursor, past any spaces and punctuation between.
    fn word_end(&self) -> usize {
        let after = self.text[self.cursor..].trim_start_matches(|c| !in_word(c));
        self.text.len() - after.trim_start_matches(in_word).len()
    }

    /// To the line above, or on the first line to the history entry before this one.
    fn up(&mut self, column: Option<usize>) {
        let start = self.line_start();
        if start == 0 {
            return self.older();
        }
        let column = column.unwrap_or_else(|| text::width(&self.text[start..self.cursor]));
        let above = self.text[..start - 1].rfind('\n').map_or(0, |at| at + 1);
        self.go_to(above, column);
    }

    /// To the line below, or on the last line to the history entry after this one.
    fn down(&mut self, column: Option<usize>) {
        let end = self.line_end();
        if end == self.text.len() {
            return self.newer();
        }
        let column = column.unwrap_or_else(|| text::width(&self.text[self.line_start()..self.cursor]));
        self.go_to(end + 1, column);
    }

    /// Puts the cursor on the line that starts at `start`, at `column` or as near as the line
    /// reaches, and keeps the column for the next Up or Down.
    fn go_to(&mut self, start: usize, column: usize) {
        let mut used = 0;
        self.cursor = start;
        for c in self.text[start..].chars() {
            used += char_width(c);
            if c == '\n' || used > column {
                break;
            }
            self.cursor += c.len_utf8();
        }
        self.column = Some(column);
    }

    /// Shows the history entry before the one on show. The text typed so far is kept as the draft.
    fn older(&mut self) {
        let entry = match self.shown {
            Some(0) => return,
            Some(entry) => entry - 1,
            None if self.history.is_empty() => return,
            None => {
                self.draft = std::mem::take(&mut self.text);
                self.history.len() - 1
            }
        };
        self.show(entry);
    }

    /// Shows the history entry after the one on show, and after the newest, the draft again.
    fn newer(&mut self) {
        let Some(entry) = self.shown else { return };
        if entry + 1 < self.history.len() {
            self.show(entry + 1);
        } else {
            self.text = std::mem::take(&mut self.draft);
            self.cursor = self.text.len();
            self.shown = None;
        }
    }

    /// Makes a history entry the text, with the cursor at its end. The entry itself is copied,
    /// so editing what is shown never changes it.
    fn show(&mut self, entry: usize) {
        let Some(text) = self.history.get(entry) else { return };
        self.text = text.clone();
        self.cursor = self.text.len();
        self.shown = Some(entry);
    }
}

/// What `key` asks for, or None when the editor leaves the key to the caller. `empty` is
/// whether there is no text: then Ctrl+D is the caller's (it quits).
fn action(key: KeyEvent, empty: bool) -> Option<Action> {
    let held = key.modifiers;
    // Windows also reports every key let go. A key held with Cmd or the Windows key is a
    // shortcut, never typing.
    if key.kind == KeyEventKind::Release
        || held.intersects(KeyModifiers::SUPER | KeyModifiers::HYPER | KeyModifiers::META)
    {
        return None;
    }
    let ctrl = held.contains(KeyModifiers::CONTROL);
    let alt = held.contains(KeyModifiers::ALT);
    let shift = held.contains(KeyModifiers::SHIFT);

    Some(match key.code {
        KeyCode::Char(c) => match (ctrl, alt, c.to_ascii_lowercase()) {
            (false, false, _) => Action::Type(c),
            // Windows reports AltGr, which types a key's third character, as Ctrl+Alt.
            (true, true, _) if cfg!(windows) => Action::Type(c),
            (true, false, 'a') => Action::LineStart,
            (true, false, 'e') => Action::LineEnd,
            (true, false, 'b') => Action::Left,
            (true, false, 'f') => Action::Right,
            (true, false, 'p') => Action::Up,
            (true, false, 'n') => Action::Down,
            (true, false, 'j') => Action::NewLine,
            (true, false, 'h') => Action::Backspace,
            (true, false, 'd') if !empty => Action::Delete,
            (true, false, 'w') => Action::DeleteWord,
            (true, false, 'u') => Action::DeleteToLineStart,
            (true, false, 'k') => Action::DeleteToLineEnd,
            // What a macOS terminal sends for Alt+Left and Alt+Right.
            (false, true, 'b') => Action::WordLeft,
            (false, true, 'f') => Action::WordRight,
            _ => return None,
        },
        KeyCode::Enter if alt || shift => Action::NewLine,
        KeyCode::Enter => Action::Submit,
        KeyCode::Backspace if alt => Action::DeleteWord,
        KeyCode::Backspace => Action::Backspace,
        KeyCode::Delete => Action::Delete,
        KeyCode::Left if alt || ctrl => Action::WordLeft,
        KeyCode::Left => Action::Left,
        KeyCode::Right if alt || ctrl => Action::WordRight,
        KeyCode::Right => Action::Right,
        KeyCode::Home => Action::LineStart,
        KeyCode::End => Action::LineEnd,
        KeyCode::Up => Action::Up,
        KeyCode::Down => Action::Down,
        _ => return None,
    })
}

/// `text` as the editor keeps it: every line break a `\n`, tabs as four spaces, and no other
/// control character, so nothing in it can move the terminal's cursor when drawn.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                chars.next_if_eq(&'\n');
                out.push('\n');
            }
            '\n' => out.push('\n'),
            '\t' => out.push_str("    "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Whether `c` is part of a word, for the keys that jump or delete a word at a time.
fn in_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Columns `c` takes on screen.
fn char_width(c: char) -> usize {
    text::width(c.encode_utf8(&mut [0; 4]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        ctrl_key(KeyCode::Char(c))
    }

    fn ctrl_key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::CONTROL)
    }

    fn alt(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::ALT)
    }

    /// An editor holding `text`, with the cursor where `|` is in it.
    fn editor(text: &str) -> Editor {
        let at = text.find('|').expect("a | for the cursor");
        let mut editor = Editor::new();
        editor.set_text(&text.replace('|', ""));
        editor.cursor = at;
        editor
    }

    /// The editor's text with `|` where the cursor is.
    fn shown(editor: &Editor) -> String {
        let (before, after) = editor.text.split_at(editor.cursor);
        format!("{before}|{after}")
    }

    /// Presses each key in turn; every one must be taken.
    fn keys(editor: &mut Editor, keys: &[KeyEvent]) {
        for &key in keys {
            assert_eq!(editor.key(key), Outcome::Changed, "{key:?}");
        }
    }

    #[test]
    fn typing_then_enter_sends_the_text() {
        let mut e = Editor::new();
        assert!(e.is_empty());
        keys(&mut e, &[KeyEvent::new(KeyCode::Char('H'), KeyModifiers::SHIFT), press(KeyCode::Char('i'))]);
        keys(&mut e, &[press(KeyCode::Left), press(KeyCode::Char('é'))]);
        keys(&mut e, &[press(KeyCode::End), press(KeyCode::Char('!'))]);
        assert_eq!(e.text(), "Héi!");

        // Enter only says so: the text is the caller's to take.
        assert_eq!(e.key(press(KeyCode::Enter)), Outcome::Submit);
        assert_eq!(e.take(), "Héi!");
        assert!(e.is_empty());
        assert_eq!(e.key(press(KeyCode::Enter)), Outcome::Submit);
    }

    #[test]
    fn enter_sends_and_alt_enter_adds_a_line() {
        let mut e = editor("one|");
        keys(&mut e, &[alt(KeyCode::Enter), press(KeyCode::Char('2'))]);
        keys(&mut e, &[KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT), press(KeyCode::Char('3'))]);
        keys(&mut e, &[ctrl('j'), press(KeyCode::Char('4'))]);
        assert_eq!(shown(&e), "one\n2\n3\n4|");
        assert_eq!(e.key(press(KeyCode::Enter)), Outcome::Submit);
        assert_eq!(e.text(), "one\n2\n3\n4");
    }

    #[test]
    fn a_paste_goes_in_at_the_cursor_with_plain_line_breaks() {
        let mut e = editor("a|z");
        e.insert("1\r\n2\r3\n\t4\u{1b}[0m\u{7}");
        assert_eq!(shown(&e), "a1\n2\n3\n    4[0m|z");
        e.set_text("x\r\ny");
        assert_eq!(shown(&e), "x\ny|");
    }

    #[test]
    fn backspace_and_delete_join_two_lines() {
        let mut e = editor("ab\n|cd");
        keys(&mut e, &[press(KeyCode::Backspace)]);
        assert_eq!(shown(&e), "ab|cd");
        keys(&mut e, &[ctrl('h')]);
        assert_eq!(shown(&e), "a|cd");

        let mut e = editor("ab|\ncd");
        keys(&mut e, &[press(KeyCode::Delete)]);
        assert_eq!(shown(&e), "ab|cd");
        keys(&mut e, &[ctrl('d')]);
        assert_eq!(shown(&e), "ab|d");

        // At either end there is nothing to delete, and the key is still taken.
        let mut e = editor("|日");
        keys(&mut e, &[press(KeyCode::Backspace), press(KeyCode::End), press(KeyCode::Delete)]);
        assert_eq!(shown(&e), "日|");
    }

    #[test]
    fn ctrl_d_deletes_and_on_an_empty_box_is_left_to_the_caller() {
        let mut e = editor("a|");
        assert_eq!(e.key(ctrl('d')), Outcome::Changed);
        assert_eq!(e.text(), "a");
        e.clear();
        assert_eq!(e.key(ctrl('d')), Outcome::Ignored);
    }

    #[test]
    fn left_and_right_cross_line_breaks() {
        let mut e = editor("ab\n|日c");
        keys(&mut e, &[press(KeyCode::Left)]);
        assert_eq!(shown(&e), "ab|\n日c");
        keys(&mut e, &[ctrl('f'), press(KeyCode::Right)]);
        assert_eq!(shown(&e), "ab\n日|c");
        keys(&mut e, &[ctrl('b'), ctrl('b'), ctrl('b'), ctrl('b'), ctrl('b')]);
        assert_eq!(shown(&e), "|ab\n日c");
    }

    #[test]
    fn home_and_end_stay_on_the_line() {
        let mut e = editor("one\ntw|o\nthree");
        keys(&mut e, &[press(KeyCode::Home)]);
        assert_eq!(shown(&e), "one\n|two\nthree");
        keys(&mut e, &[press(KeyCode::End)]);
        assert_eq!(shown(&e), "one\ntwo|\nthree");
        keys(&mut e, &[ctrl('a'), ctrl('a')]);
        assert_eq!(shown(&e), "one\n|two\nthree");
        keys(&mut e, &[ctrl('e'), ctrl('e')]);
        assert_eq!(shown(&e), "one\ntwo|\nthree");
        // With Caps Lock on, Windows sends the letter as a capital.
        keys(&mut e, &[ctrl('A')]);
        assert_eq!(shown(&e), "one\n|two\nthree");
    }

    #[test]
    fn word_jumps_skip_spaces_and_punctuation() {
        let mut e = editor("foo.bar(baz_1),   qux  |");
        let left = [
            (alt(KeyCode::Left), "foo.bar(baz_1),   |qux  "),
            (ctrl_key(KeyCode::Left), "foo.bar(|baz_1),   qux  "),
            (alt(KeyCode::Char('b')), "foo.|bar(baz_1),   qux  "),
            (alt(KeyCode::Left), "|foo.bar(baz_1),   qux  "),
            // There is no word further back.
            (alt(KeyCode::Left), "|foo.bar(baz_1),   qux  "),
        ];
        for (key, stop) in left {
            keys(&mut e, &[key]);
            assert_eq!(shown(&e), stop);
        }

        let right = [
            (alt(KeyCode::Right), "foo|.bar(baz_1),   qux  "),
            (ctrl_key(KeyCode::Right), "foo.bar|(baz_1),   qux  "),
            (alt(KeyCode::Char('f')), "foo.bar(baz_1|),   qux  "),
            (alt(KeyCode::Right), "foo.bar(baz_1),   qux|  "),
            // With no word left to reach, a jump goes to the end.
            (alt(KeyCode::Right), "foo.bar(baz_1),   qux  |"),
        ];
        for (key, stop) in right {
            keys(&mut e, &[key]);
            assert_eq!(shown(&e), stop);
        }

        // A jump crosses line breaks like any other space.
        let mut e = editor("one\n\n  |two");
        keys(&mut e, &[alt(KeyCode::Left)]);
        assert_eq!(shown(&e), "|one\n\n  two");
    }

    #[test]
    fn word_delete_takes_the_word_and_what_follows_it() {
        let mut e = editor("say hello,   world!!  |after");
        keys(&mut e, &[ctrl('w')]);
        assert_eq!(shown(&e), "say hello,   |after");
        keys(&mut e, &[alt(KeyCode::Backspace)]);
        assert_eq!(shown(&e), "say |after");
        keys(&mut e, &[ctrl('w'), ctrl('w')]);
        assert_eq!(shown(&e), "|after");

        // Punctuation alone goes too.
        let mut e = editor("?!|x");
        keys(&mut e, &[ctrl('w')]);
        assert_eq!(shown(&e), "|x");
    }

    #[test]
    fn ctrl_u_and_ctrl_k_delete_to_the_ends_of_the_line() {
        let mut e = editor("one\ntw|o\nthree");
        keys(&mut e, &[ctrl('u')]);
        assert_eq!(shown(&e), "one\n|o\nthree");
        // At the line's start there is nothing before the cursor to delete.
        keys(&mut e, &[ctrl('u')]);
        assert_eq!(shown(&e), "one\n|o\nthree");

        keys(&mut e, &[ctrl('k')]);
        assert_eq!(shown(&e), "one\n|\nthree");
        // At the line's end, the next line is joined on.
        keys(&mut e, &[ctrl('k')]);
        assert_eq!(shown(&e), "one\n|three");
        keys(&mut e, &[ctrl('k'), ctrl('k')]);
        assert_eq!(shown(&e), "one\n|");
    }

    #[test]
    fn up_and_down_keep_the_column() {
        let mut e = editor("abcdef\nab\nabcde|f");
        keys(&mut e, &[press(KeyCode::Up)]);
        assert_eq!(shown(&e), "abcdef\nab|\nabcdef");
        // The short line in between doesn't lose the column.
        keys(&mut e, &[press(KeyCode::Up)]);
        assert_eq!(shown(&e), "abcde|f\nab\nabcdef");
        keys(&mut e, &[ctrl('n')]);
        assert_eq!(shown(&e), "abcdef\nab|\nabcdef");
        keys(&mut e, &[press(KeyCode::Down)]);
        assert_eq!(shown(&e), "abcdef\nab\nabcde|f");

        // Any other key, and the column is where the cursor now is.
        keys(&mut e, &[ctrl('p'), press(KeyCode::Left), ctrl('p')]);
        assert_eq!(shown(&e), "a|bcdef\nab\nabcdef");
        // The same after a paste.
        keys(&mut e, &[press(KeyCode::End), press(KeyCode::Down)]);
        e.insert("c");
        keys(&mut e, &[press(KeyCode::Down)]);
        assert_eq!(shown(&e), "abcdef\nabc\nabc|def");
    }

    #[test]
    fn up_and_down_count_columns_not_characters() {
        // "日本" is as wide as "abcd": the cursor lands under where it was.
        let mut e = editor("abcdef\n日本|語");
        keys(&mut e, &[press(KeyCode::Up)]);
        assert_eq!(shown(&e), "abcd|ef\n日本語");
        keys(&mut e, &[press(KeyCode::Right), press(KeyCode::Down)]);
        // Column 5 is the middle of "語": the cursor stays before it.
        assert_eq!(shown(&e), "abcdef\n日本|語");
    }

    #[test]
    fn up_goes_back_through_the_history_and_down_returns_to_the_draft() {
        let mut e = Editor::new();
        e.remember("first");
        e.set_text("second\nline");
        assert_eq!(e.take(), "second\nline");

        e.insert("draft");
        keys(&mut e, &[press(KeyCode::Up)]);
        assert_eq!(shown(&e), "second\nline|");
        // Inside a history entry of several lines, Up first climbs its lines.
        keys(&mut e, &[press(KeyCode::Up)]);
        assert_eq!(shown(&e), "seco|nd\nline");
        keys(&mut e, &[ctrl('p')]);
        assert_eq!(shown(&e), "first|");
        // There is nothing older: the cursor stays where it is.
        keys(&mut e, &[press(KeyCode::Left), press(KeyCode::Up)]);
        assert_eq!(shown(&e), "firs|t");

        keys(&mut e, &[press(KeyCode::Down)]);
        assert_eq!(shown(&e), "second\nline|");
        keys(&mut e, &[ctrl('n')]);
        assert_eq!(shown(&e), "draft|");
        // There is nothing newer than the draft.
        keys(&mut e, &[press(KeyCode::Down)]);
        assert_eq!(shown(&e), "draft|");
    }

    #[test]
    fn editing_a_history_entry_makes_it_the_draft() {
        let mut e = Editor::new();
        e.remember("one");
        e.remember("two");
        e.insert("typed");
        keys(&mut e, &[press(KeyCode::Up), press(KeyCode::Up), press(KeyCode::Char('!'))]);
        assert_eq!(shown(&e), "one!|");

        // "one!" is now what Down comes back to, and "one" itself is as it was.
        keys(&mut e, &[press(KeyCode::Up)]);
        assert_eq!(shown(&e), "two|");
        keys(&mut e, &[press(KeyCode::Down)]);
        assert_eq!(shown(&e), "one!|");

        // Deleting counts as editing just as typing does.
        keys(&mut e, &[press(KeyCode::Up), press(KeyCode::Backspace), press(KeyCode::Up), press(KeyCode::Down)]);
        assert_eq!(shown(&e), "tw|");
        assert_eq!(e.history, ["one", "two"]);
    }

    #[test]
    fn clearing_while_a_history_entry_shows_starts_afresh() {
        let mut e = Editor::new();
        e.remember("one");
        e.remember("two");
        keys(&mut e, &[press(KeyCode::Up), press(KeyCode::Up)]);
        e.clear();
        // The empty box is what is being typed now: there is nothing newer to go down to.
        keys(&mut e, &[press(KeyCode::Down)]);
        assert_eq!(shown(&e), "|");
        keys(&mut e, &[press(KeyCode::Up)]);
        assert_eq!(shown(&e), "two|");
    }

    #[test]
    fn the_history_skips_blanks_and_repeats_and_keeps_the_newest_200() {
        let mut e = Editor::new();
        e.set_text("  \n ");
        assert_eq!(e.take(), "  \n ");
        e.remember("");
        e.remember("same");
        e.set_text("same");
        e.take();
        assert_eq!(e.history, ["same"]);

        for n in 0..300 {
            e.remember(&format!("message {n}"));
        }
        assert_eq!(e.history.len(), HISTORY);
        assert_eq!(e.history[0], "message 100");
        keys(&mut e, &[press(KeyCode::Up)]);
        assert_eq!(e.text(), "message 299");

        // Dropping the oldest entry doesn't lose the place of the one on show.
        e.remember("one more");
        keys(&mut e, &[press(KeyCode::Up)]);
        assert_eq!(e.text(), "message 298");
    }

    #[test]
    fn a_key_release_is_ignored() {
        let mut e = editor("a|");
        for code in [KeyCode::Char('x'), KeyCode::Enter, KeyCode::Backspace] {
            let release = KeyEvent::new_with_kind(code, KeyModifiers::NONE, KeyEventKind::Release);
            assert_eq!(e.key(release), Outcome::Ignored);
        }
        assert_eq!(shown(&e), "a|");

        // A key held down types again and again.
        let repeat = KeyEvent::new_with_kind(KeyCode::Char('x'), KeyModifiers::NONE, KeyEventKind::Repeat);
        assert_eq!(e.key(repeat), Outcome::Changed);
        assert_eq!(shown(&e), "ax|");
    }

    #[test]
    fn keys_the_editor_has_no_use_for_are_left_to_the_caller() {
        let mut e = editor("a|");
        let left_alone = [
            press(KeyCode::Esc),
            press(KeyCode::Tab),
            press(KeyCode::BackTab),
            press(KeyCode::F(1)),
            press(KeyCode::PageUp),
            ctrl('c'),
            ctrl('l'),
            alt(KeyCode::Char('x')),
            KeyEvent::new(KeyCode::Char('v'), KeyModifiers::SUPER),
        ];
        for key in left_alone {
            assert_eq!(e.key(key), Outcome::Ignored, "{key:?}");
        }
        assert_eq!(shown(&e), "a|");
    }

    #[test]
    fn ctrl_alt_types_only_where_it_is_altgr() {
        let mut e = Editor::new();
        let alt_gr = KeyEvent::new(KeyCode::Char('@'), KeyModifiers::CONTROL | KeyModifiers::ALT);
        if cfg!(windows) {
            assert_eq!(e.key(alt_gr), Outcome::Changed);
            assert_eq!(e.text(), "@");
        } else {
            assert_eq!(e.key(alt_gr), Outcome::Ignored);
            assert_eq!(e.text(), "");
        }
    }

    #[test]
    fn an_empty_editor_is_one_row_with_the_cursor_after_the_prefix() {
        let layout = Editor::new().layout(20, "> ", "  ");
        assert_eq!(layout, Layout { lines: vec!["> ".into()], cursor: (0, 2) });
    }

    #[test]
    fn a_long_line_wraps_between_characters() {
        let e = editor("abcdefg|hij");
        let layout = e.layout(6, "> ", "  ");
        assert_eq!(layout.lines, ["> abcd", "  efgh", "  ij"]);
        assert_eq!(layout.cursor, (1, 5));

        // Words are not kept whole.
        let e = editor("ab cd ef|");
        let layout = e.layout(6, "> ", "  ");
        assert_eq!(layout.lines, ["> ab c", "  d ef", "  "]);
    }

    #[test]
    fn a_cursor_at_the_end_of_a_full_row_goes_to_the_next_row() {
        // Between two rows of one line: the start of the second.
        let layout = editor("abcd|efgh").layout(6, "> ", "  ");
        assert_eq!(layout.lines, ["> abcd", "  efgh"]);
        assert_eq!(layout.cursor, (1, 2));

        // After the last row: an empty row is added for it.
        let layout = editor("abcdefgh|").layout(6, "> ", "  ");
        assert_eq!(layout.lines, ["> abcd", "  efgh", "  "]);
        assert_eq!(layout.cursor, (2, 2));

        // The same at the end of a full line with more lines below it.
        let layout = editor("abcd|\nef").layout(6, "> ", "  ");
        assert_eq!(layout.lines, ["> abcd", "  ", "  ef"]);
        assert_eq!(layout.cursor, (1, 2));

        // Elsewhere the full line takes no extra row.
        let layout = editor("abcd\ne|f").layout(6, "> ", "  ");
        assert_eq!(layout.lines, ["> abcd", "  ef"]);
        assert_eq!(layout.cursor, (1, 3));
    }

    #[test]
    fn a_wide_character_that_does_not_fit_moves_to_the_next_row() {
        let e = editor("abc|日本語");
        let layout = e.layout(6, "> ", "  ");
        // "日" would need columns 4 and 5 of a 4-column row.
        assert_eq!(layout.lines, ["> abc", "  日本", "  語"]);
        // The cursor is before "日", so it goes with it.
        assert_eq!(layout.cursor, (1, 2));
        assert!(layout.lines.iter().all(|line| text::width(line) <= 6));

        let layout = editor("abc日|本語").layout(6, "> ", "  ");
        assert_eq!(layout.cursor, (1, 4));
    }

    #[test]
    fn each_line_of_the_text_starts_a_row() {
        let e = editor("one\n\nthree|");
        let layout = e.layout(20, "> ", "  ");
        assert_eq!(layout.lines, ["> one", "  ", "  three"]);
        assert_eq!(layout.cursor, (2, 7));

        assert_eq!(editor("one\n|\nthree").layout(20, "> ", "  ").cursor, (1, 2));
        // A line break at the very end gives an empty row to type on.
        let layout = editor("one\n|").layout(20, "> ", "  ");
        assert_eq!(layout.lines, ["> one", "  "]);
        assert_eq!(layout.cursor, (1, 2));
    }

    #[test]
    fn a_mark_on_a_character_stays_on_its_row() {
        // "d" with an accent of its own fills the row; the accent takes no column.
        let layout = editor("abcd\u{301}|e").layout(6, "> ", "  ");
        assert_eq!(layout.lines, ["> abcd\u{301}", "  e"]);
        assert_eq!(layout.cursor, (1, 2));

        // Even on a row that a wide character has overfilled.
        let layout = editor("日\u{3099}|").layout(3, "> ", "  ");
        assert_eq!(layout.lines, ["> 日\u{3099}", "  "]);
    }

    #[test]
    fn prefixes_of_different_widths_each_leave_their_own_room() {
        let layout = editor("abcdefgh|").layout(6, ">>> ", " ");
        assert_eq!(layout.lines, [">>> ab", " cdefg", " h"]);
        assert_eq!(layout.cursor, (2, 2));
    }

    #[test]
    fn no_width_is_too_narrow_to_lay_out() {
        let e = editor("ab日|\nc");
        for width in 0..8 {
            let layout = e.layout(width, "> ", "  ");
            let (row, column) = layout.cursor;
            assert!(row < layout.lines.len());
            assert!(column < width.max(1));
        }
        // With no room at all, every character still gets a row, and so does the cursor.
        assert_eq!(e.layout(0, "> ", "  ").lines, ["> a", "  b", "  日", "  ", "  c"]);
        assert_eq!(Editor::new().layout(0, "> ", "  ").lines, ["> "]);
    }

    #[test]
    fn whatever_is_pressed_the_rows_hold_the_text_and_the_cursor_stays_inside() {
        let pool = [
            press(KeyCode::Char('a')),
            press(KeyCode::Char(' ')),
            press(KeyCode::Char('.')),
            press(KeyCode::Char('日')),
            alt(KeyCode::Enter),
            press(KeyCode::Left),
            press(KeyCode::Right),
            press(KeyCode::Up),
            press(KeyCode::Down),
            press(KeyCode::Home),
            press(KeyCode::End),
            alt(KeyCode::Left),
            alt(KeyCode::Right),
            press(KeyCode::Backspace),
            press(KeyCode::Delete),
            ctrl('w'),
            ctrl('u'),
            ctrl('k'),
            press(KeyCode::Enter),
        ];
        let mut e = Editor::new();
        // The same keys every run: a small generator stands in for a random one.
        let mut seed: u64 = 7;
        for _ in 0..20_000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            // The extra picks all go to the four keys that type, so the text grows.
            let pick = (seed >> 33) as usize % (pool.len() + 12);
            let key = pool[if pick < pool.len() { pick } else { pick % 4 }];
            if e.key(key) == Outcome::Submit {
                e.take();
            }
            assert!(e.text.is_char_boundary(e.cursor));

            for width in [4, 5, 9, 40] {
                let layout = e.layout(width, "> ", "  ");
                let rows: Vec<&str> = layout.lines.iter().map(|line| &line[2..]).collect();
                assert_eq!(rows.concat(), e.text.replace('\n', ""));
                assert!(layout.lines.iter().all(|line| text::width(line) <= width), "{:?}", layout.lines);

                // The cursor is as far into the rows as it is into the text.
                let (row, column) = layout.cursor;
                assert!((2..width).contains(&column));
                let in_row = rows[row].chars().scan(0, |used, c| {
                    *used += char_width(c);
                    Some(*used)
                });
                let in_row = in_row.take_while(|&used| used <= column - 2).count();
                let before = rows[..row].concat().chars().count() + in_row;
                assert_eq!(before, e.text[..e.cursor].chars().filter(|&c| c != '\n').count());
            }
        }
    }
}
