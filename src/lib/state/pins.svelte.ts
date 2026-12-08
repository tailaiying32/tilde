// Pinned docs, which belong to a project rather than a chat: a pinned doc has
// a tab in every chat of its project. Keyed by the project's main folder, as
// chats name it (`Chat.projectPath`). The core keeps the list (`pinned_docs`);
// this is the window's copy, read again after anything that may change it.

import { pinnedDocs, type DocEntry } from "../ipc";

const NONE: DocEntry[] = [];

class Pins {
  private byProject = $state<Record<string, DocEntry[]>>({});
  /** Projects whose pins were asked for, so each is read once without being told to. */
  private asked = new Set<string>();

  /** A project's pinned docs, in the order pinned. Read from the core the first time. */
  of(project: string): DocEntry[] {
    if (!project) return NONE;
    if (!this.asked.has(project)) {
      this.asked.add(project);
      // Not while something is being drawn: that may not change state.
      queueMicrotask(() => void this.load(project));
    }
    return this.byProject[project] ?? NONE;
  }

  /** Reads a project's pins again. Left as they were if they can't be read. */
  async load(project: string): Promise<void> {
    if (!project) return;
    this.asked.add(project);
    try {
      this.byProject[project] = await pinnedDocs(project);
    } catch {
      // No core (the preview), or the store couldn't be read.
    }
  }
}

export const pins = new Pins();
