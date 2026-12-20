// Run with: node --test tests/terminal-catch-up.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { createServer } from "vite";

test("a chat in memory takes in what Tilde in a terminal added to it", async (t) => {
  const row = {
    id: "c1",
    project_path: "/project",
    title: "First",
    mode: "default",
    model: "default",
    effort: "default",
    agent_session_id: null,
    last_used_at: 1,
    work_path: null,
    branch: null,
    wt_status: null,
    prs: [],
    trashed_at: null,
    agent: "claude-code",
    former_paths: [],
    pinned_at: null,
  };
  const said = (text) => ({ kind: "user_message", text });
  const replied = (id, text) => ({ kind: "assistant_block", message_id: id, block: { type: "text", text }, parent_tool_id: null });
  const ended = { kind: "turn_ended", ok: true, duration_ms: 1 };
  // What the terminal does between two looks at the window.
  let added = [];
  const asked = [];
  const invoke = async (command, args) => {
    switch (command) {
      case "sidebar": return [{ id: "p1", path: "/project", sessions: [row] }];
      case "load_session":
        return { session: row, events: [said("one"), replied("a1", "First answer."), ended], live: false, chat_folder: "/chats/c1", stamp: 10 };
      case "chats_added":
        asked.push(args.seen);
        return added;
      case "list_docs": return { chat: [], project: [] };
      default: return [];
    }
  };
  globalThis.window = Object.assign(new EventTarget(), {
    matchMedia: () => ({ matches: false }),
    __TAURI_INTERNALS__: { invoke },
  });
  const vite = await createServer({ server: { middlewareMode: true, hmr: false, watch: null } });
  t.after(() => vite.close());
  const { AppState } = await vite.ssrLoadModule("/src/lib/state/app.svelte.ts");
  const app = new AppState();
  await app.refresh();
  await app.open("c1");
  const texts = () => app.current.items.filter((i) => i.type === "user" || i.type === "text").map((i) => i.text);
  assert.deepEqual(texts(), ["one", "First answer."]);
  app.current.draft = "half typed";

  // Nothing new: the chat is asked about with the stamp it was read at, and stays as it is.
  await app.cameBack();
  assert.deepEqual(asked.at(-1), { c1: 10 });
  assert.deepEqual(texts(), ["one", "First answer."]);

  // A turn in the terminal, with a new model picked there.
  row.model = "opus";
  added = [{ session_id: "c1", events: [said("two"), replied("a2", "Second answer."), ended], stamp: 20 }];
  await app.cameBack();
  assert.deepEqual(texts(), ["one", "First answer.", "two", "Second answer."]);
  assert.equal(app.current.modelChoice, "opus");
  assert.equal(app.current.busy, false);
  // What was typed here is still in the box.
  assert.equal(app.current.draft, "half typed");

  // The next look asks from where the last one ended; only the stamp moving changes nothing.
  added = [{ session_id: "c1", events: [], stamp: 25 }];
  await app.cameBack();
  assert.deepEqual(asked.at(-1), { c1: 20 });
  assert.equal(app.current.items.length, 4);
  added = [];
  await app.cameBack();
  assert.deepEqual(asked.at(-1), { c1: 25 });

  // Two looks at once share one question.
  const before = asked.length;
  await Promise.all([app.cameBack(), app.cameBack()]);
  assert.equal(asked.length, before + 1);
});
