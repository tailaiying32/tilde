// Run with: node --test tests/doc-handoff.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { createServer } from "vite";

test("an agent that takes over a chat is told which doc is on show", async (t) => {
  const doc = "/home/projects/-other/docs/essay.md";
  const sent = [];
  let chat;
  const invoke = async (command, args) => {
    switch (command) {
      case "read_doc": return "# Essay";
      case "send_message":
        sent.push(args);
        if (chat.ranOn !== args.agent) chat.handle({ kind: "agent_switched", from: chat.ranOn, to: args.agent, model: null });
        chat.handle({ kind: "turn_ended", ok: true, duration_ms: 1 });
        chat.handle({ kind: "status", state: "idle" });
        return;
      default: return [];
    }
  };
  globalThis.window = Object.assign(new EventTarget(), {
    matchMedia: () => ({ matches: false }),
    __TAURI_INTERNALS__: { invoke },
  });
  const vite = await createServer({ server: { middlewareMode: true, hmr: false, watch: null } });
  t.after(() => vite.close());
  const { Chat } = await vite.ssrLoadModule("/src/lib/state/chat.svelte.ts");
  chat = new Chat("test");
  chat.projectPath = "/project";
  await chat.openFile(doc);

  const told = () => sent.at(-1).appNotes.filter((n) => n.includes(doc)).length;
  await chat.send("one");
  assert.equal(told(), 1);
  await chat.send("two");
  assert.equal(told(), 0); // The same agent isn't told twice.

  chat.agent = "antigravity";
  await chat.send("three");
  assert.equal(sent.at(-1).agent, "antigravity");
  assert.equal(told(), 1);
  await chat.send("four");
  assert.equal(told(), 0);
  assert.ok(sent.every((args) => args.shownDoc === doc));

  // A command takes no note, so the next message says it.
  chat.agent = "claude-code";
  await chat.send("/compact");
  assert.equal(told(), 0);
  await chat.send("five");
  assert.equal(told(), 1);

  chat.panelOpen = false;
  await chat.send("six");
  assert.equal(sent.at(-1).shownDoc, null);
  assert.ok(!chat.items.some((i) => i.type === "error"));
});
