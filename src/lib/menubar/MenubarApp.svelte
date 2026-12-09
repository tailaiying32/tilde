<script lang="ts">
  // The themed Mac menu bar dropdown: renders the active blocked chat with the
  // same quick-act approval/question card used in the sidebar hover preview.
  import { onDestroy, onMount, tick } from "svelte";
  import { listen } from "@tauri-apps/api/event";
  import "../../app.css";
  import ApprovalCard, { type ApprovalHost } from "../chat/ApprovalCard.svelte";
  import Markdown from "../chat/Markdown.svelte";
  import { contentClick } from "../clicks";
  import {
    menubarAction,
    menubarHide,
    menubarResize,
    menubarShow,
    menubarState,
    type MenubarActivity,
    type MenubarChat,
    type MenubarItem,
    type MenubarOpened,
    type MenubarSnapshot,
  } from "../ipc";
  import type { ApprovalItem } from "../state/chat.svelte";
  import {
    applyFontSize,
    applySize,
    applyTheme,
    loadPrefs,
    shownTheme,
    systemIsDark,
    type Size,
  } from "../themes";

  // Seed initial theme from saved prefs so the first frame matches immediately.
  const initialPrefs = loadPrefs();
  applyTheme(shownTheme(initialPrefs.appearance, initialPrefs.darkTheme, initialPrefs.lightTheme, systemIsDark()));
  applySize(initialPrefs.size);
  applyFontSize(initialPrefs.fontSize);

  const AUTO_HIDE_MS = 6000;
  const LEAVE_HIDE_MS = 2000;
  const SWITCH_GUARD_MS = 400;
  const EMPTY_WIDTH = 210;
  const ACTIVITY_WIDTH = 380;
  /** The most chats listed under each heading; the rest are counted. */
  const MAX_ROWS = 6;
  const CARD_WIDTH = 380;

  let items = $state<MenubarItem[]>([]);
  let activity = $state<MenubarActivity>({ working: [], unseen: [] });
  let paused = $state(!initialPrefs.menubarPopups);
  let mode = $state<"auto" | "manual">("manual");
  let selectedId = $state<string | null>(null);
  let guarded = $state(false);

  let hovering = false;
  let inputFocused = false;
  let answeredHere = false;
  let shownAskId: string | null = null;
  let hideTimer = 0;
  let guardTimer = 0;
  let lastReportedSize = "";
  let prepareDepth = 0;
  let snapTick = $state(0);
  let cardEl = $state<HTMLElement>();

  const currentIndex = $derived.by(() => {
    if (!items.length) return -1;
    if (selectedId) {
      const idx = items.findIndex((i) => i.sessionId === selectedId);
      if (idx >= 0) return idx;
    }
    return 0;
  });

  const current = $derived(currentIndex >= 0 ? items[currentIndex] : null);
  const currentAsk = $derived((current?.ask as ApprovalItem | undefined) ?? null);
  const isPlan = $derived(currentAsk?.approval === "plan");
  const hasCard = $derived(Boolean(current && currentAsk));
  const busy = $derived(activity.working.length + activity.unseen.length > 0);
  const targetWidth = $derived(hasCard ? CARD_WIDTH : busy ? ACTIVITY_WIDTH : EMPTY_WIDTH);
  /** One line for everything going on: "2 working · 1 finished". */
  const summary = $derived(
    [
      activity.working.length ? `${activity.working.length} working` : "",
      activity.unseen.length ? `${activity.unseen.length} finished` : "",
    ]
      .filter(Boolean)
      .join(" · "),
  );

  // Proxy host forwarding ApprovalCard actions back to the main window via Rust.
  const host = $derived.by<ApprovalHost | null>(() => {
    const item = current;
    if (!item) return null;
    const sessionId = item.sessionId;
    return {
      root: item.root,
      agent: item.agent,
      async answer(ask, decision, message, answers) {
        await menubarAction({
          kind: "answer",
          sessionId,
          requestId: ask.requestId,
          decision,
          message,
          answers,
        });
      },
      async chooseWorktree(ask, choice) {
        await menubarAction({ kind: "worktree", sessionId, requestId: ask.requestId, choice });
      },
      async chooseSite(ask, decision) {
        await menubarAction({ kind: "site", sessionId, requestId: ask.requestId, decision });
      },
      async chooseNewChats(ask, choice) {
        await menubarAction({ kind: "new_chats", sessionId, requestId: ask.requestId, choice });
      },
      openDropped() {
        void menubarAction({ kind: "open_chat", sessionId });
      },
    };
  });

  function applySnapshot(snap: MenubarSnapshot) {
    const root = document.documentElement;
    for (const [name, value] of Object.entries(snap.themeVars)) {
      root.style.setProperty(name, value);
    }
    root.style.colorScheme = snap.dark ? "dark" : "light";
    applySize(snap.size as Size);
    applyFontSize(snap.fontSize);

    const prevCount = items.length;
    items = snap.items;
    activity = snap.activity ?? { working: [], unseen: [] };
    paused = snap.paused;
    snapTick++;

    // Keep selection valid; if the user just answered the final card, close cleanly.
    if (!items.length) {
      selectedId = null;
      shownAskId = null;
      if (answeredHere && prevCount > 0) {
        answeredHere = false;
        void menubarHide();
      }
      return;
    }
    if (!selectedId || !items.some((i) => i.sessionId === selectedId)) {
      selectedId = items[0].sessionId;
    }
  }

  function clearHideTimer() {
    clearTimeout(hideTimer);
    hideTimer = 0;
  }

  function scheduleAutoHide(ms: number) {
    clearHideTimer();
    if (mode !== "auto" || hovering || inputFocused) return;
    hideTimer = window.setTimeout(() => {
      hideTimer = 0;
      void menubarHide();
    }, ms);
  }

  // Brief button lock when a second ask replaces the first under the pointer.
  $effect(() => {
    const id = currentAsk?.requestId ?? null;
    if (!id) {
      shownAskId = null;
      return;
    }
    if (shownAskId && shownAskId !== id) {
      guarded = true;
      clearTimeout(guardTimer);
      guardTimer = window.setTimeout(() => {
        guarded = false;
      }, SWITCH_GUARD_MS);
    }
    shownAskId = id;
  });

  function measure(): { width: number; height: number } | null {
    if (!cardEl) return null;
    const height = Math.ceil(cardEl.getBoundingClientRect().height);
    if (height <= 0) return null;
    return { width: targetWidth, height };
  }

  function syncSize() {
    if (prepareDepth > 0) return;
    const size = measure();
    if (!size) return;
    const key = `${size.width}x${size.height}`;
    if (key === lastReportedSize) return;
    lastReportedSize = key;
    void menubarResize(size.width, size.height).catch(() => {});
  }

  // Keep native panel width and height snug right after any state update (including while hidden).
  $effect(() => {
    void targetWidth;
    void current;
    void items;
    void activity;
    void paused;
    void snapTick;
    void cardEl;
    syncSize();
  });

  // Also catch internal height changes (e.g. expanding a clipped diff or toggling a brief).
  $effect(() => {
    if (!cardEl) return;
    const ro = new ResizeObserver(syncSize);
    ro.observe(cardEl);
    return () => ro.disconnect();
  });

  function step(delta: number) {
    if (items.length < 2) return;
    mode = "manual";
    clearHideTimer();
    const next = (currentIndex + delta + items.length) % items.length;
    selectedId = items[next].sessionId;
    // The user's own move: no lock on the next card's buttons.
    shownAskId = (items[next].ask as ApprovalItem | undefined)?.requestId ?? null;
  }

  function onCardAnswer() {
    answeredHere = true;
    clearHideTimer();
  }

  function openChat() {
    if (!current) return;
    clearHideTimer();
    void menubarAction({ kind: "open_chat", sessionId: current.sessionId });
  }

  function openRow(chat: MenubarChat) {
    clearHideTimer();
    void menubarAction({ kind: "open_chat", sessionId: chat.sessionId });
  }

  function openPlan() {
    if (!current) return;
    clearHideTimer();
    void menubarAction({ kind: "open_plan", sessionId: current.sessionId });
  }

  function openTilde() {
    clearHideTimer();
    void menubarAction({ kind: "open_tilde" });
  }

  function togglePause() {
    void menubarAction({ kind: "toggle_pause" });
  }

  const onContentClick = contentClick({
    base: () => current?.root ?? "",
    openDoc: (path) => {
      if (!current) return;
      clearHideTimer();
      void menubarAction({ kind: "open_doc", sessionId: current.sessionId, path });
    },
    openImage: (path) => {
      if (!current) return;
      clearHideTimer();
      void menubarAction({ kind: "open_image", sessionId: current.sessionId, path });
    },
    showError: () => {},
  });

  function onEnter() {
    hovering = true;
    clearHideTimer();
  }

  function onLeave() {
    hovering = false;
    if (mode === "auto" && !inputFocused) scheduleAutoHide(LEAVE_HIDE_MS);
  }

  function onFocusIn(e: FocusEvent) {
    const target = e.target;
    if (target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement) {
      inputFocused = true;
      clearHideTimer();
    }
  }

  function onFocusOut() {
    requestAnimationFrame(() => {
      const el = document.activeElement;
      const stillInInput = el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement;
      inputFocused = stillInInput;
      if (!stillInInput && mode === "auto" && !hovering) scheduleAutoHide(LEAVE_HIDE_MS);
    });
  }

  function onKeyDown(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      clearHideTimer();
      void menubarHide();
    }
  }

  let unlisteners: (() => void)[] = [];

  onMount(async () => {
    const initial = await menubarState().catch(() => null);
    if (initial) applySnapshot(initial);

    unlisteners.push(
      await listen<MenubarSnapshot>("menubar:state", (e) => applySnapshot(e.payload)),
      await listen<MenubarOpened>("menubar:opened", async (e) => {
        answeredHere = false;
        const nextMode = e.payload.mode;
        if (nextMode === "manual") {
          mode = "manual";
          clearHideTimer();
          if (items.length && (!selectedId || !items.some((i) => i.sessionId === selectedId))) {
            selectedId = items[0].sessionId;
          }
        } else if (!hovering && !inputFocused) {
          // Auto-drop: don't rip the active card out from under a hovering or typing user.
          mode = "auto";
          const focusId = e.payload.focusRequestId;
          const match = focusId ? items.find((i) => (i.ask as ApprovalItem)?.requestId === focusId) : null;
          selectedId = match?.sessionId ?? items[0]?.sessionId ?? null;
          scheduleAutoHide(AUTO_HIDE_MS);
        }

        const seq = e.payload.seq;
        if (seq != null) {
          prepareDepth++;
          let size: { width: number; height: number } | null = null;
          try {
            await tick();
            size = measure();
            if (size) lastReportedSize = `${size.width}x${size.height}`;
          } finally {
            prepareDepth--;
          }
          await menubarShow(seq, size?.width ?? targetWidth, size?.height ?? 0).catch(() => {});
        }
      }),
      await listen("menubar:closed", () => {
        clearHideTimer();
        hovering = false;
        inputFocused = false;
        answeredHere = false;
      }),
    );
  });

  onDestroy(() => {
    clearHideTimer();
    clearTimeout(guardTimer);
    for (const fn of unlisteners) fn();
  });
</script>

<svelte:window onkeydown={onKeyDown} />

<!-- One heading's chats in the activity list: `kind` colours the mark as the sidebar does. -->
{#snippet chatRows(chats: MenubarChat[], kind: "working" | "unseen")}
  {#each chats.slice(0, MAX_ROWS) as chat (chat.sessionId)}
    <button class="row chat" onclick={() => openRow(chat)} title="Open in Tilde">
      <span class="dot {kind}">●</span>
      <span class="name">{chat.title}</span>
      {#if chat.projectName}<span class="proj">{chat.projectName}</span>{/if}
    </button>
  {/each}
  {#if chats.length > MAX_ROWS}
    <div class="more">+{chats.length - MAX_ROWS} more</div>
  {/if}
{/snippet}

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div
  class="card"
  class:menu={!hasCard}
  style:width="{targetWidth}px"
  bind:this={cardEl}
  onpointerenter={onEnter}
  onpointerleave={onLeave}
  onfocusin={onFocusIn}
  onfocusout={onFocusOut}
  onclick={onContentClick}
>
  {#if current && currentAsk && host}
    <div class="bar">
      <button class="title" onclick={openChat} title="Open in Tilde">
        <span class="bright">{current.title}</span>{#if current.projectName}<span class="sep">·</span><span class="dim">{current.projectName}</span>{/if}
      </button>
      {#if items.length > 1}
        <span class="pager">
          <button class="step" onclick={() => step(-1)} title="Previous">‹</button>
          <span class="count">{currentIndex + 1}/{items.length}</span>
          <button class="step" onclick={() => step(1)} title="Next">›</button>
        </span>
      {/if}
    </div>

    {#if current.said}
      {#key current.sessionId}
        <div class="said" class:long={isPlan}><Markdown text={current.said} /></div>
      {/key}
    {/if}

    {#if isPlan}
      <div class="actions"><button class="primary" onclick={openPlan}>Open plan</button></div>
    {:else}
      {#key currentAsk.requestId}
        <div class="ask" class:guarded>
          <ApprovalCard item={currentAsk} chat={host} bare onanswer={onCardAnswer} />
        </div>
      {/key}
    {/if}

    <div class="foot">
      <button class="quiet" class:paused onclick={togglePause} title={paused ? "Resume auto pop-ups" : "Pause auto pop-ups"}>
        {paused ? "paused" : "pause"}
      </button>
      <button class="quiet" onclick={openChat}>open chat</button>
    </div>
  {:else}
    <div class="status">{summary || "all quiet"}</div>
    {#if busy}
      <div class="rule"></div>
      <div class="list">
        {@render chatRows(activity.working, "working")}
        {@render chatRows(activity.unseen, "unseen")}
      </div>
    {/if}
    <div class="rule"></div>
    <button class="row" class:paused onclick={togglePause} title={paused ? "Resume auto pop-ups" : "Pause auto pop-ups"}>
      {paused ? "paused" : "pause"}
    </button>
    <button class="row" onclick={openTilde}>open Tilde</button>
  {/if}
</div>

<style>
  .card {
    box-sizing: border-box;
    max-height: 520px;
    overflow: hidden;
    display: flex;
    flex-direction: column;
    gap: calc(var(--gap) * 0.6);
    padding: calc(var(--gap) * 0.8) 1.5ch;
    background: var(--panel);
    border: 1px solid var(--line);
  }

  .card.menu {
    gap: 0;
    padding: 0.45em 0;
  }

  .status {
    padding: 0.25em 1.4ch 0.45em;
    color: var(--faint);
  }

  .rule {
    height: 1px;
    background: var(--line);
    margin: 0.2em 0 0.35em;
  }

  .row {
    width: 100%;
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 2ch;
    padding: 0.22em 1.4ch;
    text-align: left;
    color: var(--dim);
    white-space: nowrap;
  }
  .row:hover {
    color: var(--fg);
  }
  .row.paused,
  .quiet.paused {
    color: var(--accent);
  }

  /* The activity list: one chat a line, marked as in the sidebar. */
  .list {
    min-height: 0;
    overflow-y: auto;
  }
  .row.chat {
    justify-content: flex-start;
    gap: 0;
  }
  .dot {
    width: 2ch;
    flex-shrink: 0;
  }
  .dot.working {
    color: var(--dim);
  }
  .dot.unseen {
    color: var(--blue);
  }
  /* Title wraps on the left; project sits quietly on the right. */
  .name {
    flex: 1;
    min-width: 0;
    white-space: normal;
    overflow-wrap: anywhere;
  }
  .proj {
    flex-shrink: 0;
    margin-left: 2ch;
    color: var(--faint);
  }
  .more {
    padding: 0.22em 1.4ch 0.22em calc(1.4ch + 2ch);
    color: var(--faint);
  }

  .bar {
    flex-shrink: 0;
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 1.5ch;
    min-width: 0;
  }

  .title {
    min-width: 0;
    overflow-wrap: anywhere;
    text-align: left;
    color: var(--dim);
    padding: 0;
  }
  .sep {
    margin: 0 1ch;
  }
  .title:hover .bright {
    color: var(--accent);
  }
  .bright {
    color: var(--bright);
  }
  .dim {
    color: var(--dim);
  }

  .pager {
    flex-shrink: 0;
    display: inline-flex;
    align-items: baseline;
    gap: 0.5ch;
    color: var(--dim);
  }
  .step {
    padding: 0 0.25ch;
    color: var(--dim);
  }
  .step:hover {
    color: var(--bright);
  }
  .count {
    font-variant-numeric: tabular-nums;
    color: var(--dim);
  }

  .said {
    flex-shrink: 0;
    max-height: 10lh;
    overflow-y: auto;
    overflow-x: hidden;
    margin-right: -1.5ch;
    padding-right: 1.5ch;
    color: var(--dim);
  }
  .said.long {
    flex: 0 1 auto;
    min-height: 0;
    max-height: 220px;
    color: var(--fg);
  }

  .ask {
    flex: 0 1 auto;
    min-height: 0;
    overflow-y: auto;
    overflow-x: hidden;
    margin-right: -1.5ch;
    padding-right: 1.5ch;
  }
  .ask.guarded {
    pointer-events: none;
  }

  .actions {
    flex-shrink: 0;
    display: flex;
    gap: 0 3ch;
  }

  .foot {
    flex-shrink: 0;
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    gap: 2ch;
    padding-top: 0.55em;
    margin-top: 0.15em;
    border-top: 1px solid var(--line);
  }

  .quiet {
    padding: 0;
    color: var(--dim);
  }
  .quiet:hover {
    color: var(--fg);
  }
</style>
