// One chat's state: what's on screen, and how agent events change it.

import {
  BUILD_GUIDANCE,
  CHAT_GUIDANCE,
  DIFF_GUIDANCE,
  commentList,
  formatComments,
  formatDiffComments,
  GUIDANCE,
  withChatComments,
  type ChatComment,
  type DiffComment,
  type DocComment,
} from "../chat/comments";
import {
  answerApproval,
  browserCloseTab,
  browserMove,
  browserNavigate,
  browserNewTab,
  browserPick,
  browserCurrent,
  closeSession,
  chooseNewChats,
  chooseSite,
  chooseWorktree,
  interrupt,
  readDoc,
  saveDocToProject,
  listDocs,
  chatFolder,
  createDoc,
  discardDoc,
  nameDoc,
  pinDoc,
  unpinDoc,
  type DocGroup,
  renameDoc,
  moveDocToChat,
  deleteDoc,
  type DocEntry,
  sendMessage,
  sideEnd,
  sideInterrupt,
  sideWithdrawMessage,
  handOverPlan,
  SIDE_GONE,
  sideDeclineMove,
  sideMove,
  sideSend,
  signIn,
  fileKind,
  openFile,
  setMode,
  setEffort,
  setModel,
  titleBatch,
  type AgentEvent,
  type ApprovalKind,
  type BrowserTab,
  type Decision,
  type ImageFile,
  type ImageRef,
  type Mode,
  type NewChatPart,
  type NewChatsChoice,
  type PrInfo,
  type SessionRow,
  type SessionState,
  type StartedChat,
  type WorktreeChoice,
  type WorktreeStatus,
  writeDoc,
  withdrawMessage,
  CLAUDE,
  agentLabel,
  type AgentId,
  type DiffFile,
  type DiffResult,
  type GitState,
} from "../ipc";
import { agentModes, defaultMode, modeFor, modelName } from "../models";
import { FILE_LINK, fileWord, linkable, toLinks, type FileRef } from "../chat/files";
import { baseName, chatsTool, currentToolName, docPath, planOf, showsOutput, textAfter, type ToolCall } from "../tools";
import { ChatInfo } from "./chatInfo.svelte";
import { loadGapState, saveGapState } from "../diff/gapState";
import { terminals } from "./terminals.svelte";
import { pins } from "./pins.svelte";
import { docTitle, fileStemFor, isBlankDoc, isUntitled, NEW_DOC, pageTitle, withTitle } from "./docTitle";
import { saveStagedImages } from "../chat/docImages";
import { DOC_FILE, isPage, SHOWN_IMAGE, SHOWN_VIDEO } from "../paths";
import { formatPageComments, pageCommentList } from "../chat/pageSource";

/** What the side panel shows. */
export type PanelView = "docs" | "side" | "browser" | "terminal" | "info" | "changes";

/** The browser tool that opens a page (see browser.rs). */
const BROWSER_OPEN = "mcp__tilde_browser__open";
/** Questions from the app itself, answered with a message: they outlive the turn. */
const APP_QUESTIONS: ApprovalItem["approval"][] = ["worktree", "new_chats", "site", "side_move"];

/** How a chat picked with @ is kept among a message's files: `chat:<id>`. */
const CHAT_PATH = "chat:";

/** A chat's title as it stands inside its `[@Title]` word: on one line, no brackets, not too long. */
function clipTitle(title: string): string {
  const plain = title.replace(/\[/g, "(").replace(/\]/g, ")").replace(/\s+/g, " ").trim();
  return plain.length > 40 ? plain.slice(0, 39).trimEnd() + "…" : plain;
}

export type UserItem = {
  id: number;
  type: "user";
  text: string;
  /** Names the message to the core, which says when Claude has taken it in. */
  messageId?: string;
  /** Sent while Claude was working, and not taken in yet. */
  queued?: boolean;
  /** Asked to be taken back for editing; the answer hasn't come yet. */
  withdrawing?: boolean;
  /** Images sent with it; `[image n]` in the text points at them. */
  images?: ImageRef[];
};
export type TextItem = { id: number; type: "text"; messageId: string; text: string; streaming: boolean };
export type ThinkingItem = { id: number; type: "thinking"; text: string };
export type ToolItem = { id: number; type: "tool" } & ToolCall;
export type ApprovalItem = {
  id: number;
  type: "approval";
  requestId: string;
  /** "worktree": the agent asked for a worktree; "new_chats": to start chats;
   *  "site": the browser asks whether the agent may use a site; "side_move":
   *  a side chat's agent asks to become a chat of its own. The app shows
   *  each as its own card. */
  approval: ApprovalKind | "worktree" | "new_chats" | "site" | "side_move";
  toolName: string;
  title: string;
  input: unknown;
  /** The tool call this is about, when the agent says. */
  toolId: string | null;
  /** Button text for "always allow". Null when there is nothing to remember. */
  alwaysLabel: string | null;
  /** Button text for a second, longer-lasting choice, where the agent offers one. */
  foreverLabel?: string | null;
  answered?: Decision;
  /** For a question: what was picked, by question text. */
  answers?: Record<string, string>;
  /** Withdrawn before it was answered, e.g. the turn was stopped. */
  cancelled?: boolean;
  /** For the worktree question: the repo, the agent's name for the work, and what was picked. */
  repoRoot?: string;
  workName?: string;
  choice?: WorktreeChoice;
  /** For the new-chats question: the parts, where their branches start, what
   *  was picked, and once done, the chats started. */
  parts?: NewChatPart[];
  from?: string;
  chatsChoice?: NewChatsChoice;
  started?: StartedChat[];
  /** For the site question: the site, and the page the agent was on or asked for. */
  site?: string;
  url?: string;
  /** For a side chat's question to become a chat: what its agent wants to do there. */
  reason?: string;
};
export type ErrorItem = { id: number; type: "error"; text: string };
/** A faint one-line remark from the app, e.g. "stopped". */
export type NoteItem = { id: number; type: "note"; text: string };
/** Claude opened a page in the browser; the chat's line for it, with a way to look. */
export type PageItem = { id: number; type: "page"; url: string };
/** Files changed during one turn, with a link to inspect that turn's diff. */
export type TurnChangesItem = {
  id: number;
  type: "turn_changes";
  turn: number;
  beforeTree: string;
  afterTree: string;
  files: number;
  added: number;
  removed: number;
};
/** Claude Code isn't signed in. "done" once signed in, or once a later turn went through. */
export type SignInItem = {
  id: number;
  type: "signin";
  state: "ready" | "working" | "done" | "failed";
  error?: string;
};

/** Self-test only: what the test can do with the HTML doc on show (see HtmlDoc.svelte). */
export type PageProbe = {
  /** Whether the page loaded with its helper in it (waits up to 10 s). */
  ready: () => Promise<boolean>;
  /** How many matches find has for `query` in the page. */
  find: (query: string) => Promise<number>;
  /**
   * Selects the first `quote` in the page and comments `text` on it: the
   * element the page said it is in, and whether the "+ comment" button sat
   * by it. Null when the page has no such text.
   */
  comment: (quote: string, text: string) => Promise<{ element: string; inside: string; button: boolean } | null>;
};

/** A doc (a markdown or HTML file) the chat wrote or a link opened, as a tab in the side panel. */
export type DocTab = { path: string; text: string; /** Its tab was closed; the text still follows edits. */ closed?: boolean };

/** The plan's tab in the side panel. Documents use their file path. */
export const PLAN_TAB = "plan";

/** The `[image n]` words in a text, in order. */
export const IMAGE_WORD = /\[image (\d+)\]/g;

/**
 * The web addresses in a text, in order. Punctuation that ends a sentence is
 * left off, and so is a closing bracket the address didn't open, so
 * "(see https://a.com)." gives "https://a.com".
 */
export function webLinks(text: string): { at: number; text: string }[] {
  const out: { at: number; text: string }[] = [];
  for (const match of text.matchAll(/https?:\/\/[^\s<>"'`]+/g)) {
    let url = match[0];
    for (let before = ""; before !== url; ) {
      before = url;
      url = url.replace(/[.,;:!?*]+$/, "");
      for (const [open, close] of ["()", "[]", "{}"]) {
        if (url.endsWith(close) && url.split(open).length < url.split(close).length) url = url.slice(0, -1);
      }
    }
    if (/^https?:\/\/[^/?#]/.test(url)) out.push({ at: match.index, text: url });
  }
  return out;
}

/** One piece of a message's text: plain text, an image's word, a file's word (with its path), or a web address. */
export type Piece = { text: string; image?: ImageRef; file?: string; url?: string };

/** A sent text in pieces: plain text, the words of the given images, the files it links, and web addresses. */
export function withWords(text: string, images: ImageRef[] = []): Piece[] {
  const found: { at: number; length: number; piece: Piece }[] = [];
  for (const match of text.matchAll(IMAGE_WORD)) {
    const image = images.find((i) => i.n === Number(match[1]));
    if (image) found.push({ at: match.index, length: match[0].length, piece: { text: match[0], image } });
  }
  for (const match of text.matchAll(FILE_LINK)) {
    found.push({ at: match.index, length: match[0].length, piece: { text: `[${match[1]}]`, file: match[2] } });
  }
  for (const link of webLinks(text)) {
    found.push({ at: link.at, length: link.text.length, piece: { text: link.text, url: link.text } });
  }
  if (!found.length) return [{ text }];
  found.sort((a, b) => a.at - b.at);
  const out: Piece[] = [];
  let at = 0;
  for (const word of found) {
    if (word.at < at) continue; // inside the word before it
    out.push({ text: text.slice(at, word.at) }, word.piece);
    at = word.at + word.length;
  }
  out.push({ text: text.slice(at) });
  return out;
}

/** The image refs a tool result carries in place of its pictures. */
function imagesIn(content: unknown): ImageRef[] {
  if (!Array.isArray(content)) return [];
  return content
    .filter((part) => part?.type === "image_ref" && typeof part.n === "number")
    .map((part) => ({ n: part.n, media_type: String(part.media_type) }));
}

export type Item =
  | UserItem
  | TextItem
  | ThinkingItem
  | ToolItem
  | ApprovalItem
  | ErrorItem
  | NoteItem
  | SignInItem
  | PageItem
  | TurnChangesItem;

type NewItem =
  | Omit<UserItem, "id">
  | Omit<TextItem, "id">
  | Omit<ThinkingItem, "id">
  | Omit<ToolItem, "id">
  | Omit<ApprovalItem, "id">
  | Omit<ErrorItem, "id">
  | Omit<PageItem, "id">
  | Omit<TurnChangesItem, "id">
  | Omit<NoteItem, "id">
  | Omit<SignInItem, "id">;

/** What the chat says when its worktree changes. */
function worktreeNote(status: WorktreeStatus, branch: string | null): string {
  switch (status) {
    case "created":
      return `working in a new worktree · ${branch ?? ""}`;
    case "restored":
      return "worktree brought back";
    case "put_away":
      return "worktree put away while idle · edits kept; your next message brings it back";
    case "merged":
      return "branch merged · worktree and branch removed";
    case "gone":
      return "put-away worktree deleted";
  }
}

/** How an answered plan went, in a few words. */
export function planOutcome(item: ApprovalItem): string {
  if (item.cancelled) return "cancelled";
  if (item.answered === "allow") return "approved";
  if (item.answered === "always_allow") return "approved · auto-accepting edits";
  return "kept planning";
}

function resultText(content: unknown): string {
  if (typeof content === "string") return content;
  if (Array.isArray(content)) {
    return content
      .map((part) => (part && typeof part === "object" && "text" in part ? String(part.text) : ""))
      .join("\n");
  }
  return content == null ? "" : JSON.stringify(content);
}

/** For the self-test: answer each question with its first option. */
function firstOptions(input: unknown): Record<string, string> | undefined {
  const questions = (input as { questions?: { question: string; options?: { label: string }[] }[] })?.questions;
  if (!Array.isArray(questions)) return undefined;
  return Object.fromEntries(questions.map((q) => [q.question, q.options?.[0]?.label ?? ""]));
}

export class Chat {
  readonly sessionId: string;
  /** For a side chat: the chat it belongs to. Null for a chat of its own. */
  readonly owner: Chat | null;

  /** A new chat gets a fresh ID; a saved one keeps its own. */
  constructor(sessionId: string = crypto.randomUUID(), owner: Chat | null = null) {
    this.sessionId = sessionId;
    this.owner = owner;
    const gaps = loadGapState(sessionId);
    this.diffOpenedGaps = gaps.opened;
    this.diffClosedGaps = gaps.closed;
    // A side chat's subagents aren't saved; only a chat of its own labels them.
    if (!owner) this.info.onBatch = (toolId, ask, agents) => void titleBatch(sessionId, toolId, ask, agents).catch(() => {});
  }

  /**
   * Rebuilds a saved chat by replaying its history through the same code that
   * handles live events, so a reloaded chat looks exactly as it did.
   */
  static fromSaved(row: SessionRow, events: AgentEvent[], live: boolean, folder = "", stamp = 0): Chat {
    const chat = new Chat(row.id);
    chat.stamp = stamp;
    chat.folder = folder.replace(/[\\/]+$/, "");
    chat.projectPath = row.project_path;
    chat.syncRow(row);
    chat.replaying = true;
    for (const event of events) chat.handle(event);
    chat.replaying = false;
    // Docs in the chat's folder are read as they are now; one deleted since
    // loses its tab. Saved ones are read at their new place.
    for (const doc of chat.docs) {
      if (chat.isChatDoc(doc.path) || chat.wasSaved(doc.path)) void chat.refreshDoc(doc.path);
    }
    void chat.showProjectDocs();
    void chat.showOwnDocs();
    chat.mode = row.mode as Mode;
    chat.modelChoice = row.model;
    chat.effortChoice = row.effort ?? "default";
    chat.stopping = false;
    if (!live) {
      chat.settle();
      chat.info.processGone();
      // Nothing is running, so nothing is waiting to be read.
      for (const item of chat.items) if (item.type === "user") item.queued = false;
    }
    // A plan still waiting for an answer is shown, as it would be live.
    if (chat.planPending) chat.openPanel(PLAN_TAB);
    return chat;
  }

  /** Marks how far the chat's saved history was read: given back to ask what was added since (`chatsAdded`). */
  stamp = 0;

  /**
   * Takes in what the chat did somewhere else since the window read it:
   * Tilde in a terminal ran it. The events go through the same code as a
   * saved chat's history, and leave the chat as one with no agent running
   * here. `row` is the chat's row as it is now.
   */
  catchUp(events: AgentEvent[], row?: SessionRow): void {
    if (!events.length) return;
    this.replaying = true;
    for (const event of events) this.handle(event);
    this.replaying = false;
    for (const doc of this.docs) {
      if (this.isChatDoc(doc.path) || this.wasSaved(doc.path)) void this.refreshDoc(doc.path);
    }
    // The terminal may have changed these; a pick waiting here for the next message stays.
    if (row && !this.switching) {
      this.mode = row.mode as Mode;
      this.modelChoice = row.model;
      this.effortChoice = row.effort ?? "default";
    }
    this.settle();
    this.info.processGone();
    for (const item of this.items) if (item.type === "user") item.queued = false;
  }

  /** What is typed in the message box but not sent yet. */
  draft = $state("");
  /** Images pasted into the draft. One goes with the message only if its word is still in the text. */
  draftImages = $state<ImageRef[]>([]);
  /** Files dropped into the draft. One goes with the message only if its word is still in the text. */
  draftFiles = $state<FileRef[]>([]);
  /** Bumped to put the cursor at the end of the message box, e.g. after a message comes back to it. */
  focusDraft = $state(0);

  /**
   * Takes a chat picked with @ into the draft, and returns its word for the
   * text: `[@Title]`. It rides on the files' ways: the word is sent as
   * `[@Title](<chat:ID>)`, which the agent is told to read with the
   * earlier-chats tools, and a click on the word opens that chat.
   */
  addDraftChat(id: string, title: string): string {
    const path = CHAT_PATH + id;
    const same = this.draftFiles.find((f) => f.path === path);
    if (same) return same.word;
    const label = "@" + clipTitle(title);
    let word = `[${label}]`;
    for (let n = 2; this.draftFiles.some((f) => f.word === word); n++) word = `[${label} ${n}]`;
    this.draftFiles.push({ word, path });
    return word;
  }

  /**
   * Takes a dropped or pasted file into the draft. Returns what to put in the
   * text: the file's word, or the bare path when it can't be written as a word.
   */
  async addDraftFile(path: string): Promise<string> {
    if (!linkable(path)) return path;
    const isDir = (await fileKind(path).catch(() => "file")) === "folder";
    const word = fileWord(path, this.draftFiles, isDir);
    if (!this.draftFiles.some((f) => f.path === path)) this.draftFiles.push({ word, path });
    return word;
  }
  items = $state<Item[]>([]);
  status = $state<SessionState | "none">("none");
  /** The agent this chat runs on, picked with the model. After the first
   *  message a pick of another agent's model waits for the next message,
   *  which hands the chat over (see `switching`). */
  agent = $state<AgentId>(CLAUDE);
  /** The agent the saved chat is on: differs from `agent` while a switch waits. */
  ranOn = $state<AgentId>(CLAUDE);
  /** The mode, model and effort the chat had on `ranOn`, so picking it back
   *  before sending undoes the pick. */
  private held: { mode: Mode; model: string; effort: string } | null = null;
  /** The model Claude Code reports it is using. Known after the first turn starts. */
  model = $state<string | null>(null);
  /** The model the user picked: an alias, a full name, or "default" for Claude Code's own default. */
  modelChoice = $state("default");
  /** A model was picked in this chat, so moving it to another folder keeps it. */
  modelPicked = false;
  /** The effort level picked for this chat, or "default" for Claude Code's default for the model. */
  effortChoice = $state("default");
  mode = $state<Mode>("default");
  usage = $state<{ window: string | null; utilization: number } | null>(null);
  projectPath = $state("");
  /** Where the agent works when the chat has a worktree; null otherwise. */
  workPath = $state<string | null>(null);
  /** The worktree's branch, and its pull request as last seen. */
  branch = $state<string | null>(null);
  /** "live" or "put_away" while the chat has a worktree. */
  wtStatus = $state<string | null>(null);
  prs = $state<PrInfo[]>([]);
  /** The folder paths are shown relative to: the worktree if there is one. */
  get root(): string {
    return this.workPath ?? this.projectPath;
  }
  /** Takes the saved row's worktree details (they change outside the chat's events). */
  syncRow(row: SessionRow): void {
    // The project's folder may have been moved or renamed since.
    if (row.project_path) this.projectPath = row.project_path;
    this.formerPaths = row.former_paths ?? [];
    // A switch waiting for the next message stays picked.
    const waiting = this.switching;
    this.ranOn = row.agent ?? CLAUDE;
    if (!waiting) this.agent = this.ranOn;
    this.workPath = row.work_path;
    this.branch = row.branch;
    this.wtStatus = row.wt_status;
    this.prs = row.prs;
  }
  /** When the current turn began, for the elapsed-time counter. */
  turnStartedAt = $state<number | null>(null);
  /** Claude Code is compacting the conversation. */
  compacting = $state(false);
  /** A side chat's name, written from its first question. A chat's own title lives in the sidebar's row. */
  title = $state("");

  // ---- The side panel ----
  /** The panel's views: the plan and documents, the side chat, or the browser. */
  panelView = $state<PanelView>("docs");
  /** The side chats (`/btw`, or the side view's +), one per tab. Never saved. */
  sides = $state<Chat[]>([]);
  /** Side chats started so far; each side's `born` is its count, so two with one name keep their " 2" when dragged past each other. */
  private sidesMade = 0;
  born = 0;
  /** The side chat tab picked; the last one if it is gone. */
  sideShown = $state<string | null>(null);
  /** The side chat on show, if there are any. */
  get side(): Chat | null {
    return this.sides.find((s) => s.sessionId === this.sideShown) ?? this.sides.at(-1) ?? null;
  }
  /**
   * Something the chat itself has open: a plan, a document, the side chat or
   * the browser. Closing one of
   * those closes the panel when nothing else is left.
   */
  get hasPanelWork(): boolean {
    return this.planTab || this.openDocs.length > 0 || this.side !== null || this.browserOn || this.terminalOn;
  }

  // ---- Chat info: context, tasks, subagents, background work ----
  /** What the chat knows about itself; its subagents' steps live here, not in `items`. */
  readonly info = new ChatInfo();

  /** Shows chat info: given a subagent's tool call, that subagent full size; else whatever it showed last. */
  openInfo(toolId?: string): void {
    if (this.owner) return this.owner.openInfo(toolId);
    if (toolId) this.info.show(toolId);
    this.panelView = "info";
    this.panelOpen = true;
  }

  // ---- The terminal (its tabs belong to the project; see terminals.svelte.ts) ----
  /** The terminal view is open in this chat's panel. */
  terminalOn = $state(false);

  openTerminal(): void {
    if (this.owner) return this.owner.openTerminal();
    this.terminalOn = true;
    this.panelView = "terminal";
    this.panelOpen = true;
  }

  /** The project's last tab closed: the panel goes back to another view, or closes. */
  leaveTerminal(): void {
    this.terminalOn = false;
    if (this.panelView !== "terminal") return;
    this.panelView = this.side ? "side" : this.browserOn ? "browser" : "docs";
    this.panelOpen = this.panelOpen && this.hasPanelWork;
  }

  // ---- The browser (web pages in tabs beside the chat; the agent can drive it) ----
  /** The browser view is open, with or without a tab yet. */
  browserOn = $state(false);
  /** Its tabs, as the core last said. They live in the core, not saved. */
  browserTabs = $state<BrowserTab[]>([]);
  /** The tab on show. */
  browserShownTab = $state<string | null>(null);
  /** Why the address last typed couldn't be opened; cleared by the next one. */
  browserProblem = $state("");
  /** Counts up when the address box should take the cursor (a new empty tab). */
  focusAddress = $state(0);
  /** The tab on show, if there are any. */
  get browser(): BrowserTab | null {
    return this.browserTabs.find((t) => t.id === this.browserShownTab) ?? this.browserTabs.at(-1) ?? null;
  }
  /** The browser is what the panel shows right now. */
  get browserShown(): boolean {
    return this.panelOpen && this.panelView === "browser";
  }

  /** Opens the browser view: the tab on show, or a new empty tab if there is none. */
  openBrowser(): void {
    this.showBrowser();
    if (this.browserTabs.length === 0) void this.newBrowserTab();
  }

  private showBrowser(): void {
    this.browserOn = true;
    this.panelView = "browser";
    this.panelOpen = true;
  }

  /** + or Cmd+T: a new empty tab, with the cursor in the address box. */
  async newBrowserTab(): Promise<void> {
    this.showBrowser();
    try {
      this.browserShownTab = await browserNewTab(this.sessionId);
      this.focusAddress++;
    } catch (e) {
      this.browserProblem = String(e);
    }
  }

  pickBrowserTab(id: string): void {
    this.browserShownTab = id;
    void browserPick(this.sessionId, id).catch(() => {});
  }

  /** A tab dragged to place `to` in the row. Moved here at once, so it doesn't jump back while the core answers. */
  moveBrowserTab(id: string, to: number): void {
    this.browserTabs = moved(this.browserTabs, (t) => t.id === id, to);
    void browserMove(this.sessionId, id, to).catch(() => {});
  }

  /** The tab before or after the one on show, wrapping round. */
  stepBrowserTab(by: number): void {
    const n = this.browserTabs.length;
    if (n < 2) return;
    const at = this.browserTabs.findIndex((t) => t.id === this.browser?.id);
    this.pickBrowserTab(this.browserTabs[(at + by + n) % n].id);
  }

  /**
   * Closes a tab and its page (the one on show if none is named). After the
   * last, the panel goes back to another view, or closes; with no tabs at
   * all, the browser view itself goes.
   */
  async closeBrowserTab(id: string | undefined = this.browser?.id): Promise<void> {
    if (!id) {
      this.leaveBrowser();
      return;
    }
    try {
      await browserCloseTab(this.sessionId, id);
    } catch {
      // Already gone.
    }
  }

  /** From a page line in the chat: shows the tab on that address, or opens it in a new tab. */
  async showPage(url: string): Promise<void> {
    if (this.owner) return this.owner.showPage(url);
    this.showBrowser();
    const same = (a: string) => {
      try {
        return new URL(a).href === new URL(url).href;
      } catch {
        return a === url;
      }
    };
    const open = this.browserTabs.find((t) => same(t.url));
    if (open) {
      this.pickBrowserTab(open.id);
      return;
    }
    try {
      const tab = await browserNewTab(this.sessionId);
      this.browserShownTab = tab;
      await browserNavigate(this.sessionId, tab, url);
    } catch (e) {
      this.showError(String(e));
    }
  }

  private leaveBrowser(): void {
    this.browserOn = false;
    this.browserTabs = [];
    this.browserShownTab = null;
    this.browserProblem = "";
    if (this.panelView !== "browser") return;
    this.panelView = this.side ? "side" : this.terminalOn ? "terminal" : "docs";
    this.panelOpen = this.panelOpen && this.hasPanelWork;
  }

  /** A chat opened again after a reload of the window: pick up its live tabs. */
  async loadBrowser(): Promise<void> {
    try {
      const { tabs, shown } = await browserCurrent(this.sessionId);
      if (tabs.length) {
        this.browserTabs = tabs;
        this.browserShownTab = shown;
        this.browserOn = true;
      }
    } catch {
      // No core (the preview) or nothing open.
    }
  }
  /** The latest plan Claude presented. A revised plan replaces it. */
  plan = $state<ApprovalItem | null>(null);
  /** Markdown files this chat wrote, kept in step with its later edits to them. */
  docs = $state<DocTab[]>([]);
  panelOpen = $state(false);
  /** The open panel covers the chat (not the sidebar). Ends when the panel hides. */
  panelWide = $state(false);
  /** The chosen tab: PLAN_TAB or a document's path. */
  panelTab = $state(PLAN_TAB);
  /** Where Claude Code keeps the plan. It is the plan's tab, not a document. */
  private planPath = "";

  /** The oldest question still waiting for the user's answer, a plan included. */
  get openAsk(): ApprovalItem | null {
    return (
      this.items.find((i): i is ApprovalItem => i.type === "approval" && !i.answered && !i.cancelled) ?? null
    );
  }

  /** The last thing the agent wrote: what led to its question, or its closing message. */
  get lastSaid(): string {
    for (let i = this.items.length - 1; i >= 0; i--) {
      const item = this.items[i];
      if (item.type === "text") return item.text;
      if (item.type === "user") break;
    }
    return "";
  }

  get planPending(): boolean {
    return this.plan !== null && !this.plan.answered && !this.plan.cancelled;
  }

  /**
   * The turn is held by a waiting plan and nothing else: the agent only
   * waits, so the chat can be handed to another agent as it stands.
   */
  get planOnly(): boolean {
    // (A chat opened again while its plan waits may not have heard a status yet.)
    if (this.status === "working" || this.status === "starting" || !this.planPending) return false;
    return !this.items.some(
      (i) =>
        i.type === "approval" &&
        i.approval !== "plan" &&
        i.approval !== "worktree" &&
        i.approval !== "new_chats" &&
        i.approval !== "site" &&
        !i.answered &&
        !i.cancelled,
    );
  }
  /** The plan and the chat are on their way to another agent. */
  handingOver = $state(false);

  /** The plan's tab was closed. A new plan, or "open plan" in the chat, brings it back. */
  planClosed = $state(false);

  /** The plan has a tab: there is one and its tab wasn't closed. */
  get planTab(): boolean {
    return this.plan !== null && !this.planClosed;
  }

  /** Documents whose tab is showing. */
  get openDocs(): DocTab[] {
    return this.docs.filter((doc) => !doc.closed);
  }

  /** Pinned to the sidebar's pinned section. */
  isPinned(path: string): boolean {
    return pins.has(path);
  }

  /** A doc's name as the app shows it: its first heading (a page's `<title>`), else its file name. */
  docLabel(path: string): string {
    const doc = this.docs.find((d) => d.path === path);
    const title = doc?.text ? (isPage(path) ? pageTitle(doc.text) : docTitle(doc.text)) : null;
    if (title) return title;
    const name = baseName(path);
    return isUntitled(path) ? "untitled" : name;
  }

  /**
   * A document's tab dragged to place `to` among the open ones (after the
   * plan, which stays put). Not saved: a reloaded chat lists them in the
   * order first written again, as it brings closed ones back.
   */
  moveDoc(path: string, to: number): void {
    const doc = this.docs.find((d) => d.path === path);
    if (!doc) return;
    const open = this.openDocs.filter((d) => d !== doc);
    const rest = this.docs.filter((d) => d !== doc);
    const next = open[to];
    const at = next ? rest.indexOf(next) : open.length ? rest.indexOf(open[open.length - 1]) + 1 : rest.length;
    rest.splice(at, 0, doc);
    this.docs = rest;
  }

  get tabCount(): number {
    return (this.planTab ? 1 : 0) + this.openDocs.length;
  }

  /**
   * The tab on show: the chosen one if it still exists, else the plan, else
   * the first doc. With every tab closed, "": the
   * docs view is empty but for its menu.
   */
  get activeTab(): string {
    if (this.panelTab === PLAN_TAB && this.planTab) return PLAN_TAB;
    if (this.openDocs.some((doc) => doc.path === this.panelTab)) return this.panelTab;
    if (this.planTab) return PLAN_TAB;
    return this.openDocs[0]?.path ?? "";
  }

  /** The docs view's tabs in row order: the plan, then open docs. */
  private get tabOrder(): string[] {
    return [...(this.planTab ? [PLAN_TAB] : []), ...this.openDocs.map((d) => d.path)];
  }

  /** Shows the tab `by` places along the row, going round at the ends. */
  stepDoc(by: number): void {
    const tabs = this.tabOrder;
    if (tabs.length < 2) return;
    const at = tabs.indexOf(this.activeTab);
    this.openPanel(tabs[(at + by + tabs.length) % tabs.length]);
  }

  // Keep writes, moves and file-name reuse in order, even while the user
  // keeps typing. A failed operation must not stall later saves.
  private docIO = Promise.resolve();
  private queueDoc<T>(run: () => Promise<T>): Promise<T> {
    const result = this.docIO.then(run);
    this.docIO = result.then(() => {}, () => {});
    return result;
  }

  private movingFile: { from: string; to?: string } | null = null;

  /** Moves this chat made, as `from\nto`: their echo from the core comes back to it, and isn't another chat's news. */
  private ownMoves = new Set<string>();

  /** Told of each doc this chat moved or renamed, so other open chats' tabs follow. Set by the window. */
  onDocMoved: ((from: string, to: string) => void) | null = null;

  /** Another chat moved or renamed a doc: a tab of it here follows. */
  followDoc(from: string, to: string): void {
    if (this.docs.some((d) => d.path === from)) this.docSaved(from, to);
  }

  private moveFile(path: string, move: (from: string) => Promise<string>): Promise<string> {
    const doc = this.docs.find((d) => d.path === path);
    void this.flushTyping?.();
    return this.queueDoc(async () => {
      if (doc && !this.docs.includes(doc)) throw new Error("That document is gone.");
      const from = doc?.path ?? path;
      this.movingFile = { from };
      try {
        return (this.movingFile.to = await move(from));
      } finally {
        // Even a later failure (e.g. pinning after the move) can leave the
        // file at the destination already reported by the core.
        const to = this.movingFile.to;
        this.movingFile = null;
        if (to) this.docSaved(from, to);
        if (to && to !== from) {
          this.ownMoves.add(`${from}\n${to}`);
          this.onDocMoved?.(from, to);
        }
      }
    });
  }

  /**
   * The chat's own folder today, for a saved chat: under its project in the
   * app's home folder (`…/chats/<chat id>`). Chats made before that kept it
   * under the app's data folder (`…/notes/<chat id>`), and their history
   * still names it there.
   */
  private folder = "";

  /**
   * Where the project's folder used to be, when it was moved or renamed.
   * The chat's history may still name files there.
   */
  private formerPaths: string[] = [];

  /** Whether a path is in the chat's own folder, as named now or before it moved. */
  private inOwnFolder(path: string): boolean {
    const p = path.replace(/\\/g, "/");
    // (`unsent`: where a new chat's folder waits until its first message.)
    return [`/chats/`, `/notes/`, `/unsent/`].some((place) => p.includes(`${place}${this.sessionId}/`));
  }

  /**
   * A doc in the chat's own folder, where agents write docs and the user
   * starts them. Its tab follows the file on disk, whatever the agent's tool
   * said, and it can be saved to the project.
   */
  isChatDoc(path: string): boolean {
    return this.inOwnFolder(path) && DOC_FILE.test(path);
  }

  /** Said to the agent with the next message the user sends, then dropped. */
  private appNotes: string[] = [];

  /**
   * What the docs view is showing, said as the agent should hear it, or ""
   * when the panel is closed or on something else. "Start on todo 2" then
   * finds its doc without a search.
   */
  private get panelShows(): string {
    const doc = this.shownDoc;
    if (doc) return `the doc ${doc}`;
    if (!this.panelOpen || this.panelView !== "docs" || this.activeTab !== PLAN_TAB) return "";
    return this.planPath ? `the plan, ${this.planPath}` : "the plan";
  }

  /** The doc on show in the panel, if any. Not the plan. */
  private get shownDoc(): string | null {
    if (!this.panelOpen || this.panelView !== "docs" || this.activeTab === PLAN_TAB) return null;
    return this.activeTab || null;
  }

  /** What the agent was last told the panel shows; told again only when it changes, or the chat goes to another agent. */
  private toldShown = "";

  /**
   * Moves a doc from the chat's folder into the project's docs folder, which
   * is in the app's home folder, not the repo, and shared by every chat of
   * the project. Its tab follows it, and the agent is told with the next
   * message, so it edits the new file.
   */
  async saveToProject(path: string): Promise<void> {
    if (this.owner) return this.owner.saveToProject(path);
    let saved: string;
    try {
      saved = await this.moveFile(path, (from) => saveDocToProject(this.sessionId, from, this.projectPath.trim()));
    } catch (e) {
      this.showError(`Couldn't save it to the project: ${e}`);
      return;
    }
    this.appNotes.push(`The user saved the doc ${path} to the project's docs folder; it is now ${saved}, so edit it there.`);
  }

  /**
   * Starts a doc for the user: untitled, in this chat's folder or the
   * project's docs, with its tab on show and the cursor on its heading.
   */
  async newDoc(group: DocGroup = "chat"): Promise<void> {
    if (this.owner) return this.owner.newDoc(group);
    void this.flushTyping?.();
    try {
      await this.queueDoc(async () => {
        const path = await createDoc(this.sessionId, this.projectPath.trim(), group);
        // A fresh file owns this path now; it is no longer a link to the previous occupant.
        this.savedTo.delete(path);
        this.dropDoc(path);
        this.docs.push({ path, text: NEW_DOC });
        this.focusDoc = path;
        this.openPanel(path);
      });
    } catch (e) {
      this.showError(`Couldn't start a doc: ${e}`);
    }
  }

  /** A doc just started, whose editor takes the keys once; the panel clears it. */
  focusDoc = $state("");

  /** Docs being named, so naming one doesn't start again while it waits. */
  private naming = new Set<string>();

  /**
   * An untitled doc's file takes its title as its name, once: when the
   * cursor leaves the heading, or the doc is left. Its tab follows. The agent
   * is told only if it was told about the doc under its old name.
   */
  async nameDoc(path: string): Promise<void> {
    if (this.owner) return this.owner.nameDoc(path);
    const doc = this.docs.find((d) => d.path === path);
    const title = doc && isUntitled(path) ? docTitle(doc.text) : null;
    if (!title || this.naming.has(path)) return;
    this.naming.add(path);
    try {
      const named = await this.moveFile(path, (from) =>
        isUntitled(from) ? nameDoc(this.sessionId, this.projectPath.trim(), from, title) : Promise.resolve(from),
      );
      if (named === path) return;
      if (this.toldShown.includes(path)) this.appNotes.push(`The doc ${path} is now ${named}, so edit it there.`);
      void pins.load();
    } catch {
      // Left untitled; the next time it is left tries again.
    } finally {
      this.naming.delete(path);
    }
  }

  /**
   * Pins a doc to the sidebar's pinned section. A doc of this chat's is
   * saved to the project first, and the agent is told.
   */
  async pin(path: string): Promise<void> {
    if (this.owner) return this.owner.pin(path);
    const project = this.projectPath.trim();
    let at: string;
    try {
      at = await this.moveFile(path, (from) => pinDoc(this.sessionId, project, from));
    } catch (e) {
      this.showError(`Couldn't pin it: ${e}`);
      return;
    }
    if (at !== path) {
      this.appNotes.push(`The user saved the doc ${path} to the project's docs folder; it is now ${at}, so edit it there.`);
    }
    await pins.load();
  }

  /** Unpins a doc. The doc itself, and any tab it has, stay. */
  async unpin(path: string): Promise<void> {
    if (this.owner) return this.owner.unpin(path);
    const project = this.projectPath.trim();
    try {
      await unpinDoc(project, path);
    } catch (e) {
      this.showError(`Couldn't unpin it: ${e}`);
      return;
    }
    await pins.load();
  }

  /**
   * The chat's first message made the chat, and its folder moved under the
   * project: docs started before then are there now, and their tabs follow.
   */
  private async adoptFolder(): Promise<void> {
    const mark = `/unsent/${this.sessionId}/`;
    const plain = (path: string) => path.replace(/\\/g, "/");
    const waiting = this.docs.filter((d) => plain(d.path).includes(mark));
    if (!waiting.length) return;
    let folder: string;
    try {
      folder = (await chatFolder(this.sessionId)).replace(/[\\/]+$/, "");
    } catch {
      return;
    }
    if (plain(folder).includes(`/unsent/`)) return;
    this.folder = folder;
    for (const doc of waiting) {
      const to = `${folder}/${plain(doc.path).split(mark)[1]}`;
      this.docSaved(doc.path, to);
      // Read at its new place, which also lets the panel save to it.
      void this.refreshDoc(to);
    }
  }

  /**
   * A reopened chat: the docs in its folder that its history doesn't name
   * (ones the user started, notes from before docs took their place) get
   * their tabs.
   */
  private async showOwnDocs(): Promise<void> {
    if (this.owner) return;
    let lists: { chat: DocEntry[]; project: DocEntry[] };
    try {
      lists = await listDocs(this.sessionId, this.projectPath.trim());
    } catch {
      return;
    }
    // History records renames, not the creation of a new file under an old
    // name. Links to files that actually exist open those files.
    for (const { path } of [...lists.chat, ...lists.project]) this.savedTo.delete(path);
    const plain = (path: string) => path.replace(/\\/g, "/");
    for (const { path } of lists.chat) {
      if (this.docs.some((d) => plain(d.path) === plain(path))) continue;
      this.docs.push({ path, text: "" });
      void this.refreshDoc(path);
    }
  }

  /** Saves the panel's unsaved typing; set by the side panel while it is shown. */
  flushTyping: (() => Promise<void> | undefined) | null = null;

  /** The docs menu's lists, read fresh: none if they can't be read. */
  async listDocs(): Promise<{ chat: DocEntry[]; project: DocEntry[] }> {
    if (this.owner) return this.owner.listDocs();
    try {
      return await listDocs(this.sessionId, this.projectPath.trim());
    } catch (e) {
      this.showError(`Couldn't list the docs: ${e}`);
      return { chat: [], project: [] };
    }
  }

  /** Renames a chat or project doc; its tab follows and the agent is told. Whether it worked. */
  async renameDoc(path: string, name: string): Promise<boolean> {
    if (this.owner) return this.owner.renameDoc(path, name);
    let renamed: string;
    try {
      renamed = await this.moveFile(path, (from) => renameDoc(this.sessionId, this.projectPath.trim(), from, name));
    } catch (e) {
      this.showError(`Couldn't rename it: ${e}`);
      return false;
    }
    if (renamed === path) return true;
    this.appNotes.push(`The user renamed the doc ${path}; it is now ${renamed}, so edit it there.`);
    void pins.load();
    return true;
  }

  /**
   * Renames a doc from the sidebar's pinned section: its file takes the title
   * as its name (with -2, -3... when that is taken), then its first heading
   * becomes the title (one is put on top if it has none), so the sidebar, its
   * tab and its file agree. `project` is the doc's project, which may not be
   * this chat's. Whether it worked.
   */
  async retitleDoc(path: string, project: string, title: string): Promise<boolean> {
    if (this.owner) return this.owner.retitleDoc(path, project, title);
    title = title.trim();
    const stem = fileStemFor(title);
    if (!title) return false;
    await this.flushTyping?.();
    let at = path;
    if (stem) {
      try {
        at = await this.moveFile(path, async (from) => {
          for (let n = 1; ; n++) {
            try {
              return await renameDoc(this.sessionId, project, from, n === 1 ? stem : `${stem}-${n}`);
            } catch (e) {
              if (n >= 50 || !String(e).includes("already a doc named")) throw e;
            }
          }
        });
      } catch (e) {
        this.showError(`Couldn't rename it: ${e}`);
        return false;
      }
    }
    const open = this.docs.some((d) => d.path === at);
    if (at !== path && open) this.appNotes.push(`The user renamed the doc ${path}; it is now ${at}, so edit it there.`);
    try {
      const text = withTitle(await readDoc(at), title);
      if (open) await this.saveDoc(at, text);
      else await writeDoc(at, text);
    } catch (e) {
      this.showError(`Couldn't rename it: ${e}`);
    }
    await pins.load();
    return true;
  }

  /** Moves a project doc into this chat's folder: the way back from saving it to the project. */
  async moveToChat(path: string): Promise<void> {
    if (this.owner) return this.owner.moveToChat(path);
    let moved: string;
    try {
      moved = await this.moveFile(path, (from) => moveDocToChat(this.sessionId, this.projectPath.trim(), from));
    } catch (e) {
      this.showError(`Couldn't move it into the chat: ${e}`);
      return;
    }
    this.appNotes.push(`The user moved the project doc ${path} into this chat's folder; it is now ${moved}, so edit it there.`);
    await pins.load();
    const doc = this.docs.find((d) => d.path === moved);
    if (doc) doc.closed = false;
  }

  /** Moves a chat or project doc to the Trash; its tab closes and the agent is told. */
  async deleteDoc(path: string): Promise<void> {
    if (this.owner) return this.owner.deleteDoc(path);
    const doc = this.docs.find((d) => d.path === path);
    void this.flushTyping?.();
    try {
      await this.queueDoc(async () => {
        if (doc && !this.docs.includes(doc)) return;
        path = doc?.path ?? path;
        await deleteDoc(this.sessionId, this.projectPath.trim(), path);
        this.dropDoc(path);
      });
    } catch (e) {
      this.showError(`Couldn't delete it: ${e}`);
      return;
    }
    this.appNotes.push(`The user deleted the doc ${path} (moved to the Trash).`);
    void pins.load();
  }

  /** A doc that is gone: its tab and comments go. */
  private dropDoc(path: string): void {
    // A pinned doc that is gone was deleted somewhere else: the pins are read again.
    if (this.isPinned(path)) void pins.load();
    this.docs = this.docs.filter((d) => d.path !== path);
    delete this.comments[path];
    delete this.docNotes[path];
  }

  /** Docs saved to the project: where each went, by its old path. Rebuilt on reopen from the history. */
  private savedTo = new Map<string, string>();

  /**
   * A doc's path now: one into the chat's old folder is the same file in its
   * folder today, and a doc saved to the project is where it was saved.
   */
  private currentPath(path: string): string {
    path = this.inCurrentFolder(path);
    return this.savedTo.get(path) ?? path;
  }

  private inCurrentFolder(path: string): string {
    const old = path.replace(/\\/g, "/").split(`/notes/${this.sessionId}/`);
    if (this.folder && old.length > 1 && !path.startsWith(this.folder)) path = `${this.folder}/${old.slice(1).join(`/notes/${this.sessionId}/`)}`;
    // A file in the project's folder before it moved is in the folder now.
    for (const former of this.formerPaths) {
      const rest = path.startsWith(former) ? path.slice(former.length) : null;
      if (rest !== null && (rest === "" || /^[\\/]/.test(rest))) {
        path = this.projectPath.replace(/[\\/]+$/, "") + rest;
        break;
      }
    }
    return path;
  }

  /** A path a doc was saved to (so it is read from disk, like a chat doc). */
  wasSaved(path: string): boolean {
    for (const to of this.savedTo.values()) if (to === path) return true;
    return false;
  }

  /**
   * A doc moved: saved to the project, moved back, renamed, or named.
   * Its tab and links to it follow, both live and when replayed on reopen.
   */
  private docSaved(from: string, to: string): void {
    // A save recorded before the chat's folder moved names the old folder.
    // Both names describe the actual move. Following an older doc's link
    // here would move its tab when a second untitled.md takes its name.
    from = this.inCurrentFolder(from);
    to = this.inCurrentFolder(to);
    if (from === to || this.savedTo.get(from) === to) return;
    for (const [link, target] of this.savedTo) {
      if (target === from) this.savedTo.set(link, to);
    }
    this.savedTo.set(from, to);
    // A doc is at `to` now, so an older move away from there no longer applies.
    this.savedTo.delete(to);
    const comments = this.comments[from];
    if (comments) {
      delete this.comments[from];
      this.comments[to] = comments;
    }
    if (this.docNotes[from]) {
      this.docNotes[to] = this.docNotes[from];
      delete this.docNotes[from];
    }
    const doc = this.docs.find((d) => d.path === from);
    if (doc) {
      // A tab at the new path already (opened by a link) wins; the old one goes.
      if (this.docs.some((d) => d.path === to)) this.docs = this.docs.filter((d) => d !== doc);
      else doc.path = to;
    }
    if (this.panelTab === from) this.panelTab = to;
    if (this.focusDoc === from) this.focusDoc = to;
  }

  /** The waiting plan as the user edited it; null while unedited. Sent with Approve. */
  planDraft = $state<string | null>(null);
  /** What is typed under the plan ("what should change?"), not sent yet. Kept here so switching chats keeps it. */
  planNote = $state("");

  /**
   * Comments on side panel tabs, by tab (a doc's path, or the plan tab). Kept
   * on the chat, not in the file, and only until sent (see comments.ts).
   */
  comments = $state<Record<string, DocComment[]>>({});

  commentsFor(tab: string): DocComment[] {
    if (this.owner) return this.owner.commentsFor(tab);
    return this.comments[tab] ?? [];
  }

  /** The editor's comments for a tab, after an add, edit, removal or move. */
  setComments(tab: string, list: DocComment[]): void {
    if (this.owner) return this.owner.setComments(tab, list);
    if (list.length) this.comments[tab] = list;
    else delete this.comments[tab];
  }

  /** A tab's comments not sent yet. */
  pendingComments(tab: string): DocComment[] {
    return this.commentsFor(tab).filter((c) => !c.sentWith);
  }

  /**
   * What is typed under each doc ("what should change?"), by path: a remark
   * on the doc as a whole, sent with its comments. Kept until sent, like them.
   */
  docNotes = $state<Record<string, string>>({});

  docNote(path: string): string {
    if (this.owner) return this.owner.docNote(path);
    return this.docNotes[path] ?? "";
  }

  setDocNote(path: string, text: string): void {
    if (this.owner) return this.owner.setDocNote(path, text);
    if (text) this.docNotes[path] = text;
    else delete this.docNotes[path];
  }

  /** A doc has something to send: comments not sent yet, or a typed note. */
  hasDocFeedback(path: string): boolean {
    return this.pendingComments(path).length > 0 || !!this.docNote(path).trim();
  }

  /**
   * Comments on the agent's latest answer, waiting to go with the next
   * message (see comments.ts). Main chats only; in memory only.
   */
  chatComments = $state<ChatComment[]>([]);

  /** Shows a chat comment from the list (set by the chat's view while it shows). */
  jumpToChatComment: ((id: string) => void) | null = null;

  /**
   * The pieces of text in the agent's latest answer: what it wrote since the
   * user's last message, or, before it has written anything since, the
   * answer that message was about.
   */
  get latestAnswerIds(): Set<number> {
    const ids = new Set<number>();
    let users = 0;
    for (let i = this.items.length - 1; i >= 0; i--) {
      const item = this.items[i];
      if (item.type === "user") {
        if (ids.size || ++users > 1) break;
      } else if (item.type === "text") ids.add(item.id);
    }
    return ids;
  }

  addChatComment(comment: Omit<ChatComment, "id">): void {
    this.chatComments.push({ ...comment, id: crypto.randomUUID() });
  }

  editChatComment(id: string, text: string): void {
    const c = this.chatComments.find((x) => x.id === id);
    if (c) c.text = text;
  }

  removeChatComment(id: string): void {
    this.chatComments = this.chatComments.filter((c) => c.id !== id);
  }

  /** A new answer has begun: comments on the one before it go. */
  private pruneChatComments(): void {
    if (!this.chatComments.length) return;
    const live = this.latestAnswerIds;
    const left = this.chatComments.filter((c) => live.has(c.itemId));
    if (left.length !== this.chatComments.length) this.chatComments = left;
  }

  // ---- Changes diff viewer ----
  /** Comparison scope shown in the Changes view. */
  diffScope = $state<"uncommitted" | "branch" | "turn">("uncommitted");
  /** Whether the user picked a scope explicitly in this chat (else auto-pick). */
  diffScopePicked = false;
  /** Selected turn number when `diffScope === "turn"`. */
  diffTurn = $state<number | null>(null);
  /** Layout used when the Changes panel is expanded full-screen. */
  diffLayout = $state<"unified" | "split">("unified");
  /** Repo-relative path currently focused/visible in Changes, kept across expand/collapse. */
  diffActiveFile = $state<string | null>(null);
  /** Files folded to their header in the stacked Changes view, by path. */
  diffFolded = $state<ReadonlySet<string>>(new Set());
  /** Gaps explicitly opened when auto-collapse is enabled, keyed by `${scopeKey}\0${path}`. */
  diffOpenedGaps = $state<Map<string, ReadonlySet<number>>>(new Map());
  /** Gaps explicitly closed when auto-collapse is disabled, keyed by `${scopeKey}\0${path}`. */
  diffClosedGaps = $state<Map<string, ReadonlySet<number>>>(new Map());
  /** The git section's last answer, shown at once when chat info opens
   *  again while a fresh one is asked for. */
  gitCache: GitState | null = null;
  /** The Changes view's last diff and which comparison it was of, shown at
   *  once when the view opens again while a fresh one is asked for: with the
   *  big files loaded since and the whole diffs fetched for opened gaps. */
  diffCache: { key: string; result: DiffResult; wholes: Map<string, DiffFile>; large: Set<string> } | null = null;
  /** Incremented whenever git state changes so ChangesView refreshes. */
  diffRevision = $state(0);
  /** Comments on code in the Changes view; cleared once sent. */
  diffComments = $state<DiffComment[]>([]);
  /** Scrolls to and opens a diff comment (set by ChangesView while mounted). */
  jumpToDiffComment: ((id: string) => void) | null = null;
  /** Queued comment ID to jump to once ChangesView finishes mounting. */
  pendingDiffJump = $state<string | null>(null);

  /** All turns in this chat that modified files, oldest first. */
  get turnChanges(): TurnChangesItem[] {
    return this.items.filter((i): i is TurnChangesItem => i.type === "turn_changes");
  }

  bumpDiff(): void {
    this.diffRevision++;
  }

  openChanges(opts?: { scope?: "uncommitted" | "branch" | "turn"; turn?: number; file?: string; commentId?: string }): void {
    if (this.owner) return this.owner.openChanges(opts);
    if (opts?.scope) {
      this.diffScope = opts.scope;
      this.diffScopePicked = true;
    }
    if (opts?.turn !== undefined) {
      this.diffTurn = opts.turn;
      this.diffScope = "turn";
      this.diffScopePicked = true;
    }
    if (opts?.file) this.diffActiveFile = opts.file;
    if (opts?.commentId) this.pendingDiffJump = opts.commentId;
    this.panelView = "changes";
    this.panelOpen = true;
    if (opts?.commentId && this.jumpToDiffComment) {
      const id = opts.commentId;
      this.pendingDiffJump = null;
      this.jumpToDiffComment(id);
    }
  }

  toggleDiffFold(path: string): void {
    const next = new Set(this.diffFolded);
    if (!next.delete(path)) next.add(path);
    this.diffFolded = next;
  }

  setDiffGap(scopeKey: string, path: string, gap: number, open: boolean, autoCollapse: boolean): void {
    const key = `${scopeKey}\0${path}`;
    if (autoCollapse) {
      const next = new Map(this.diffOpenedGaps);
      const set = new Set(next.get(key) ?? []);
      if (open) set.add(gap);
      else set.delete(gap);
      if (set.size > 0) next.set(key, set);
      else next.delete(key);
      this.diffOpenedGaps = next;
    } else {
      const next = new Map(this.diffClosedGaps);
      const set = new Set(next.get(key) ?? []);
      if (open) set.delete(gap);
      else set.add(gap);
      if (set.size > 0) next.set(key, set);
      else next.delete(key);
      this.diffClosedGaps = next;
    }
    saveGapState(this.sessionId, this.diffOpenedGaps, this.diffClosedGaps);
  }

  addDiffComment(comment: Omit<DiffComment, "id">): DiffComment {
    const created: DiffComment = { ...comment, id: crypto.randomUUID() };
    this.diffComments = [...this.diffComments, created];
    return created;
  }

  editDiffComment(id: string, text: string): void {
    this.diffComments = this.diffComments.map((c) => (c.id === id ? { ...c, text } : c));
  }

  removeDiffComment(id: string): void {
    this.diffComments = this.diffComments.filter((c) => c.id !== id);
  }

  /** Sends waiting comments (and any composer draft) from full-screen Changes, then auto-collapses. */
  async sendDiffCommentsFromWide(): Promise<void> {
    if (this.owner) return this.owner.sendDiffCommentsFromWide();
    if (!this.diffComments.length && !this.hasWaitingFeedback) return;
    const typed = this.draft;
    const messageId = await this.sendWithComments(typed);
    if (messageId) {
      if (this.draft === typed) this.draft = "";
      this.panelWide = false;
    }
  }

  /**
   * Docs with something waiting to go (comments not sent yet, or a typed
   * note), in tab order. Main chats only.
   */
  private get waitingDocs(): string[] {
    if (this.owner) return [];
    return this.docs.map((d) => d.path).filter((path) => this.hasDocFeedback(path));
  }

  /** A waiting plan has comments, a typed note or an edit not sent yet. */
  private get planWaiting(): boolean {
    return this.planPending && (this.pendingComments(PLAN_TAB).length > 0 || !!this.planNote.trim() || !!this.editedPlan());
  }

  /** Something waits to go with the next message from the main box: comments anywhere, or a note under a doc or the plan. */
  get hasWaitingFeedback(): boolean {
    return (
      !this.owner &&
      (this.chatComments.length > 0 || this.diffComments.length > 0 || this.waitingDocs.length > 0 || this.planWaiting)
    );
  }

  /**
   * Sends what was typed with everything waiting: comments on the latest
   * answer, code diff comments, each doc's comments and note, and the waiting
   * plan's comments, note and edit. One message, so the user never sends twice.
   * A message while the plan waits is already the answer to it (the core turns
   * the plan down and points the agent here), so the plan's parts go as Keep
   * planning would send them. Nothing waiting: a plain send. The agent is
   * also told to answer each and ask rather than guess (app notes, unseen).
   */
  async sendWithComments(typed: string): Promise<string | undefined> {
    if (!this.hasWaitingFeedback) return this.send(typed);
    const chatComments = this.chatComments;
    const diffComments = this.diffComments;
    const docs = this.waitingDocs.map((path) => ({ path, comments: this.pendingComments(path), note: this.docNote(path) }));
    const plan = this.planWaiting ? { comments: this.pendingComments(PLAN_TAB), message: this.planFeedback() } : null;
    const parts: string[] = [];
    if (typed.trim()) parts.push(typed.trim());
    if (chatComments.length) parts.push(withChatComments("", chatComments));
    if (diffComments.length) parts.push(formatDiffComments(diffComments));
    for (const d of docs) parts.push(this.docMessage(d.path, d.comments, d.note.trim()));
    if (plan) parts.push(`About the plan:\n\n${plan.message}`);
    if (chatComments.length) this.appNotes.push(CHAT_GUIDANCE);
    if (diffComments.length) this.appNotes.push(DIFF_GUIDANCE);
    if (docs.length || plan) this.appNotes.push(GUIDANCE);
    // Notes cleared before the wait, so a second Send doesn't send them again.
    for (const d of docs) this.setDocNote(d.path, "");
    const planNote = this.planNote;
    if (plan) this.planNote = "";
    const messageId = await this.send(parts.join("\n\n"));
    if (!messageId) {
      for (const d of docs) if (!this.docNote(d.path)) this.setDocNote(d.path, d.note);
      if (plan && !this.planNote) this.planNote = planNote;
      return messageId;
    }
    const sentChat = new Set(chatComments.map((c) => c.id));
    this.chatComments = this.chatComments.filter((c) => !sentChat.has(c.id));
    const sentDiff = new Set(diffComments.map((c) => c.id));
    this.diffComments = this.diffComments.filter((c) => !sentDiff.has(c.id));
    for (const d of docs) this.markSent(d.path, d.comments, messageId);
    if (plan) {
      const gone = new Set(plan.comments.map((c) => c.id));
      this.setComments(PLAN_TAB, this.commentsFor(PLAN_TAB).filter((c) => !gone.has(c.id)));
      this.planDraft = null;
    }
    return messageId;
  }

  /** Self-test only: comments on the first match of `quote` in the latest answer. */
  addTestChatComment(quote: string, text: string): void {
    for (const item of this.items) {
      if (item.type !== "text" || !this.latestAnswerIds.has(item.id)) continue;
      const md = document.querySelector(`[data-item="${item.id}"] .md`);
      const from = md?.textContent?.indexOf(quote) ?? -1;
      if (from < 0) continue;
      this.addChatComment({ itemId: item.id, from, to: from + quote.length, quote, text });
      return;
    }
  }

  /** The waiting plan as it stands: the user's edit, or the agent's text. */
  get planText(): string {
    return this.plan ? (this.planDraft ?? planOf(this.plan.input).text) : "";
  }

  /** The user's edit to the waiting plan, if they changed anything. */
  editedPlan(): string | undefined {
    if (!this.plan || this.planDraft === null) return undefined;
    return this.planDraft === planOf(this.plan.input).text ? undefined : this.planDraft;
  }

  /**
   * The plan Approve sends: the user's edit, and any comments at its end, so
   * the agent builds with them in mind. Unchanged and uncommented: nothing.
   */
  approvedPlan(): string | undefined {
    const comments = this.pendingComments(PLAN_TAB);
    if (!comments.length) return this.editedPlan();
    const text = this.planText;
    return `${text.trimEnd()}\n\n## Comments from the user\n\n${commentList(comments, text)}\n\n${BUILD_GUIDANCE}`;
  }

  /**
   * What Keep planning says: an edited plan whole (so the agent sees exactly
   * what changed), what the user typed under it, and the comments, each
   * quoting its spot.
   */
  keepPlanningMessage(): string {
    const comments = this.pendingComments(PLAN_TAB);
    const feedback = this.planFeedback();
    const parts: string[] = feedback ? [feedback] : [];
    if (comments.length) parts.push(GUIDANCE);
    if (!this.planNote.trim() && !comments.length) parts.push("Keep planning.");
    return parts.join("\n\n");
  }

  /** The waiting plan's edit (whole), typed note and comments, as one block; empty if none. */
  private planFeedback(): string {
    const edited = this.editedPlan();
    const note = this.planNote.trim();
    const comments = this.pendingComments(PLAN_TAB);
    const parts: string[] = [];
    if (edited) parts.push(`I edited the plan; here is my version:\n\n${edited}`);
    if (note) parts.push(note);
    if (comments.length) parts.push(formatComments(comments, this.planText, "the plan"));
    return parts.join("\n\n");
  }

  /**
   * Answers the waiting plan through the agent picked for the chat's next
   * message: approved, that agent builds it; kept planning, it revises it.
   * The old agent is stopped where it waits, and the plan keeps its answer.
   */
  async handOverPlan(decision: "allow" | "deny"): Promise<void> {
    const plan = this.plan;
    if (!plan || !this.switching || !this.planOnly || this.handingOver) return;
    this.handingOver = true;
    const approve = decision === "allow";
    const edited = approve ? this.approvedPlan() : undefined;
    const text = approve
      ? `The user approved this plan and picked you to build it. Build it now.\n\n${edited ?? this.planText}`
      : this.keepPlanningMessage();
    // The agent that revises the plan gets its text, and plans as the old one did.
    const notes = approve ? [] : [`The plan the user wants changed:\n\n${planOf(plan.input).text}`];
    if (!approve && agentModes[this.agent].some((m) => m.id === "plan")) this.mode = "plan" as Mode;
    const note = this.push<NoteItem>({ type: "note", text: switchNote(this.agent, this.modelChoice) });
    const messageId = crypto.randomUUID();
    // Approve says nothing in the chat; what Keep planning says is the user's message.
    const said = approve ? null : this.push({ type: "user", text, messageId });
    this.stopping = false;
    if (this.turnStartedAt === null) this.turnStartedAt = Date.now();
    try {
      await handOverPlan(
        this.sessionId,
        this.agent,
        this.projectPath.trim(),
        this.mode,
        this.modelChoice,
        this.effortChoice,
        text,
        messageId,
        notes,
        decision,
        edited,
      );
      this.planDraft = null;
      this.planNote = "";
      // The comments went with the answer.
      delete this.comments[PLAN_TAB];
      this.onSent?.();
    } catch (e) {
      this.items = this.items.filter((i) => i.id !== note.id && i.id !== said?.id);
      this.push({ type: "error", text: String(e) });
    } finally {
      this.handingOver = false;
    }
  }

  /** Self-test only: the HTML doc on show, as a page that can be driven. */
  pageProbe: PageProbe | null = null;

  /** Self-test only: puts a comment on the first match of `quote` in a tab's text. */
  addTestComment(tab: string, text: string, quote: string, comment: string): void {
    const from = text.indexOf(quote);
    if (from < 0 || !quote) return;
    this.setComments(tab, [
      ...this.commentsFor(tab),
      { id: crypto.randomUUID(), from, to: from + quote.length, quote, text: comment },
    ]);
  }

  /**
   * Sends a doc's comments as one message from the user: the note typed
   * under the doc first, then each comment quoting its spot. The agent is
   * also told to ask rather than guess. The comments show faint until the
   * turn that takes the message ends; the note clears once sent.
   */
  async sendComments(path: string): Promise<void> {
    if (this.owner) return this.owner.sendComments(path);
    const pending = this.pendingComments(path);
    const note = this.docNote(path).trim();
    if (!pending.length && !note) return;
    // Cleared before the wait, so a second click doesn't send it again.
    const typed = this.docNote(path);
    this.setDocNote(path, "");
    this.appNotes.push(GUIDANCE);
    const messageId = await this.send(this.docMessage(path, pending, note), []);
    if (!messageId) {
      if (!this.docNote(path)) this.setDocNote(path, typed);
      return;
    }
    this.markSent(path, pending, messageId);
  }

  /** A doc's note and comments as one block: "Comments on <doc>:", the note, the list. */
  private docMessage(path: string, pending: DocComment[], note: string): string {
    const text = this.docs.find((d) => d.path === path)?.text ?? "";
    const name = path.split(/[\\/]/).pop() || path;
    const where = `[${name}](<${path}>)`;
    if (!pending.length) return `About ${where}:\n\n${note}`;
    // A page's comments are on what it shows; they say where that is in its source.
    const page = isPage(path);
    if (!note) return page ? formatPageComments(pending, text, where) : formatComments(pending, text, where);
    return `Comments on ${where}:\n\n${note}\n\n${page ? pageCommentList(pending, text) : commentList(pending, text)}`;
  }

  /** Sent comments stay, faint, until the turn that takes their message ends. */
  private markSent(path: string, sent: DocComment[], messageId: string): void {
    const ids = new Set(sent.map((c) => c.id));
    this.comments[path] = this.commentsFor(path).map((c) => (ids.has(c.id) ? { ...c, sentWith: messageId } : c));
  }

  /** Drops sent comments whose message has been taken up, once its turn is over. */
  private dropSentComments(): void {
    const taken = new Set(
      this.items.filter((i): i is UserItem => i.type === "user" && !i.queued && !!i.messageId).map((i) => i.messageId!),
    );
    for (const [tab, list] of Object.entries(this.comments)) {
      const left = list.filter((c) => !c.sentWith || !taken.has(c.sentWith));
      if (left.length !== list.length) this.setComments(tab, left);
    }
  }

  /** Opens the panel on docs; on `tab` if given, bringing it back if it was closed. */
  openPanel(tab?: string): void {
    // A link or "open plan" in a side chat opens it in the chat's own panel.
    if (this.owner) return this.owner.openPanel(tab);
    this.panelView = "docs";
    if (tab === PLAN_TAB) this.planClosed = false;
    else if (tab) {
      const doc = this.docs.find((d) => d.path === tab);
      if (doc) doc.closed = false;
    }
    if (tab) this.panelTab = tab;
    // With every tab closed it opens empty, the docs menu still in reach.
    this.panelOpen = true;
  }

  /**
   * Closes one tab (a plan still waiting for an answer can't be). The last one leaves the docs view empty. An
   * untitled doc nothing was written in goes with its tab.
   */
  closeTab(tab: string): void {
    if (this.owner) return this.owner.closeTab(tab);
    if (tab === PLAN_TAB) {
      if (!this.planPending) this.planClosed = true;
      return;
    }
    const doc = this.docs.find((d) => d.path === tab);
    if (!doc) return;
    doc.closed = true;
    if (isUntitled(tab) && isBlankDoc(doc.text)) {
      void this.flushTyping?.();
      void this.queueDoc(() => this.discard(doc));
    }
  }

  /** Removes an untitled doc nothing was written in (the core checks the file itself). */
  private async discard(doc: DocTab): Promise<void> {
    const path = doc.path;
    if (!this.docs.includes(doc) || !doc.closed || !isUntitled(path) || !isBlankDoc(doc.text)) return;
    try {
      // Only this tab's entry goes: a doc started since may have the same path.
      if ((await discardDoc(this.sessionId, this.projectPath.trim(), path)) && this.docs.includes(doc)) this.dropDoc(path);
    } catch {
      // Left where it is, closed.
    }
  }

  /** Shows a problem in the chat, e.g. an image that couldn't be attached. */
  showError(text: string): void {
    this.push({ type: "error", text });
  }

  /**
   * Opens a dropped file: a markdown or HTML file as a tab in the side panel, like a
   * link to one; anything else in its own app. Says so in the chat when it can't.
   */
  openDropped(path: string): void {
    // A chat picked with @ is kept like a file, with `chat:<id>` as its path.
    if (path.startsWith(CHAT_PATH)) this.onOpenChat?.(path.slice(CHAT_PATH.length));
    else if (DOC_FILE.test(path)) void this.openFile(path);
    else if (SHOWN_IMAGE.test(path) || SHOWN_VIDEO.test(path)) this.openImage({ path });
    else openFile(path).catch((e) => this.showError(String(e)));
  }

  // ---- Looking at images ----
  /** The image drawn over the chat and panel, if any: one of the chat's, or a linked file. */
  viewing = $state<ImageRef | ImageFile | null>(null);

  openImage(image: ImageRef | ImageFile): void {
    this.viewing = image;
  }

  /** Every image in the chat, the draft's included, by number: what ← and → step through. */
  get allImages(): ImageRef[] {
    const found = new Map<number, ImageRef>();
    for (const item of this.items) {
      const images = item.type === "user" || item.type === "tool" ? item.images : undefined;
      for (const image of images ?? []) found.set(image.n, image);
    }
    for (const image of this.draftImages) found.set(image.n, image);
    return [...found.values()].sort((a, b) => a.n - b.n);
  }

  /**
   * A markdown file on disk, from a link, shown as a tab. Read fresh each time,
   * so the tab shows the file as it is now. A link to the plan's own file
   * opens the plan tab.
   */
  async openFile(path: string): Promise<void> {
    if (this.owner) return this.owner.openFile(path);
    // A link to a doc since saved to the project opens it there.
    path = this.currentPath(path);
    if (path === this.planPath && this.plan) {
      this.openPanel(PLAN_TAB);
      return;
    }
    let text: string;
    try {
      text = await readDoc(path);
    } catch (e) {
      this.push({ type: "error", text: `Couldn't open ${path}: ${e}` });
      return;
    }
    const doc = this.docs.find((d) => d.path === path);
    if (doc) doc.text = text;
    else this.docs.push({ path, text });
    this.openPanel(path);
  }

  /** A call that wrote or edited a doc adds its tab, or updates it. */
  private trackDocument(tool: ToolItem): void {
    const written = docPath(tool);
    if (!written || written === this.planPath) return;
    // A doc written before the chat's folder moved has its tab at the new place.
    const path = this.currentPath(written);
    const doc = this.docs.find((d) => d.path === path);
    // An HTML file outside the chat's folder is most often the work itself (a
    // site's index.html), not a doc written for the user: it gets a tab only
    // as one of the project's docs, or by its link.
    const loosePage = isPage(path) && !doc && !this.isChatDoc(path);
    const text = loosePage ? null : textAfter(tool, doc?.text);
    if (text === null) {
      // The edit doesn't say what the file holds now (Cursor's tools never
      // do), but a doc in the chat's folder is read from disk, and so is one
      // in the project's docs, once the docs list says it is there.
      if (!this.isChatDoc(path)) {
        if (!doc) {
          this.maybeProjectDocs.add(path);
          if (!this.replaying) void this.showProjectDocs();
        }
        return;
      }
      if (!doc) this.docs.push({ path, text: "" });
      if (!this.replaying) void this.refreshDoc(path);
      this.showNewChatDoc(path, !doc);
      return;
    }
    if (doc) doc.text = text;
    else this.docs.push({ path, text });
    // Then the file itself: the user may have edited it since Claude read it.
    if (!this.replaying) void this.refreshDoc(path);
    this.showNewChatDoc(path, !doc);
  }

  /** Markdown files edited without their text, outside the chat's folder: project docs, maybe. */
  private maybeProjectDocs = new Set<string>();

  /**
   * Gives each of those that is a doc of the project its tab, read from disk:
   * a doc the agent itself saved to the project (Cursor), which had no tab
   * until its link was clicked. Other markdown files (a repo's README) get none.
   */
  private async showProjectDocs(): Promise<void> {
    if (this.owner || !this.maybeProjectDocs.size) return;
    const paths = [...this.maybeProjectDocs];
    this.maybeProjectDocs.clear();
    let project: DocEntry[];
    try {
      ({ project } = await listDocs(this.sessionId, this.projectPath.trim()));
    } catch {
      return;
    }
    const plain = (path: string) => path.replace(/\\/g, "/");
    for (const path of paths) {
      if (!project.some((d) => plain(d.path) === plain(path))) continue;
      if (!this.docs.some((d) => d.path === path)) this.docs.push({ path, text: "" });
      void this.refreshDoc(path);
    }
  }

  /**
   * A doc the agent just made in the chat's folder was written for the user
   * to read, so its tab opens at once, as a plan does. Other markdown files
   * (a repo's README, say) only get a tab; later edits don't switch to it.
   */
  private showNewChatDoc(path: string, isNew: boolean): void {
    if (isNew && !this.replaying && this.isChatDoc(path)) this.openPanel(path);
  }

  /** Reads a document's tab again from its file. Left as shown if it can't be read. */
  async refreshDoc(path: string): Promise<void> {
    if (this.owner) return this.owner.refreshDoc(path);
    const doc = this.docs.find((d) => d.path === path);
    if (!doc) return;
    const before = doc.text;
    await this.docIO;
    if (doc.path !== path || !this.docs.includes(doc) || doc.text !== before) return;
    let text: string;
    try {
      text = await readDoc(path);
    } catch (e) {
      // A doc that is gone was moved, renamed or deleted (maybe from another chat): its tab goes.
      await this.docIO;
      if (doc.path === path && this.docs.includes(doc) && String(e).includes("doesn't exist")) this.dropDoc(path);
      return;
    }
    // Typed into while reading: the typing is newer than what was read.
    if (doc.path === path && this.docs.includes(doc) && doc.text === before && doc.text !== text) doc.text = text;
  }

  /** Keeps a document as the user typed it and saves it to its file. */
  async saveDoc(path: string, text: string): Promise<void> {
    const doc = this.docs.find((d) => d.path === path);
    if (!doc) return;
    doc.text = text;
    // Other chats show the pinned row's new name too, without reading the pins again.
    pins.retitle(path, docTitle(text));
    await this.queueDoc(async () => {
      if (!this.docs.includes(doc)) return;
      const at = doc.path;
      try {
        await saveStagedImages(doc, text);
        await writeDoc(at, text);
      } catch (e) {
        this.showError(`Couldn't save ${at}: ${e}`);
      }
    });
  }

  /** Called once each time a turn ends. Used by the self-test. */
  onTurnEnd: (() => void) | null = null;
  /** Called after a message has been handed to the core, which saves the chat. */
  onSent: (() => void) | null = null;
  /** Opens another chat, by its ID or the start of it. Set by the window; a side chat has none. */
  onOpenChat: ((id: string) => void) | null = null;
  /** One of this chat's side chats became the chat with this ID. Set by the window, which opens it. */
  onSideMoved: ((id: string) => void) | null = null;
  /** Answer every approval this way. Used by the self-test only. */
  autoAnswer: Decision | null = null;
  /** Self-test only: a line added to the next plan before it is auto-approved. */
  autoPlanEdit: string | null = null;
  /** Self-test only: a comment put on the next plan before it is auto-answered. */
  autoPlanComment: { quote: string; text: string } | null = null;
  /** Answer the worktree question this way. Used by the self-test only. */
  autoWorktree: WorktreeChoice | null = null;
  /** Answer the new-chats question this way. Used by the self-test only. */
  autoNewChats: NewChatsChoice | null = null;

  private nextId = 0;
  // Live text arrives in many small pieces. They are collected here and applied
  // once per frame, so a fast stream costs one update per frame, not per piece.
  private pendingText = new Map<string, { messageId: string; text: string }>();
  private drafts = new Map<string, TextItem>();
  private frame = 0;
  /** The user pressed stop and the turn hasn't ended yet. */
  private stopping = false;
  /** History is being replayed: events are the record, not news. */
  private replaying = false;

  /** Nothing is running any more: close whatever was left open. */
  private settle(): void {
    for (const item of this.items) {
      if (item.type === "text") item.streaming = false;
      if (item.type === "tool" && item.result === undefined) item.result = "";
      // The worktree, new-chats and site questions outlive the turn: the
      // agent ends its turn to wait for them, and the answer comes as a message.
      if (item.type === "approval" && !APP_QUESTIONS.includes(item.approval) && !item.answered && !item.cancelled)
        this.cancel(item);
    }
    this.drafts.clear();
    this.turnStartedAt = null;
  }

  get busy(): boolean {
    return this.status === "starting" || this.status === "working" || this.status === "waiting_approval";
  }

  get started(): boolean {
    return this.items.length > 0;
  }

  /** Another agent was picked for a chat that has started: the next message hands the chat over. */
  get switching(): boolean {
    return this.started && this.agent !== this.ranOn;
  }

  /** Something is typed, pasted or dropped in the message box. */
  get hasDraft(): boolean {
    return this.draft.trim() !== "" || this.draftImages.length > 0 || this.draftFiles.length > 0;
  }

  /** A line from the app in the chat; nothing is sent. */
  note(text: string): void {
    this.push({ type: "note", text });
  }

  private push<T extends Item>(item: NewItem): T {
    this.items.push({ ...item, id: this.nextId++ } as Item);
    if (item.type === "text") this.pruneChatComments();
    // Read it back so the caller holds the reactive version.
    return this.items[this.items.length - 1] as T;
  }

  /**
   * The card an answer to this request belongs to: the one still open, else
   * the latest. Agents used to count their requests from one in each process,
   * so an older chat's history holds several cards under one ID.
   */
  private askOf(requestId: string): ApprovalItem | undefined {
    let latest: ApprovalItem | undefined;
    for (const item of this.items) {
      if (item.type !== "approval" || item.requestId !== requestId) continue;
      if (!item.answered && !item.cancelled) return item;
      latest = item;
    }
    return latest;
  }

  private flushText = () => {
    this.frame = 0;
    for (const [key, piece] of this.pendingText) {
      let draft = this.drafts.get(key);
      if (!draft) {
        draft = this.push<TextItem>({ type: "text", messageId: piece.messageId, text: "", streaming: true });
        this.drafts.set(key, draft);
      }
      draft.text += piece.text;
    }
    this.pendingText.clear();
  };

  handle(event: AgentEvent): void {
    // A subagent's steps go to chat info only.
    if (this.info.handle(event, this.replaying)) return;
    switch (event.kind) {
      case "session_started":
        this.model = event.model;
        if (event.mode) this.mode = event.mode as Mode;
        break;

      // Claude Code can change mode on its own: approving a plan leaves plan
      // mode, and "allow all edits" switches to auto-accept.
      case "mode_changed":
        this.mode = event.mode as Mode;
        break;

      case "status":
        this.status = event.state;
        if (event.state === "exited") this.compacting = false;
        break;

      case "usage_update":
        this.usage = { window: event.window, utilization: event.utilization };
        break;

      case "text_delta": {
        const key = `${event.message_id}:${event.block_index}`;
        const piece = this.pendingText.get(key);
        if (piece) piece.text += event.text;
        else this.pendingText.set(key, { messageId: event.message_id, text: event.text });
        if (!this.frame) this.frame = requestAnimationFrame(this.flushText);
        break;
      }

      case "assistant_block": {
        if (event.parent_tool_id) break; // subagent traffic: not shown yet
        this.flushText();
        const block = event.block;
        if (block.type === "text") {
          // The finished block is the final truth; it replaces the live draft.
          const live = this.items.find(
            (i): i is TextItem => i.type === "text" && i.streaming && i.messageId === event.message_id,
          );
          if (live && !block.text.trim()) {
            // Nothing left to show (Codex's plan block was cut out for the card).
            this.items.splice(this.items.indexOf(live), 1);
          } else if (live) {
            live.text = block.text;
            live.streaming = false;
          } else if (block.text.trim()) {
            this.push({ type: "text", messageId: event.message_id, text: block.text, streaming: false });
          }
        } else if (block.type === "thinking") {
          this.push({ type: "thinking", text: block.text });
        } else {
          this.push({ type: "tool", toolId: block.tool_id, name: currentToolName(block.name), input: block.input });
        }
        break;
      }

      case "tool_input": {
        // The call was shown before its real name and input arrived.
        const tool = this.items.find((i): i is ToolItem => i.type === "tool" && i.toolId === event.tool_id);
        if (tool) {
          tool.name = currentToolName(event.name);
          tool.input = event.input;
        }
        break;
      }

      case "tool_result": {
        if (event.parent_tool_id) break;
        const tool = this.items.find((i): i is ToolItem => i.type === "tool" && i.toolId === event.tool_id);
        if (tool) {
          tool.isError = event.is_error;
          // Output that is never shown (a file that was read, say) isn't kept.
          tool.result = showsOutput(tool) ? resultText(event.content) : "";
          // A read of an earlier chat keeps only that chat's title, from the
          // first line of what came back (`# Title · agent · last used …`).
          if (!event.is_error && chatsTool(tool) === "read") {
            const title = resultText(event.content).match(/^# (.+) · [^·\n]+ · last used [^·\n]+ · \d+ turns?/);
            if (title) tool.chatTitle = title[1];
          }
          const images = imagesIn(event.content);
          if (images.length) tool.images = images;
          if (!event.is_error) this.trackDocument(tool);
          // A page the agent opened gets its own line, like a plan, with a way
          // to look at it. One it may not use yet didn't open: the site question shows instead.
          if (!event.is_error && tool.name === BROWSER_OPEN) {
            const opened = resultText(event.content).match(/^Opened (\S+)/);
            if (opened) this.push({ type: "page", url: opened[1] });
          }
        }
        break;
      }

      case "approval_request": {
        const item = this.push<ApprovalItem>({
          type: "approval",
          requestId: event.request_id,
          approval: event.approval,
          toolName: currentToolName(event.tool_name),
          title: event.title,
          input: event.input,
          toolId: event.tool_id,
          alwaysLabel: event.always_label,
          foreverLabel: event.forever_label ?? null,
        });
        if (event.approval === "plan") {
          this.plan = item;
          this.planClosed = false;
          this.planDraft = null;
          this.planNote = "";
          delete this.comments[PLAN_TAB];
          // Claude Code drafts the plan in a file of its own; that file is this tab.
          this.planPath = planOf(event.input).path;
          this.docs = this.docs.filter((doc) => doc.path !== this.planPath);
          // Claude is waiting on the user, so the plan is put in front of them;
          // in a side chat it only marks docs, and the side chat stays.
          if (this.replaying) {
            // Nothing to show yet.
          } else if (this.panelOpen && this.panelView === "side") {
            this.panelTab = PLAN_TAB;
          } else {
            this.openPanel(PLAN_TAB);
          }
        }
        if (this.autoAnswer) {
          // A question has no "always"; it is answered with its first options.
          const answers = event.approval === "question" ? firstOptions(event.input) : undefined;
          let plan: string | undefined;
          let message: string | undefined;
          if (event.approval === "plan" && this.autoPlanEdit) {
            plan = `${planOf(event.input).text}\n\n${this.autoPlanEdit}`;
            this.autoPlanEdit = null;
          }
          // Answered as the buttons would: comments go with Approve's plan or Keep planning's words.
          if (event.approval === "plan" && this.autoPlanComment) {
            const { quote, text } = this.autoPlanComment;
            this.autoPlanComment = null;
            if (plan !== undefined) this.planDraft = plan;
            this.addTestComment(PLAN_TAB, this.planText, quote, text);
            if (this.autoAnswer === "deny") message = this.keepPlanningMessage();
            else plan = this.approvedPlan();
          }
          void this.answer(item, answers ? "allow" : this.autoAnswer, message, answers, plan);
        }
        break;
      }

      case "worktree_ask": {
        const item = this.push<ApprovalItem>({
          type: "approval",
          requestId: event.request_id,
          approval: "worktree",
          toolName: "",
          title: "",
          input: null,
          toolId: event.tool_id,
          alwaysLabel: null,
          repoRoot: event.repo_root,
          workName: event.name ?? undefined,
        });
        if (this.autoWorktree) void this.chooseWorktree(item, this.autoWorktree);
        break;
      }

      case "new_chats_ask": {
        const item = this.push<ApprovalItem>({
          type: "approval",
          requestId: event.request_id,
          approval: "new_chats",
          toolName: "",
          title: "",
          input: null,
          toolId: event.tool_id,
          alwaysLabel: null,
          parts: event.parts,
          from: event.from,
        });
        if (this.autoNewChats) void this.chooseNewChats(item, this.autoNewChats);
        break;
      }

      case "site_ask": {
        // Asked while the browser call ran: that call did nothing, so its line says "not run".
        const call = [...this.items]
          .reverse()
          .find((i): i is ToolItem => i.type === "tool" && i.name.startsWith("mcp__tilde_browser__"));
        if (call) call.declined = true;
        this.push<ApprovalItem>({
          type: "approval",
          requestId: event.request_id,
          approval: "site",
          toolName: "",
          title: "",
          input: null,
          toolId: null,
          alwaysLabel: null,
          site: event.site,
          url: event.url,
        });
        break;
      }

      // A side chat's agent was asked for work that changes things.
      case "side_move_ask":
        this.push<ApprovalItem>({
          type: "approval",
          requestId: event.request_id,
          approval: "side_move",
          toolName: "",
          title: "",
          input: null,
          toolId: event.tool_id,
          alwaysLabel: null,
          reason: event.reason ?? undefined,
        });
        break;

      // The first line of a chat that was a side chat.
      case "from_side":
        this.push({ type: "note", text: event.title ? `moved here from a side chat of “${event.title}”` : "moved here from a side chat" });
        break;

      // The core's record of the pick. Live, the card already shows it.
      case "site_chosen": {
        const item = this.askOf(event.request_id);
        if (item && !item.answered) item.answered = event.decision;
        break;
      }

      // The core's record of the pick. Live, the card already shows it.
      case "new_chats_chosen": {
        const item = this.newChatsCard(event.request_id);
        if (item && !item.answered) this.markChatsChosen(item, event.choice);
        break;
      }

      case "new_chats_started": {
        const item = this.newChatsCard(event.request_id);
        if (item) item.started = event.chats;
        break;
      }

      // The core's record of the pick. Live, the card already shows it.
      case "worktree_chosen": {
        const item = [...this.items]
          .reverse()
          .find((i): i is ApprovalItem => i.type === "approval" && i.approval === "worktree");
        if (item && !item.answered) this.markChosen(item, event.choice);
        break;
      }

      case "worktree_changed":
        this.push({ type: "note", text: worktreeNote(event.status, event.branch) });
        break;

      // The chat moved to another agent. The window shows the line as the
      // message is sent (`send`), so only a replay adds it here.
      case "agent_switched":
        this.ranOn = event.to as AgentId;
        // It starts fresh, and what the app told the old one isn't in the chat it rereads.
        this.toldShown = "";
        this.held = null;
        this.usage = null;
        this.model = null;
        if (this.replaying) this.push({ type: "note", text: switchNote(event.to as AgentId, event.model) });
        break;

      case "project_moved":
        this.push({ type: "note", text: `this project's folder moved here from ${event.from}; its chats and docs came along` });
        break;

      case "prs_changed":
        this.prs = event.prs;
        break;

      case "approval_cancelled": {
        const item = this.askOf(event.request_id);
        if (item && !item.answered) this.cancel(item);
        break;
      }

      // The core's record of an answer. Live, the card already shows it.
      // The user edited a plan before approving it; it shows as they wrote it.
      case "plan_edited": {
        const item = this.askOf(event.request_id);
        if (item && item.input && typeof item.input === "object") {
          item.input = { ...(item.input as Record<string, unknown>), plan: event.plan };
        }
        break;
      }

      case "approval_answered": {
        const item = this.askOf(event.request_id);
        if (item && !item.answered) {
          item.answered = event.decision;
          item.answers = event.answers ?? undefined;
          if (event.decision === "deny") this.markDeclined(item);
        }
        break;
      }

      case "interrupted":
        this.stopping = true;
        break;

      case "turn_ended":
        this.flushText();
        this.compacting = false;
        // A turn that went through means the login works now.
        if (event.ok) {
          for (const item of this.items) {
            if (item.type === "signin" && item.state !== "done") item.state = "done";
          }
        }
        // A stopped turn can leave a tool without a result, and nothing can be
        // waiting for an answer once the turn is over.
        this.settle();
        if (this.stopping) this.push({ type: "note", text: "stopped" });
        this.stopping = false;
        // The agent may have written a document some other way (a shell
        // command, Cursor's tools).
        for (const doc of this.docs) if (!doc.closed || this.isChatDoc(doc.path)) void this.refreshDoc(doc.path);
        this.dropSentComments();
        if (!this.replaying) this.diffRevision++;
        this.onTurnEnd?.();
        break;

      case "turn_changes":
        this.push<TurnChangesItem>({
          type: "turn_changes",
          turn: event.turn,
          beforeTree: event.before_tree,
          afterTree: event.after_tree,
          files: event.files,
          added: event.added,
          removed: event.removed,
        });
        if (!this.replaying) {
          this.diffTurn = event.turn;
          this.diffRevision++;
        }
        break;

      case "error":
        this.push({ type: "error", text: event.message });
        break;

      case "compacting":
        this.compacting = event.active;
        break;

      case "title_changed":
        this.title = event.title;
        break;

      case "doc_saved":
        // A live move this chat started: its command updates the tab, and a
        // delayed echo must never rename a new file now occupying `from`.
        // Any other is another chat's rename of a project doc this one names.
        if (this.replaying) this.docSaved(event.from, event.to);
        else if (this.movingFile?.from === event.from) this.movingFile.to = event.to;
        else if (!this.ownMoves.has(`${event.from}\n${event.to}`)) this.followDoc(event.from, event.to);
        break;

      // The agent asked to show something in the panel, or opened a terminal
      // tab (tilde-tab); a side chat's opens in its chat's panel.
      case "show_panel": {
        const chat = this.owner ?? this;
        if (event.tab) terminals.reveal(chat.projectPath.trim(), event.tab);
        if (event.path) void chat.openFile(event.path);
        else if (event.view === "plan") chat.openPanel(chat.plan ? PLAN_TAB : undefined);
        else if (event.view) chat.showView(event.view);
        break;
      }

      // Claude or the user opened, moved or closed a page. The panel isn't
      // switched for Claude; the chat's page line (see tool_result) is how to look.
      case "browser_tabs":
        if (!event.tabs.length) {
          this.leaveBrowser();
          break;
        }
        this.browserTabs = event.tabs;
        this.browserShownTab = event.shown;
        this.browserOn = true;
        break;

      // Earlier items stay on screen; Claude now sees a summary of them.
      case "compacted":
        this.push({ type: "note", text: event.auto ? "compacted automatically" : "compacted" });
        break;

      case "sign_in_needed":
        this.push({ type: "signin", state: "ready" });
        break;

      // Live, the message is already on screen from when it was sent.
      case "user_message":
        if (this.replaying) {
          this.push({
            type: "user",
            text: event.text,
            messageId: event.id ?? undefined,
            queued: !!event.id,
            images: event.images?.length ? event.images : undefined,
          });
        }
        break;

      // A waiting message the user asked to edit. Taken back, it leaves the
      // chat and goes back into the message box, after anything typed there;
      // saved history just drops it (the edit is sent as a new message).
      case "message_withdrawn": {
        const at = this.items.findIndex((i) => i.type === "user" && i.messageId === event.id);
        if (at < 0) break;
        const item = this.items[at] as UserItem;
        item.withdrawing = false;
        if (!event.ok) break;
        this.items.splice(at, 1);
        if (!this.replaying) this.toDraft(item);
        break;
      }

      // Claude took the message in. One sent mid-turn was waiting at the end
      // of the chat; it now belongs after whatever Claude did before reading it.
      case "message_seen": {
        const at = this.items.findIndex((i) => i.type === "user" && i.messageId === event.id);
        if (at < 0) break;
        (this.items[at] as UserItem).queued = false;
        if (at !== this.items.length - 1) this.items.push(...this.items.splice(at, 1));
        break;
      }
    }
  }

  /**
   * Asks to take back a message the agent hasn't read yet, so it can be
   * edited in the message box. If the agent read it first, nothing changes.
   */
  async editQueued(item: UserItem): Promise<void> {
    if (!item.queued || !item.messageId || item.withdrawing) return;
    item.withdrawing = true;
    try {
      if (this.owner) await sideWithdrawMessage(this.sessionId, item.messageId);
      else await withdrawMessage(this.sessionId, item.messageId);
    } catch {
      item.withdrawing = false;
    }
  }

  /**
   * Puts a taken-back message into the message box, after what is typed
   * there. Its files become short words again and its images go back with
   * the draft, so sending it works as if it had just been typed.
   */
  private toDraft(item: UserItem): void {
    const text = item.text.replace(FILE_LINK, (_, label: string, path: string) => {
      const same = this.draftFiles.find((f) => f.path === path);
      if (same) return same.word;
      // Its old word, unless the draft has that word for another file.
      let word = `[${label}]`;
      if (this.draftFiles.some((f) => f.word === word)) word = fileWord(path, this.draftFiles, label.endsWith("/"));
      this.draftFiles.push({ word, path });
      return word;
    });
    for (const image of item.images ?? []) {
      if (!this.draftImages.some((i) => i.n === image.n)) this.draftImages.push(image);
    }
    const typed = this.draft.trimEnd();
    this.draft = typed ? `${typed}\n${text}` : text;
    this.focusDraft++;
  }

  /** Sends a message, with the draft's images whose `[image n]` word is in it. */
  /** `from` is where the images come from: the draft's, or a sent message's when it is sent again. */
  /** Returns the message's id once it is sent. */
  async send(text: string, from: ImageRef[] = this.draftImages): Promise<string | undefined> {
    let message = text.trim();
    if (!message) return;
    // `/btw` goes to the side chat, never to the agent (Claude Code can't run it headless).
    const btw = this.owner ? null : message.match(/^\/btw(?:\s+([\s\S]*))?$/);
    if (btw) {
      const question = (btw[1] ?? "").trim();
      if (question) await this.askSide(question);
      else this.openSide();
      return;
    }
    // A fresh send: the draft's file words become name-and-path links.
    if (from === this.draftImages) {
      message = toLinks(message, this.draftFiles);
      this.draftFiles = [];
    }
    const messageId = crypto.randomUUID();
    const images: ImageRef[] = [];
    for (const [, n] of message.matchAll(IMAGE_WORD)) {
      const image = from.find((i) => i.n === Number(n));
      if (image && !images.includes(image)) images.push(image);
    }
    if (from === this.draftImages) this.draftImages = [];
    // A side chat's first question starts it on the chat's agent as it is now.
    if (this.owner && !this.started) this.agent = this.owner.started ? this.owner.ranOn : this.owner.agent;
    // A chat's first message saves it on the agent picked.
    if (!this.started) this.ranOn = this.agent;
    // A switch goes through with this message: its line sits above it.
    const switched = this.switching && !this.owner ? this.push<NoteItem>({ type: "note", text: switchNote(this.agent, this.modelChoice) }) : null;
    // A message that hands a waiting plan to another agent doesn't wait for
    // the turn: the old agent is stopped and the new one reads it first.
    const handsOver = switched !== null && this.planOnly;
    this.push({ type: "user", text: message, messageId, queued: this.busy && !handsOver, images: images.length ? images : undefined });
    this.stopping = false;
    if (this.turnStartedAt === null) this.turnStartedAt = Date.now();
    try {
      const owner = this.owner;
      if (owner) {
        // Pictures are for the main chat; a side chat gets the words only.
        // The model and effort picked go along only when they are for the
        // agent the side chat runs on, not one picked for the chat's next message.
        const ownPicks = owner.agent === this.agent;
        await sideSend(
          this.sessionId,
          owner.projectPath.trim(),
          this.agent,
          ownPicks ? owner.modelChoice : null,
          ownPicks ? owner.effortChoice : null,
          message,
          messageId,
        );
      } else {
        // A fact, not "the user means X": the agent judges whether it applies.
        // Not with a `/command`: the note would sit in front of it.
        const shown = message.trimStart().startsWith("/") ? "" : this.panelShows;
        const notes = shown && (switched || shown !== this.toldShown) ? [...this.appNotes, `The side panel is showing ${shown}.`] : this.appNotes;
        // A doc started before the chat's first message moves with the chat's
        // folder when this makes the chat: saved as typed first.
        if (this.docs.some((d) => d.path.replace(/\\/g, "/").includes(`/unsent/${this.sessionId}/`))) await this.flushTyping?.();
        await sendMessage(
          this.sessionId,
          this.agent,
          this.projectPath.trim(),
          this.mode,
          this.modelChoice,
          this.effortChoice,
          message,
          messageId,
          images.map((i) => i.n),
          notes,
          this.shownDoc,
        );
        this.appNotes = [];
        if (shown) this.toldShown = shown;
        await this.adoptFolder();
        this.onSent?.();
      }
      return messageId;
    } catch (e) {
      this.turnStartedAt = null;
      if (this.owner && String(e) === SIDE_GONE) {
        await this.owner.redoSide(this.sessionId, message);
        return;
      }
      // The switch didn't happen: its line goes.
      if (switched) this.items = this.items.filter((i) => i.id !== switched.id);
      this.push({ type: "error", text: String(e) });
    }
  }

  /**
   * Runs Claude Code's sign-in, then sends the last message again. The turn
   * that failed never reached the model, so nothing is repeated.
   */
  async signIn(item: SignInItem): Promise<void> {
    item.state = "working";
    item.error = undefined;
    try {
      await signIn(this.agent);
    } catch (e) {
      item.state = "failed";
      item.error = String(e);
      return;
    }
    item.state = "done";
    // The running process read the login when it started and won't see the
    // new one. Asked to close, it is replaced by a fresh one on the next send.
    await closeSession(this.sessionId);
    const last = [...this.items].reverse().find((i): i is UserItem => i.type === "user");
    if (last) await this.send(last.text, last.images ?? []);
  }

  async answer(
    item: ApprovalItem,
    decision: Decision,
    message?: string,
    answers?: Record<string, string>,
    plan?: string,
  ): Promise<void> {
    try {
      await answerApproval(this.sessionId, item.requestId, decision, message, answers, plan);
      if (plan !== undefined && item.input && typeof item.input === "object") {
        item.input = { ...(item.input as Record<string, unknown>), plan };
      }
      if (item === this.plan) {
        this.planDraft = null;
        // The comments went with the answer.
        delete this.comments[PLAN_TAB];
      }
      item.answered = decision;
      item.answers = answers;
      if (decision === "deny") this.markDeclined(item);
    } catch (e) {
      this.push({ type: "error", text: String(e) });
    }
  }

  /** The answer to the worktree question. */
  async chooseWorktree(item: ApprovalItem, choice: WorktreeChoice): Promise<void> {
    try {
      await chooseWorktree(this.sessionId, item.requestId, choice);
      if (!item.answered) this.markChosen(item, choice);
    } catch (e) {
      this.push({ type: "error", text: String(e) });
    }
  }

  /** The answer to the browser's question about a site. */
  async chooseSite(item: ApprovalItem, decision: Decision): Promise<void> {
    try {
      await chooseSite(this.sessionId, item.requestId, decision);
      if (!item.answered) item.answered = decision;
    } catch (e) {
      this.push({ type: "error", text: String(e) });
    }
  }

  /** The answer to the agent's request to start chats. */
  async chooseNewChats(item: ApprovalItem, choice: NewChatsChoice): Promise<void> {
    try {
      await chooseNewChats(this.sessionId, item.requestId, choice);
      if (!item.answered) this.markChatsChosen(item, choice);
    } catch (e) {
      this.push({ type: "error", text: String(e) });
    }
  }

  private newChatsCard(requestId: string): ApprovalItem | undefined {
    return this.items.find(
      (i): i is ApprovalItem => i.type === "approval" && i.approval === "new_chats" && i.requestId === requestId,
    );
  }

  private markChatsChosen(item: ApprovalItem, choice: NewChatsChoice): void {
    item.answered = "allow";
    item.chatsChoice = choice;
  }

  private markChosen(item: ApprovalItem, choice: WorktreeChoice): void {
    item.answered = "allow";
    item.choice = choice;
    // Either way Claude Code's own worktree tool doesn't run.
    this.markDeclined(item);
  }

  private cancel(item: ApprovalItem): void {
    item.cancelled = true;
    this.markDeclined(item);
  }

  /** The tool call behind a denied or cancelled approval never ran; say so, don't call it a failure. */
  private markDeclined(item: ApprovalItem): void {
    const tool = this.items.find((i): i is ToolItem => i.type === "tool" && i.toolId === item.toolId);
    if (tool) tool.declined = true;
  }

  // ---- Side chats (one per tab) ----

  /** Starts an empty side chat in a new tab and shows it. It copies this chat on its first question. */
  newSide(): Chat {
    // Random, not counted: a reloaded window must not reuse an id the core may still know.
    const side = new Chat(`${this.sessionId}#side-${crypto.randomUUID().slice(0, 8)}`, this);
    side.born = ++this.sidesMade;
    // On the chat's agent: the one it runs on, or the one picked if it hasn't started.
    side.agent = side.ranOn = this.started ? this.ranOn : this.agent;
    side.projectPath = this.projectPath;
    side.workPath = this.workPath;
    this.sides.push(side);
    this.sideShown = side.sessionId;
    this.panelView = "side";
    this.panelOpen = true;
    // Read back so the caller holds the reactive version.
    return this.sides.at(-1)!;
  }

  /** Opens the side chat view on the tab on show, starting one if there are none. */
  openSide(): Chat {
    const side = this.side;
    if (!side) return this.newSide();
    this.sideShown = side.sessionId;
    this.panelView = "side";
    this.panelOpen = true;
    return side;
  }

  pickSide(id: string): void {
    this.sideShown = id;
  }

  /** A side chat's tab dragged to place `to` in the row. */
  moveSide(id: string, to: number): void {
    this.sides = moved(this.sides, (s) => s.sessionId === id, to);
  }

  /** The tab before or after the one on show, wrapping round. */
  stepSide(by: number): void {
    const n = this.sides.length;
    if (n < 2) return;
    const at = this.sides.findIndex((s) => s.sessionId === this.side?.sessionId);
    this.sideShown = this.sides[(at + by + n) % n].sessionId;
  }

  /** Asks the side chat on show something, starting one if there are none. */
  async askSide(question: string): Promise<void> {
    await this.openSide().send(question);
  }

  /**
   * Ends a side chat (the one on show if none is named); it is forgotten. The
   * tab beside it takes its place; after the last, the panel goes to another
   * view, or closes.
   */
  async endSide(id: string | undefined = this.side?.sessionId): Promise<void> {
    if (!id || !this.dropSide(id)) return;
    try {
      await sideEnd(id);
    } catch {
      // Nothing running to end.
    }
  }

  /** Takes a side chat's tab out of the row; false if it isn't there. */
  private dropSide(id: string): boolean {
    const at = this.sides.findIndex((s) => s.sessionId === id);
    if (at < 0) return false;
    const wasShown = this.side?.sessionId === id;
    this.sides.splice(at, 1);
    if (wasShown) this.sideShown = this.sides[Math.min(at, this.sides.length - 1)]?.sessionId ?? null;
    if (!this.sides.length && this.panelView === "side") {
      this.panelView = this.browserOn ? "browser" : this.terminalOn ? "terminal" : "docs";
      this.panelOpen = this.panelOpen && this.hasPanelWork;
    }
    return true;
  }

  /** A side chat is on its way to the sidebar. */
  movingOut = $state(false);

  /**
   * Moves a side chat (the one on show if none is named) to the sidebar: it
   * becomes a chat of its own, which opens in its place, and its tab here
   * goes. `goOn`: its agent asked for this and carries on at once. One that
   * hasn't been asked anything has nothing to move. Returns whether it moved.
   */
  async sideToSidebar(id: string | undefined = this.side?.sessionId, goOn = false): Promise<boolean> {
    const side = this.sides.find((s) => s.sessionId === id);
    if (!side || !id || !side.started || side.movingOut) return false;
    side.movingOut = true;
    let moved: string;
    try {
      moved = await sideMove(id, this.projectPath.trim(), goOn);
    } catch (e) {
      side.movingOut = false;
      side.showError(String(e));
      return false;
    }
    // The core has forgotten it: only its tab is left to go.
    this.dropSide(id);
    this.onSideMoved?.(moved);
    return true;
  }

  /** The answer to a side chat's question to become a chat; asked of the side chat itself. */
  async chooseSideMove(item: ApprovalItem, choice: "move" | "stay"): Promise<void> {
    if (!this.owner) return;
    if (choice === "move") {
      await this.owner.sideToSidebar(this.sessionId, true);
      return;
    }
    try {
      await sideDeclineMove(this.sessionId, item.requestId);
      if (!item.answered) item.answered = "deny";
    } catch (e) {
      this.push({ type: "error", text: String(e) });
    }
  }

  /**
   * A side chat whose saved copy was deleted while it sat idle can't go on
   * (the core has forgotten it): its tab closes and the question goes to a
   * new side chat instead.
   */
  async redoSide(id: string, question: string): Promise<void> {
    await this.endSide(id);
    await this.newSide().send(question);
  }

  /** Ends every side chat, when this chat is dropped from the window. */
  endAllSides(): void {
    for (const side of this.sides) void sideEnd(side.sessionId).catch(() => {});
    this.sides = [];
    this.sideShown = null;
  }

  /** Shows a view in the panel, opening the panel if it was hidden. Hiding it is the panel toggle's job. */
  showView(view: PanelView): void {
    if (view === "side") this.openSide();
    else if (view === "browser") this.openBrowser();
    else if (view === "terminal") this.openTerminal();
    else if (view === "info") this.openInfo();
    else if (view === "changes") this.openChanges();
    else this.openPanel();
  }

  async stop(): Promise<void> {
    try {
      this.stopping = true;
      if (this.owner) {
        await sideInterrupt(this.sessionId);
        return;
      }
      await interrupt(this.sessionId);
    } catch (e) {
      this.stopping = false;
      this.push({ type: "error", text: String(e) });
    }
  }

  /**
   * Puts the chat on another agent. Before the first message its mode follows
   * (plan stays plan). After, the new agent starts on its own defaults when
   * the next message hands the chat over; picking the chat's own agent back
   * before then undoes the pick.
   */
  setAgent(agent: AgentId, savedMode: string): void {
    if (agent === this.agent) return;
    if (!this.started) {
      this.agent = agent;
      this.mode = modeFor(agent, this.mode, savedMode);
      this.effortChoice = "default";
      return;
    }
    if (this.agent === this.ranOn) this.held = { mode: this.mode, model: this.modelChoice, effort: this.effortChoice };
    this.agent = agent;
    if (agent === this.ranOn && this.held) {
      this.mode = this.held.mode;
      this.modelChoice = this.held.model;
      this.effortChoice = this.held.effort;
      this.held = null;
      return;
    }
    this.mode = defaultMode(agent, savedMode) as Mode;
    this.effortChoice = "default";
  }

  /** Switch model. A running process is told now; otherwise it applies when one starts. */
  async changeModel(choice: string): Promise<void> {
    this.modelChoice = choice;
    // A pick for an agent the chat is moving to waits for the handover.
    if (this.switching || this.status === "none" || this.status === "exited") return;
    try {
      await setModel(this.sessionId, choice);
    } catch {
      // No live process: the model is passed along with the next message instead.
    }
  }

  /** Pick an effort level for this chat only. A running process is told now; otherwise it applies when one starts. */
  async changeEffort(effort: string): Promise<void> {
    this.effortChoice = effort;
    if (this.switching || this.status === "none") return;
    try {
      // Saved even with no live process, so a resumed chat keeps it.
      await setEffort(this.sessionId, effort);
    } catch {
      // No live process: the level is passed along with the next message instead.
    }
  }

  /** Switch mode. A running process is told now; otherwise it applies when one starts. */
  async changeMode(mode: Mode): Promise<void> {
    this.mode = mode;
    if (this.switching || this.status === "none" || this.status === "exited") return;
    try {
      await setMode(this.sessionId, mode);
    } catch {
      // No live process: the mode is passed along with the next message instead.
    }
  }
}

/** `list` with the first item that `is` picks moved to place `to` (clamped to the end). */
function moved<T>(list: T[], is: (item: T) => boolean, to: number): T[] {
  const at = list.findIndex(is);
  if (at < 0) return list;
  const rest = list.filter((_, i) => i !== at);
  rest.splice(Math.min(to, rest.length), 0, list[at]);
  return rest;
}

/** The quiet line that marks where a chat moved to another agent. */
function switchNote(agent: AgentId, model: string | null): string {
  return model ? `→ ${agentLabel(agent)} · ${modelName(agent, model)}` : `→ ${agentLabel(agent)}`;
}
