<script lang="ts">
  // The browser's address row, under the top bar's tabs: ↻, the address of
  // the tab on show, and a way out to the user's own browser.
  import BarIcon from "../BarIcon.svelte";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import { currentMonitor } from "@tauri-apps/api/window";
  import { browserNavigate, browserReload } from "../ipc";
  import type { Chat } from "../state/chat.svelte";

  let {
    chat,
    sizeOpen = false,
    onToggleSize = () => {},
    onCloseSize = () => {},
    onResize = () => {},
  }: {
    chat: Chat;
    sizeOpen?: boolean;
    onToggleSize?: () => void;
    onCloseSize?: () => void;
    onResize?: (width: number | null, height: number | null, mobile: boolean | null) => void;
  } = $props();

  type Preset = {
    id: string;
    label: string;
    width: number | null;
    height: number | null;
    mobile: boolean;
  };
  type ScreenSize = { width: number; height: number };

  // Matches browser.rs viewport clamp limits (MIN_SIDE / MAX_SIDE).
  const MIN_SIDE = 240;
  const MAX_SIDE = 3840;

  const BASE_PRESETS: readonly Preset[] = [
    { id: "iphone-se", label: "iPhone SE", width: 375, height: 667, mobile: true },
    { id: "iphone-15", label: "iPhone 15", width: 390, height: 844, mobile: true },
    { id: "ipad", label: "iPad", width: 768, height: 1024, mobile: true },
    { id: "laptop", label: "Laptop", width: 1280, height: 800, mobile: false },
    { id: "desktop", label: "Desktop", width: 1440, height: 900, mobile: false },
  ];

  function clampSide(n: number): number | null {
    return n > 0 && Number.isFinite(n) ? Math.min(MAX_SIDE, Math.max(MIN_SIDE, Math.round(n))) : null;
  }

  function fallbackScreenSize(): ScreenSize | null {
    if (typeof window === "undefined") return null;
    const width = clampSide(window.screen?.availWidth ?? 0);
    const height = clampSide(window.screen?.availHeight ?? 0);
    return width !== null && height !== null ? { width, height } : null;
  }

  async function readScreenSize(): Promise<ScreenSize | null> {
    try {
      const monitor = await currentMonitor();
      if (monitor && monitor.scaleFactor > 0) {
        const logical = monitor.workArea.size.toLogical(monitor.scaleFactor);
        const width = clampSide(logical.width);
        const height = clampSide(logical.height);
        if (width !== null && height !== null) return { width, height };
      }
    } catch {
      // Fall back to window.screen when monitor metadata is unavailable.
    }
    return fallbackScreenSize();
  }

  let screenSize = $state<ScreenSize | null>(fallbackScreenSize());
  let screenLoaded = false;

  $effect(() => {
    const open = sizeOpen;
    if (!open && screenLoaded) return;
    screenLoaded = true;
    let cancelled = false;
    void readScreenSize().then((next) => {
      if (!cancelled && next) screenSize = next;
    });
    return () => {
      cancelled = true;
    };
  });

  const presets = $derived.by<Preset[]>(() => [
    { id: "fit", label: "Fit", width: null, height: null, mobile: false },
    ...(screenSize ? [{ id: "screen", label: "Screen", width: screenSize.width, height: screenSize.height, mobile: false }] : []),
    ...BASE_PRESETS,
  ]);

  const page = $derived(chat.browser);
  let sizeBox = $state<HTMLElement>();
  const sizeLabel = $derived.by(() => {
    if (page?.width) {
      const dims = `${page.width}×${page.height ?? "auto"}`;
      return page.mobile ? `${dims} · mobile` : dims;
    }
    return page?.mobile ? "fit · mobile" : "fit";
  });

  const activePresetId = $derived.by(() => {
    const w = page?.width ?? null;
    const h = page?.height ?? null;
    if (w === null) return "fit";
    const match = presets.find(
      (p) => p.width !== null && ((w === p.width && h === p.height) || (w === p.height && h === p.width)),
    );
    return match?.id ?? null;
  });

  $effect(() => {
    if (!sizeOpen || !sizeBox) return;
    const box = sizeBox;
    const away = (e: PointerEvent) => {
      if (!box.contains(e.target as Node)) onCloseSize();
    };
    const escape = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        onCloseSize();
      }
    };
    window.addEventListener("pointerdown", away, true);
    window.addEventListener("keydown", escape, true);
    return () => {
      window.removeEventListener("pointerdown", away, true);
      window.removeEventListener("keydown", escape, true);
    };
  });
  let address = $state("");
  let editing = $state(false);
  /** The click that focused the box; its mouseup would otherwise undo select-all. */
  let focusClick = false;
  /** The last mousedown was that focusing click. */
  let justFocused = false;

  /**
   * Click handling: the first click selects the whole address. A second click
   * places the cursor, even a quick one, which the system counts as a
   * double-click and would turn into a word selection.
   */
  function pressAddress(e: MouseEvent) {
    const box = e.currentTarget as HTMLInputElement;
    if (document.activeElement !== box) {
      focusClick = justFocused = true;
      return;
    }
    if (justFocused && e.detail === 2) {
      e.preventDefault();
      const at = offsetAt(box, e.clientX);
      box.setSelectionRange(at, at);
    }
    justFocused = false;
  }

  /** The text position nearest to `x` in a one-line box, measured with the box's own font. */
  function offsetAt(box: HTMLInputElement, x: number): number {
    const style = getComputedStyle(box);
    const pen = document.createElement("canvas").getContext("2d");
    if (!pen) return box.value.length;
    pen.font = `${style.fontStyle} ${style.fontWeight} ${style.fontSize} ${style.fontFamily}`;
    const target = x - box.getBoundingClientRect().left - parseFloat(style.paddingLeft) + box.scrollLeft;
    let before = 0;
    for (let i = 1; i <= box.value.length; i++) {
      const width = pen.measureText(box.value.slice(0, i)).width;
      if (width >= target) return target - before < width - target ? i - 1 : i;
      before = width;
    }
    return box.value.length;
  }

  // A new empty tab puts the cursor in the address box.
  let addressBox = $state<HTMLInputElement>();
  $effect(() => {
    if (chat.focusAddress && addressBox) addressBox.focus();
  });

  // The address follows the page, except while the user types in it.
  $effect(() => {
    const url = page?.url;
    if (!editing) address = url ?? "";
  });

  async function go(e: KeyboardEvent) {
    const box = e.target as HTMLInputElement;
    if (e.key === "Escape") {
      // Used here: it doesn't also end a full screen panel.
      e.preventDefault();
      address = page?.url ?? "";
      box.blur();
      return;
    }
    if (e.key !== "Enter" || e.isComposing) return;
    e.preventDefault();
    chat.browserProblem = "";
    try {
      await browserNavigate(chat.sessionId, page?.id ?? null, address);
      box.blur();
    } catch (err) {
      chat.browserProblem = String(err);
    }
  }
</script>

<!-- Marked so the tab keys know the browser has the keys (see tabKeys.ts). -->
<div class="row" data-tabs="browser">
  <!-- Before the address, like most browsers. Left out until the tab has
       a page, so an empty tab starts with the address box, not a gap. -->
  {#if page?.url}
    <button
      class="icon reload"
      class:busy={page.loading}
      title="Reload"
      onclick={() => void browserReload(chat.sessionId, page.id).catch(() => {})}
    >
      <BarIcon name="reload" />
    </button>
  {/if}
  <!-- One click selects the whole address, ready to type over or copy. -->
  <input
    class="address"
    bind:this={addressBox}
    bind:value={address}
    onmousedown={pressAddress}
    onmouseup={(e) => {
      if (focusClick) e.preventDefault();
      focusClick = false;
    }}
    onfocus={(e) => {
      editing = true;
      e.currentTarget.select();
    }}
    onblur={() => (editing = false)}
    onkeydown={go}
    spellcheck="false"
    autocomplete="off"
    placeholder="Type a url"
  />
  <div class="size-picker" bind:this={sizeBox}>
    <button
      class="size-chip"
      class:active={sizeOpen || !!page?.width || !!page?.mobile}
      aria-haspopup="menu"
      aria-expanded={sizeOpen}
      title="Viewport size"
      onclick={onToggleSize}
    >
      {sizeLabel} ▾
    </button>
    {#if sizeOpen}
      <div class="size-menu" role="menu">
        {#each presets as preset (preset.id)}
          {@const active = activePresetId === preset.id}
          <button
            class="size-item"
            class:on={active}
            role="menuitemradio"
            aria-checked={active}
            onclick={() => onResize(preset.width, preset.height, preset.mobile)}
          >
            <span class="mark">{active ? "(•)" : "( )"}</span>
            <span class="size-name">{preset.label}</span>
            {#if preset.width}
              <span class="dims">{preset.width}×{preset.height}</span>
            {/if}
          </button>
        {/each}
        <div class="size-sep"></div>
        {#if page?.width && page?.height}
          <button
            class="size-item"
            role="menuitem"
            onclick={() => page?.width && page?.height && onResize(page.height, page.width, page.mobile ?? false)}
          >
            <span class="mark">⇄  </span>
            <span class="size-name">rotate</span>
            <span class="dims">{page.height}×{page.width}</span>
          </button>
        {/if}
        <button
          class="size-item"
          class:on={!!page?.mobile}
          role="menuitemcheckbox"
          aria-checked={!!page?.mobile}
          onclick={() => onResize(page?.width ?? null, page?.height ?? null, !(page?.mobile ?? false))}
        >
          <span class="mark">{page?.mobile ? "[x]" : "[ ]"}</span>
          <span class="size-name">mobile</span>
        </button>
      </div>
    {/if}
  </div>
  <button
    class="icon"
    class:off={!page?.url}
    title="Open in browser"
    onclick={() => page?.url && void openUrl(page.url).catch(() => {})}
  >
    <BarIcon name="external" />
  </button>
</div>

<style>
  .row {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    gap: 2ch;
    padding: calc(var(--gap) * 0.5) var(--pad-x);
    border-bottom: 1px solid var(--line);
    color: var(--faint);
  }
  button:hover {
    color: var(--fg);
  }
  .icon {
    display: flex;
  }
  .size-picker {
    position: relative;
    flex-shrink: 0;
  }
  .size-chip {
    display: block;
    white-space: nowrap;
    color: var(--faint);
    font-size: var(--meta-size, inherit);
  }
  .size-chip.active {
    color: var(--accent);
  }
  .size-menu {
    position: absolute;
    top: calc(100% + var(--gap) * 0.4);
    right: 0;
    z-index: 20;
    min-width: 24ch;
    display: flex;
    flex-direction: column;
    padding: calc(var(--gap) * 0.4) 0;
    background: var(--panel);
    border: 1px solid var(--line);
    white-space: nowrap;
    font-size: var(--meta-size, inherit);
  }
  .size-item {
    display: flex;
    align-items: baseline;
    gap: 1.5ch;
    padding: 0 2ch;
    text-align: left;
    color: var(--dim);
  }
  .size-item:hover {
    color: var(--fg);
    background: var(--line);
  }
  .size-item.on {
    color: var(--bright);
  }
  .mark {
    width: 3ch;
    flex-shrink: 0;
    color: var(--faint);
    white-space: pre;
  }
  .size-item.on .mark {
    color: var(--accent);
  }
  .size-name {
    flex: 1;
  }
  .dims {
    color: var(--faint);
  }
  .size-sep {
    margin: calc(var(--gap) * 0.4) 0;
    border-top: 1px solid var(--line);
  }
  .icon.off {
    visibility: hidden;
  }
  /* Turns while the page loads. */
  .reload.busy :global(svg) {
    animation: turn 0.9s linear infinite;
  }
  @keyframes turn {
    to {
      transform: rotate(360deg);
    }
  }
  /* Fills the row up to the buttons, so anywhere there is clickable. A long
     address is cut short with an ellipsis. */
  .address {
    flex: 1;
    min-width: 12ch;
    text-overflow: ellipsis;
    border: 0;
    outline: 0;
    padding: 0;
    background: transparent;
    color: var(--dim);
    caret-color: var(--accent);
  }
  .address:focus {
    color: var(--bright);
  }
  .address::placeholder {
    color: var(--faint);
  }
</style>
