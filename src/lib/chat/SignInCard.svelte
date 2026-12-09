<script lang="ts">
  // The chat's agent said it isn't signed in. One button runs its own sign-in
  // in the browser, then the message that failed is sent again.
  import { AGENT_INFO, agentLabel, isAgent } from "../ipc";
  import type { Chat, SignInItem } from "../state/chat.svelte";

  let { item, chat }: { item: SignInItem; chat: Chat } = $props();
  const command = $derived(AGENT_INFO[isAgent(chat.agent) ? chat.agent : "claude-code"].login);
</script>

{#if item.state === "done"}
  <div class="faint">signed in</div>
{:else}
  <div class="card">
    <div class="bright">{agentLabel(chat.agent)} isn't signed in</div>
    {#if item.state === "failed"}
      <div class="bad pre">{item.error}</div>
      <div class="dim">Or run <span class="bright">{command}</span> in a terminal, then send again.</div>
    {/if}
    <div class="actions">
      {#if item.state === "working"}
        <span class="faint">waiting for the browser…</span>
      {:else}
        <button class="primary" onclick={() => chat.signIn(item)}>Sign in</button>
      {/if}
    </div>
  </div>
{/if}

<style>
  /* Same box as an approval card. */
  .card {
    border: 1px solid var(--accent);
    padding: calc(var(--gap) * 0.8) 1.5ch;
    display: flex;
    flex-direction: column;
    gap: calc(var(--gap) * 0.45);
  }
  .bright {
    color: var(--bright);
  }
  .dim {
    color: var(--dim);
  }
  .faint {
    color: var(--faint);
  }
  .bad {
    color: var(--bad);
  }
  .pre {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .actions {
    display: flex;
    gap: 3ch;
    margin-top: 0.4em;
  }
</style>
