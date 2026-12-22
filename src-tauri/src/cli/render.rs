//! Drawing the chat in a terminal. What is printed for good scrolls away
//! like any program's output; under it sits a live region (the reply still
//! streaming in, the message box, the status line) that is wiped and drawn
//! again on every change.
//!
//! One draw is one write: go up to the live region's top, clear to the end
//! of the screen, print the new lines that are final, print the live region,
//! put the cursor in the message box. Only relative moves are used, so the
//! terminal is never asked where its cursor is. Every line handed in must
//! already fit the width, or the count of rows would be off.
//!
//! A terminal that changes width rewraps what is on it, each in its own
//! way, and the rows can't be counted any more. The screen is then wiped
//! (`wipe`) and everything is printed again for the new width.

use std::io::{self, Write};

use super::text::{Color, Line, Style, clean};

/// The colours a terminal takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Palette {
    /// None: `NO_COLOR` is set.
    Plain,
    /// The terminal's own eight.
    Basic,
    /// The 256 numbered ones.
    Numbered,
    /// Any shade.
    Any,
}

impl Palette {
    /// What the terminal says of itself, the way terminals do: in the
    /// environment.
    pub fn from_env() -> Palette {
        Palette::of(|name| std::env::var(name).ok())
    }

    fn of(var: impl Fn(&str) -> Option<String>) -> Palette {
        let set = |name: &str| var(name).filter(|value| !value.is_empty());
        if set("NO_COLOR").is_some() {
            return Palette::Plain;
        }
        // Windows Terminal takes any shade and doesn't always say so.
        if set("COLORTERM").is_some_and(|value| value == "truecolor" || value == "24bit") || set("WT_SESSION").is_some() {
            return Palette::Any;
        }
        if set("TERM").is_some_and(|term| term.contains("256color")) {
            return Palette::Numbered;
        }
        Palette::Basic
    }
}

pub struct Screen<W: Write> {
    out: W,
    /// The rows the live region took as last drawn.
    live_rows: usize,
    /// The cursor's row within the live region, from its top.
    cursor_row: usize,
    /// The next draw starts from an empty terminal.
    wipe: bool,
    palette: Palette,
}

impl<W: Write> Screen<W> {
    pub fn new(out: W, palette: Palette) -> Self {
        Screen {
            out,
            live_rows: 0,
            cursor_row: 0,
            wipe: false,
            palette,
        }
    }

    /// Prints `commit` for good above the live region, then draws `live` in
    /// its place. `cursor` is where the cursor goes in `live`, as (row,
    /// column); None hides it.
    pub fn draw(&mut self, commit: &[Line], live: &[Line], cursor: Option<(usize, usize)>) -> io::Result<()> {
        let mut buf = String::new();
        // One frame: terminals that know this hold the screen until the end mark.
        buf.push_str("\x1b[?2026h\x1b[?25l");
        if std::mem::take(&mut self.wipe) {
            // The screen, then what scrolled off it, then to the top corner.
            buf.push_str("\x1b[2J\x1b[3J\x1b[H");
        } else {
            if self.cursor_row > 0 {
                buf.push_str(&format!("\x1b[{}A", self.cursor_row));
            }
            buf.push_str("\r\x1b[J");
        }
        for line in commit {
            self.write_line(&mut buf, line);
            buf.push_str("\r\n");
        }
        for (i, line) in live.iter().enumerate() {
            if i > 0 {
                buf.push_str("\r\n");
            }
            self.write_line(&mut buf, line);
        }
        // The cursor is now at the end of the last live line.
        let last = live.len().saturating_sub(1);
        let (row, column) = cursor.unwrap_or((last, 0));
        let row = row.min(last);
        if last > row {
            buf.push_str(&format!("\x1b[{}A", last - row));
        }
        buf.push('\r');
        if column > 0 {
            buf.push_str(&format!("\x1b[{column}C"));
        }
        if cursor.is_some() {
            buf.push_str("\x1b[?25h");
        }
        buf.push_str("\x1b[?2026l");
        self.live_rows = live.len();
        self.cursor_row = row;
        self.out.write_all(buf.as_bytes())?;
        self.out.flush()
    }

    /// Makes the next draw start from an empty terminal: the screen and
    /// what scrolled off it are cleared, so `commit` must then hold all
    /// that should be on it. For after a change of width, when what is
    /// there is wrapped for the old one.
    pub fn wipe(&mut self) {
        self.wipe = true;
    }

    /// The rows the live region took as last drawn.
    pub fn live_rows(&self) -> usize {
        self.live_rows
    }

    /// Wipes the live region and leaves the cursor where it was, shown, so
    /// whatever prints next (the shell, an editor) starts on a clean line.
    pub fn leave(&mut self) -> io::Result<()> {
        self.draw(&[], &[], Some((0, 0)))
    }

    /// Names the terminal's window or tab.
    pub fn set_title(&mut self, title: &str) -> io::Result<()> {
        write!(self.out, "\x1b]0;{}\x07", clean(title))?;
        self.out.flush()
    }

    /// Asks the terminal to keep the title it has, to put back at the end
    /// (`restore_title`). One that can't simply keeps ours.
    pub fn keep_title(&mut self) -> io::Result<()> {
        self.out.write_all(b"\x1b[22;0t")?;
        self.out.flush()
    }

    pub fn restore_title(&mut self) -> io::Result<()> {
        self.out.write_all(b"\x1b[23;0t")?;
        self.out.flush()
    }

    fn write_line(&self, buf: &mut String, line: &Line) {
        for span in &line.spans {
            let codes = self.codes(span.style);
            if codes.is_empty() {
                buf.push_str(&span.text);
            } else {
                buf.push_str(&format!("\x1b[{codes}m{}\x1b[0m", span.text));
            }
        }
    }

    /// The style's escape codes, joined by `;`. Empty for plain text.
    fn codes(&self, style: Style) -> String {
        let mut codes: Vec<&str> = Vec::new();
        if style.bold {
            codes.push("1");
        }
        if style.dim {
            codes.push("2");
        }
        if style.italic {
            codes.push("3");
        }
        if style.underline {
            codes.push("4");
        }
        if style.strike {
            codes.push("9");
        }
        if self.palette != Palette::Plain {
            codes.extend(style.fg.map(|color| match (color, self.palette) {
                (Color::Red, _) => "31",
                (Color::Green, _) => "32",
                (Color::Yellow, _) => "33",
                (Color::Cyan, _) => "36",
                // #d9a35b, its nearest numbered colour, or yellow.
                (Color::Accent, Palette::Any) => "38;2;217;163;91",
                (Color::Accent, Palette::Numbered) => "38;5;179",
                (Color::Accent, _) => "33",
            }));
        }
        codes.join(";")
    }
}

/// Lines cut to at most `rows`, keeping the last ones: the live region must
/// never be taller than the terminal, or going up to its top would stop
/// short. Returns how many were cut from the top.
pub fn keep_last(lines: &mut Vec<Line>, rows: usize) -> usize {
    let cut = lines.len().saturating_sub(rows);
    lines.drain(..cut);
    cut
}

/// A line that fills `columns` with `─`, dim.
pub fn rule(columns: usize) -> Line {
    Line::styled("─".repeat(columns), Style::PLAIN.dim())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Just enough of a terminal to see what a run of draws leaves on it:
    /// text, line breaks, cursor up and right, and clearing to the end.
    struct Term {
        rows: Vec<Vec<char>>,
        row: usize,
        col: usize,
        columns: usize,
    }

    impl Term {
        fn new(columns: usize) -> Self {
            Term {
                rows: vec![Vec::new()],
                row: 0,
                col: 0,
                columns,
            }
        }

        fn feed(&mut self, bytes: &[u8]) {
            let text = String::from_utf8_lossy(bytes).into_owned();
            let mut chars = text.chars().peekable();
            while let Some(c) = chars.next() {
                match c {
                    '\r' => self.col = 0,
                    '\n' => {
                        self.row += 1;
                        if self.row == self.rows.len() {
                            self.rows.push(Vec::new());
                        }
                    }
                    '\x1b' => {
                        assert_eq!(chars.next(), Some('['));
                        let mut arg = String::new();
                        let end = loop {
                            let c = chars.next().unwrap();
                            if c.is_ascii_alphabetic() {
                                break c;
                            }
                            arg.push(c);
                        };
                        let n: usize = arg.parse().unwrap_or(1);
                        match end {
                            'A' => self.row = self.row.checked_sub(n).expect("moved above the top"),
                            'C' => self.col += n,
                            // The whole screen, and what scrolled off it:
                            // here they are one, so either empties it.
                            'J' if arg == "2" || arg == "3" => self.rows = vec![Vec::new()],
                            'J' => {
                                self.rows.truncate(self.row + 1);
                                self.rows[self.row].truncate(self.col);
                            }
                            'H' => (self.row, self.col) = (0, 0),
                            _ => {} // colours, cursor on and off, frame marks
                        }
                    }
                    c => {
                        assert!(self.col < self.columns, "printed past the last column");
                        let row = &mut self.rows[self.row];
                        while row.len() <= self.col {
                            row.push(' ');
                        }
                        row[self.col] = c;
                        self.col += 1;
                    }
                }
            }
        }

        fn text(&self) -> String {
            let lines: Vec<String> = self.rows.iter().map(|row| row.iter().collect::<String>().trim_end().to_string()).collect();
            lines.join("\n")
        }
    }

    fn lines(texts: &[&str]) -> Vec<Line> {
        texts.iter().map(|t| Line::plain(*t)).collect()
    }

    /// Draws, then shows the terminal what was written.
    fn draw(screen: &mut Screen<Vec<u8>>, term: &mut Term, commit: &[&str], live: &[&str], cursor: Option<(usize, usize)>) {
        screen.draw(&lines(commit), &lines(live), cursor).unwrap();
        term.feed(&std::mem::take(&mut screen.out));
    }

    #[test]
    fn final_lines_stack_up_above_a_live_region_that_is_redrawn() {
        let mut screen = Screen::new(Vec::new(), Palette::Plain);
        let mut term = Term::new(40);
        draw(&mut screen, &mut term, &[], &["> ", "status"], Some((0, 2)));
        assert_eq!(term.text(), ">\nstatus");
        assert_eq!((term.row, term.col), (0, 2));

        draw(&mut screen, &mut term, &["› hello"], &["working…", "> ", "status"], Some((1, 2)));
        assert_eq!(term.text(), "› hello\nworking…\n>\nstatus");
        assert_eq!((term.row, term.col), (2, 2));

        draw(&mut screen, &mut term, &["Hi there.", "● read a.rs"], &["> typed", "status"], Some((0, 7)));
        assert_eq!(term.text(), "› hello\nHi there.\n● read a.rs\n> typed\nstatus");
        assert_eq!((term.row, term.col), (3, 7));
    }

    #[test]
    fn a_live_region_can_shrink_to_nothing() {
        let mut screen = Screen::new(Vec::new(), Palette::Plain);
        let mut term = Term::new(40);
        draw(&mut screen, &mut term, &["one"], &["a", "b", "c"], Some((2, 1)));
        screen.leave().unwrap();
        term.feed(&std::mem::take(&mut screen.out));
        assert_eq!(term.text(), "one\n");
        assert_eq!((term.row, term.col), (1, 0));
    }

    #[test]
    fn styles_are_written_and_colour_can_be_left_out() {
        let line = Line::styled("x", Style::PLAIN.bold().fg(Color::Red));
        let mut colour = Screen::new(Vec::new(), Palette::Basic);
        colour.draw(std::slice::from_ref(&line), &[], None).unwrap();
        assert!(String::from_utf8_lossy(&colour.out).contains("\x1b[1;31mx\x1b[0m"));

        let mut plain = Screen::new(Vec::new(), Palette::Plain);
        plain.draw(&[line], &[], None).unwrap();
        assert!(String::from_utf8_lossy(&plain.out).contains("\x1b[1mx\x1b[0m"));
    }

    #[test]
    fn a_wipe_starts_over_from_an_empty_terminal() {
        let mut screen = Screen::new(Vec::new(), Palette::Plain);
        let mut term = Term::new(40);
        draw(&mut screen, &mut term, &["a long line printed for good"], &["working…", "> ", "status"], Some((1, 2)));
        assert_eq!(screen.live_rows(), 3);

        // Narrower: everything is printed again, wrapped for the new width.
        let mut term = Term::new(20);
        term.feed(b"left from before");
        screen.wipe();
        draw(&mut screen, &mut term, &["a long line printed", "for good"], &["> ", "status"], Some((0, 2)));
        assert_eq!(term.text(), "a long line printed\nfor good\n>\nstatus");
        assert_eq!((term.row, term.col), (2, 2));

        // The draw after it is an ordinary one again.
        draw(&mut screen, &mut term, &["more"], &["> ", "status"], Some((0, 2)));
        assert_eq!(term.text(), "a long line printed\nfor good\nmore\n>\nstatus");
    }

    #[test]
    fn only_the_last_rows_are_kept_when_there_are_too_many() {
        let mut all = lines(&["1", "2", "3", "4"]);
        assert_eq!(keep_last(&mut all, 3), 1);
        assert_eq!(all.iter().map(Line::text).collect::<Vec<_>>(), ["2", "3", "4"]);
    }
}
