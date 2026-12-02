// Find in page (Cmd+F): one small box, in whichever view the user was last
// in: the chat, a side chat, or a doc. Each view with a box registers a spot;
// Cmd+F opens the spot nearest to where the user last clicked or typed.

/** What a find box searches. */
export interface Searcher {
  /** Marks every match of `query` (any case); returns how many. */
  search(query: string): number | Promise<number>;
  /** Lights match `i` and scrolls it into view. */
  show(i: number): void | Promise<void>;
  /** Takes all the marks away. */
  clear(): void;
  /** Hears when the text changes under the box; returns a way to stop. */
  watch?(changed: () => void): () => void;
  /** Escape on match `i`: true if the searcher put the cursor somewhere itself. */
  finish?(i: number): boolean;
}

export type Spot = {
  root: HTMLElement;
  /** The main chat: the pick when nothing nearer has one. */
  main?: boolean;
  /** An overlay (Settings / Preferences): takes Cmd+F over everything underneath. */
  modal?: boolean;
  open: () => void;
  close: () => void;
};

const spots = new Set<Spot>();
let shown: Spot | null = null;
let last: Node | null = null;

if (typeof window !== "undefined") {
  const note = (e: Event) => {
    if (e.target instanceof Node) last = e.target;
  };
  window.addEventListener("pointerdown", note, true);
  window.addEventListener("focusin", note, true);
}

export function addSpot(spot: Spot): () => void {
  spots.add(spot);
  return () => {
    spots.delete(spot);
    if (shown === spot) shown = null;
  };
}

/** Marks `spot` as the open box, closing any other: one is open at a time. */
export function opened(spot: Spot): void {
  if (shown && shown !== spot) shown.close();
  shown = spot;
}

export function closed(spot: Spot): void {
  if (shown === spot) shown = null;
  // The box is about to go, and with it the last place clicked or typed in.
  // Point back at the view it searched, so Cmd+F opens it there again.
  const at = last instanceof Element ? last : (last?.parentElement ?? null);
  if (!last?.isConnected || at?.closest(".find-bar")) last = spot.root;
}

/**
 * Cmd+F: opens the box nearest to where the user last was. From that place
 * outward, the first element holding a spot wins (the main chat on a tie),
 * so the message box finds in the chat above it. When a modal spot (Settings
 * or Preferences) is mounted, only modal spots participate. False if none.
 */
export function openFind(): boolean {
  const live = [...spots].filter((s) => s.root.isConnected);
  if (!live.length) return false;
  const modals = live.filter((s) => s.modal);
  const pool = modals.length ? modals : live;
  const from = last?.isConnected ? last : null;
  for (let at: Node | null = from; at; at = at.parentNode) {
    const near = pool.filter((s) => at!.contains(s.root));
    if (near.length) {
      (near.find((s) => s.main) ?? near[0]).open();
      return true;
    }
  }
  const pick = pool.find((s) => s.main) ?? (modals.length ? pool[0] : undefined);
  if (!pick) return false;
  pick.open();
  return true;
}

/** Opens the find box registered on or inside `root`. False if none. */
export function openFindIn(root: HTMLElement | null): boolean {
  if (!root) return false;
  const match = [...spots].find((s) => s.root.isConnected && (s.root === root || root.contains(s.root)));
  if (!match) return false;
  match.open();
  return true;
}

/** Closes whichever find box is open; true if one was open. */
export function closeFind(): boolean {
  if (!shown) return false;
  shown.close();
  return true;
}

/** Where `query` (lowercased) is in `text` (lowercased), start positions. */
export function matchesIn(text: string, query: string): number[] {
  const out: number[] = [];
  if (!query) return out;
  for (let i = text.indexOf(query); i >= 0; i = text.indexOf(query, i + query.length)) out.push(i);
  return out;
}

// The page's find marks. Kept as one pair, registered once, and changed in
// place: WebKit redraws the text when ranges are added to or taken out of a
// highlight, but not always when a whole highlight is dropped from the
// registry, which left old marks on screen until they scrolled away.
let marks: { all: Highlight; current: Highlight } | null = null;
function findMarks(): typeof marks {
  if (marks || typeof CSS === "undefined" || !("highlights" in CSS)) return marks;
  marks = { all: new Highlight(), current: new Highlight() };
  CSS.highlights.set("find", marks.all);
  CSS.highlights.set("find-current", marks.current);
  return marks;
}

/**
 * Searches the text drawn under `root` (which scrolls), marked with the
 * browser's highlights so the page itself is never changed. Text out of
 * sight (a closed fold, a comment's window) is skipped.
 */
export function domSearcher(root: HTMLElement): Searcher {
  // The text on show, gathered once and kept while the page doesn't change
  // (see watch), so each letter typed doesn't walk a long page again.
  let gathered: { nodes: Text[]; starts: number[]; index: Map<Text, number>; text: string; lower: string } | null = null;
  let watching = false;
  /** Where each match starts in the gathered text; every match is counted. */
  let found: number[] = [];
  let length = 0;
  let current = -1;
  /** Ranges made so far, by match; only matches near the screen get one. */
  let made = new Map<number, Range>();
  /** The matches marked on the page now. */
  let marked = new Set<number>();
  let scrollFrame = 0;

  const visible = (node: Node): boolean => {
    const el = node.parentElement;
    // Line numbers and +/− signs in a diff aren't part of the code.
    if (!el || el.closest(".find-bar, .cm-comment-window, .diff-num, .diff-sign, script, style")) return false;
    const fold = el.closest("details:not([open])");
    if (fold && !el.closest("summary")) return false;
    return el.checkVisibility?.() ?? true;
  };

  function gather() {
    if (gathered && watching) return gathered;
    const nodes: Text[] = [];
    const starts: number[] = [];
    const index = new Map<Text, number>();
    let text = "";
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    for (let n = walker.nextNode(); n; n = walker.nextNode()) {
      const value = n.nodeValue ?? "";
      if (!value || !visible(n)) continue;
      index.set(n as Text, nodes.length);
      nodes.push(n as Text);
      starts.push(text.length);
      text += value;
    }
    gathered = { nodes, starts, index, text, lower: text.toLowerCase() };
    return gathered;
  }

  /** The text node and offset at a place in the gathered text. */
  function at(pos: number): [Text, number] {
    const { nodes, starts } = gathered!;
    let lo = 0;
    let hi = starts.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (starts[mid] <= pos) lo = mid;
      else hi = mid - 1;
    }
    return [nodes[lo], pos - starts[lo]];
  }

  function rangeOf(i: number): Range | null {
    if (!gathered || i < 0 || i >= found.length) return null;
    let range = made.get(i);
    if (!range) {
      range = document.createRange();
      range.setStart(...at(found[i]));
      // The end is inside the match's last letter's node.
      const [endNode, endOffset] = at(found[i] + length - 1);
      range.setEnd(endNode, endOffset + 1);
      made.set(i, range);
    }
    return range;
  }

  /** Where in the gathered text the point on screen is; null off the text. */
  function placeAt(x: number, y: number): number | null {
    if (!gathered) return null;
    const caret = document.caretRangeFromPoint?.(x, y);
    const node = caret?.startContainer;
    if (!caret || !node || !root.contains(node)) return null;
    const k = node instanceof Text ? gathered.index.get(node) : undefined;
    if (k !== undefined) return gathered.starts[k] + caret.startOffset;
    // Not on gathered text (a line number, padding): the first text after it.
    const ref = node.childNodes[caret.startOffset] ?? node;
    const { nodes, starts } = gathered;
    let lo = 0;
    let hi = nodes.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      const n = nodes[mid];
      if (n === ref || ref.compareDocumentPosition(n) & Node.DOCUMENT_POSITION_FOLLOWING) hi = mid;
      else lo = mid + 1;
    }
    return lo < nodes.length ? starts[lo] : gathered.text.length;
  }

  /** The first match starting at or after `pos`. */
  function firstFrom(pos: number): number {
    let lo = 0;
    let hi = found.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (found[mid] < pos) lo = mid + 1;
      else hi = mid;
    }
    return lo;
  }

  // At most this many marks are on the page at once.
  const MAX_MARKS = 1500;

  /**
   * Marks the matches on screen and half a screen either side, and takes
   * the marks off the rest. Many thousands of marks make each letter typed
   * and each scroll slow to draw; the count still covers every match.
   */
  function markNearby() {
    const hl = findMarks();
    if (!hl) return;
    const want = new Set<number>();
    if (found.length) {
      const box = root.getBoundingClientRect();
      const top = Math.max(box.top, 0) + 4;
      const bottom = Math.min(box.bottom, window.innerHeight) - 4;
      const places: number[] = [];
      // Two across, as a split diff has two columns of text side by side.
      for (const x of [box.left + box.width * 0.25, box.left + box.width * 0.75]) {
        for (const y of [top, bottom]) {
          const place = placeAt(x, y);
          if (place !== null) places.push(place);
        }
      }
      let from: number;
      let to: number;
      if (places.length) {
        const lo = Math.min(...places);
        const hi = Math.max(...places);
        const pad = Math.max(1500, (hi - lo) / 2);
        from = firstFrom(lo - pad);
        to = firstFrom(hi + pad);
      } else {
        // Nothing to go by: the matches around the current one.
        from = Math.max(0, current - MAX_MARKS / 2);
        to = from + MAX_MARKS;
      }
      // Too many on one screen: keep the ones around the screen's middle.
      if (to - from > MAX_MARKS) {
        const mid = (from + to) >> 1;
        from = mid - MAX_MARKS / 2;
        to = from + MAX_MARKS;
      }
      for (let i = Math.max(0, from); i < Math.min(to, found.length); i++) want.add(i);
      if (current >= 0) want.add(current);
    }
    for (const i of marked) {
      if (!want.has(i)) {
        const range = made.get(i);
        if (range) hl.all.delete(range);
      }
    }
    for (const i of want) {
      if (!marked.has(i)) {
        const range = rangeOf(i);
        if (range) hl.all.add(range);
      }
    }
    marked = want;
  }

  // Heard from anything that scrolls it: the view itself or a box around it.
  const onScroll = (e: Event) => {
    const by = e.target;
    if (!(by instanceof Node) || !(by === root || by.contains(root) || root.contains(by))) return;
    if (scrollFrame) return;
    scrollFrame = requestAnimationFrame(() => {
      scrollFrame = 0;
      markNearby();
    });
  };

  function reset() {
    found = [];
    current = -1;
    made = new Map();
    marked = new Set();
    if (scrollFrame) cancelAnimationFrame(scrollFrame);
    scrollFrame = 0;
    window.removeEventListener("scroll", onScroll, true);
    marks?.current.clear();
    marks?.all.clear();
  }

  return {
    search(query) {
      reset();
      length = query.length;
      const q = query.toLowerCase();
      if (q) {
        const { text, lower } = gather();
        // Lowercasing changed a length (rare letters): match as typed instead.
        const same = lower.length === text.length;
        found = matchesIn(same ? lower : text, same ? q : query);
        length = q.length;
        window.addEventListener("scroll", onScroll, { capture: true, passive: true });
        markNearby();
      }
      return found.length;
    },
    show(i) {
      const range = rangeOf(i);
      if (!range) return;
      current = i;
      const hl = findMarks();
      if (hl) {
        hl.current.clear();
        hl.current.add(range);
      }
      // Blocks off screen are sized roughly until drawn, so measure again once
      // the first jump has drawn them.
      const center = () => {
        const box = root.getBoundingClientRect();
        const rect = range.getBoundingClientRect();
        if (rect.top < box.top + 40 || rect.bottom > box.bottom - 40) {
          root.scrollTop += rect.top - box.top - box.height / 2;
        }
      };
      center();
      requestAnimationFrame(() => {
        center();
        markNearby();
      });
    },
    clear() {
      reset();
      gathered = null;
    },
    watch(changed) {
      let timer: ReturnType<typeof setTimeout> | undefined;
      const observer = new MutationObserver((records) => {
        // The box's own count changing is not the page changing.
        if (records.every((r) => (r.target as Element).closest?.(".find-bar") || r.target.parentElement?.closest(".find-bar"))) return;
        gathered = null;
        clearTimeout(timer);
        timer = setTimeout(changed, 200);
      });
      observer.observe(root, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ["open"] });
      watching = true;
      return () => {
        watching = false;
        gathered = null;
        clearTimeout(timer);
        observer.disconnect();
      };
    },
  };
}
