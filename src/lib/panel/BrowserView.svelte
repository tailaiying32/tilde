<script lang="ts">
  // The panel's browser view: the address row, then the space the page itself
  // sits over. Its tabs are in the top bar (see PanelBar). The tab on show is a
  // separate web view the core holds, placed over `slot` (or at its
  // top, shrunk, when Claude gave it a window size) whenever
  // this view is on screen and nothing is drawn over it; otherwise the core
  // parks it out of sight at the same size, so Claude still sees it as shown.
  import { onDestroy, tick, untrack } from "svelte";
  import FindBar from "../FindBar.svelte";
  import type { Searcher } from "../find";
  import { browserFind, browserPlace, browserResize, browserSnapshot, type BrowserRect } from "../ipc";
  import AddressRow from "./AddressRow.svelte";
  import type { Chat } from "../state/chat.svelte";

  let { chat, covered }: { chat: Chat; covered: boolean } = $props();

  const page = $derived(chat.browser);
  let sizeOpen = $state(false);
  let frozen = $state<{ src: string; x: number; y: number; width: number; height: number } | null>(null);
  let menuSeq = 0;
  let view = $state<HTMLElement>();
  let slot = $state<HTMLElement>();

  function closeSizeMenu(clearImmediately = false) {
    menuSeq++;
    sizeOpen = false;
    if (clearImmediately || !frozen || covered || !page) frozen = null;
  }

  $effect(() => {
    if (covered) untrack(() => closeSizeMenu(true));
  });

  $effect(() => {
    void [chat.sessionId, page?.id];
    untrack(() => closeSizeMenu(true));
  });

  /** Resolves after the next frame has been drawn. */
  function painted(): Promise<void> {
    return new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(() => done())));
  }

  async function toggleSizeMenu() {
    if (sizeOpen) {
      closeSizeMenu();
      return;
    }
    const mine = ++menuSeq;
    if (page?.url) {
      const snap = await browserSnapshot(chat.sessionId).catch(() => null);
      if (mine !== menuSeq || covered) return;
      if (snap) {
        const src = `data:image/png;base64,${snap.png_b64}`;
        const img = new Image();
        img.src = src;
        await img.decode().catch(() => {});
        if (mine !== menuSeq || covered) return;
        frozen = { src, x: snap.x, y: snap.y, width: snap.width, height: snap.height };
        // Park the live page only once the still is on screen; parking first
        // shows the empty panel for a frame or two (a flash).
        await tick();
        await painted();
        if (mine !== menuSeq || covered) return;
      }
    }
    sizeOpen = true;
  }

  async function handleResize(width: number | null, height: number | null, mobile: boolean | null) {
    await browserResize(chat.sessionId, page?.id ?? null, width, height, mobile).catch(() => {});
    closeSizeMenu();
  }

  function browserSearcher(chatId: string): Searcher {
    return {
      search: (query) => browserFind(chatId, "search", { query }).catch(() => 0),
      show: (index) => {
        void browserFind(chatId, "show", { index }).catch(() => {});
      },
      clear: () => {
        void browserFind(chatId, "clear").catch(() => {});
      },
    };
  }

  // ---- Placing the page over the slot ----
  const visible = $derived(!covered && !sizeOpen && page !== null);
  let frame = 0;
  let last = "";

  function place() {
    frame = 0;
    if (!slot || !page) {
      frozen = null;
      return;
    }
    const r = slot.getBoundingClientRect();
    const rect: BrowserRect = { x: r.left, y: r.top, width: r.width, height: r.height };
    const key = JSON.stringify([rect, visible]);
    if (key === last) {
      if (visible && !sizeOpen) frozen = null;
      return;
    }
    last = key;
    const showing = visible;
    void browserPlace(chat.sessionId, rect, showing)
      .catch(() => {})
      .finally(() => {
        if (showing && !sizeOpen) frozen = null;
      });
  }

  /** At most once a frame, however often the layout moves. */
  function schedule() {
    if (!frame) frame = requestAnimationFrame(place);
  }

  $effect(() => {
    // Re-place when the page appears or something is drawn over it.
    void visible;
    void page;
    schedule();
  });

  $effect(() => {
    if (!slot) return;
    const watch = new ResizeObserver(schedule);
    watch.observe(slot);
    // The slot can move without resizing (the panel's width drags its left edge).
    watch.observe(document.documentElement);
    window.addEventListener("resize", schedule);
    return () => {
      watch.disconnect();
      window.removeEventListener("resize", schedule);
    };
  });

  // Leaving the view (another view, another chat, the panel hidden): park the page.
  onDestroy(() => {
    if (frame) cancelAnimationFrame(frame);
    if (!slot || !last) return;
    const r = slot.getBoundingClientRect();
    void browserPlace(chat.sessionId, { x: r.left, y: r.top, width: r.width, height: r.height }, false).catch(() => {});
  });
</script>

<div class="browser-view" bind:this={view}>
<AddressRow
  {chat}
  {sizeOpen}
  onToggleSize={toggleSizeMenu}
  onCloseSize={() => closeSizeMenu()}
  onResize={handleResize}
/>
<!-- Inline so the native child web view over `slot` never paints over the find bar. -->
{#key page?.id}
  <FindBar inline root={view} searcher={() => browserSearcher(chat.sessionId)} />
{/key}
<!-- An address that couldn't be opened, typed above. -->
{#if chat.browserProblem}
  <div class="problem">{chat.browserProblem}</div>
{/if}
<div class="slot" bind:this={slot}>
  {#if frozen}
    <img
      class="frozen"
      src={frozen.src}
      alt=""
      style:left="{frozen.x}px"
      style:top="{frozen.y}px"
      style:width="{frozen.width}px"
      style:height="{frozen.height}px"
    />
  {/if}
</div>
</div>

<style>
  .browser-view {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .problem {
    padding: calc(var(--gap) * 0.5) var(--pad-x);
    border-bottom: 1px solid var(--line);
    color: var(--bad);
  }
  /* The page sits over this space: the whole panel. */
  .slot {
    position: relative;
    overflow: hidden;
    flex: 1;
    min-height: 0;
  }
  .frozen {
    position: absolute;
    pointer-events: none;
    user-select: none;
  }
</style>
