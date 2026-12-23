<script lang="ts">
  // The window: the sidebar of projects and chats, the open chat, and the side
  // panel for its plan and documents, in the Quiet Terminal look.
  import { onMount, tick, untrack } from "svelte";
  import { homeDir } from "@tauri-apps/api/path";
  import "./app.css";
  import ChatView from "./lib/chat/ChatView.svelte";
  import Composer from "./lib/chat/Composer.svelte";
  import SidePanel from "./lib/panel/SidePanel.svelte";
  import ImageViewer from "./lib/ImageViewer.svelte";
  import Settings, { type SettingsTab } from "./lib/Settings.svelte";
  import Sidebar from "./lib/Sidebar.svelte";
  import TopBar from "./lib/TopBar.svelte";
  import BarIcon from "./lib/BarIcon.svelte";
  import KeepAwake from "./lib/KeepAwake.svelte";
  import {
    type ModelInfo,
    type AgentId,
    AGENTS,
    CLAUDE,
    CODEX,
    inOrder,
    autotest,
    autotestReport,
    bugReport,
    autotestWait,
    browserNavigate,
    checkSetup,
    connectProvider,
    disconnectProvider,
    closeSession,
    listModels,
    sideEndAll,
    subscribe,
    terminalText,
    terminalWrite,
    type Decision,
    type Mode,
    type NewChatsChoice,
    type WorktreeChoice,
    type SetupInfo,
    openFile,
  } from "./lib/ipc";
  import { attach } from "./lib/chat/images";
  import { pageCommentList } from "./lib/chat/pageSource";
  import { isPage } from "./lib/paths";
  import {
    followList,
    keepEfforts,
    loadCachedModels,
    loadModelPicks,
    saveCachedModels,
    saveModelPick,
    shownFor,
    startingModel,
    visibleModels,
    type AgentModels,
    type AgentPicks,
  } from "./lib/models";
  import { AppState } from "./lib/state/app.svelte";
  import { terminals } from "./lib/state/terminals.svelte";
  import { pins } from "./lib/state/pins.svelte";
  import { MAC, tabKeyFrom } from "./lib/state/tabKeys";
  import { closeFind, openFind, openFindIn } from "./lib/find";
  import { installHistoryKeys, runHistory } from "./lib/history";
  import { mountMenubarBridge } from "./lib/menubar.svelte";
  import type { Chat } from "./lib/state/chat.svelte";
  import {
    applyAppIcon,
    applyCommentButton,
    applyFontSize,
    applyPanelWidth,
    applySize,
    applyTheme,
    loadPrefs,
    savePrefs,
    shownTheme,
    sizes,
    systemIsDark,
    themes,
    watchSystem,
    type Appearance,
    type Size,
  } from "./lib/themes";

  const prefs = loadPrefs();
  // Applied here as well as in the effect below, so the window never starts in the wrong colours.
  applyTheme(shownTheme(prefs.appearance, prefs.darkTheme, prefs.lightTheme, systemIsDark()));
  applySize(prefs.size);
  applyFontSize(prefs.fontSize);
  applyPanelWidth(prefs.panelWidth);
  applyCommentButton(prefs.commentButton);
  void applyAppIcon(prefs.appIcon, true);

  const app = new AppState();
  app.defaultAgent = prefs.agent as AgentId;
  app.defaultModel = startingModel(prefs.model, app.defaultAgent, loadCachedModels());
  app.startChat(app.current);
  const chat = $derived(app.current);
  // A new chat takes the model last picked in its folder, as the folder is set or changed.
  $effect(() => {
    void chat.projectPath;
    untrack(() => app.followProject(chat));
  });
  const panelOpen = $derived(chat.panelOpen);

  // The project's other chats, newest first, for the message box's @ pick.
  const otherChats = $derived(
    (app.projects.find((p) => p.path === chat.projectPath)?.sessions ?? []).filter((s) => s.id !== chat.sessionId),
  );
  // Full screen panel: it covers the chat, never the sidebar. Hiding the
  // panel ends it, so the panel always comes back at its own width.
  const wide = $derived(panelOpen && chat.panelWide);
  $effect(() => {
    if (!panelOpen && chat.panelWide) chat.panelWide = false;
  });

  // The sidebar put away, kept across quits. Its button stays in one spot
  // (by the window buttons on a Mac) whether the sidebar shows or not.
  let sidebarHidden = $state(prefs.sidebarHidden);
  function toggleSidebar() {
    sidebarHidden = !sidebarHidden;
    savePrefs({ sidebarHidden });
  }

  /** Typing somewhere, where Escape belongs to the box. */
  function typing(target: EventTarget | null): boolean {
    const el = target as HTMLElement | null;
    return !!el && (el.tagName === "INPUT" || el.tagName === "TEXTAREA" || el.isContentEditable);
  }

  // A browser page can take the window's keys for a moment (the core hands
  // them straight back; see `guard_keys` in browser.rs). The box being typed in loses its cursor then, so it gets it
  // back when the keys return with nothing else picked.
  let lastBox: HTMLElement | null = null;
  function noteFocus(e: FocusEvent) {
    if (typing(e.target)) lastBox = e.target as HTMLElement;
  }
  function keysBack() {
    if (document.activeElement && document.activeElement !== document.body) return;
    if (lastBox?.isConnected) lastBox.focus({ preventScroll: true });
  }

  // Two picked themes, and which shows: one of them always, or whichever the
  // system is in, switching the moment it does.
  let darkTheme = $state(prefs.darkTheme);
  let lightTheme = $state(prefs.lightTheme);
  let appearance = $state<Appearance>(prefs.appearance);
  let systemDark = $state(systemIsDark());
  watchSystem((dark) => (systemDark = dark));
  $effect(() => applyTheme(shownTheme(appearance, darkTheme, lightTheme, systemDark)));
  let size = $state<Size>(prefs.size);
  let fontSize = $state(prefs.fontSize);
  let setup = $state<SetupInfo | null>(null);
  let showSettings = $state(false);
  let settingsTab = $state<SettingsTab>("appearance");

  function openSettings(tab?: SettingsTab) {
    if (tab) settingsTab = tab;
    showSettings = true;
  }

  function applySetup(next: SetupInfo) {
    setup = next;
    app.agents = inOrder(next.agents);
    if (app.agents.length && !app.agents.includes(app.defaultAgent)) {
      app.defaultAgent = app.agents[0];
      app.defaultModel = startingModel("", app.defaultAgent, models);
    }
    if (app.current.items.length === 0 && app.agents.length && !app.agents.includes(app.current.agent)) {
      app.current.setAgent(app.agents[0], loadPrefs().mode);
      app.followProject(app.current);
    }
  }

  async function onConnectProvider(agent: AgentId) {
    const next = await connectProvider(agent);
    applySetup(next);
    void refreshModels(agent);
  }

  async function onDisconnectProvider(agent: AgentId) {
    const next = await disconnectProvider(agent);
    applySetup(next);
  }

  // Cmd+, (Ctrl+, on Windows) opens settings, as in most apps; Escape closes
  // them. Cmd+N starts a new chat. Cmd+F finds in the view last clicked or
  // typed in. Cmd+S shows or hides the sidebar (Cmd+B is bold in text boxes).
  // Escape also closes an open find box first, or ends a full screen panel.
  function onKey(e: KeyboardEvent) {
    // In a terminal, Ctrl keys belong to the shell (Ctrl+C, Ctrl+N, Ctrl+R...),
    // except Ctrl+Shift+F off Mac which opens terminal find.
    if (terminals.focused() && e.ctrlKey && !e.metaKey) {
      if (!MAC && e.shiftKey && !e.altKey && e.key.toLowerCase() === "f") {
        if (!chat.viewing && openFind()) e.preventDefault();
      }
      return;
    }
    if (tabKeyFrom(app.current, e)) {
      e.preventDefault();
      return;
    }
    if (e.key === "," && (e.metaKey || e.ctrlKey)) {
      e.preventDefault();
      showSettings = !showSettings;
    } else if (e.key.toLowerCase() === "n" && (e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey) {
      // A new chat in the open chat's folder, ready to type in.
      e.preventDefault();
      showSettings = false;
      app.newChat();
    } else if (e.key.toLowerCase() === "f" && (e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey) {
      // Find in the view last clicked or typed in (see find.ts).
      if (!chat.viewing && openFind()) e.preventDefault();
    } else if (e.key.toLowerCase() === "s" && (e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey) {
      e.preventDefault();
      toggleSidebar();
    } else if (e.key === "Escape" && closeFind()) {
      e.preventDefault();
    } else if (e.key === "Escape" && showSettings) {
      showSettings = false;
    } else if (e.key === "Escape" && wide && !chat.viewing && !(typing(e.target) && e.target === document.activeElement) && !e.defaultPrevented) {
      chat.panelWide = false;
    }
  }
  // Mac Edit menu keys (Cmd+Z, Cmd+Shift+Z, Cmd+F) routed through the core.
  app.onEditKey = (action) => {
    if (action === "undo" || action === "redo") {
      runHistory(action);
    } else if (action === "find-browser") {
      if (!showSettings && !chat.viewing) {
        if (!openFindIn(document.querySelector<HTMLElement>(".browser-view"))) openFind();
      }
    } else if (action === "find") {
      if (!chat.viewing) openFind();
    }
  };
  $effect(() => installHistoryKeys());
  $effect(() => (MAC ? mountMenubarBridge(app) : undefined));
  // Keys the terminal leaves to the window: the app's own Cmd shortcuts,
  // the tab keys among them (see tabKeys.ts), and Ctrl+Shift+F off Mac.
  terminals.keys = (e) =>
    (e.metaKey &&
      !e.ctrlKey &&
      (["t", "n", ",", "w", "s", "f"].includes(e.key.toLowerCase()) ||
        (e.shiftKey && (e.code === "BracketLeft" || e.code === "BracketRight")))) ||
    (!MAC && e.ctrlKey && e.shiftKey && !e.metaKey && !e.altKey && e.key.toLowerCase() === "f");
  // Opening a chat, from the sidebar or the trash, puts settings away.
  let shownChat = app.current.sessionId;
  $effect(() => {
    if (chat.sessionId !== shownChat) {
      shownChat = chat.sessionId;
      showSettings = false;
    }
  });
  // Last known list first; refreshed from each agent once it has been found.
  let models = $state<AgentModels>(loadCachedModels());
  // Why an agent's list couldn't be read the last time, for Settings.
  let modelErrors = $state<Partial<Record<AgentId, string>>>({});
  // Which of each agent's models the menu shows, picked in Settings.
  let modelPicks = $state<AgentPicks>(loadModelPicks());
  const shownModels = $derived(
    Object.fromEntries(AGENTS.map((agent) => [agent, shownFor(agent, modelPicks[agent], models[agent])])) as Record<AgentId, string[]>,
  );
  const menuModels = $derived(
    Object.fromEntries(AGENTS.map((agent) => [agent, visibleModels(agent, models[agent], modelPicks[agent])])) as AgentModels,
  );

  onMount(async () => {
    await subscribe((envelope) => app.route(envelope));
    void app.loadKeepAwake();
    // Side chats aren't kept across a reload: end any the last window left running.
    void sideEndAll().catch(() => {});
    app.home = await homeDir();
    await app.refresh();
    // Back from somewhere else, a terminal with Tilde in it maybe: the chats follow what was done there.
    window.addEventListener("focus", () => void app.cameBack());
    // A first chat starts where the last one was, or at home.
    app.current.projectPath = app.projects[0]?.path ?? app.home;
    const existingUser = localStorage.getItem("tilde.prefs") !== null;
    const initialSetup = await checkSetup(existingUser);
    applySetup(initialSetup);
    app.followProject(app.current);
    // Each list starts an agent process: after the first paint, not during
    // it (process starts are slow on Windows). The last lists show meanwhile.
    const agents = initialSetup.agents;
    setTimeout(() => agents.forEach((agent) => void refreshModels(agent)), 3000);
    void runSelfTest();
  });

  /** Effort levels are read only for shown models on agents that probe them one by one. */
  async function refreshModels(agent: AgentId) {
    try {
      const pick = modelPicks[agent];
      const current = shownFor(agent, pick, models[agent]);
      const asked = current.length ? current : undefined;
      const list = await listModels(agent, asked);
      delete modelErrors[agent];
      if (list.length === 0) return;
      setAgentModels(agent, keepEfforts(list, models[agent]));
      const next = followList(agent, pick, models[agent]);
      modelPicks[agent] = next;
      saveModelPick(agent, next);
      if (asked && agent !== CODEX) {
        const added = next.shown.filter((v) => !asked.includes(v));
        if (added.length) await readEfforts(agent, added);
      }
    } catch (e) {
      // Keep the list we have; the picker still works with it.
      modelErrors[agent] = String(e);
    }
  }

  /** A self-test model name: "<agent>:<model>" ("cursor:", "codex:", "antigravity:", "claude:") or a plain Claude one. */
  function testModel(name: string): [AgentId, string] {
    for (const agent of AGENTS.filter((a) => a !== CLAUDE)) {
      if (name.startsWith(`${agent}:`)) return [agent, name.slice(agent.length + 1)];
    }
    return [CLAUDE, name.replace(/^claude:/, "")];
  }

  function setAgentModels(agent: AgentId, list: ModelInfo[]) {
    models[agent] = list;
    saveCachedModels(agent, list);
  }

  async function readEfforts(agent: AgentId, values: string[]) {
    try {
      const list = await listModels(agent, values);
      if (list.length > 0) setAgentModels(agent, keepEfforts(list, models[agent]));
    } catch {
      // The model works without them; the effort row just doesn't show.
    }
  }

  /** Settings: show or hide one of an agent's models in the menu. */
  function pickAgentModel(agent: AgentId, value: string, on: boolean) {
    const pick = modelPicks[agent] ?? followList(agent, null, models[agent]);
    const shown = on ? [...pick.shown.filter((v) => v !== value), value] : pick.shown.filter((v) => v !== value);
    const next = { ...pick, shown };
    modelPicks[agent] = next;
    saveModelPick(agent, next);
    const known = models[agent].find((m) => m.value === value);
    const needsEfforts =
      agent === CLAUDE
        ? !!known?.efforts?.length && !known.default_effort
        : agent !== CODEX && !known?.efforts?.length;
    if (on && needsEfforts) void readEfforts(agent, [value]);
  }

  // Self-test: send scripted messages through this same window, answer every
  // approval, then write out what the window ended up showing. Turned on by
  // environment variables; see `autotest` in src-tauri/src/lib.rs.
  /** For the self-test: a PNG of a word in large black letters on white. */
  async function pictureOf(word: string): Promise<Blob> {
    const canvas = document.createElement("canvas");
    canvas.width = 800;
    canvas.height = 300;
    const ctx = canvas.getContext("2d")!;
    ctx.fillStyle = "#ffffff";
    ctx.fillRect(0, 0, 800, 300);
    ctx.fillStyle = "#000000";
    ctx.font = "bold 96px sans-serif";
    ctx.fillText(word, 40, 190);
    return new Promise((resolve) => canvas.toBlob((blob) => resolve(blob!), "image/png"));
  }

  async function runSelfTest() {
    const test = await autotest();
    if (!test) return;
    app.current.projectPath = test.folder;
    const testTheme = themes.find((t) => t.id === test.theme);
    if (testTheme) {
      if (testTheme.dark) darkTheme = testTheme.id;
      else lightTheme = testTheme.id;
      appearance = testTheme.dark ? "dark" : "light";
    }
    if (test.size && (sizes as readonly string[]).includes(test.size)) {
      size = test.size as Size;
      applySize(size);
    }
    // "cursor:<model>" picks one of Cursor's models, "codex:<model>" one of
    // Codex's, "antigravity:<model>" one of Antigravity's; any other name is
    // Claude Code's. Marked as picked, so the
    // project's last pick doesn't replace it.
    if (test.model) {
      const [agent, model] = testModel(test.model);
      app.current.setAgent(agent, loadPrefs().mode);
      app.current.modelChoice = model;
      app.current.modelPicked = true;
    }
    const started = performance.now();
    const modelsUsed: (string | null)[] = [];
    const modesAfter: string[] = [];
    let answer: Decision | null = "allow";
    let worktreeAnswer: WorktreeChoice | null = null;
    let newChatsAnswer: NewChatsChoice | null = null;
    let stopAfter = 0;
    /** What each @termclose was asked about ("python3 …"), or null when it closed at once. */
    const termAsked: (string | null)[] = [];
    let background = false;
    /** `[image n]` words of pictures attached for the next message. */
    let imageWords: string[] = [];
    /** What @bugreport got back. */
    let bugReportText: string | null = null;
    /** What @page, @pagefind and @pagecomment came back with, in order. */
    const pageReport = { ready: [] as boolean[], finds: [] as [string, number | null][], comments: [] as unknown[] };
    // Timed by the core: a hidden window's own timers run late.
    const pause = (ms: number) => autotestWait(ms);
    /** Resolves when the chat's process has exited. Driven by the event, not a timer. */
    const exited = (chat: Chat) =>
      new Promise<void>((resolve) => {
        const stop = $effect.root(() => {
          $effect(() => {
            if (chat.status !== "exited") return;
            resolve();
            queueMicrotask(() => stop());
          });
        });
      });
    /** The nth chat in the sidebar, counting from 0 across projects. */
    const nth = (n: string) => app.projects.flatMap((p) => p.sessions)[Number(n)]?.id;

    for (const message of test.messages) {
      // Lines starting with `@` steer the test instead of being sent:
      //   @model <name> (cursor:<name> for Cursor's, codex:<name> for Codex's, antigravity:<name> for Antigravity's, claude:<name> to switch back), @mode <mode>
      //   @answer <allow|always_allow|deny|none>  how approvals are answered from here on
      //   @worktree <worktree|here|none>  how the worktree card is answered
      //   @newchats <start|no|none>  how the new-chats card is answered
      //   @turn          wait for the open chat's next turn to end (after a move to a
      //                  worktree, the chat carries on in a new turn by itself)
      //   @moved         wait for a turn to end with the chat in its worktree
      //   @stop <ms>     press stop that long into the next message
      //   @background    send the next message without waiting for its answer
      //   @new           start a new chat in the same folder
      //   @open <n>      open the nth chat in the sidebar (from 0)
      //   @delete <n>    delete the nth chat in the sidebar
      //   @close         shut the open chat's process down, as going idle does
      //   @exited        wait until the open chat's process has exited (idle shutdown)
      //   @endside       end the open chat's side chat on show
      //   @newside       start another side chat tab (the next /btw goes to it)
      //   @moveside      move the side chat on show to the sidebar, as its tab's menu does, and
      //                  wait until the chat it became is open. `@moveside go`: as the
      //                  card's button does when the agent asked, then wait for its turn.
      //   A message starting with /btw goes to the side chat; the test waits for its answer.
      //   @image <word>  attach a picture of <word>, as a paste would, to the next message
      //   @file <path>   add the file at <path>, as a drop would, to the next message
      //   @browser <url> open the browser view and type <url> in its address line;
      //                  waits for the page to load. `@browser` alone only shows the view.
      //   @bugreport     log a window error and a failed command, then take a bug
      //                  report of the open chat (the report's `bugReport`)
      //   @settings      open or close settings (drawn over the panel, hiding the page)
      //   @terminal <text>  show the terminal (opening a tab if the project has none)
      //                  and type <text> and Enter in the tab on show
      //   @termwait <text>  wait (up to 20 s) until the tab on show has <text> in it
      //   @termtab       open another tab in the project's main folder
      //   @termclose     close the tab on show, answering "close" if it asks
      //   @docs          show the docs view (the terminal goes off screen)
      //   @info          show chat info's page
      //   @agent <n>     show the nth subagent full size in chat info (from 0)
      //   @agents        wait (up to 5 min) until no subagent is running
      //   @newdoc [<text>]  start a doc in the open chat, as its + does; with <text>, holding it (spaces and all)
      //   @closedoc      close the docs tab on show, as its × does
      //   @pin           pin the open chat's doc on show to the sidebar (or unpin it, if it is pinned)
      //   @docedit <text>  save <text> as the open chat's first document, as typing in its tab does
      //   @planedit <text>  add a line to the next plan before it is auto-approved
      //   @plancomment <quote>|<text>  comment <text> on <quote> in the next plan, before
      //                  it is auto-answered (Approve or Keep planning, per @answer)
      //   @doccomment <quote>|<text>  comment <text> on <quote> in the open chat's first doc
      //   @sendcomments  send the first doc's comments, as its Send button does
      //   @page <path>   open the HTML file at <path> as a doc and wait for its page
      //   @pagefind <text>  find <text> in the page on show (the report's `page.finds`)
      //   @pagecomment <quote>|<text>  select <quote> in the page on show and comment <text> on it
      //   @chatcomment <quote>|<text>  comment <text> on <quote> in the latest answer
      //   @sendchat <text>  send <text> with the chat comments, as the message box does
      //   @wait <ms>     do nothing for a while. With the window hidden or the screen
      //                  locked, the page is frozen while nothing happens and this never
      //                  ends; wait for an event (like @exited) instead.
      const [, directive, value = ""] =
        message.match(/^@(bugreport|model|mode|answer|worktree|newchats|turn|moved|stop|background|new|open|delete|close|exited|wait|endside|newside|moveside|image|file|browser|settings|termtab|termclose|docs|info|agent|agents|sendcomments|pin|newdoc|closedoc|page)(?:\s+(\S+))?$/) ??
        message.match(/^@(newdoc|docedit|planedit|plancomment|doccomment|chatcomment|sendchat|terminal|termwait|pagefind|pagecomment)\s+(.+)$/s) ??
        [];
      const current = app.current;
      if (directive === "newdoc") {
        await current.newDoc();
        const made = current.activeTab;
        const doc = current.docs.find((d) => d.path === made);
        if (doc && value) {
          doc.text = value;
          await current.saveDoc(made, value);
          await current.nameDoc(made);
        }
      }
      if (directive === "closedoc" && current.activeTab) {
        current.closeTab(current.activeTab);
        await pause(300);
      }
      if (directive === "pin" && current.activeTab) {
        if (current.isPinned(current.activeTab)) await current.unpin(current.activeTab);
        else await current.pin(current.activeTab);
      }
      if (directive === "docedit" && current.docs[0]) await current.saveDoc(current.docs[0].path, value);
      if (directive === "planedit") current.autoPlanEdit = value;
      if (directive === "plancomment" || directive === "doccomment") {
        const [quote, text = ""] = value.split("|");
        if (directive === "plancomment") current.autoPlanComment = { quote, text };
        else if (current.docs[0]) current.addTestComment(current.docs[0].path, current.docs[0].text, quote, text);
      }
      if (directive === "sendcomments" && current.docs[0]) await current.sendComments(current.docs[0].path);
      if (directive === "page") {
        await current.openFile(value);
        await tick();
        // The tab's page is drawn a moment after its tab is.
        for (let i = 0; i < 50 && !current.pageProbe; i++) await pause(100);
        pageReport.ready.push((await current.pageProbe?.ready()) ?? false);
      }
      if (directive === "pagefind") pageReport.finds.push([value, (await current.pageProbe?.find(value)) ?? null]);
      if (directive === "pagecomment") {
        const [quote, text = ""] = value.split("|");
        pageReport.comments.push((await current.pageProbe?.comment(quote, text)) ?? null);
      }
      if (directive === "chatcomment") {
        const [quote, text = ""] = value.split("|");
        current.addTestChatComment(quote, text);
      }
      if (directive === "sendchat") await current.sendWithComments(value);
      if (directive === "model" && /^(cursor|codex|antigravity|claude):/.test(value)) {
        const [agent, model] = testModel(value);
        current.setAgent(agent, loadPrefs().mode);
        await current.changeModel(model);
      } else if (directive === "model") await current.changeModel(value);
      if (directive === "mode") await current.changeMode(value as Mode);
      if (directive === "answer") answer = value === "none" ? null : (value as Decision);
      if (directive === "worktree") worktreeAnswer = value === "none" ? null : (value as WorktreeChoice);
      if (directive === "newchats") newChatsAnswer = value === "none" ? null : (value as NewChatsChoice);
      if (directive === "moved") {
        await new Promise<void>((resolve) => {
          current.onTurnEnd = () => {
            if (current.workPath) resolve();
          };
        });
        current.onTurnEnd = null;
      }
      if (directive === "turn") {
        await new Promise<void>((resolve) => (current.onTurnEnd = resolve));
        current.onTurnEnd = null;
      }
      if (directive === "stop") stopAfter = Number(value);
      if (directive === "background") background = true;
      if (directive === "new") app.newChat();
      if (directive === "open") await app.open(nth(value) ?? "");
      if (directive === "delete") await app.remove(nth(value) ?? "");
      if (directive === "wait") await pause(Number(value));
      if (directive === "endside") await current.endSide();
      if (directive === "newside") current.newSide();
      if (directive === "moveside") {
        const opened = new Promise<void>((resolve) => (current.onSideMoved = (id) => void app.sideMoved(id).then(resolve)));
        if (await current.sideToSidebar(undefined, value === "go")) {
          await opened;
          const made = app.current;
          made.autoAnswer = answer;
          made.autoWorktree = worktreeAnswer;
          made.autoNewChats = newChatsAnswer;
          if (value === "go" && made.busy) {
            await new Promise<void>((resolve) => (made.onTurnEnd = resolve));
            made.onTurnEnd = null;
          }
        }
        current.onSideMoved = (id) => void app.sideMoved(id);
      }
      if (directive === "image") imageWords.push(await attach(current, await pictureOf(value)));
      if (directive === "file") imageWords.push(await current.addDraftFile(value));
      if (directive === "browser") {
        current.openBrowser();
        if (value) {
          await browserNavigate(current.sessionId, null, value);
          await pause(300);
          for (let i = 0; i < 100 && (!current.browser || current.browser.loading); i++) await pause(100);
        }
      }
      if (directive === "settings") showSettings = !showSettings;
      if (directive === "bugreport") {
        setTimeout(() => {
          throw new Error("self-test window error");
        });
        await openFile("/no/such/file").catch(() => {});
        await pause(300);
        bugReportText = await bugReport(current.sessionId || null).catch((e) => String(e));
      }
      if (directive === "info") {
        current.openInfo();
        current.info.show(null);
      }
      if (directive === "agent") {
        const agent = current.info.agents[Number(value)];
        if (agent) current.openInfo(agent.toolId);
        await pause(200);
      }
      if (directive === "agents") {
        for (let i = 0; i < 1500 && current.info.running > 0; i++) await pause(200);
      }
      const project = current.projectPath.trim();
      if (directive === "terminal") {
        current.showView("terminal");
        for (let i = 0; i < 100 && !terminals.shown(project); i++) await pause(100);
        const tab = terminals.shown(project);
        if (tab) await terminalWrite(tab.id, `${value}\r`);
        await pause(300);
      }
      if (directive === "termwait") {
        for (let i = 0; i < 100; i++) {
          const tab = terminals.shown(project);
          const text = tab ? await terminalText(tab.id, 200).catch(() => "") : "";
          if (text.includes(value)) break;
          await pause(200);
        }
      }
      if (directive === "termtab") await terminals.open(project);
      if (directive === "termclose") {
        const tab = terminals.shown(project);
        if (tab) {
          await terminals.askClose(tab.id);
          termAsked.push(terminals.confirming?.running ?? null);
          if (terminals.confirming) await terminals.close(terminals.confirming.id);
          await pause(300);
        }
      }
      if (directive === "docs") current.showView("docs");
      if (directive === "close") await closeSession(current.sessionId);
      if (directive === "close" || directive === "exited") await exited(current);
      if (directive) {
        await tick();
        continue;
      }

      current.autoAnswer = answer;
      current.autoWorktree = worktreeAnswer;
      current.autoNewChats = newChatsAnswer;
      // A side question ends a turn in the side chat, not the main one.
      const target = /^\/btw\s/.test(message) ? current.openSide() : current;
      const done = new Promise<void>((resolve) => (target.onTurnEnd = resolve));
      await current.send([...imageWords, message].join(" "));
      imageWords = [];
      if (stopAfter) void pause(stopAfter).then(() => current.stop());
      stopAfter = 0;
      if (background) {
        background = false;
        continue;
      }
      await done;
      target.onTurnEnd = null;
      await tick();
      modelsUsed.push(current.model);
      modesAfter.push(current.mode);
    }
    await app.refresh();
    await tick();
    const current = app.current;
    const termProject = current.projectPath.trim();
    const termTab = terminals.shown(termProject);
    const termReport = {
      on: current.terminalOn,
      tabs: terminals.tabs(termProject).map((t) => ({ title: t.title, running: t.running, closed: t.closed, worktree: t.worktree })),
      asked: termAsked,
      text: termTab ? await terminalText(termTab.id, 40).catch((e) => String(e)) : null,
    };
    await autotestReport(
      JSON.stringify(
        {
          seconds: Math.round((performance.now() - started) / 100) / 10,
          bugReport: bugReportText,
          page: {
            ...pageReport,
            // What the agent would be sent for the comments on the page on show.
            message: isPage(current.activeTab)
              ? pageCommentList(current.pendingComments(current.activeTab), current.docs.find((d) => d.path === current.activeTab)?.text ?? "")
              : null,
          },
          model: current.model,
          modelsUsed,
          modesAfter,
          footer: document.querySelector<HTMLElement>(".meta")?.innerText ?? "",
          sidebar: document.querySelector<HTMLElement>("aside")?.innerText ?? "",
          projects: app.projects,
          statuses: app.statuses,
          dots: app.projects.flatMap((p) => p.sessions).map((s) => [s.title, app.dot(s.id)]),
          status: current.status,
          worktree: { branch: current.branch, workPath: current.workPath, prs: current.prs },
          trash: app.trash.map((s) => s.title),
          modelsOffered: Object.values(models).flatMap((list) => list.map((m) => m.name)),
          usage: current.usage,
          limits: app.limits,
          panel: {
            open: current.panelOpen,
            tab: current.activeTab,
            plan: current.plan ? { pending: current.planPending, answered: current.plan.answered ?? null } : null,
            docs: current.docs.map((doc) => ({
              path: doc.path,
              closed: !!doc.closed,
              length: doc.text.length,
              start: doc.text.slice(0, 80),
            })),
          },
          items: current.items.map((item) => ({ ...item })),
          // Lookups of earlier chats: each call, and the title a read came back with.
          chats: current.items.flatMap((item) =>
            item.type === "tool" && item.name.startsWith("mcp__tilde_chats__")
              ? [{ tool: item.name.slice("mcp__tilde_chats__".length), input: item.input, title: item.chatTitle ?? null }]
              : [],
          ),
          panelView: current.panelView,
          info: {
            context: current.info.context,
            tasks: current.info.tasks.map((t) => ({ ...t })),
            agents: current.info.agents.map((a) => ({
              name: a.name,
              state: a.state,
              background: a.background,
              steps: a.steps.length,
              tools: a.steps.filter((s) => s.type === "tool").map((s) => (s.type === "tool" ? s.name : "")),
              answer: a.answer.slice(0, 120),
              durationMs: a.durationMs ?? null,
            })),
            background: current.info.background.map((b) => ({ ...b })),
            shownAgent: current.info.shown,
            // What the page shows, as text.
            shown: document.querySelector<HTMLElement>(".panel")?.innerText.slice(0, 1500) ?? null,
          },
          docs: current.docs.map((d) => ({ path: d.path, closed: !!d.closed, label: current.docLabel(d.path) })),
          pinned: pins.list.map((d) => d.path),
          plans: current.items.filter((item) => item.type === "approval" && item.approval === "plan").map((item) => ({ ...item })),
          terminal: termReport,
          browser: {
            on: current.browserOn,
            page: current.browser,
            tabs: current.browserTabs.map((t) => t.url),
            pageLines: current.items.filter((item) => item.type === "page").length,
            slot: (() => {
              const r = document.querySelector<HTMLElement>(".slot")?.getBoundingClientRect();
              return r ? { x: r.left, y: r.top, width: r.width, height: r.height } : null;
            })(),
          },
          // Where the panel's left line is, in the panel and in the top bar above it.
          edges: {
            window: window.innerWidth,
            panel: document.querySelector<HTMLElement>(".panel")?.getBoundingClientRect().left ?? null,
            bar: document.querySelector<HTMLElement>(".over-panel")?.getBoundingClientRect().left ?? null,
          },
          planPending: current.planPending,
          side: current.side ? current.side.items.map((item) => ({ ...item })) : null,
          sideTitle: current.side?.title ?? null,
          sides: current.sides.map((s) => s.title),
          // `shown` leaves out blocks the browser hasn't laid out (off screen, or
          // everything while the window is hidden); `text` has them all.
          shown: document.querySelector<HTMLElement>(".content")?.innerText ?? "",
          text: document.querySelector<HTMLElement>(".content")?.textContent ?? "",
          html: document.querySelector<HTMLElement>(".content")?.innerHTML.length ?? 0,
        },
        null,
        2,
      ),
    );
  }
</script>

<!-- A file dropped anywhere but the message box would replace the page. -->
<svelte:window
  onkeydown={onKey}
  onfocusin={noteFocus}
  onfocus={keysBack}
  ondragover={(e) => e.dataTransfer?.types.includes("Files") && e.preventDefault()}
  ondrop={(e) => e.dataTransfer?.types.includes("Files") && e.preventDefault()}
/>

<div class="app" class:paneled={panelOpen} class:wide class:bare={sidebarHidden}>
  {#if !sidebarHidden}
    <Sidebar {app} onsettings={() => (showSettings = !showSettings)} />
  {/if}
  <div class="strip">
    <KeepAwake {app} short={sidebarHidden} />
    <button class="side-toggle" title={sidebarHidden ? "Show the sidebar (⌘S)" : "Hide the sidebar (⌘S)"} onclick={toggleSidebar}>
      <BarIcon name="sidebar" />
    </button>
  </div>
  <div class="right">
  <TopBar {app} />
  <!-- Chat and side panel. -->
  <div class="work">
  <main>
    <!-- Each chat gets its own view, so scroll position and open folds don't leak between chats. -->
    {#key chat.sessionId}
      <ChatView
        {chat}
        problem={setup?.problem ?? null}
        noProviders={setup !== null && setup.agents.length === 0 && !setup.problem}
        onOpenProviders={() => openSettings("providers")}
      />
      <Composer {chat} chats={otherChats} ready={!!setup?.agents.length} agents={app.agents} home={app.home} models={menuModels} allModels={models} focus={app.focusBox} drops={!showSettings && !chat.viewing} yoloMode={app.yoloMode} onModel={(agent, model) => app.rememberModel(chat, agent, model)} onNew={() => app.newChat()} />
    {/key}
  </main>
  {#if panelOpen}
    {#key chat.sessionId}
      <SidePanel {chat} covered={showSettings || !!chat.viewing} />
    {/key}
  {/if}
  </div>
  <!-- Over the top bar, chat and panel alike: everything but the sidebar.
       What's underneath stays as it is. -->
  {#if chat.viewing}
    {#key chat.sessionId}
      <ImageViewer {chat} />
    {/key}
  {/if}
  {#if showSettings}
    <Settings
      {app}
      {models}
      {modelErrors}
      {shownModels}
      onModelPick={pickAgentModel}
      onConnect={onConnectProvider}
      onDisconnect={onDisconnectProvider}
      bind:tab={settingsTab}
      bind:darkTheme
      bind:lightTheme
      bind:appearance
      bind:size
      bind:fontSize
      onclose={() => (showSettings = false)}
    />
  {/if}
  </div>
</div>

<style>
  .app {
    height: 100%;
    display: flex;
    position: relative;
  }
  /* The top strip's buttons, in one row: keep awake, then the sidebar
     toggle. With the sidebar showing, the toggle ends at its right edge, in
     line with the end of its rows (the sidebar is --side plus its side
     padding), keeping both far from a Mac's window buttons. Hidden: the row
     starts at the top bar's start, toggle first (the top bar leaves room,
     see TopBar). */
  .strip {
    position: absolute;
    top: 0;
    right: calc(100% - var(--side) - var(--pad-x) * 0.6);
    height: var(--bar);
    display: flex;
    align-items: center;
    gap: 2ch;
    /* Above settings, which cover the top bar. */
    z-index: 3;
  }
  .bare .strip {
    right: auto;
    left: var(--toggle-x);
    flex-direction: row-reverse;
  }
  .side-toggle {
    display: flex;
    align-items: center;
    color: var(--faint);
  }
  .side-toggle:hover {
    color: var(--fg);
  }
  /* Full screen panel: the chat steps aside, as in a narrow window. */
  .wide main {
    display: none;
  }
  /* The top bar over the chat and panel. */
  .right {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    position: relative;
  }
  .work {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    position: relative;
  }
  main {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    position: relative;
  }
  /* Too narrow for chat and panel side by side: the open panel takes the chat's place. */
  @media (max-width: 1100px) {
    .paneled main {
      display: none;
    }
  }
</style>
