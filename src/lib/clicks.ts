// Clicks inside formatted text, shared by the chat and the side panel.

import { homeDir } from "@tauri-apps/api/path";
import { openUrl, revealItemInDir } from "@tauri-apps/plugin-opener";
import { imageLoaded } from "./markdown";
import { localPath, SHOWN_IMAGE, SHOWN_VIDEO } from "./paths";

/**
 * Where a click's links go: the folder relative links start from, how to
 * show a markdown file and an image (a file's path, or a web image's
 * address), and where to say a link failed.
 */
export type LinkTarget = {
  base: () => string;
  openDoc: (path: string) => void;
  openImage: (path: string) => void;
  showError: (text: string) => void;
};

/**
 * Handles "copy" on a code block, and links. Web links open in the default
 * browser, never in this window. A link to a markdown file on disk opens in
 * the side panel, and one to an image in the image view; a link to any other
 * local file shows it in Finder or Explorer, rather than running it. When
 * that fails, the chat says so.
 */
export function contentClick(target: LinkTarget): (e: MouseEvent) => Promise<void> {
  return async (e) => {
    const el = e.target as HTMLElement;

    const copy = el.closest<HTMLElement>("[data-copy]");
    if (copy) {
      const code = copy.closest(".code")?.querySelector("pre")?.textContent ?? "";
      try {
        await navigator.clipboard.writeText(code);
        copy.textContent = "copied";
        setTimeout(() => (copy.textContent = "copy"), 1200);
      } catch {
        copy.textContent = "couldn't copy";
      }
      return;
    }

    // A web image not loaded yet (see markdown.ts): the click opens it in the
    // image view, and its word stays as it is. In the doc editor, which draws
    // its pictures in the text, the click loads it in place instead.
    const image = el.closest<HTMLElement>("[data-image]");
    if (image) {
      const src = image.dataset.image ?? "";
      if (!image.closest(".cm-md-image")) {
        target.openImage(src);
        return;
      }
      imageLoaded(src);
      const img = document.createElement("img");
      img.src = src;
      img.alt = image.dataset.alt ?? "";
      image.replaceWith(img);
      return;
    }

    const link = el.closest("a");
    if (!link) return;
    e.preventDefault();
    // The link as written. `link.href` would read a bare file name as a page
    // of this app, and the browser would open a broken page.
    const href = link.getAttribute("href") ?? "";
    if (/^(https?|mailto|tel):/i.test(href)) {
      void openUrl(href);
      return;
    }
    const path = localPath(href, target.base(), href.startsWith("~") ? await homeDir() : "");
    if (!path) return;
    if (/\.(md|markdown)$/i.test(path)) target.openDoc(path);
    else if (SHOWN_IMAGE.test(path) || SHOWN_VIDEO.test(path)) target.openImage(path);
    else revealItemInDir(path).catch((err) => target.showError(`Couldn't show ${path}: ${err}`));
  };
}
