<script lang="ts">
  // The Changes view. Beside the chat it has a fixed row (totals, the file
  // list) over the code; full screen adds a file tree on the left and a
  // unified/split switch. Either size shows every file in one scroll or one
  // file at a time (see viewPrefs). The file on show is kept across sizes.
  // Editing works while the agent is idle; drag-select comments go out with
  // the next message.
  import { onMount, tick, untrack } from "svelte";
  import CommentDock from "../chat/CommentDock.svelte";
  import { diffInOrder } from "../chat/comments";
  import FindBar from "../FindBar.svelte";
  import { domSearcher, type Searcher } from "../find";
  import { gitDiff, type DiffFile, type DiffResult, type DiffScope } from "../ipc";
  import type { DiffComment } from "../chat/comments";
  import type { Chat } from "../state/chat.svelte";
  import { DiffCommentsController } from "./diffComments";
  import DiffFileCard from "./DiffFileCard.svelte";
  import DiffFileTree from "./DiffFileTree.svelte";
  import { changeIds } from "./gaps";
  import { diffView } from "./viewPrefs.svelte";

  let { chat }: { chat: Chat } = $props();

  let result = $state<DiffResult | null>(null);
  let notGit = $state(false);
  let loading = $state(false);
  let error = $state("");
  let stale = $state(false);

  // Track files with active focus or unsaved typing so auto-refresh doesn't
  // recreate editors mid-keystroke.
  const dirtyFiles = new Set<string>();

  let root = $state<HTMLElement>();
  let scroller = $state<HTMLElement>();
  let commentsCtrl: DiffCommentsController | null = null;

  /** Builds the backend DiffScope from the chat's selected scope & turn. */
  const currentScope = $derived.by((): DiffScope | null => {
    if (chat.diffScope === "uncommitted") return { kind: "uncommitted" };
    if (chat.diffScope === "branch") return { kind: "branch" };
    const turns = chat.turnChanges;
    const picked = turns.find((t) => t.turn === chat.diffTurn) ?? turns.at(-1);
    if (!picked) return { kind: "uncommitted" };
    return { kind: "turn", before_tree: picked.beforeTree, after_tree: picked.afterTree };
  });

  const effectiveLayout = $derived<"unified" | "split">(chat.panelWide ? chat.diffLayout : "unified");

  // Comments are about the code as it is now, so only the uncommitted view
  // takes them and shows them: against the branch or one prompt's changes,
  // the same lines sit elsewhere.
  const commenting = $derived(chat.diffScope === "uncommitted");
  // The same goes for typing: the uncommitted view is the working copy, the
  // other two are for reading.
  const editableView = $derived(commenting && !!result?.editable);
  const NO_COMMENTS: DiffComment[] = [];
  const NO_COUNTS = new Map<string, number>();

  // Beside the chat the file list is a menu. A click outside it, or Escape,
  // closes it.
  let pickerOpen = $state(false);
  let summaryBar = $state<HTMLElement>();
  $effect(() => {
    if (!pickerOpen) return;
    const away = (e: PointerEvent) => {
      if (!summaryBar?.contains(e.target as Node)) pickerOpen = false;
    };
    const escape = (e: KeyboardEvent) => {
      if (e.key === "Escape") pickerOpen = false;
    };
    window.addEventListener("pointerdown", away, true);
    window.addEventListener("keydown", escape);
    return () => {
      window.removeEventListener("pointerdown", away, true);
      window.removeEventListener("keydown", escape);
    };
  });

  /** One file on show, not every file in one scroll. */
  const single = $derived((chat.panelWide ? diffView.wide : diffView.narrow) === "single");
  const activeIndex = $derived(result ? result.files.findIndex((f) => f.path === chat.diffActiveFile) : -1);
  const shownFiles = $derived(
    !result ? [] : single ? result.files.filter((f) => f.path === chat.diffActiveFile) : result.files,
  );

  const commentsByFile = $derived.by(() => {
    const map = new Map<string, DiffComment[]>();
    for (const c of chat.diffComments) {
      const list = map.get(c.path);
      if (list) list.push(c);
      else map.set(c.path, [c]);
    }
    return map;
  });

  const commentCounts = $derived.by(() => {
    const map = new Map<string, number>();
    for (const [path, list] of commentsByFile) map.set(path, list.length);
    return map;
  });

  let reqSeq = 0;

  function sameDiffResult(a: DiffResult | null, b: DiffResult): boolean {
    if (!a) return false;
    if (
      a.scope !== b.scope ||
      a.base_label !== b.base_label ||
      a.editable !== b.editable ||
      a.total_added !== b.total_added ||
      a.total_removed !== b.total_removed ||
      a.files.length !== b.files.length
    ) {
      return false;
    }
    for (let i = 0; i < a.files.length; i++) {
      if (!sameFile(a.files[i], b.files[i])) return false;
    }
    return true;
  }

  function sameFile(fa: DiffFile, fb: DiffFile): boolean {
    if (
      fa.path !== fb.path ||
      fa.old_path !== fb.old_path ||
      fa.status !== fb.status ||
      fa.binary !== fb.binary ||
      fa.large !== fb.large ||
      !!fa.deferred !== !!fb.deferred ||
      fa.added !== fb.added ||
      fa.removed !== fb.removed ||
      fa.file_mtime_ms !== fb.file_mtime_ms ||
      fa.hunks.length !== fb.hunks.length
    ) {
      return false;
    }
    for (let h = 0; h < fa.hunks.length; h++) {
      const ha = fa.hunks[h];
      const hb = fb.hunks[h];
      if (ha.header !== hb.header || ha.lines.length !== hb.lines.length) return false;
      for (let l = 0; l < ha.lines.length; l++) {
        if (ha.lines[l].kind !== hb.lines[l].kind || ha.lines[l].text !== hb.lines[l].text) return false;
      }
    }
    return true;
  }

  async function load(force = false): Promise<void> {
    if (!force && dirtyFiles.size > 0) {
      stale = true;
      return;
    }
    const scope = currentScope;
    if (!scope) return;
    const mine = ++reqSeq;
    loading = result === null;
    error = "";
    stale = false;

    try {
      let data = await gitDiff(chat.sessionId, scope);
      if (mine !== reqSeq) return;

      // On first open before the user manually picked a scope: if uncommitted
      // is clean, automatically show the branch diff so there's useful context.
      if (data && data.files.length === 0 && !chat.diffScopePicked && chat.diffScope === "uncommitted") {
        const branchData = await gitDiff(chat.sessionId, { kind: "branch" });
        if (mine !== reqSeq) return;
        if (branchData && branchData.files.length > 0) {
          chat.diffScope = "branch";
          data = branchData;
        }
      }

      if (data) {
        const files = [...data.files];
        for (let i = 0; i < files.length; i++) {
          const path = files[i].path;
          if ((files[i].large || files[i].deferred) && loadedLarge.has(path)) {
            files[i] = (await oneFile(scope, path, false)) ?? files[i];
            if (mine !== reqSeq) return;
          }
        }
        data = { ...data, files };
        // A whole diff still holds while its file's diff is the same. One
        // that no longer does, and the first file on show, are fetched here,
        // so they come up with their gaps already open; the rest are fetched
        // by their cards when they come near the screen.
        const before = new Map((result?.files ?? []).map((f) => [f.path, f]));
        const kept = new Map<string, DiffFile>();
        const first = files.find((f) => f.path === chat.diffActiveFile) ?? files[0];
        const wanted: string[] = [];
        for (const f of files) {
          const whole = wholeFiles.get(f.path);
          const old = before.get(f.path);
          if (whole && old && sameFile(old, f)) kept.set(f.path, whole);
          else if ((whole || f === first) && startsOpen(f)) wanted.push(f.path);
        }
        const fetched = await Promise.all(wanted.map((path) => oneFile(scope, path, true).catch(() => null)));
        if (mine !== reqSeq) return;
        wanted.forEach((path, i) => {
          const whole = fetched[i];
          if (whole) kept.set(path, whole);
        });
        wholeFiles = kept;
      }

      if (data === null) {
        notGit = true;
        result = null;
      } else {
        notGit = false;
        if (force || !sameDiffResult(result, data)) {
          result = data;
        }
        remember();
        if (!chat.diffActiveFile || !data.files.some((f) => f.path === chat.diffActiveFile)) {
          chat.diffActiveFile = data.files[0]?.path ?? null;
        }
      }
    } catch (e) {
      if (mine !== reqSeq) return;
      error = String(e);
    } finally {
      if (mine === reqSeq) loading = false;
    }
  }

  // Long files whose diff was asked for, and the gaps between changes that
  // were opened (see gaps.ts), with the whole diff of each such file. All
  // kept across refreshes.
  const loadedLarge = new Set<string>();

  /** Keeps what is on show with the chat, so coming back shows it as it was. */
  function remember() {
    if (!result) return;
    chat.diffCache = {
      key: `${chat.sessionId}:${chat.diffScope}:${chat.diffTurn}`,
      result,
      wholes: wholeFiles,
      large: new Set(loadedLarge),
    };
  }
  const expanding = new Set<string>();
  const fetchingWhole = new Map<string, Promise<void>>();
  let wholeFiles = $state(new Map<string, DiffFile>());
  const NO_GAPS: ReadonlySet<number> = new Set();

  // Which gaps are open. With auto-collapse on, all start shut and the chat
  // remembers the ones opened; with it off, all start open and it remembers
  // the ones shut. Kept per comparison, as other hunks mean other gaps.
  const autoCollapse = $derived(chat.panelWide ? diffView.wideCollapseGaps : diffView.narrowCollapseGaps);
  const gapScope = $derived(`${chat.diffScope}:${chat.diffTurn ?? ""}`);
  function gapsOf(file: DiffFile): ReadonlySet<number> {
    const key = `${gapScope}\0${file.path}`;
    if (autoCollapse) return chat.diffOpenedGaps.get(key) ?? NO_GAPS;
    const shut = chat.diffClosedGaps.get(key);
    const open = new Set<number>();
    for (let g = 0; g <= file.hunks.length; g++) if (!shut?.has(g)) open.add(g);
    return open;
  }
  const openGaps = $derived(new Map((result?.files ?? []).map((f) => [f.path, gapsOf(f)])));
  /** Whether a file comes up with a gap open, and so needs its whole diff. */
  function startsOpen(file: DiffFile): boolean {
    if (file.binary || file.status === "added" || file.status === "deleted" || !file.hunks.length) return false;
    return gapsOf(file).size > 0;
  }

  async function oneFile(scope: DiffScope, path: string, whole: boolean): Promise<DiffFile | null> {
    const one = await gitDiff(chat.sessionId, scope, path, whole);
    return one?.files.find((f) => f.path === path) ?? null;
  }

  async function expandLarge(path: string): Promise<void> {
    const scope = currentScope;
    if (!scope || !result || expanding.has(path)) return;
    expanding.add(path);
    try {
      const loaded = await oneFile(scope, path, false);
      if (!loaded || !result) return;
      loadedLarge.add(path);
      result = { ...result, files: result.files.map((f) => (f.path === path ? loaded : f)) };
      remember();
    } finally {
      expanding.delete(path);
    }
  }

  // Single-file mode: load deferred active file automatically on selection.
  $effect(() => {
    if (!single || !result) return;
    const active = result.files.find((f) => f.path === chat.diffActiveFile);
    if (active && active.deferred && active.hunks.length === 0) {
      untrack(() => void expandLarge(active.path));
    }
  });

  /** Fetches a file's diff with every line in it, once at a time. */
  function ensureWhole(path: string): Promise<void> {
    if (wholeFiles.has(path)) return Promise.resolve();
    const running = fetchingWhole.get(path);
    if (running) return running;
    const scope = currentScope;
    if (!scope) return Promise.resolve();
    const compared = lastCompared;
    const job = oneFile(scope, path, true)
      .then((whole) => {
        if (whole && compared === lastCompared) {
          wholeFiles = new Map(wholeFiles).set(path, whole);
          remember();
        }
      })
      .finally(() => fetchingWhole.delete(path));
    fetchingWhole.set(path, job);
    return job;
  }

  /** Hides the unchanged lines above a hunk (or, past the last, below it) again. */
  function closeGap(path: string, gap: number): void {
    chat.setDiffGap(gapScope, path, gap, false, autoCollapse);
  }

  /** Shows the unchanged lines above a hunk (or, past the last, below it). */
  async function openGap(path: string, gap: number): Promise<void> {
    await ensureWhole(path);
    if (!wholeFiles.has(path)) return;
    chat.setDiffGap(gapScope, path, gap, true, autoCollapse);
  }

  function setDirty(path: string, isDirty: boolean) {
    if (isDirty) dirtyFiles.add(path);
    else dirtyFiles.delete(path);
  }

  /** Brings a file's diff to the top of the pane. */
  function reveal(path: string) {
    if (!scroller) return;
    if (single) {
      scroller.scrollTop = 0;
      return;
    }
    const el = scroller.querySelector<HTMLElement>(`[data-diff-file="${CSS.escape(path)}"]`);
    el?.scrollIntoView({ block: "start", behavior: "instant" });
  }

  function selectFile(path: string) {
    if (single) {
      // The file on show is about to be replaced; it saves itself on the way out.
      if (path !== chat.diffActiveFile) {
        dirtyFiles.clear();
        activeChange = null;
      }
      pickerOpen = false;
      chat.diffActiveFile = path;
      void tick().then(() => reveal(path));
      return;
    }
    pickerOpen = false;
    chat.diffActiveFile = path;
    reveal(path);
  }

  function step(by: number) {
    const next = result?.files[activeIndex + by];
    if (next) selectFile(next.path);
  }

  // Jump between changes: the file on show in one-file mode, or across every
  // file when stacked. Counts loaded diffs; deferred files join once loaded.
  const changes = $derived(
    shownFiles.flatMap((f) => (f.binary ? [] : changeIds(f).map((id) => ({ id, path: f.path })))),
  );
  let activeChange = $state<string | null>(null);
  const changeIndex = $derived(activeChange ? changes.findIndex((c) => c.id === activeChange) : -1);
  const activeChangePath = $derived(changeIndex >= 0 ? changes[changeIndex].path : null);

  /** With none picked yet: the change just below (or above) the top of the pane. */
  function nearestChange(by: number): number {
    if (!scroller) return by > 0 ? 0 : changes.length - 1;
    const top = scroller.getBoundingClientRect().top + 8;
    const marks = [...scroller.querySelectorAll<HTMLElement>("[data-diff-change]")];
    const pick =
      by > 0
        ? marks.find((m) => m.getBoundingClientRect().top > top)
        : marks.filter((m) => m.getBoundingClientRect().top < top).at(-1);
    const at = pick ? changes.findIndex((c) => c.id === pick.dataset.diffChange) : -1;
    return at >= 0 ? at : by > 0 ? 0 : changes.length - 1;
  }

  async function jumpChange(by: number) {
    if (!changes.length) return;
    const at = changeIndex >= 0 ? changeIndex + by : nearestChange(by);
    const target = changes[at];
    if (!target) return;
    activeChange = target.id;
    if (single && target.path !== chat.diffActiveFile) {
      dirtyFiles.clear();
      chat.diffActiveFile = target.path;
      await tick();
    } else if (!single && chat.diffFolded.has(target.path)) {
      chat.toggleDiffFold(target.path);
      await tick();
    }
    const mark = scroller?.querySelector<HTMLElement>(`[data-diff-change="${CSS.escape(target.id)}"]`);
    if (mark) mark.scrollIntoView({ block: "center", inline: "nearest", behavior: "instant" });
    else reveal(target.path);
  }

  // Find: in the full-file editor when one file is on show and being edited,
  // otherwise in the diff as drawn.
  const cards: Record<string, DiffFileCard | undefined> = $state({});
  function searcher(): Searcher | null {
    if (!scroller) return null;
    const editing = single && chat.diffActiveFile ? cards[chat.diffActiveFile]?.searcher() : null;
    return editing ?? domSearcher(scroller);
  }


  // Reload when session, scope, turn, or diffRevision changes. Another
  // comparison has other hunks, so the gaps opened in this one don't carry.
  let lastCompared = "";
  $effect(() => {
    void [chat.diffRevision, chat.workPath, chat.wtStatus];
    const compared = `${chat.sessionId}:${chat.diffScope}:${chat.diffTurn}`;
    untrack(() => {
      if (lastCompared !== compared) {
        activeChange = null;
        fetchingWhole.clear();
        loadedLarge.clear();
        // Show what this chat's comparison looked like last time at once,
        // big files and opened gaps included, never another chat's, while a
        // fresh one is asked for.
        const cached = chat.diffCache?.key === compared ? chat.diffCache : null;
        result = cached?.result ?? null;
        wholeFiles = cached?.wholes ?? new Map();
        for (const path of cached?.large ?? []) loadedLarge.add(path);
        notGit = false;
        error = "";
      }
      lastCompared = compared;
      void load();
    });
  });

  // Stay on the same file when the size or the file view changes.
  let lastShape: string | null = null;
  $effect(() => {
    const shape = `${chat.panelWide}:${single}`;
    untrack(() => {
      if (lastShape !== null && lastShape !== shape && chat.diffActiveFile) {
        const target = chat.diffActiveFile;
        dirtyFiles.clear();
        void tick().then(() => {
          chat.diffActiveFile = target;
          reveal(target);
        });
      }
      lastShape = shape;
    });
  });

  // Keep comments controller synced when pending diff comments change.
  $effect(() => {
    for (const c of chat.diffComments) void [c.id, c.text, c.path, c.startLine];
    untrack(() => commentsCtrl?.update());
  });

  // Track the top-most visible file as the user scrolls so tree highlight &
  // expand/collapse stay locked to where they are reading (throttled per frame).
  let scrollFrame = 0;
  function updateActiveOnScroll() {
    scrollFrame = 0;
    if (single || !scroller || !result?.files.length) return;
    const top = scroller.getBoundingClientRect().top + 16;
    const cards = scroller.querySelectorAll<HTMLElement>("[data-diff-file]");
    let current: string | null = null;
    for (const card of cards) {
      if (card.getBoundingClientRect().top <= top) current = card.dataset.diffFile ?? null;
      else break;
    }
    if (!current && cards[0]) current = cards[0].dataset.diffFile ?? null;
    if (current && current !== chat.diffActiveFile) chat.diffActiveFile = current;
  }
  function onScroll() {
    if (single || scrollFrame) return;
    scrollFrame = requestAnimationFrame(updateActiveOnScroll);
  }

  // Attach the drag-select comments controller whenever the diff scroller mounts.
  $effect(() => {
    const el = scroller;
    if (!el) return;
    const ctrl = new DiffCommentsController(chat, el, (path) => selectFile(path), () => commenting);
    commentsCtrl = ctrl;
    chat.jumpToDiffComment = (id) => ctrl.jump(id);
    if (chat.pendingDiffJump) {
      const id = chat.pendingDiffJump;
      chat.pendingDiffJump = null;
      void tick().then(() => ctrl.jump(id));
    }
    return () => {
      ctrl.destroy();
      if (commentsCtrl === ctrl) commentsCtrl = null;
      chat.jumpToDiffComment = null;
    };
  });

  onMount(() => {
    const onFocus = () => void load();
    window.addEventListener("focus", onFocus);
    return () => {
      if (scrollFrame) cancelAnimationFrame(scrollFrame);
      window.removeEventListener("focus", onFocus);
    };
  });

  function badge(status: string): string {
    if (status === "added") return "A";
    if (status === "deleted") return "D";
    if (status === "renamed") return "R";
    return "M";
  }
</script>

<div class="changes-view diff-comments" bind:this={root}>
  <FindBar {root} {searcher} />

  {#if notGit}
    <div class="empty">
      {chat.wtStatus === "put_away"
        ? "Worktree is put away · send a message to bring it back"
        : "Not inside a git repository"}
    </div>
  {:else if error}
    <div class="empty bad">{error}</div>
  {:else if loading && !result}
    <div class="empty">Loading changes…</div>
  {:else if result && result.files.length === 0}
    <div class="empty">
      {#if chat.diffScope === "uncommitted"}
        No uncommitted changes
      {:else if chat.diffScope === "branch"}
        No changes compared to {result.base_label ?? "main"}
      {:else}
        No file changes in this turn
      {/if}
    </div>
  {:else if result}
    {@const wide = chat.panelWide}
    {@const count = result.files.length}
    {#snippet controls()}
      {#if !editableView || chat.busy}
        <span class="readonly">read-only</span>
      {/if}
      {#if stale}
        <button class="refresh" onclick={() => void load(true)}>refresh</button>
      {/if}
      {#if changes.length}
        <span class="stepper">
          <button disabled={changeIndex === 0} onclick={() => void jumpChange(-1)} title="Previous change">‹</button>
          <span>
            {changeIndex >= 0 ? `${changeIndex + 1}/${changes.length}` : changes.length}
            {changes.length === 1 ? "change" : "changes"}
          </span>
          <button disabled={changeIndex === changes.length - 1} onclick={() => void jumpChange(1)} title="Next change">›</button>
        </span>
      {/if}
      {#if !wide && single && count > 1}
        <span class="stepper">
          <button disabled={activeIndex <= 0} onclick={() => step(-1)} title="Previous file">‹</button>
          <span>{activeIndex + 1} of {count}</span>
          <button disabled={activeIndex >= count - 1} onclick={() => step(1)} title="Next file">›</button>
        </span>
      {/if}
      {#if wide}
        <span class="seg">
          <button class:on={chat.diffLayout === "unified"} onclick={() => (chat.diffLayout = "unified")}>unified</button>
          <button class:on={chat.diffLayout === "split"} onclick={() => (chat.diffLayout = "split")}>split</button>
        </span>
      {/if}
    {/snippet}

    {#snippet fileRows()}
      {#each result?.files ?? [] as file (file.path)}
        {@const comments = commentCounts.get(file.path) ?? 0}
        <button
          class="jump-row"
          class:on={chat.diffActiveFile === file.path}
          onclick={() => selectFile(file.path)}
        >
          <span class="badge {file.status}">{badge(file.status)}</span>
          <span class="jump-path">{file.path}</span>
          {#if commenting && comments > 0}<span class="dot">●</span>{/if}
          <span class="jump-stats">
            {#if file.added}<span class="add">+{file.added}</span>{/if}
            {#if file.removed}<span class="del">−{file.removed}</span>{/if}
          </span>
        </button>
      {/each}
    {/snippet}

    <div class="workspace" class:wide>
      {#if wide}
        <DiffFileTree
          files={result.files}
          activeFile={chat.diffActiveFile}
          commentCounts={commenting ? commentCounts : NO_COUNTS}
          added={result.total_added}
          removed={result.total_removed}
          onselect={selectFile}
        />
      {/if}

      <div class="main">
        <!-- Full screen with one file on show: that file's own header is the row. -->
        {#if !(wide && single)}
          <div class="summary-bar" class:stacked={!single} bind:this={summaryBar}>
            <span class="summary-left">
              {#if !wide}
                <button class="jump-toggle" class:open={pickerOpen} onclick={() => (pickerOpen = !pickerOpen)}>
                  <span>{count} {count === 1 ? "file" : "files"}</span>
                  <span class="arrow">{pickerOpen ? "▾" : "▸"}</span>
                </button>
                {#if result.scope === "branch" && result.base_label}
                  <span class="dim base" title={result.base_label}>vs {result.base_label}</span>
                {/if}
                {#if result.total_added}<span class="add">+{result.total_added}</span>{/if}
                {#if result.total_removed}<span class="del">−{result.total_removed}</span>{/if}
              {:else}
                <span class="reading">{chat.diffActiveFile ?? ""}</span>
              {/if}
            </span>
            <span class="summary-right">{@render controls()}</span>
            <!-- Beside the chat the file list is a menu over the code, gone once a file is picked. -->
            {#if !wide && pickerOpen}
              <div class="jump-list">{@render fileRows()}</div>
            {/if}
          </div>
        {/if}

        <div class="diff-pane" class:single bind:this={scroller} onscroll={onScroll}>
          <div class="files">
            {#each shownFiles as file (`${result.scope}:${chat.diffTurn ?? ""}:${file.path}`)}
              <DiffFileCard
                bind:this={cards[file.path]}
                {chat}
                {file}
                scope={currentScope ?? { kind: "uncommitted" }}
                layout={effectiveLayout}
                editable={editableView}
                comments={commenting ? (commentsByFile.get(file.path) ?? NO_COMMENTS) : NO_COMMENTS}
                {single}
                whole={wholeFiles.get(file.path) ?? null}
                openGaps={openGaps.get(file.path) ?? NO_GAPS}
                onopengap={openGap}
                onclosegap={closeGap}
                onneedwhole={ensureWhole}
                activeChange={activeChangePath === file.path ? activeChange : null}
                titled={!wide && single}
                controls={wide && single ? controls : undefined}
                onexpandlarge={expandLarge}
                ondirty={setDirty}
                onchanged={() => void load(true)}
              />
            {/each}
          </div>
        </div>
      </div>
    </div>
  {/if}

  <!-- The comments waiting to go, docked at the foot as a doc's are. Sending
       from full screen goes back to the chat, to see the answer. -->
  {#if chat.diffComments.length}
    <div class="foot" class:wide={chat.panelWide}>
      <CommentDock
        items={diffInOrder(chat.diffComments).map((c) => ({
          id: c.id,
          where: `${c.path}:${c.startLine}${c.endLine !== c.startLine ? `–${c.endLine}` : ""}`,
          quote: c.quote,
          text: c.text,
        }))}
        onjump={(id) => {
          const target = chat.diffComments.find((c) => c.id === id);
          chat.openChanges({ scope: "uncommitted", file: target?.path, commentId: id });
        }}
        onedit={(id, text) => chat.editDiffComment(id, text)}
        ondrop={(id) => chat.removeDiffComment(id)}
      />
      <div class="actions">
        <button class="primary" onclick={() => void chat.sendDiffCommentsFromWide()}>Send comments</button>
      </div>
    </div>
  {/if}
</div>

<style>
  .changes-view {
    /* Its own layer: a header that stays put must not show through whatever
       is drawn over the panel (settings, an image). */
    isolation: isolate;
    flex: 1;
    min-height: 0;
    min-width: 0;
    display: flex;
    flex-direction: column;
    position: relative;
  }
  .foot {
    flex-shrink: 0;
    margin: 0 var(--pad-x) var(--foot-y);
    padding-top: var(--gap);
    border-top: 1px solid var(--line);
  }
  /* Full screen: the line runs edge to edge, so the file tree's line ends on it. */
  .foot.wide {
    margin: 0 0 var(--foot-y);
    padding: var(--gap) var(--pad-x) 0;
  }
  .actions {
    display: flex;
  }
  .empty {
    flex: 1;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: var(--pad-y) var(--pad-x);
    color: var(--dim);
    text-align: center;
  }
  .empty.bad {
    color: var(--bad);
  }
  .workspace {
    flex: 1;
    min-height: 0;
    min-width: 0;
    display: flex;
  }
  .main {
    flex: 1;
    min-height: 0;
    min-width: 0;
    display: flex;
    flex-direction: column;
    --pane-x: var(--pad-x);
  }
  .workspace.wide .main {
    --pane-x: calc(var(--pad-x) * 0.8);
  }
  .diff-pane {
    flex: 1;
    min-height: 0;
    min-width: 0;
    /* Room for the scroll bar is always kept (its track is clear), and taken
       out of the right padding, so the files sit the same distance from both
       edges whether the page scrolls or not. */
    overflow-y: scroll;
    padding: calc(var(--gap) * 0.9) calc(var(--pane-x) - 10px) var(--pad-y) var(--pane-x);
  }
  /* One file: its header sits flush under the row above and stays put. The
     scroll bar's room is kept here too, so a short file and a long one put
     the header's buttons in the same place. */
  .diff-pane.single {
    padding: 0 0 var(--pad-y);
  }
  /* The row over the code. It never scrolls. */
  .summary-bar {
    position: relative;
    flex-shrink: 0;
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 2ch;
    padding: calc(var(--gap) * 0.5) var(--pane-x);
    border-bottom: 1px solid var(--line);
    color: var(--dim);
    white-space: nowrap;
    user-select: none;
    -webkit-user-select: none;
  }
  /* Over a stack of boxed files: its words line up with those in the
     files' headers, inside the box's border. */
  .summary-bar.stacked {
    padding-left: calc(var(--pane-x) + 1.2ch + 1px);
    padding-right: calc(var(--pane-x) + 1.2ch + 1px);
  }
  .summary-left,
  .summary-right {
    display: flex;
    align-items: baseline;
    gap: 1ch;
  }
  .summary-left {
    min-width: 0;
  }
  /* A long branch name is cut short; the counts beside it stay whole. */
  .summary-left > * {
    flex-shrink: 0;
  }
  .summary-left > .base,
  .summary-left > .reading {
    flex-shrink: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .summary-right {
    flex-shrink: 0;
    gap: 2ch;
  }
  .reading {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    color: var(--faint);
  }
  .jump-toggle {
    color: var(--fg);
  }
  .jump-toggle:hover,
  .jump-toggle.open {
    color: var(--bright);
  }
  /* The caret as far from its words as in the top row's menus. */
  .jump-toggle {
    display: inline-flex;
    gap: 1ch;
  }
  .jump-toggle .arrow {
    color: var(--faint);
  }

  .dim {
    color: var(--faint);
  }
  .add {
    color: var(--ok);
  }
  .del {
    color: var(--bad);
  }
  .readonly {
    color: var(--faint);
  }
  /* A two-way switch: the picked side lit. The outline is a shadow, so the
     row stays one text line tall. */
  .seg {
    display: inline-flex;
    box-shadow: inset 0 0 0 1px var(--line);
  }
  .seg button {
    padding: 0 1ch;
    color: var(--faint);
  }
  .seg button:hover {
    color: var(--fg);
  }
  .seg button.on {
    color: var(--bright);
    background: var(--panel);
    box-shadow: inset 0 0 0 1px var(--line);
  }
  .stepper {
    display: inline-flex;
    gap: 1ch;
    white-space: nowrap;
    color: var(--faint);
  }
  .stepper button {
    color: var(--dim);
  }
  .stepper button:hover:not(:disabled) {
    color: var(--bright);
  }
  .stepper button:disabled {
    color: var(--faint);
  }
  .refresh {
    color: var(--accent);
  }
  .refresh:hover {
    color: var(--bright);
  }
  .jump-list {
    display: flex;
    flex-direction: column;
    overflow-y: auto;
    position: absolute;
    z-index: 5;
    /* Just below its row's line, from the left edge of the words that open
       it: the same place a top bar menu takes under the top bar. */
    top: calc(100% + 1px + var(--gap) * 0.4);
    left: var(--pane-x);
    right: var(--pane-x);
    max-height: 50vh;
    padding: calc(var(--gap) * 0.4) 0;
    background: var(--panel);
    border: 1px solid var(--line);
    white-space: normal;
  }
  .jump-row {
    flex-shrink: 0;
    display: flex;
    align-items: baseline;
    gap: 0.9ch;
    padding: 0 2ch;
    text-align: left;
    color: var(--dim);
  }
  .jump-row:hover {
    color: var(--fg);
    background: color-mix(in srgb, var(--panel) 55%, transparent);
  }
  .jump-row.on {
    color: var(--bright);
  }
  .badge {
    width: 1.2ch;
    flex-shrink: 0;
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
  .badge.modified {
    color: var(--accent);
  }
  .jump-path {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .dot {
    color: var(--accent);
    flex-shrink: 0;
  }
  .jump-stats {
    display: flex;
    gap: 0.6ch;
    flex-shrink: 0;
  }
  .files {
    min-width: 0;
  }
</style>
