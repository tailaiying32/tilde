// Run with: node --test tests/theme-loop.test.mjs
import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { build } from "vite";

test("a theme change runs the theme effect once and reaches the menu bar", async (t) => {
  const synced = [];
  const invoke = async (command, args) => {
    if (command === "menubar_sync") synced.push(args);
    return 0;
  };
  globalThis.window = Object.assign(new EventTarget(), {
    matchMedia: () => ({ matches: false }),
    __TAURI_INTERNALS__: { invoke, transformCallback: () => 0 },
    __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
  });
  globalThis.document = { documentElement: { style: { setProperty() {} } } };

  // Built, not loaded through Vite's server: that compiles for the server, where effects never run.
  const outDir = await mkdtemp(join(tmpdir(), "tilde-theme-loop-"));
  t.after(() => rm(outDir, { recursive: true, force: true }));
  const entry = fileURLToPath(new URL("./theme-loop.svelte.ts", import.meta.url));
  await build({
    logLevel: "error",
    build: { outDir, minify: false, lib: { entry, formats: ["es"], fileName: "app" }, rollupOptions: { output: { codeSplitting: false } } },
  });
  const { ids, start } = await import(pathToFileURL(join(outDir, "app.js")));

  const app = {
    loaded: true,
    waiting: [],
    projects: [],
    needsAt: {},
    menubarPopups: true,
    menubarPopupsInFront: false,
    current: { sessionId: "c", projectPath: "/w", openAsk: null },
    dot: () => "idle",
  };
  const ui = start(app);
  t.after(() => ui.stop());
  assert.equal(ui.runs(), 1);
  const before = synced.length;
  for (const id of ids.slice(1, 4)) ui.pick(id); // Throws effect_update_depth_exceeded if it loops.
  assert.equal(ui.runs(), 4);
  assert.equal(synced.length, before + 3);
});
