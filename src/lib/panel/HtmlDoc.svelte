<script lang="ts">
  // An HTML doc, shown as the live page it is: its styles apply and its
  // scripts run. Looked at, not edited: the agent changes the file, and the
  // page is loaded again.
  //
  // The page is a stranger to the app. It runs in a sandboxed frame, loaded
  // from the app's page server (pages.rs), which Tauri counts as an outside
  // website and refuses every command. All the frame and the app share is
  // messages, with a helper the server puts in each page (page_helper.js):
  // the page says what is selected and which keys and links were pressed; the
  // app says what to find and which text has comments. Anything the page
  // says is checked as a stranger's word: it is the page's own scripts that
  // could be saying it.
  import { onDestroy, onMount, untrack } from "svelte";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import { openPage } from "../ipc";
  import type { Searcher } from "../find";
  import type { DocComment, PageSpot } from "../chat/comments";
  import { PageComments, type Box, type Lines, type Spot } from "../chat/pageComments";
  import type { PageProbe } from "../state/chat.svelte";

  let {
    path,
    text,
    comments,
    oncomments,
    onerror,
    onprobe,
  }: {
    path: string;
    /** The file's text as last read: the page is loaded again when it changes. */
    text: string;
    comments: DocComment[];
    /** The list after a comment is added, or its text moves or goes. */
    oncomments: (list: DocComment[]) => void;
    onerror: (text: string) => void;
    /** Self-test only: a way to drive the page, while it is on show. */
    onprobe?: (probe: PageProbe | null) => void;
  } = $props();

  let frame = $state<HTMLIFrameElement>();
  /** The page's address on the app's server. */
  let url = $state("");
  /** Counts loads: a new frame each time, so the file is loaded again. */
  let loads = $state(0);
  /** The helper in the page has said it is there, since the last load. */
  let ready = false;
  let windows: PageComments | undefined;
  /** How far the page is scrolled, as it last said; and where to put it back after a reload. */
  let scroll = { x: 0, y: 0 };
  let restore: { x: number; y: number } | null = null;

  onMount(() => {
    openPage(path)
      .then((address) => (url = address))
      .catch((e) => onerror(`Couldn't show ${path}: ${e}`));
  });

  // The file changed (the agent wrote it): the page is loaded again, where it was.
  let loaded: string | undefined;
  $effect(() => {
    const now = text;
    untrack(() => {
      if (loaded !== undefined && now !== loaded && url) {
        restore = { ...scroll };
        ready = false;
        windows?.reset();
        loads++;
      }
      loaded = now;
    });
  });

  function say(type: string, data: Record<string, unknown> = {}) {
    frame?.contentWindow?.postMessage({ tilde: "page", type, ...data }, "*");
  }

  // ---- What the page may say: each value checked ----

  const str = (v: unknown, most: number): string | null => (typeof v === "string" && v.length <= most ? v : null);
  const place = (v: unknown): number | null => (typeof v === "number" && Number.isInteger(v) && v >= 0 ? v : null);
  const num = (v: unknown): number | null => (typeof v === "number" && Number.isFinite(v) ? v : null);

  function boxOf(v: unknown): Box | null {
    const b = v as Partial<Box> | null;
    if (!b || typeof b !== "object") return null;
    const [top, bottom, left, right] = [num(b.top), num(b.bottom), num(b.left), num(b.right)];
    return top === null || bottom === null || left === null || right === null ? null : { top, bottom, left, right };
  }

  function linesOf(v: unknown): Lines | null {
    const l = v as { first?: unknown; last?: unknown } | null;
    const first = boxOf(l?.first);
    const last = boxOf(l?.last);
    return first && last ? { first, last } : null;
  }

  function spotOf(v: unknown): Spot | null {
    const s = v as Record<string, unknown> | null;
    if (!s || typeof s !== "object") return null;
    const from = place(s.from);
    const to = place(s.to);
    const quote = str(s.quote, 4000);
    const page: PageSpot = {
      element: str(s.element, 200) ?? "",
      inside: str(s.inside, 600) ?? "",
      lead: str(s.lead, 4000) ?? "",
      before: str(s.before, 200) ?? "",
      after: str(s.after, 200) ?? "",
      nth: place(s.nth) ?? 0,
      of: place(s.of) ?? 0,
    };
    return from === null || to === null || to <= from || !quote?.trim() ? null : { from, to, quote, page };
  }

  // ---- Keys and links the page passes on ----

  /** The app's own keys (with Cmd or Ctrl) a page passes on; Escape goes too. Keep in step with page_helper.js. */
  const APP_KEYS = new Set(["f", "g", "n", ",", "s", "y", "w", "t", "enter", "tab", "[", "]", "{", "}", "pageup", "pagedown"]);

  function passKey(m: Record<string, unknown>) {
    const key = str(m.key, 20);
    if (!key || !frame) return;
    const named = key.toLowerCase();
    const mod = m.metaKey === true || m.ctrlKey === true;
    if (named === "escape" ? mod : !mod || !APP_KEYS.has(named)) return;
    // Cmd+Enter on selected text opens a comment, as in a markdown doc.
    if (named === "enter") {
      windows?.start();
      return;
    }
    // From the frame up, as if it were pressed there: the app's own handlers hear it.
    frame.dispatchEvent(
      new KeyboardEvent("keydown", {
        key,
        code: str(m.code, 20) ?? "",
        metaKey: m.metaKey === true,
        ctrlKey: m.ctrlKey === true,
        shiftKey: m.shiftKey === true,
        altKey: m.altKey === true,
        bubbles: true,
        cancelable: true,
      }),
    );
  }

  let lastLink = 0;
  /** A link out of the page opens in the browser. At most one a second: a page can ask without a click. */
  function openLink(href: string | null) {
    if (!href || !/^(https?|mailto):/i.test(href)) return;
    const now = Date.now();
    if (now - lastLink < 1000) return;
    lastLink = now;
    void openUrl(href);
  }

  // ---- Marks: the comments' text, and find's matches, in the app's colours ----

  function sayLook() {
    const style = getComputedStyle(document.documentElement);
    const colour = (name: string) => style.getPropertyValue(name).trim();
    const tint = (c: string, share: number) => `color-mix(in srgb, ${c} ${share}%, transparent)`;
    const [yellow, accent, faint, bg] = [colour("--yellow"), colour("--accent"), colour("--faint"), colour("--bg")];
    if (!yellow || !accent) return;
    say("look", { find: tint(yellow, 30), findCurrent: yellow, findText: bg, comment: tint(accent, 22), sent: tint(faint, 30), line: accent });
  }

  function sayMarks() {
    if (!ready) return;
    const marks = comments.filter((c) => c.from >= 0).map((c) => ({ id: c.id, from: c.from, quote: c.quote, sent: !!c.sentWith }));
    say("marks", { marks });
  }

  $effect(() => {
    // Read here, so a change to any comment runs this again.
    void $state.snapshot(comments);
    untrack(sayMarks);
  });

  /** The page found some comments' text somewhere else, or not at all. */
  function marked(m: Record<string, unknown>) {
    const moved = Array.isArray(m.moved) ? m.moved : [];
    const gone = new Set(Array.isArray(m.gone) ? m.gone.filter((id): id is string => typeof id === "string") : []);
    let changed = false;
    const next = comments.map((c) => {
      if (gone.has(c.id) && c.from >= 0) {
        changed = true;
        return { ...c, from: -1, to: -1 };
      }
      const to = moved.find((x) => x && typeof x === "object" && (x as { id?: unknown }).id === c.id) as { from?: unknown; to?: unknown } | undefined;
      const from = place(to?.from);
      const end = place(to?.to);
      if (from === null || end === null || end <= from || (from === c.from && end === c.to)) return c;
      changed = true;
      return { ...c, from, to: end };
    });
    if (changed) oncomments(next);
  }

  /** Shows a comment from the list: its text scrolled into view in the page, lit for a moment. */
  export function focusComment(id: string): void {
    say("show-mark", { id });
  }

  // ---- Find (Cmd+F): the page searches itself ----

  let asked = 0;
  const waiting = new Map<number, (count: number) => void>();
  /** Told when the page changes under an open find box. */
  let findChanged: (() => void) | null = null;

  export function searcher(): Searcher {
    return {
      search(query) {
        const seq = ++asked;
        return new Promise<number>((resolve) => {
          waiting.set(seq, resolve);
          say("find", { seq, query });
          // A page that never answers (still loading, or gone elsewhere) has no matches.
          setTimeout(() => {
            if (waiting.delete(seq)) resolve(0);
          }, 1500);
        });
      },
      show(i) {
        say("find-show", { i });
      },
      clear() {
        say("find-clear");
      },
      watch(changed) {
        findChanged = changed;
        say("find-watch", { on: true });
        return () => {
          findChanged = null;
          say("find-watch", { on: false });
        };
      },
    };
  }

  // ---- The page's side ----

  function onMessage(e: MessageEvent) {
    if (!frame || e.source !== frame.contentWindow) return;
    const m = e.data as Record<string, unknown> | null;
    if (!m || typeof m !== "object" || m.tilde !== "page") return;
    switch (m.type) {
      case "ready":
        ready = true;
        for (const tell of onReady.splice(0)) tell();
        sayLook();
        sayMarks();
        if (restore) say("scroll-to", restore);
        restore = null;
        if (findChanged) {
          say("find-watch", { on: true });
          findChanged();
        }
        break;
      case "selection": {
        const spot = spotOf(m.spot);
        windows?.selection(spot, spot ? linesOf(m.spot) : null);
        if (spot) for (const tell of onSpot.splice(0)) tell(spot);
        break;
      }
      case "place":
        windows?.moved(linesOf(m));
        break;
      case "marked":
        marked(m);
        break;
      case "key":
        passKey(m);
        break;
      case "pointer":
        // A press in the page is a press on the panel: menus close, and find opens here next.
        frame.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
        break;
      case "link":
        openLink(str(m.href, 2000));
        break;
      case "found": {
        const seq = num(m.seq);
        const resolve = seq === null ? undefined : waiting.get(seq);
        if (seq !== null && resolve) {
          waiting.delete(seq);
          resolve(place(m.count) ?? 0);
        }
        break;
      }
      case "changed":
        findChanged?.();
        break;
      case "scroll": {
        const [x, y] = [num(m.x), num(m.y)];
        if (x !== null && y !== null) scroll = { x, y };
        break;
      }
    }
  }

  $effect(() => {
    if (!frame) return;
    const pane = frame;
    windows = new PageComments(pane, say, (comment) => {
      oncomments([...untrack(() => $state.snapshot(comments)), { id: crypto.randomUUID(), ...comment }]);
    });
    window.addEventListener("message", onMessage);
    window.addEventListener("tilde-look", sayLook);
    return () => {
      window.removeEventListener("message", onMessage);
      window.removeEventListener("tilde-look", sayLook);
      windows?.destroy();
      windows = undefined;
    };
  });

  // ---- Self-test (see runSelfTest in App.svelte) ----

  const onReady: (() => void)[] = [];
  const onSpot: ((spot: Spot) => void)[] = [];
  /** Waits for `told` to be called, at most `ms`. */
  const within = <T,>(ms: number, wait: (told: (value: T) => void) => void) =>
    new Promise<T | null>((resolve) => {
      wait(resolve);
      setTimeout(() => resolve(null), ms);
    });

  const probe: PageProbe = {
    async ready() {
      return ready || (await within<true>(10_000, (told) => onReady.push(() => told(true)))) === true;
    },
    find: (query) => Promise.resolve(searcher().search(query)),
    async comment(quote, text) {
      const spot = await within<Spot>(3000, (told) => {
        onSpot.push(told);
        say("select", { quote });
      });
      if (!spot) return null;
      // The button is placed a frame after the page says where the text is
      // (never, in a window behind another, which draws no frames).
      await within<true>(500, (told) => requestAnimationFrame(() => requestAnimationFrame(() => told(true))));
      const button = document.querySelector<HTMLElement>(".chat-comment-layer .cm-comment-plus")?.getBoundingClientRect();
      const pane = frame?.getBoundingClientRect();
      oncomments([...$state.snapshot(comments), { id: crypto.randomUUID(), ...spot, text }]);
      windows?.reset();
      say("unselect");
      return { element: spot.page.element, inside: spot.page.inside, button: !!button && !!pane && button.top >= pane.top && button.bottom <= pane.bottom + 40 && button.left >= pane.left && button.right <= pane.right };
    },
  };
  onMount(() => {
    onprobe?.(probe);
    return () => onprobe?.(null);
  });

  onDestroy(() => {
    for (const resolve of waiting.values()) resolve(0);
    waiting.clear();
  });
</script>

{#if url}
  {#key loads}
    <!-- Never allow-same-origin or allow-top-navigation here: see SANDBOX in pages.rs. -->
    <iframe
      bind:this={frame}
      class="page"
      title={path.split(/[\\/]/).pop()}
      src={url}
      sandbox="allow-scripts allow-forms"
      referrerpolicy="no-referrer"
    ></iframe>
  {/key}
{/if}

<style>
  /* A page with no background of its own is on white, as in a browser. */
  .page {
    flex: 1;
    width: 100%;
    min-height: 0;
    border: 0;
    display: block;
    background: #fff;
    color-scheme: light;
  }
  /* Dragging the panel's edge: the frame would take the pointer as it crosses. */
  :global(.resizing) .page {
    pointer-events: none;
  }
</style>
