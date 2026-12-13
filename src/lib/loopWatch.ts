// Finds what a runaway effect is doing. Svelte gives up on an effect that
// keeps setting itself off ("effect_update_depth_exceeded"), and in the built
// app that error names no code. Once it starts it comes back on nearly every
// update until the app is restarted, so: the first time, the log gets what is
// on screen; the next few times, which parts of the page changed most while
// the loop ran (a loop usually redraws its own corner over and over).
//
// Only the page's structure is noted (tags, classes, buttons' titles), never
// its text: the log can be copied into a bug report.

import { logUi } from "./ipc";

const LOOP = "effect_update_depth_exceeded";
/** How many loops get a "what changed" line; the watching stops after. */
const REPORTS = 5;
/** Loops that changed nothing on the page before the watching gives up. */
const QUIET = 20;

/** An element as "tag#id.class.class", without the classes Svelte adds. */
function name(el: Element): string {
  const classes = [...el.classList].filter((c) => !c.startsWith("svelte-")).slice(0, 4);
  return el.tagName.toLowerCase() + (el.id ? `#${el.id}` : "") + classes.map((c) => `.${c}`).join("");
}

/** An element under its nearest parents, innermost first: "span.title < header.bar < div.right". */
function place(node: Node | null): string {
  let el = node instanceof Element ? node : (node?.parentElement ?? null);
  const parts: string[] = [];
  for (; el && el !== document.body && parts.length < 4; el = el.parentElement) parts.push(name(el));
  return parts.join(" < ") || "body";
}

/** Each kind of element on the page once, in page order: enough to tell which views and menus are up. */
function outline(): string {
  const seen = new Set<string>();
  const walk = (el: Element, depth: number) => {
    for (const child of el.children) {
      const tag = child.tagName.toLowerCase();
      if (tag === "svg" || tag === "script" || tag === "style") continue;
      // CodeMirror and xterm draw a great many lines; their own insides say nothing here.
      const deep = !child.classList.contains("cm-editor") && !child.classList.contains("xterm");
      if (child.classList.length || child.id || !["div", "span"].includes(tag)) seen.add(name(child));
      if (deep && depth < 9) walk(child, depth + 1);
    }
  };
  walk(document.body, 0);
  return [...seen].join(" ");
}

/** The titles of what is switched on (the panel's view, a held button). */
function switchedOn(): string {
  const titles = [...document.querySelectorAll<HTMLElement>(".on[title], [aria-pressed='true'][title]")].map((el) => el.title);
  return [...new Set(titles)].slice(0, 12).join(", ");
}

/** Starts watching this window for effect loops. `label` is the window's name in the log. */
export function watchLoops(label: string): void {
  let seen = 0;
  let reports = 0;
  let quiet = 0;
  let observer: MutationObserver | null = null;

  /** What changed on the page since the last pause: the loop's own redraws, mostly. */
  function changes(): string {
    const records = observer?.takeRecords() ?? [];
    if (!records.length) return "";
    const counts = new Map<string, number>();
    for (const r of records) {
      const what = r.type === "attributes" ? `@${r.attributeName}` : r.type === "characterData" ? "text" : "children";
      const key = `${place(r.target)} ${what}`;
      counts.set(key, (counts.get(key) ?? 0) + 1);
    }
    const top = [...counts].sort((a, b) => b[1] - a[1]).slice(0, 6);
    return `${records.length} changes: ` + top.map(([key, n]) => `${n}x ${key}`).join("; ");
  }

  function stop() {
    observer?.disconnect();
    observer = null;
  }

  function onLoop() {
    seen++;
    if (seen === 1) {
      logUi(
        "error",
        `loop watch (${label}): first effect loop. focus: ${place(document.activeElement)} | on: ${switchedOn()} | page: ${outline()}`,
      );
      // Records are thrown away at every pause, so what is left when the
      // next loop is caught is what changed during it.
      observer = new MutationObserver(() => {});
      observer.observe(document.documentElement, { subtree: true, childList: true, attributes: true, characterData: true });
      return;
    }
    if (!observer) return;
    const changed = changes();
    if (!changed) {
      if (++quiet === QUIET) {
        logUi("error", `loop watch (${label}): ${QUIET} loops changed nothing on the page. focus: ${place(document.activeElement)}`);
        stop();
      }
      return;
    }
    logUi("error", `loop watch (${label}): loop ${seen}, focus: ${place(document.activeElement)} | ${changed}`);
    if (++reports === REPORTS) stop();
  }

  const isLoop = (text: unknown) => typeof text === "string" && text.includes(LOOP);
  addEventListener("error", (e) => {
    if (isLoop(e.message) || isLoop(e.error?.message)) onLoop();
  });
  addEventListener("unhandledrejection", (e) => {
    if (isLoop(e.reason?.message) || isLoop(e.reason?.stack)) onLoop();
  });
}
