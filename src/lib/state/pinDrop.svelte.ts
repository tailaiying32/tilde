// A chat or doc being dragged to the sidebar's pinned section. The drag
// starts wherever the row or tab is (a sidebar chat, a doc tab, the docs
// menu); the sidebar shows its pinned section as the place to drop it, even
// while nothing is pinned yet, and marks it while the pointer is over it.
//
// The pinned section carries `data-pin-drop`.

class PinDrop {
  /** A drag that could pin is under way. */
  active = $state(false);
  /** The pointer is over the pinned section. */
  over = $state(false);
  /** What is being dragged and where the pointer is, for the label under it; none when the drag draws its own. */
  ghost = $state<{ label: string; x: number; y: number } | null>(null);

  /** Follows the pointer; whether it is over the pinned section. */
  track(x: number, y: number, label?: string): boolean {
    this.active = true;
    this.over = !!document.elementFromPoint(x, y)?.closest("[data-pin-drop]");
    if (label !== undefined) this.ghost = { label, x, y };
    return this.over;
  }

  /** The drag ended; whether it was let go over the pinned section. */
  end(): boolean {
    const over = this.over;
    this.active = false;
    this.over = false;
    this.ghost = null;
    return over;
  }
}

export const pinDrop = new PinDrop();
