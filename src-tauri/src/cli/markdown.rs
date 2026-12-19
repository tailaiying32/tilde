//! Markdown for the terminal: a chat reply turned into styled lines, already
//! wrapped to the screen. Also says how much of a reply that is still
//! streaming in has settled, so the chat can print that part for good and
//! redraw only the rest.

use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd, TextMergeStream};

use super::text::{Color, Line, Span, Style, clean, holds_whole, width as columns, wrap, wrap_whole, wrap_with};

const BOLD: Style = Style::PLAIN.bold();
const DIM: Style = Style::PLAIN.dim();

/// The fewest columns a quote or a list item leaves for its text. Nesting
/// deeper than that stops moving the text further in.
const ROOM: usize = 8;
/// How deep quotes and lists nest before what is inside them is shown without
/// its marks. A reply nested without end can't use up the stack this way.
const DEPTH: usize = 32;
/// The longest a rule gets.
const RULE: usize = 40;
/// What goes before every line of code.
const CODE_INDENT: &str = "  ";

/// Markdown as lines ready to print, wrapped to `width` columns: every line fits.
pub fn render(text: &str, width: usize) -> Vec<Line> {
    render_as(text, width, false)
}

/// Markdown as lines to print for good. As `render`, but a path or an
/// address too long for a line is left whole for the terminal to wrap, so
/// it is still one thing to click or copy (`wrap_whole`). Such a line is
/// wider than `width`: not for the live region.
pub fn render_for_good(text: &str, width: usize) -> Vec<Line> {
    render_as(text, width, true)
}

fn render_as(text: &str, width: usize, whole: bool) -> Vec<Line> {
    let width = width.max(1);
    // Subscript is on only so that a single `~` stays as typed. Without it
    // `~a~` would be struck, and the app strikes only `~~a~~`.
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_SUBSCRIPT;
    // The parser hands text over in pieces. Joined up, an escape code is whole
    // when it gets cleaned out.
    let events: Vec<Event> = TextMergeStream::new(Parser::new_ext(text, options)).collect();
    let mut reader = Reader {
        events: &events,
        at: 0,
        depth: 0,
        whole,
    };
    let mut blocks = Vec::new();
    while reader.at < events.len() {
        blocks.extend(reader.blocks(width));
        // An end with nothing open: step over it.
        reader.at += 1;
    }
    fit(join(blocks, true), width, whole)
}

/// How much of a reply that is still streaming in can be shown for good: the
/// byte length of the longest prefix that ends at a block boundary.
///
/// A boundary is a blank line outside a code fence, once the line after it has
/// started with something other than a space or a tab (an indented line may
/// still belong to the list item or the code above it). The prefix runs up to
/// where that next line starts.
pub fn stable_prefix(text: &str) -> usize {
    let mut cut = 0;
    let mut at = 0;
    // The fence of the code block we are inside: its character and its length.
    let mut fence: Option<(char, usize)> = None;
    let mut after_blank = false;
    for line in text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        if let Some((mark, len)) = fence {
            if fence_run(line).is_some_and(|(m, l, rest)| m == mark && l >= len && is_blank(rest)) {
                fence = None;
            }
        } else if is_blank(line) {
            after_blank = true;
        } else {
            if after_blank && !line.starts_with([' ', '\t']) {
                cut = start;
            }
            after_blank = false;
            // A backtick fence can't have a backtick after it: that is inline code.
            fence = fence_run(line).filter(|(mark, _, rest)| *mark != '`' || !rest.contains('`')).map(|(mark, len, _)| (mark, len));
        }
    }
    cut
}

/// Three or more backticks or tildes at the start of a line, after at most
/// three spaces: the character, how many, and what follows them.
fn fence_run(line: &str) -> Option<(char, usize, &str)> {
    let body = line.trim_start_matches(' ');
    if line.len() - body.len() > 3 {
        return None;
    }
    let mark = body.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let rest = body.trim_start_matches(mark);
    let len = body.len() - rest.len();
    (len >= 3).then_some((mark, len, rest))
}

/// Whether a line of markdown holds nothing but spaces and tabs.
fn is_blank(line: &str) -> bool {
    line.trim_matches([' ', '\t', '\r', '\n']).is_empty()
}

/// Walks the parser's events and turns each block into lines.
struct Reader<'e, 'a> {
    events: &'e [Event<'a>],
    /// The next event to read.
    at: usize,
    /// How many quotes and list items we are inside.
    depth: usize,
    /// Paths and addresses too long for a line are left whole (`render_for_good`).
    whole: bool,
}

impl Reader<'_, '_> {
    /// The blocks from here to the end of whatever holds them, each as its own lines.
    fn blocks(&mut self, width: usize) -> Vec<Vec<Line>> {
        let events = self.events;
        let mut blocks = Vec::new();
        // Blocks opened here whose contents are read as if they stood here.
        let mut passed = 0;
        while let Some(event) = events.get(self.at) {
            let lines = match event {
                Event::End(_) if passed == 0 => break,
                Event::End(_) => {
                    passed -= 1;
                    self.at += 1;
                    continue;
                }
                Event::Rule => {
                    self.at += 1;
                    vec![Line::styled("─".repeat(width.min(RULE)), DIM)]
                }
                Event::Start(Tag::Paragraph) => self.text(width, Style::PLAIN),
                Event::Start(Tag::Heading { .. }) => self.text(width, BOLD),
                Event::Start(Tag::CodeBlock(kind)) => self.code(kind, width),
                Event::Start(Tag::HtmlBlock) => self.html(width),
                Event::Start(Tag::Table(aligns)) => self.table(aligns, width),
                Event::Start(Tag::BlockQuote(_)) if self.depth < DEPTH => self.quote(width),
                Event::Start(Tag::List(first)) if self.depth < DEPTH => self.list(*first, width),
                // Any other kind of block, and a quote or a list nested too
                // deep, is shown as the blocks inside it.
                Event::Start(tag) if !is_inline(tag) => {
                    passed += 1;
                    self.at += 1;
                    continue;
                }
                // Text with no paragraph around it: an item of a tight list.
                _ => self.flow(width, Style::PLAIN),
            };
            blocks.push(lines);
        }
        blocks
    }

    /// The blocks inside the quote or list item that starts here.
    fn inside(&mut self, width: usize, gap: bool) -> Vec<Line> {
        self.at += 1;
        self.depth += 1;
        let lines = join(self.blocks(width), gap);
        self.depth -= 1;
        self.end();
        lines
    }

    /// Steps over the end of the block just read.
    fn end(&mut self) {
        if let Some(Event::End(_)) = self.events.get(self.at) {
            self.at += 1;
        }
    }

    /// A paragraph or a heading.
    fn text(&mut self, width: usize, style: Style) -> Vec<Line> {
        self.at += 1;
        let lines = self.flow(width, style);
        self.end();
        lines
    }

    /// Inline content, wrapped. A hard break starts a new line.
    fn flow(&mut self, width: usize, style: Style) -> Vec<Line> {
        let whole = self.whole;
        self.inline(style).iter().filter(|row| !row.is_blank()).flat_map(|row| if whole { wrap_whole(row, width) } else { wrap(row, width) }).collect()
    }

    /// The inline content from here to the end of its block, not yet wrapped:
    /// one line for each stretch between hard breaks.
    fn inline(&mut self, base: Style) -> Vec<Line> {
        let events = self.events;
        let mut out = Inline { rows: vec![Line::empty()], styles: vec![base], links: Vec::new(), images: Vec::new() };
        while let Some(event) = events.get(self.at) {
            let style = out.style();
            match event {
                // Every tag inside a line brings a style, even one that looks no different.
                Event::Start(tag) if is_inline(tag) => {
                    let inner = match tag {
                        Tag::Emphasis => style.italic(),
                        Tag::Strong => style.bold(),
                        Tag::Strikethrough => style.strike(),
                        Tag::Link { dest_url, .. } => {
                            out.links.push((clean(dest_url), String::new()));
                            style.underline()
                        }
                        Tag::Image { .. } => {
                            out.images.push(String::new());
                            style
                        }
                        // A single `~` each side is not markup here, so it goes back in.
                        Tag::Subscript => {
                            out.push("~", style);
                            style
                        }
                        _ => style,
                    };
                    out.styles.push(inner);
                }
                Event::End(TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough | TagEnd::Superscript) => out.pop_style(),
                Event::End(TagEnd::Subscript) => {
                    out.pop_style();
                    out.push("~", out.style());
                }
                Event::End(TagEnd::Link) => {
                    out.pop_style();
                    if let Some((url, text)) = out.links.pop()
                        && !url.is_empty()
                        && url != text
                    {
                        out.push(&format!(" ({url})"), DIM);
                    }
                }
                Event::End(TagEnd::Image) => {
                    out.pop_style();
                    if let Some(alt) = out.images.pop() {
                        let label = if alt.is_empty() { "[image]".to_string() } else { format!("[image: {alt}]") };
                        out.push(&label, style);
                    }
                }
                Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) | Event::InlineMath(text) | Event::DisplayMath(text) => {
                    out.push(text, style)
                }
                Event::Code(text) => out.push(text, style.fg(Color::Cyan)),
                Event::FootnoteReference(name) => out.push(&format!("[^{name}]"), style),
                Event::TaskListMarker(done) => out.push(if *done { "[x] " } else { "[ ] " }, style),
                Event::SoftBreak => out.push(" ", style),
                Event::HardBreak => out.rows.push(Line::empty()),
                // A block starts or ends here, so the inline content is over.
                Event::Start(_) | Event::End(_) | Event::Rule => break,
            }
            self.at += 1;
        }
        out.rows.into_iter().map(tidy).collect()
    }

    /// A block quote: its blocks, with a bar before every line.
    fn quote(&mut self, width: usize) -> Vec<Line> {
        let inner = room(width, 2);
        let mut lines = self.inside(inner.unwrap_or(width), true);
        if inner.is_some() {
            for line in &mut lines {
                line.spans.insert(0, Span::new("│ ", DIM));
            }
        }
        lines
    }

    /// A code block: every line indented and cut at the width, never wrapped
    /// at words. The fence's language, when it names one, goes above.
    fn code(&mut self, kind: &CodeBlockKind, width: usize) -> Vec<Line> {
        self.at += 1;
        let source = self.raw();
        let indented = |line: Line| {
            chop(&line, width.saturating_sub(columns(CODE_INDENT))).into_iter().map(|mut row| {
                row.spans.insert(0, Span::plain(CODE_INDENT));
                row
            })
        };
        let mut lines = Vec::new();
        if let CodeBlockKind::Fenced(info) = kind
            && let Some(language) = clean(info).split_whitespace().next()
        {
            lines.extend(indented(Line::styled(language, DIM)));
        }
        for line in plain_lines(&source) {
            if line.is_empty() {
                lines.push(Line::empty());
            } else {
                lines.extend(indented(Line::plain(line)));
            }
        }
        lines
    }

    /// A block of HTML, shown as text.
    fn html(&mut self, width: usize) -> Vec<Line> {
        self.at += 1;
        let source = self.raw();
        plain_lines(&source).into_iter().flat_map(|line| wrap(&tidy(Line::plain(line)), width)).collect()
    }

    /// What a block of plain text (code, HTML) holds, as typed. Reads past the block's end.
    fn raw(&mut self) -> String {
        let events = self.events;
        let mut source = String::new();
        while let Some(event) = events.get(self.at) {
            self.at += 1;
            match event {
                Event::End(_) => break,
                Event::Text(text) | Event::Html(text) | Event::InlineHtml(text) | Event::Code(text) => source.push_str(text),
                _ => {}
            }
        }
        source
    }

    /// A list. Each item's blocks sit beside its mark, and lines after the
    /// first hang under the item's text.
    fn list(&mut self, first: Option<u64>, width: usize) -> Vec<Line> {
        self.at += 1;
        let loose = self.is_loose();
        let mut number = first;
        let mut items = Vec::new();
        while let Some(Event::Start(Tag::Item)) = self.events.get(self.at) {
            let mark = match number {
                Some(n) => format!("{n}. "),
                None => "• ".to_string(),
            };
            let indent = " ".repeat(columns(&mark));
            let inner = room(width, columns(&mark));
            let mut lines = self.inside(inner.unwrap_or(width), loose);
            if inner.is_none() || lines.is_empty() {
                // An empty item, or no room beside the mark: the mark gets a line to itself.
                lines.insert(0, Line::plain(mark.trim_end()));
            } else {
                for (i, line) in lines.iter_mut().enumerate() {
                    if i == 0 {
                        line.spans.insert(0, Span::plain(mark.as_str()));
                    } else if !line.is_blank() {
                        line.spans.insert(0, Span::plain(indent.as_str()));
                    }
                }
            }
            items.push(lines);
            number = number.map(|n| n.saturating_add(1));
        }
        self.end();
        join(items, loose)
    }

    /// Whether the list that starts here has blank lines between its items.
    /// The parser then puts each item's text in a paragraph.
    fn is_loose(&self) -> bool {
        let mut depth = 0usize;
        for event in self.events.iter().skip(self.at) {
            match event {
                Event::Start(Tag::Paragraph) if depth == 1 => return true,
                Event::Start(_) => depth += 1,
                Event::End(_) if depth == 0 => break,
                Event::End(_) => depth -= 1,
                _ => {}
            }
        }
        false
    }

    /// A table: its rows read cell by cell, then laid out.
    fn table(&mut self, aligns: &[Alignment], width: usize) -> Vec<Line> {
        self.at += 1;
        let mut rows = Vec::new();
        loop {
            let style = match self.events.get(self.at) {
                Some(Event::Start(Tag::TableHead)) => BOLD,
                Some(Event::Start(Tag::TableRow)) => Style::PLAIN,
                _ => break,
            };
            self.at += 1;
            let mut cells = Vec::new();
            while let Some(Event::Start(Tag::TableCell)) = self.events.get(self.at) {
                self.at += 1;
                // A cell is one line, so a hard break in it reads as a space.
                let mut cell = Line::empty();
                for row in self.inline(style) {
                    cell.spans.extend(row.spans);
                    cell.push(" ", style);
                }
                self.end();
                cells.push(tidy(cell));
            }
            self.end();
            rows.push(cells);
        }
        self.end();
        table_lines(&rows, aligns, width)
    }
}

/// Inline content as it is gathered.
struct Inline {
    /// One line for each stretch between hard breaks.
    rows: Vec<Line>,
    /// The styles in force, the innermost last. The first is the block's own.
    styles: Vec<Style>,
    /// The links still open: where each one points, and its text so far.
    links: Vec<(String, String)>,
    /// The alt text of the images still open.
    images: Vec<String>,
}

impl Inline {
    fn style(&self) -> Style {
        self.styles.last().copied().unwrap_or_default()
    }

    fn pop_style(&mut self) {
        if self.styles.len() > 1 {
            self.styles.pop();
        }
    }

    fn push(&mut self, text: &str, style: Style) {
        // A line break inside inline text (raw HTML can hold one) reads as a space.
        let text = clean(&text.replace('\n', " "));
        if text.is_empty() {
            return;
        }
        // Inside an image only the words count: they become its alt text.
        if let Some(alt) = self.images.last_mut() {
            alt.push_str(&text);
            return;
        }
        for (_, seen) in &mut self.links {
            seen.push_str(&text);
        }
        if let Some(row) = self.rows.last_mut() {
            row.push(text, style);
        }
    }
}

/// Whether a tag marks up text inside a block, and so is not a block itself.
fn is_inline(tag: &Tag) -> bool {
    matches!(
        tag,
        Tag::Emphasis | Tag::Strong | Tag::Strikethrough | Tag::Superscript | Tag::Subscript | Tag::Link { .. } | Tag::Image { .. }
    )
}

/// The columns left for text once `taken` of `width` hold a mark or a bar.
/// None when that would leave too few.
fn room(width: usize, taken: usize) -> Option<usize> {
    width.checked_sub(taken).filter(|&left| left >= ROOM)
}

/// A line with its spaces as a browser shows them: a run of spaces is one
/// space, and there are none at either end. `wrap` breaks at spaces, and a
/// row that starts with one can wrap into an empty row.
fn tidy(line: Line) -> Line {
    let mut spans: Vec<Span> = Vec::new();
    let mut after_space = true;
    for span in line.spans {
        let mut text = String::with_capacity(span.text.len());
        for c in span.text.chars() {
            if c != ' ' || !after_space {
                text.push(c);
            }
            after_space = c == ' ';
        }
        if !text.is_empty() {
            spans.push(Span::new(text, span.style));
        }
    }
    if let Some(last) = spans.last_mut()
        && last.text.ends_with(' ')
    {
        last.text.pop();
        if last.text.is_empty() {
            spans.pop();
        }
    }
    Line { spans }
}

/// Blocks one after another, with an empty line between them when `gap` is
/// set. A block with no lines leaves nothing behind.
fn join(blocks: Vec<Vec<Line>>, gap: bool) -> Vec<Line> {
    let mut lines = Vec::new();
    for block in blocks.into_iter().filter(|block| !block.is_empty()) {
        if gap && !lines.is_empty() {
            lines.push(Line::empty());
        }
        lines.extend(block);
    }
    lines
}

/// The lines of a block shown as typed (code, HTML), each made safe to print.
/// Blank lines at its start and end are left out; the ones inside stay, empty.
fn plain_lines(source: &str) -> Vec<String> {
    let lines: Vec<String> = source.lines().map(|line| clean(line).trim_end().to_string()).collect();
    let first = lines.iter().position(|line| !line.is_empty()).unwrap_or(lines.len());
    let last = lines.iter().rposition(|line| !line.is_empty()).map_or(first, |i| i + 1);
    lines[first..last].to_vec()
}

/// Cuts a line into rows of at most `room` columns, wherever that falls.
fn chop(line: &Line, room: usize) -> Vec<Line> {
    let mut rows = Vec::new();
    let mut row = Line::empty();
    let mut used = 0;
    for span in &line.spans {
        let mut piece = String::new();
        for c in span.text.chars() {
            let w = columns(c.encode_utf8(&mut [0; 4]));
            if used > 0 && used + w > room {
                if !piece.is_empty() {
                    row.push(std::mem::take(&mut piece), span.style);
                }
                rows.push(std::mem::take(&mut row));
                used = 0;
            }
            piece.push(c);
            used += w;
        }
        if !piece.is_empty() {
            row.push(piece, span.style);
        }
    }
    rows.push(row);
    rows
}

/// Cuts any line still wider than `width`. Nearly nothing gets here: a
/// screen only a few columns wide, where a mark or an indent alone is too much.
fn fit(lines: Vec<Line>, width: usize, whole: bool) -> Vec<Line> {
    // A line wide for the path it was left whole with stays as it is.
    let cut = |line: &Line| line.width() > width && !(whole && holds_whole(line, width / 2));
    lines.into_iter().flat_map(|line| if cut(&line) { chop(&line, width) } else { vec![line] }).collect()
}

/// A table's rows as lines. Columns go side by side when they all fit in
/// `width`; when they don't, each row is one wrapped line.
fn table_lines(rows: &[Vec<Line>], aligns: &[Alignment], width: usize) -> Vec<Line> {
    let count = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widths: Vec<usize> = (0..count).map(|c| rows.iter().filter_map(|row| row.get(c)).map(Line::width).max().unwrap_or(0)).collect();
    let fits = widths.iter().sum::<usize>() + 3 * count.saturating_sub(1) <= width;

    let mut lines = Vec::new();
    for (r, row) in rows.iter().enumerate() {
        if row.iter().all(Line::is_blank) {
            continue;
        }
        let mut line = Line::empty();
        if fits {
            for (c, &wide) in widths.iter().enumerate() {
                if c > 0 {
                    line.push(" │ ", DIM);
                }
                let cell = row.get(c);
                let spare = wide - cell.map_or(0, Line::width);
                let before = match aligns.get(c) {
                    Some(Alignment::Right) => spare,
                    Some(Alignment::Center) => spare / 2,
                    _ => 0,
                };
                if before > 0 {
                    line.push(" ".repeat(before), Style::PLAIN);
                }
                line.spans.extend(cell.into_iter().flat_map(|cell| cell.spans.iter().cloned()));
                // Nothing follows the last column, so it needs no padding.
                if spare > before && c + 1 < count {
                    line.push(" ".repeat(spare - before), Style::PLAIN);
                }
            }
            lines.push(line);
            if r == 0 {
                let rule: Vec<String> = widths.iter().map(|&wide| "─".repeat(wide)).collect();
                lines.push(Line::styled(rule.join("─┼─"), DIM));
            }
        } else {
            for (c, cell) in row.iter().enumerate() {
                if c > 0 {
                    line.push(" · ", DIM);
                }
                line.spans.extend(cell.spans.iter().cloned());
            }
            // What wraps hangs a little in, so each row still reads as one.
            lines.extend(wrap_with(&tidy(line), width, &[], &[Span::plain("  ")]));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reply with a bit of everything in it. Every blank line outside a
    /// fence is followed by a new block, so it can be cut at any of them.
    const MIXED: &str = "\
# A heading long enough to need a second line on a narrow screen

Some *italic and **bold** words*, ~~struck~~, `inline code`, a [link](https://example.com/a/rather/long/path) and <https://auto.example>.
A soft break, then a hard one.\\
Wide characters too: 日本語のテキストはここにあります。

- a first item that is long enough to wrap around
  - a nested bullet with more words than fit on a line
    1. deep one
    2. deep two
- [x] done
- [ ] not yet

9. nine

10. ten, which has a second paragraph

    The second paragraph of ten.

```rust
fn main() {

    println!(\"a very long line of code that will not fit in the width it is given\");
}
```

> A quote with enough words to wrap at least once.
>
> > And a quote inside it.

---

| Name | Count | Notes |
|:-----|------:|:-----:|
| apple | 1 | the first one |
| fig | 22 | another, with more to say |

<details>
<summary>Raw HTML</summary>
</details>

![a picture](picture.png) beside <b>inline HTML</b>.

    indented code
";

    /// Fences and indented lines, where a blank line is not always a place to cut.
    const FENCED: &str = "\
Text first.

```
open

still code
```

~~~sh
one

two
~~~

- item

  more of it

      code in it

Last words.
";

    fn texts(lines: &[Line]) -> Vec<String> {
        lines.iter().map(Line::text).collect()
    }

    /// The style of the first span that holds `text`.
    fn style_of(lines: &[Line], text: &str) -> Style {
        let span = lines.iter().flat_map(|line| &line.spans).find(|span| span.text.contains(text));
        span.unwrap_or_else(|| panic!("nothing holds {text:?}")).style
    }

    /// What `stable_prefix` leaves for later.
    fn unsettled(text: &str) -> &str {
        &text[stable_prefix(text)..]
    }

    #[test]
    fn a_paragraph_wraps_at_the_width() {
        assert_eq!(texts(&render("one two three four five six", 12)), ["one two", "three four", "five six"]);
    }

    #[test]
    fn printed_for_good_a_long_path_stays_whole_wherever_it_stands() {
        let path = "/Users/me/.tilde/projects/app/chats/1234/project-notes.md";
        let text = format!("I wrote the notes here:\n\n{path}\n\n- also `{path}`\n\n> and [the notes](<{path}>)");
        // Every line fits where it must.
        assert!(render(&text, 30).iter().all(|line| line.width() <= 30));
        // For good, the path is one piece each time: alone, in a list, in a quote.
        let lines = texts(&render_for_good(&text, 30));
        assert_eq!(lines.iter().filter(|line| line.contains(path)).count(), 3, "{lines:#?}");
        assert!(lines.contains(&path.to_string()), "{lines:#?}");
        // What isn't a path wraps as ever.
        let prose = "one two three four five six seven eight nine ten";
        assert_eq!(render_for_good(prose, 12), render(prose, 12));
    }

    #[test]
    fn a_soft_break_is_a_space_and_a_hard_break_a_new_line() {
        assert_eq!(texts(&render("one\ntwo  \nthree\\\nfour", 40)), ["one two", "three", "four"]);
    }

    #[test]
    fn blocks_are_one_empty_line_apart() {
        let lines = render("\n\n# Title\nfirst\n\n\n\nsecond\n\n", 40);
        assert_eq!(texts(&lines), ["Title", "", "first", "", "second"]);
        assert_eq!(lines[1], Line::empty());
    }

    #[test]
    fn a_heading_is_bold_and_wraps() {
        let lines = render("## A heading with *some* words", 12);
        assert_eq!(texts(&lines), ["A heading", "with some", "words"]);
        assert!(lines.iter().flat_map(|line| &line.spans).all(|span| span.style.bold));
        assert!(style_of(&lines, "some").italic);
    }

    #[test]
    fn emphasis_strong_and_strike_nest() {
        let italic = Style::PLAIN.italic();
        let lines = render("plain *it **both** ~~all~~* end", 80);
        let expected = [
            Span::plain("plain "),
            Span::new("it ", italic),
            Span::new("both", italic.bold()),
            Span::new(" ", italic),
            Span::new("all", italic.strike()),
            Span::plain(" end"),
        ];
        assert_eq!(lines[0].spans, expected);
    }

    #[test]
    fn inline_code_is_cyan() {
        let lines = render("run `cargo test` now", 80);
        assert_eq!(texts(&lines), ["run cargo test now"]);
        assert_eq!(style_of(&lines, "cargo test"), Style::PLAIN.fg(Color::Cyan));
    }

    #[test]
    fn a_single_tilde_stays_as_typed() {
        let lines = render("~5 min, ~kept~ and ~~gone~~", 80);
        assert_eq!(texts(&lines), ["~5 min, ~kept~ and gone"]);
        assert!(style_of(&lines, "gone").strike);
        assert!(!style_of(&lines, "kept").strike);
    }

    #[test]
    fn no_line_is_wider_than_the_screen() {
        for width in [20, 40, 80] {
            let lines = render(MIXED, width);
            for line in &lines {
                assert!(line.width() <= width, "{} columns at width {width}: {:?}", line.width(), line.text());
            }
            assert!(!lines[0].is_blank() && !lines[lines.len() - 1].is_blank(), "a blank line at an end, width {width}");
            assert!(!lines.windows(2).any(|pair| pair[0].is_blank() && pair[1].is_blank()), "two blank lines, width {width}");
        }
    }

    #[test]
    fn a_narrow_screen_does_not_panic() {
        for width in 0..20 {
            assert!(!render(MIXED, width).is_empty());
        }
    }

    #[test]
    fn nesting_too_deep_for_the_screen_stays_inside_it() {
        let words = "words that go on and on for quite a while";
        for doc in
            [format!("{}{words}", "> ".repeat(12)), format!("{}{words}", "- ".repeat(12)), format!("{}{words}", "1000000. ".repeat(3))]
        {
            let lines = render(&doc, 20);
            assert!(texts(&lines).concat().contains("while"));
            for line in &lines {
                assert!(line.width() <= 20 && !line.is_blank(), "{:?}", texts(&lines));
            }
        }
    }

    #[test]
    fn nesting_without_end_does_not_use_up_the_stack() {
        for mark in ["> ", "- "] {
            let lines = render(&format!("{}the end", mark.repeat(20_000)), 80);
            assert!(lines.iter().all(|line| line.width() <= 80));
            assert!(lines.last().is_some_and(|line| line.text().ends_with("the end")));
        }
    }

    #[test]
    fn nested_lists_hang_under_their_text() {
        let doc = "- alpha beta gamma delta\n  - epsilon zeta eta theta\n    1. iota kappa lambda mu\n- omega";
        let expected = [
            "• alpha beta",
            "  gamma delta",
            "  • epsilon zeta",
            "    eta theta",
            "    1. iota",
            "       kappa",
            "       lambda mu",
            "• omega",
        ];
        assert_eq!(texts(&render(doc, 16)), expected);
    }

    #[test]
    fn an_ordered_list_keeps_its_numbers() {
        let lines = render("9. nine\n10. ten ten ten\n11. eleven", 12);
        assert_eq!(texts(&lines), ["9. nine", "10. ten ten", "    ten", "11. eleven"]);
    }

    #[test]
    fn a_loose_list_has_gaps_and_a_tight_one_none() {
        assert_eq!(texts(&render("- one\n- two\n  - three", 40)), ["• one", "• two", "  • three"]);
        let loose = render("- one\n\n- two\n\n  more\n- three", 40);
        assert_eq!(texts(&loose), ["• one", "", "• two", "", "  more", "", "• three"]);
    }

    #[test]
    fn a_tight_item_keeps_its_code_close() {
        let lines = render("1. Build it:\n   ```sh\n   make\n   ```\n2. Run it", 40);
        assert_eq!(texts(&lines), ["1. Build it:", "     sh", "     make", "2. Run it"]);
    }

    #[test]
    fn task_items_show_their_boxes() {
        assert_eq!(texts(&render("- [x] done\n- [ ] not yet", 40)), ["• [x] done", "• [ ] not yet"]);
    }

    #[test]
    fn a_code_block_keeps_blank_lines_and_cuts_long_ones() {
        let lines = render("```\nfn main() {\n\n    a_very_long_call(with, arguments);\n}\n```", 20);
        let expected = ["  fn main() {", "", "      a_very_long_ca", "  ll(with, arguments", "  );", "  }"];
        assert_eq!(texts(&lines), expected);
        assert!(lines.iter().flat_map(|line| &line.spans).all(|span| span.style == Style::PLAIN));
    }

    #[test]
    fn a_fence_shows_its_language() {
        let lines = render("```rust title=main.rs\nlet a = 1;\n```\n\n    indented", 40);
        assert_eq!(texts(&lines), ["  rust", "  let a = 1;", "", "  indented"]);
        assert_eq!(style_of(&lines, "rust"), DIM);
    }

    #[test]
    fn a_quote_has_a_bar_on_every_line() {
        let lines = render("> one two three\n>\n> > deep", 12);
        assert_eq!(texts(&lines), ["│ one two", "│ three", "│ ", "│ │ deep"]);
        assert_eq!(lines[0].spans[0], Span::new("│ ", DIM));
    }

    #[test]
    fn a_link_shows_where_it_goes() {
        let lines = render("[the docs](https://example.com) and <https://same.example>", 80);
        assert_eq!(texts(&lines), ["the docs (https://example.com) and https://same.example"]);
        assert_eq!(style_of(&lines, "the docs"), Style::PLAIN.underline());
        assert_eq!(style_of(&lines, "(https://example.com)"), DIM);
        assert_eq!(style_of(&lines, "same.example"), Style::PLAIN.underline());

        let same = render("[https://x.example](https://x.example)", 80);
        assert_eq!(texts(&same), ["https://x.example"]);
    }

    #[test]
    fn an_image_shows_its_alt_text() {
        assert_eq!(texts(&render("![a *red* fox](fox.png) ![](none.png)", 80)), ["[image: a red fox] [image]"]);
    }

    #[test]
    fn a_rule_is_a_dim_line() {
        let lines = render("above\n\n---\n\nbelow", 100);
        assert_eq!(lines[2], Line::styled("─".repeat(40), DIM));
        assert_eq!(render("---", 20)[0].width(), 20);
    }

    #[test]
    fn a_table_that_fits_is_set_in_columns() {
        let lines = render("| Name | Qty |\n|:--|--:|\n| apple | 2 |\n| fig | 10 |", 40);
        assert_eq!(texts(&lines), ["Name  │ Qty", "──────┼────", "apple │   2", "fig   │  10"]);
        assert!(style_of(&lines, "Name").bold && style_of(&lines, "Qty").bold);
        assert!(!style_of(&lines, "apple").bold);
        assert_eq!(lines[1].spans, [Span::new("──────┼────", DIM)]);
    }

    #[test]
    fn a_table_too_wide_becomes_one_line_a_row() {
        let doc = "| Name | What it does |\n|---|---|\n| wrap | Breaks a line at spaces |\n| clean | Drops control characters |";
        let lines = render(doc, 24);
        let expected = ["Name · What it does", "wrap · Breaks a line at", "  spaces", "clean · Drops control", "  characters"];
        assert_eq!(texts(&lines), expected);
        assert!(style_of(&lines, "Name").bold && style_of(&lines, "What it does").bold);
        assert!(!style_of(&lines, "wrap").bold);
    }

    #[test]
    fn html_is_shown_as_text() {
        let lines = render("<details>\n  <summary>More</summary>\n</details>\n\nline<br>break", 40);
        assert_eq!(texts(&lines), ["<details>", "<summary>More</summary>", "</details>", "", "line<br>break"]);
    }

    #[test]
    fn control_characters_are_dropped() {
        let doc = "a \u{1b}[31mred\u{1b}[0m \u{7}bell\n\n```\n\u{1b}]0;title\u{7}code\ttab\r\n```";
        assert_eq!(texts(&render(doc, 40)), ["a red bell", "", "  code    tab"]);
    }

    #[test]
    fn windows_line_endings_change_nothing() {
        assert_eq!(render(&MIXED.replace('\n', "\r\n"), 40), render(MIXED, 40));
    }

    #[test]
    fn spaces_in_a_row_do_not_leave_an_empty_line() {
        // Two spaces at a break, then a word that fills the row.
        assert_eq!(texts(&render("xxxxx  abcd日 tail", 5)), ["xxxxx", "abcd", "日", "tail"]);
    }

    #[test]
    fn a_wide_character_never_pushes_a_line_past_the_width() {
        // A row that opens with a mark of no width and a space, then a word one column short of full.
        let lines = render(&format!("\u{301} {}日本", "a".repeat(19)), 20);
        assert!(lines.iter().all(|line| line.width() <= 20), "{:?}", texts(&lines));
    }

    #[test]
    fn a_reply_is_settled_up_to_its_last_blank_line() {
        assert_eq!(stable_prefix(""), 0);
        assert_eq!(stable_prefix("one\ntwo"), 0);
        // The next line has not started yet.
        assert_eq!(stable_prefix("one\n\n"), 0);
        assert_eq!(unsettled("one\n\ntwo"), "two");
        assert_eq!(unsettled("one\n\ntwo\n \t\n\r\n\nthree\nfour"), "three\nfour");
    }

    #[test]
    fn nothing_inside_an_open_fence_is_settled() {
        assert_eq!(stable_prefix("```\none\n\ntwo"), 0);
        assert_eq!(unsettled("intro\n\n```rust\nlet a = 1;\n\nlet b = 2;\n"), "```rust\nlet a = 1;\n\nlet b = 2;\n");
        assert_eq!(stable_prefix("  ~~~\none\n\ntwo"), 0);
        // Not closed by the other character, nor by a shorter fence.
        assert_eq!(stable_prefix("```\n~~~\n\ntwo"), 0);
        assert_eq!(stable_prefix("````\n```\n\ntwo"), 0);
    }

    #[test]
    fn a_closed_fence_can_be_followed_by_a_boundary() {
        assert_eq!(unsettled("```\ncode\n\nmore\n```\n\nThen text"), "Then text");
        assert_eq!(unsettled("````\n```\n\ninside\n`````  \n\nafter"), "after");
    }

    #[test]
    fn inline_code_at_the_start_of_a_line_is_no_fence() {
        assert_eq!(unsettled("```not a fence``` here\n\nnext"), "next");
        assert_eq!(unsettled("    ```\n\nnext"), "next");
    }

    #[test]
    fn an_indented_line_does_not_start_a_new_part() {
        let item = "- item\n\n  still the item\n\n    code";
        assert_eq!(stable_prefix(item), 0);
        assert_eq!(unsettled("intro\n\n- item\n\n  more\n\n\tcode"), "- item\n\n  more\n\n\tcode");
    }

    #[test]
    fn a_cut_never_splits_a_character() {
        let text = "héllo wörld 日本語\n\n日本語 ✓";
        assert!(text.is_char_boundary(stable_prefix(text)));
        assert_eq!(unsettled(text), "日本語 ✓");
    }

    #[test]
    fn every_cut_falls_between_blocks() {
        let windows = MIXED.replace('\n', "\r\n");
        for doc in [MIXED, FENCED, windows.as_str()] {
            let mut last = 0;
            // The reply as it grows, one character at a time.
            for end in (0..=doc.len()).filter(|&end| doc.is_char_boundary(end)) {
                let text = &doc[..end];
                let cut = stable_prefix(text);
                assert!(cut >= last, "the cut moved back at {end}");
                last = cut;
                if cut == 0 {
                    continue;
                }
                let (settled, rest) = text.split_at(cut);
                assert!(
                    settled.ends_with('\n') && settled.lines().last().is_some_and(|line| line.trim().is_empty()),
                    "no blank line before {cut}"
                );
                assert!(!rest.is_empty() && !rest.starts_with([' ', '\t', '\r', '\n']), "no new line started at {cut}");
                let fence_lines =
                    settled.lines().filter(|line| line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~"));
                assert_eq!(fence_lines.count() % 2, 0, "cut inside a fence at {cut}");

                // Shown apart, the two parts look as they do shown together.
                let mut apart = render(settled, 40);
                let below = render(rest, 40);
                if !below.is_empty() {
                    apart.push(Line::empty());
                    apart.extend(below);
                }
                assert_eq!(texts(&apart), texts(&render(text, 40)), "cut at {cut} of {end}");
                assert_eq!(apart, render(text, 40));
            }
        }
    }
}
