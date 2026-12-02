// A diff shows a file's changes with a few unchanged lines around each, and
// leaves out the stretches between them. These are the gaps: one before each
// hunk, and one after the last. Opening a gap needs the file's whole diff
// (every line, as one hunk); the lines on show are then cut from that.

import type { DiffFile, DiffHunk, DiffLine } from "../ipc";

/** A run of lines on show, and what is left out above it. */
export type Section = {
  hunk: DiffHunk;
  /** The gap above it, to open: the place of its first hunk among the file's own. */
  gap: number;
  /** Unchanged lines left out above it. */
  hidden: number;
  /** The function or block it sits in, as git names it; may be empty. */
  within: string;
  /** Opened gaps inside it: the new-file line each starts on, to fold it back from. */
  folds: { line: number; gap: number }[];
};

export type Sections = {
  sections: Section[];
  /** The gap after the last hunk. */
  tailGap: number;
  /** Lines left out after the last hunk; null while not known (the whole file isn't loaded). */
  tailHidden: number | null;
};

const within = (h: DiffHunk) => h.header.replace(/^@@[^@]*@@\s?/, "").trim();
const lineKey = (l: DiffLine) => (l.kind === "del" ? `o${l.old_line}` : `n${l.new_line}`);

/** Where a hunk starts and ends (exclusive) among the new file's lines. */
function span(h: DiffHunk): [number, number] {
  // A hunk that only removes lines names the line before it.
  const start = h.new_count ? h.new_start : h.new_start + 1;
  return [start, start + h.new_count];
}

function hunkOf(lines: DiffLine[]): DiffHunk {
  const olds = lines.filter((l) => l.old_line != null);
  const news = lines.filter((l) => l.new_line != null);
  const oldStart = olds[0]?.old_line ?? 0;
  const newStart = news[0]?.new_line ?? 0;
  return {
    header: `@@ -${oldStart},${olds.length} +${newStart},${news.length} @@`,
    old_start: oldStart,
    old_count: olds.length,
    new_start: newStart,
    new_count: news.length,
    lines,
  };
}

export function sectionsOf(file: DiffFile, whole: DiffFile | null, open: ReadonlySet<number>): Sections {
  const hunks = file.hunks;
  const plain = (): Sections => {
    let end = 1;
    const sections = hunks.map((hunk, gap) => {
      const [from, to] = span(hunk);
      const hidden = Math.max(0, from - end);
      end = to;
      return { hunk, gap, hidden, within: within(hunk), folds: [] };
    });
    return { sections, tailGap: hunks.length, tailHidden: null };
  };

  const all = whole && whole.hunks.length === 1 ? whole.hunks[0].lines : null;
  if (!all || !hunks.length) return plain();

  // Find each hunk in the whole file's lines.
  const at = new Map<string, number>();
  all.forEach((l, i) => {
    if (!at.has(lineKey(l))) at.set(lineKey(l), i);
  });
  type Run = { from: number; to: number; first: number; merged: boolean };
  const runs: Run[] = [];
  /** Where each hunk sits among all the lines, before any gap is opened. */
  const own: { from: number; to: number }[] = [];
  for (let k = 0; k < hunks.length; k++) {
    const head = hunks[k].lines[0];
    const from = head ? at.get(lineKey(head)) : undefined;
    // Changed on disk since: the two no longer line up.
    if (from === undefined) return plain();
    const run: Run = { from, to: from + hunks[k].lines.length, first: k, merged: false };
    own.push({ from: run.from, to: run.to });
    const prev = runs[runs.length - 1];
    if (prev && (open.has(k) || run.from <= prev.to)) {
      prev.to = Math.max(prev.to, run.to);
      prev.merged = true;
    } else {
      if (k === 0 && open.has(0) && run.from > 0) {
        run.from = 0;
        run.merged = true;
      }
      runs.push(run);
    }
  }
  const last = runs[runs.length - 1];
  if (open.has(hunks.length) && last.to < all.length) {
    last.to = all.length;
    last.merged = true;
  }

  let end = 0;
  const sections = runs.map((run) => {
    const hidden = Math.max(0, run.from - end);
    end = run.to;
    const folds: { line: number; gap: number }[] = [];
    for (const gap of open) {
      const from = gap === 0 ? 0 : (own[gap - 1]?.to ?? all.length);
      const to = gap < own.length ? own[gap].from : all.length;
      const line = all[from]?.new_line;
      if (to > from && from >= run.from && to <= run.to && line != null) folds.push({ line, gap });
    }
    return {
      hunk: run.merged ? hunkOf(all.slice(run.from, run.to)) : hunks[run.first],
      gap: run.first,
      hidden,
      within: within(hunks[run.first]),
      folds,
    };
  });
  return { sections, tailGap: hunks.length, tailHidden: Math.max(0, all.length - last.to) };
}

/**
 * Each change in a file, in order: a run of removed lines and the added lines
 * after it (or added lines alone). Named the way DiffHunkView tags its rows,
 * so the view can find and scroll to one.
 */
export function changeIds(file: DiffFile): string[] {
  const ids: string[] = [];
  for (const h of file.hunks) {
    const lines = h.lines;
    let i = 0;
    while (i < lines.length) {
      const first = lines[i];
      if (first.kind === "context") {
        i++;
        continue;
      }
      ids.push(`${file.path}:${first.kind === "del" ? `o${first.old_line ?? 0}` : `n${first.new_line ?? 0}`}`);
      while (i < lines.length && lines[i].kind === "del") i++;
      while (i < lines.length && lines[i].kind === "add") i++;
    }
  }
  return ids;
}
