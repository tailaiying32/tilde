// Comments on an HTML doc are made on the page as it is drawn, but the agent
// changes the page's source. This finds where commented text sits in the
// source, so each comment goes out with a line number and the element it is
// in. A best effort: text a script writes, or that the source spells some
// other way, has no line, and the comment says so.

import { inOrder, lineAt, quoted, type DocComment, type PageSpot } from "./comments";

/** A line of the source, and whether it is surely the one (not a guess among several). */
export type Found = { line: number; sure: boolean };

/** How the source may spell a character the page shows. */
const ENTITIES: Record<string, string> = {
  "&": "&amp;",
  "<": "&lt;",
  ">": "&gt;",
  '"': "&quot;",
  "'": "&#39;|&#x27;|&apos;",
  "—": "&mdash;",
  "–": "&ndash;",
  "‘": "&lsquo;",
  "’": "&rsquo;",
  "“": "&ldquo;",
  "”": "&rdquo;",
  "…": "&hellip;",
  "©": "&copy;",
  "×": "&times;",
  "→": "&rarr;",
  "←": "&larr;",
};

const escaped = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/** The most of a quote that is looked for: enough to be one place, short enough to match fast. */
const MAX_LOOKED_FOR = 200;

/**
 * Where `text`, as a page shows it, is in the page's source: each run of
 * white space may be any other (the page folds them), and a character may be
 * written as its entity. Start places.
 */
function placesIn(source: string, text: string): number[] {
  const words = text.trim().slice(0, MAX_LOOKED_FOR).split(/\s+/).filter(Boolean);
  if (!words.length) return [];
  const word = (w: string) =>
    [...w].map((ch) => (ENTITIES[ch] ? `(?:${escaped(ch)}|${ENTITIES[ch]})` : escaped(ch))).join("");
  const pattern = new RegExp(words.map(word).join("(?:\\s|&nbsp;)+"), "g");
  const out: number[] = [];
  for (let m = pattern.exec(source); m; m = pattern.exec(source)) {
    out.push(m.index);
    if (!m[0]) pattern.lastIndex++;
  }
  return out;
}

/** An element's name (`button#buy.cta`) as its tag, id and classes. */
function partsOf(element: string): { tag: string; id: string; classes: string[] } {
  const tag = element.match(/^[^#.]*/)?.[0] ?? "";
  const id = element.match(/#([^.]+)/)?.[1] ?? "";
  const classes = element.replace(/^[^.]*/, "").split(".").filter(Boolean);
  return { tag, id, classes };
}

/** The first word of some length at the start (or, with `last`, the end) of text. */
function edgeWord(text: string, last: boolean): string {
  const words = text.split(/\s+/).filter((w) => w.length >= 3);
  return (last ? words[words.length - 1] : words[0]) ?? "";
}

/**
 * Where commented text is in a page's source. The whole of it is looked for
 * first, then its first run between tags (the whole can run over tags the
 * page doesn't show). Found once, that is it; found as many times as the
 * page shows it, the same one in order; otherwise the place that looks most
 * like it (its element's id, class or tag just before, the words around it),
 * and not for sure. With no words to find, the element's own id or class
 * gives a line near it. Null when nothing does.
 */
export function locate(source: string, quote: string, spot: PageSpot | undefined): Found | null {
  const el = partsOf(spot?.element ?? "");
  const texts = [quote, spot?.lead ?? ""].filter((t, i, all) => t.trim() && all.indexOf(t) === i);
  for (const [k, text] of texts.entries()) {
    const places = placesIn(source, text);
    if (!places.length) continue;
    if (places.length === 1) return { line: lineAt(source, places[0]), sure: true };
    if (k === 0 && spot && places.length === spot.of && spot.nth < places.length) {
      return { line: lineAt(source, places[spot.nth]), sure: true };
    }
    const wordBefore = edgeWord(spot?.before ?? "", true);
    const wordAfter = edgeWord(spot?.after ?? "", false);
    const scores = places.map((at) => {
      const before = source.slice(Math.max(0, at - 400), at);
      const after = source.slice(at, at + text.length + 400);
      let score = 0;
      if (el.id && new RegExp(`id\\s*=\\s*["']?${escaped(el.id)}["'\\s>]`).test(before)) score += 4;
      if (el.classes[0] && new RegExp(`[\\s"']${escaped(el.classes[0])}[\\s"']`).test(before)) score += 2;
      if (el.tag && before.slice(-200).toLowerCase().includes(`<${el.tag}`)) score += 1;
      if (wordBefore && before.includes(wordBefore)) score += 2;
      if (wordAfter && after.includes(wordAfter)) score += 2;
      return score;
    });
    const best = Math.max(...scores);
    const ties = scores.filter((s) => s === best).length;
    // Nothing to tell the best ones apart by: the one in the same order as on the page, if it is one of them.
    const nth = spot ? Math.min(spot.nth, places.length - 1) : 0;
    const pick = ties > 1 && scores[nth] === best ? nth : scores.indexOf(best);
    return { line: lineAt(source, places[pick]), sure: ties === 1 && best >= 4 };
  }
  if (el.id) {
    const at = source.search(new RegExp(`id\\s*=\\s*["']?${escaped(el.id)}["'\\s>]`));
    if (at >= 0) return { line: lineAt(source, at), sure: false };
  }
  if (el.classes.length) {
    const named = new RegExp(`class\\s*=\\s*["'][^"']*(?<![\\w-])${escaped(el.classes[0])}(?![\\w-])`, "g");
    const places = [...source.matchAll(named)].map((m) => m.index);
    if (places.length === 1) return { line: lineAt(source, places[0]), sure: false };
  }
  return null;
}

/**
 * One numbered line per comment on a page: the line of the source its text
 * is on (when it can be found), the element it is in, and the text itself.
 */
export function pageCommentList(comments: DocComment[], source: string): string {
  return inOrder(comments)
    .map((c, i) => {
      const about = `on "${quoted(c.quote)}"`;
      let on: string;
      if (c.from < 0) on = `On "${quoted(c.quote)}" (text since removed)`;
      else {
        const element = c.page?.element ? `<${c.page.element}>${c.page.inside ? ` in ${c.page.inside}` : ""}, ` : "";
        const found = locate(source, c.quote, c.page);
        if (found) on = `${found.sure ? "Line" : "Near line"} ${found.line}, ${element}${about}`;
        else on = `${element}${about} (not in the file's text; a script may write it)`;
        on = on[0].toUpperCase() + on.slice(1);
      }
      return `${i + 1}. ${on}: ${c.text.trim()}`;
    })
    .join("\n");
}

/** A page's comments as a block for a message: "Comments on <where>:" and the list. */
export function formatPageComments(comments: DocComment[], source: string, where: string): string {
  return `Comments on ${where}:\n\n${pageCommentList(comments, source)}`;
}
