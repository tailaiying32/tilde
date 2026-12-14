<script lang="ts">
  // Projects and their chats: bare titles under each folder, a mark for what
  // each chat is doing. Nothing here redraws while a chat streams.
  import type { AppState, Dot } from "./state/app.svelte";
  import type { SessionRow } from "./ipc";
  import BranchMark from "./BranchMark.svelte";
  import PanelIcon from "./PanelIcon.svelte";
  import ContextMenu, { type MenuItem } from "./ContextMenu.svelte";
  import PeekCard from "./PeekCard.svelte";
  import RenameField from "./RenameField.svelte";
  import { prLabel, shortPath } from "./paths";
  import { loadPrefs, savePrefs } from "./themes";
  import { onDestroy, onMount } from "svelte";
  import { unpinDoc, updateCheck, updateInstall, type PinnedDoc } from "./ipc";
  import { pins } from "./state/pins.svelte";
  import { isUntitled } from "./state/docTitle";
  import { pinDrop } from "./state/pinDrop.svelte";
  import { sideDrop } from "./state/sideDrop.svelte";

  let { app, onsettings }: { app: AppState; onsettings: () => void } = $props();

  const glyph: Record<Dot, string> = { working: "●", waiting: "●", unseen: "●", idle: "○" };
  const meaning: Record<Dot, string> = {
    working: "Working",
    waiting: "Waiting",
    unseen: "Finished",
    idle: "",
  };

  /** Minimum batch size for "show more" when a project has hidden chats. */
  const MORE_STEP = 8;

  /** How many hidden chats each project shows beyond the setting; until the app quits or the setting changes. */
  let extra = $state<Record<string, number>>({});

  // Changing the limit in Settings snaps every project to it right away.
  $effect(() => {
    void app.chatsPerProject;
    extra = {};
  });

  /** Folders folded down to their name (plus any chat that needs you); kept across quits. */
  let folded = $state<string[]>(loadPrefs().foldedProjects);

  /** The inbox's name in the saved order and folds, where it sits among the projects' paths. */
  const INBOX = "tilde:inbox";

  // ---- Project order ----
  // Fixed, set by dragging a folder name. A project seen for the first time
  // goes on top (it was just used); one with no chats left drops out. The
  // inbox is one more section in that order, on top until it is dragged.
  let order = $state<string[]>(loadPrefs().projectOrder);
  // A project's folder moved: its place and its fold go to the new path. The
  // saved settings were changed already; this is the copy kept here. Before
  // the effect below, which drops a path that is no longer a project.
  $effect(() => {
    if (!app.moved) return;
    const prefs = loadPrefs();
    order = prefs.projectOrder;
    folded = prefs.foldedProjects;
  });
  $effect(() => {
    // Before the first load the list is empty; pruning then would wipe the saved order.
    if (!app.loaded) return;
    const paths = [INBOX, ...app.projects.map((p) => p.path)];
    const fresh = paths.filter((p) => !order.includes(p));
    const kept = order.filter((p) => paths.includes(p));
    // New projects go on top, but under an inbox that is first.
    const next = kept[0] === INBOX ? [INBOX, ...fresh, ...kept.slice(1)] : [...fresh, ...kept];
    if (next.join("\n") !== order.join("\n")) {
      order = next;
      savePrefs({ projectOrder: order });
    }
  });
  const projects = $derived(
    [...app.projects].sort((a, b) => {
      const i = order.indexOf(a.path);
      const j = order.indexOf(b.path);
      return (i < 0 ? -1 : i) - (j < 0 ? -1 : j);
    }),
  );

  /** The active drag's teardown, if any. */
  let stopDrag: (() => void) | null = null;
  let dragging = $state<string | null>(null);
  /** Set by a drag, so the click that ends it doesn't fold the folder too. */
  let dragged = false;
  const blocks: Record<string, HTMLElement> = $state({});

  function press(e: PointerEvent, path: string) {
    if (e.button !== 0) return;
    stopDrag?.();
    const y0 = e.clientY;
    const initial = [...order];
    dragged = false;

    // Live: the folder moves among the others as the pointer passes their middles.
    const move = (ev: PointerEvent) => {
      if ((ev.buttons & 1) === 0) {
        finish(true);
        return;
      }
      if (!dragging && Math.abs(ev.clientY - y0) < 4) return;
      dragging = path;
      dragged = true;
      const others = order.filter((p) => p !== path);
      const to = others.filter((p) => {
        const r = blocks[p]?.getBoundingClientRect();
        return r && ev.clientY > r.top + r.height / 2;
      }).length;
      const next = [...others.slice(0, to), path, ...others.slice(to)];
      if (next.join("\n") !== order.join("\n")) order = next;
    };

    const finish = (keep: boolean) => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      window.removeEventListener("pointercancel", cancel);
      window.removeEventListener("blur", up);
      window.removeEventListener("keydown", escape, true);
      stopDrag = null;
      const wasDragging = dragging !== null;
      if (wasDragging) {
        if (keep) savePrefs({ projectOrder: order });
        else order = initial;
      }
      dragging = null;
      if (dragged) {
        // The click that ends a drag isn't a fold; if released off the button no click fires, so clear after this tick.
        const swallow = (ev: Event) => {
          ev.stopPropagation();
          ev.preventDefault();
        };
        window.addEventListener("click", swallow, { capture: true, once: true });
        setTimeout(() => {
          window.removeEventListener("click", swallow, { capture: true });
          dragged = false;
        });
      }
    };

    const up = () => finish(true);
    const cancel = () => finish(false);
    const escape = (ev: KeyboardEvent) => {
      if (ev.key !== "Escape" || !dragging) return;
      ev.stopPropagation();
      finish(false);
    };

    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    window.addEventListener("pointercancel", cancel);
    window.addEventListener("blur", up);
    window.addEventListener("keydown", escape, true);
    stopDrag = () => finish(false);
  }

  onDestroy(() => stopDrag?.());

  /** The folder name folds one step: back to the project cap, then away. */
  function fold(project: { id: string; path: string }) {
    if (dragged) {
      dragged = false;
      return;
    }
    if (extra[project.id]) {
      extra[project.id] = 0;
      return;
    }
    folded = folded.includes(project.path) ? folded.filter((p) => p !== project.path) : [...folded, project.path];
    savePrefs({ foldedProjects: folded });
  }

  /** Shown even in a folded folder: the open chat, and ones working, waiting or finished unseen. */
  function needsYou(session: SessionRow): boolean {
    return session.id === app.current.sessionId || app.dot(session.id) !== "idle";
  }

  /** Shown even past the cap: those, and chats with a pull request still open. */
  function keep(session: SessionRow): boolean {
    return needsYou(session) || session.prs.some((pr) => pr.state === "open" || pr.state === "draft");
  }

  // ---- Pinned: chats and docs kept on top ----
  // Above everything, not dragged among the projects. Pinned chats leave
  // their folders for it, and stay here even when they need the user; then
  // docs, from every project. Folded, the chats go back to their folders.
  const PINNED = "tilde:pinned";
  const pinnedFolded = $derived(folded.includes(PINNED));
  const pinnedChats = $derived(app.pinnedChats);
  const pinnedDocs = $derived(pins.list);
  const pinnedIds = $derived(new Set(pinnedFolded ? [] : pinnedChats.map((p) => p.session.id)));

  function foldPinned() {
    folded = pinnedFolded ? folded.filter((p) => p !== PINNED) : [...folded, PINNED];
    savePrefs({ foldedProjects: folded });
  }

  /**
   * A doc's name: its first heading, else its file's name. One open in this
   * chat goes by its text as typed, so a new heading shows here at once.
   */
  function docLabel(doc: PinnedDoc): string {
    const chat = app.current;
    if (chat.docs.some((d) => d.path === doc.path && d.text)) return chat.docLabel(doc.path);
    return doc.title ?? (isUntitled(doc.path) ? "untitled" : doc.name);
  }

  // A drag that could pin brings the pinned section into view, when the list is scrolled past it.
  let pinBlock = $state<HTMLElement>();
  $effect(() => {
    if (pinDrop.active) pinBlock?.scrollIntoView({ block: "nearest" });
  });

  // ---- Dragging a chat to the pinned section ----
  /** Set by a chat drag, so the click that ends it doesn't open the chat. */
  let chatDragging = $state(false);

  function pressChat(e: PointerEvent, session: SessionRow) {
    if (e.button !== 0 || session.pinned_at !== null || renaming || deleting) return;
    const x0 = e.clientX;
    const y0 = e.clientY;
    let moving = false;

    const move = (ev: PointerEvent) => {
      if ((ev.buttons & 1) === 0) return finish(true);
      if (!moving && Math.hypot(ev.clientX - x0, ev.clientY - y0) < 4) return;
      if (!moving) {
        moving = true;
        chatDragging = true;
        closePeek();
      }
      pinDrop.track(ev.clientX, ev.clientY, session.title || "untitled");
    };
    const finish = (keep: boolean) => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      window.removeEventListener("pointercancel", cancel);
      window.removeEventListener("blur", cancel);
      window.removeEventListener("keydown", escape, true);
      if (!moving) return;
      const over = pinDrop.end();
      chatDragging = false;
      // The click that ends a drag doesn't open the chat.
      const swallow = (ev: Event) => {
        ev.stopPropagation();
        ev.preventDefault();
      };
      window.addEventListener("click", swallow, { capture: true, once: true });
      setTimeout(() => window.removeEventListener("click", swallow, { capture: true }));
      if (keep && over) void app.pin(session.id, true);
    };
    const up = () => finish(true);
    const cancel = () => finish(false);
    const escape = (ev: KeyboardEvent) => {
      if (ev.key !== "Escape" || !moving) return;
      ev.stopPropagation();
      finish(false);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    window.addEventListener("pointercancel", cancel);
    window.addEventListener("blur", cancel);
    window.addEventListener("keydown", escape, true);
  }

  /** The doc on show in the open chat's docs view. */
  function docOnShow(path: string): boolean {
    const chat = app.current;
    return chat.panelOpen && chat.panelView === "docs" && chat.activeTab === path;
  }

  async function unpin(doc: PinnedDoc) {
    try {
      await unpinDoc(doc.project, doc.path);
    } catch (e) {
      app.problem = String(e);
    }
    await pins.load();
  }

  // ---- The right-click menu ----
  let menu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);

  function chatMenu(e: MouseEvent, session: SessionRow) {
    e.preventDefault();
    closePeek();
    const pinned = session.pinned_at !== null;
    menu = {
      x: e.clientX,
      y: e.clientY,
      items: [
        { label: pinned ? "unpin" : "pin", run: () => void app.pin(session.id, !pinned) },
        { label: "rename", run: () => (renaming = session.id) },
        { label: "delete", run: () => (deleting = session.id), danger: true },
      ],
    };
  }

  function docMenu(e: MouseEvent, doc: PinnedDoc) {
    e.preventDefault();
    menu = {
      x: e.clientX,
      y: e.clientY,
      items: [
        { label: "unpin", run: () => void unpin(doc) },
        { label: "rename", run: () => (renamingDoc = doc.path) },
      ],
    };
  }

  /** The pinned doc being renamed, by path: its heading and its file take the new name. */
  let renamingDoc = $state<string | null>(null);

  async function finishDocRename(doc: PinnedDoc, save: boolean, text: string) {
    renamingDoc = null;
    if (save && text.trim() && text.trim() !== docLabel(doc)) await app.current.retitleDoc(doc.path, doc.project, text);
  }

  // ---- The inbox: chats that need the user ----
  // Waiting on an answer or finished unseen: these leave their folders for a
  // section of their own, newest first, until answered or opened. It
  // folds and drags like a project. Folded, the chats go back to their
  // folders, which show them even when folded: nothing that needs you hides.
  // The same goes with the inbox turned off in settings.
  const inboxFolded = $derived(folded.includes(INBOX));
  // A pinned chat stays in the pinned section.
  const waiting = $derived(app.needing.filter((n) => !pinnedIds.has(n.session.id)));
  const needing = $derived(app.inbox && !inboxFolded ? waiting : []);
  /** How many projects come before the inbox. */
  const inboxAt = $derived.by(() => {
    const at = order.indexOf(INBOX);
    return at < 0 ? 0 : projects.filter((p) => order.indexOf(p.path) < at).length;
  });
  const needingIds = $derived(new Set(needing.map((n) => n.session.id)));
  const folderName = (path: string) => path.split(/[\\/]/).filter(Boolean).pop() ?? "";

  // Resting the pointer on a chat waiting on a prompt, in the inbox or in its folder, opens
  // its peek card right there, by the pointer; it stays while the pointer is on the row or the card.
  /** Only chats waiting on a prompt or card open a peek card, never the open chat or finished unread ones. */
  function canPeek(sessionId: string): boolean {
    return app.hoverPreview && sessionId !== app.current.sessionId && app.dot(sessionId) === "waiting";
  }
  /** `projectName`: set for a row in the inbox, whose card then names the chat and its project. */
  type Peek = { session: SessionRow; projectName?: string; top: number; left: number };
  let peek = $state<Peek | null>(null);
  /** Where the pointer is on the row being hovered. */
  let pointer = { x: 0, y: 0 };
  let openTimer = 0;
  let closeTimer = 0;

  function hover(e: PointerEvent, session: SessionRow, projectName?: string) {
    clearTimeout(openTimer);
    clearTimeout(closeTimer);
    if (dragging || chatDragging || renaming || deleting || peek?.session.id === session.id) return;
    const row = e.currentTarget as HTMLElement;
    pointer = { x: e.clientX, y: e.clientY };
    // Sliding from one row to the next swaps the card at once.
    openTimer = window.setTimeout(
      () => {
        if (!row.isConnected || !canPeek(session.id)) return;
        // Its corner straight under the pointer's tip, a little below, so the
        // pointer stays on the row and a click still opens the chat.
        peek = { session, projectName, top: pointer.y + 10, left: pointer.x };
      },
      peek ? 80 : 350,
    );
  }

  function leave() {
    clearTimeout(openTimer);
    clearTimeout(closeTimer);
    closeTimer = window.setTimeout(closePeek, 250);
  }

  function closePeek() {
    clearTimeout(openTimer);
    clearTimeout(closeTimer);
    peek = null;
  }

  // Its prompt was answered, the chat opened, or hover preview was turned off: close right away.
  $effect(() => {
    if (!peek) return;
    if (!canPeek(peek.session.id)) closePeek();
  });

  onDestroy(closePeek);

  /** The chat being renamed. */
  let renaming = $state<string | null>(null);

  async function finishRename(save: boolean, text: string) {
    const id = renaming;
    renaming = null;
    if (save && id) await app.rename(id, text);
  }

  /** The chat asking "delete? yes / no" before it goes to the trash. */
  let deleting = $state<string | null>(null);

  // Asks first: the trash is tucked away in settings, so a misclick is hard to spot.
  async function remove(id: string) {
    deleting = null;
    await app.remove(id);
  }

  // ---- Updates ----
  // A newer version, downloaded and waiting. Looked for at start and when the
  // window comes back, at most every few hours; a failed look (offline) tries
  // again next time.
  let update = $state<string | null>(null);
  let lastLook = 0;
  let looking = false;
  const LOOK_EVERY = 6 * 60 * 60 * 1000;
  async function look() {
    if (update || looking || Date.now() - lastLook < LOOK_EVERY) return;
    looking = true;
    try {
      update = await updateCheck();
      lastLook = Date.now();
    } catch {
    } finally {
      looking = false;
    }
  }
  onMount(() => void look());

  /** Restarting ends the turns in progress, so it asks first while a chat is working. */
  let askRestart = $state(false);
  let installing = $state(false);
  let installFailed = $state("");
  const working = $derived(app.projects.some((p) => p.sessions.some((s) => app.dot(s.id) === "working")));
  async function install() {
    askRestart = false;
    installing = true;
    installFailed = "";
    try {
      await updateInstall();
    } catch (e) {
      installing = false;
      installFailed = String(e);
    }
  }
</script>

<svelte:window onfocus={look} onblur={closePeek} onkeydown={(e) => e.key === "Escape" && peek && closePeek()} />

<!-- One chat's row. In the inbox and the pinned section, where rows from every project mix, it names its project. -->
{#snippet chatRow(session: SessionRow, projectName: string, inInbox = false)}
  {@const dot = app.dot(session.id)}
  {@const peekable = canPeek(session.id)}
  <div
    class="row chat"
    class:active={session.id === app.current.sessionId}
    class:peeked={peek?.session.id === session.id}
  >
    {#if deleting === session.id}
      <span class="ask">delete?</span>
      <button class="danger" onclick={() => remove(session.id)}>yes</button>
      <button class="no" onclick={() => (deleting = null)}>no</button>
    {:else if renaming === session.id}
      <span class="dot {dot}">{glyph[dot]}</span>
      <RenameField class="in-row" value={session.title} done={finishRename} />
    {:else}
      <!-- The peek card answers to the title alone: the marks and the trash button at the row's end don't bring it up. -->
      <button
        class="open"
        onpointerenter={peekable ? (e) => hover(e, session, inInbox ? projectName : undefined) : undefined}
        onpointermove={peekable ? (e) => (pointer = { x: e.clientX, y: e.clientY }) : undefined}
        onpointerleave={peekable ? leave : undefined}
        ondblclick={() => (closePeek(), (renaming = session.id))}
        oncontextmenu={(e) => chatMenu(e, session)}
        onpointerdown={(e) => pressChat(e, session)}
        onclick={() => (closePeek(), app.open(session.id))}
        title={peekable ? undefined : session.title}
      >
        <span class="dot {dot}" title={peekable ? undefined : meaning[dot]}>{glyph[dot]}</span>
        <span class="title">{session.title || "untitled"}</span>
        {#if inInbox}<span class="proj">{projectName}</span>{/if}
      </button>
      <!-- The pull request mark. A chat's worktree alone gets no mark; only
           a pull request does. One mark stands for all of a chat's pull
           requests. Pin, rename and delete are in the right-click menu. -->
      <span class="end">
        {#if session.prs.length}
          <span class="branch" title={prLabel(session.prs)}><BranchMark prs={session.prs} /></span>
        {/if}
      </span>
    {/if}
  </div>
{/snippet}

<!-- Pinned chats and docs, there while something is pinned, or something is being dragged here to pin. -->
{#snippet pinned()}
  {#if pinnedChats.length || pinnedDocs.length || pinDrop.active}
    <div class="pin-drop" class:target={pinDrop.over} data-pin-drop bind:this={pinBlock}>
      <div class="row folder">
        <button class="path" onclick={foldPinned}>
          <svg class="caret" class:shut={pinnedFolded} viewBox="0 0 16 16" aria-hidden="true"><path d="M4 6l4 4 4-4" /></svg>
          <span class="name">pinned</span>
        </button>
      </div>
      {#if !pinnedFolded}
        {#each pinnedChats as p (p.session.id)}
          {@render chatRow(p.session, folderName(p.project.path), true)}
        {/each}
        {#each pinnedDocs as doc (doc.path)}
          <div class="row chat" class:active={docOnShow(doc.path)}>
            {#if renamingDoc === doc.path}
              <span class="dot doc"><PanelIcon view="docs" /></span>
              <RenameField class="in-row" value={docLabel(doc)} done={(save, text) => finishDocRename(doc, save, text)} />
            {:else}
              <button
                class="open"
                title={doc.path}
                onclick={() => void app.current.openFile(doc.path)}
                ondblclick={() => (renamingDoc = doc.path)}
                oncontextmenu={(e) => docMenu(e, doc)}
              >
                <span class="dot doc"><PanelIcon view="docs" /></span>
                <span class="title">{docLabel(doc)}</span>
                <span class="proj">{folderName(doc.project)}</span>
              </button>
              <span class="end"></span>
            {/if}
          </div>
        {/each}
      {/if}
    </div>
  {/if}
{/snippet}

<!-- The inbox, there only while a chat needs the user. -->
{#snippet inbox()}
  {#if app.inbox && waiting.length}
    <div bind:this={blocks[INBOX]} class:dragging={dragging === INBOX}>
      <div class="row folder">
        <button class="path" onclick={() => fold({ id: INBOX, path: INBOX })} onpointerdown={(e) => press(e, INBOX)}>
          <svg class="caret" class:shut={inboxFolded} viewBox="0 0 16 16" aria-hidden="true"><path d="M4 6l4 4 4-4" /></svg>
          <span class="name">inbox</span>
        </button>
      </div>
      {#each needing as n (n.session.id)}
        {@render chatRow(n.session, folderName(n.project.path), true)}
      {/each}
    </div>
  {/if}
{/snippet}

<!-- A side chat's tab can be dropped anywhere on it (see sideDrop). -->
<aside data-side-drop>
  <!-- On a Mac: the strip by the window buttons drags the window, like a title bar. -->
  <div class="drag" data-tauri-drag-region></div>
  <div class="list" onscroll={closePeek}>
    {@render pinned()}
    {#each projects as project, at (project.id)}
      {#if at === inboxAt}{@render inbox()}{/if}
      {@const cap = app.chatsPerProject}
      {@const step = cap === "all" ? MORE_STEP : Math.max(cap, MORE_STEP)}
      {@const isFolded = folded.includes(project.path)}
      {@const own = project.sessions.filter((s) => !needingIds.has(s.id) && !pinnedIds.has(s.id))}
      {@const capped = own.filter((s, i) => (isFolded ? needsYou(s) : cap === "all" || i < cap || keep(s)))}
      {@const hidden = isFolded ? [] : own.filter((s) => !capped.includes(s))}
      {@const opened = hidden.slice(0, extra[project.id] ?? 0)}
      {@const shown = opened.length ? own.filter((s) => capped.includes(s) || opened.includes(s)) : capped}
      <div
        bind:this={blocks[project.path]}
        class:dragging={dragging === project.path}
        class:landing={sideDrop.over && sideDrop.project === project.path}
      >
        <div class="row folder">
          <!-- Click folds a step; drag moves the folder among the others. The
               caret points down while open, right once folded to the name. -->
          <button
            class="path"
            title={project.path}
            onclick={() => fold(project)}
            onpointerdown={(e) => press(e, project.path)}
          >
            <svg class="caret" class:shut={isFolded} viewBox="0 0 16 16" aria-hidden="true"><path d="M4 6l4 4 4-4" /></svg>
            <span class="name" class:missing={project.missing}>{shortPath(project.path, app.home, 20)}/</span>
          </button>
          {#if project.missing}
            <!-- The folder was moved or renamed: point at where it is, and its chats follow. -->
            <button class="locate" title="{project.path} is gone" onclick={() => app.locate(project.path)}>locate</button>
          {:else}
            <button class="quiet" title="New chat" onclick={() => app.newChat(project.path)}>+</button>
          {/if}
        </div>
        {#each shown as session (session.id)}
          {@render chatRow(session, folderName(project.path))}
        {/each}
        <!-- Folding back is the folder name's job, so this is the only label. -->
        {#if opened.length < hidden.length}
          <button class="row more" onclick={() => (extra[project.id] = opened.length + step)}>show more</button>
        {/if}
      </div>
    {/each}
    {#if inboxAt >= projects.length}{@render inbox()}{/if}
    {#if app.problem}<div class="problem">{app.problem}</div>{/if}
  </div>

  <div class="foot">
    {#if askRestart}
      <span class="ask">chats working, restart?</span>
      <button class="danger" onclick={install}>yes</button>
      <button class="no" onclick={() => (askRestart = false)}>no</button>
    {:else}
      <button onclick={() => app.newChat()}>+ new chat</button>
      <!-- While an update waits it takes settings' place; ⌘, still opens settings. -->
      {#if update}
        <button
          class="update"
          title={installFailed || `Restart into Tilde ${update}`}
          disabled={installing}
          onclick={() => (working ? (askRestart = true) : install())}>{installing ? "updating…" : "update"}</button
        >
      {:else}
        <button onclick={onsettings}>settings</button>
      {/if}
    {/if}
  </div>
</aside>

{#if menu}
  <ContextMenu x={menu.x} y={menu.y} items={menu.items} onclose={() => (menu = null)} />
{/if}

<!-- A side chat's tab being dragged to the sidebar, under the pointer. -->
{#if sideDrop.ghost}
  <div class="ghost" style:left="{sideDrop.ghost.x + 12}px" style:top="{sideDrop.ghost.y + 8}px">
    {sideDrop.ghost.label}{#if sideDrop.over}<span class="hint">move to sidebar</span>{/if}
  </div>
{/if}

<!-- A chat or doc tab being dragged to the pinned section, under the pointer. -->
{#if pinDrop.ghost}
  <div class="ghost" style:left="{pinDrop.ghost.x + 12}px" style:top="{pinDrop.ghost.y + 8}px">
    {pinDrop.ghost.label}{#if pinDrop.over}<span class="hint">pin</span>{/if}
  </div>
{/if}

{#if peek}
  <PeekCard
    {app}
    session={peek.session}
    projectName={peek.projectName}
    top={peek.top}
    left={peek.left}
    onenter={() => clearTimeout(closeTimer)}
    onleave={leave}
    onclose={closePeek}
  />
{/if}

<style>
  aside {
    width: var(--side);
    flex-shrink: 0;
    /* Names to click, not text to copy: a right-click mustn't select a word. */
    user-select: none;
    -webkit-user-select: none;
    display: flex;
    flex-direction: column;
    padding: var(--pad-y) calc(var(--pad-x) * 0.6) var(--foot-y);
    border-right: 1px solid var(--line);
    min-height: 0;
    /* The top strip, in line with the top bar, holds the show/hide button
       (see App.svelte) and, on a Mac, the window buttons. */
    position: relative;
    padding-top: calc(var(--bar) + var(--pad-y) * 0.4);
  }
  .drag {
    display: none;
  }
  :global(.mac) .drag {
    display: block;
    position: absolute;
    top: 0;
    left: 0;
    right: 0;
    height: var(--bar);
  }
  .list {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    /* Scrolling down only: a pixel of overhang must not add a sideways bar. */
    overflow-x: hidden;
    /* The scroll bar sits in the sidebar's right padding, at its edge, clear
       of the branch marks; the gutter is kept so rows don't shift when the
       list starts to scroll. */
    margin-right: calc(var(--pad-x) * -0.6);
    padding-right: calc(var(--pad-x) * 0.6 - 4px);
    /* Room on the left for marks that reach past the titles' column (a
       pinned doc's icon), which the sideways clip would cut off. */
    margin-left: -0.5em;
    padding-left: 0.5em;
    /* The same above, for the pinned section's drop highlight (see .pin-drop). */
    margin-top: -0.5em;
    padding-top: 0.5em;
    scrollbar-gutter: stable;
    display: flex;
    flex-direction: column;
    gap: calc(var(--gap) * 1.6);
  }
  /* Which project a row in the inbox belongs to. */
  .proj {
    flex-shrink: 0;
    max-width: 8ch;
    margin-left: auto;
    padding-left: 1ch;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--faint);
  }
  .row {
    display: flex;
    align-items: baseline;
    gap: 1ch;
  }
  /* The pinned section while something dragged is over it. The highlight
     reaches a little past the rows on every side, so it doesn't touch them;
     the margins give the room back, so nothing moves. */
  .pin-drop {
    margin: -0.5em;
    padding: 0.5em;
  }
  .pin-drop.target {
    background: var(--line);
  }
  /* The project a dragged side chat will join, marked the same way. */
  .landing {
    margin: -0.5em;
    padding: 0.5em;
    background: var(--line);
  }
  .ghost {
    position: fixed;
    z-index: 100;
    pointer-events: none;
    padding: 0 1ch;
    color: var(--bright);
    background: var(--panel);
    border: 1px solid var(--line);
    white-space: nowrap;
  }
  .hint {
    margin-left: 2ch;
    color: var(--dim);
  }
  .folder {
    color: var(--faint);
  }
  /* In the dots' column, so the folder name lines up with the chat titles. */
  .caret {
    /* Centred on the dots below, which fill the column's first 1ch. */
    width: 1.4ch;
    height: 1.4ch;
    margin: 0 0.8ch 0 -0.2ch;
    flex-shrink: 0;
    align-self: center;
    fill: none;
    stroke: currentColor;
    stroke-width: 1.8;
  }
  .caret.shut {
    transform: rotate(-90deg);
  }
  .name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* A project whose folder is gone, and the way to point at where it went. */
  .name.missing {
    color: var(--faint);
  }
  .locate {
    flex-shrink: 0;
    color: var(--dim);
    text-decoration: underline;
    text-underline-offset: 0.2em;
  }
  .locate:hover {
    color: var(--fg);
  }
  .dragging .folder {
    color: var(--fg);
    cursor: grabbing;
  }
  .path:hover {
    color: var(--fg);
  }
  .path {
    display: flex;
    align-items: baseline;
    text-align: left;
    color: inherit;
    touch-action: none;
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .chat {
    margin-top: calc(var(--gap) * 0.4);
    color: var(--dim);
  }
  .chat.active {
    color: var(--bright);
  }
  /* The row whose card is showing. */
  .chat.peeked {
    color: var(--fg);
  }
  .open {
    flex: 1;
    min-width: 0;
    display: flex;
    text-align: left;
    color: inherit;
  }
  .open:hover {
    color: var(--fg);
  }
  .chat.active .open:hover {
    color: var(--bright);
  }
  .dot {
    width: 2ch;
    flex-shrink: 0;
    color: var(--faint);
  }
  /* A pinned doc's icon is wider than a dot: a little smaller, and
     reaching into the margin like the folder caret, so its title keeps the
     same gap and lines up with the chats'. */
  .dot.doc :global(.icon) {
    width: 0.85em;
    height: 0.85em;
    margin-left: -0.15em;
    vertical-align: -0.08em;
  }
  /* Same meaning in every theme: grey working, yellow needs you, blue
     finished since you last looked. Each theme supplies its own blue and yellow. */
  .dot.working {
    color: var(--dim);
  }
  .dot.waiting {
    color: var(--yellow);
  }
  .dot.unseen {
    color: var(--blue);
  }
  .title {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* Shown only while the pointer is on the row, so titles stay bare. */
  .quiet {
    color: var(--faint);
    visibility: hidden;
  }
  .row:hover .quiet {
    visibility: visible;
  }
  .quiet:hover {
    color: var(--fg);
  }
  .end {
    flex-shrink: 0;
    display: grid;
    /* As wide as the branch mark (1em), which is wider than 1.5ch in monospace. */
    width: max(1.5ch, 1em);
    justify-items: end;
  }
  .ask {
    flex: 1;
    padding-left: 2ch;
    color: var(--dim);
  }
  .no {
    color: var(--dim);
  }
  .no:hover {
    color: var(--fg);
  }
  .danger {
    color: var(--bad);
  }
  /* The row's gap sits between mark and field; titles have none. */
  .row :global(.in-row) {
    margin-left: -1ch;
  }
  /* Lined up with the titles, as faint as the folder path. */
  .more {
    margin-top: calc(var(--gap) * 0.4);
    padding-left: 2ch;
    color: var(--faint);
  }
  .more:hover {
    color: var(--fg);
  }
  .problem {
    user-select: text;
    -webkit-user-select: text;
    color: var(--bad);
    overflow-wrap: anywhere;
  }
  .foot {
    display: flex;
    justify-content: space-between;
    gap: 1ch;
    margin-top: var(--gap);
  }
  .foot button {
    color: var(--faint);
  }
  .foot button:hover {
    color: var(--fg);
  }
  .foot .update {
    color: var(--accent);
  }
  .foot .ask {
    padding-left: 0;
  }
  .foot .danger {
    color: var(--bad);
  }
  /* A narrow window is all chat. */
  @media (max-width: 720px) {
    aside {
      display: none;
    }
  }
</style>
