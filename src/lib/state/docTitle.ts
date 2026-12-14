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

/**
 * A page's title: what its `<title>` holds, if it has one with text. The
 * core has the same rule (`page_title` in docs.rs); keep the two in step.
 */
export function pageTitle(text: string): string | null {
  const found = text.match(/<title(?=[>\s])[^>]*>([\s\S]*?)<\/title/i);
  if (!found) return null;
  const title = found[1]
    .trim()
    .replace(/\s+/g, " ")
    .replace(/&lt;/g, "<")
    .replace(/&gt;/g, ">")
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&amp;/g, "&");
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

/** `text` with its title set to `title`: the first heading's text replaced, at its level, or a heading put on top when it starts with anything else. */
export function withTitle(text: string, title: string): string {
  const lines = text.split("\n");
  const at = lines.findIndex((l) => l.trim());
  const found = at < 0 ? null : lines[at].match(/^(\s*#{1,6})[ \t]+/);
  if (!found) return `# ${title}\n\n${text.replace(/^\s*\n/, "")}`;
  lines[at] = `${found[1]} ${title}`;
  return lines.join("\n");
}

/**
 * A title as a file name, without its ending: lower case words joined by
 * dashes, at most 60 bytes. The core names an untitled doc the same way
 * (`file_stem_for` in docs.rs); keep the two in step.
 */
export function fileStemFor(title: string): string {
  const bytes = (s: string) => new TextEncoder().encode(s).length;
  let stem = "";
  for (const part of title.split(/[^\p{L}\p{N}]+/u)) {
    if (!part) continue;
    const word = part.toLowerCase();
    if (bytes(stem) + bytes(word) + 1 > 60) break;
    stem = stem ? `${stem}-${word}` : word;
  }
  return stem;
}
