<script module lang="ts">
  type EditorModules = [
    typeof import("./liveMarkdown"),
    typeof import("./commentMarks"),
    typeof import("./findMarks"),
  ];
  /** Cached after first load so switching or moving docs mounts CodeMirror synchronously with no flash. */
  let cached: EditorModules | null = null;
</script>

<script lang="ts">
  // Markdown written in place, shown formatted as you type (see liveMarkdown.ts).
  // The editor loads the first time one is shown; until then, the text shows
  // formatted as usual.
  import { onDestroy, onMount } from "svelte";
  import type { EditorView } from "@codemirror/view";
  import Markdown from "./Markdown.svelte";
  import { releaseDocImages, stageImages, stagedImage } from "./docImages";
  import type { DocTab } from "../state/chat.svelte";
  import { sameComments, type DocComment } from "./comments";
  import type { Searcher } from "../find";

  let {
    text,
    onchange,
    ondone,
    onfirstlineleft,
    onautofocused,
    placeholder = "",
    autofocus = false,
    comments,
    oncomments,
    base,
    doc,
    onpasteerror,
  }: {
    text: string;
    /** Every edit's text. */
    onchange: (text: string) => void;
    /** The editor lost focus (clicked away, or Escape). */
    ondone?: () => void;
    /** The cursor left the first line with text (a doc's title) for another line. */
    onfirstlineleft?: () => void;
    placeholder?: string;
    /** Put the cursor in it, at its end: for a doc just started. */
    autofocus?: boolean;
    /** The cursor was put in it, as `autofocus` asked. */
    onautofocused?: () => void;
    /** Comments on the text (a doc or a waiting plan); leave out for none. */
    comments?: DocComment[];
    /** The editor's list after each add, edit, removal or move. */
    oncomments?: (list: DocComment[]) => void;
    /** The folder relative image paths start from; leave out to draw none of them. */
    base?: () => string;
    /** A file-backed doc can keep pasted image files alongside its Markdown. */
    doc?: DocTab;
    onpasteerror?: (message: string) => void;
  } = $props();

  let marks: typeof import("./commentMarks") | undefined;
  let finding: typeof import("./findMarks") | undefined;

  let host = $state<HTMLElement>();
  let view = $state<EditorView>();
  let gone = false;
  /** A change from outside is being put in: not an edit to report back. */
  let taking = false;

  function mountEditor([live, commentMarks, findMarks]: EditorModules) {
    if (gone || !host) return;
    marks = commentMarks;
    finding = findMarks;
    view = live.createLiveMarkdown(host, {
      text,
      placeholder,
      onchange: (t) => taking || onchange(t),
      onblur: () => ondone?.(),
      onfirstlineleft: () => onfirstlineleft?.(),
      comments: comments ? $state.snapshot(comments) : undefined,
      oncomments,
      base,
      pasteImages: doc ? (files) => {
        try {
          return stageImages(doc!, files);
        } catch (e) {
          onpasteerror?.(e instanceof Error ? e.message : String(e));
          return [];
        }
      } : undefined,
      pendingImage: doc ? (src) => stagedImage(doc!, src) : undefined,
    });
  }

  // Asked to take the keys (now, or once the editor is made): the cursor
  // goes to the end. A moment later, since a tab that was just swapped in
  // isn't laid out yet and can't take them.
  $effect(() => {
    const made = view;
    if (!autofocus || !made) return;
    made.dispatch({ selection: { anchor: made.state.doc.length } });
    setTimeout(() => {
      if (gone) return;
      made.focus();
      onautofocused?.();
    });
  });

  onMount(() => {
    if (cached) {
      mountEditor(cached);
      return;
    }
    void Promise.all([
      import("./liveMarkdown"),
      import("./commentMarks"),
      import("./findMarks"),
    ]).then((mods) => {
      cached = mods;
      mountEditor(mods);
    });
  });

  // Text changed from outside (a new plan arrived, the agent wrote the doc):
  // take it, even while the user is writing here. Only the changed middle is
  // replaced, so the cursor stays where it was in the text around it. Not
  // reported as an edit: saving it back could undo a later write by Claude.
  $effect(() => {
    const next = text;
    if (!view) return;
    const now = view.state.doc.toString();
    if (next === now) return;
    let from = 0;
    while (from < now.length && from < next.length && now[from] === next[from]) from++;
    let end = 0;
    while (end < now.length - from && end < next.length - from && now[now.length - 1 - end] === next[next.length - 1 - end]) end++;
    taking = true;
    try {
      view.dispatch({ changes: { from, to: now.length - end, insert: next.slice(from, next.length - end) } });
    } finally {
      taking = false;
    }
  });

  // Comments changed from outside (sent, or moved with a saved doc): the
  // editor takes the list. Its own changes come back equal and stop here.
  $effect(() => {
    const next = comments ? $state.snapshot(comments) : undefined;
    if (!view || !marks || !next) return;
    if (sameComments(view.state.field(marks.commentField), next)) return;
    view.dispatch({ effects: marks.replaceComments.of(next) });
  });

  /** Shows a comment: the cursor goes into its text, scrolled into view. */
  export function focusComment(id: string): void {
    if (view && marks) marks.focusComment(view, id);
  }

  /** Puts the cursor at the end of the text: for a click on the empty space under it. */
  export function focusEnd(): void {
    if (!view) return;
    view.dispatch({ selection: { anchor: view.state.doc.length } });
    view.focus();
  }

  /** Find (Cmd+F) in the text; null until the editor has loaded. */
  export function searcher(): Searcher | null {
    return view && finding ? finding.editorSearcher(view) : null;
  }

  onDestroy(() => {
    gone = true;
    view?.destroy();
    if (doc) releaseDocImages(doc);
  });
</script>

{#if !view}
  <Markdown {text} />
{/if}
<div class="live" class:loading={!view} bind:this={host}></div>

<style>
  .loading {
    display: none;
  }
</style>
