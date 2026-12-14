<script lang="ts">
  // The docs button at the end of the docs view's row, and its menu: this
  // chat's plan and docs, and the project's docs (shared by all its chats),
  // read fresh each time it opens. A row opens its doc, named by its first
  // heading (an HTML doc by its title); right-clicking it offers pin,
  // rename and delete. Markdown and HTML docs are listed together: a doc's
  // name is left to say what it is. Each group's + starts a doc there. A pinned doc sits in the
  // sidebar's pinned section, and comes first here. A doc can be
  // dragged to the other group (saved to the project, or moved back into the
  // chat), onto the tab row (opened), into the message box (added like a
  // dropped file), or onto the sidebar's pinned section (pinned).
  import BarIcon from "../BarIcon.svelte";
  import ContextMenu, { type MenuItem } from "../ContextMenu.svelte";
  import RenameField from "../RenameField.svelte";
  import { dropFiles, type DocEntry } from "../ipc";
  import { PLAN_TAB, type Chat } from "../state/chat.svelte";
  import { isUntitled } from "../state/docTitle";
  import { DOC_FILE } from "../paths";
  import { pins } from "../state/pins.svelte";
  import { pinDrop } from "../state/pinDrop.svelte";

  let { chat }: { chat: Chat } = $props();

  type Group = "chat" | "project";
  /** Where a dragged doc would land. */
  type Target = Group | "tabs" | "composer" | "pin";

  let open = $state(false);
  let box = $state<HTMLElement>();
  let lists = $state<{ chat: DocEntry[]; project: DocEntry[] }>({ chat: [], project: [] });
  /** The doc being renamed, or asked about deleting, by path. */
  let renaming = $state<string | null>(null);
  let deleting = $state<string | null>(null);
  /** A click away while renaming: the rename is kept (by the field's blur), then the menu closes. */
  let closeAfterRename = false;

  async function reload() {
    void pins.load();
    const { chat: own, project } = await chat.listDocs();
    // Pinned docs first; the sort keeps the rest newest first.
    lists = { chat: own, project: [...project].sort((a, b) => Number(b.pinned) - Number(a.pinned)) };
  }

  /** A doc's name: its first heading, else its file's name. */
  const label = (doc: DocEntry) => doc.title ?? (isUntitled(doc.path) ? "untitled" : doc.name);

  /** Starts a doc in a group; its tab opens with the cursor on its title. */
  function start(group: Group) {
    close();
    void chat.newDoc(group);
  }

  async function pin(doc: DocEntry) {
    if (doc.pinned) await chat.unpin(doc.path);
    else await chat.pin(doc.path);
    await reload();
  }

  function toggle() {
    if (open) return close();
    open = true;
    void reload();
  }

  function close() {
    open = false;
    renaming = null;
    deleting = null;
    rowMenu = null;
  }

  /** A row's right-click menu. It sits inside the docs menu, so a pick there doesn't close it. */
  let rowMenu = $state<{ x: number; y: number; items: MenuItem[] } | null>(null);

  function openRowMenu(e: MouseEvent, doc: DocEntry, from: Group) {
    e.preventDefault();
    rowMenu = {
      x: e.clientX,
      y: e.clientY,
      items: [
        {
          label: doc.pinned ? "unpin" : "pin",
          run: () => void pin(doc),
          disabled: !doc.pinned && chat.busy && from === "chat",
        },
        { label: "rename", run: () => (renaming = doc.path) },
        { label: "delete", run: () => (deleting = doc.path), danger: true },
      ],
    };
  }

  // A click outside the menu, or Escape, closes it.
  $effect(() => {
    if (!open) return;
    const away = (e: PointerEvent) => {
      if (box?.contains(e.target as Node)) return;
      if (renaming) closeAfterRename = true;
      else close();
    };
    const escape = (e: KeyboardEvent) => {
      // The rename field takes its own Escape.
      if (e.key !== "Escape" || e.defaultPrevented) return;
      if (deleting) deleting = null;
      else close();
    };
    window.addEventListener("pointerdown", away, true);
    window.addEventListener("keydown", escape);
    return () => {
      window.removeEventListener("pointerdown", away, true);
      window.removeEventListener("keydown", escape);
    };
  });

  function show(tab: string) {
    if (dragged) return;
    close();
    if (tab === PLAN_TAB) chat.openPanel(tab);
    else void chat.openFile(tab);
  }

  /** A name without its ending, for renaming. */
  const stem = (name: string) => name.replace(DOC_FILE, "");

  async function finishRename(path: string, name: string, save: boolean, text: string) {
    renaming = null;
    if (save && text.trim() && text.trim() !== stem(name)) {
      await chat.renameDoc(path, text);
      await reload();
    }
    if (closeAfterRename) {
      closeAfterRename = false;
      close();
    }
  }

  async function saveToProject(path: string) {
    await chat.saveToProject(path);
    await reload();
  }

  async function moveToChat(path: string) {
    await chat.moveToChat(path);
    await reload();
  }

  async function remove(path: string) {
    deleting = null;
    await chat.deleteDoc(path);
    await reload();
  }

  // ---- Dragging a doc ----

  /** The doc pressed on, until the pointer moves far enough to drag it. */
  let pressed: { doc: DocEntry; from: Group; x: number; y: number } | null = null;
  let drag = $state<{ doc: DocEntry; from: Group; x: number; y: number; over: Target | null } | null>(null);
  /** A drag just ended: the click that follows it opens nothing. */
  let dragged = false;

  const hints: Record<Target, string> = {
    project: "save to project",
    chat: "move to this chat",
    tabs: "open",
    composer: "add to message",
    pin: "pin",
  };

  /** Whether a doc can be dropped on the pinned section: not pinned yet, and not one of this chat's while it works (pinning moves it to the project). */
  const pinnable = (doc: DocEntry, from: Group) => !doc.pinned && !(chat.busy && from === "chat");

  function press(e: PointerEvent, doc: DocEntry, from: Group) {
    if (e.button !== 0 || renaming || deleting) return;
    pressed = { doc, from, x: e.clientX, y: e.clientY };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", release);
    window.addEventListener("pointercancel", cancel);
  }

  function targetAt(x: number, y: number, from: Group): Target | null {
    const at = document.elementFromPoint(x, y);
    if (!at) return null;
    const group = at.closest("[data-doc-group]")?.getAttribute("data-doc-group") as Group | undefined;
    if (group && box?.contains(at)) return group === from ? null : group;
    if (box?.contains(at)) return null;
    if (at.closest("[data-pin-drop]")) return "pin";
    if (at.closest("[data-doc-drop]")) return "composer";
    if (at.closest("[data-doc-tabs]")) return "tabs";
    return null;
  }

  function move(e: PointerEvent) {
    if (!pressed) return;
    if (!drag && Math.hypot(e.clientX - pressed.x, e.clientY - pressed.y) < 4) return;
    const { doc, from } = pressed;
    // The sidebar shows its pinned section to drop on.
    if (pinnable(doc, from)) pinDrop.track(e.clientX, e.clientY);
    let over = targetAt(e.clientX, e.clientY, from);
    if (over === "pin" && !pinnable(doc, from)) over = null;
    drag = { doc, from, x: e.clientX, y: e.clientY, over };
  }

  function stop() {
    pressed = null;
    pinDrop.end();
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", release);
    window.removeEventListener("pointercancel", cancel);
  }

  function cancel() {
    stop();
    drag = null;
  }

  function release() {
    stop();
    const done = drag;
    drag = null;
    if (!done) return;
    dragged = true;
    setTimeout(() => (dragged = false));
    const path = done.doc.path;
    if (done.over === "pin") void pin(done.doc);
    else if (done.over === "project") void saveToProject(path);
    else if (done.over === "chat") void moveToChat(path);
    else if (done.over === "tabs") {
      close();
      void chat.openFile(path);
    } else if (done.over === "composer") {
      close();
      dropFiles([path]);
    }
  }
</script>

{#snippet row(doc: DocEntry, from: Group)}
  {#if renaming === doc.path}
    <div class="row editing">
      <RenameField value={stem(doc.name)} done={(save, text) => finishRename(doc.path, doc.name, save, text)} />
    </div>
  {:else if deleting === doc.path}
    <div class="row editing" role="alertdialog">
      <span class="name question">delete {label(doc)}?</span>
      <span class="actions">
        <button class="danger" onclick={() => remove(doc.path)}>yes</button>
        <button onclick={() => (deleting = null)}>no</button>
      </span>
    </div>
  {:else}
    <div class="row" class:held={drag?.doc.path === doc.path}>
      <button
        class="name"
        role="menuitem"
        title={doc.path}
        onclick={() => show(doc.path)}
        oncontextmenu={(e) => openRowMenu(e, doc, from)}
        onpointerdown={(e) => press(e, doc, from)}
        >{#if doc.pinned}<span class="pinned"><BarIcon name="pin" /></span>{/if}{label(doc)}</button
      >
    </div>
  {/if}
{/snippet}

<span class="picker" bind:this={box}>
  <button class="icon" class:open title="Docs" aria-haspopup="menu" aria-expanded={open} onclick={toggle}>
    <BarIcon name="docs" />
  </button>
  {#if open}
    <div class="menu" role="menu" class:dragging={drag}>
      <div class="group" class:target={drag?.over === "chat"} data-doc-group="chat">
        <div class="heading">
          <span>this chat</span>
          <button class="add" title="New doc in this chat" onclick={() => start("chat")}>+</button>
        </div>
        {#if chat.planTab}
          <div class="row">
            <button class="name" role="menuitem" onclick={() => show(PLAN_TAB)}>plan</button>
          </div>
        {/if}
        {#each lists.chat as doc (doc.path)}
          {@render row(doc, "chat")}
        {/each}
      </div>
      <div class="group" class:target={drag?.over === "project"} data-doc-group="project">
        <div class="heading">
          <span>project</span>
          <button class="add" title="New doc in the project" onclick={() => start("project")}>+</button>
        </div>
        {#each lists.project as doc (doc.path)}
          {@render row(doc, "project")}
        {/each}
      </div>
    </div>
    {#if rowMenu}
      <ContextMenu x={rowMenu.x} y={rowMenu.y} items={rowMenu.items} onclose={() => (rowMenu = null)} />
    {/if}
  {/if}
</span>

<!-- The doc being dragged, under the pointer, and what dropping it does. -->
{#if drag}
  <div class="ghost" style:left="{drag.x + 12}px" style:top="{drag.y + 8}px">
    {label(drag.doc)}{#if drag.over}<span class="hint">· {hints[drag.over]}</span>{/if}
  </div>
{/if}

<style>
  .picker {
    position: relative;
    flex-shrink: 0;
    align-self: stretch;
    display: flex;
    align-items: center;
    /* The bar's gap is 2ch; the tabs beside it sit 3ch apart. */
    margin-right: 1ch;
  }
  .icon {
    display: flex;
  }
  .icon:hover {
    color: var(--fg);
  }
  .icon.open {
    color: var(--bright);
  }
  .menu {
    position: absolute;
    top: calc(100% + var(--gap) * 0.4);
    left: 0;
    z-index: 10;
    display: flex;
    flex-direction: column;
    gap: calc(var(--gap) * 0.6);
    padding: calc(var(--gap) * 0.4) 0;
    min-width: 30ch;
    max-width: 56ch;
    max-height: 60vh;
    overflow-y: auto;
    background: var(--panel);
    border: 1px solid var(--line);
    white-space: nowrap;
    user-select: none;
    -webkit-user-select: none;
  }
  .heading {
    display: flex;
    justify-content: space-between;
    gap: 2ch;
    padding: 0 2ch;
    color: var(--faint);
  }
  .add:hover {
    color: var(--bright);
  }
  /* A pinned doc's mark, before its name. */
  .pinned {
    display: inline-flex;
    vertical-align: middle;
    margin-right: 1ch;
    color: var(--faint);
  }
  /* The group a dragged doc would land in. */
  .group.target {
    background: var(--line);
  }
  .row {
    display: flex;
    align-items: center;
    gap: 2ch;
    padding: 0 2ch;
  }
  .row:hover:not(.editing) {
    background: var(--line);
  }
  .dragging .row:hover {
    background: none;
  }
  .row.held .name {
    color: var(--faint);
  }
  .name {
    flex: 1;
    min-width: 0;
    text-align: left;
    color: var(--fg);
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .row:hover .name {
    color: var(--bright);
  }
  .question {
    color: var(--fg);
  }
  /* Delete's yes and no. */
  .actions {
    flex-shrink: 0;
    display: flex;
    gap: 2ch;
  }
  .actions button {
    color: var(--dim);
  }
  .actions button:hover:not(:disabled) {
    color: var(--fg);
  }
  .actions .danger,
  .actions .danger:hover:not(:disabled) {
    color: var(--bad);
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
    margin-left: 1ch;
    color: var(--dim);
  }
</style>
