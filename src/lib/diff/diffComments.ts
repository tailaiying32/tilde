// Drag-select comments for the Changes view (diff hunks, removed lines, and
// full-file editors). Reuses the exact floating window, "+ comment" button,
// hover-to-open, and Cmd+Enter mechanics from commentBox.ts / chatComments.ts.

import { action, commentBox, el, hangSide, HoverIntent, mountLook, type CommentBox } from "../chat/commentBox";
import type { DiffComment } from "../chat/comments";
import type { Chat } from "../state/chat.svelte";

const SCOPE = ":is(.diff-comment-layer, .diff-comments)";
const MAC = typeof navigator !== "undefined" && /Mac/.test(navigator.userAgent);

type Spot = {
  path: string;
  side: "new" | "old";
  startLine: number;
  endLine: number;
  quote: string;
  /** Where the text was when picked, and the text itself, to follow it as the page scrolls. */
  rect: DOMRect;
  range: Range;
};

/** `left` and `right` are the ends of the text on its last line. */
type Anchor = { top: number; bottom: number; left: number; right: number };

type Shown = {
  key: string;
  dom: HTMLElement;
  place: () => void;
  destroy: () => void;
};

/** Resolves the 1-based line number of a DOM node inside a diff or editor. */
function lineOfNode(node: Node | null, sideEl: HTMLElement): number | null {
  const elem = node instanceof Element ? node : node?.parentElement;
  if (!elem) return null;
  const direct = elem.closest<HTMLElement>("[data-line]");
  if (direct && sideEl.contains(direct)) {
    const n = Number(direct.dataset.line);
    if (Number.isFinite(n) && n > 0) return n;
  }
  const cmLine = elem.closest<HTMLElement>(".cm-line");
  if (cmLine && sideEl.contains(cmLine)) {
    const cmContent = cmLine.closest<HTMLElement>(".cm-content");
    const base = Number(sideEl.dataset.startLine || "1");
    if (cmContent) {
      let idx = 0;
      for (const child of cmContent.children) {
        if (child === cmLine) return base + idx;
        if (child.classList.contains("cm-line")) idx++;
      }
    }
  }
  return null;
}

export class DiffCommentsController {
  private layer: HTMLElement;
  private shown: Shown | null = null;
  private plus: Spot | null = null;
  private input: (Spot & { n: number }) | null = null;
  private inputs = 0;
  private held: string | null = null;
  private hovered: string | null = null;
  private hover: HoverIntent;
  private pressing = false;
  private frame = 0;
  private buttonWidth = 0;

  constructor(
    private chat: Chat,
    private scroller: HTMLElement,
    private ensureFileVisible?: (path: string) => void,
    /** Whether new comments can be left on what is showing. */
    private canComment: () => boolean = () => true,
  ) {
    mountLook(SCOPE, "diff-comment-look");
    this.layer = el("div", "diff-comment-layer");
    document.body.append(this.layer);
    this.hover = new HoverIntent(
      () => this.hovered,
      (id) => {
        this.hovered = id;
        this.sync();
      },
    );

    document.addEventListener("selectionchange", this.onSelection);
    this.scroller.addEventListener("mousedown", this.onDown);
    window.addEventListener("mouseup", this.onUp, true);
    window.addEventListener("keydown", this.onKey, true);
    this.scroller.addEventListener("mousemove", this.onMove);
    this.scroller.addEventListener("mouseleave", this.onLeave);
    this.scroller.addEventListener("click", this.onClick);
    this.scroller.addEventListener("scroll", this.schedulePlace, { passive: true });
    window.addEventListener("resize", this.schedulePlace);
  }

  /** Re-syncs the open floating window if comments changed externally. */
  update(): void {
    if (this.hovered && !this.chat.diffComments.some((c) => c.id === this.hovered)) {
      this.hovered = null;
    }
    if (this.held && !this.chat.diffComments.some((c) => c.id === this.held)) {
      this.held = null;
    }
    this.sync();
  }

  /** Scrolls to a comment's file/line and opens its floating popup window. */
  jump(id: string): void {
    const comment = this.chat.diffComments.find((c) => c.id === id);
    if (!comment) return;
    this.ensureFileVisible?.(comment.path);
    requestAnimationFrame(() => {
      const target = this.findCommentAnchor(comment);
      if (target) {
        target.scrollIntoView({ block: "center", behavior: "instant" });
      }
      this.plus = null;
      this.input = null;
      this.hovered = id;
      this.held = id;
      this.sync();
    });
  }

  private findCommentAnchor(c: DiffComment): HTMLElement | null {
    // Prefer an exact marked comment badge/line if present.
    const byId = this.scroller.querySelector<HTMLElement>(`[data-diff-comment="${CSS.escape(c.id)}"]`);
    if (byId) return byId;
    const files = this.scroller.querySelectorAll<HTMLElement>(`[data-diff-file="${CSS.escape(c.path)}"]`);
    for (const fileEl of files) {
      const sideEls = fileEl.querySelectorAll<HTMLElement>(`[data-diff-side="${c.side}"]`);
      for (const sideEl of sideEls) {
        const direct = sideEl.querySelector<HTMLElement>(`[data-line="${c.startLine}"]`);
        if (direct) return direct;
        const base = Number(sideEl.dataset.startLine || "0");
        if (base > 0) {
          const lines = sideEl.querySelectorAll<HTMLElement>(".cm-line");
          const idx = c.startLine - base;
          if (idx >= 0 && idx < lines.length) return lines[idx];
        }
      }
    }
    return files[0] ?? null;
  }

  private selectionSpot(): Spot | null {
    if (!this.canComment()) return null;
    const sel = document.getSelection();
    if (!sel || sel.isCollapsed || sel.rangeCount === 0) return null;
    const quote = sel.toString().trim();
    if (!quote) return null;
    const range = sel.getRangeAt(0);
    const startElem =
      range.startContainer instanceof Element ? range.startContainer : range.startContainer.parentElement;
    const endElem =
      range.endContainer instanceof Element ? range.endContainer : range.endContainer.parentElement;
    if (!startElem || !endElem) return null;
    if (!this.scroller.contains(startElem) || !this.scroller.contains(endElem)) return null;
    if (startElem.closest(".cm-comment-window") || startElem.closest(".diff-comment-layer")) return null;

    const sideEl = startElem.closest<HTMLElement>("[data-diff-side]");
    const endSideEl = endElem.closest<HTMLElement>("[data-diff-side]");
    if (!sideEl || !endSideEl || sideEl !== endSideEl) return null;

    const fileEl = sideEl.closest<HTMLElement>("[data-diff-file]");
    const path = fileEl?.dataset.diffFile;
    const side = sideEl.dataset.diffSide === "old" ? "old" : "new";
    if (!path) return null;

    const l1 = lineOfNode(range.startContainer, sideEl);
    const l2 = lineOfNode(range.endContainer, sideEl);
    const startLine = Math.min(l1 ?? l2 ?? 1, l2 ?? l1 ?? 1);
    const endLine = Math.max(l1 ?? l2 ?? startLine, l2 ?? l1 ?? startLine);

    const rect = range.getBoundingClientRect();
    if (rect.width === 0 && rect.height === 0) return null;
    return { path, side, startLine, endLine, quote, rect, range: range.cloneRange() };
  }

  private onDown = (e: MouseEvent) => {
    if ((e.target as HTMLElement | null)?.closest(".diff-comment-layer")) return;
    this.pressing = true;
    this.plus = null;
    this.sync();
  };

  private onUp = () => {
    if (!this.pressing) return;
    this.pressing = false;
    this.readSelection();
  };

  private onSelection = () => {
    if (this.pressing) return;
    this.readSelection();
  };

  private readSelection() {
    if (this.input) return;
    const spot = this.selectionSpot();
    this.plus = spot;
    this.sync();
  }

  private onKey = (e: KeyboardEvent) => {
    if (e.key !== "Enter" || !(MAC ? e.metaKey : e.ctrlKey) || e.shiftKey || e.altKey) return;
    if (this.input) return;
    const spot = this.selectionSpot();
    if (!spot) return;
    e.preventDefault();
    e.stopPropagation();
    this.openInput(spot);
  };

  private commentIdAt(target: EventTarget | null): string | null {
    const elem = target instanceof Element ? target : null;
    const marked = elem?.closest<HTMLElement>("[data-diff-comment]");
    if (!marked || !this.scroller.contains(marked)) return null;
    return marked.dataset.diffComment || null;
  }

  private onMove = (e: MouseEvent) => {
    if (this.input || this.held || this.plus) return;
    this.hover.over(this.commentIdAt(e.target));
  };

  private onLeave = () => {
    if (this.held) return;
    this.hover.over(null);
  };

  private onClick = (e: MouseEvent) => {
    if (this.input) return;
    const sel = document.getSelection();
    if (sel && !sel.isCollapsed) return;
    const id = this.commentIdAt(e.target);
    if (!id) return;
    this.hovered = id;
    this.held = id;
    this.sync();
  };

  private openInput(spot: Spot) {
    this.plus = null;
    this.hovered = null;
    this.held = null;
    this.input = { ...spot, n: ++this.inputs };
    this.sync();
  }

  private schedulePlace = () => {
    if (!this.shown || this.frame) return;
    this.frame = requestAnimationFrame(() => {
      this.frame = 0;
      this.shown?.place();
    });
  };

  /**
   * Where a window hangs from: the top of the text's first line, the bottom
   * of its last, and the two ends of the text on that last line. A selection
   * over several lines also covers their numbers and signs, so the start is
   * never left of the code itself.
   */
  private anchorOf(rects: DOMRect[], row: Element | null): Anchor | null {
    const shown = rects.filter((r) => r.width > 0 && r.height > 0);
    if (!shown.length) return null;
    const last = shown[shown.length - 1];
    const line = shown.filter((r) => Math.abs(r.top - last.top) < 2);
    const code = row?.querySelector(".diff-sign")?.getBoundingClientRect().right ?? 0;
    const left = Math.max(code, Math.min(...line.map((r) => r.left)));
    return {
      top: Math.min(...shown.map((r) => r.top)),
      bottom: last.bottom,
      left,
      right: Math.max(left, ...line.map((r) => r.right)),
    };
  }

  private rowOf(node: Node | null): Element | null {
    const elem = node instanceof Element ? node : node?.parentElement;
    return elem?.closest(".cm-line, .diff-row, .diff-del-row, .split-old-row") ?? null;
  }

  /** Where a picked piece of code is now; where it was, if the editor has redrawn it since. */
  private spotAnchor(spot: Spot): Anchor | null {
    const live = this.anchorOf([...spot.range.getClientRects()], this.rowOf(spot.range.endContainer));
    return live ?? { top: spot.rect.top, bottom: spot.rect.bottom, left: spot.rect.left, right: spot.rect.right };
  }

  /** Where a written comment's underlined text is. */
  private commentAnchor(c: DiffComment): Anchor | null {
    const id = CSS.escape(c.id);
    const marks = [
      ...this.scroller.querySelectorAll<HTMLElement>(
        `.cm-comment[data-diff-comment="${id}"], [data-diff-comment="${id}"] .cm-comment`,
      ),
    ];
    if (marks.length) {
      return this.anchorOf(marks.flatMap((m) => [...m.getClientRects()]), this.rowOf(marks[marks.length - 1]));
    }
    const r = this.findCommentAnchor(c)?.getBoundingClientRect();
    return r ? { top: r.top, bottom: r.bottom, left: r.left, right: r.right } : null;
  }

  private placeDom(dom: HTMLElement, anchorRect: () => Anchor | null) {
    // Out of the page's flow first: measured as a block, it would be as wide
    // as the window and get pushed to the left edge.
    dom.style.position = "fixed";
    dom.style.zIndex = "40";
    const r = anchorRect();
    if (!r) {
      dom.style.visibility = "hidden";
      return;
    }
    const scrollerRect = this.scroller.getBoundingClientRect();
    if (r.bottom < scrollerRect.top || r.top > scrollerRect.bottom) {
      dom.style.visibility = "hidden";
      return;
    }
    dom.style.visibility = "";
    const room = { top: Math.max(0, scrollerRect.top), bottom: Math.min(window.innerHeight, scrollerRect.bottom) };
    const { top } = hangSide(dom, r.top, r.bottom, room);
    // By the docs' and the chat's rule: while narrower than the text on that
    // line, its right edge at the text's end; wider, from where the text
    // starts. Never narrower than the button, so the box opens where the
    // button was. Kept inside the pane it belongs to.
    const width = dom.offsetWidth;
    if (!this.buttonWidth && dom.classList.contains("cm-comment-plus")) this.buttonWidth = width;
    const minLeft = Math.max(8, scrollerRect.left);
    const maxLeft = Math.max(minLeft, Math.min(window.innerWidth, scrollerRect.right) - width - 8);
    const hung = Math.max(r.left, r.right - Math.max(width, this.buttonWidth));
    const left = Math.max(minLeft, Math.min(hung, maxLeft));
    dom.style.top = `${Math.round(top)}px`;
    dom.style.left = `${Math.round(left)}px`;
  }

  private sync() {
    let wantKey = "";
    if (this.input) wantKey = `input:${this.input.n}`;
    else if (this.held) wantKey = `comment:${this.held}`;
    else if (this.hovered) wantKey = `comment:${this.hovered}`;
    else if (this.plus) {
      const p = this.plus;
      wantKey = `plus:${p.path}:${p.side}:${p.startLine}:${p.endLine}:${p.quote.slice(0, 32)}`;
    }

    if (this.shown?.key === wantKey) {
      this.shown?.place();
      return;
    }

    this.shown?.destroy();
    this.shown = null;
    if (!wantKey) return;

    if (this.input) {
      const spot = this.input;
      const dom = el("div", "cm-tooltip cm-comment-window cm-comment-input");
      let box: CommentBox | null = null;
      const place = () => this.placeDom(dom, () => this.spotAnchor(spot));
      box = commentBox(
        dom,
        "",
        (typed) => {
          this.input = null;
          if (typed && typed.trim()) {
            this.chat.addDiffComment({
              path: spot.path,
              side: spot.side,
              startLine: spot.startLine,
              endLine: spot.endLine,
              quote: spot.quote,
              text: typed.trim(),
            });
          }
          document.getSelection()?.removeAllRanges();
          this.sync();
        },
        place,
      );
      dom.append(box.box);
      this.layer.append(dom);
      box.mount();
      place();
      box.focus();
      this.shown = {
        key: wantKey,
        dom,
        place,
        destroy: () => {
          box?.destroy();
          dom.remove();
        },
      };
      return;
    }

    if (this.held || this.hovered) {
      const id = (this.held ?? this.hovered)!;
      const comment = this.chat.diffComments.find((c) => c.id === id);
      if (!comment) {
        this.held = null;
        this.hovered = null;
        return;
      }
      const dom = el("div", "cm-tooltip cm-comment-window cm-comment-written");
      dom.addEventListener("mouseenter", () => this.hover.over(id));
      dom.addEventListener("mouseleave", () => {
        if (this.held !== id) this.hover.over(null);
      });
      const anchor = () => this.commentAnchor(comment);
      const place = () => this.placeDom(dom, anchor);
      let box: CommentBox | null = null;
      box = commentBox(
        dom,
        comment.text,
        (typed) => {
          if (typed !== null) {
            const clean = typed.trim();
            if (clean) this.chat.editDiffComment(id, clean);
            else this.chat.removeDiffComment(id);
          }
          this.held = null;
          this.hovered = null;
          this.sync();
        },
        place,
      );
      box.box.addEventListener("focus", () => {
        this.held = id;
      });
      const del = action("×", () => {
        this.chat.removeDiffComment(id);
        this.held = null;
        this.hovered = null;
        this.sync();
      });
      del.title = "Remove";
      dom.append(box.box, del);
      this.layer.append(dom);
      box.mount();
      place();
      if (this.held === id) box.focus();
      this.shown = {
        key: wantKey,
        dom,
        place,
        destroy: () => {
          box?.destroy();
          dom.remove();
        },
      };
      return;
    }

    if (this.plus) {
      const spot = this.plus;
      const dom = el("div", "cm-tooltip cm-comment-plus");
      const btn = action("+ comment", () => this.openInput(spot));
      dom.append(btn);
      this.layer.append(dom);
      const place = () => this.placeDom(dom, () => this.spotAnchor(spot));
      place();
      this.shown = {
        key: wantKey,
        dom,
        place,
        destroy: () => dom.remove(),
      };
    }
  }

  destroy(): void {
    if (this.frame) cancelAnimationFrame(this.frame);
    this.hover.destroy();
    this.shown?.destroy();
    this.shown = null;
    this.layer.remove();
    document.removeEventListener("selectionchange", this.onSelection);
    this.scroller.removeEventListener("mousedown", this.onDown);
    window.removeEventListener("mouseup", this.onUp, true);
    window.removeEventListener("keydown", this.onKey, true);
    this.scroller.removeEventListener("mousemove", this.onMove);
    this.scroller.removeEventListener("mouseleave", this.onLeave);
    this.scroller.removeEventListener("click", this.onClick);
    this.scroller.removeEventListener("scroll", this.schedulePlace);
    window.removeEventListener("resize", this.schedulePlace);
  }
}
