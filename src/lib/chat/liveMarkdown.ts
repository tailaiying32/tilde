// A markdown editor that shows its text formatted while you write in it, like
// Obsidian's live preview: headings, bold, code and links look as they do when
// read, and their marks (`**`, `[`…`](…)`) show only on the bit the cursor
// is in or touching (a heading's `##`: anywhere on its line). A table shows
// as a table until the cursor is in it, then as its source; an image shows as
// a picture until the cursor is on its line. The text itself is never
// rewritten, so the file holds exactly what was typed. Loaded on demand (see
// LiveMarkdown.svelte): CodeMirror is the biggest library in the window, and
// only docs and plans use it.

import { defaultKeymap, history, historyKeymap, insertNewline, redo, undo } from "@codemirror/commands";
import { defineLanguageFacet, forceParsing, Language, LanguageSupport, syntaxTree } from "@codemirror/language";
import { GFM, parser as markdownParser } from "@lezer/markdown";
import { emphasis, indent, link, newLine, outdent, pasteLink, renumbered, todo, type Edit } from "./editing";
import { registerEditorHistory } from "../history";
import { homeDir } from "@tauri-apps/api/path";
import { readShownImage } from "../ipc";
import { imageHtml, renderMarkdown } from "../markdown";
import { imageType, localPath, SHOWN_IMAGE } from "../paths";
import { commentsExtension } from "./commentMarks";
import { clipboardImages } from "./docImages";
import type { DocComment } from "./comments";
import { EditorState, Facet, MapMode, type Range, StateEffect, StateField } from "@codemirror/state";
import { findExtension, findState, setFind } from "./findMarks";
import { matchesIn } from "../find";
import {
  Decoration,
  type DecorationSet,
  EditorView,
  keymap,
  placeholder as placeholderText,
  ViewPlugin,
  type ViewUpdate,
  WidgetType,
} from "@codemirror/view";

export type LiveOptions = {
  text: string;
  placeholder?: string;
  onchange: (text: string) => void;
  onblur?: () => void;
  /** The cursor moved off the first line with text (a doc's title) to another line. */
  onfirstlineleft?: () => void;
  /** Comments on the text, for a doc or a waiting plan (see commentMarks.ts). */
  comments?: DocComment[];
  oncomments?: (list: DocComment[]) => void;
  /** The folder relative image paths start from (the doc's); leave out to draw none of them. */
  base?: () => string;
  /** Only document tabs accept clipboard images. Returns one Markdown image per file. */
  pasteImages?: (files: File[]) => string[];
  pendingImage?: (src: string) => Blob | undefined;
};

/** Markdown with GitHub's additions (tables, strikethrough, task lists). Made
 *  straight from the parser: CodeMirror's markdown package also brings HTML,
 *  CSS and JavaScript support, which tripled the editor's size. */
const markdownSupport = new LanguageSupport(
  new Language(defineLanguageFacet(), markdownParser.configure([GFM]), [], "markdown"),
);

/** The number of the first line with text, where a doc's title is; 1 in an empty doc. */
function titleLine(state: EditorState): number {
  for (let n = 1; n <= Math.min(state.doc.lines, 50); n++) if (state.doc.line(n).text.trim()) return n;
  return 1;
}

const hide = Decoration.replace({});
const mark = (cls: string) => Decoration.mark({ class: cls });
const line = (cls: string) => Decoration.line({ class: cls });
// Code and web addresses aren't words: no spelling marks on them.
const noSpelling = { spellcheck: "false" };
const unchecked = (cls: string) => Decoration.mark({ class: cls, attributes: noSpelling });

/** A horizontal divider (`---`) drawn when the cursor isn't on its line. */
class HrWidget extends WidgetType {
  eq() {
    return true;
  }
  toDOM() {
    const hr = document.createElement("span");
    hr.className = "cm-md-hr";
    hr.setAttribute("aria-hidden", "true");
    return hr;
  }
  ignoreEvent() {
    return false;
  }
}

/** Lines with the cursor or a selection on them, where a heading's marks show. None while unfocused. */
function activeLines(view: EditorView): Set<number> {
  const lines = new Set<number>();
  if (!view.hasFocus) return lines;
  const doc = view.state.doc;
  for (const range of view.state.selection.ranges) {
    const first = doc.lineAt(range.from).number;
    const last = doc.lineAt(range.to).number;
    for (let n = first; n <= last; n++) lines.add(n);
  }
  return lines;
}

/** The cursor or a selection touches [from, to], ends included. Never while unfocused. */
function touched(view: EditorView, from: number, to: number): boolean {
  if (!view.hasFocus) return false;
  return view.state.selection.ranges.some((r) => r.from <= to && r.to >= from);
}

/** A typed dash (`--` or `---`) drawn as an en or em dash, until the cursor touches it. */
class DashWidget extends WidgetType {
  constructor(readonly char: string) {
    super();
  }
  eq(other: DashWidget) {
    return other.char === this.char;
  }
  toDOM() {
    const span = document.createElement("span");
    span.textContent = this.char;
    return span;
  }
}

/** Parts of the text where a run of hyphens means something else. */
const NO_DASH = /^(InlineCode|CodeText|CodeBlock|FencedCode|URL|Autolink|Image|LinkReference|LinkMark|HeaderMark|HorizontalRule|Table|TableDelimiter|HTMLBlock|HTMLTag|CommentBlock|Comment)$/;

function dashes(view: EditorView, from: number, to: number, out: Range<Decoration>[]) {
  const doc = view.state.doc;
  const tree = syntaxTree(view.state);
  const re = /(?<!-)-{2,3}(?!-)/g;
  for (let pos = from; pos <= to; ) {
    const l = doc.lineAt(pos);
    pos = l.to + 1;
    if (!l.text.includes("--")) continue;
    re.lastIndex = 0;
    for (let m = re.exec(l.text); m; m = re.exec(l.text)) {
      const start = l.from + m.index;
      const end = start + m[0].length;
      if (touched(view, start, end)) continue;
      let bad = false;
      for (let n: { name: string; parent: any } | null = tree.resolveInner(start, 1); n; n = n.parent) {
        if (NO_DASH.test(n.name)) {
          bad = true;
          break;
        }
      }
      if (!bad) out.push(Decoration.replace({ widget: new DashWidget(m[0].length === 2 ? "\u2013" : "\u2014") }).range(start, end));
    }
  }
}

function decorate(view: EditorView): DecorationSet {
  const out: Range<Decoration>[] = [];
  const doc = view.state.doc;
  const active = activeLines(view);

  for (const { from, to } of view.visibleRanges) {
    syntaxTree(view.state).iterate({
      from,
      to,
      enter: (node) => {
        const name = node.name;
        const heading = /^ATXHeading(\d)$/.exec(name);
        if (heading) {
          out.push(line(`cm-md-h cm-md-h${heading[1]}`).range(doc.lineAt(node.from).from));
          return;
        }
        switch (name) {
          case "HeaderMark": {
            if (active.has(doc.lineAt(node.from).number)) {
              out.push(mark("cm-md-mark").range(node.from, node.to));
            } else {
              // The mark and the space after it.
              const end = doc.sliceString(node.to, node.to + 1) === " " ? node.to + 1 : node.to;
              out.push(hide.range(node.from, end));
            }
            return;
          }
          case "StrongEmphasis":
            out.push(mark("cm-md-strong").range(node.from, node.to));
            return;
          case "Emphasis":
            out.push(mark("cm-md-em").range(node.from, node.to));
            return;
          case "Strikethrough":
            out.push(mark("cm-md-strike").range(node.from, node.to));
            return;
          case "InlineCode":
            out.push(unchecked("cm-md-code").range(node.from, node.to));
            return;
          case "URL":
            // A bare or <…> address; a link's own address is handled with the link.
            out.push(unchecked("").range(node.from, node.to));
            return;
          case "EmphasisMark":
          case "StrikethroughMark":
          case "CodeMark": {
            // A fenced block's ``` stay; they are the block's edges. Other
            // marks show when the cursor touches their bit (bold, code…), so
            // both ends show together and nested bits show all their marks.
            const bit = node.node.parent;
            if (bit?.name === "FencedCode") {
              out.push(mark("cm-md-mark").range(node.from, node.to));
            } else if (bit && touched(view, bit.from, bit.to)) {
              out.push(mark("cm-md-mark").range(node.from, node.to));
            } else {
              out.push(hide.range(node.from, node.to));
            }
            return;
          }
          case "Link": {
            const marks = node.node.getChildren("LinkMark");
            const url = node.node.getChild("URL");
            if (marks.length < 2) return;
            const labelFrom = marks[0].to;
            const labelTo = marks[1].from;
            if (touched(view, node.from, node.to)) {
              out.push(mark("cm-md-mark").range(node.from, labelFrom));
              if (labelTo > labelFrom) out.push(mark("cm-md-linktext").range(labelFrom, labelTo));
              out.push(unchecked("cm-md-mark").range(labelTo, node.to));
            } else {
              // Shown as a link: the panel's click handler follows it.
              const href = url ? doc.sliceString(url.from, url.to) : "";
              out.push(hide.range(node.from, labelFrom));
              if (labelTo > labelFrom) {
                out.push(
                  Decoration.mark({ tagName: "a", class: "cm-md-link", attributes: { href } }).range(labelFrom, labelTo),
                );
              }
              out.push(hide.range(labelTo, node.to));
            }
            return false;
          }
          case "ListMark": {
            // A wrapped list line lines up under its text, as when read.
            const l = doc.lineAt(node.from);
            if (node.node.parent?.name === "ListItem" && node.from - l.from < 40) {
              const indent = node.to - l.from + 1;
              out.push(
                Decoration.line({
                  attributes: { style: `padding-left: ${indent}ch !important; text-indent: -${indent}ch` },
                }).range(l.from),
              );
            }
            out.push(mark("cm-md-mark").range(node.from, node.to));
            return;
          }
          case "TaskMarker": {
            // The box toggles on click (see the mousedown handler); a done
            // item's text goes dim.
            const done = /x/i.test(doc.sliceString(node.from, node.to));
            out.push(mark(done ? "cm-md-task cm-md-task-done" : "cm-md-task").range(node.from, node.to));
            const task = node.node.parent;
            if (done && task && task.to > node.to) out.push(mark("cm-md-done").range(node.to, task.to));
            return;
          }
          case "QuoteMark":
          case "TableDelimiter":
          case "CodeInfo":
            out.push(mark("cm-md-mark").range(node.from, node.to));
            return;
          case "HorizontalRule": {
            const l = doc.lineAt(node.from);
            if (active.has(l.number)) {
              out.push(mark("cm-md-mark").range(node.from, node.to));
            } else {
              const whole = l.text.trim() === doc.sliceString(node.from, node.to).trim();
              out.push(
                Decoration.replace({ widget: new HrWidget() }).range(whole ? l.from : node.from, whole ? l.to : node.to),
              );
            }
            return;
          }
          case "Blockquote": {
            for (let pos = node.from; pos <= node.to; ) {
              const l = doc.lineAt(pos);
              out.push(line("cm-md-quote").range(l.from));
              pos = l.to + 1;
            }
            return;
          }
          case "FencedCode":
          case "CodeBlock": {
            const look = node.name === "FencedCode" ? "cm-md-codeblock" : undefined;
            for (let pos = node.from; pos <= node.to; ) {
              const l = doc.lineAt(pos);
              out.push(Decoration.line({ class: look, attributes: noSpelling }).range(l.from));
              pos = l.to + 1;
            }
            return;
          }
        }
      },
    });
    dashes(view, from, to, out);
  }
  return Decoration.set(out, true);
}

/** Ticks or clears the to-do box ("[ ]" or "[x]") starting at `at`. */
function toggleTask(view: EditorView, at: number): void {
  const box = view.state.doc.sliceString(at, at + 3);
  if (!/^\[[ xX]\]$/.test(box)) return;
  view.dispatch({ changes: { from: at + 1, to: at + 2, insert: box[1] === " " ? "x" : " " }, userEvent: "input" });
}

const livePreview = ViewPlugin.fromClass(
  class {
    decorations: DecorationSet;
    constructor(view: EditorView) {
      this.decorations = decorate(view);
    }
    update(u: ViewUpdate) {
      // A finished background parse changes only the tree: the text it
      // covers gets formatted then.
      const parsed = syntaxTree(u.state) !== syntaxTree(u.startState);
      if (u.docChanged || u.selectionSet || u.viewportChanged || u.focusChanged || parsed) {
        this.decorations = decorate(u.view);
      }
    }
  },
  {
    decorations: (plugin) => plugin.decorations,
    eventHandlers: {
      // A shown link is followed, not edited: CodeMirror leaves the press
      // alone, and the click goes on to the panel's own link handling.
      // A to-do's box is ticked or cleared, and the cursor stays put.
      mousedown(event, view) {
        const target = event.target as HTMLElement;
        if (target.closest("a.cm-md-link")) {
          event.preventDefault();
          return true;
        }
        const box = target.closest(".cm-md-task");
        if (box && event.button === 0) {
          event.preventDefault();
          toggleTask(view, view.posAtDOM(box));
          return true;
        }
        return false;
      },
    },
  },
);

// ---- Tables ----
// A table is drawn as a table, the way the chat draws one, until the cursor
// is in it; then its source shows for editing. It replaces whole lines, which
// CodeMirror only allows from a state field, not from the view plugin above,
// so the field keeps its own note of focus.

const setFocus = StateEffect.define<boolean>();
const hasFocus = StateField.define<boolean>({
  create: () => false,
  update: (value, tr) => tr.effects.reduce((v, e) => (e.is(setFocus) ? e.value : v), value),
});

/** Where a click on a table's cell puts the cursor: the start of that cell's text in the source. */
function cellPosition(state: EditorState, tableFrom: number, target: HTMLElement): number {
  const cell = target.closest("th, td") as HTMLTableCellElement | null;
  const row = cell?.parentElement as HTMLTableRowElement | null;
  if (!cell || !row) return tableFrom;
  // The header is the first line; the |---| line comes next, then the body rows.
  const offset = row.parentElement?.tagName === "THEAD" ? 0 : row.sectionRowIndex + 2;
  const first = state.doc.lineAt(tableFrom).number;
  if (first + offset > state.doc.lines) return tableFrom;
  const line = state.doc.line(first + offset);
  const text = line.text;
  // Step over the leading pipe, then past one unescaped pipe per earlier cell.
  let i = 0;
  while (text[i] === " ") i++;
  if (text[i] === "|") i++;
  for (let n = 0; n < cell.cellIndex && i < text.length; i++) {
    if (text[i] === "\\") i++;
    else if (text[i] === "|") n++;
  }
  while (text[i] === " ") i++;
  return line.from + Math.min(i, text.length);
}

/** Wraps every case-insensitive match of `query` in text nodes under `root`
    with `.cm-find` (and `.cm-find-current` for the `activeIndex`-th match). */
function highlightInElement(root: HTMLElement, query: string, activeIndex: number): void {
  const q = query.toLowerCase();
  if (!q) return;
  const nodes: Text[] = [];
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let n = walker.nextNode(); n; n = walker.nextNode()) {
    if (n.nodeValue) nodes.push(n as Text);
  }
  let seen = 0;
  for (const node of nodes) {
    const text = node.nodeValue ?? "";
    const lower = text.toLowerCase();
    const same = lower.length === text.length;
    const hits = matchesIn(same ? lower : text, same ? q : query);
    if (!hits.length) continue;
    const len = (same ? q : query).length;
    const frag = document.createDocumentFragment();
    let pos = 0;
    for (const at of hits) {
      if (at > pos) frag.append(text.slice(pos, at));
      const span = document.createElement("span");
      span.className = seen === activeIndex ? "cm-find cm-find-current" : "cm-find";
      span.textContent = text.slice(at, at + len);
      frag.append(span);
      seen++;
      pos = at + len;
    }
    if (pos < text.length) frag.append(text.slice(pos));
    node.replaceWith(frag);
  }
}

class TableWidget extends WidgetType {
  constructor(
    readonly source: string,
    readonly query: string,
    readonly activeIndex: number,
  ) {
    super();
  }
  eq(other: TableWidget) {
    return other.source === this.source && other.query === this.query && other.activeIndex === this.activeIndex;
  }
  toDOM(view: EditorView) {
    const box = document.createElement("div");
    box.className = "md cm-md-table";
    // Safe: see the note at the top of markdown.ts.
    box.innerHTML = renderMarkdown(this.source);
    if (this.query) highlightInElement(box, this.query, this.activeIndex);
    box.addEventListener("mousedown", (event) => {
      const target = event.target as HTMLElement;
      // A link, or an image waiting to load, is left to the panel's click
      // handling, not edited.
      if (target.closest("a, [data-image]")) return;
      event.preventDefault();
      view.dispatch({ selection: { anchor: cellPosition(view.state, view.posAtDOM(box), target) } });
      view.focus();
    });
    return box;
  }
  ignoreEvent() {
    return true;
  }
}

function tableDecorations(state: EditorState): DecorationSet {
  const out: Range<Decoration>[] = [];
  const focused = state.field(hasFocus);
  const find = state.field(findState, false);
  const query = find?.query ?? "";
  const activeRange = find && find.current >= 0 ? find.ranges[find.current] : null;
  const doc = state.doc;
  syntaxTree(state).iterate({
    enter: (node) => {
      if (node.name !== "Table") return /^(Paragraph|FencedCode|CodeBlock|ATXHeading\d|HTMLBlock)$/.test(node.name) ? false : undefined;
      const editing = focused && state.selection.ranges.some((r) => r.from <= node.to && r.to >= node.from);
      // Only a table on whole lines: one in a quote or list stays as source.
      const whole = doc.lineAt(node.from).from === node.from && doc.lineAt(node.to).to === node.to;
      // If the active Cmd+F match sits on raw markdown syntax (pipes or the |---| divider row),
      // show the table's source so CodeMirror's own highlight marks it cleanly.
      const delimLine = doc.lineAt(node.from).number + 1;
      const activeInTable = Boolean(activeRange && activeRange.from >= node.from && activeRange.to <= node.to);
      const activeOnSyntax =
        activeInTable &&
        (query.includes("|") || (delimLine <= doc.lines && doc.lineAt(activeRange!.from).number === delimLine));
      if (!editing && whole && !activeOnSyntax) {
        let activeIndex = -1;
        if (activeInTable && find) {
          activeIndex = 0;
          for (let i = 0; i < find.current; i++) {
            const r = find.ranges[i];
            if (r.from >= node.from && r.to <= node.to) activeIndex++;
          }
        }
        const widget = new TableWidget(doc.sliceString(node.from, node.to), query, activeIndex);
        out.push(Decoration.replace({ widget, block: true }).range(node.from, node.to));
      }
      return false;
    },
  });
  return Decoration.set(out);
}

const tables = StateField.define<DecorationSet>({
  create: tableDecorations,
  update(value, tr) {
    const redo =
      tr.docChanged ||
      tr.selection ||
      tr.effects.some((e) => e.is(setFocus) || e.is(setFind)) ||
      syntaxTree(tr.state) !== syntaxTree(tr.startState);
    return redo ? tableDecorations(tr.state) : value;
  },
  provide: (field) => EditorView.decorations.from(field),
});

// ---- Images ----
// An image is drawn as a picture until the cursor is on its line; then its
// source shows, with a `data:` image's data folded into a short chip, so a
// screenshot isn't a screenful of text (the text itself is kept). Which
// pictures load is markdown.ts's rule: written-in (`data:`) ones at once, web
// ones on a click. Image files on disk (png, jpeg, gif, webp, svg) are read
// through the core and drawn too: that sends nothing out. A relative path
// starts from the doc's folder. An image alone on its line takes the line,
// as wide as the panel at most; one inside text sits in it.

/** The folder relative image paths start from; none (an empty string) leaves them as source. */
const imageBase = Facet.define<() => string, () => string>({ combine: (all) => all[0] ?? (() => "") });
const pendingImage = Facet.define<NonNullable<LiveOptions["pendingImage"]>, LiveOptions["pendingImage"]>({
  combine: (all) => all[0],
});

/** What an image's address is, as drawn: null for anything else, which stays as source. */
function imageKind(src: string): "inline" | "file" | null {
  if (/^(data|https?):/i.test(src)) return "inline";
  if (/^[a-z][a-z0-9+.-]*:/i.test(src) && !/^(file:|[a-z]:[\\/])/i.test(src)) return null;
  return SHOWN_IMAGE.test(src.replace(/[?#].*$/, "")) ? "file" : null;
}

/** An image's address as written in the source, read the way markdown.ts reads it. */
function imageSource(written: string): string {
  const src = written.replace(/^<([^]*)>$/, "$1");
  // A Windows path keeps its backslashes (see markdown.ts); elsewhere `\(` is `(`.
  return /^([a-z]:\\|\\\\)/i.test(src) ? src : src.replace(/\\([!-/:-@[-`{-~])/g, "$1");
}

/** Object URLs of image files drawn, to let go of with their picture; and pictures gone before their file was read. */
const fileUrls = new WeakMap<HTMLElement, string>();
const removed = new WeakSet<HTMLElement>();

/**
 * A drawn picture's likely height before it loads, so the editor lays out the
 * doc right the first time: a `data:` png gives its size in its first bytes.
 * Wider than the panel, it shows shorter; anything else is guessed.
 */
function pictureHeight(src: string): number {
  const head = /^data:image\/png;base64,([A-Za-z0-9+/]{32})/i.exec(src);
  if (!head) return 200;
  const bytes = atob(head[1]);
  const height = ((bytes.charCodeAt(20) << 24) | (bytes.charCodeAt(21) << 16) | (bytes.charCodeAt(22) << 8) | bytes.charCodeAt(23)) >>> 0;
  return height > 0 && height < 10000 ? height : 200;
}

class ImageWidget extends WidgetType {
  constructor(
    readonly src: string,
    readonly alt: string,
    readonly block: boolean,
  ) {
    super();
  }
  eq(other: ImageWidget) {
    return other.src === this.src && other.alt === this.alt && other.block === this.block;
  }
  get estimatedHeight() {
    return this.block ? pictureHeight(this.src) : -1;
  }
  toDOM(view: EditorView) {
    const box = document.createElement(this.block ? "div" : "span");
    box.className = this.block ? "md cm-md-image" : "md cm-md-image cm-md-image-inline";
    if (imageKind(this.src) === "file") {
      const img = document.createElement("img");
      img.alt = this.alt;
      box.append(img);
      void this.readFile(view, box, img);
    } else {
      // Safe: see the note at the top of markdown.ts.
      box.innerHTML = imageHtml(this.src, this.alt);
    }
    // A picture's height is known once it loads (a web one after its click).
    box.addEventListener("load", () => view.requestMeasure(), true);
    box.addEventListener("mousedown", (event) => {
      // A web image waiting to load, or a file that couldn't be read (a link),
      // is left to the panel's click handling.
      if ((event.target as HTMLElement).closest("a, [data-image]")) return;
      event.preventDefault();
      view.dispatch({ selection: { anchor: view.posAtDOM(box) } });
      view.focus();
    });
    return box;
  }
  /** Draws an image file; one that can't be read shows as a link, which says why when clicked. */
  private async readFile(view: EditorView, box: HTMLElement, img: HTMLImageElement) {
    try {
      let blob = view.state.facet(pendingImage)?.(this.src);
      if (!blob) {
        const home = this.src.startsWith("~") ? await homeDir() : "";
        const path = localPath(this.src, view.state.facet(imageBase)(), home);
        if (!path) throw new Error("no folder");
        blob = new Blob([await readShownImage(path)], { type: imageType(path) });
      }
      if (removed.has(box)) return;
      const url = URL.createObjectURL(blob);
      fileUrls.set(box, url);
      img.src = url;
    } catch {
      box.innerHTML = imageHtml(this.src, this.alt);
      view.requestMeasure();
    }
  }
  destroy(dom: HTMLElement) {
    removed.add(dom);
    const url = fileUrls.get(dom);
    if (url) URL.revokeObjectURL(url);
  }
  ignoreEvent() {
    return true;
  }
}

/** A `data:` image's data while its source shows: its type and size, in place of the text. */
class DataChip extends WidgetType {
  constructor(readonly label: string) {
    super();
  }
  eq(other: DataChip) {
    return other.label === this.label;
  }
  toDOM() {
    const chip = document.createElement("span");
    chip.className = "cm-md-chip";
    chip.textContent = this.label;
    return chip;
  }
}

/** "data:image/png… 48 KB" for a data address. */
function dataLabel(src: string): string {
  const comma = src.indexOf(",");
  const head = comma < 0 ? src : src.slice(0, comma);
  const body = comma < 0 ? 0 : src.length - comma - 1;
  const bytes = /;base64$/i.test(head) ? Math.floor((body * 3) / 4) : body;
  const kb = bytes / 1024;
  const size = kb < 1024 ? `${Math.max(1, Math.round(kb))} KB` : `${(kb / 1024).toFixed(1)} MB`;
  return `${head.replace(/;.*$/, "")}… ${size}`;
}

function imageDecorations(state: EditorState): DecorationSet {
  const out: Range<Decoration>[] = [];
  const focused = state.field(hasFocus);
  const doc = state.doc;
  syntaxTree(state).iterate({
    enter: (node) => {
      // A table draws its own images (see TableWidget); code has none.
      if (/^(Table|FencedCode|CodeBlock|HTMLBlock)$/.test(node.name)) return false;
      if (node.name !== "Image") return;
      const marks = node.node.getChildren("LinkMark");
      const url = node.node.getChild("URL");
      const line = doc.lineAt(node.from);
      // One written over several lines stays as source.
      if (marks.length < 2 || !url || node.to > line.to) return false;
      const written = doc.sliceString(url.from, url.to);
      const src = imageSource(written);
      const editing = focused && state.selection.ranges.some((r) => r.from <= line.to && r.to >= line.from);
      if (editing) {
        if (/^data:/i.test(src)) out.push(Decoration.replace({ widget: new DataChip(dataLabel(src)) }).range(url.from, url.to));
      } else if (imageKind(src)) {
        const alt = doc.sliceString(marks[0].to, marks[1].from);
        const alone = line.text.trim() === doc.sliceString(node.from, node.to);
        const widget = new ImageWidget(src, alt, alone);
        out.push(
          alone
            ? Decoration.replace({ widget, block: true }).range(line.from, line.to)
            : Decoration.replace({ widget }).range(node.from, node.to),
        );
      }
      return false;
    },
  });
  return Decoration.set(out, true);
}

const images = StateField.define<DecorationSet>({
  create: imageDecorations,
  update(value, tr) {
    const redo =
      tr.docChanged ||
      tr.selection ||
      tr.effects.some((e) => e.is(setFocus)) ||
      syntaxTree(tr.state) !== syntaxTree(tr.startState);
    return redo ? imageDecorations(tr.state) : value;
  },
  provide: (field) => [
    EditorView.decorations.from(field),
    // A chip is one piece: the cursor steps over it, and Backspace takes it whole.
    EditorView.atomicRanges.of((view) => view.state.field(field)),
  ],
});

/**
 * Up or Down from next to a drawn table or picture would jump it whole, so it
 * could only be reached with the mouse. Land in it instead: on its first line
 * going down, its last going up, where its source then shows.
 */
function intoBlock(forward: boolean) {
  return (view: EditorView): boolean => {
    const sel = view.state.selection.main;
    if (!sel.empty) return false;
    const next = view.moveVertically(sel, forward).head;
    let land = -1;
    for (const field of [tables, images]) {
      view.state.field(field).between(Math.min(sel.head, next), Math.max(sel.head, next), (from, to, deco) => {
        if (!deco.spec.block) return;
        if (forward && from > sel.head && from <= next) land = from;
        else if (!forward && to < sel.head && to >= next) land = view.state.doc.lineAt(to).from;
        else return;
        return false;
      });
      if (land >= 0) break;
    }
    if (land < 0) return false;
    view.dispatch({ selection: { anchor: land }, scrollIntoView: true, userEvent: "select" });
    return true;
  };
}

const blockPreview = [hasFocus, tables, images, EditorView.focusChangeEffect.of((_state, focusing) => setFocus.of(focusing))];

/** Colours and spacing from the app's theme, matching formatted markdown (`.md` in app.css). */
const look = EditorView.theme({
  "&": { color: "var(--fg)", backgroundColor: "transparent" },
  "&.cm-focused": { outline: "none" },
  ".cm-scroller": { fontFamily: "inherit", lineHeight: "inherit", overflow: "visible" },
  ".cm-content": { padding: "0", caretColor: "var(--accent)", minHeight: "12em" },
  ".cm-line": { padding: "0" },
  ".cm-cursor, .cm-dropCursor": { borderLeftColor: "var(--accent)" },
  ".cm-placeholder": { color: "var(--faint)" },
  ".cm-md-mark": { color: "var(--faint)" },
  ".cm-md-task": { color: "var(--faint)", cursor: "pointer" },
  ".cm-md-task:hover": { color: "var(--bright)" },
  ".cm-md-task-done": { color: "var(--accent)" },
  ".cm-md-done": { color: "var(--dim)" },
  ".cm-md-h": { fontWeight: "700" },
  ".cm-md-h1": { color: "var(--accent)", borderBottom: "1px solid var(--line)", paddingBottom: "0.3em" },
  ".cm-md-h2": { color: "var(--bright)" },
  ".cm-md-strong": { fontWeight: "700", color: "var(--bright)" },
  ".cm-md-em": { fontStyle: "italic" },
  ".cm-md-strike": { textDecoration: "line-through" },
  ".cm-md-code": { backgroundColor: "var(--panel)", color: "var(--bright)" },
  ".cm-md-link, .cm-md-linktext": { color: "var(--accent)" },
  ".cm-md-link": { textDecoration: "underline", textUnderlineOffset: "2px", cursor: "pointer" },
  ".cm-md-quote": { color: "var(--dim)", borderLeft: "1px solid var(--dim)", paddingLeft: "2ch !important" },
  ".cm-md-hr": {
    display: "inline-block",
    width: "100%",
    height: "0",
    borderTop: "1px solid var(--line)",
    verticalAlign: "middle",
    cursor: "text",
  },
  ".cm-md-codeblock": { backgroundColor: "var(--panel)", paddingLeft: "1ch !important" },
  // Words stay whole (the editor's wrapping would split them); a table too
  // wide for the panel scrolls on its own instead.
  ".cm-md-table": { whiteSpace: "normal", wordBreak: "normal", overflowWrap: "normal", overflowX: "auto", cursor: "text" },
  ".cm-md-image": { display: "block", cursor: "text" },
  ".cm-md-image img": { display: "block" },
  ".cm-md-image-inline, .cm-md-image-inline img": { display: "inline" },
  ".cm-md-image-inline img": { verticalAlign: "middle" },
  ".cm-md-chip": { color: "var(--faint)", backgroundColor: "var(--panel)" },
});

/**
 * Closing marks the editor put in itself: the `)` after a typed `(`, the `**`
 * after Cmd+B. Typing the same character just before one steps over it, and
 * Backspace between it and its opening mark removes both. Only marks it put
 * in, so a `*` the user typed is never skipped; forgotten once the cursor
 * leaves their line.
 */
const addClosers = StateEffect.define<number[]>();
const dropCloser = StateEffect.define<number>();
const closers = StateField.define<number[]>({
  create: () => [],
  update(value, tr) {
    let out = value;
    if (tr.docChanged) {
      out = out.map((p) => tr.changes.mapPos(p, 1, MapMode.TrackAfter)).filter((p): p is number => p !== null);
    }
    for (const e of tr.effects) {
      if (e.is(addClosers)) out = [...out, ...e.value];
      else if (e.is(dropCloser)) out = out.filter((p) => p !== e.value);
    }
    if (out.length && (tr.selection || tr.docChanged)) {
      const line = tr.state.doc.lineAt(tr.state.selection.main.head);
      out = out.filter((p) => p >= line.from && p < line.to);
    }
    return out;
  },
});

/** What typing an opening mark adds after the cursor. Not quotes (apostrophes); `*` waits (`starAt`). */
const PAIRS: Record<string, string> = { "(": ")", "[": "]", "{": "}", "`": "`" };

/**
 * Where the cursor stands just after a `*` the user typed, else -1. A `*` is
 * a list item or bold/italic, so it isn't paired at once: the next key
 * decides. A space leaves it alone; a word's first character after `*`,
 * `**` or `***` puts the same stars in after that character. Any other
 * change or cursor move forgets it.
 */
const typedStar = StateEffect.define<number>();
const starAt = StateField.define<number>({
  create: () => -1,
  update(value, tr) {
    for (const e of tr.effects) if (e.is(typedStar)) return e.value;
    return tr.docChanged || tr.selection ? -1 : value;
  },
});

/** Only before a space, the line's end or closing punctuation: before a word, the user is wrapping it by hand. */
const OPEN_BEFORE = /[\s)\]}.,;:!?*_`]/;

const pairTyping = EditorView.inputHandler.of((view, from, to, text) => {
  const { state } = view;
  const sel = state.selection.main;
  if (text.length !== 1 || state.selection.ranges.length > 1 || !sel.empty || from !== sel.from || to !== sel.to) return false;
  const next = state.doc.sliceString(from, from + 1);
  if (next === text && state.field(closers).includes(from)) {
    view.dispatch({ selection: { anchor: from + 1 }, effects: dropCloser.of(from), userEvent: "input.type" });
    return true;
  }
  if (text === "*") {
    view.dispatch({ changes: { from, insert: "*" }, selection: { anchor: from + 1 }, effects: typedStar.of(from + 1), userEvent: "input.type" });
    return true;
  }
  if (state.field(starAt) === from && !/[\s*)\]}.,;:!?]/.test(text) && (!next || OPEN_BEFORE.test(next))) {
    let run = 0;
    while (run < 3 && from - run > 0 && state.doc.sliceString(from - run - 1, from - run) === "*") run++;
    // Stars that open: at the line's start or after a space or opening
    // punctuation (not `2*3`), and not in code.
    const before = from - run > 0 ? state.doc.sliceString(from - run - 1, from - run) : "";
    const code = /Code/.test(syntaxTree(state).resolveInner(from, -1).name);
    if (run && (!before || /[\s([{"']/.test(before)) && !code) {
      const end = from + 1;
      view.dispatch({
        changes: { from, insert: text + "*".repeat(run) },
        selection: { anchor: end },
        effects: addClosers.of(Array.from({ length: run }, (_, i) => end + i)),
        userEvent: "input.type",
      });
      return true;
    }
  }
  const close = PAIRS[text];
  if (!close || (next && !OPEN_BEFORE.test(next))) return false;
  // A backtick after a word or a backtick closes or extends a code mark: no pair.
  if (text === "`" && /[\p{L}\p{N}_`]/u.test(state.doc.sliceString(from - 1, from))) return false;
  view.dispatch({
    changes: { from, insert: text + close },
    selection: { anchor: from + 1 },
    effects: addClosers.of([from + 1]),
    userEvent: "input.type",
  });
  return true;
});

function deletePair(view: EditorView): boolean {
  const { state } = view;
  const sel = state.selection.main;
  if (state.selection.ranges.length > 1 || !sel.empty || !state.field(closers).includes(sel.head)) return false;
  const open = state.doc.sliceString(sel.head - 1, sel.head);
  const shut = state.doc.sliceString(sel.head, sel.head + 1);
  if (PAIRS[open] !== shut && !(open === "*" && shut === "*")) return false;
  view.dispatch({ changes: { from: sel.head - 1, to: sel.head + 1 }, userEvent: "delete.backward", scrollIntoView: true });
  return true;
}

/** Pasting a web address over selected text makes it a link (editing.ts). */
const pasteLinks = EditorView.domEventHandlers({
  paste(event, view) {
    const pasted = event.clipboardData?.getData("text/plain");
    const { from, to } = view.state.selection.main;
    const edit = pasted ? pasteLink(view.state.doc.toString(), from, to, pasted) : null;
    if (!edit) return false;
    event.preventDefault();
    view.dispatch({
      changes: { from: edit.from, to: edit.to, insert: edit.insert },
      selection: { anchor: edit.selStart },
      scrollIntoView: true,
      userEvent: "input.paste",
    });
    return true;
  },
});

function pastePictures(stage: NonNullable<LiveOptions["pasteImages"]>) {
  return EditorView.domEventHandlers({
    paste(event, view) {
      const files = event.clipboardData && clipboardImages(event.clipboardData);
      if (!files?.length) return false;
      event.preventDefault();
      const pictures = stage(files);
      if (pictures.length) {
        const { from, to } = view.state.selection.main;
        // Put the caret after the pictures so they render as soon as they're pasted.
        const lead = from > view.state.doc.lineAt(from).from ? "\n" : "";
        const insert = lead + pictures.join("\n") + "\n";
        view.dispatch({ changes: { from, to, insert }, selection: { anchor: from + insert.length },
          scrollIntoView: true, userEvent: "input.paste" });
      }
      return true;
    },
  });
}

/**
 * The message box's list editing (editing.ts), so notes and plans behave the
 * same: Enter in a list starts the next item (an empty one steps back or ends
 * the list), Tab and Shift+Tab indent, and numbered lists stay in order.
 */
function listCommand(make: (text: string, start: number, end: number) => Edit | null, renumber = true) {
  return (view: EditorView): boolean => {
    const text = view.state.doc.toString();
    const { from, to } = view.state.selection.main;
    const edit = make(text, from, to);
    if (!edit) return false;
    const done = renumber ? renumbered(text, edit) : edit;
    view.dispatch({
      changes: { from: done.from, to: done.to, insert: done.insert },
      selection: { anchor: done.selStart, head: done.selEnd },
      effects: done.closers?.length ? addClosers.of(done.closers) : [],
      scrollIntoView: true,
      userEvent: "input",
    });
    return true;
  };
}

/** Makes the editor in `host`. Escape leaves it (blurs), as clicking away does,
    and goes on to the window, so the same press also ends a full screen panel. */
export function createLiveMarkdown(host: HTMLElement, options: LiveOptions): EditorView {
  const view = new EditorView({
    parent: host,
    state: EditorState.create({
      doc: options.text,
      extensions: [
        history(),
        keymap.of([
          {
            key: "Escape",
            run: (view) => {
              view.contentDOM.blur();
              return false;
            },
          },
          { key: "Enter", run: (view) => listCommand(newLine)(view) || insertNewline(view) },
          { key: "Tab", run: listCommand(indent) },
          { key: "ArrowDown", run: intoBlock(true) },
          { key: "ArrowUp", run: intoBlock(false) },
          { key: "Shift-Tab", run: (view) => listCommand(outdent)(view) || true },
          // Cmd+L: to-do boxes on the lines touched, or off if they all have them.
          { key: "Mod-l", run: listCommand(todo), preventDefault: true },
          // Bold, italic and link, on or off. Cmd+I replaces CodeMirror's
          // rarely used select-parent.
          { key: "Mod-b", run: listCommand((t, s, e) => emphasis(t, s, e, 2), false), preventDefault: true },
          { key: "Mod-i", run: listCommand((t, s, e) => emphasis(t, s, e, 1), false), preventDefault: true },
          { key: "Mod-k", run: listCommand(link, false), preventDefault: true },
          { key: "Backspace", run: deletePair },
          // Explicit undo/redo bindings so Cmd+Y works on Mac and Ctrl+Shift+Z works on Windows.
          { key: "Mod-z", run: undo, preventDefault: true },
          { key: "Mod-y", run: redo, preventDefault: true },
          { key: "Mod-Shift-z", run: redo, preventDefault: true },
          // On Mac, Mod is Command. Accept the physical Control key in the editor too.
          { mac: "Ctrl-z", run: undo, shift: redo, preventDefault: true },
          ...historyKeymap,
          ...defaultKeymap,
        ]),
        ViewPlugin.fromClass(
          class {
            private off: () => void;
            constructor(view: EditorView) {
              this.off = registerEditorHistory(view.dom, (kind) => (kind === "undo" ? undo(view) : redo(view)));
            }
            destroy() {
              this.off();
            }
          },
        ),
        markdownSupport,
        EditorView.lineWrapping,
        // CodeMirror turns the system's spelling check off; docs are prose, so
        // misspelt words get the usual red underline. Autocorrect stays off.
        EditorView.contentAttributes.of({ spellcheck: "true" }),
        placeholderText(options.placeholder ?? ""),
        livePreview,
        blockPreview,
        imageBase.of(options.base ?? (() => "")),
        options.pendingImage ? pendingImage.of(options.pendingImage) : [],
        closers,
        starAt,
        pairTyping,
        options.pasteImages ? pastePictures(options.pasteImages) : [],
        pasteLinks,
        look,
        findExtension,
        options.comments ? commentsExtension(options.comments, options.oncomments) : [],
        EditorView.updateListener.of((u) => {
          if (u.docChanged) options.onchange(u.state.doc.toString());
          if (u.focusChanged && !u.view.hasFocus) options.onblur?.();
          if (options.onfirstlineleft && (u.selectionSet || u.docChanged)) {
            const was = titleLine(u.startState);
            const lineOf = (state: EditorState) => state.doc.lineAt(state.selection.main.head).number;
            if (lineOf(u.startState) === was && lineOf(u.state) !== titleLine(u.state)) options.onfirstlineleft();
          }
        }),
      ],
    }),
  });
  // CodeMirror parses only the first 3000 characters up front and the rest
  // in the background, which in this webview (no requestIdleCallback) waits
  // half a second: the doc showed as plain text until then. A doc parses in
  // a few milliseconds, so do it now; a huge one stops at the time limit and
  // finishes in the background as before.
  forceParsing(view, view.state.doc.length, 50);
  return view;
}
