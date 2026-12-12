// Pinned docs, which belong to a project rather than a chat: every
// project's pinned docs sit in the sidebar's pinned section. The core keeps
// the list (`all_pinned_docs`); this is the window's copy, read again after
// anything that may change it.

import { allPinnedDocs, type PinnedDoc } from "../ipc";

class Pins {
  /** Every project's pinned docs, in the order pinned. */
  all = $state<PinnedDoc[]>([]);
  private asked = false;

  /** The list, read from the core the first time it is asked for. */
  get list(): PinnedDoc[] {
    if (!this.asked) {
      this.asked = true;
      // Not while something is being drawn: that may not change state.
      queueMicrotask(() => void this.load());
    }
    return this.all;
  }

  has(path: string): boolean {
    return this.list.some((doc) => doc.path === path);
  }

  /** A pinned doc's heading changed (typed in): its row shows it at once, without asking the core. */
  retitle(path: string, title: string | null): void {
    const doc = this.all.find((d) => d.path === path);
    if (doc && doc.title !== title) doc.title = title;
  }

  /** Reads the pins again. Left as they were if they can't be read. */
  async load(): Promise<void> {
    this.asked = true;
    try {
      this.all = await allPinnedDocs();
    } catch {
      // No core (the preview), or the store couldn't be read.
    }
  }
}

export const pins = new Pins();
