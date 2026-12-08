<script lang="ts">
  // A look into a chat that needs the user, without opening it: opens under
  // the pointer on its sidebar row with what the agent last said and, when it asked
  // something, the same card the chat shows. Mouse only, like that card.
  import { onDestroy } from "svelte";
  import type { AppState } from "./state/app.svelte";
  import { PLAN_TAB, type Chat } from "./state/chat.svelte";
  import type { SessionRow } from "./ipc";
  import ApprovalCard from "./chat/ApprovalCard.svelte";
  import Markdown from "./chat/Markdown.svelte";
  import { contentClick } from "./clicks";

  let {
    app,
    session,
    projectName,
    top,
    left,
    onenter,
    onleave,
    onclose,
  }: {
    app: AppState;
    session: SessionRow;
    /** Given for a row in the inbox: the card is then headed by the chat's full title and its project, which the row cuts short. */
    projectName?: string;
    /** Where its top left corner goes, in window pixels. */
    top: number;
    left: number;
    onenter: () => void;
    onleave: () => void;
    onclose: () => void;
  } = $props();

  // The chat may not have been opened since the app started; then it is read now.
  let chat = $state.raw<Chat | null>(null);
  let failed = $state(false);
  /** The question last shown, to tell when the next one takes its place. */
  let shownAsk: string | null = null;
  $effect(() => {
    const id = session.id;
    chat = null;
    failed = false;
    shownAsk = null;
    let stale = false;
    void app.peek(id).then((found) => {
      if (stale) return;
      chat = found;
      failed = !found;
    });
    return () => (stale = true);
  });

  const ask = $derived(chat?.openAsk ?? null);
  const isPlan = $derived(ask?.approval === "plan");
  const said = $derived(chat?.lastSaid ?? "");
  const finished = $derived(!ask && app.dot(session.id) === "unseen");
  /** Nothing to show yet (still being read) or at all: no empty box. */
  const blank = $derived(!failed && (!chat || (!said && !ask && !finished)));

  // A question that replaces the one just answered appears under the pointer:
  // its buttons wait a moment, so a double click can't answer both.
  let guarded = $state(false);
  let guardTimer = 0;
  $effect(() => {
    const id = ask?.requestId ?? null;
    if (!id) return;
    if (shownAsk && shownAsk !== id) {
      guarded = true;
      clearTimeout(guardTimer);
      guardTimer = window.setTimeout(() => (guarded = false), 400);
    }
    shownAsk = id;
  });
  onDestroy(() => clearTimeout(guardTimer));

  // Moved up when it would run off the bottom of the window.
  let el = $state<HTMLElement>();
  let height = $state(0);
  $effect(() => {
    if (!el) return;
    const watch = new ResizeObserver(() => (height = el?.offsetHeight ?? 0));
    watch.observe(el);
    return () => watch.disconnect();
  });
  let windowHeight = $state(window.innerHeight);
  const y = $derived(Math.max(8, Math.min(top, windowHeight - height - 8)));

  function openInChat(then: (c: Chat) => void) {
    // Closing clears what `session` reads from, so the id is taken first.
    const c = chat;
    const id = c?.sessionId ?? session.id;
    if (c) then(c);
    onclose();
    void app.open(id);
  }

  function openPlan() {
    // The plan shows as the chat opens, even if its side panel was shut.
    openInChat((c) => c.openPanel(PLAN_TAB));
  }

  const onClick = contentClick({
    base: () => chat?.root ?? "",
    openDoc: (path) => openInChat((c) => void c.openFile(path)),
    openImage: (path) => openInChat((c) => c.openImage({ path })),
    showError: (text) => app.current.showError(text),
  });

  function markRead() {
    app.markRead(session.id);
    onclose();
  }

  /** A press on the card leaves the typing cursor where it was, except in its own text box or scrollable text. */
  function keepFocus(e: MouseEvent) {
    const target = e.target;
    if (target instanceof HTMLInputElement) return;
    if (target instanceof Element && target.closest(".said")) return;
    if (target instanceof HTMLElement && e.offsetX >= target.clientWidth) return;
    e.preventDefault();
  }
</script>

<svelte:window onresize={() => (windowHeight = window.innerHeight)} />

<!-- In a folder the row under the pointer names the chat; only an inbox row's card is headed. -->
<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div
  class="peek"
  class:blank
  bind:this={el}
  style:top="{y}px"
  style:left="{left}px"
  style:max-width="calc(100vw - {left + 8}px)"
  onpointerenter={onenter}
  onpointerleave={onleave}
  onmousedown={keepFocus}
  onclick={onClick}
>
  {#if projectName !== undefined}
    <div class="head"><span class="bright">{session.title || "untitled"}</span> · {projectName}</div>
  {/if}
  {#if failed}
    <div class="faint">couldn't read this chat</div>
  {:else if chat}
    {#if said}
      {#key session.id}
        <div class="said" class:long={!ask || isPlan}><Markdown text={said} /></div>
      {/key}
    {/if}
    {#if ask && isPlan}
      <!-- A plan is too long to judge here: it opens with its chat. -->
      <div class="actions"><button class="primary" onclick={openPlan}>Open plan</button></div>
    {:else if ask}
      {#key ask.requestId}
        <div class="ask" class:guarded><ApprovalCard item={ask} {chat} bare onanswer={onclose} /></div>
      {/key}
    {:else if finished}
      <div class="actions"><button class="primary" onclick={markRead}>Mark read</button></div>
    {/if}
  {/if}
</div>

<style>
  .peek {
    position: fixed;
    z-index: 50;
    width: 56ch;
    max-height: 70vh;
    overflow: hidden;
    display: flex;
    flex-direction: column;
    gap: 0.6em;
    padding: 0.8em 1.25em;
    /* The app's menus: a tinted panel with a hairline, nothing more. */
    background: var(--panel);
    border: 1px solid var(--line);
  }
  .head {
    flex-shrink: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--dim);
  }
  .bright {
    color: var(--bright);
  }
  .peek.blank {
    display: none;
  }
  .faint {
    color: var(--faint);
  }
  /* What the agent said: scrolls inside the card when long, capped before a question so its buttons stay in view. */
  .said {
    flex-shrink: 0;
    max-height: min(10lh, 35vh);
    overflow-y: auto;
    overflow-x: hidden;
    margin-right: -1.25em;
    padding-right: 1.25em;
    color: var(--dim);
  }
  .said.long {
    flex: 0 1 auto;
    min-height: 0;
    max-height: none;
    color: var(--fg);
  }
  .ask {
    flex: 0 1 auto;
    min-height: 0;
    overflow-y: auto;
    overflow-x: hidden;
    margin-right: -1.25em;
    padding-right: 1.25em;
  }
  .ask.guarded {
    pointer-events: none;
  }
  .actions {
    flex-shrink: 0;
    display: flex;
    gap: 0 3ch;
  }
</style>
