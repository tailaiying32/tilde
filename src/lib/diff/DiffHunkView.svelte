<script lang="ts">
  // One diff hunk: renders in either unified mode (removed lines interleaved as
  // non-editable blocks above/between editable CodeMirror lines) or split mode
  // (read-only old column on the left, aligned with an editable CodeMirror right
  // column). Supports syntax colouring, live in-hunk editing when idle, and
  // drag-select comments on both sides.
  import { onDestroy, onMount, untrack } from "svelte";
  import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
  import { Compartment, EditorState, StateEffect, StateField, type Range } from "@codemirror/state";
  import {
    Decoration,
    EditorView,
    keymap,
    WidgetType,
    type DecorationSet,
  } from "@codemirror/view";
  import { highlightLines, hljsCodeMirrorPlugin, languageForPath } from "../highlight";
  import type { DiffComment } from "../chat/comments";
  import type { DiffHunk, DiffLine } from "../ipc";

  let {
    path,
    hunk,
    layout = "unified",
    editable = false,
    comments = [],
    hidden = 0,
    folds = [],
    onexpand,
    onfold,
    onpatch,
    ondirty,
    onblurred,
  }: {
    path: string;
    hunk: DiffHunk;
    layout?: "unified" | "split";
    editable?: boolean;
    comments?: DiffComment[];
    /** Unchanged lines left out above this hunk. */
    hidden?: number;
    /** Shows those lines. */
    onexpand?: () => void;
    /** Opened gaps in this hunk, by the line each starts on; `onfold` hides one again. */
    folds?: { line: number; gap: number }[];
    onfold?: (gap: number) => void;
    onpatch: (newStart: number, oldLineCount: number, replacementLines: string[]) => Promise<void>;
    ondirty?: (dirty: boolean) => void;
    onblurred?: () => void;
  } = $props();

  const lang = $derived(languageForPath(path));

  // ---- Prepare hunk line slices ----
  type NewLineEntry = { kind: "context" | "add"; newLine: number; oldLine: number | null; text: string };
  type DelLineEntry = { oldLine: number; text: string; html: string };
  type SplitOldRow =
    | { kind: "context" | "del"; oldLine: number; html: string }
    | { kind: "pad" };

  const prepared = $derived.by(() => {
    const newLines: NewLineEntry[] = [];
    // Contiguous removed lines keyed by the 0-based `newLines` index they precede
    // (or `newLines.length` for trailing deletions at the end of the hunk).
    const delBlocks = new Map<number, DelLineEntry[]>();
    // For split view: rows on the left side and extra pad counts to insert before
    // each `newLines` index (or `newLines.length`) on the right side.
    const splitOldRows: SplitOldRow[] = [];
    const splitRightPads = new Map<number, number>();

    // Highlight all old-side lines together for accurate multi-line tokens.
    const oldOnly: DiffLine[] = hunk.lines.filter((l) => l.kind !== "add");
    const oldHtmls = highlightLines(
      oldOnly.map((l) => l.text),
      lang,
    );
    let oldHtmlIdx = 0;

    let i = 0;
    while (i < hunk.lines.length) {
      const line = hunk.lines[i];
      if (line.kind === "context") {
        const html = oldHtmls[oldHtmlIdx++] ?? "";
        newLines.push({
          kind: "context",
          newLine: line.new_line ?? hunk.new_start + newLines.length,
          oldLine: line.old_line,
          text: line.text,
        });
        splitOldRows.push({ kind: "context", oldLine: line.old_line ?? 0, html });
        i++;
        continue;
      }

      // Collect a contiguous change block: zero or more `del` followed by zero or more `add`.
      const dels: DelLineEntry[] = [];
      while (i < hunk.lines.length && hunk.lines[i].kind === "del") {
        const dl = hunk.lines[i];
        dels.push({
          oldLine: dl.old_line ?? 0,
          text: dl.text,
          html: oldHtmls[oldHtmlIdx++] ?? "",
        });
        i++;
      }
      const adds: NewLineEntry[] = [];
      const newStartIdx = newLines.length;
      while (i < hunk.lines.length && hunk.lines[i].kind === "add") {
        const al = hunk.lines[i];
        adds.push({
          kind: "add",
          newLine: al.new_line ?? hunk.new_start + newLines.length + adds.length,
          oldLine: null,
          text: al.text,
        });
        i++;
      }

      if (dels.length) {
        const existing = delBlocks.get(newStartIdx) ?? [];
        delBlocks.set(newStartIdx, [...existing, ...dels]);
      }
      for (const a of adds) newLines.push(a);

      // Pair dels and adds row-by-row for split mode.
      const rows = Math.max(dels.length, adds.length);
      for (let r = 0; r < rows; r++) {
        if (r < dels.length) {
          splitOldRows.push({ kind: "del", oldLine: dels[r].oldLine, html: dels[r].html });
        } else {
          splitOldRows.push({ kind: "pad" });
        }
      }
      if (dels.length > adds.length) {
        const afterAddsIdx = newStartIdx + adds.length;
        splitRightPads.set(afterAddsIdx, (splitRightPads.get(afterAddsIdx) ?? 0) + (dels.length - adds.length));
      }
    }

    return { newLines, delBlocks, splitOldRows, splitRightPads };
  });

  /** Finds the first comment id covering an old-side line, if any. */
  function oldLineCommentId(lineNum: number, list: DiffComment[]): string | null {
    for (const c of list) {
      if (c.side === "old" && lineNum >= c.startLine && lineNum <= c.endLine) return c.id;
    }
    return null;
  }

  // ---- CodeMirror widgets for removed blocks (unified) & spacers (split) ----
  class DelBlockWidget extends WidgetType {
    entries: DelLineEntry[];
    commentMap: Map<number, string>;
    constructor(entries: DelLineEntry[], commentMap: Map<number, string>) {
      super();
      this.entries = entries;
      this.commentMap = commentMap;
    }
    eq(other: DelBlockWidget) {
      if (this.entries.length !== other.entries.length) return false;
      for (let i = 0; i < this.entries.length; i++) {
        const a = this.entries[i];
        const b = other.entries[i];
        if (a.oldLine !== b.oldLine || a.text !== b.text) return false;
        if (this.commentMap.get(a.oldLine) !== other.commentMap.get(b.oldLine)) return false;
      }
      return true;
    }
    toDOM() {
      const wrap = document.createElement("div");
      wrap.className = "diff-del-block";
      wrap.dataset.diffSide = "old";
      wrap.contentEditable = "false";
      for (const entry of this.entries) {
        const row = document.createElement("div");
        const cid = this.commentMap.get(entry.oldLine);
        row.className = "diff-del-row";
        row.dataset.line = String(entry.oldLine);
        if (entry.oldLine) row.title = `Removed line ${entry.oldLine}`;
        if (cid) row.dataset.diffComment = cid;

        const num = document.createElement("span");
        num.className = "diff-num";
        num.textContent = entry.oldLine ? String(entry.oldLine) : "";

        const sign = document.createElement("span");
        sign.className = "diff-sign";
        sign.textContent = "−";

        const code = document.createElement("span");
        code.className = cid ? "diff-del-code cm-comment" : "diff-del-code";
        code.innerHTML = entry.html || "&nbsp;";

        row.append(num, sign, code);
        wrap.append(row);
      }
      return wrap;
    }
    ignoreEvent() {
      return true;
    }
  }

  class PadBlockWidget extends WidgetType {
    count: number;
    constructor(count: number) {
      super();
      this.count = count;
    }
    eq(other: PadBlockWidget) {
      return this.count === other.count;
    }
    toDOM() {
      const wrap = document.createElement("div");
      wrap.className = "split-pad-block";
      wrap.contentEditable = "false";
      for (let i = 0; i < this.count; i++) {
        const row = document.createElement("div");
        row.className = "split-pad-row";
        row.innerHTML = "&nbsp;";
        wrap.append(row);
      }
      return wrap;
    }
    ignoreEvent() {
      return true;
    }
  }

  /** A line's number and sign, drawn at its start: the same two columns the
      removed lines have, so every row lines up whatever its kind. */
  class LineLead extends WidgetType {
    num: string;
    added: boolean;
    /** The opened gap that starts on this line, if one does. */
    fold: number | null;
    constructor(num: string, added: boolean, fold: number | null) {
      super();
      this.num = num;
      this.added = added;
      this.fold = fold;
    }
    eq(other: LineLead) {
      return this.num === other.num && this.added === other.added && this.fold === other.fold;
    }
    toDOM() {
      const wrap = document.createElement("span");
      wrap.className = "diff-lead";
      wrap.contentEditable = "false";
      const n = document.createElement("span");
      n.className = "diff-num";
      n.textContent = this.num;
      const s = document.createElement("span");
      s.className = "diff-sign";
      const gap = this.fold;
      if (gap !== null) {
        // Where shown lines begin: a mark that hides them again.
        const b = document.createElement("button");
        b.type = "button";
        b.className = "diff-fold";
        b.title = "Hide these unchanged lines";
        b.textContent = "▾";
        b.addEventListener("mousedown", (e) => e.preventDefault());
        b.addEventListener("click", (e) => {
          e.preventDefault();
          e.stopPropagation();
          onfold?.(gap);
        });
        s.append(b);
      } else {
        s.textContent = this.added ? "+" : "";
      }
      wrap.append(n, s);
      return wrap;
    }
    ignoreEvent() {
      return true;
    }
  }

  /** The stretch of a line a comment is about: its quoted words where they
      can be found, else the line's text without its indent. */
  function quotedSpan(text: string, quoteLine: string | undefined): [number, number] | null {
    const q = quoteLine?.trim();
    const at = q ? text.indexOf(q) : -1;
    if (q && at >= 0) return [at, at + q.length];
    const start = text.length - text.trimStart().length;
    const end = text.trimEnd().length;
    return end > start ? [start, end] : null;
  }

  // ---- CodeMirror editor lifecycle for new-side lines ----
  let cmHost = $state<HTMLElement>();
  let view: EditorView | null = null;
  const readOnlyComp = new Compartment();
  const decoEffect = StateEffect.define<DecorationSet>();
  const decoField = StateField.define<DecorationSet>({
    create: () => Decoration.none,
    update(val, tr) {
      for (const e of tr.effects) {
        if (e.is(decoEffect)) return e.value;
      }
      return tr.docChanged ? val.map(tr.changes) : val;
    },
    provide: (f) => EditorView.decorations.from(f),
  });

  let saveTimer: ReturnType<typeof setTimeout> | undefined;
  let dirty = false;
  let hasEdited = false;
  let saving = false;
  let queued = false;
  let currentLineCount = 0;
  let lastSavedDoc = "";
  let initialAddIndices = new Set<number>();

  function buildDecos(doc: EditorState["doc"], list: DiffComment[], mode: "unified" | "split"): DecorationSet {
    const out: Range<Decoration>[] = [];
    const newCommentByLine = new Map<number, DiffComment>();
    const oldCommentByLine = new Map<number, string>();
    for (const c of list) {
      for (let ln = c.startLine; ln <= c.endLine; ln++) {
        if (c.side === "old") {
          if (!oldCommentByLine.has(ln)) oldCommentByLine.set(ln, c.id);
        } else if (!newCommentByLine.has(ln)) newCommentByLine.set(ln, c);
      }
    }

    const startLineNum = hunk.new_start || 1;
    // Only show interleaved del/pad blocks while the user hasn't shifted line
    // counts via editing, so widgets never land on the wrong line mid-edit.
    const stable = !hasEdited && doc.lines === prepared.newLines.length;
    const foldAt = new Map(folds.map((f) => [f.line, f.gap]));
    const block = (idx: number, at: number, side: -1 | 1) => {
      if (mode === "unified") {
        const dels = prepared.delBlocks.get(idx);
        if (dels?.length) {
          out.push(Decoration.widget({ widget: new DelBlockWidget(dels, oldCommentByLine), block: true, side }).range(at));
        }
      } else {
        const pads = prepared.splitRightPads.get(idx);
        if (pads && pads > 0) {
          out.push(Decoration.widget({ widget: new PadBlockWidget(pads), block: true, side }).range(at));
        }
      }
    };

    for (let idx = 0; idx < doc.lines; idx++) {
      const line = doc.line(idx + 1);
      const fileLine = startLineNum + idx;
      if (stable) block(idx, line.from, -1);

      const isAdd = initialAddIndices.has(idx);
      if (isAdd) out.push(Decoration.line({ class: "diff-line-add" }).range(line.from));
      const fold = stable ? (foldAt.get(fileLine) ?? null) : null;
      out.push(Decoration.widget({ widget: new LineLead(String(fileLine), isAdd, fold), side: -1 }).range(line.from));

      // A comment underlines the words it is about, as in docs and the chat.
      const c = newCommentByLine.get(fileLine);
      const span = c ? quotedSpan(line.text, c.quote.split("\n")[fileLine - c.startLine]) : null;
      if (c && span) {
        out.push(
          Decoration.mark({ class: "cm-comment", attributes: { "data-diff-comment": c.id } }).range(
            line.from + span[0],
            line.from + span[1],
          ),
        );
      }
    }

    // Trailing deletions / spacers after the final new-side line.
    if (stable && doc.lines > 0) block(prepared.newLines.length, doc.line(doc.lines).to, 1);

    return Decoration.set(out, true);
  }

  async function flush(): Promise<void> {
    clearTimeout(saveTimer);
    if (!view) return;
    const current = view.state.doc.toString();
    if (current === lastSavedDoc) return;
    if (saving) {
      queued = true;
      return;
    }
    saving = true;
    try {
      const replacement = current === "" && currentLineCount === 0 ? [] : current.split("\n");
      await onpatch(hunk.new_start, currentLineCount, replacement);
      currentLineCount = replacement.length;
      lastSavedDoc = current;
      dirty = false;
      ondirty?.(false);
    } finally {
      saving = false;
      if (queued) {
        queued = false;
        void flush();
      }
    }
  }

  function scheduleSave() {
    hasEdited = true;
    if (!dirty) {
      dirty = true;
      ondirty?.(true);
    }
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => void flush(), 400);
  }

  onMount(() => {
    if (!cmHost || prepared.newLines.length === 0) return;

    const initialDoc = prepared.newLines.map((l) => l.text).join("\n");
    lastSavedDoc = initialDoc;
    currentLineCount = prepared.newLines.length;
    initialAddIndices = new Set(
      prepared.newLines.map((l, idx) => (l.kind === "add" ? idx : -1)).filter((idx) => idx >= 0),
    );

    const theme = EditorView.theme({
      "&": {
        fontFamily: "var(--font-family)",
        fontSize: "var(--font)",
        lineHeight: "var(--lh)",
        color: "var(--fg)",
        backgroundColor: "transparent",
      },
      "&.cm-focused": { outline: "none" },
      ".cm-scroller": { fontFamily: "inherit", lineHeight: "inherit", overflowX: "auto" },
      ".cm-content": { padding: "0", caretColor: "var(--accent)" },
      ".cm-line": { padding: "0 1.2ch 0 0" },
      ".diff-line-add": {
        backgroundColor: "color-mix(in srgb, var(--ok) 12%, transparent)",
      },
      ".diff-line-add .diff-num, .diff-line-add .diff-sign": { color: "var(--ok)" },
      ".cm-selectionBackground, &.cm-focused .cm-selectionBackground": {
        backgroundColor: "color-mix(in srgb, var(--accent) 28%, transparent)",
      },
    });

    const state = EditorState.create({
      doc: initialDoc,
      extensions: [
        theme,
        history(),
        keymap.of([
          {
            key: "Mod-s",
            run: () => {
              void flush();
              return true;
            },
          },
          indentWithTab,
          ...defaultKeymap,
          ...historyKeymap,
        ]),
        readOnlyComp.of([EditorState.readOnly.of(!editable), EditorView.editable.of(editable)]),
        hljsCodeMirrorPlugin(lang),
        decoField,
        EditorView.updateListener.of((u) => {
          if (u.docChanged) {
            scheduleSave();
            if (hasEdited && u.view) {
              u.view.dispatch({ effects: decoEffect.of(buildDecos(u.view.state.doc, comments, layout)) });
            }
          }
          if (u.focusChanged) {
            if (u.view.hasFocus) {
              ondirty?.(true);
            } else {
              void flush().then(() => {
                ondirty?.(false);
                if (hasEdited) onblurred?.();
              });
            }
          }
        }),
      ],
    });

    view = new EditorView({ state, parent: cmHost });
    view.dispatch({ effects: decoEffect.of(buildDecos(view.state.doc, comments, layout)) });
  });

  $effect(() => {
    const can = editable;
    untrack(() => {
      if (!view) return;
      view.dispatch({
        effects: readOnlyComp.reconfigure([EditorState.readOnly.of(!can), EditorView.editable.of(can)]),
      });
    });
  });

  $effect(() => {
    const list = comments;
    const mode = layout;
    untrack(() => {
      if (!view) return;
      view.dispatch({ effects: decoEffect.of(buildDecos(view.state.doc, list, mode)) });
    });
  });

  onDestroy(() => {
    clearTimeout(saveTimer);
    if (dirty) void flush();
    view?.destroy();
    view = null;
  });
</script>

<div class="hunk">
  {#if hidden > 0}
    <button class="hunk-head" title="Show these lines" onclick={() => onexpand?.()}>
      <span class="dots">⋯</span>
      <span>{hidden} unchanged {hidden === 1 ? "line" : "lines"}</span>
    </button>
  {/if}

  {#if layout === "split"}
    <div class="split">
      <div class="split-left" data-diff-side="old">
        {#each prepared.splitOldRows as row, idx (idx)}
          {#if row.kind === "pad"}
            <div class="split-pad-row">&nbsp;</div>
          {:else}
            {@const cid = oldLineCommentId(row.oldLine, comments)}
            <div
              class="split-old-row"
              class:del={row.kind === "del"}
              data-line={row.oldLine}
              data-diff-comment={cid ?? undefined}
            >
              <span class="diff-num">{row.oldLine || ""}</span>
              <span class="diff-sign">{row.kind === "del" ? "−" : ""}</span>
              <!-- eslint-disable-next-line svelte/no-at-html-tags -->
              <span class="old-code" class:cm-comment={!!cid}>{@html row.html || "&nbsp;"}</span>
            </div>
          {/if}
        {/each}
      </div>
      <div class="split-right" data-diff-side="new" data-start-line={hunk.new_start || 1}>
        {#if prepared.newLines.length > 0}
          <div class="cm-host" bind:this={cmHost}></div>
        {:else}
          {#each prepared.splitOldRows as _, idx (idx)}
            <div class="split-pad-row">&nbsp;</div>
          {/each}
        {/if}
      </div>
    </div>
  {:else if prepared.newLines.length === 0}
    <!-- Pure deletion hunk: render all removed lines directly. -->
    <div class="diff-del-block" data-diff-side="old">
      {#each prepared.delBlocks.get(0) ?? [] as entry, idx (idx)}
        {@const cid = oldLineCommentId(entry.oldLine, comments)}
        <div class="diff-del-row" data-line={entry.oldLine} data-diff-comment={cid ?? undefined}>
          <span class="diff-num">{entry.oldLine || ""}</span>
          <span class="diff-sign">−</span>
          <!-- eslint-disable-next-line svelte/no-at-html-tags -->
          <span class="diff-del-code" class:cm-comment={!!cid}>{@html entry.html || "&nbsp;"}</span>
        </div>
      {/each}
    </div>
  {:else}
    <div class="unified" data-diff-side="new" data-start-line={hunk.new_start || 1}>
      <div class="cm-host" bind:this={cmHost}></div>
    </div>
  {/if}
</div>

<style>
  .hunk {
    border-top: 1px solid var(--line);
  }
  .hunk:first-child {
    border-top: 0;
  }
  .hunk-head {
    display: block;
    width: 100%;
    box-sizing: border-box;
    text-align: left;
    padding: 0.25em 1.2ch;
    color: var(--faint);
    background: color-mix(in srgb, var(--panel) 55%, transparent);
    border-bottom: 1px solid var(--line);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    user-select: none;
    -webkit-user-select: none;
  }
  .hunk-head:hover {
    color: var(--fg);
  }
  .dots {
    margin-right: 1ch;
  }
  .unified,
  .cm-host {
    width: 100%;
    min-width: 0;
  }
  /* Every row, whatever its kind, starts with the same two columns: its
     line number, then its sign. Neither is picked up by a selection. */
  :global(.diff-lead) {
    display: inline-flex;
    user-select: none;
    -webkit-user-select: none;
  }
  :global(.diff-num) {
    display: inline-block;
    flex-shrink: 0;
    width: 5ch;
    text-align: right;
    color: var(--faint);
    user-select: none;
    -webkit-user-select: none;
  }
  :global(.diff-fold) {
    color: var(--faint);
    cursor: pointer;
  }
  :global(.diff-fold:hover) {
    color: var(--bright);
  }
  :global(.diff-sign) {
    display: inline-block;
    flex-shrink: 0;
    width: 3ch;
    text-align: center;
    color: var(--faint);
    user-select: none;
    -webkit-user-select: none;
  }
  /* Removed lines rendered inside CodeMirror widgets or pure-deletion hunks. */
  :global(.diff-del-block) {
    width: 100%;
    background: color-mix(in srgb, var(--bad) 11%, transparent);
    user-select: text;
    -webkit-user-select: text;
  }
  :global(.diff-del-row) {
    display: flex;
    align-items: baseline;
    line-height: var(--lh);
    white-space: pre;
  }
  :global(.diff-del-row .diff-num),
  :global(.diff-del-row .diff-sign) {
    color: var(--bad);
  }
  :global(.diff-del-code) {
    padding-right: 1.2ch;
  }
  /* Split layout */
  .split {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
  }
  .split-left {
    min-width: 0;
    overflow-x: auto;
    border-right: 1px solid var(--line);
  }
  .split-right {
    min-width: 0;
    overflow-x: auto;
  }
  .split-old-row {
    display: flex;
    align-items: baseline;
    line-height: var(--lh);
    white-space: pre;
  }
  .split-old-row.del {
    background: color-mix(in srgb, var(--bad) 11%, transparent);
  }
  .split-old-row.del :global(.diff-num),
  .split-old-row.del :global(.diff-sign) {
    color: var(--bad);
  }
  .old-code {
    padding-right: 1.2ch;
  }
  :global(.split-pad-block) {
    width: 100%;
  }
  :global(.split-pad-row) {
    line-height: var(--lh);
    background: color-mix(in srgb, var(--panel) 35%, transparent);
    user-select: none;
    -webkit-user-select: none;
  }
</style>
