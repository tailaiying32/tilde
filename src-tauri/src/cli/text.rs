//! Styled text for the terminal: spans, lines and wrapping. Nothing here
//! touches the terminal, so everything built on it can be tested as plain
//! values; `render.rs` turns lines into escape codes.

use unicode_width::UnicodeWidthChar;

/// The terminal's own colours, so the user's theme decides the shade, and
/// one of Tilde's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Color {
    Red,
    Green,
    Yellow,
    Cyan,
    /// The app's amber (`--accent` in app.css): that very shade where the
    /// terminal takes any, else the nearest it has.
    Accent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    pub fg: Option<Color>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

impl Style {
    pub const PLAIN: Style = Style { fg: None, bold: false, dim: false, italic: false, underline: false, strike: false };

    pub const fn fg(mut self, color: Color) -> Self {
        self.fg = Some(color);
        self
    }
    pub const fn bold(mut self) -> Self {
        self.bold = true;
        self
    }
    pub const fn dim(mut self) -> Self {
        self.dim = true;
        self
    }
    pub const fn italic(mut self) -> Self {
        self.italic = true;
        self
    }
    pub const fn underline(mut self) -> Self {
        self.underline = true;
        self
    }
    pub const fn strike(mut self) -> Self {
        self.strike = true;
        self
    }
}

/// A run of text in one style. Never holds a line break or a control
/// character (see `clean`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Span {
    pub text: String,
    pub style: Style,
}

impl Span {
    pub fn new(text: impl Into<String>, style: Style) -> Self {
        Span { text: text.into(), style }
    }
    pub fn plain(text: impl Into<String>) -> Self {
        Span::new(text, Style::PLAIN)
    }
}

/// One line on screen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Line {
    pub spans: Vec<Span>,
}

impl Line {
    pub fn new(spans: Vec<Span>) -> Self {
        Line { spans }
    }
    pub fn plain(text: impl Into<String>) -> Self {
        Line { spans: vec![Span::plain(text)] }
    }
    pub fn styled(text: impl Into<String>, style: Style) -> Self {
        Line { spans: vec![Span::new(text, style)] }
    }
    pub fn empty() -> Self {
        Line::default()
    }
    pub fn push(&mut self, text: impl Into<String>, style: Style) {
        self.spans.push(Span::new(text, style));
    }
    /// The line's words, without style.
    #[cfg(test)]
    pub fn text(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }
    /// Columns the line takes on screen.
    pub fn width(&self) -> usize {
        self.spans.iter().map(|s| width(&s.text)).sum()
    }
    pub fn is_blank(&self) -> bool {
        self.spans.iter().all(|s| s.text.trim().is_empty())
    }
}

/// Columns `text` takes on screen. A wide character (CJK, most emoji) takes two.
pub fn width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

fn char_width(c: char) -> usize {
    UnicodeWidthChar::width(c).unwrap_or(0)
}

/// Text made safe to print: tabs become four spaces, and every other control
/// character is dropped, escape codes included, so a tool's output can't move
/// the cursor or recolour the screen. Line breaks are dropped too: split on
/// them first.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\t' => out.push_str("    "),
            // An escape sequence: `ESC [ ... letter`, or `ESC ] ... BEL`.
            '\u{1b}' => match chars.peek() {
                Some('[') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\u{07}' {
                            break;
                        }
                        if c == '\u{1b}' {
                            chars.next_if_eq(&'\\');
                            break;
                        }
                    }
                }
                _ => {
                    chars.next();
                }
            },
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// `text` cut to `max` columns, with "…" in place of what was cut.
pub fn clip(text: &str, max: usize) -> String {
    if width(text) <= max {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = char_width(c);
        if used + w + 1 > max {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
    out
}

/// Wraps a line to `width` columns at spaces; a word longer than a line is
/// broken where it must be.
pub fn wrap(line: &Line, width: usize) -> Vec<Line> {
    wrap_with(line, width, &[], &[])
}

/// Like `wrap`, with `first` put before the first line and `rest` before each
/// line after it (a list mark and its hanging indent, a quote's bar). Both
/// count towards the width. An empty line still gives one line: `first` alone.
pub fn wrap_with(line: &Line, width: usize, first: &[Span], rest: &[Span]) -> Vec<Line> {
    wrap_as(line, width, first, rest, false)
}

/// Like `wrap`, for text that is printed for good: a path or an address too
/// long for a row is left whole on a row of its own, for the terminal to
/// wrap. Cut here it would be two words to the terminal, no longer one thing
/// to click or to copy. Never for the live region, where a row wider than
/// the screen throws the count of rows off (see `render.rs`).
pub fn wrap_whole(line: &Line, width: usize) -> Vec<Line> {
    wrap_as(line, width, &[], &[], true)
}

/// Whether the line holds a word `wrap_whole` leaves whole: a path or an
/// address wider than `width`.
pub fn holds_whole(line: &Line, width: usize) -> bool {
    let text: String = line.spans.iter().map(|s| s.text.as_str()).collect();
    text.split(' ').any(|word| is_address(word) && self::width(word) > width)
}

/// A path or a web address, by its separators.
fn is_address(word: &str) -> bool {
    word.contains(['/', '\\'])
}

fn wrap_as(line: &Line, width: usize, first: &[Span], rest: &[Span], whole: bool) -> Vec<Line> {
    let prefix_width = |spans: &[Span]| spans.iter().map(|s| self::width(&s.text)).sum::<usize>();
    // Room for at least one character beside the prefix, however narrow the terminal.
    let room = |prefix: &[Span]| width.saturating_sub(prefix_width(prefix)).max(1);

    let chars: Vec<(char, Style)> = line.spans.iter().flat_map(|s| s.text.chars().map(move |c| (c, s.style))).collect();
    // The characters of words that are never cut: paths and addresses.
    let mut kept = vec![false; chars.len()];
    if whole {
        let mut at = 0;
        for word in chars.split(|&(c, _)| c == ' ') {
            if word.iter().any(|&(c, _)| c == '/' || c == '\\') {
                kept[at..at + word.len()].fill(true);
            }
            at += word.len() + 1;
        }
    }
    let mut rows: Vec<Vec<(char, Style)>> = Vec::new();
    let mut row: Vec<(char, Style)> = Vec::new();
    let mut used = 0;
    // Where the row can be broken: just after its last space.
    let mut break_at: Option<usize> = None;
    for (i, &(c, style)) in chars.iter().enumerate() {
        let w = char_width(c);
        // A row after the first doesn't start with the space it was broken at.
        if c == ' ' && row.is_empty() && !rows.is_empty() {
            continue;
        }
        if used + w > room(if rows.is_empty() { first } else { rest }) && !row.is_empty() {
            if c == ' ' {
                // The space that would overflow ends the row and is dropped.
                rows.push(std::mem::take(&mut row));
                used = 0;
                break_at = None;
                continue;
            }
            // Back to the last space, unless only spaces come before it (an indent).
            if let Some(at) = break_at.take().filter(|&at| row[..at].iter().any(|&(c, _)| c != ' ')) {
                let carried = row.split_off(at);
                rows.push(std::mem::take(&mut row));
                row = carried;
                used = row.iter().map(|&(c, _)| char_width(c)).sum();
            }
            // No space to go back to, or the word brought down fills its row
            // too: the word is cut here, unless it is one kept whole.
            if used + w > room(if rows.is_empty() { first } else { rest }) && !row.is_empty() && !kept[i] {
                rows.push(std::mem::take(&mut row));
                used = 0;
            }
        }
        row.push((c, style));
        used += w;
        if c == ' ' {
            break_at = Some(row.len());
        }
    }
    rows.push(row);

    let last_row = rows.len() - 1;
    rows.into_iter()
        .enumerate()
        .map(|(i, mut row)| {
            // A row that was broken at a space doesn't end with it.
            if i < last_row {
                while row.last().is_some_and(|&(c, _)| c == ' ') {
                    row.pop();
                }
            }
            let mut spans: Vec<Span> = if i == 0 { first.to_vec() } else { rest.to_vec() };
            // The prefix's own spans stay as they are; text joins only text.
            let prefix = spans.len();
            for (c, style) in row {
                let joins = spans.len() > prefix && spans.last().is_some_and(|last| last.style == style);
                match spans.last_mut() {
                    Some(last) if joins => last.text.push(c),
                    _ => spans.push(Span::new(c.to_string(), style)),
                }
            }
            Line { spans }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(lines: &[Line]) -> Vec<String> {
        lines.iter().map(Line::text).collect()
    }

    #[test]
    fn a_line_wraps_at_spaces() {
        let lines = wrap(&Line::plain("one two three four"), 9);
        assert_eq!(texts(&lines), ["one two", "three", "four"]);
    }

    #[test]
    fn a_long_word_is_broken_where_it_must_be() {
        let lines = wrap(&Line::plain("abcdefghij kl"), 4);
        assert_eq!(texts(&lines), ["abcd", "efgh", "ij", "kl"]);
    }

    #[test]
    fn a_row_never_starts_with_the_space_it_broke_at_nor_runs_over() {
        assert_eq!(texts(&wrap(&Line::plain("xxxxx  abcd日"), 5)), ["xxxxx", "abcd", "日"]);
        assert_eq!(texts(&wrap(&Line::plain("aa bbbbbb"), 4)), ["aa", "bbbb", "bb"]);
        // An indent stays where it is, with the start of a long word after it.
        assert_eq!(texts(&wrap(&Line::plain("  abcdefgh"), 5)), ["  abc", "defgh"]);
    }

    #[test]
    fn a_long_path_is_left_whole_where_asked_and_cut_everywhere_else() {
        let line = Line::plain("Saved to /Users/me/notes/a-long-file-name.md for you");
        // Cut, every row fits: the live region needs that.
        let cut = wrap(&line, 20);
        assert!(cut.iter().all(|row| row.width() <= 20), "{:?}", texts(&cut));
        // Whole, the path has a row of its own and the words around it wrap as usual.
        assert_eq!(texts(&wrap_whole(&line, 20)), ["Saved to", "/Users/me/notes/a-long-file-name.md", "for you"]);
        assert!(holds_whole(&wrap_whole(&line, 20)[1], 20));
        assert!(!holds_whole(&wrap_whole(&line, 20)[0], 20));
        // An address is one too; a long word that is neither is cut as ever.
        assert_eq!(texts(&wrap_whole(&Line::plain("see https://example.com/a/very/long/page"), 12)), ["see", "https://example.com/a/very/long/page"]);
        assert_eq!(texts(&wrap_whole(&Line::plain("abcdefghij kl"), 4)), ["abcd", "efgh", "ij", "kl"]);
        // One that fits is nothing special.
        assert_eq!(texts(&wrap_whole(&Line::plain("in src/a.rs and src/b.rs"), 12)), ["in src/a.rs", "and src/b.rs"]);
        // Styles are kept, and an indent stays before a path that starts the line.
        let code = Style::PLAIN.fg(Color::Cyan);
        let styled = Line::new(vec![Span::plain("  "), Span::new("/a/long/path/to/a/file.txt", code)]);
        let rows = wrap_whole(&styled, 10);
        assert_eq!(texts(&rows), ["  /a/long/path/to/a/file.txt"]);
        assert_eq!(rows[0].spans[1], Span::new("/a/long/path/to/a/file.txt", code));
    }

    #[test]
    fn prefixes_count_towards_the_width() {
        let first = [Span::plain("- ")];
        let rest = [Span::plain("  ")];
        let lines = wrap_with(&Line::plain("aaa bbb ccc"), 6, &first, &rest);
        assert_eq!(texts(&lines), ["- aaa", "  bbb", "  ccc"]);
    }

    #[test]
    fn an_empty_line_is_still_a_line() {
        assert_eq!(texts(&wrap(&Line::empty(), 10)), [""]);
        assert_eq!(texts(&wrap_with(&Line::empty(), 10, &[Span::plain("> ")], &[])), ["> "]);
    }

    #[test]
    fn styles_survive_wrapping() {
        let bold = Style::PLAIN.bold();
        let line = Line::new(vec![Span::plain("plain "), Span::new("bold words", bold)]);
        let lines = wrap(&line, 11);
        assert_eq!(texts(&lines), ["plain bold", "words"]);
        assert_eq!(lines[1].spans, [Span::new("words", bold)]);
    }

    #[test]
    fn wide_characters_take_two_columns() {
        assert_eq!(width("日本"), 4);
        assert_eq!(texts(&wrap(&Line::plain("日本語"), 4)), ["日本", "語"]);
    }

    #[test]
    fn control_characters_are_dropped() {
        assert_eq!(clean("a\tb"), "a    b");
        assert_eq!(clean("\u{1b}[31mred\u{1b}[0m"), "red");
        assert_eq!(clean("\u{1b}]0;title\u{07}text\r"), "text");
    }

    #[test]
    fn clip_marks_what_it_cut() {
        assert_eq!(clip("short", 10), "short");
        assert_eq!(clip("a long line", 6), "a lon…");
    }
}
