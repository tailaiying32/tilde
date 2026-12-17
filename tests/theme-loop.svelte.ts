// The theme effect and the menu bar's bridge as App.svelte sets them up, for theme-loop.test.mjs.
import { flushSync } from "svelte";
import { mountMenubarBridge } from "../src/lib/menubar.svelte";
import type { AppState } from "../src/lib/state/app.svelte";
import { applyTheme, themes } from "../src/lib/themes";

export const ids = themes.map((t) => t.id);

export function start(app: AppState) {
  let theme = $state(ids[0]);
  let runs = 0;
  const stop = $effect.root(() => {
    $effect(() => {
      runs++;
      applyTheme(theme);
    });
    $effect(() => mountMenubarBridge(app));
  });
  flushSync();
  return {
    stop,
    runs: () => runs,
    pick(id: string) {
      theme = id;
      flushSync();
    },
  };
}
