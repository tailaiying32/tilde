<script lang="ts" module>
  export type MenuItem = { label: string; run: () => void; danger?: boolean; disabled?: boolean };
</script>

<script lang="ts">
  // A right-click menu, drawn in the app's own look: opens at the pointer,
  // kept inside the window, and closes on a pick, a click away, Escape, a
  // scroll or the window losing focus.
  import { onMount } from "svelte";

  let { x, y, items, onclose }: { x: number; y: number; items: MenuItem[]; onclose: () => void } = $props();

  let box = $state<HTMLElement>();
  let left = $state(0);
  let top = $state(0);

  onMount(() => {
    // Placed at the pointer, then moved in from an edge it would run past.
    const r = box!.getBoundingClientRect();
    left = Math.max(4, Math.min(x, window.innerWidth - r.width - 4));
    top = Math.max(4, Math.min(y, window.innerHeight - r.height - 4));

    const away = (e: Event) => {
      if (!box?.contains(e.target as Node)) onclose();
    };
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        onclose();
      } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const buttons = [...box!.querySelectorAll<HTMLElement>("button")];
        const at = buttons.indexOf(document.activeElement as HTMLElement);
        const by = e.key === "ArrowDown" ? 1 : -1;
        buttons[(at + by + buttons.length) % buttons.length]?.focus();
      }
    };
    window.addEventListener("pointerdown", away, true);
    window.addEventListener("contextmenu", away, true);
    window.addEventListener("keydown", key, true);
    window.addEventListener("scroll", onclose, true);
    window.addEventListener("blur", onclose);
    return () => {
      window.removeEventListener("pointerdown", away, true);
      window.removeEventListener("contextmenu", away, true);
      window.removeEventListener("keydown", key, true);
      window.removeEventListener("scroll", onclose, true);
      window.removeEventListener("blur", onclose);
    };
  });
</script>

<div class="menu" role="menu" bind:this={box} style:left="{left}px" style:top="{top}px">
  {#each items as item (item.label)}
    <button
      role="menuitem"
      class:danger={item.danger}
      disabled={item.disabled}
      onclick={() => {
        onclose();
        item.run();
      }}>{item.label}</button
    >
  {/each}
</div>

<style>
  .menu {
    position: fixed;
    z-index: 100;
    display: flex;
    flex-direction: column;
    padding: calc(var(--gap) * 0.4) 0;
    background: var(--panel);
    border: 1px solid var(--line);
    white-space: nowrap;
    user-select: none;
    -webkit-user-select: none;
  }
  button {
    padding: 0 2ch;
    text-align: left;
    color: var(--fg);
  }
  button:disabled {
    color: var(--faint);
  }
  button:hover:not(:disabled),
  button:focus-visible {
    background: var(--line);
    color: var(--bright);
    outline: none;
  }
  .danger,
  .danger:hover,
  .danger:focus-visible {
    color: var(--bad);
  }
</style>
