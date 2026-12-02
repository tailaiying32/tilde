<script lang="ts">
  // Full-file CodeMirror 6 editor used when the user clicks "edit file" on a
  // file in the Changes view. Supports syntax colouring, diff gutter markers,
  // auto-save when the agent is idle, read-only lock when busy, and drag-select
  // comments via DiffCommentsController.
  import { onDestroy, onMount, untrack } from "svelte";
  import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
  import { Compartment, EditorState, RangeSetBuilder, StateEffect, StateField } from "@codemirror/state";
  import { Decoration, EditorView, gutter, GutterMarker, keymap, lineNumbers, type DecorationSet } from "@codemirror/view";
  import { editorSearcher, findExtension } from "../chat/findMarks";
  import type { Searcher } from "../find";
  import { hljsCodeMirrorPlugin, languageForPath } from "../highlight";
  import type { DiffComment } from "../chat/comments";
  import type { LineMark } from "../ipc";

  let {
    path,
    text,
    changedLines = [],
    comments = [],
    editable = true,
    onsave,
    ondirty,
  }: {
    path: string;
    text: string;
    changedLines?: LineMark[];
    comments?: DiffComment[];
    editable?: boolean;
    onsave: (nextText: string) => Promise<void>;
    ondirty?: (dirty: boolean) => void;
  } = $props();

  let host = $state<HTMLElement>();
  let view: EditorView | null = null;
  const readOnlyComp = new Compartment();
  const commentDecoEffect = StateEffect.define<DecorationSet>();
  const commentDecoField = StateField.define<DecorationSet>({
    create: () => Decoration.none,
    update(val, tr) {
      for (const e of tr.effects) {
        if (e.is(commentDecoEffect)) return e.value;
      }
      return tr.docChanged ? val.map(tr.changes) : val;
    },
    provide: (f) => EditorView.decorations.from(f),
  });

  let saveTimer: ReturnType<typeof setTimeout> | undefined;
  let dirty = false;
  let lastSaved = "";
  let saving = false;
  let queued = false;

  class DiffGutterMark extends GutterMarker {
    kind: "add" | "mod";
    constructor(kind: "add" | "mod") {
      super();
      this.kind = kind;
    }
    toDOM() {
      const span = document.createElement("span");
      span.className = `diff-gutter-mark ${this.kind}`;
      span.textContent = this.kind === "add" ? "+" : "~";
      return span;
    }
  }

  function buildCommentDecos(doc: EditorState["doc"], list: DiffComment[]): DecorationSet {
    const builder = new RangeSetBuilder<Decoration>();
    const byLine = new Map<number, string>();
    for (const c of list) {
      if (c.side !== "new") continue;
      for (let ln = c.startLine; ln <= c.endLine; ln++) {
        if (!byLine.has(ln)) byLine.set(ln, c.id);
      }
    }
    const sorted = [...byLine.entries()].sort((a, b) => a[0] - b[0]);
    for (const [ln, id] of sorted) {
      if (ln < 1 || ln > doc.lines) continue;
      // Underlined, as comments are everywhere else: the line's text, without its indent.
      const line = doc.line(ln);
      const from = line.from + (line.text.length - line.text.trimStart().length);
      const to = line.from + line.text.trimEnd().length;
      if (to <= from) continue;
      builder.add(from, to, Decoration.mark({ class: "cm-comment", attributes: { "data-diff-comment": id } }));
    }
    return builder.finish();
  }

  export function searcher(): Searcher | null {
    return view ? editorSearcher(view) : null;
  }

  export async function flush(): Promise<void> {
    clearTimeout(saveTimer);
    if (!view) return;
    const current = view.state.doc.toString();
    if (current === lastSaved) {
      if (dirty) {
        dirty = false;
        ondirty?.(false);
      }
      return;
    }
    if (saving) {
      queued = true;
      return;
    }
    saving = true;
    try {
      await onsave(current);
      lastSaved = current;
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
    if (!dirty) {
      dirty = true;
      ondirty?.(true);
    }
    clearTimeout(saveTimer);
    saveTimer = setTimeout(() => void flush(), 400);
  }

  onMount(() => {
    if (!host) return;
    lastSaved = text;
    const markByLine = new Map<number, "add" | "mod">();
    for (const m of changedLines) markByLine.set(m.line, m.kind);

    const diffGutter = gutter({
      class: "cm-diff-gutter",
      lineMarker(v, line) {
        const ln = v.state.doc.lineAt(line.from).number;
        const k = markByLine.get(ln);
        return k ? new DiffGutterMark(k) : null;
      },
    });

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
      ".cm-content": { padding: "calc(var(--gap) * 0.4) 0", caretColor: "var(--accent)" },
      ".cm-line": { padding: "0 1.2ch" },
      // Solid, so code scrolled sideways passes under the line numbers.
      ".cm-gutters": {
        backgroundColor: "var(--bg)",
        color: "var(--faint)",
        border: "none",
        userSelect: "none",
      },
      ".cm-lineNumbers .cm-gutterElement": { padding: "0 1ch 0 1.2ch", minWidth: "4ch" },
      ".cm-diff-gutter": { width: "1.6ch", textAlign: "center" },
      ".cm-activeLine": { backgroundColor: "color-mix(in srgb, var(--panel) 50%, transparent)" },
      ".cm-activeLineGutter": { backgroundColor: "transparent", color: "var(--dim)" },
      ".cm-selectionBackground, &.cm-focused .cm-selectionBackground": {
        backgroundColor: "color-mix(in srgb, var(--accent) 28%, transparent)",
      },
      ".diff-gutter-mark.add": { color: "var(--ok)" },
      ".diff-gutter-mark.mod": { color: "var(--accent)" },
    });

    const state = EditorState.create({
      doc: text,
      extensions: [
        theme,
        lineNumbers(),
        diffGutter,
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
        hljsCodeMirrorPlugin(languageForPath(path)),
        findExtension,
        commentDecoField,
        EditorView.updateListener.of((u) => {
          if (u.docChanged) scheduleSave();
          if (u.focusChanged && !u.view.hasFocus) void flush();
        }),
      ],
    });

    view = new EditorView({ state, parent: host });
    view.dispatch({ effects: commentDecoEffect.of(buildCommentDecos(view.state.doc, comments)) });
  });

  // React to editable state changes (e.g. agent starts/finishes a turn).
  $effect(() => {
    const can = editable;
    untrack(() => {
      if (!view) return;
      view.dispatch({
        effects: readOnlyComp.reconfigure([EditorState.readOnly.of(!can), EditorView.editable.of(can)]),
      });
    });
  });

  // React to pending comments on this file.
  $effect(() => {
    const list = comments;
    untrack(() => {
      if (!view) return;
      view.dispatch({ effects: commentDecoEffect.of(buildCommentDecos(view.state.doc, list)) });
    });
  });

  onDestroy(() => {
    clearTimeout(saveTimer);
    if (dirty) void flush();
    view?.destroy();
    view = null;
  });
</script>

<div class="code-editor" data-diff-side="new" data-start-line="1" bind:this={host}></div>

<style>
  .code-editor {
    width: 100%;
    min-width: 0;
  }
</style>
