<script lang="ts">
  // One changed file: its header, its diff hunks (for reading only), and an
  // "edit file" switch into a full-file editor, the one place to type. Among
  // other files the header is a plain row that scrolls away; as the only file
  // on show (`single`) it stays at the top of the pane.
  import type { Snippet } from "svelte";
  import { diffReadFile, diffWriteFile, type DiffFile, type DiffScope, type RepoFile } from "../ipc";
  import type { DiffComment } from "../chat/comments";
  import type { Chat } from "../state/chat.svelte";
  import CodeEditor from "./CodeEditor.svelte";
  import DiffHunkView from "./DiffHunkView.svelte";
  import type { Searcher } from "../find";
  import { sectionsOf } from "./gaps";

  let {
    chat,
    file,
    scope,
    layout = "unified",
    editable = false,
    comments = [],
    single = false,
    whole = null,
    openGaps,
    activeChange = null,
    controls,
    titled = false,
    onopengap,
    onclosegap,
    onneedwhole,
    onexpandlarge,
    ondirty,
    onchanged,
  }: {
    chat: Chat;
    file: DiffFile;
    scope: DiffScope;
    layout?: "unified" | "split";
    editable?: boolean;
    comments?: DiffComment[];
    single?: boolean;
    /** The file's diff with every line in it, once a gap between changes was opened. */
    whole?: DiffFile | null;
    openGaps: ReadonlySet<number>;
    /** The change the view's stepper is on, if it is in this file. */
    activeChange?: string | null;
    onopengap: (path: string, gap: number) => Promise<void>;
    onclosegap: (path: string, gap: number) => void;
    /** Loads the file's whole diff, for gaps that start open. */
    onneedwhole?: (path: string) => Promise<void>;
    /** Its header reads as the code's own title bar, under a row of the view's. */
    titled?: boolean;
    /** The view's own switches, drawn in this header when it is the top row. */
    controls?: Snippet;
    onexpandlarge: (path: string) => Promise<void>;
    ondirty: (path: string, dirty: boolean) => void;
    onchanged: () => void;
  } = $props();

  const canEdit = $derived(editable && !chat.busy && !file.binary && file.status !== "deleted");

  // Folded to its header, among other files, to get a long one out of the
  // way. The chat remembers which, so they stay folded on coming back.
  const shut = $derived(!single && chat.diffFolded.has(file.path));
  // A file that is all new or all gone has nothing left out.
  const hasGaps = $derived(file.status !== "added" && file.status !== "deleted");
  const shown = $derived(sectionsOf(file, hasGaps ? whole : null, openGaps));
  async function openGap(gap: number) {
    error = "";
    try {
      await onopengap(file.path, gap);
    } catch (e) {
      error = String(e);
    }
  }

  let fullMode = $state(false);
  let fullFile = $state<RepoFile | null>(null);
  let loadingFull = $state(false);
  let loadingLarge = $state(false);
  let error = $state("");
  let mtimeMs = $state<number | null>(null);
  let fullEditor = $state<CodeEditor>();
  let deferredSentinel = $state<HTMLElement>();
  let card = $state<HTMLElement>();

  /** Find in the full-file editor while it is open; the view searches the page otherwise. */
  export function searcher(): Searcher | null {
    return fullMode ? (fullEditor?.searcher() ?? null) : null;
  }

  // Gaps that start open (auto-collapse off, or opened before) need the whole
  // file's diff. Fetch it once the card comes near the screen, so a long
  // stack of files doesn't load every one up front.
  // Until it arrives the lines are held back: drawn now, the gaps would show
  // shut and then spring open. A fetch that brought nothing is not asked for
  // again until the file's diff changes.
  let triedWhole = $state<DiffFile | null>(null);
  const needsWhole = $derived(
    hasGaps &&
      !shut &&
      !fullMode &&
      !whole &&
      openGaps.size > 0 &&
      file.hunks.length > 0 &&
      !!onneedwhole &&
      triedWhole !== file,
  );
  $effect(() => {
    const el = card;
    if (!el || !needsWhole) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (!entries.some((e) => e.isIntersecting)) return;
        observer.disconnect();
        const asked = file;
        onneedwhole?.(file.path)
          .catch((e) => (error = String(e)))
          .finally(() => (triedWhole = asked));
      },
      { rootMargin: "600px 0px" },
    );
    observer.observe(el);
    return () => observer.disconnect();
  });

  $effect(() => {
    mtimeMs = file.file_mtime_ms;
  });

  // Stacked view: load deferred files automatically as they scroll near the viewport.
  $effect(() => {
    const el = deferredSentinel;
    if (!el || single || shut || !file.deferred || file.hunks.length > 0) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (!entries.some((e) => e.isIntersecting)) return;
        observer.disconnect();
        if (!loadingLarge) void handleExpandLarge();
      },
      { rootMargin: "400px 0px" },
    );
    observer.observe(el);
    return () => observer.disconnect();
  });

  async function toggleFull() {
    error = "";
    if (fullMode) {
      await fullEditor?.flush();
      fullMode = false;
      fullFile = null;
      ondirty(file.path, false);
      onchanged();
      return;
    }
    loadingFull = true;
    try {
      const loaded = await diffReadFile(chat.sessionId, file.path, scope);
      fullFile = loaded;
      mtimeMs = loaded.mtime_ms;
      fullMode = true;
    } catch (e) {
      error = String(e);
    } finally {
      loadingFull = false;
    }
  }

  async function handleExpandLarge() {
    error = "";
    loadingLarge = true;
    try {
      await onexpandlarge(file.path);
    } catch (e) {
      error = String(e);
    } finally {
      loadingLarge = false;
    }
  }

  async function handleWriteFull(nextText: string) {
    error = "";
    try {
      const next = await diffWriteFile(chat.sessionId, file.path, nextText, mtimeMs);
      mtimeMs = next;
    } catch (e) {
      error = String(e);
      throw e;
    }
  }

  /** The same letters as the file list. */
  function badge(status: DiffFile["status"]): string {
    if (status === "added") return "A";
    if (status === "deleted") return "D";
    if (status === "renamed") return "R";
    return "M";
  }
</script>

{#snippet name()}
  <span class="badge {file.status}" title={file.status}>{badge(file.status)}</span>
  {#if file.old_path}
    <span class="old-path">{file.old_path}</span>
    <span class="arrow">→</span>
  {/if}
  <span class="cur-path">{file.path}</span>
{/snippet}

<section bind:this={card} class="file-card" class:single class:titled class:shut data-diff-file={file.path}>
  <header class="file-head">
    {#if single}
      <span class="file-path" title={file.old_path ? `${file.old_path} → ${file.path}` : file.path}>
        {@render name()}
      </span>
    {:else}
      <button
        class="file-path fold"
        title={shut ? "Show this file" : "Hide this file"}
        aria-expanded={!shut}
        onclick={() => chat.toggleDiffFold(file.path)}
      >
        <span class="caret">{shut ? "▸" : "▾"}</span>
        {@render name()}
      </button>
    {/if}
    {@render controls?.()}
    {#if (canEdit || fullMode) && !shut}
      <button class="edit-btn" disabled={loadingFull} onclick={toggleFull}>
        {loadingFull ? "loading…" : fullMode ? "back to diff" : "edit file"}
      </button>
    {/if}
  </header>

  {#if error}
    <div class="file-err">{error}</div>
  {/if}

  {#if shut}
    <!-- Folded: the header is all there is. -->
  {:else if fullMode && fullFile}
    <CodeEditor
      bind:this={fullEditor}
      path={file.path}
      text={fullFile.text}
      changedLines={fullFile.changed_lines}
      {comments}
      editable={canEdit}
      onsave={handleWriteFull}
      ondirty={(d) => ondirty(file.path, d)}
    />
  {:else if file.binary}
    <div class="placeholder">Binary file changed</div>
  {:else if file.large && file.hunks.length === 0}
    <div class="placeholder">
      <span>Large diff ({file.added + file.removed} changed lines)</span>
      <button class="expand-btn" disabled={loadingLarge} onclick={handleExpandLarge}>
        {loadingLarge ? "loading…" : "load diff"}
      </button>
    </div>
  {:else if file.deferred && file.hunks.length === 0}
    <div class="placeholder" bind:this={deferredSentinel}>
      <span>{loadingLarge ? "Loading diff…" : `${file.added + file.removed} changed lines`}</span>
      {#if !loadingLarge}
        <button class="expand-btn" onclick={handleExpandLarge}>load diff</button>
      {/if}
    </div>
  {:else if file.hunks.length === 0}
    <div class="placeholder">{file.status === "renamed" ? "File renamed without content changes" : "Empty file"}</div>
  {:else if needsWhole}
    <!-- Waiting for the lines of its open gaps. -->
    <div class="hunks waiting"></div>
  {:else}
    <div class="hunks">
      {#each shown.sections as section, idx (`${section.folds.length}:${section.gap}:${section.hunk.old_start}:${section.hunk.new_start}:${section.hunk.lines.length}:${idx}:${layout}`)}
        <DiffHunkView
          path={file.path}
          hunk={section.hunk}
          hidden={hasGaps ? section.hidden : 0}
          folds={section.folds}
          onfold={(gap) => onclosegap(file.path, gap)}
          onexpand={() => void openGap(section.gap)}
          {layout}
          {comments}
          activeChangeId={activeChange}
        />
      {/each}
      {#if hasGaps && shown.tailHidden !== 0}
        <button class="gap" onclick={() => void openGap(shown.tailGap)}>
          <span class="dots">⋯</span>
          {#if shown.tailHidden === null}
            more
          {:else}
            {shown.tailHidden} unchanged {shown.tailHidden === 1 ? "line" : "lines"}
          {/if}
        </button>
      {/if}
    </div>
  {/if}
</section>

<style>
  .file-card {
    border: 1px solid var(--line);
    margin-bottom: var(--gap);
    background: var(--bg);
  }
  .file-card:last-child {
    margin-bottom: 0;
  }
  .file-card.single {
    border: 0;
    margin: 0;
  }
  /* The only file on show: its header stays put and its code takes the
     whole pane, with no box around it. */
  .file-card.single .file-head {
    position: sticky;
    top: 0;
    z-index: 3;
    gap: 2ch;
    /* The pane always keeps 10px for its scroll bar; it comes out of the
       right padding, so the buttons end where the row above's do. */
    padding: calc(var(--gap) * 0.5) calc(var(--pane-x) - 10px) calc(var(--gap) * 0.5) var(--pane-x);
    background: var(--bg);
  }
  .file-card.single.titled .file-head {
    background: var(--panel);
  }
  .file-card.shut .file-head {
    border-bottom: 0;
  }
  .fold {
    display: flex;
    align-items: baseline;
    text-align: left;
  }
  .fold:hover .cur-path {
    text-decoration: underline;
    text-underline-offset: 0.2em;
  }
  .caret {
    flex-shrink: 0;
    width: 2ch;
    color: var(--faint);
  }
  .fold .cur-path,
  .fold .old-path {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .file-head {
    display: flex;
    align-items: baseline;
    gap: 1.2ch;
    padding: calc(var(--gap) * 0.4) 1.2ch;
    background: var(--panel);
    border-bottom: 1px solid var(--line);
    user-select: none;
    -webkit-user-select: none;
  }
  .file-path {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--bright);
  }
  .old-path {
    color: var(--dim);
  }
  .arrow {
    color: var(--faint);
    margin: 0 0.5ch;
  }
  .badge {
    flex-shrink: 0;
    width: 2ch;
    color: var(--accent);
  }
  .badge.added {
    color: var(--ok);
  }
  .badge.deleted {
    color: var(--bad);
  }
  .badge.renamed {
    color: var(--blue);
  }
  /* Unchanged lines left out after the last change; click to show them. */
  .gap {
    display: block;
    width: 100%;
    box-sizing: border-box;
    padding: 0.25em 1.2ch;
    text-align: left;
    color: var(--faint);
    background: color-mix(in srgb, var(--panel) 55%, transparent);
    border-top: 1px solid var(--line);
  }
  .gap:hover {
    color: var(--fg);
  }
  .dots {
    margin-right: 1ch;
  }
  /* With no box, what stands in for the code lines up with the header. */
  .file-card.single .placeholder,
  .file-card.single .file-err {
    padding-left: var(--pane-x);
    padding-right: calc(var(--pane-x) - 10px);
  }
  /* As wide as its longest label ("back to diff"), so switching doesn't
     move the switches beside it. */
  .edit-btn {
    color: var(--dim);
    flex-shrink: 0;
    min-width: 12ch;
    text-align: right;
    text-decoration: underline;
    text-underline-offset: 0.2em;
  }
  .edit-btn:hover:not(:disabled) {
    color: var(--bright);
  }
  .file-err {
    padding: calc(var(--gap) * 0.4) 1.2ch;
    color: var(--bad);
    border-bottom: 1px solid var(--line);
    background: color-mix(in srgb, var(--bad) 8%, transparent);
  }
  .placeholder {
    padding: 0.9em 1.2ch;
    color: var(--dim);
    display: flex;
    align-items: baseline;
    gap: 1.5ch;
  }
  .expand-btn {
    color: var(--accent);
  }
  .expand-btn:hover:not(:disabled) {
    color: var(--bright);
  }
</style>
