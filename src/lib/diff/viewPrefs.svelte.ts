// How the Changes view shows its files: every file in one scroll, or one file
// at a time. The side panel and full screen each remember their own choice,
// across chats and restarts.

export type FileView = "stacked" | "single";

const KEY = "tilde.diffFileView";

/** The file tree's width in full screen, in pixels; null is its usual width. */
export const TREE_MIN = 140;
export const TREE_MAX = 640;

function read(): {
  narrow: FileView;
  wide: FileView;
  narrowCollapseGaps: boolean;
  wideCollapseGaps: boolean;
  treeWidth: number | null;
} {
  const fallback = {
    narrow: "stacked" as FileView,
    wide: "single" as FileView,
    narrowCollapseGaps: true,
    wideCollapseGaps: true,
    treeWidth: null,
  };
  try {
    const saved = JSON.parse(localStorage.getItem(KEY) ?? "{}") as Record<string, unknown>;
    const pick = (v: unknown, d: FileView): FileView => (v === "stacked" || v === "single" ? v : d);
    const flag = (v: unknown, d: boolean): boolean => (typeof v === "boolean" ? v : d);
    return {
      narrow: pick(saved.narrow, fallback.narrow),
      wide: pick(saved.wide, fallback.wide),
      narrowCollapseGaps: flag(saved.narrowCollapseGaps, fallback.narrowCollapseGaps),
      wideCollapseGaps: flag(saved.wideCollapseGaps, fallback.wideCollapseGaps),
      treeWidth: typeof saved.treeWidth === "number" ? Math.min(TREE_MAX, Math.max(TREE_MIN, saved.treeWidth)) : null,
    };
  } catch {
    return fallback;
  }
}

class DiffViewPrefs {
  /** Beside the chat. */
  narrow = $state<FileView>("stacked");
  /** Full screen. */
  wide = $state<FileView>("single");
  /** Collapse unchanged lines between changes beside the chat. */
  narrowCollapseGaps = $state<boolean>(true);
  /** Collapse unchanged lines between changes in full screen. */
  wideCollapseGaps = $state<boolean>(true);
  /** Full screen: how wide the file tree was dragged, if it was. */
  treeWidth = $state<number | null>(null);

  constructor() {
    const saved = read();
    this.narrow = saved.narrow;
    this.wide = saved.wide;
    this.narrowCollapseGaps = saved.narrowCollapseGaps;
    this.wideCollapseGaps = saved.wideCollapseGaps;
    this.treeWidth = saved.treeWidth;
  }

  /** While dragging: shown at once, saved when the drag ends (`keep`). */
  setTreeWidth(width: number | null, keep: boolean): void {
    this.treeWidth = width === null ? null : Math.min(TREE_MAX, Math.max(TREE_MIN, Math.round(width)));
    if (keep) this.save();
  }


  set(wide: boolean, view: FileView): void {
    if (wide) this.wide = view;
    else this.narrow = view;
    this.save();
  }

  setCollapseGaps(wide: boolean, collapse: boolean): void {
    if (wide) this.wideCollapseGaps = collapse;
    else this.narrowCollapseGaps = collapse;
    this.save();
  }

  private save(): void {
    try {
      localStorage.setItem(
        KEY,
        JSON.stringify({
          narrow: this.narrow,
          wide: this.wide,
          narrowCollapseGaps: this.narrowCollapseGaps,
          wideCollapseGaps: this.wideCollapseGaps,
          treeWidth: this.treeWidth,
        }),
      );
    } catch {
      // Not saved; the choice still holds until the app closes.
    }
  }
}

export const diffView = new DiffViewPrefs();
