//! What a run starts with: Tilde's `~/` mark drawn in block characters, in
//! the app's amber, with a few words beside it. The mark follows the app
//! icon's shape (`src/lib/appIcon.ts`) at three rows of text.

use super::text::{Color, Line, Span, Style, clip, width};

/// The wave and the slash. Each row is as wide as the widest.
const MARK: [&str; 3] = ["         ▟▌", "▟▀▀▙▄▟▛ ▟▌ ", "       ▟▌  "];
/// Columns between the mark and the words.
const GAP: usize = 2;
/// The fewest columns the words get beside the mark. In less, they go alone.
const WORDS: usize = 24;

/// The lines a run opens with: the app and its version, the agent the chat
/// runs on, and the folder, beside the mark where the terminal is wide
/// enough for both.
pub fn banner(version: &str, agent: &str, folder: &str, columns: usize) -> Vec<Line> {
    let mark = width(MARK[0]);
    let beside = columns >= mark + GAP + WORDS;
    let room = if beside { columns - mark - GAP } else { columns };
    let words = [
        vec![Span::new("tilde", Style::PLAIN.bold()), Span::new(clip(&format!(" {version}"), room.saturating_sub(5)), Style::PLAIN.dim())],
        vec![Span::plain(clip(agent, room))],
        vec![Span::new(clip(folder, room), Style::PLAIN.dim())],
    ];
    words
        .into_iter()
        .zip(MARK)
        .map(|(words, row)| {
            let mut spans = Vec::new();
            if beside {
                spans.push(Span::new(row, Style::PLAIN.fg(Color::Accent)));
                spans.push(Span::plain(" ".repeat(GAP)));
            }
            spans.extend(words);
            Line::new(spans)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mark_sits_beside_the_words_and_every_row_fits() {
        let lines = banner("1.2.3", "Claude Code", "~/code/app", 80);
        assert_eq!(lines.len(), 3);
        assert!(lines[1].text().starts_with("▟▀▀▙▄▟▛ ▟▌"), "{:?}", lines[1].text());
        assert!(lines[0].text().ends_with("tilde 1.2.3"));
        assert!(lines[1].text().ends_with("Claude Code"));
        assert!(lines[2].text().ends_with("~/code/app"));
        // The words start in the same column on every row.
        let starts: Vec<usize> = ["tilde", "Claude", "~/code"].iter().zip(&lines).map(|(word, line)| width(&line.text()[..line.text().find(word).unwrap()])).collect();
        assert!(starts.iter().all(|at| *at == starts[0]), "{starts:?}");
    }

    #[test]
    fn the_rows_of_the_mark_are_one_width() {
        assert!(MARK.iter().all(|row| width(row) == width(MARK[0])));
    }

    #[test]
    fn a_narrow_terminal_gets_the_words_alone() {
        let lines = banner("1.2.3", "Claude Code", "~/a/very/long/folder/name/that/goes/on", 30);
        assert_eq!(lines[0].text(), "tilde 1.2.3");
        assert!(lines.iter().all(|line| line.width() <= 30), "{lines:?}");
        assert!(lines[2].text().ends_with('…'));
    }

    #[test]
    fn a_long_folder_is_cut_to_the_room_beside_the_mark() {
        let folder = "~/".to_string() + &"deep/".repeat(30);
        for columns in [37, 40, 60, 120] {
            let lines = banner("1.2.3", "Claude Code", &folder, columns);
            assert!(lines.iter().all(|line| line.width() <= columns), "{columns}: {lines:?}");
        }
    }
}
