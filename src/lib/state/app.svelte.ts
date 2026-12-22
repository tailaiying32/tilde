// The whole window's state: the sidebar's projects and chats, which chat is
// open, and what each chat's process is doing.

import { terminals } from "./terminals.svelte";
import { tabKey } from "./tabKeys";
import {
  chatsAdded,
  deleteSession,
  emptyTrash,
  keepAwakeState,
  listTrash,
  loadSession,
  checkPrs,
  pickFolder,
  pinChat,
  relocateProject,
  renameSession,
  restoreChat,
  sidebar,
  type EditAction,
  type Envelope,
  type KeepAwakeState,
  type Mode,
  type ProjectRow,
  type SessionRow,
  type SessionState,
} from "../ipc";
import { loadCachedModels, modeFor, startingModel } from "../models";
import { loadPrefs, moveProjectPrefs, savePrefs, type ChatsPerProject } from "../themes";
import { Chat } from "./chat.svelte";
import { CLAUDE, type AgentId } from "../ipc";

/** A new chat starts in the mode the user last picked (auto until they pick one). */
function fresh(): Chat {
  const chat = new Chat();
  chat.mode = loadPrefs().mode as Mode;
  return chat;
}

/** What the sidebar shows next to a chat's title. */
export type Dot = "working" | "waiting" | "unseen" | "idle";

export class AppState {
  /** Every project that has chats, most recently used first. */
  projects = $state<ProjectRow[]>([]);
  /** False until the first sidebar load; before it, `projects` is empty, not "no projects". */
  loaded = $state(false);
  /** Chats in the trash, most recently trashed first. */
  trash = $state<SessionRow[]>([]);
  /** The chat on screen. A new one isn't in the sidebar until its first message. */
  current = $state<Chat>(fresh());
  /** What each chat's process is doing, for chats used since the app started. */
  statuses = $state<Record<string, SessionState>>({});
  /** Chats with agents running in the background, which count as working. */
  helpers = $state<Record<string, boolean>>({});
  /** Chats that finished a turn, or need an answer, while another was on screen. */
  unseen = $state<Record<string, boolean>>({});
  /**
   * Questions the app itself put to the user for an agent (a worktree, a
   * site, new chats) and not answered yet, by chat. These come as the agent
   * ends its turn, so its status says idle while the chat still waits on the user.
   */
  asks = $state<Record<string, { id: string; kind: string }[]>>({});
  /** When each chat last came to need the user, to order the sidebar's inbox. */
  needsAt = $state<Record<string, number>>({});
  /** The sidebar gathers chats that need the user in an inbox (a setting). Off, they stay in their folders. */
  inbox = $state(loadPrefs().inbox);

  setInbox(on: boolean): void {
    this.inbox = on;
    savePrefs({ inbox: on });
  }

  /** Labs: offers a universal yolo mode across all agents (still off by default per chat). */
  yoloMode = $state(loadPrefs().yoloMode);

  setYoloMode(on: boolean): void {
    this.yoloMode = on;
    savePrefs({ yoloMode: on });
  }

  /** Hovering a chat waiting on a prompt opens its peek card in the sidebar (a setting). */
  hoverPreview = $state(loadPrefs().hoverPreview);

  setHoverPreview(on: boolean): void {
    this.hoverPreview = on;
    savePrefs({ hoverPreview: on });
  }

  /** Mac menu bar card drops down briefly when a chat blocks (see `menubarPopupsInFront`). */
  menubarPopups = $state(loadPrefs().menubarPopups);

  setMenubarPopups(on: boolean): void {
    this.menubarPopups = on;
    savePrefs({ menubarPopups: on });
  }

  /** The pop-ups also show while Tilde is the app in front. */
  menubarPopupsInFront = $state(loadPrefs().menubarPopupsInFront);

  setMenubarPopupsInFront(on: boolean): void {
    this.menubarPopupsInFront = on;
    savePrefs({ menubarPopupsInFront: on });
  }

  /** How many recent chats each open project shows in the sidebar (a setting). */
  chatsPerProject = $state<ChatsPerProject>(loadPrefs().chatsPerProject);

  setChatsPerProject(limit: ChatsPerProject): void {
    this.chatsPerProject = limit;
    savePrefs({ chatsPerProject: limit });
  }
  /** The newest reading of each usage limit, by agent and then limit name.
   *  Limits are per account, so any chat's reading counts. Saved, because an
   *  agent reports a limit only after a reply from a model it applies to. */
  limits = $state<Limits>(loadLimits());
  /** A problem opening or deleting a chat, shown in the sidebar. */
  problem = $state("");
  /** Keep awake, while it is on: holds the computer awake while the user is away. */
  keepAwake = $state<KeepAwakeState | null>(null);

  /** Goes up each time a new chat is asked for, so the message box takes the cursor. */
  focusBox = $state(0);

  /** The user's home folder; where a first chat starts. */
  home = $state("");
  /** The model new chats start on in a project with no pick of its own, and its agent. */
  defaultModel = "default";
  defaultAgent: AgentId = "claude-code";
  /** The agents installed here; empty until checked. */
  agents = $state<AgentId[]>([]);

  /** A new chat's agent, model and mode: the last ones picked (the model in its project). */
  startChat(chat: Chat): void {
    const pick = this.pickFor(chat.projectPath);
    chat.agent = pick.agent;
    chat.modelChoice = pick.model;
    chat.mode = modeFor(chat.agent, loadPrefs().mode, loadPrefs().mode);
  }

  /** The model last picked in `folder`, if its agent is installed; else the last one picked anywhere. */
  private pickFor(folder: string): { agent: AgentId; model: string } {
    const saved = loadPrefs().projectModels[folder.trim()];
    const agent = saved?.agent as AgentId | undefined;
    if (saved && agent && (!this.agents.length || this.agents.includes(agent))) {
      return { agent, model: startingModel(saved.model, agent, loadCachedModels()) };
    }
    return { agent: this.defaultAgent, model: this.defaultModel };
  }

  /** A new chat moved to another folder takes that project's model, unless one was picked in it. */
  followProject(chat: Chat): void {
    if (chat.started || chat.modelPicked) return;
    const pick = this.pickFor(chat.projectPath);
    chat.setAgent(pick.agent, loadPrefs().mode);
    chat.modelChoice = pick.model;
  }

  /** A model picked in a chat: kept for its project, and for projects with no pick yet. */
  rememberModel(chat: Chat, agent: AgentId, model: string): void {
    chat.modelPicked = true;
    this.defaultAgent = agent;
    this.defaultModel = model;
    const folder = chat.projectPath.trim();
    const projectModels = { ...loadPrefs().projectModels };
    if (folder) projectModels[folder] = { agent, model };
    savePrefs({ model, agent, projectModels });
  }

  // Chats opened since the app started stay in memory, so switching back is
  // instant and a chat that is still working keeps receiving its events.
  private chats = new Map<string, Chat>();

  constructor() {
    this.adopt(this.current);
  }

  private adopt(chat: Chat): void {
    this.chats.set(chat.sessionId, chat);
    chat.onSent = () => void this.refresh();
    // A doc renamed or moved in one chat: its tab in every other open chat follows.
    chat.onDocMoved = (from, to) => {
      for (const other of this.chats.values()) if (other !== chat) other.followDoc(from, to);
    };
    // A chat named in another (found by its agent, or picked with @) opens by
    // its ID or the start of it: agents are shown the first 8 characters.
    chat.onOpenChat = (id) => {
      const session = this.projects.flatMap((p) => p.sessions).find((s) => s.id.startsWith(id));
      if (session) void this.open(session.id);
    };
    chat.onSideMoved = (id) => void this.sideMoved(id);
  }

  /** A side chat moved to the sidebar: the chat it became joins the list and comes into view. */
  async sideMoved(id: string): Promise<void> {
    await this.refresh();
    await this.open(id);
  }

  /** Handles Mac Edit menu keys (undo, redo, find) routed from the core. */
  onEditKey: ((action: EditAction) => void) | null = null;

  /** Every event from the core comes through here. */
  route(envelope: Envelope): void {
    const { session_id: id, event } = envelope;
    // The terminal's tabs belong to a project, not a chat.
    if (event.kind === "terminal_tabs") {
      terminals.set(event.project, event.tabs);
      return;
    }
    if (event.kind === "tab_key") {
      tabKey(this.current, event.action);
      return;
    }
    if (event.kind === "edit_key") {
      this.onEditKey?.(event.action);
      return;
    }
    if (event.kind === "keep_awake") {
      this.keepAwake = event.mode && event.ends_at ? { mode: event.mode, ends_at: event.ends_at } : null;
      return;
    }
    // A chat started in a moved project's new folder (or a bookmark check) brought the project along.
    if (event.kind === "project_moved") {
      this.projectMoved(event.from, event.to);
      void this.refresh();
      if (!id) return;
    }
    // A side chat's events belong to it alone: no sidebar mark, no usage reading.
    const side = id.indexOf("#side-");
    if (side > 0) {
      this.chats
        .get(id.slice(0, side))
        ?.sides.find((s) => s.sessionId === id)
        ?.handle(event);
      return;
    }
    if (event.kind === "status") {
      if (event.state === "waiting_approval" && this.statuses[id] !== "waiting_approval") this.needsAt[id] = Date.now();
      this.statuses[id] = event.state;
    }
    if (event.kind === "background_work") this.helpers[id] = event.agents > 0;
    // A process that ended took its background agents with it.
    if (event.kind === "status" && event.state === "exited") delete this.helpers[id];
    if (event.kind === "usage_update" && event.window) {
      const agent =
        event.agent ??
        this.chats.get(id)?.ranOn ??
        this.projects.flatMap((p) => p.sessions).find((s) => s.id === id)?.agent;
      if (agent) {
        const reading = { utilization: event.utilization, resetsAt: event.resets_at };
        this.limits = { ...this.limits, [agent]: { ...this.limits[agent], [event.window]: reading } };
        localStorage.setItem(LIMITS_KEY, JSON.stringify(this.limits));
      }
    }
    this.trackAsk(id, event);
    // These change the chat's row (title, worktree, pull request).
    if (
      event.kind === "title_changed" ||
      event.kind === "worktree_changed" ||
      event.kind === "worktree_chosen" ||
      event.kind === "prs_changed" ||
      // Chats started from this one join the sidebar.
      event.kind === "new_chats_started"
    ) {
      void this.refresh();
    }
    this.chats.get(id)?.handle(event);
    const needsYou = event.kind === "approval_request" || event.kind === "worktree_ask";
    if (event.kind === "approval_request") this.needsAt[id] = Date.now();
    if (id !== this.current.sessionId && (event.kind === "turn_ended" || needsYou)) {
      this.unseen[id] = true;
      this.needsAt[id] = Date.now();
    }
  }

  /** Keeps `asks` in step: a question opens, then is answered, skipped by a reply, or withdrawn. */
  private trackAsk(id: string, event: Envelope["event"]): void {
    const open = this.asks[id] ?? [];
    switch (event.kind) {
      case "worktree_ask":
      case "site_ask":
      case "new_chats_ask":
        if (!open.some((a) => a.id === event.request_id)) {
          this.asks[id] = [...open, { id: event.request_id, kind: event.kind }];
          this.needsAt[id] = Date.now();
        }
        return;
      case "worktree_chosen":
        if (open.length) this.asks[id] = open.filter((a) => a.kind !== "worktree_ask");
        return;
      case "site_chosen":
      case "new_chats_chosen":
      case "approval_answered":
      case "approval_cancelled":
        if (open.length) this.asks[id] = open.filter((a) => a.id !== event.request_id);
        return;
    }
  }

  /** Asks whether keep awake is on: after a reload the window starts blank. */
  async loadKeepAwake(): Promise<void> {
    this.keepAwake = await keepAwakeState().catch(() => null);
  }

  /** The titles of chats waiting for the user's answer. */
  waitingChats(): string[] {
    const sessions = this.projects.flatMap((p) => p.sessions);
    return Object.entries(this.statuses)
      .filter(([, state]) => state === "waiting_approval")
      .map(([id]) => sessions.find((s) => s.id === id)?.title || "untitled");
  }

  dot(sessionId: string): Dot {
    const status = this.statuses[sessionId];
    // A question waits on the user whether the agent stopped mid-turn or ended its turn to ask.
    if (status === "waiting_approval" || this.asks[sessionId]?.length) return "waiting";
    if (status === "starting" || status === "working" || this.helpers[sessionId]) return "working";
    return this.unseen[sessionId] ? "unseen" : "idle";
  }

  async refresh(): Promise<void> {
    try {
      [this.projects, this.trash] = await Promise.all([sidebar(), listTrash()]);
      this.loaded = true;
    } catch (e) {
      this.problem = String(e);
      return;
    }
    // Open chats follow their rows: a worktree made, put away or merged, a PR.
    for (const row of [...this.projects.flatMap((p) => p.sessions), ...this.trash]) {
      this.chats.get(row.id)?.syncRow(row);
    }
  }

  /** The catch-up under way, so that no chat's stamp is asked with twice at once. */
  private catching: Promise<void> | null = null;

  /**
   * The window came back to the front. Tilde in a terminal may have been at
   * work meanwhile: the sidebar is read again, and the chats in memory take
   * in what was added to them there.
   */
  cameBack(): Promise<void> {
    this.catching ??= this.catchUp().finally(() => (this.catching = null));
    return this.catching;
  }

  private async catchUp(): Promise<void> {
    await this.refresh();
    // A chat at work here is this app's alone meanwhile.
    const seen: Record<string, number> = {};
    for (const chat of this.chats.values()) if (chat.started && !chat.busy) seen[chat.sessionId] = chat.stamp;
    if (!Object.keys(seen).length) return;
    const added = await chatsAdded(seen).catch(() => []);
    const rows = new Map(this.projects.flatMap((p) => p.sessions).map((row) => [row.id, row]));
    for (const { session_id: id, events, stamp } of added) {
      const chat = this.chats.get(id);
      // Started a turn while this was asked: it is asked again next time, with the same stamp.
      if (!chat || chat.busy) continue;
      chat.stamp = stamp;
      chat.catchUp(events, rows.get(id));
    }
  }

  /** The last project whose folder moved, for the sidebar to swap what it keeps by path. */
  moved = $state<{ from: string; to: string } | null>(null);

  /** A project's folder moved: what the window keeps by its path follows. */
  private projectMoved(from: string, to: string): void {
    moveProjectPrefs(from, to);
    this.moved = { from, to };
    // A new chat not sent yet has no row to follow; saved ones do at the next refresh.
    for (const chat of this.chats.values()) if (chat.projectPath.trim() === from) chat.projectPath = to;
  }

  /**
   * A project's folder is gone (moved or renamed): asks where it is now, and
   * has everything kept for it follow.
   */
  async locate(from: string): Promise<void> {
    const picked = await pickFolder(from.replace(/[\\/][^\\/]*[\\/]?$/, "") || undefined);
    if (!picked) return;
    this.problem = "";
    try {
      await relocateProject(from, picked);
    } catch (e) {
      this.problem = String(e);
      return;
    }
    this.projectMoved(from, picked);
    await this.refresh();
  }

  /**
   * Starts a new chat in `folder` (default: the open chat's folder). A new chat
   * left there with something typed in it comes back instead of a blank one.
   */
  newChat(folder?: string): void {
    this.focusBox++;
    const left = this.current;
    // A full-screen panel would hide the new chat's screen.
    left.panelWide = false;
    if (!left.started && (!folder || sameFolder(left.projectPath, folder))) return;
    const target = folder ?? (left.projectPath || this.home);
    const unsent = this.unsentIn(target);
    // An untouched new chat moves rather than piling up.
    if (!left.started && !left.hasDraft && !unsent) {
      left.projectPath = target;
      return;
    }
    this.current = unsent ?? this.blankIn(target);
    this.current.panelWide = false;
    this.leave(left);
  }

  /** A new chat in `folder`, not sent yet, with something typed in it. */
  private unsentIn(folder: string): Chat | undefined {
    for (const chat of this.chats.values()) {
      if (chat === this.current || chat.started || !chat.hasDraft) continue;
      if (sameFolder(chat.projectPath, folder)) return chat;
    }
    return undefined;
  }

  private blankIn(folder: string): Chat {
    const chat = fresh();
    chat.projectPath = folder;
    this.startChat(chat);
    this.adopt(chat);
    return chat;
  }

  /** Forgets a chat just switched away from if it holds nothing: never sent, nothing typed. Its side chats end with it. */
  private leave(chat: Chat): void {
    if (chat.started || chat.hasDraft) return;
    chat.endAllSides();
    this.chats.delete(chat.sessionId);
  }

  /** Chats being read from the core right now, so two askers share one read. */
  private loading = new Map<string, Promise<Chat>>();

  /** The chat in memory, read from the core if it wasn't opened since the app started. */
  private load(sessionId: string): Promise<Chat> {
    const have = this.chats.get(sessionId);
    if (have) return Promise.resolve(have);
    let wait = this.loading.get(sessionId);
    if (!wait) {
      wait = loadSession(sessionId)
        .then((saved) => {
          const chat = Chat.fromSaved(saved.session, saved.events, saved.live, saved.chat_folder, saved.stamp);
          // Claude may have opened a page while the chat wasn't loaded here.
          void chat.loadBrowser();
          this.adopt(chat);
          return chat;
        })
        .finally(() => this.loading.delete(sessionId));
      this.loading.set(sessionId, wait);
    }
    return wait;
  }

  /** A chat to look at without opening it (the sidebar's peek card); null if it can't be read. */
  async peek(sessionId: string): Promise<Chat | null> {
    try {
      return await this.load(sessionId);
    } catch {
      return null;
    }
  }

  /** Chats waiting on the user or finished unseen, the open one left out; newest first. */
  get needing(): { session: SessionRow; project: ProjectRow }[] {
    const out: { session: SessionRow; project: ProjectRow }[] = [];
    for (const project of this.projects) {
      for (const session of project.sessions) {
        if (session.id === this.current.sessionId) continue;
        const dot = this.dot(session.id);
        if (dot === "waiting" || dot === "unseen") out.push({ session, project });
      }
    }
    return out.sort((a, b) => (this.needsAt[b.session.id] ?? 0) - (this.needsAt[a.session.id] ?? 0));
  }

  /** Every chat currently blocked waiting on the user, the open one included; newest first. */
  get waiting(): { session: SessionRow; project: ProjectRow }[] {
    const out: { session: SessionRow; project: ProjectRow }[] = [];
    for (const project of this.projects) {
      for (const session of project.sessions) {
        if (this.dot(session.id) === "waiting") out.push({ session, project });
      }
    }
    return out.sort((a, b) => (this.needsAt[b.session.id] ?? 0) - (this.needsAt[a.session.id] ?? 0));
  }

  async open(sessionId: string): Promise<void> {
    if (sessionId === this.current.sessionId) return;
    this.problem = "";
    // Its pull requests may have been merged or closed since it was last seen.
    void checkPrs(sessionId).catch(() => {});
    let chat: Chat;
    try {
      chat = await this.load(sessionId);
    } catch (e) {
      this.problem = String(e);
      void this.refresh();
      return;
    }
    const left = this.current;
    this.current = chat;
    this.leave(left);
    delete this.unseen[sessionId];
  }

  /** Gives a chat a new name; an empty name changes nothing. */
  async rename(sessionId: string, title: string): Promise<void> {
    if (!title.trim()) return;
    this.problem = "";
    try {
      await renameSession(sessionId, title);
    } catch (e) {
      this.problem = String(e);
      return;
    }
    await this.refresh();
  }

  /** Pinned chats, for the sidebar's pinned section, in the order pinned. */
  get pinnedChats(): { session: SessionRow; project: ProjectRow }[] {
    const out: { session: SessionRow; project: ProjectRow }[] = [];
    for (const project of this.projects) {
      for (const session of project.sessions) if (session.pinned_at !== null) out.push({ session, project });
    }
    return out.sort((a, b) => a.session.pinned_at! - b.session.pinned_at!);
  }

  /** Pins a chat to the sidebar's pinned section, or unpins it. */
  async pin(sessionId: string, pinned: boolean): Promise<void> {
    this.problem = "";
    try {
      await pinChat(sessionId, pinned);
    } catch (e) {
      this.problem = String(e);
      return;
    }
    await this.refresh();
  }

  /** Takes a chat out of the trash. */
  async restore(sessionId: string): Promise<void> {
    this.problem = "";
    try {
      await restoreChat(sessionId);
    } catch (e) {
      this.problem = String(e);
    }
    await this.refresh();
  }

  /** Deletes every chat in the trash for good. */
  async emptyTrash(): Promise<void> {
    this.problem = "";
    try {
      await emptyTrash();
    } catch (e) {
      this.problem = String(e);
    }
    for (const row of this.trash) {
      if (row.id !== this.current.sessionId) this.chats.delete(row.id);
    }
    if (this.trash.some((row) => row.id === this.current.sessionId)) this.newChat();
    await this.refresh();
  }

  /** Moves a chat to the trash. */
  async remove(sessionId: string): Promise<void> {
    this.problem = "";
    try {
      await deleteSession(sessionId);
    } catch (e) {
      this.problem = String(e);
      return;
    }
    const folder = this.chats.get(sessionId)?.projectPath;
    this.chats.delete(sessionId);
    delete this.statuses[sessionId];
    delete this.helpers[sessionId];
    delete this.unseen[sessionId];
    delete this.needsAt[sessionId];
    delete this.asks[sessionId];
    if (this.current.sessionId === sessionId) {
      const target = folder || this.home;
      this.current = this.unsentIn(target) ?? this.blankIn(target);
    }
    await this.refresh();
  }
}

function sameFolder(a: string, b: string): boolean {
  return a.trim() === b.trim();
}

/** One usage limit: how much is spent (0 to 1) and when it starts over (seconds since 1970). */
export type Limit = { utilization: number; resetsAt: number | null };
export type Limits = Partial<Record<AgentId, Record<string, Limit>>>;

const LIMITS_KEY = "tilde.limits";

// Other agents' window names that an older build could misfile under Claude Code.
const NON_CLAUDE_LIMIT = /\b(gemini|gpt|5h|week|month|day)\b/i;

function loadLimits(): Limits {
  try {
    const limits = JSON.parse(localStorage.getItem(LIMITS_KEY) ?? "{}") as Limits;
    const claude = limits[CLAUDE];
    if (claude) {
      let cleaned = false;
      for (const key of Object.keys(claude)) {
        if (NON_CLAUDE_LIMIT.test(key)) {
          delete claude[key];
          cleaned = true;
        }
      }
      if (cleaned) localStorage.setItem(LIMITS_KEY, JSON.stringify(limits));
    }
    return limits;
  } catch {
    return {};
  }
}
