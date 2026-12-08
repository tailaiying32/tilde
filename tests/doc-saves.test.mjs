// Run with: node --test tests/doc-saves.test.mjs
import assert from "node:assert/strict";
import test from "node:test";
import { createServer } from "vite";

test("reusing untitled.md keeps each tab, edit and move attached to its own file", async (t) => {
  const files = new Map();
  const moves = [];
  const untitled = "/chats/test/untitled.md";
  let release, moving;
  const moveStarted = new Promise((resolve) => { moving = resolve; });
  const slowMove = new Promise((resolve) => { release = resolve; });
  let chat;
  const invoke = async (command, args) => {
    const path = args?.path;
    switch (command) {
      case "create_doc":
        assert.ok(!files.has(untitled));
        files.set(untitled, "# ");
        return untitled;
      case "read_doc":
        assert.ok(files.has(path), `read of missing ${path}`);
        return files.get(path);
      case "write_doc":
        assert.ok(files.has(path), `save to missing ${path}`);
        files.set(path, args.text);
        return;
      case "name_doc": {
        assert.ok(files.has(path));
        if (args.title === "Second") {
          moving();
          await slowMove;
        }
        const to = `/chats/test/${args.title}.md`;
        files.set(to, files.get(path));
        files.delete(path);
        const event = { kind: "doc_saved", from: path, to };
        moves.push(event);
        chat.handle(event);
        return to;
      }
      case "pinned_docs": return [];
      case "list_docs": return { chat: [...files.keys()].map((path) => ({ path })), project: [] };
      default: throw Error(`Unexpected command: ${command}`);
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

  await chat.newDoc();
  await chat.saveDoc(untitled, "# First");
  await chat.nameDoc(untitled);
  const first = chat.activeTab;
  await chat.newDoc();
  chat.handle(moves[0]); // A late echo for the file that used to occupy this path.
  await chat.openFile(untitled); // A link to the new file must not open the first doc.
  assert.equal(chat.activeTab, untitled);
  await chat.saveDoc(untitled, "# Second\n");
  const named = chat.nameDoc(untitled);
  await moveStarted;
  const edited = chat.saveDoc(untitled, "# Second\nStill typing");
  release();
  await Promise.all([named, edited]);
  const second = chat.activeTab;
  assert.deepEqual(chat.docs.map((d) => d.path), [first, "/chats/test/Second.md"]);
  assert.deepEqual([...files], [[first, "# First"], [second, "# Second\nStill typing"]]);
  assert.ok(!chat.items.some((i) => i.type === "error"));

  // Old histories record the moves but not each creation of untitled.md.
  const row = { id: "test", project_path: "/project", mode: "default" };
  const reopened = Chat.fromSaved(row, moves, false);
  await reopened.openFile(first);
  assert.equal(reopened.activeTab, first);
  await reopened.openFile(untitled);
  assert.equal(reopened.activeTab, second);

  files.set(untitled, "New draft without a heading");
  const withDraft = Chat.fromSaved(row, moves, false);
  await new Promise((resolve) => setImmediate(resolve)); // Let the list from disk arrive.
  await withDraft.openFile(untitled);
  assert.equal(withDraft.activeTab, untitled);
});
