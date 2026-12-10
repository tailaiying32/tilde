<script lang="ts">
  // The comments waiting to go, docked above what sends them (a doc's or
  // plan's foot, or the message box): one line with their count ("2
  // comments ▸") that unfolds every comment under it. Part of the page, not a
  // popup, so nothing is covered. A comment's quote jumps to its text; the
  // comment itself is edited in place; × removes it. Folded or open is kept
  // across tabs, chats and restarts.
  import { loadPrefs, savePrefs } from "../themes";

  import { commentBox } from "./commentBox";

  type Entry = { id: string; where?: string; quote: string; text: string; gone?: boolean };
  let {
    items,
    onjump,
    onedit,
    ondrop,
  }: {
    items: Entry[];
    onjump: (id: string) => void;
    onedit: (id: string, text: string) => void;
    ondrop: (id: string) => void;
  } = $props();

  let open = $state(loadPrefs().commentListOpen);

  function toggle() {
    open = !open;
    savePrefs({ commentListOpen: open });
  }

  /** The comment being edited. */
  let editing = $state("");

  /** The comment's box, as in its window on the text: Enter or clicking away saves, Escape gives up, and an emptied one goes. */
  function editor(node: HTMLElement, c: Entry) {
    const { id, text } = c;
    const parts = commentBox(
      node,
      text,
      (typed) => {
        if (editing === id) editing = "";
        const next = typed?.trim();
        if (next === undefined || next === text) return;
        if (next) onedit(id, next);
        else ondrop(id);
      },
      () => {},
    );
    node.append(parts.box);
    parts.mount();
    parts.focus();
    return { destroy: parts.destroy };
  }

  const count = $derived(items.length === 1 ? "1 comment" : `${items.length} comments`);
</script>

<div class="dock">
  <button class="fold" onclick={toggle}>
    {count} <span class="arrow">{open ? "▾" : "▸"}</span>
  </button>
  {#if open}
    <div class="comment-list">
      {#each items as c (c.id)}
        <div class="comment-row">
          <button class="jump quote" disabled={c.gone} onclick={() => onjump(c.id)}>
            {#if c.where}<span class="where">{c.where}</span>{/if}
            <span class="quoted">“{c.quote.replace(/\s+/g, " ").trim()}”</span>
          </button>
          <div class="said-row">
            {#if editing === c.id}
              <div class="said" use:editor={c}></div>
            {:else}
              <button class="jump said" onclick={() => (editing = c.id)}>{c.text}</button>
            {/if}
            <button class="drop" title="Remove" onclick={() => ondrop(c.id)}>×</button>
          </div>
        </div>
      {/each}
    </div>
  {/if}
</div>

<style>
  .dock {
    /* Set apart from what is under it by space, not a rule. */
    margin-bottom: calc(var(--gap) * 1.5);
  }
  .fold {
    color: var(--dim);
  }
  .fold:hover {
    color: var(--fg);
  }
  .fold .arrow {
    color: var(--faint);
  }
  .comment-list {
    margin-top: var(--foot-gap);
    max-height: 30vh;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: calc(var(--gap) * 0.6);
  }
  .comment-row {
    display: flex;
    flex-direction: column;
  }
  .jump {
    min-width: 0;
    text-align: left;
  }
  .quote {
    display: flex;
    align-items: baseline;
    gap: 1.5ch;
    color: var(--faint);
    min-width: 0;
  }
  .where {
    flex-shrink: 0;
    color: var(--dim);
  }
  .quoted {
    min-width: 0;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .quote:disabled {
    text-decoration: line-through;
  }
  /* The comment, with its × on its first line. */
  .said-row {
    display: flex;
    gap: 1ch;
    align-items: flex-start;
  }
  .said {
    flex: 1;
    color: var(--fg);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  button.said {
    cursor: text;
  }
  .said :global(.cm-comment-box) {
    /* The box cuts itself to its text's width, for the windows it was made for. */
    width: auto !important;
    outline: 0;
    color: var(--bright);
    caret-color: var(--accent);
  }
  .said :global(.cm-comment-box[data-empty="1"]::before) {
    content: attr(data-placeholder);
    color: var(--faint);
    pointer-events: none;
  }
  button.said:hover,
  .drop:hover {
    color: var(--bright);
  }
  .drop {
    flex-shrink: 0;
    color: var(--faint);
  }
</style>
