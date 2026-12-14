<script lang="ts">
  // The open panel's own row, drawn in the top bar right above it, so the panel
  // needs no row of its own: docs' tabs, the side chat's name, the browser's
  // address, the terminal's tabs, or chat info's tabs. What it doesn't fill stays empty for
  // dragging the window.
  import { tick, untrack } from "svelte";
  import BarIcon from "../BarIcon.svelte";
  import DocsMenu from "./DocsMenu.svelte";
  import { MARKS } from "./agentMarks";
  import { batchLabel } from "../state/chatInfo.svelte";
  import { shortBranch } from "../paths";
  import { PLAN_TAB, type Chat } from "../state/chat.svelte";
  import { terminals } from "../state/terminals.svelte";
  import { baseName } from "../tools";
  import { TabDrag, type DropOut } from "./tabDrag.svelte";
  import ContextMenu, { type MenuItem } from "../ContextMenu.svelte";
  import { listDocs } from "../ipc";
  import { pins } from "../state/pins.svelte";
  import { pinDrop } from "../state/pinDrop.svelte";
  import { sideDrop } from "../state/sideDrop.svelte";

  let { chat }: { chat: Chat } = $props();

  /** Dragging a tab along its row (every row but chat info's). */
  const drag = new TabDrag();

  // ---- Terminal (the project's tabs) ----
  const project = $derived(chat.projectPath.trim());
  const termTabs = $derived(terminals.tabs(project));
  const termShown = $derived(terminals.shown(project));
  /** The chat's worktree, offered in the + menu while it is there. */
  const worktree = $derived(
    chat.workPath && chat.wtStatus === "live" && chat.branch ? { path: chat.workPath, label: shortBranch(chat.branch) } : null,
  );
  let row = $state<HTMLElement>();
  let menuOpen = $state(false);
  let menuBox = $state<HTMLElement>();
  let askBox = $state<HTMLElement>();
  /** Where the "close it?" box sits: under its tab, kept inside the row. */
  let askX = $state(0);
  let askLeft = $state(0);
  $effect(() => {
    const box = askBox;
    const x = askX;
    if (!box || !row) return;
    askLeft = Math.max(0, Math.min(x, row.clientWidth - box.offsetWidth));
  });
  const asking = $derived(
    terminals.confirming && termTabs.some((t) => t.id === terminals.confirming?.id) ? terminals.confirming : null,
  );
  const askingName = $derived(asking ? (termTabs.find((t) => t.id === asking.id)?.title ?? "") : "");

  async function newTab(where?: { path: string; label: string }) {
    menuOpen = false;
    try {
      await terminals.open(project, where);
    } catch (e) {
      chat.showError(String(e));
    }
  }

  function shut(e: MouseEvent, id: string) {
    const tab = (e.currentTarget as HTMLElement).closest(".tab");
    if (tab && row) askX = tab.getBoundingClientRect().left - row.getBoundingClientRect().left;
    void terminals.askClose(id);
  }

  // A click outside the open menu or question, or Escape, closes it (a
  // question answered this way keeps the tab).
  $effect(() => {
    const box = menuOpen ? menuBox : asking ? askBox : null;
    if (!box) return;
    const dismiss = () => {
      menuOpen = false;
      terminals.confirming = null;
    };
    const away = (e: PointerEvent) => {
      if (!box.contains(e.target as Node)) dismiss();
    };
    const escape = (e: KeyboardEvent) => {
      if (e.key === "Escape") dismiss();
    };
    window.addEventListener("pointerdown", away, true);
    window.addEventListener("keydown", escape);
    return () => {
      window.removeEventListener("pointerdown", away, true);
      window.removeEventListener("keydown", escape);
    };
  });

  // ---- Side chats ----
  /**
   * Each side chat's tab name: its title, with " 2", " 3" where two share one,
   * counted in the order they were started, wherever they sit in the row.
   */
  const sideTabs = $derived.by(() => {
    const seen = new Map<string, number>();
    const names = new Map<string, string>();
    for (const side of [...chat.sides].sort((a, b) => a.born - b.born)) {
      const base = side.title || "side chat";
      const n = (seen.get(base) ?? 0) + 1;
      seen.set(base, n);
      names.set(side.sessionId, n > 1 ? `${base} ${n}` : base);
    }
    return chat.sides.map((side) => ({ id: side.sessionId, name: names.get(side.sessionId)! }));
  });

  /** Whether a side chat can become a chat of its own: one that was asked something, and isn't on its way already. */
  function canMove(id: string): boolean {
    const side = chat.sides.find((s) => s.sessionId === id);
    return !!side && side.started && !side.movingOut;
  }

  /** A side chat's tab dropped on the sidebar becomes a chat there. */
  function toSidebar(id: string, name: string): DropOut | undefined {
    if (!canMove(id)) return undefined;
    const project = chat.projectPath.trim();
    return {
      label: name,
      on: { track: (x, y, label) => sideDrop.track(x, y, label, project), end: () => sideDrop.end() },
      drop: () => void chat.sideToSidebar(id),
    };
  }

  function sideTabMenu(e: MouseEvent, id: string) {
    e.preventDefault();
    tabMenu = {
      x: e.clientX,
      y: e.clientY,
      items: [
        { label: "move to sidebar", run: () => void chat.sideToSidebar(id), disabled: !canMove(id) },
        { label: "end", run: () => void chat.endSide(id) },
      ],
    };
  }

  // ---- Chat info: the subagent picked last, and a menu of them all ----
  let agentMenu = $state(false);
  let agentPicker = $state<HTMLElement>();
  function pickAgent(id: string) {
    agentMenu = false;
    chat.info.show(id);
  }
  // ---- Changes: turn picker menu ----
  let turnMenu = $state(false);
  let turnPicker = $state<HTMLElement>();
  const turnsNewest = $derived([...chat.turnChanges].reverse());
  const pickedTurn = $derived(
    chat.turnChanges.find((t) => t.turn === chat.diffTurn) ?? turnsNewest[0] ?? null,
  );
  /** The message that started each turn: what the menu names a turn by. */
  const turnPrompts = $derived.by(() => {
    const map = new Map<number, string>();
    let last = "";
    for (const item of chat.items) {
      if (item.type === "user") last = item.text.trim().split("\n")[0];
      else if (item.type === "turn_changes") map.set(item.turn, last);
    }
    return map;
  });
  // ---- Changes: the standing comparisons' menu ----
  let scopeMenu = $state(false);
  let scopePicker = $state<HTMLElement>();
  /** The standing comparison last picked, named even while a prompt is on show. */
  let standing = $state<"uncommitted" | "branch">("uncommitted");
  $effect(() => {
    if (chat.diffScope !== "turn") standing = chat.diffScope;
  });
  // A menu hangs just under its own button, from its left edge, and is no
  // wider than the room from there to the panel's right edge.
  let menuRoom = $state(0);
  function toggleChangesMenu(which: "scope" | "turn") {
    const open = which === "scope" ? scopeMenu : turnMenu;
    const picker = which === "scope" ? scopePicker : turnPicker;
    scopeMenu = false;
    turnMenu = false;
    if (open || !picker) return;
    const row = picker.closest<HTMLElement>(".row") ?? picker;
    menuRoom = Math.max(160, row.getBoundingClientRect().right - picker.getBoundingClientRect().left - 16);
    if (which === "scope") scopeMenu = true;
    else turnMenu = true;
  }
  function pickTurn(turn: number) {
    turnMenu = false;
    scopeMenu = false;
    chat.diffTurn = turn;
    chat.diffScope = "turn";
    chat.diffScopePicked = true;
  }
  function pickScope(scope: "uncommitted" | "branch") {
    turnMenu = false;
    scopeMenu = false;
    chat.diffScope = scope;
    chat.diffScopePicked = true;
  }
  // A click outside the menu, or Escape, closes it.
  $effect(() => {
    const box = agentMenu ? agentPicker : turnMenu ? turnPicker : scopeMenu ? scopePicker : null;
    if (!box) return;
    const away = (e: PointerEvent) => {
      if (!box.contains(e.target as Node)) {
        agentMenu = false;
        turnMenu = false;
        scopeMenu = false;
      }
    };
    const escape = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        agentMenu = false;
        turnMenu = false;
        scopeMenu = false;
      }
    };
    window.addEventListener("pointerdown", away, true);
    window.addEventListener("keydown", escape);
    return () => {
      window.removeEventListener("pointerdown", away, true);
      window.removeEventListener("keydown", escape);
    };
  });

  // ---- Docs ----
  const active = $derived(chat.activeTab);

  // A tab opened or picked while the row overflows is scrolled into sight,
  // in every view. "nearest" leaves a tab that is already in sight alone.
  $effect(() => {
    void [chat.panelView, chat.panelOpen, active, chat.side?.sessionId, page?.id, termShown?.id, chat.info.shown];
    void tick().then(() => row?.querySelector(".tabs .tab.on")?.scrollIntoView({ block: "nearest", inline: "nearest" }));
  });

  /** A mouse wheel over an overflowing tab row scrolls it sideways (a trackpad already can). */
  function wheelTabs(e: WheelEvent) {
    if (Math.abs(e.deltaY) <= Math.abs(e.deltaX)) return;
    const tabs = (e.target as HTMLElement).closest<HTMLElement>(".tabs");
    if (!tabs || tabs.scrollWidth <= tabs.clientWidth) return;
    tabs.scrollLeft += e.deltaMode === 1 ? e.deltaY * 16 : e.deltaY;
    e.preventDefault();
  }

  /**
   * A doc's name: its first heading. One without a heading shows its file's
   * name, with its folder when two tabs share that name.
   */
  function label(path: string): string {
    const name = chat.docLabel(path);
    if (name !== baseName(path)) return name;
    if (chat.openDocs.filter((doc) => baseName(doc.path) === name).length < 2) return name;
    return path.split(/[\\/]/).slice(-2).join("/");
  }

  // ---- Pinning a doc tab: from its right-click menu, or dragged to the sidebar's pinned section ----
  /** The project's docs, read again as tabs open and close: they and this chat's docs can be pinned. */
  let projectDocs = $state<string[]>([]);
  $effect(() => {
    const open = chat.openDocs.map((d) => d.path).join("\n");
    if (!open) return;
    const sessionId = chat.sessionId;
    const projectPath = chat.projectPath.trim();
    void listDocs(sessionId, projectPath).then(
      (lists) => (projectDocs = lists.project.map((d) => d.path)),
      () => {},
    );
  });

  /** Whether a doc tab can be pinned: one of this chat's (not while it works: pinning moves it to the project) or the project's. */
  function canPin(path: string): "yes" | "busy" | "no" {
    if (chat.isChatDoc(path)) return chat.busy ? "busy" : "yes";
    return projectDocs.includes(path) ? "yes" : "no";
  }

  /** A doc tab's drop on the pinned section, for one not pinned yet. */
  function pinTo(path: string): DropOut | undefined {
    if (pins.has(path) || canPin(path) !== "yes") return undefined;
    return { label: label(path), on: pinDrop, drop: () => void chat.pin(path) };
  }

  let tabMenu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);

  function docTabMenu(e: MouseEvent, path: string) {
    e.preventDefault();
    let item: MenuItem;
    if (pins.has(path)) item = { label: "unpin", run: () => void chat.unpin(path) };
    else {
      const can = canPin(path);
      if (can === "no") return;
      item = { label: "pin", run: () => void chat.pin(path), disabled: can === "busy" };
    }
    tabMenu = { x: e.clientX, y: e.clientY, items: [item] };
  }

  // ---- Browser (its address row is in BrowserView) ----
  const page = $derived(chat.browser);

  /** A tab's name: the page's title, else its host, else "new tab". */
  function pageLabel(tab: { url: string; title: string }): string {
    if (tab.title) return tab.title;
    try {
      return new URL(tab.url).host || "new tab";
    } catch {
      return "new tab";
    }
  }
</script>

<!-- The same pair at the right of every view. Full screen: the panel covers
     the chat (never the sidebar); again, or Escape, brings the chat back. ×
     only hides the panel, like clicking the view's icon again; ending a side
     chat or closing the page is the small × by its name. -->
{#snippet corner()}
  <button
    class="icon"
    title={chat.panelWide ? "Exit full screen (Esc)" : "Full screen"}
    onclick={() => (chat.panelWide = !chat.panelWide)}
  >
    <BarIcon name={chat.panelWide ? "narrow" : "widen"} />
  </button>
  <button class="icon" title="Hide" onclick={() => (chat.panelOpen = false)}>
    <BarIcon name="close" />
  </button>
{/snippet}

<div class="row" data-tauri-drag-region bind:this={row} onwheel={wheelTabs}>
  {#if chat.panelView === "terminal"}
    <div class="tabs">
      {#each drag.arrange(termTabs, (t) => t.id) as tab (tab.id)}
        <span
          class="tab"
          class:on={tab.id === termShown?.id}
          class:held={tab.id === drag.id}
          data-tab={tab.id}
        >
          <button
            title={tab.running ?? tab.title}
            onclick={() => terminals.pick(project, tab.id)}
            onpointerdown={(e) =>
              drag.start(
                e,
                tab.id,
                () => termTabs.map((t) => t.id),
                (id, to) => terminals.move(project, id, to),
              )}
            >{#if tab.failed}<span class="done failed" title="Failed">●</span>{:else if tab.done}<span class="done" title="Finished">●</span>{/if}{tab.title}</button
          >
          <button class="shut" title="Close" onclick={(e) => shut(e, tab.id)}>×</button>
        </span>
      {/each}
    </div>
    <span class="picker" bind:this={menuBox}>
      <button
        class="plus"
        class:open={menuOpen}
        title="New tab"
        aria-haspopup="menu"
        aria-expanded={menuOpen}
        onclick={() => (worktree ? (menuOpen = !menuOpen) : void newTab())}>+</button
      >
      {#if menuOpen}
        <div class="menu" role="menu">
          <button role="menuitem" onclick={() => newTab()}>new tab</button>
          {#if worktree}
            <button role="menuitem" onclick={() => newTab(worktree)}>new tab in {worktree.label}</button>
          {/if}
        </div>
      {/if}
    </span>
    <span class="spacer" data-tauri-drag-region></span>
    {@render corner()}
    {#if asking}
      <div class="ask" role="alertdialog" bind:this={askBox} style:left="{askLeft}px">
        <span class="question">{askingName} is running. Close it?</span>
        <span class="answers">
          <button class="danger" onclick={() => terminals.close(asking.id)}>close</button>
          <button class="keep" onclick={() => (terminals.confirming = null)}>keep</button>
        </span>
      </div>
    {/if}
  {:else if chat.panelView === "browser"}
    <!-- Marked so the tab keys know the browser has the keys (see tabKeys.ts). -->
    <div class="tabs pages" data-tabs="browser">
      {#each drag.arrange(chat.browserTabs, (t) => t.id) as tab (tab.id)}
        <span
          class="tab"
          class:on={tab.id === page?.id}
          class:held={tab.id === drag.id}
          data-tab={tab.id}
        >
          <button
            title={tab.url || "new tab"}
            onclick={() => chat.pickBrowserTab(tab.id)}
            onpointerdown={(e) =>
              drag.start(
                e,
                tab.id,
                () => chat.browserTabs.map((t) => t.id),
                (id, to) => chat.moveBrowserTab(id, to),
              )}>{pageLabel(tab)}</button
          >
          <button class="shut" title="Close" onclick={() => chat.closeBrowserTab(tab.id)}>×</button>
        </span>
      {/each}
    </div>
    <button class="plus" title="New tab" onclick={() => chat.newBrowserTab()}>+</button>
    <span class="spacer" data-tauri-drag-region></span>
    {@render corner()}
  {:else if chat.panelView === "info"}
    <!-- The overview, then each open subagent tab (closable and draggable,
         like docs), with a + menu of all subagents by batch. -->
    <div class="tabs info-tabs" data-tabs="info">
      <span class="tab" class:on={!chat.info.shownAgent}>
        <button onclick={() => chat.info.show(null)}>chat info</button>
      </span>
      {#each drag.arrange(chat.info.openAgents, (a) => a.toolId) as agent (agent.toolId)}
        <span
          class="tab"
          class:on={agent.toolId === chat.info.shown}
          class:held={agent.toolId === drag.id}
          data-tab={agent.toolId}
        >
          <button
            title={agent.name}
            onclick={() => chat.info.show(agent.toolId)}
            onpointerdown={(e) =>
              drag.start(
                e,
                agent.toolId,
                () => chat.info.openAgents.map((a) => a.toolId),
                (id, to) => chat.info.move(id, to),
              )}
          >
            <span class="who">{agent.name}</span>
          </button>
          <button class="shut" title="Close" onclick={() => chat.info.close(agent.toolId)}>×</button>
        </span>
      {/each}
    </div>
    {#if chat.info.agents.length}
      <span class="picker agents" bind:this={agentPicker}>
        <button
          class="plus"
          class:open={agentMenu}
          title="Subagents"
          aria-haspopup="menu"
          aria-expanded={agentMenu}
          onclick={() => (agentMenu = !agentMenu)}>+</button
        >
        {#if agentMenu}
          <div class="menu agent-menu" role="menu">
            {#each chat.info.batches as batch (batch.batch)}
              <div class="batch">{batchLabel(batch)}</div>
              {#each batch.agents as agent (agent.toolId)}
                <button role="menuitem" class:on={agent === chat.info.shownAgent} onclick={() => pickAgent(agent.toolId)}>
                  <span class="mark {agent.state}">{MARKS[agent.state]}</span>
                  <span class="who">{agent.name}</span>
                </button>
              {/each}
            {/each}
          </div>
        {/if}
      </span>
    {/if}
    <span class="spacer" data-tauri-drag-region></span>
    {@render corner()}
  {:else if chat.panelView === "changes"}
    <div class="info changes-bar" data-tabs="changes">
      <!-- What is compared, as two menus side by side: the two standing
           comparisons, and each message that changed files (a long chat has
           many, so they get a list of their own, which scrolls). -->
      <span class="picker turns" bind:this={scopePicker}>
        <button
          class="picked"
          class:on={chat.diffScope !== "turn"}
          class:open={scopeMenu}
          aria-haspopup="menu"
          aria-expanded={scopeMenu}
          onclick={() => toggleChangesMenu("scope")}
        >
          <span>{standing}</span>
          <span>{scopeMenu ? "▾" : "▸"}</span>
        </button>
        {#if scopeMenu}
          <div class="menu turn-menu" role="menu" style:max-width="{menuRoom}px">
            <button role="menuitem" class:on={chat.diffScope === "uncommitted"} onclick={() => pickScope("uncommitted")}>
              uncommitted
            </button>
            <button role="menuitem" class:on={chat.diffScope === "branch"} onclick={() => pickScope("branch")}>
              branch
            </button>
          </div>
        {/if}
      </span>
      {#if turnsNewest.length}
        <span class="picker turns" bind:this={turnPicker}>
          <button
            class="picked"
            class:on={chat.diffScope === "turn"}
            class:open={turnMenu}
            aria-haspopup="menu"
            aria-expanded={turnMenu}
            title="What each of your messages changed"
            onclick={() => toggleChangesMenu("turn")}
          >
            <span class="who">
              {#if chat.diffScope === "turn" && pickedTurn}
                “{turnPrompts.get(pickedTurn.turn) || `turn ${pickedTurn.turn}`}”
              {:else}
                by prompt
              {/if}
            </span>
            <span>{turnMenu ? "▾" : "▸"}</span>
          </button>
          {#if turnMenu}
            <div class="menu turn-menu" role="menu" style:max-width="{menuRoom}px">
              {#each turnsNewest as tc (tc.turn)}
                <button role="menuitem" class:on={chat.diffScope === "turn" && tc.turn === pickedTurn?.turn} onclick={() => pickTurn(tc.turn)}>
                  <span class="turn-mark">&gt;</span>
                  <span class="turn-prompt">{turnPrompts.get(tc.turn) || `turn ${tc.turn}`}</span>
                  <span class="turn-meta">{tc.files} {tc.files === 1 ? "file" : "files"}</span>
                  <span class="turn-stats">
                    {#if tc.added}<span class="add">+{tc.added}</span>{/if}
                    {#if tc.removed}<span class="del">−{tc.removed}</span>{/if}
                  </span>
                </button>
              {/each}
            </div>
          {/if}
        </span>
      {/if}
    </div>
    <span class="spacer" data-tauri-drag-region></span>
    {@render corner()}
  {:else if chat.panelView === "side" && chat.side}
    <div class="tabs">
      {#each drag.arrange(sideTabs, (t) => t.id) as { id, name } (id)}
        <span
          class="tab"
          class:on={id === chat.side.sessionId}
          class:held={id === drag.id}
          data-tab={id}
        >
          <!-- Right-click, or a drag to the sidebar, makes it a chat of its own. -->
          <button
            onclick={() => chat.pickSide(id)}
            oncontextmenu={(e) => sideTabMenu(e, id)}
            onpointerdown={(e) =>
              drag.start(
                e,
                id,
                () => chat.sides.map((s) => s.sessionId),
                (id, to) => chat.moveSide(id, to),
                toSidebar(id, name),
              )}>{name}</button
          >
          <button class="shut" title="End" onclick={() => chat.endSide(id)}>×</button>
        </span>
      {/each}
    </div>
    <button class="plus" title="New side chat" onclick={() => chat.newSide()}>+</button>
    <span class="spacer" data-tauri-drag-region></span>
    {@render corner()}
  {:else}
    <DocsMenu {chat} />
    <!-- Many tabs scroll sideways. A doc dragged from the docs menu onto them opens. -->
    <!-- Marked so the tab keys know the docs have the keys (see tabKeys.ts). -->
    <div class="tabs" class:none={chat.tabCount === 0} data-doc-tabs data-tabs="docs">
      {#if chat.planTab}
        <span class="tab" class:on={active === PLAN_TAB}>
          <button onclick={() => chat.openPanel(PLAN_TAB)}>plan</button>
          <!-- A plan that is waiting for an answer stays put. -->
          {#if !chat.planPending}
            <button class="shut" title="Close" onclick={() => chat.closeTab(PLAN_TAB)}>×</button>
          {/if}
        </span>
      {/if}
      <!-- Documents can be dragged along the row; the plan stays first. -->
      {#each drag.arrange(chat.openDocs, (d) => d.path) as doc (doc.path)}
        <span
          class="tab"
          class:on={active === doc.path}
          class:held={doc.path === drag.id}
          data-tab={doc.path}
        >
          <button
            title={doc.path}
            onclick={() => chat.openPanel(doc.path)}
            oncontextmenu={(e) => docTabMenu(e, doc.path)}
            onpointerdown={(e) =>
              drag.start(
                e,
                doc.path,
                () => chat.openDocs.map((d) => d.path),
                (path, to) => chat.moveDoc(path, to),
                pinTo(doc.path),
              )}>{label(doc.path)}</button
          >
          <button class="shut" title="Close" onclick={() => chat.closeTab(doc.path)}>×</button>
        </span>
      {/each}
    </div>
    <button class="plus" title="New doc" data-tabs="docs" onclick={() => chat.newDoc()}>+</button>
    <span class="spacer" data-tauri-drag-region></span>
    {@render corner()}
  {/if}
</div>

{#if tabMenu}
  <ContextMenu x={tabMenu.x} y={tabMenu.y} items={tabMenu.items} onclose={() => (tabMenu = null)} />
{/if}

<style>
  .row {
    position: relative;
    flex: 1;
    min-width: 0;
    align-self: stretch;
    display: flex;
    align-items: center;
    padding: 0 var(--pad-x);
    gap: 2ch;
    color: var(--faint);
  }
  .spacer {
    flex: 1;
    align-self: stretch;
  }
  button:hover {
    color: var(--fg);
  }
  .tabs {
    display: flex;
    gap: 3ch;
    min-width: 0;
    overflow-x: auto;
    scrollbar-width: none;
  }
  /* No tabs: the row's + sits right after the docs button. */
  .tabs.none {
    display: none;
  }
  .tab {
    flex-shrink: 0;
    display: flex;
    gap: 1.5ch;
  }
  .tab.on button:first-child,
  .tab.held button:first-child {
    color: var(--bright);
  }
  /* A command finished in a tab off screen: the sidebar's blue "finished since you last looked". */
  .done {
    display: inline-block;
    width: 2ch;
    color: var(--blue);
  }
  /* An agent's tab whose last command failed: red until its next command. */
  .done.failed {
    color: var(--bad);
  }
  /* A tab's close mark shows on the tab in front, or under the pointer. */
  .shut {
    visibility: hidden;
  }
  .tab.on .shut,
  .tab:hover .shut {
    visibility: visible;
  }
  .icon {
    display: flex;
  }
  /* Changes' scope menus sit side by side. */
  .info {
    display: flex;
    align-items: center;
    gap: 3ch;
    min-width: 0;
  }
  /* Open subagent tabs: a truncated name, like browser tabs. */
  .info-tabs .tab button:first-child {
    display: flex;
    align-items: baseline;
    max-width: 22ch;
    white-space: nowrap;
  }
  .info-tabs .who {
    white-space: nowrap;
  }
  /* Placed against the whole row, so the subagents menu stays inside the panel. */
  .picker.agents {
    position: static;
  }
  .picked {
    display: flex;
    gap: 1ch;
    min-width: 0;
  }
  .picked.on,
  .picked.open,
  .agent-menu button.on {
    color: var(--bright);
  }
  .who {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  /* Every subagent, by batch as on the overview; long lists scroll. */
  .menu.agent-menu {
    left: var(--pad-x);
    min-width: min(28ch, calc(100% - 2 * var(--pad-x)));
    max-width: min(60ch, calc(100% - 2 * var(--pad-x)));
    max-height: 60vh;
    overflow-y: auto;
  }
  .agent-menu button {
    min-width: 0;
  }
  .agent-menu button {
    display: flex;
  }
  .batch {
    padding: 0 2ch;
    color: var(--faint);
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .batch:not(:first-child) {
    margin-top: calc(var(--gap) * 0.6);
  }
  .mark {
    width: 2.5ch;
    flex-shrink: 0;
  }
  .mark.running,
  .mark.done {
    color: var(--ok);
  }
  .mark.failed {
    color: var(--bad);
  }
  .mark.stopped {
    color: var(--faint);
  }
  /* A doc's title can be long too. */
  [data-doc-tabs] .tab button:first-child {
    max-width: 24ch;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* A page's title can be long; its tab keeps to a few words. */
  .pages .tab button:first-child {
    max-width: 18ch;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  /* The terminal's + and its menu, which opens downward over the panel. */
  .picker {
    position: relative;
    flex-shrink: 0;
    align-self: stretch;
    display: flex;
    align-items: center;
  }
  .plus.open {
    color: var(--bright);
  }
  .menu,
  .ask {
    position: absolute;
    top: calc(100% + var(--gap) * 0.4);
    z-index: 10;
    display: flex;
    flex-direction: column;
    padding: calc(var(--gap) * 0.4) 0;
    background: var(--panel);
    border: 1px solid var(--line);
  }
  .menu {
    left: 0;
  }
  .menu button {
    text-align: left;
    padding: 0 2ch;
    color: var(--dim);
  }
  .menu button:hover {
    color: var(--fg);
  }
  /* "python3 is running. Close it?" under its tab. */
  .ask {
    top: calc(100% - var(--gap) * 0.2);
    padding: calc(var(--gap) * 0.5) 2ch;
    gap: calc(var(--gap) * 0.4);
  }
  .question {
    color: var(--fg);
  }
  .answers {
    display: flex;
    gap: 3ch;
  }
  .danger {
    color: var(--bad);
  }
  .keep {
    color: var(--dim);
  }
  .changes-bar {
    flex-shrink: 1;
    align-self: stretch;
  }
  /* The picked prompt gives way before the other scopes do. Each is as tall
     as the bar, so its menu hangs just below the bar's line, from its own
     left edge: where the docs menu hangs. A menu never crosses that line. */
  .picker.turns {
    flex-shrink: 1;
    min-width: 0;
  }
  .picker.turns .who {
    white-space: nowrap;
    max-width: 40ch;
  }
  .menu.turn-menu {
    width: max-content;
    max-height: 60vh;
    overflow-y: auto;
  }
  .turn-menu button {
    display: flex;
    gap: 1.5ch;
    min-width: 0;
    white-space: nowrap;
  }
  .turn-menu button.on {
    color: var(--bright);
  }
  .turn-mark {
    color: var(--accent);
  }
  .turn-prompt {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .turn-meta {
    color: var(--faint);
  }
  .turn-stats {
    display: flex;
    gap: 0.7ch;
  }
  .turn-stats .add {
    color: var(--ok);
  }
  .turn-stats .del {
    color: var(--bad);
  }
</style>
