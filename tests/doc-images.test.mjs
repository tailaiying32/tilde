import assert from "node:assert/strict";
import test from "node:test";
import { createServer } from "vite";

test("clipboard images stay with the doc through undo, moves, retries and a quick tab switch", async (t) => {
  const writes = [];
  let fail = false;
  globalThis.window = {
    __TAURI_INTERNALS__: {
      invoke: async (cmd, args) => {
        assert.equal(cmd, "save_doc_image");
        if (fail) throw Error("disk full");
        writes.push(args);
      },
    },
  };
  globalThis.FileReader = class {
    async readAsDataURL(blob) {
      this.result = `data:${blob.type};base64,${Buffer.from(await blob.arrayBuffer()).toString("base64")}`;
      this.onload();
    }
  };
  const vite = await createServer({ server: { middlewareMode: true, hmr: false, ws: false, watch: null } });
  t.after(() => vite.close());
  const { clipboardImages, stageImages, stagedImage, saveStagedImages, releaseDocImages } =
    await vite.ssrLoadModule("/src/lib/chat/docImages.ts");
  const png = new File(["screenshot"], "image.png", { type: "image/png" });
  const jpg = new File(["photo"], "photo.jpg", { type: "image/jpeg" });
  const clipboard = (text, files, items = []) => ({ getData: () => text, files, items });
  assert.deepEqual(clipboardImages(clipboard("", [png, jpg])), [png, jpg]);
  assert.deepEqual(clipboardImages(clipboard("", [], [{ kind: "file", getAsFile: () => png }])), [png]);
  assert.deepEqual(clipboardImages(clipboard("copied cells", [png])), []);
  assert.deepEqual(clipboardImages(clipboard("https://example.com", [])), []);
  const doc = { path: "/chat/untitled.md", text: "" };
  const [first, second] = stageImages(doc, [png, jpg]);
  const src = first.match(/\((.+)\)/)[1];
  assert.equal(stagedImage(doc, src), png);
  assert.match(second, /assets\/paste-[\w-]+\.jpg\)/);
  await saveStagedImages(doc, "undone");
  assert.equal(writes.length, 0);
  fail = true;
  await assert.rejects(saveStagedImages(doc, first), /disk full/);
  fail = false;
  await saveStagedImages(doc, first);
  assert.deepEqual(writes, [{ path: doc.path, src, data: Buffer.from("screenshot").toString("base64") }]);
  doc.path = "/chat/renamed.md";
  await saveStagedImages(doc, first);
  assert.equal(writes.length, 1, "same folder, no duplicate write");
  await saveStagedImages(doc, "");
  doc.path = "/project/renamed.md";
  // The text moved without these links; redo, then leave before autosave.
  doc.text = first + "\n" + second;
  releaseDocImages(doc);
  await saveStagedImages(doc, doc.text);
  assert.deepEqual(writes.map(w => w.path), ["/chat/untitled.md", doc.path, doc.path]);
  assert.equal(stagedImage(doc, src), undefined);
});
