// Comments on an HTML doc shown as a page (see comments.ts for what comments
// are, HtmlDoc.svelte for the page). Works like the chat's (chatComments.ts),
// but the text is in a frame the app can't reach into: the page's own helper
// (page_helper.js) says what is selected and where on screen it is, and marks
// the commented text itself. Here are only the windows, drawn over the frame:
//
// - selecting text in the page shows a small "+ comment" button under it,
//   which turns into the comment's box (Cmd+Enter does the same)
// - a written comment is read, edited and removed in the list under the doc

import { action, commentBox, el, hangSide, mountLook } from "./commentBox";
import type { PageSpot } from "./comments";

/** Where the windows take their look from: the chat's (chatComments.ts), so both are one. */
const SCOPE = ":is(.chat-comment-layer, .chat-comments)";

/** A line of text on screen, in the frame's own coordinates. */
export type Box = { top: number; bottom: number; left: number; right: number };
/** The first and last screen lines of some text in the page. */
export type Lines = { first: Box; last: Box };
/** Text selected in the page that can take a comment. */
export type Spot = { from: number; to: number; quote: string; page: PageSpot };

type Shown = { key: string; dom: HTMLElement; destroy: () => void };

export class PageComments {
  private layer: HTMLElement;
  private shown: Shown | null = null;
  /** The text selected, while it can take a comment. */
  private plus: Spot | null = null;
  /** The comment being written. */
  private input: (Spot & { n: number }) | null = null;
  private inputs = 0;
  /** Where the text the window is by sits now; null when it draws nothing. */
  private lines: Lines | null = null;
  private buttonWidth = 0;
  private frame = 0;

  /**
   * `frameEl` shows the page. `say` tells the page's helper something.
   * `add` takes a written comment.
   */
  constructor(
    private frameEl: HTMLIFrameElement,
    private say: (type: string, data?: Record<string, unknown>) => void,
    private add: (comment: Spot & { text: string }) => void,
  ) {
    mountLook(SCOPE);
    this.layer = el("div", "chat-comment-layer");
    document.body.append(this.layer);
    window.addEventListener("resize", this.place);
    // The panel's own scrolling and resizing move the frame under the window.
    window.addEventListener("scroll", this.place, true);
  }

  destroy(): void {
    window.removeEventListener("resize", this.place);
    window.removeEventListener("scroll", this.place, true);
    cancelAnimationFrame(this.frame);
    this.shown?.destroy();
    this.layer.remove();
  }

  /** The page says what is selected: text a comment can go on, or (null) none. */
  selection(spot: Spot | null, lines: Lines | null): void {
    if (this.input) return;
    this.plus = spot;
    this.lines = spot ? lines : null;
    this.render();
  }

  /** The page says where the text the window is by sits now: it scrolled, or changed size. */
  moved(lines: Lines | null): void {
    if (!this.plus && !this.input) return;
    this.lines = lines;
    this.place();
  }

  /** The page was loaded again: nothing in it is selected, and a comment half written has lost its text. */
  reset(): void {
    this.plus = null;
    this.input = null;
    this.lines = null;
    this.render();
  }

  /** Opens a comment on the selected text, as the button does. False with nothing selected. */
  start(): boolean {
    const spot = this.plus;
    if (!spot) return false;
    this.input = { ...spot, n: ++this.inputs };
    this.plus = null;
    // The page marks the text and keeps saying where it is, whatever is selected next.
    this.say("pending", { from: spot.from, to: spot.to });
    this.render();
    return true;
  }

  /** Shows the one window that should show, keeping the one there if it is the same. */
  private render(): void {
    const key = this.input ? `input:${this.input.n}` : this.plus ? "plus" : null;
    if (this.shown?.key !== key) {
      this.shown?.destroy();
      this.shown = null;
      if (key === "plus") this.shown = this.plusWindow();
      else if (key) this.shown = this.inputWindow();
    }
    this.place();
  }

  private place = () => {
    cancelAnimationFrame(this.frame);
    this.frame = requestAnimationFrame(() => this.shown && this.hang(this.shown.dom));
  };

  /**
   * Puts a window under the last screen line of its text, or, with no room
   * for it there, over the first (see `hangSide`), by the chat's rule (see
   * `hang` in chatComments.ts). Kept within the frame; hidden when its text
   * is scrolled out of view.
   */
  private hang(dom: HTMLElement): void {
    const view = this.frameEl.getBoundingClientRect();
    const lines = this.lines;
    if (!lines || lines.last.bottom < 0 || lines.first.top > view.height) {
      dom.style.visibility = "hidden";
      return;
    }
    const onScreen = (b: Box): Box => ({ top: b.top + view.top, bottom: b.bottom + view.top, left: b.left + view.left, right: b.right + view.left });
    const first = onScreen(lines.first);
    const last = onScreen(lines.last);
    const { above, top } = hangSide(dom, first.top, last.bottom, view);
    const anchor = above ? first : last;
    const width = dom.offsetWidth;
    if (!this.buttonWidth && dom.classList.contains("cm-comment-plus")) this.buttonWidth = width;
    let left = Math.max(anchor.left, anchor.right - Math.max(width, this.buttonWidth));
    left = Math.max(view.left, Math.min(left, view.right - width));
    dom.style.visibility = "";
    dom.style.left = `${left}px`;
    dom.style.top = `${top}px`;
  }

  private frameFor(cls: string): HTMLElement {
    const dom = el("div", `cm-tooltip ${cls}`);
    dom.style.position = "fixed";
    dom.style.zIndex = "50";
    dom.style.left = "0";
    dom.style.top = "0";
    dom.style.visibility = "hidden";
    this.layer.append(dom);
    return dom;
  }

  private plusWindow(): Shown {
    const dom = this.frameFor("cm-comment-plus");
    dom.append(action("+ comment", () => this.start()));
    return { key: "plus", dom, destroy: () => dom.remove() };
  }

  private inputWindow(): Shown {
    const input = this.input!;
    const dom = this.frameFor("cm-comment-window cm-comment-input");
    const parts = commentBox(
      dom,
      "",
      (typed) => {
        if (this.input?.n !== input.n) return;
        const text = typed?.trim() ?? "";
        this.input = null;
        this.plus = null;
        this.say("pending");
        // The selection went into the box; none is left to offer a comment on.
        this.say("unselect");
        if (text) this.add({ from: input.from, to: input.to, quote: input.quote, page: input.page, text });
        this.render();
      },
      () => this.place(),
    );
    dom.prepend(parts.box);
    parts.mount();
    // After the window is placed.
    requestAnimationFrame(parts.focus);
    return {
      key: `input:${input.n}`,
      dom,
      destroy: () => {
        parts.destroy();
        dom.remove();
      },
    };
  }
}
