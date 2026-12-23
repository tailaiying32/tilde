<script module lang="ts">
  export type SettingsTab = "appearance" | "providers" | "workspace" | "labs" | "trash";
</script>

<script lang="ts">
  // Settings, drawn over everything but the sidebar: top bar, chat and side panel. A choice applies at once and
  // is remembered. Organized by category into Appearance, Providers, Workspace, and Trash.
  import BarIcon from "./BarIcon.svelte";
  import FindBar from "./FindBar.svelte";
  import Preferences from "./Preferences.svelte";
  import { refreshSkills } from "./commands.svelte";
  import { diffView } from "./diff/viewPrefs.svelte";
  import { iconUrl } from "./appIcon";
  import { closeFind, domSearcher } from "./find";
  import {
    AGENTS,
    ANTIGRAVITY,
    CURSOR,
    CLAUDE,
    CODEX,
    addBrowserSite,
    agentLabel,
    browserSites,
    bugReport,
    cliInstalled,
    importSkill,
    installCli,
    listSkills,
    mergedHours,
    pickFile,
    pickFolder,
    removeBrowserSite,
    removeSkill,
    setMergedHours,
    showLogs,
    type AgentId,
    type ModelInfo,
    type SkillInfo,
  } from "./ipc";
  import type { AgentModels } from "./models";
  import type { AppState, Limit } from "./state/app.svelte";
  import { MAC } from "./state/tabKeys";
  import {
    APP_ICONS,
    appIcons,
    appearances,
    applyAppIcon,
    applyCommentButton,
    applyFontSize,
    applySize,
    chatsPerProjectChoices,
    fontSizes,
    loadPrefs,
    overnightTimes,
    savePrefs,
    sizes,
    themes,
    type Appearance,
    type Size,
  } from "./themes";

  let {
    app,
    tab = $bindable<SettingsTab>("appearance"),
    darkTheme = $bindable(),
    lightTheme = $bindable(),
    appearance = $bindable(),
    size = $bindable(),
    fontSize = $bindable(),
    models = { "claude-code": [], codex: [], antigravity: [], cursor: [] },
    modelErrors = {},
    shownModels = { "claude-code": [], codex: [], antigravity: [], cursor: [] },
    onModelPick = () => {},
    onConnect,
    onDisconnect,
    onclose,
  }: {
    app: AppState;
    tab?: SettingsTab;
    darkTheme: string;
    lightTheme: string;
    appearance: Appearance;
    size: Size;
    fontSize: number;
    /** Every model each agent offers. */
    models?: AgentModels;
    /** Why an agent's models couldn't be read the last time. */
    modelErrors?: Partial<Record<AgentId, string>>;
    /** Which model values each agent shows in the model menu. */
    shownModels?: Record<AgentId, string[]>;
    onModelPick?: (agent: AgentId, value: string, on: boolean) => void;
    onConnect?: (agent: AgentId) => Promise<void>;
    onDisconnect?: (agent: AgentId) => Promise<void>;
    onclose: () => void;
  } = $props();

  const TABS: { id: SettingsTab; label: string }[] = [
    { id: "appearance", label: "Appearance" },
    { id: "providers", label: "Providers" },
    { id: "workspace", label: "Workspace" },
    { id: "labs", label: "Labs" },
    { id: "trash", label: "Trash" },
  ];

  // Models: floating dropdown of checkboxes on each connected provider row.
  // Long lists pin models already on at the top when opened so toggling doesn't jump.
  const PIN_AT = 12;
  let openAgent = $state<AgentId | null>(null);
  let pinnedOnOpen = $state<string[]>([]);
  let openPicker = $state<HTMLElement>();

  // Per-provider action state and error feedback.
  let busyProvider = $state<Partial<Record<AgentId, "connect" | "disconnect">>>({});
  let providerError = $state<Partial<Record<AgentId, string>>>({});

  async function runConnect(agent: AgentId) {
    if (!onConnect || busyProvider[agent]) return;
    providerError = { ...providerError, [agent]: undefined };
    busyProvider = { ...busyProvider, [agent]: "connect" };
    try {
      await onConnect(agent);
    } catch (e) {
      providerError = { ...providerError, [agent]: String(e) };
    } finally {
      busyProvider = { ...busyProvider, [agent]: undefined };
    }
  }

  async function runDisconnect(agent: AgentId) {
    if (!onDisconnect || busyProvider[agent]) return;
    if (openAgent === agent) closeModels();
    providerError = { ...providerError, [agent]: undefined };
    busyProvider = { ...busyProvider, [agent]: "disconnect" };
    try {
      await onDisconnect(agent);
    } catch (e) {
      providerError = { ...providerError, [agent]: String(e) };
    } finally {
      busyProvider = { ...busyProvider, [agent]: undefined };
    }
  }

  function pickTab(next: SettingsTab) {
    closeModels();
    page = null;
    tab = next;
    if (scroller) scroller.scrollTop = 0;
  }

  function toggleModels(agent: AgentId) {
    if (openAgent === agent) {
      closeModels();
      return;
    }
    openAgent = agent;
    pinnedOnOpen = [...shownModels[agent]];
  }

  function closeModels() {
    openAgent = null;
  }

  function shownCount(agent: AgentId): number {
    const shown = shownModels[agent];
    return models[agent].filter((m) => shown.includes(m.value)).length;
  }

  function toggleModel(agent: AgentId, value: string) {
    const on = shownModels[agent].includes(value);
    if (on && shownCount(agent) <= 1) return;
    onModelPick(agent, value, !on);
  }

  /** Models for the open dropdown, split into pinned-on-open + rest for long lists. */
  const openModels = $derived.by(() => {
    if (!openAgent) return { top: [] as ModelInfo[], rest: [] as ModelInfo[] };
    const list = models[openAgent];
    if (list.length > PIN_AT) {
      const top = list.filter((m) => pinnedOnOpen.includes(m.value));
      const rest = list.filter((m) => !pinnedOnOpen.includes(m.value));
      return { top, rest };
    }
    return { top: list, rest: [] as ModelInfo[] };
  });

  // Click outside closes the open model dropdown.
  $effect(() => {
    if (!openAgent) return;
    const away = (e: PointerEvent) => {
      if (!openPicker?.contains(e.target as Node)) closeModels();
    };
    window.addEventListener("pointerdown", away, true);
    return () => window.removeEventListener("pointerdown", away, true);
  });

  // One pick per side. The app shows whichever side the appearance says, so
  // picking for the other side changes nothing on screen. App.svelte applies it.
  const groups = $derived([
    { name: "dark", picked: darkTheme, list: themes.filter((t) => t.dark) },
    { name: "light", picked: lightTheme, list: themes.filter((t) => !t.dark) },
  ]);

  function pickTheme(id: string, dark: boolean) {
    if (dark) darkTheme = id;
    else lightTheme = id;
    savePrefs(dark ? { darkTheme: id } : { lightTheme: id });
  }

  // The app's icon is its own pick, plain or in any theme's colours: it
  // doesn't follow the theme on show.
  let appIcon = $state(loadPrefs().appIcon);
  const iconGroups = [
    { name: "dark", list: appIcons.filter((icon) => icon.dark) },
    { name: "light", list: appIcons.filter((icon) => !icon.dark) },
  ];
  function pickAppIcon(id: string) {
    appIcon = id;
    savePrefs({ appIcon: id });
    void applyAppIcon(id);
  }

  function pickAppearance(value: Appearance) {
    appearance = value;
    savePrefs({ appearance: value });
  }

  function pickSize(value: Size) {
    size = value;
    applySize(value);
    savePrefs({ size: value });
  }

  // Claude Code's limits, by the names it reports them under (CLI 2.1.326):
  // "seven_day" covers all models and "seven_day_overage_included" is Fable's
  // own, matched against `/usage`; "five_hour", "seven_day_opus" and
  // "seven_day_sonnet" show when the plan has them, and any other by its own
  // name. "all models" and "fable" always show. Each agent gets its own heading.
  const CLAUDE_WINDOWS: [string, string][] = [
    ["five_hour", "5h"],
    ["seven_day", "all models"],
    ["seven_day_opus", "opus"],
    ["seven_day_sonnet", "sonnet"],
    ["seven_day_overage_included", "fable"],
  ];
  const ALWAYS = new Set(["seven_day", "seven_day_overage_included"]);
  const claudeLimits = $derived.by(() => {
    const read = app.limits[CLAUDE] ?? {};
    const known = CLAUDE_WINDOWS.filter(([window]) => ALWAYS.has(window) || read[window]);
    const others = Object.keys(read)
      .filter((window) => !CLAUDE_WINDOWS.some(([w]) => w === window))
      .map((window): [string, string] => [window, window.replaceAll("_", " ")]);
    return [...known, ...others].map(([window, name]) => ({ name, ...limitParts(read[window]) }));
  });

  // The other agents' limits, as many as the plan has, by the names the app
  // gives them: Codex's by window ("5h", "week"), Antigravity's by model group
  // and window ("gemini 5h", "claude and gpt week"), Cursor's by what they
  // cover ("included", "auto", "api"). Cursor says only the day they reset.
  const agentLimits = (agent: AgentId) =>
    Object.entries(app.limits[agent] ?? {}).map(([name, limit]) => ({ name, ...limitParts(limit, agent === CURSOR) }));

  const usageGroups = $derived.by(() => {
    const out: { agent: AgentId; label: string; limits: { name: string; percent: string; resets: string }[] }[] = [];
    for (const agent of [CLAUDE, CODEX, ANTIGRAVITY, CURSOR] as AgentId[]) {
      if (!app.agents.includes(agent)) continue;
      const limits =
        agent === CLAUDE
          ? claudeLimits
          : (() => {
              const list = agentLimits(agent);
              return list.length ? list : [{ name: "all models", percent: "unknown", resets: "" }];
            })();
      out.push({ agent, label: agentLabel(agent), limits });
    }
    return out;
  });

  /** Percentage and reset time; unknown before any reading. Once the limit has
   *  started over it reads 0% (use elsewhere since then isn't known) until the
   *  next reading, which also brings the next reset time. A reset a week or
   *  more away, or known only to the day, shows as a date. */
  function limitParts(limit: Limit | undefined, dayOnly = false): { percent: string; resets: string } {
    if (!limit) return { percent: "unknown", resets: "" };
    if (limit.resetsAt !== null && limit.resetsAt * 1000 < Date.now()) return { percent: "0%", resets: "" };
    const percent = `${Math.round(limit.utilization * 100)}%`;
    if (limit.resetsAt === null) return { percent, resets: "" };
    const far = limit.resetsAt * 1000 - Date.now() > 6 * 86_400_000;
    const when = new Date(limit.resetsAt * 1000).toLocaleString(
      [],
      far || dayOnly ? { month: "short", day: "numeric" } : { weekday: "short", hour: "numeric", minute: "2-digit" },
    );
    return { percent, resets: `resets ${when}` };
  }

  /** How long a trashed chat has left before it is deleted for good. */
  const TRASH_DAYS = 30;
  function daysLeft(trashedAt: number | null): string {
    const left = Math.ceil(TRASH_DAYS - (Date.now() - (trashedAt ?? Date.now())) / 86_400_000);
    return left <= 1 ? "last day" : `${left}d left`;
  }

  /** Like a sidebar project: the most recent CAP chats, then "show more" adds CAP at a time. */
  const CAP = 8;
  let trashShown = $state(CAP);

  /** "empty trash" was clicked once and is asking to be sure. */
  let emptying = $state(false);

  // When overnight keep awake ends.
  let commentButton = $state(loadPrefs().commentButton);
  function pickCommentButton(on: boolean) {
    commentButton = on;
    savePrefs({ commentButton: on });
    applyCommentButton(on);
  }

  // When the menu bar pop-ups show. Off keeps which of the other two was picked last.
  const popupChoices = ["always", "in background", "off"] as const;
  const popups = $derived(!app.menubarPopups ? "off" : app.menubarPopupsInFront ? "always" : "in background");
  function pickPopups(choice: (typeof popupChoices)[number]) {
    app.setMenubarPopups(choice !== "off");
    if (choice !== "off") app.setMenubarPopupsInFront(choice === "always");
  }

  let overnightUntil = $state(loadPrefs().overnightUntil);
  function pickOvernight(time: string) {
    overnightUntil = time;
    savePrefs({ overnightUntil: time });
  }

  // How long a merged worktree stays after the merge or its chat's last message.
  const mergedChoices = [
    { hours: 0, name: "right away" },
    { hours: 4, name: "after 4 hours" },
    { hours: 24, name: "after 1 day" },
    { hours: 168, name: "after 1 week" },
  ];
  let mergedWait = $state<number | null>(null);
  let mergedProblem = $state("");
  async function loadMergedWait() {
    try {
      mergedWait = await mergedHours();
    } catch (e) {
      mergedProblem = String(e);
    }
  }
  loadMergedWait();

  async function pickMergedWait(hours: number) {
    mergedProblem = "";
    try {
      await setMergedHours(hours);
      mergedWait = hours;
    } catch (e) {
      mergedProblem = String(e);
    }
  }

  async function emptyTrash() {
    emptying = false;
    await app.emptyTrash();
  }

  // The app's own skills, which every chat's agent can use. Copies: importing
  // one with the same name replaces it.
  let skills = $state<SkillInfo[]>([]);
  /** The skill whose "remove" was clicked, asking to be sure. */
  let removing = $state<string | null>(null);
  let skillProblem = $state("");

  async function loadSkills() {
    try {
      skills = await listSkills();
    } catch (e) {
      skillProblem = String(e);
    }
  }
  loadSkills();

  /** After an import or a removal: this list, and the `/` menu's. */
  async function skillsChanged() {
    await loadSkills();
    void refreshSkills();
  }

  async function importFrom(pick: () => Promise<string | null>) {
    skillProblem = "";
    removing = null;
    try {
      const path = await pick();
      if (!path) return;
      await importSkill(path);
      await skillsChanged();
    } catch (e) {
      skillProblem = String(e);
    }
  }

  async function removeOne(name: string) {
    skillProblem = "";
    removing = null;
    try {
      await removeSkill(name);
      await skillsChanged();
    } catch (e) {
      skillProblem = String(e);
    }
  }

  // The app's log: a bug report for the clipboard, and the folder of log files.
  // "copied" stays until the user leaves this tab (or settings).
  let reportCopied = $state(false);
  $effect(() => {
    void tab;
    reportCopied = false;
  });
  let logProblem = $state("");

  async function copyBugReport() {
    logProblem = "";
    try {
      await navigator.clipboard.writeText(await bugReport(app.current.sessionId || null));
      reportCopied = true;
    } catch (e) {
      logProblem = String(e);
    }
  }

  function openLogs() {
    logProblem = "";
    showLogs().catch((e) => (logProblem = String(e)));
  }

  // The `tilde` command, which runs Tilde in a terminal. Windows has none yet.
  const WINDOWS = /Windows/.test(navigator.userAgent);
  /** Where the command is on the PATH, once it is. */
  let cliPath = $state<string | null>(null);
  /** With no folder to put it in: the line to add by hand, and the file it goes in. */
  let cliLine = $state<{ line: string; file: string } | null>(null);
  let cliBusy = $state(false);
  let cliCopied = $state(false);
  let cliProblem = $state("");
  if (!WINDOWS) cliInstalled().then((path) => (cliPath = path), () => {});

  async function installCommand() {
    cliProblem = "";
    cliCopied = false;
    cliBusy = true;
    try {
      const done = await installCli();
      cliPath = done.path;
      cliLine = done.line ? { line: done.line, file: done.file ?? "your shell's startup file" } : null;
    } catch (e) {
      cliProblem = String(e);
    }
    cliBusy = false;
  }

  async function copyCliLine() {
    if (!cliLine) return;
    try {
      await navigator.clipboard.writeText(cliLine.line);
      cliCopied = true;
    } catch (e) {
      cliProblem = String(e);
    }
  }

  // The sites the browser lets the agent use per project, besides localhost.
  const siteProjects = $derived.by(() => {
    const raw: string[] = [];
    const seen = new Set<string>();
    const add = (path: string) => {
      const clean = path.trim();
      if (!clean || seen.has(clean)) return;
      seen.add(clean);
      raw.push(clean);
    };
    add(app.current.projectPath);
    for (const p of app.projects) {
      if (!p.missing) add(p.path);
    }
    const base = (path: string) => path.split(/[\\/]/).filter(Boolean).pop() ?? path;
    const counts = new Map<string, number>();
    for (const path of raw) {
      const name = base(path);
      counts.set(name, (counts.get(name) ?? 0) + 1);
    }
    return raw.map((path) => {
      const name = base(path);
      const label = (counts.get(name) ?? 0) > 1 ? path.split(/[\\/]/).filter(Boolean).slice(-2).join("/") : name;
      return { path, name: label };
    });
  });

  let sitesByProject = $state<Record<string, string[]>>({});
  let newSiteByProject = $state<Record<string, string>>({});
  let siteProblemByProject = $state<Record<string, string>>({});
  /** The project+site whose "remove" was clicked, asking to be sure. */
  let removingSite = $state<{ project: string; site: string } | null>(null);

  $effect(() => {
    const list = siteProjects;
    let stale = false;
    for (const { path } of list) {
      browserSites(path)
        .then((sites) => {
          if (!stale) sitesByProject = { ...sitesByProject, [path]: sites };
        })
        .catch((e) => {
          if (!stale) siteProblemByProject = { ...siteProblemByProject, [path]: String(e) };
        });
    }
    return () => {
      stale = true;
    };
  });

  async function addSite(folder: string) {
    siteProblemByProject = { ...siteProblemByProject, [folder]: "" };
    const value = (newSiteByProject[folder] ?? "").trim();
    if (!value) return;
    try {
      const next = await addBrowserSite(folder, value);
      sitesByProject = { ...sitesByProject, [folder]: next };
      newSiteByProject = { ...newSiteByProject, [folder]: "" };
    } catch (e) {
      siteProblemByProject = { ...siteProblemByProject, [folder]: String(e) };
    }
  }

  async function removeSite(folder: string, site: string) {
    siteProblemByProject = { ...siteProblemByProject, [folder]: "" };
    removingSite = null;
    try {
      const next = await removeBrowserSite(folder, site);
      sitesByProject = { ...sitesByProject, [folder]: next };
    } catch (e) {
      siteProblemByProject = { ...siteProblemByProject, [folder]: String(e) };
    }
  }

  /** A page within Settings, in place of the list; null for the list. */
  let page = $state<"preferences" | null>(null);
  let shell = $state<HTMLElement>();
  let scroller = $state<HTMLElement>();
  let prefsView = $state<Preferences>();

  /** Escape closes an open find box or model dropdown first; on a page it goes
   *  back to the list, not out of Settings. Caught before the app's own key handler. */
  function pageKey(e: KeyboardEvent) {
    if (e.key !== "Escape") return;
    if (closeFind()) {
      e.preventDefault();
      e.stopPropagation();
      return;
    }
    if (openAgent) {
      e.preventDefault();
      e.stopPropagation();
      closeModels();
      return;
    }
    if (page) {
      e.stopPropagation();
      page = null;
    }
  }

  function pickFontSize(px: number) {
    fontSize = px;
    applyFontSize(px);
    savePrefs({ fontSize: px });
  }
</script>

<svelte:window onkeydowncapture={pageKey} />

<!-- It covers the title bar's strip, so its empty space moves the window. -->
<div class="settings-shell" bind:this={shell}>
  {#key `${page ?? ""}:${tab}`}
    <FindBar
      root={shell}
      modal
      searcher={() => (page === "preferences" ? (prefsView?.searcher() ?? null) : scroller ? domSearcher(scroller) : null)}
    />
  {/key}
  <div class="frame" data-tauri-drag-region>
    <div class="head" data-tauri-drag-region>
      {#if page}
        <span class="title"><button class="back" onclick={() => (page = null)}>Settings</button> / {page}</span>
      {:else}
        <span class="title">Settings</span>
      {/if}
      <button class="close" title="Close" onclick={onclose}><BarIcon name="close" /></button>
    </div>

    {#if page === "preferences"}
      <div class="pane single" bind:this={scroller}>
        <Preferences bind:this={prefsView} />
      </div>
    {:else}
      <div class="layout">
        <nav class="rail" aria-label="Settings categories">
          {#each TABS as item (item.id)}
            {@const active = tab === item.id}
            <button class="cat" class:active aria-current={active ? "page" : undefined} onclick={() => pickTab(item.id)}>
              <span class="cue">{active ? ">" : " "}</span>
              <span class="cat-label">{item.label}</span>
              {#if item.id === "trash" && app.trash.length > 0}
                <span class="cat-count">{app.trash.length}</span>
              {/if}
            </button>
          {/each}
        </nav>

        <div class="pane" bind:this={scroller}>
          <div class="sections">
            {#if tab === "appearance"}
              <section>
                <div class="label">Appearance</div>
                <div class="choices">
                  {#each appearances as a (a)}
                    <button class:on={a === appearance} onclick={() => pickAppearance(a)}>
                      <span class="mark">{a === appearance ? "(•)" : "( )"}</span>{a}
                    </button>
                  {/each}
                </div>
              </section>

              <section>
                <div class="label">Theme</div>
                {#each groups as group (group.name)}
                  <div class="sub">{group.name}</div>
                  <div class="choices grid">
                    {#each group.list as t (t.id)}
                      <button class:on={t.id === group.picked} onclick={() => pickTheme(t.id, t.dark)}>
                        <span class="mark">{t.id === group.picked ? "(•)" : "( )"}</span>{t.name}
                      </button>
                    {/each}
                  </div>
                {/each}
              </section>

              {#if APP_ICONS}
                <section>
                  <div class="label">App icon</div>
                  {#each iconGroups as group (group.name)}
                    <div class="sub">{group.name}</div>
                    <div class="choices grid icons">
                      {#each group.list as icon (icon.id)}
                        <button class:on={icon.id === appIcon} onclick={() => pickAppIcon(icon.id)}>
                          <span class="mark">{icon.id === appIcon ? "(•)" : "( )"}</span><img src={iconUrl(icon)} alt="" />{icon.name}
                        </button>
                      {/each}
                    </div>
                  {/each}
                </section>
              {/if}

              <section>
                <div class="label">Spacing</div>
                <div class="choices">
                  {#each sizes as s (s)}
                    <button class:on={s === size} onclick={() => pickSize(s)}>
                      <span class="mark">{s === size ? "(•)" : "( )"}</span>{s}
                    </button>
                  {/each}
                </div>
              </section>

              <section>
                <div class="label">Font size</div>
                <div class="choices">
                  {#each fontSizes as px (px)}
                    <button class:on={px === fontSize} onclick={() => pickFontSize(px)}>
                      <span class="mark">{px === fontSize ? "(•)" : "( )"}</span>{px}
                    </button>
                  {/each}
                </div>
              </section>
            {:else if tab === "providers"}
              <section>
                <div class="label">Providers</div>
                <div class="providers">
                  {#each AGENTS as agent (agent)}
                    {@const connected = app.agents.includes(agent)}
                    {@const busy = busyProvider[agent]}
                    {@const err = providerError[agent]}
                    {@const hasModels = connected && models[agent].length > 0}
                    {@const count = shownCount(agent)}
                    {@const isOpen = openAgent === agent}
                    <div class="provider-item">
                      <div class="row provider-row">
                        <span class="provider-id">
                          <span class="status" class:on={connected}>{connected ? "●" : "○"}</span>
                          <span class="name" class:dim={!connected}>{agentLabel(agent)}</span>
                        </span>
                        <span class="provider-actions">
                          {#if connected}
                            {#if hasModels}
                              <div class="model-picker">
                                {#if isOpen}
                                  <div bind:this={openPicker}>
                                    <button
                                      class="act open"
                                      aria-haspopup="menu"
                                      aria-expanded="true"
                                      onclick={() => toggleModels(agent)}
                                    >
                                      models ▾
                                    </button>
                                    <div class="model-menu" role="menu">
                                      {#each openModels.top as m (m.value)}
                                        {@const on = shownModels[agent].includes(m.value)}
                                        <button
                                          class="model-item"
                                          class:on
                                          role="menuitemcheckbox"
                                          aria-checked={on}
                                          disabled={on && count <= 1}
                                          onclick={() => toggleModel(agent, m.value)}
                                        >
                                          <span class="mark">{on ? "[x]" : "[ ]"}</span><span class="model-name">{m.name}</span>
                                        </button>
                                      {/each}
                                      {#if openModels.top.length && openModels.rest.length}
                                        <div class="model-sep"></div>
                                      {/if}
                                      {#each openModels.rest as m (m.value)}
                                        {@const on = shownModels[agent].includes(m.value)}
                                        <button
                                          class="model-item"
                                          class:on
                                          role="menuitemcheckbox"
                                          aria-checked={on}
                                          disabled={on && count <= 1}
                                          onclick={() => toggleModel(agent, m.value)}
                                        >
                                          <span class="mark">{on ? "[x]" : "[ ]"}</span><span class="model-name">{m.name}</span>
                                        </button>
                                      {/each}
                                    </div>
                                  </div>
                                {:else}
                                  <button
                                    class="act"
                                    aria-haspopup="menu"
                                    aria-expanded="false"
                                    onclick={() => toggleModels(agent)}
                                  >
                                    models ▾
                                  </button>
                                {/if}
                              </div>
                            {/if}
                            <button class="act" disabled={!!busy} onclick={() => void runDisconnect(agent)}>
                              {busy === "disconnect" ? "disconnecting…" : "disconnect"}
                            </button>
                          {:else}
                            <button class="act connect" disabled={!!busy} onclick={() => void runConnect(agent)}>
                              {busy === "connect" ? "connecting…" : "connect"}
                            </button>
                          {/if}
                        </span>
                      </div>
                      {#if err}
                        <div class="provider-err">{err}</div>
                      {:else if connected && modelErrors[agent]}
                        <div class="provider-err">couldn't load models: {modelErrors[agent]}</div>
                      {/if}
                    </div>
                  {/each}
                </div>
              </section>

              {#if usageGroups.length}
                <section>
                  <div class="label">Usage</div>
                  {#each usageGroups as group (group.agent)}
                    <div class="sub">{group.label}</div>
                    {#each group.limits as limit (limit.name)}
                      <div class="row">
                        <span class="usage-name">{limit.name}</span>
                        <span class="left">
                          <span class:pct={limit.percent !== "unknown"}>{limit.percent}</span>
                          {#if limit.resets}<span class="resets">{limit.resets}</span>{/if}
                        </span>
                      </div>
                    {/each}
                  {/each}
                </section>
              {/if}

              <section>
                <div class="label">Preferences</div>
                <div class="row">
                  <span class="name">Agent preferences</span>
                  <button class="act" onclick={() => (page = "preferences")}>edit</button>
                </div>
              </section>

              <section>
                <div class="label">Skills</div>
                {#each skills as skill (skill.name)}
                  <div class="row">
                    <span class="skill">{skill.name}</span>
                    {#if removing === skill.name}
                      <span class="warn">Remove {skill.name}?</span>
                      <button class="danger" onclick={() => removeOne(skill.name)}>yes</button>
                      <button class="act" onclick={() => (removing = null)}>no</button>
                    {:else}
                      <span class="about" title={skill.description}>{skill.description}</span>
                      <button class="act" onclick={() => (removing = skill.name)}>remove</button>
                    {/if}
                  </div>
                {/each}
                <div class="empty">
                  <button class="act" onclick={() => importFrom(() => pickFolder())}>import folder</button>
                  <button class="act" onclick={() => importFrom(() => pickFile("Skill", ["zip", "md"]))}>import file</button>
                </div>
                {#if skillProblem}
                  <div class="sub">{skillProblem}</div>
                {/if}
              </section>
            {:else if tab === "workspace"}
              <section>
                <div class="label">Changes view</div>
                {#each [{ wide: false, name: "Beside the chat" }, { wide: true, name: "Full screen" }] as viewSize (viewSize.wide)}
                  {@const picked = viewSize.wide ? diffView.wide : diffView.narrow}
                  {@const collapse = viewSize.wide ? diffView.wideCollapseGaps : diffView.narrowCollapseGaps}
                  <div class="sub">{viewSize.name}</div>
                  <div class="choices">
                    {#each ["stacked", "single"] as const as view (view)}
                      <button class:on={view === picked} onclick={() => diffView.set(viewSize.wide, view)}>
                        <span class="mark">{view === picked ? "(•)" : "( )"}</span>{view === "stacked" ? "all files stacked" : "one file at a time"}
                      </button>
                    {/each}
                  </div>
                  <div class="choices">
                    {#each [true, false] as on (on)}
                      <button class:on={on === collapse} onclick={() => diffView.setCollapseGaps(viewSize.wide, on)}>
                        <span class="mark">{on === collapse ? "(•)" : "( )"}</span>{on ? "collapse unchanged lines" : "show all lines"}
                      </button>
                    {/each}
                  </div>
                {/each}
              </section>

              <section>
                <div class="label">Comment button</div>
                <div class="choices">
                  {#each [true, false] as on (on)}
                    <button class:on={on === commentButton} onclick={() => pickCommentButton(on)}>
                      <span class="mark">{on === commentButton ? "(•)" : "( )"}</span>{on ? "show" : "hide"}
                    </button>
                  {/each}
                </div>
              </section>

              <section>
                <div class="label">Hover preview</div>
                <div class="choices">
                  {#each [true, false] as on (on)}
                    <button class:on={on === app.hoverPreview} onclick={() => app.setHoverPreview(on)}>
                      <span class="mark">{on === app.hoverPreview ? "(•)" : "( )"}</span>{on ? "on" : "off"}
                    </button>
                  {/each}
                </div>
              </section>

              {#if MAC}
                <section>
                  <div class="label">Menu bar pop-ups</div>
                  <div class="choices">
                    {#each popupChoices as choice (choice)}
                      <button class:on={choice === popups} onclick={() => pickPopups(choice)}>
                        <span class="mark">{choice === popups ? "(•)" : "( )"}</span>{choice}
                      </button>
                    {/each}
                  </div>
                </section>
              {/if}

              <section>
                <div class="label">Chats per project</div>
                <div class="choices">
                  {#each chatsPerProjectChoices as limit (limit)}
                    <button class:on={limit === app.chatsPerProject} onclick={() => app.setChatsPerProject(limit)}>
                      <span class="mark">{limit === app.chatsPerProject ? "(•)" : "( )"}</span>{limit}
                    </button>
                  {/each}
                </div>
              </section>

              <section>
                <div class="label">Remove merged worktrees</div>
                <div class="choices">
                  {#each mergedChoices as choice (choice.hours)}
                    <button class:on={choice.hours === mergedWait} onclick={() => pickMergedWait(choice.hours)}>
                      <span class="mark">{choice.hours === mergedWait ? "(•)" : "( )"}</span>{choice.name}
                    </button>
                  {/each}
                </div>
                {#if mergedProblem}
                  <div class="sub">{mergedProblem}</div>
                {/if}
              </section>

              {#if siteProjects.length}
                <section>
                  <div class="label">Browser allowed sites</div>
                  <div class="row">
                    <span class="name dim">localhost</span>
                    <span class="left">always</span>
                  </div>
                  {#each siteProjects as proj (proj.path)}
                    {@const list = sitesByProject[proj.path] ?? []}
                    {@const draft = newSiteByProject[proj.path] ?? ""}
                    {@const problem = siteProblemByProject[proj.path] ?? ""}
                    <div class="sub">{proj.name}</div>
                    {#each list as site (site)}
                      <div class="row">
                        <span class="name">{site}</span>
                        {#if removingSite?.project === proj.path && removingSite?.site === site}
                          <span class="warn">Remove {site}?</span>
                          <button class="danger" onclick={() => removeSite(proj.path, site)}>yes</button>
                          <button class="act" onclick={() => (removingSite = null)}>no</button>
                        {:else}
                          <button class="act" onclick={() => (removingSite = { project: proj.path, site })}>remove</button>
                        {/if}
                      </div>
                    {/each}
                    <label class="site-add">
                      <span class="prompt-mark">&gt;</span>
                      <input
                        class="site-input"
                        value={draft}
                        oninput={(e) => (newSiteByProject = { ...newSiteByProject, [proj.path]: e.currentTarget.value })}
                        placeholder="docs.example.com or *.example.com"
                        spellcheck="false"
                        autocapitalize="off"
                        onkeydown={(e) => {
                          if (e.key === "Enter") void addSite(proj.path);
                        }}
                      />
                      <button class="act" class:connect={draft.trim() !== ""} disabled={!draft.trim()} onclick={() => addSite(proj.path)}>add</button>
                    </label>
                    {#if problem}
                      <div class="site-err">{problem}</div>
                    {/if}
                  {/each}
                </section>
              {/if}

              <section>
                <div class="label">Overnight keep awake until</div>
                <div class="choices">
                  {#each overnightTimes as time (time)}
                    <button class:on={time === overnightUntil} onclick={() => pickOvernight(time)}>
                      <span class="mark">{time === overnightUntil ? "(•)" : "( )"}</span>{time.replace(/^0/, "")}
                    </button>
                  {/each}
                </div>
              </section>

              {#if !WINDOWS}
                <section>
                  <div class="label">Terminal command</div>
                  <div class="choices">
                    <button onclick={installCommand} disabled={cliBusy}>{cliBusy ? "installing…" : cliPath ? "install again" : "install tilde"}</button>
                    {#if cliLine}
                      <button onclick={copyCliLine}>{cliCopied ? "copied" : "copy line"}</button>
                    {/if}
                  </div>
                  {#if cliProblem}
                    <div class="sub">{cliProblem}</div>
                  {:else if cliLine}
                    <div class="sub">No folder on your PATH can be written without a password. Add this line to {cliLine.file}, then open a new terminal:</div>
                    <div class="sub cli-line">{cliLine.line}</div>
                  {:else if cliPath}
                    <div class="sub">Installed at {cliPath}. Type tilde in a new terminal to chat in the folder you're in.</div>
                  {:else}
                    <div class="sub">Puts a tilde command on your PATH, to chat from a terminal in the folder you're in.</div>
                  {/if}
                </section>
              {/if}

              <section>
                <div class="label">Logs</div>
                <div class="choices">
                  <button onclick={copyBugReport}>{reportCopied ? "copied" : "copy bug report"}</button>
                  <button onclick={openLogs}>show logs</button>
                </div>
                {#if logProblem}
                  <div class="sub">{logProblem}</div>
                {/if}
              </section>
            {:else if tab === "labs"}
              <section>
                <div class="label">Inbox</div>
                <div class="choices">
                  {#each [true, false] as on (on)}
                    <button class:on={on === app.inbox} onclick={() => app.setInbox(on)}>
                      <span class="mark">{on === app.inbox ? "(•)" : "( )"}</span>{on ? "show" : "hide"}
                    </button>
                  {/each}
                </div>
              </section>

              <section>
                <div class="label">Yolo mode</div>
                <div class="choices">
                  {#each [true, false] as on (on)}
                    <button class:on={on === app.yoloMode} onclick={() => app.setYoloMode(on)}>
                      <span class="mark">{on === app.yoloMode ? "(•)" : "( )"}</span>{on ? "on" : "off"}
                    </button>
                  {/each}
                </div>
              </section>
            {:else if tab === "trash"}
              <section>
                <div class="label">Trash</div>
                {#if app.trash.length === 0}
                  <div class="sub">empty</div>
                {:else}
                  <div class="trash">
                    {#each app.trash.slice(0, trashShown) as session (session.id)}
                      <div class="row">
                        <button class="open" onclick={() => app.open(session.id)} title={session.title}>
                          {session.title || "untitled"}
                        </button>
                        <span class="left">{daysLeft(session.trashed_at)}</span>
                        <button class="act" onclick={() => app.restore(session.id)}>restore</button>
                      </div>
                    {/each}
                    {#if trashShown < app.trash.length}
                      <button class="more" onclick={() => (trashShown += CAP)}>show more</button>
                    {/if}
                  </div>
                  <div class="empty">
                    {#if emptying}
                      <span class="warn">Delete {app.trash.length} {app.trash.length === 1 ? "chat" : "chats"} for good?</span>
                      <button class="danger" onclick={emptyTrash}>yes</button>
                      <button class="act" onclick={() => (emptying = false)}>no</button>
                    {:else}
                      <button class="act" onclick={() => (emptying = true)}>empty trash</button>
                    {/if}
                  </div>
                {/if}
              </section>
            {/if}
          </div>
        </div>
      </div>
    {/if}
  </div>
</div>

<style>
  .settings-shell {
    position: absolute;
    inset: 0;
    /* Above the side panel's drag edge. */
    z-index: 2;
    background: var(--bg);
    display: flex;
    flex-direction: column;
    --find-right: max(var(--pad-x), calc((100% - var(--col) - 16ch) / 2));
  }
  .frame {
    flex: 1;
    min-height: 0;
    width: 100%;
    max-width: calc(var(--col) + 16ch);
    margin: 0 auto;
    padding: var(--pad-y) var(--pad-x) 0;
    box-sizing: border-box;
    display: flex;
    flex-direction: column;
  }
  .layout {
    flex: 1;
    min-height: 0;
    display: flex;
    gap: 4ch;
  }
  .rail {
    flex-shrink: 0;
    width: 15ch;
    padding-top: calc(var(--gap) * 1.4);
    display: flex;
    flex-direction: column;
    align-items: stretch;
    gap: calc(var(--gap) * 0.45);
  }
  .cat {
    display: flex;
    align-items: baseline;
    gap: 1ch;
    text-align: left;
    color: var(--dim);
  }
  .cat:hover {
    color: var(--fg);
  }
  .cat.active {
    color: var(--bright);
  }
  .cue {
    color: var(--accent);
    white-space: pre;
  }
  .cat-label {
    flex: 1;
  }
  .cat-count {
    color: var(--faint);
  }
  .pane {
    flex: 1;
    min-width: 0;
    min-height: 0;
    overflow-y: auto;
    margin-right: calc(var(--pad-x) * -0.7);
    padding: calc(var(--gap) * 1.4) calc(var(--pad-x) * 0.7) var(--pad-y) 0;
    scrollbar-gutter: stable;
  }
  .pane.single {
    padding-top: calc(var(--gap) * 1.4);
  }
  .sections {
    display: flex;
    flex-direction: column;
    gap: calc(var(--gap) * 1.6);
  }
  .sections section {
    padding-bottom: calc(var(--gap) * 1.6);
    border-bottom: 1px solid var(--line);
  }
  .sections section:last-child {
    border-bottom: 0;
    padding-bottom: 0;
  }
  .head {
    flex-shrink: 0;
    display: flex;
    justify-content: space-between;
    padding-bottom: var(--gap);
    border-bottom: 1px solid var(--line);
  }
  @media (max-width: 720px) {
    .layout {
      flex-direction: column;
      gap: 0;
    }
    .rail {
      width: auto;
      flex-direction: row;
      flex-wrap: wrap;
      gap: calc(var(--gap) * 0.4) 2ch;
      padding: calc(var(--gap) * 0.8) 0;
      border-bottom: 1px solid var(--line);
    }
    .cue {
      display: none;
    }
    .cat.active .cat-label {
      color: var(--accent);
    }
  }
  .title {
    color: var(--accent);
    font-weight: 700;
  }
  /* The panel's close icon, so every close in the app looks the same. */
  .head button {
    display: flex;
    align-items: center;
    color: var(--faint);
  }
  .head button:hover {
    color: var(--fg);
  }
  .head .title {
    display: flex;
    gap: 1ch;
  }
  .head .back {
    color: var(--accent);
    font-weight: 700;
  }
  .label {
    color: var(--bright);
    font-weight: 700;
    margin-bottom: calc(var(--gap) * 0.6);
  }
  .sub {
    color: var(--faint);
    margin-top: calc(var(--gap) * 0.8);
  }
  /* A line to copy: shown as it is typed, and selectable. */
  .cli-line {
    color: var(--fg);
    user-select: text;
    overflow-wrap: anywhere;
  }
  .choices {
    display: flex;
    flex-wrap: wrap;
    gap: 0 4ch;
  }
  .choices + .choices {
    margin-top: calc(var(--gap) * 0.25);
  }
  .choices.grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(24ch, 1fr));
    gap: 0 2ch;
  }
  .choices button {
    text-align: left;
    color: var(--fg);
  }
  .choices button:hover,
  .choices button.on {
    color: var(--bright);
  }
  /* An icon sits in its row of text: two lines tall, the name beside its middle. */
  .choices.icons button {
    display: flex;
    align-items: center;
  }
  .choices.icons img {
    width: calc(var(--lh) * 2em);
    height: calc(var(--lh) * 2em);
    margin-right: 1ch;
  }
  .mark {
    color: var(--faint);
    margin-right: 1ch;
    white-space: pre;
  }
  .on .mark {
    color: var(--accent);
  }
  .trash {
    margin-top: calc(var(--gap) * 0.8);
  }
  .row {
    display: flex;
    align-items: baseline;
    gap: 2ch;
  }
  .open {
    flex: 1;
    min-width: 0;
    text-align: left;
    color: var(--dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .open:hover {
    color: var(--fg);
  }
  .left {
    display: flex;
    align-items: baseline;
    gap: 2ch;
    flex-shrink: 0;
    color: var(--faint);
  }
  .pct {
    min-width: 4ch;
    text-align: right;
    color: var(--dim);
    font-variant-numeric: tabular-nums;
  }
  .resets {
    min-width: 19ch;
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .act {
    flex-shrink: 0;
    color: var(--faint);
  }
  .act:hover {
    color: var(--fg);
  }
  .more {
    color: var(--faint);
  }
  .more:hover {
    color: var(--fg);
  }
  .empty {
    display: flex;
    gap: 2ch;
    margin-top: calc(var(--gap) * 0.8);
  }
  .warn {
    color: var(--fg);
  }
  .skill {
    flex-shrink: 0;
    color: var(--fg);
  }
  .site-add {
    display: flex;
    align-items: baseline;
    gap: 1.5ch;
    cursor: text;
  }
  .row + .site-add {
    margin-top: calc(var(--gap) * 0.3);
  }
  .site-err {
    margin-top: calc(var(--gap) * 0.25);
    color: var(--bad);
  }
  .prompt-mark {
    flex-shrink: 0;
    color: var(--accent);
  }
  .site-input {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: 0;
    padding: 0;
    background: transparent;
    color: var(--bright);
    caret-color: var(--accent);
  }
  .site-input::placeholder {
    color: var(--faint);
  }
  .about {
    flex: 1;
    min-width: 0;
    color: var(--faint);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .row .warn {
    flex: 1;
  }
  .providers {
    display: flex;
    flex-direction: column;
    gap: calc(var(--gap) * 0.6);
  }
  .provider-item {
    display: flex;
    flex-direction: column;
    gap: calc(var(--gap) * 0.25);
  }
  .usage-name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--fg);
  }
  .provider-row {
    position: relative;
    flex-wrap: wrap;
    gap: calc(var(--gap) * 0.25) 2ch;
  }
  .provider-id {
    display: inline-flex;
    align-items: baseline;
    gap: 2ch;
    white-space: nowrap;
  }
  .provider-actions {
    display: inline-flex;
    align-items: baseline;
    gap: 2ch;
    margin-left: auto;
    flex-shrink: 0;
  }
  .status {
    flex-shrink: 0;
    color: var(--faint);
  }
  .status.on {
    color: var(--accent);
  }
  .name.dim {
    color: var(--dim);
  }
  .act.connect {
    color: var(--accent);
  }
  .act.connect:hover:not(:disabled) {
    color: var(--bright);
  }
  .act:disabled {
    opacity: 0.6;
    cursor: default;
  }
  .provider-err {
    padding-left: 3ch;
    color: var(--bad);
  }
  .name {
    flex: 1;
    min-width: 0;
    color: var(--fg);
  }
  .model-picker {
    position: relative;
    flex-shrink: 0;
  }
  .act.open {
    color: var(--bright);
  }
  .model-menu {
    position: absolute;
    top: calc(100% + var(--gap) * 0.3);
    right: 0;
    min-width: 28ch;
    max-width: min(44ch, 80vw);
    max-height: min(24em, 50vh);
    overflow-y: auto;
    z-index: 10;
    display: flex;
    flex-direction: column;
    padding: calc(var(--gap) * 0.4) 0;
    background: var(--panel);
    border: 1px solid var(--line);
  }
  .model-item {
    display: flex;
    align-items: baseline;
    width: 100%;
    padding: 0 2ch;
    text-align: left;
    color: var(--dim);
  }
  .model-item.on {
    color: var(--fg);
  }
  .model-item:hover:not(:disabled) {
    color: var(--bright);
    background: var(--line);
  }
  .model-item:disabled {
    cursor: default;
  }
  .model-name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .model-sep {
    margin: calc(var(--gap) * 0.4) 0;
    border-top: 1px solid var(--line);
  }
  .danger {
    color: var(--bad);
  }
</style>
