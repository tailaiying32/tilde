import { saveDocImage } from "../ipc";
import { toBase64 } from "./images";
import { folderOf } from "../paths";

const extensions: Record<string, string> = {
  "image/png": "png", "image/jpeg": "jpg", "image/gif": "gif", "image/webp": "webp", "image/svg+xml": "svg",
};

/** Some webviews expose only files, others only items. Rich text (e.g. spreadsheet cells)
 *  can carry an image too: keep its normal text paste. Finder may include the file names. */
export function clipboardImages(data: DataTransfer): File[] {
  const files = Array.from(data.files);
  if (!files.length) {
    for (const item of data.items) {
      const file = item.kind === "file" && item.getAsFile();
      if (file) files.push(file);
    }
  }
  const text = data.getData("text/plain");
  if (text && text.trim() !== files.map(f => f.name).join("\n")) return [];
  return files.filter(f => f.type.startsWith("image/"));
}

// Keep the bytes with the tab, including while its first heading renames it.
// The editor can show the originals immediately; autosave writes them before their links.
type Doc = { path: string };
type Paste = { file: File; savedIn?: string; released?: boolean };
const staged = new WeakMap<Doc, Map<string, Paste>>();
const MAX_IMAGE = 45 * 1024 * 1024; // read_shown_image's limit

export function stageImages(doc: Doc, files: File[]): string[] {
  const additions = files.map(file => {
    const ext = extensions[file.type];
    if (!ext) throw new Error(`Can't paste an image of type ${file.type}.`);
    if (file.size > MAX_IMAGE) throw new Error("That image is too large (over 45 MB).");
    const src = `assets/paste-${crypto.randomUUID()}.${ext}`;
    return { file, src };
  });
  let pending = staged.get(doc);
  if (!pending) staged.set(doc, pending = new Map());
  for (const { file, src } of additions) pending.set(src, { file });
  return additions.map(({ src }) => `![Image](${src})`);
}

export const stagedImage = (doc: Doc, src: string) => staged.get(doc)?.get(src)?.file;

/** An undone paste may be redone later; don't write its bytes until the text uses it. */
export async function saveStagedImages(doc: Doc, text: string) {
  const pending = staged.get(doc);
  if (!pending) return;
  const folder = folderOf(doc.path);
  for (const [src, paste] of pending) {
    if (paste.savedIn === folder || !text.includes(src)) continue;
    await saveDocImage(doc.path, src, await toBase64(paste.file));
    paste.savedIn = folder;
    if (paste.released) pending.delete(src);
  }
}

/** Undo history lives as long as the editor. Keep originals until then so undo → move →
 *  redo still works. A last edit may still be queued for autosave when the editor closes. */
export function releaseDocImages(doc: Doc & { text: string }) {
  const pending = staged.get(doc);
  if (!pending) return;
  for (const [src, paste] of pending) {
    if (paste.savedIn === folderOf(doc.path) || !doc.text.includes(src)) pending.delete(src);
    else paste.released = true;
  }
}
