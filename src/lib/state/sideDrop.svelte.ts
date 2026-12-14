// A side chat's tab being dragged to the sidebar, where it becomes a chat of
// its own. The drag starts on the tab (see tabDrag.svelte.ts); the sidebar
// marks the project the chat will land in while the pointer is over it, and
// draws the tab's name under the pointer.
//
// The sidebar carries `data-side-drop`.

class SideDrop {
  /** The pointer is over the sidebar. */
  over = $state(false);
  /** The project the chat will join. */
  project = $state("");
  /** The side chat's name and where the pointer is, for the label under it. */
  ghost = $state<{ label: string; x: number; y: number } | null>(null);

  /** Follows the pointer; whether it is over the sidebar. */
  track(x: number, y: number, label: string, project: string): boolean {
    this.over = !!document.elementFromPoint(x, y)?.closest("[data-side-drop]");
    this.project = project;
    this.ghost = { label, x, y };
    return this.over;
  }

  /** The drag ended; whether it was let go over the sidebar. */
  end(): boolean {
    const over = this.over;
    this.over = false;
    this.project = "";
    this.ghost = null;
    return over;
  }
}

export const sideDrop = new SideDrop();
