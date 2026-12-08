// A doc's name in the app is its first heading. The core has the same rule
// (`title_of` in docs.rs), for the docs menu; keep the two in step.

/** What a doc the user starts holds: a heading waiting for its title. */
export const NEW_DOC = "# ";

/**
 * A doc's title: its first line with text, if that is a heading (`# Title`,
 * any level). Null for a doc that starts with anything else.
 */
export function docTitle(text: string): string | null {
  const line = text.split(/\r?\n/).find((l) => l.trim())?.trim();
  const found = line?.match(/^(#{1,6})[ \t]+(.*)$/);
  if (!found) return null;
  // A closing run of #s (`# Title ##`) isn't part of it; `C#` is.
  const title = found[2].trim().replace(/(^|[ \t]+)#+$/, "");
  return title || null;
}

/** A doc the user started whose file hasn't taken a name yet: `untitled.md`, `untitled-2.md`... */
export function isUntitled(path: string): boolean {
  const name = path.split(/[\\/]/).pop() ?? "";
  return /^untitled(-\d+)?\.(md|markdown)$/i.test(name);
}

/** Nothing written yet: no text besides heading marks. */
export function isBlankDoc(text: string): boolean {
  return /^[#\s]*$/.test(text);
}
