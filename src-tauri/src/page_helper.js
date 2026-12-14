// The frame's side of an HTML doc shown in the side panel (pages.rs puts this
// in as each page's first script; HtmlDoc.svelte is the other side). The page
// is a stranger to the app, so all the two share is messages: this side tells
// what is selected, which keys and links were pressed and where its find
// matches and comment marks are, and is told what to mark and find. Nothing
// here changes the page's own elements: marks are drawn with the browser's
// highlights.
(() => {
  "use strict";
  // Only the page the panel shows: not one opened in a browser, nor a frame
  // inside a page.
  if (window === window.top || window.parent !== window.top) return;
  const host = window.parent;
  // The app's own hooks, where the web view hands them to frames (Windows).
  // They are refused from here anyway (see pages.rs).
  for (const name of ["__TAURI_INTERNALS__", "__TAURI_INVOKE__", "isTauri"]) {
    try {
      delete window[name];
    } catch (_) {}
  }

  const send = (type, data) => {
    try {
      host.postMessage(Object.assign({ tilde: "page", type }, data), "*");
    } catch (_) {}
  };
  const MAC = /Mac/.test(navigator.userAgent);
  const canMark = typeof CSS !== "undefined" && "highlights" in CSS && typeof Highlight === "function";

  // ---- The page's text ----

  // Text that is never on show as itself.
  const NOT_TEXT = "script, style, noscript, template, title, textarea, select, option";

  /**
   * The page's text as one string, with where each piece of it is. Comments
   * count every piece, on show or not, so a place in the text stays the same
   * when a menu opens; find only counts what can be seen.
   */
  function gather(seen) {
    const nodes = [];
    const starts = [];
    const index = new Map();
    let text = "";
    if (!document.body) return { nodes, starts, index, text };
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    for (let n = walker.nextNode(); n; n = walker.nextNode()) {
      const value = n.nodeValue;
      const el = n.parentElement;
      if (!value || !el || el.closest(NOT_TEXT)) continue;
      if (seen) {
        const fold = el.closest("details:not([open])");
        if (fold && !el.closest("summary")) continue;
        if (el.checkVisibility && !el.checkVisibility()) continue;
      }
      index.set(n, nodes.length);
      nodes.push(n);
      starts.push(text.length);
      text += value;
    }
    return { nodes, starts, index, text };
  }

  /** The text node and offset at a place in gathered text. */
  function at(got, pos) {
    let lo = 0;
    let hi = got.starts.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (got.starts[mid] <= pos) lo = mid;
      else hi = mid - 1;
    }
    return [got.nodes[lo], pos - got.starts[lo]];
  }

  /** A range over places `from` to `to` of gathered text. */
  function rangeOver(got, from, to) {
    if (!got.nodes.length || to <= from || to > got.text.length) return null;
    const range = document.createRange();
    try {
      const [a, ao] = at(got, from);
      // The end is inside the last letter's piece.
      const [b, bo] = at(got, to - 1);
      range.setStart(a, ao);
      range.setEnd(b, bo + 1);
    } catch (_) {
      return null;
    }
    return range;
  }

  /** The place in gathered text of a point in the page. */
  function placeOf(got, node, offset) {
    const k = node.nodeType === 3 ? got.index.get(node) : undefined;
    if (k !== undefined) return got.starts[k] + offset;
    // Not in a gathered piece: the first piece at or after the point.
    const point = document.createRange();
    try {
      point.setStart(node, offset);
    } catch (_) {
      return got.text.length;
    }
    point.collapse(true);
    let lo = 0;
    let hi = got.nodes.length;
    while (lo < hi) {
      const mid = (lo + hi) >> 1;
      if (point.comparePoint(got.nodes[mid], 0) >= 0) hi = mid;
      else lo = mid + 1;
    }
    return lo < got.nodes.length ? got.starts[lo] : got.text.length;
  }

  /** Where `what` is in `text`, start places, none overlapping. */
  function placesOf(text, what) {
    const out = [];
    if (!what) return out;
    for (let i = text.indexOf(what); i >= 0; i = text.indexOf(what, i + what.length)) out.push(i);
    return out;
  }

  // ---- Where a range is on screen ----

  const box = (r) => ({ top: r.top, bottom: r.bottom, left: r.left, right: r.right });

  /** The first and last screen lines of a range, each as one box. Null when it draws nothing. */
  function linesOf(range) {
    const rects = range ? [...range.getClientRects()].filter((r) => r.width > 0 && r.height > 0) : [];
    if (!rects.length) return null;
    const line = (anchor) => {
      const same = rects.filter((r) => Math.abs(r.top - anchor.top) < 2);
      return {
        top: anchor.top,
        bottom: anchor.bottom,
        left: Math.min(...same.map((r) => r.left)),
        right: Math.max(...same.map((r) => r.right)),
      };
    };
    return { first: line(rects[0]), last: line(rects[rects.length - 1]), view: { width: innerWidth, height: innerHeight } };
  }

  // ---- What is selected ----

  /** An element as the page's source would name it: `button#buy.cta`. */
  function nameOf(el) {
    let name = el.localName || "";
    if (el.id) name += "#" + el.id;
    const classes = typeof el.className === "string" ? el.className.split(/\s+/).filter(Boolean) : [];
    for (const c of classes.slice(0, 3)) name += "." + c;
    return name.slice(0, 120);
  }

  /** The range the panel is placing a window by: the selection, or a comment being written. */
  let followed = null;
  let pressing = false;
  let lastSelection = "";

  function selected() {
    const selection = getSelection();
    if (!selection || selection.isCollapsed || !selection.rangeCount || !document.body) return null;
    const range = selection.getRangeAt(0);
    if (!document.body.contains(range.commonAncestorContainer)) return null;
    const got = gather(false);
    const from = placeOf(got, range.startContainer, range.startOffset);
    const to = placeOf(got, range.endContainer, range.endOffset);
    if (to <= from) return null;
    const quote = got.text.slice(from, to);
    if (!quote.trim() || quote.length > 4000) return null;
    const lines = linesOf(range);
    if (!lines) return null;
    // The part of it in its first piece of text: found in the source even
    // when the whole runs over tags.
    const [first, firstAt] = at(got, from);
    const lead = first.nodeValue.slice(firstAt, firstAt + (to - from));
    const common = range.commonAncestorContainer;
    let el = common.nodeType === 1 ? common : common.parentElement;
    // A selection across blocks is named by where it starts.
    if (!el || el === document.body || el === document.documentElement) el = first.parentElement || el;
    const inside = [];
    for (let up = el && el.parentElement; up && up !== document.body && up !== document.documentElement && inside.length < 3; up = up.parentElement) {
      inside.unshift(nameOf(up));
    }
    const all = placesOf(got.text, quote);
    return {
      range,
      spot: {
        from,
        to,
        quote,
        lead,
        element: el ? nameOf(el) : "",
        inside: inside.join(" > "),
        before: got.text.slice(Math.max(0, from - 80), from),
        after: got.text.slice(to, to + 80),
        nth: all.filter((p) => p < from).length,
        of: all.length,
        first: lines.first,
        last: lines.last,
        view: lines.view,
      },
    };
  }

  function tellSelection() {
    if (pending) return;
    const now = pressing ? null : selected();
    const key = now ? `${now.spot.from}:${now.spot.to}` : "";
    if (key === lastSelection) return;
    lastSelection = key;
    followed = now ? now.range.cloneRange() : null;
    send("selection", now ? { spot: now.spot } : {});
  }

  // Told once it settles (a drag changes it many times). By a timer, not the
  // next drawn frame: a window behind another draws none.
  let selectionTimer = 0;
  document.addEventListener("selectionchange", () => {
    clearTimeout(selectionTimer);
    selectionTimer = setTimeout(tellSelection, 30);
  });

  // ---- Marks: comments ----

  const look = { find: "rgba(255, 213, 0, 0.35)", findCurrent: "rgb(255, 213, 0)", findText: "#000", comment: "rgba(64, 128, 255, 0.25)", sent: "rgba(128, 128, 128, 0.2)", line: "rgb(64, 128, 255)" };
  let lookStyle = null;

  function drawLook() {
    if (!canMark || !document.head) return;
    if (!lookStyle) {
      lookStyle = document.createElement("style");
      lookStyle.setAttribute("data-tilde", "");
      document.head.append(lookStyle);
    }
    lookStyle.textContent =
      `::highlight(tilde-comment-sent) { background-color: ${look.sent}; }\n` +
      `::highlight(tilde-comment) { background-color: ${look.comment}; text-decoration: underline; text-decoration-color: ${look.line}; }\n` +
      `::highlight(tilde-comment-shown) { background-color: ${look.line}; color: ${look.findText}; }\n` +
      `::highlight(tilde-find) { background-color: ${look.find}; }\n` +
      `::highlight(tilde-find-current) { background-color: ${look.findCurrent}; color: ${look.findText}; }`;
  }

  const layers = {};
  /** One of the page's highlights, made once and changed in place. */
  function layer(name) {
    if (!canMark) return null;
    if (!layers[name]) {
      layers[name] = new Highlight();
      CSS.highlights.set(name, layers[name]);
    }
    return layers[name];
  }

  /** The comments to mark, as the panel last sent them. */
  let wanted = [];
  /** Each marked comment's text, as a range that moves with the page. */
  const ranges = new Map();
  /** The comment being written. */
  let pending = null;
  let markTimer = 0;
  let loadedAt = 0;

  /**
   * Finds each comment's text: where it was, or the same words nearest to
   * there (the page was written again). One that can't be found is told to
   * the panel as gone, but only once the page has had time to draw itself: a
   * script may still be writing it.
   */
  function mark() {
    clearTimeout(markTimer);
    const got = gather(false);
    const moved = [];
    const gone = [];
    let missing = false;
    for (const c of wanted) {
      const old = ranges.get(c.id);
      if (old && !old.collapsed && old.toString() === c.quote) continue;
      let from = c.from;
      if (got.text.slice(from, from + c.quote.length) !== c.quote) {
        const places = placesOf(got.text, c.quote);
        if (!places.length) {
          missing = true;
          gone.push(c.id);
          ranges.delete(c.id);
          continue;
        }
        from = places.reduce((best, p) => (Math.abs(p - c.from) < Math.abs(best - c.from) ? p : best));
        moved.push({ id: c.id, from, to: from + c.quote.length });
      }
      const range = rangeOver(got, from, from + c.quote.length);
      if (range) ranges.set(c.id, range);
    }
    for (const id of [...ranges.keys()]) if (!wanted.some((c) => c.id === id)) ranges.delete(id);
    const settled = loadedAt && Date.now() - loadedAt > 1500;
    if (missing && !settled) {
      markTimer = setTimeout(mark, 400);
      gone.length = 0;
    }
    if (moved.length || gone.length) {
      wanted = wanted.filter((c) => !gone.includes(c.id));
      for (const m of moved) {
        const c = wanted.find((w) => w.id === m.id);
        if (c) Object.assign(c, { from: m.from, to: m.to });
      }
      send("marked", { moved, gone });
    }
    drawMarks();
  }

  function drawMarks() {
    const fresh = layer("tilde-comment");
    const sent = layer("tilde-comment-sent");
    if (!fresh || !sent) return;
    fresh.clear();
    sent.clear();
    for (const c of wanted) {
      const range = ranges.get(c.id);
      if (range) (c.sent ? sent : fresh).add(range);
    }
    if (pending) fresh.add(pending);
  }

  let shownTimer = 0;
  function showMark(id) {
    const range = ranges.get(id);
    const shown = layer("tilde-comment-shown");
    if (!range) return;
    reveal(range);
    if (!shown) return;
    shown.clear();
    shown.add(range);
    clearTimeout(shownTimer);
    shownTimer = setTimeout(() => shown.clear(), 1200);
  }

  /** Scrolls a range into view, in whichever box of the page scrolls it. */
  function reveal(range) {
    const rect = range.getBoundingClientRect();
    if (rect.top >= 40 && rect.bottom <= innerHeight - 40) return;
    const node = range.startContainer;
    const el = node.nodeType === 1 ? node : node.parentElement;
    if (el && el.scrollIntoView) el.scrollIntoView({ block: "center", inline: "nearest" });
  }

  // ---- Find ----

  let found = { got: null, places: [], length: 0, ranges: new Map(), current: -1 };
  let finding = "";
  let watcher = null;
  let watchTimer = 0;
  // More marks than this make a page slow to draw; the count still covers all.
  const MAX_FOUND = 2000;

  function clearFind() {
    found = { got: null, places: [], length: 0, ranges: new Map(), current: -1 };
    const all = layer("tilde-find");
    const current = layer("tilde-find-current");
    if (all) all.clear();
    if (current) current.clear();
  }

  function foundRange(i) {
    if (i < 0 || i >= found.places.length) return null;
    let range = found.ranges.get(i);
    if (!range) {
      range = rangeOver(found.got, found.places[i], found.places[i] + found.length);
      if (range) found.ranges.set(i, range);
    }
    return range;
  }

  function find(query) {
    clearFind();
    finding = query;
    if (!query) return 0;
    const got = gather(true);
    const lower = got.text.toLowerCase();
    // Lowercasing changed a length (rare letters): match as typed instead.
    const same = lower.length === got.text.length;
    found.got = got;
    found.places = placesOf(same ? lower : got.text, same ? query.toLowerCase() : query);
    found.length = query.length;
    const all = layer("tilde-find");
    if (all) {
      for (let i = 0; i < Math.min(found.places.length, MAX_FOUND); i++) {
        const range = foundRange(i);
        if (range) all.add(range);
      }
    }
    return found.places.length;
  }

  function showFound(i) {
    const range = foundRange(i);
    if (!range) return;
    found.current = i;
    const current = layer("tilde-find-current");
    if (current) {
      current.clear();
      current.add(range);
    }
    reveal(range);
  }

  /** While the find box is open: the page changing under it is told, so it searches again. */
  function watch(on) {
    if (watcher) watcher.disconnect();
    watcher = null;
    clearTimeout(watchTimer);
    if (!on || !document.body) return;
    watcher = new MutationObserver(() => {
      clearTimeout(watchTimer);
      watchTimer = setTimeout(() => send("changed", {}), 200);
    });
    watcher.observe(document.body, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ["open", "hidden"] });
  }

  // ---- What the panel says ----

  const text = (v, most) => (typeof v === "string" && v.length <= most ? v : null);
  const place = (v) => (Number.isInteger(v) && v >= 0 ? v : null);

  window.addEventListener("message", (e) => {
    if (e.source !== host) return;
    const m = e.data;
    if (!m || m.tilde !== "page" || typeof m.type !== "string") return;
    switch (m.type) {
      case "look":
        for (const key of Object.keys(look)) {
          const value = text(m[key], 80);
          // A colour, never more CSS.
          if (value && /^[#\w\s(),.%/-]+$/.test(value)) look[key] = value;
        }
        drawLook();
        break;
      case "marks": {
        if (!Array.isArray(m.marks)) break;
        wanted = [];
        for (const c of m.marks.slice(0, 500)) {
          const id = text(c && c.id, 100);
          const quote = text(c && c.quote, 4000);
          const from = place(c && c.from);
          if (id && quote && from !== null) wanted.push({ id, quote, from, to: from + quote.length, sent: c.sent === true });
        }
        mark();
        break;
      }
      case "pending": {
        const from = place(m.from);
        const to = place(m.to);
        pending = from !== null && to !== null ? rangeOver(gather(false), from, to) : null;
        if (pending) followed = pending;
        else lastSelection = "";
        drawMarks();
        break;
      }
      case "unselect": {
        const selection = getSelection();
        if (selection) selection.removeAllRanges();
        lastSelection = "";
        followed = null;
        break;
      }
      case "select": {
        // The app's self-test selects text as a person would with the pointer.
        const quote = text(m.quote, 4000);
        const got = gather(false);
        const from = quote ? got.text.indexOf(quote) : -1;
        const range = from < 0 ? null : rangeOver(got, from, from + quote.length);
        const selection = getSelection();
        if (!range || !selection) break;
        reveal(range);
        selection.removeAllRanges();
        selection.addRange(range);
        break;
      }
      case "show-mark": {
        const id = text(m.id, 100);
        if (id) showMark(id);
        break;
      }
      case "find": {
        const query = text(m.query, 1000);
        send("found", { seq: m.seq, count: query === null ? 0 : find(query) });
        break;
      }
      case "find-show":
        if (place(m.i) !== null) showFound(m.i);
        break;
      case "find-clear":
        finding = "";
        clearFind();
        break;
      case "find-watch":
        watch(m.on === true);
        break;
      case "scroll-to":
        if (typeof m.x === "number" && typeof m.y === "number") scrollTo(m.x, m.y);
        break;
    }
  });

  // ---- What the page tells ----

  // The window by the selection follows it as the page scrolls or is resized.
  let followFrame = 0;
  let scrollTold = 0;
  const follow = () => {
    if (followFrame) return;
    followFrame = requestAnimationFrame(() => {
      followFrame = 0;
      if (followed) {
        const lines = linesOf(followed);
        send("place", lines || {});
      }
      const now = Date.now();
      if (now - scrollTold > 150) {
        scrollTold = now;
        send("scroll", { x: scrollX, y: scrollY });
      }
    });
  };
  window.addEventListener("scroll", follow, { capture: true, passive: true });
  window.addEventListener("resize", follow);

  window.addEventListener(
    "pointerdown",
    (e) => {
      if (e.button === 0) pressing = true;
      send("pointer", {});
    },
    true,
  );
  const release = () => {
    if (!pressing) return;
    pressing = false;
    tellSelection();
  };
  window.addEventListener("pointerup", release, true);
  window.addEventListener("pointercancel", release, true);

  // The app's own keys, which the frame would otherwise keep to itself. Only
  // ones the page left alone.
  const APP_KEYS = new Set(["f", "g", "n", ",", "s", "y", "w", "t", "enter", "tab", "[", "]", "{", "}", "pageup", "pagedown"]);
  window.addEventListener("keydown", (e) => {
    if (e.defaultPrevented || e.isComposing) return;
    const key = e.key.toLowerCase();
    const mod = e.metaKey || e.ctrlKey;
    if (key === "escape" ? mod || e.altKey : !mod || !APP_KEYS.has(key)) return;
    // Ctrl+letter on a Mac is the text field's own (Ctrl+F: forward a letter).
    if (MAC && !e.metaKey && key !== "tab" && key !== "escape") return;
    if (key !== "escape") e.preventDefault();
    send("key", { key: e.key, code: e.code, metaKey: e.metaKey, ctrlKey: e.ctrlKey, shiftKey: e.shiftKey, altKey: e.altKey });
  });

  // A link out of the page opens outside the panel; one to another of the
  // page's own files is followed here.
  document.addEventListener("click", (e) => {
    if (e.defaultPrevented || e.button !== 0) return;
    const a = e.target instanceof Element ? e.target.closest("a[href]") : null;
    if (!a) return;
    let url;
    try {
      url = new URL(a.href, location.href);
    } catch (_) {
      return;
    }
    if (url.protocol === "javascript:") return;
    if (url.protocol === location.protocol && url.host === location.host) {
      // The frame opens no windows: a link asking for one is followed in place.
      if (a.target && a.target !== "_self") a.target = "_self";
      return;
    }
    e.preventDefault();
    send("link", { href: url.href });
  });

  const ready = () => {
    drawLook();
    send("ready", {});
  };
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", ready);
  else ready();
  const loaded = () => {
    loadedAt = Date.now();
    if (wanted.length) mark();
    if (finding) send("changed", {});
  };
  if (document.readyState === "complete") loaded();
  else window.addEventListener("load", loaded);
})();
