<script lang="ts">
  // One read-only diff hunk: renders in either unified mode (removed blocks
  // interleaved with context/added rows) or split mode (old column on the left,
  // new column on the right). Uses plain HTML rows instead of per-hunk
  // CodeMirror editors so huge multi-file diffs never stall, while keeping exact
  // syntax colouring, gap folding, and drag-select comment support.
  import { escapeHtml, highlightLines, languageForPath } from "../highlight";
  import type { DiffComment } from "../chat/comments";
  import type { DiffHunk, DiffLine } from "../ipc";

  let {
    path,
    hunk,
    layout = "unified",
    comments = [],
    hidden = 0,
    folds = [],
    activeChangeId = null,
    onexpand,
    onfold,
  }: {
    path: string;
    hunk: DiffHunk;
    layout?: "unified" | "split";
    comments?: DiffComment[];
    /** Unchanged lines left out above this hunk. */
    hidden?: number;
    /** Shows those lines. */
    onexpand?: () => void;
    /** Opened gaps in this hunk, by the line each starts on; `onfold` hides one again. */
    folds?: { line: number; gap: number }[];
    /** Active change block ID when jumping between changes. */
    activeChangeId?: string | null;
    onfold?: (gap: number) => void;
  } = $props();

  const lang = $derived(languageForPath(path));

  type NewLineEntry = {
    kind: "context" | "add";
    newLine: number;
    text: string;
    html: string;
    changeId?: string;
    isChangeStart?: boolean;
  };
  type DelLineEntry = {
    oldLine: number;
    text: string;
    html: string;
    changeId?: string;
    isChangeStart?: boolean;
  };
  type UnifiedSegment =
    | { kind: "del"; entries: DelLineEntry[] }
    | { kind: "new"; entry: NewLineEntry };
  type SplitOldRow =
    | { kind: "context" | "del"; oldLine: number; html: string; changeId?: string; isChangeStart?: boolean }
    | { kind: "pad"; changeId?: string; isChangeStart?: boolean };
  type SplitNewRow = NewLineEntry | { kind: "pad"; changeId?: string };

  const prepared = $derived.by(() => {
    const newOnly: DiffLine[] = hunk.lines.filter((l) => l.kind !== "del");
    const newHtmls = highlightLines(
      newOnly.map((l) => l.text),
      lang,
    );
    let newHtmlIdx = 0;

    // Highlight old-side lines once per layout: context+del together in split mode,
    // or only deleted lines in unified mode (avoiding highlighting context lines twice).
    let oldHtmls: string[] = [];
    let oldHtmlIdx = 0;
    let delHtmls: string[] = [];
    let delHtmlIdx = 0;
    if (layout === "split") {
      const oldOnly: DiffLine[] = hunk.lines.filter((l) => l.kind !== "add");
      oldHtmls = highlightLines(
        oldOnly.map((l) => l.text),
        lang,
      );
    } else {
      const delOnly: DiffLine[] = hunk.lines.filter((l) => l.kind === "del");
      delHtmls = highlightLines(
        delOnly.map((l) => l.text),
        lang,
      );
    }

    const unified: UnifiedSegment[] = [];
    const splitOldRows: SplitOldRow[] = [];
    const splitNewRows: SplitNewRow[] = [];
    let hasNewLines = false;
    let runningNewCount = 0;

    let i = 0;
    while (i < hunk.lines.length) {
      const line = hunk.lines[i];
      if (line.kind === "context") {
        const newLine = line.new_line ?? (hunk.new_start || 1) + runningNewCount;
        runningNewCount++;
        hasNewLines = true;
        const newHtml = newHtmls[newHtmlIdx++] ?? "";
        const entry: NewLineEntry = { kind: "context", newLine, text: line.text, html: newHtml };
        unified.push({ kind: "new", entry });
        if (layout === "split") {
          const oldHtml = oldHtmls[oldHtmlIdx++] ?? newHtml;
          splitOldRows.push({ kind: "context", oldLine: line.old_line ?? 0, html: oldHtml });
          splitNewRows.push(entry);
        }
        i++;
        continue;
      }

      const dels: DelLineEntry[] = [];
      while (i < hunk.lines.length && hunk.lines[i].kind === "del") {
        const dl = hunk.lines[i];
        const html = layout === "split" ? (oldHtmls[oldHtmlIdx++] ?? "") : (delHtmls[delHtmlIdx++] ?? "");
        dels.push({
          oldLine: dl.old_line ?? 0,
          text: dl.text,
          html,
        });
        i++;
      }

      const adds: NewLineEntry[] = [];
      while (i < hunk.lines.length && hunk.lines[i].kind === "add") {
        const al = hunk.lines[i];
        const newLine = al.new_line ?? (hunk.new_start || 1) + runningNewCount;
        runningNewCount++;
        hasNewLines = true;
        adds.push({
          kind: "add",
          newLine,
          text: al.text,
          html: newHtmls[newHtmlIdx++] ?? "",
        });
        i++;
      }

      if (dels.length || adds.length) {
        const changeId = `${path}:${dels.length ? `o${dels[0].oldLine}` : `n${adds[0].newLine}`}`;
        if (dels.length) {
          dels.forEach((d, idx) => {
            d.changeId = changeId;
            d.isChangeStart = idx === 0;
          });
          for (const a of adds) a.changeId = changeId;
        } else {
          adds.forEach((a, idx) => {
            a.changeId = changeId;
            a.isChangeStart = idx === 0;
          });
        }

        if (dels.length) unified.push({ kind: "del", entries: dels });
        for (const a of adds) unified.push({ kind: "new", entry: a });

        if (layout === "split") {
          const rows = Math.max(dels.length, adds.length);
          for (let r = 0; r < rows; r++) {
            const isChangeStart = r === 0;
            splitOldRows.push(
              r < dels.length
                ? { kind: "del", oldLine: dels[r].oldLine, html: dels[r].html, changeId, isChangeStart }
                : { kind: "pad", changeId, isChangeStart },
            );
            splitNewRows.push(r < adds.length ? adds[r] : { kind: "pad", changeId });
          }
        }
      }
    }

    return { unified, splitOldRows, splitNewRows, hasNewLines };
  });

  const foldAt = $derived(new Map(folds.map((f) => [f.line, f.gap])));

  const commentMaps = $derived.by(() => {
    const newByLine = new Map<number, DiffComment>();
    const oldByLine = new Map<number, string>();
    for (const c of comments) {
      for (let ln = c.startLine; ln <= c.endLine; ln++) {
        if (c.side === "old") {
          if (!oldByLine.has(ln)) oldByLine.set(ln, c.id);
        } else if (!newByLine.has(ln)) {
          newByLine.set(ln, c);
        }
      }
    }
    return { newByLine, oldByLine };
  });

  /** The stretch of a line a comment is about: its quoted words where found, else its non-whitespace span. */
  function quotedSpan(text: string, quoteLine: string | undefined): [number, number] | null {
    const q = quoteLine?.trim();
    const at = q ? text.indexOf(q) : -1;
    if (q && at >= 0) return [at, at + q.length];
    const start = text.length - text.trimStart().length;
    const end = text.trimEnd().length;
    return end > start ? [start, end] : null;
  }

  const HTML_TOKEN_RE = /<[^>]+>|&(?:#x[0-9a-fA-F]+|#\d+|[a-zA-Z]+);|[^<&]+/g;

  /** Wraps plain-text character range `[start, end)` in `.cm-comment` spans without splitting HTML tags. */
  function markCommentInHtml(html: string, plainText: string, c: DiffComment, fileLine: number): string {
    const span = quotedSpan(plainText, c.quote.split("\n")[fileLine - c.startLine]);
    if (!span) return html || "&nbsp;";
    const [start, end] = span;
    const attrId = escapeHtml(c.id);
    const open = `<span class="cm-comment" data-diff-comment="${attrId}">`;
    let out = "";
    let marked = "";
    let pos = 0;

    const flushMarked = () => {
      if (marked) {
        out += `${open}${marked}</span>`;
        marked = "";
      }
    };

    for (const match of html.matchAll(HTML_TOKEN_RE)) {
      const tok = match[0];
      if (tok.startsWith("<")) {
        flushMarked();
        out += tok;
      } else if (tok.startsWith("&")) {
        if (pos >= start && pos < end) marked += tok;
        else {
          flushMarked();
          out += tok;
        }
        pos += 1;
      } else {
        const tokEnd = pos + tok.length;
        const hiStart = Math.max(start, pos) - pos;
        const hiEnd = Math.min(end, tokEnd) - pos;
        if (hiEnd > hiStart) {
          if (hiStart > 0) {
            flushMarked();
            out += tok.slice(0, hiStart);
          }
          marked += tok.slice(hiStart, hiEnd);
          if (hiEnd < tok.length) {
            flushMarked();
            out += tok.slice(hiEnd);
          }
        } else {
          flushMarked();
          out += tok;
        }
        pos = tokEnd;
      }
    }
    flushMarked();
    return out || "&nbsp;";
  }

  function newRowHtml(entry: NewLineEntry): string {
    const c = commentMaps.newByLine.get(entry.newLine);
    if (c) return markCommentInHtml(entry.html, entry.text, c, entry.newLine);
    return entry.html || "&nbsp;";
  }

  /**
   * WebKit has a layout bug where `overflow-x: auto` adds a custom scrollbar
   * to a hunk without expanding its parent `.hunk`, letting the scrollbar
   * paint over the next gap row or card border. Measuring overflow and
   * switching to `overflow-x: scroll` keeps the scrollbar inside the hunk
   * without adding an empty 10px strip to hunks that don't overflow.
   */
  function fitScrollX(el: HTMLElement, _key: unknown) {
    const sync = () => {
      el.classList.toggle("scroll-x", el.scrollWidth > el.clientWidth + 1);
    };
    const ro = new ResizeObserver(sync);
    ro.observe(el);
    sync();
    return {
      update(_next: unknown) {
        sync();
      },
      destroy() {
        ro.disconnect();
      },
    };
  }
</script>

<div class="hunk">
  {#if hidden > 0}
    <button class="hunk-head" title="Show these lines" onclick={() => onexpand?.()}>
      <span class="dots">⋯</span>
      <span>{hidden} unchanged {hidden === 1 ? "line" : "lines"}</span>
    </button>
  {/if}

  {#if layout === "split"}
    <div class="split">
      <div class="split-left" use:fitScrollX={prepared} data-diff-side="old">
        {#each prepared.splitOldRows as row, idx (idx)}
          {#if row.kind === "pad"}
            <div
              class="split-pad-row"
              class:change-active={!!activeChangeId && row.changeId === activeChangeId}
              data-diff-change={row.isChangeStart ? row.changeId : undefined}
            >&nbsp;</div>
          {:else}
            {@const cid = commentMaps.oldByLine.get(row.oldLine)}
            <div
              class="split-old-row"
              class:del={row.kind === "del"}
              class:change-active={!!activeChangeId && row.changeId === activeChangeId}
              data-line={row.oldLine}
              data-diff-comment={cid ?? undefined}
              data-diff-change={row.isChangeStart ? row.changeId : undefined}
            >
              <span class="diff-num">{row.oldLine || ""}</span><span class="diff-sign">{row.kind === "del" ? "−" : ""}</span><!-- eslint-disable-next-line svelte/no-at-html-tags --><span class="old-code" class:cm-comment={!!cid}>{@html row.html || "&nbsp;"}</span>
            </div>
          {/if}
        {/each}
      </div>
      <div class="split-right" use:fitScrollX={prepared} data-diff-side="new" data-start-line={hunk.new_start || 1}>
        {#if prepared.hasNewLines}
          {#each prepared.splitNewRows as row, idx (idx)}
            {#if row.kind === "pad"}
              <div class="split-pad-row">&nbsp;</div>
            {:else}
              {@const fold = foldAt.get(row.newLine) ?? null}
              <div
                class="diff-row"
                class:diff-line-add={row.kind === "add"}
                class:change-active={!!activeChangeId && row.changeId === activeChangeId}
                data-line={row.newLine}
              >
                <span class="diff-num">{row.newLine}</span><span class="diff-sign">
                  {#if fold !== null}
                    <button
                      type="button"
                      class="diff-fold"
                      title="Hide these unchanged lines"
                      onmousedown={(e) => e.preventDefault()}
                      onclick={(e) => {
                        e.stopPropagation();
                        onfold?.(fold);
                      }}>▾</button
                    >
                  {:else}
                    {row.kind === "add" ? "+" : ""}
                  {/if}
                </span><!-- eslint-disable-next-line svelte/no-at-html-tags --><span class="diff-code">{@html newRowHtml(row)}</span>
              </div>
            {/if}
          {/each}
        {:else}
          {#each prepared.splitOldRows as _, idx (idx)}
            <div class="split-pad-row">&nbsp;</div>
          {/each}
        {/if}
      </div>
    </div>
  {:else if !prepared.hasNewLines}
    <!-- Pure deletion hunk: render all removed lines directly. -->
    <div class="diff-del-block pure" use:fitScrollX={prepared} data-diff-side="old">
      {#each prepared.unified as seg, segIdx (segIdx)}
        {#if seg.kind === "del"}
          {#each seg.entries as entry, idx (idx)}
            {@const cid = commentMaps.oldByLine.get(entry.oldLine)}
            <div
              class="diff-del-row"
              class:change-active={!!activeChangeId && entry.changeId === activeChangeId}
              data-line={entry.oldLine}
              title={entry.oldLine ? `Removed line ${entry.oldLine}` : undefined}
              data-diff-comment={cid ?? undefined}
              data-diff-change={entry.isChangeStart ? entry.changeId : undefined}
            >
              <span class="diff-num">{entry.oldLine || ""}</span><span class="diff-sign">−</span><!-- eslint-disable-next-line svelte/no-at-html-tags --><span class="diff-del-code" class:cm-comment={!!cid}>{@html entry.html || "&nbsp;"}</span>
            </div>
          {/each}
        {/if}
      {/each}
    </div>
  {:else}
    <div class="unified" use:fitScrollX={prepared} data-diff-side="new" data-start-line={hunk.new_start || 1}>
      {#each prepared.unified as seg, segIdx (segIdx)}
        {#if seg.kind === "del"}
          <div class="diff-del-block" data-diff-side="old">
            {#each seg.entries as entry, idx (idx)}
              {@const cid = commentMaps.oldByLine.get(entry.oldLine)}
              <div
                class="diff-del-row"
                class:change-active={!!activeChangeId && entry.changeId === activeChangeId}
                data-line={entry.oldLine}
                title={entry.oldLine ? `Removed line ${entry.oldLine}` : undefined}
                data-diff-comment={cid ?? undefined}
                data-diff-change={entry.isChangeStart ? entry.changeId : undefined}
              >
                <span class="diff-num">{entry.oldLine || ""}</span><span class="diff-sign">−</span><!-- eslint-disable-next-line svelte/no-at-html-tags --><span class="diff-del-code" class:cm-comment={!!cid}>{@html entry.html || "&nbsp;"}</span>
              </div>
            {/each}
          </div>
        {:else}
          {@const row = seg.entry}
          {@const fold = foldAt.get(row.newLine) ?? null}
          <div
            class="diff-row"
            class:diff-line-add={row.kind === "add"}
            class:change-active={!!activeChangeId && row.changeId === activeChangeId}
            data-line={row.newLine}
            data-diff-change={row.isChangeStart ? row.changeId : undefined}
          >
            <span class="diff-num">{row.newLine}</span><span class="diff-sign">
              {#if fold !== null}
                <button
                  type="button"
                  class="diff-fold"
                  title="Hide these unchanged lines"
                  onmousedown={(e) => e.preventDefault()}
                  onclick={(e) => {
                    e.stopPropagation();
                    onfold?.(fold);
                  }}>▾</button
                >
              {:else}
                {row.kind === "add" ? "+" : ""}
              {/if}
            </span><!-- eslint-disable-next-line svelte/no-at-html-tags --><span class="diff-code">{@html newRowHtml(row)}</span>
          </div>
        {/if}
      {/each}
    </div>
  {/if}
</div>

<style>
  .hunk {
    border-top: 1px solid var(--line);
  }
  .hunk:first-child {
    border-top: 0;
  }
  .hunk-head {
    display: block;
    width: 100%;
    box-sizing: border-box;
    text-align: left;
    padding: 0.25em 1.2ch;
    color: var(--faint);
    background: color-mix(in srgb, var(--panel) 55%, transparent);
    border-bottom: 1px solid var(--line);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    user-select: none;
    -webkit-user-select: none;
  }
  .hunk-head:hover {
    color: var(--fg);
  }
  .dots {
    margin-right: 1ch;
  }
  .unified {
    width: 100%;
    min-width: 0;
    overflow-x: hidden;
    overflow-y: hidden;
  }
  .unified:global(.scroll-x),
  :global(.diff-del-block.pure.scroll-x),
  .split-left:global(.scroll-x),
  .split-right:global(.scroll-x) {
    overflow-x: scroll;
  }
  .diff-row {
    display: flex;
    align-items: baseline;
    width: max-content;
    min-width: 100%;
    line-height: var(--lh);
    color: var(--fg);
  }
  .diff-line-add {
    background-color: color-mix(in srgb, var(--ok) 12%, transparent);
  }
  .diff-line-add .diff-num,
  .diff-line-add .diff-sign {
    color: var(--ok);
  }
  .diff-code {
    padding-right: 1.2ch;
    white-space: pre;
  }
  :global(.diff-num) {
    display: inline-block;
    flex-shrink: 0;
    width: 5ch;
    text-align: right;
    white-space: nowrap;
    color: var(--faint);
    user-select: none;
    -webkit-user-select: none;
  }
  :global(.diff-fold) {
    color: var(--faint);
    cursor: pointer;
  }
  :global(.diff-fold:hover) {
    color: var(--bright);
  }
  :global(.diff-sign) {
    display: inline-block;
    flex-shrink: 0;
    width: 3ch;
    text-align: center;
    white-space: nowrap;
    color: var(--faint);
    user-select: none;
    -webkit-user-select: none;
  }
  /* Removed lines rendered inside unified blocks or pure-deletion hunks. */
  :global(.diff-del-block) {
    width: max-content;
    min-width: 100%;
    background: color-mix(in srgb, var(--bad) 11%, transparent);
    user-select: text;
    -webkit-user-select: text;
  }
  :global(.diff-del-block.pure) {
    width: 100%;
    overflow-x: hidden;
    overflow-y: hidden;
  }
  :global(.diff-del-row) {
    display: flex;
    align-items: baseline;
    width: max-content;
    min-width: 100%;
    line-height: var(--lh);
  }
  :global(.diff-del-row .diff-num),
  :global(.diff-del-row .diff-sign) {
    color: var(--bad);
  }
  :global(.diff-del-code) {
    padding-right: 1.2ch;
    white-space: pre;
  }
  /* Split layout */
  .split {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
  }
  .split-left {
    min-width: 0;
    overflow-x: hidden;
    overflow-y: hidden;
    border-right: 1px solid var(--line);
  }
  .split-right {
    min-width: 0;
    overflow-x: hidden;
    overflow-y: hidden;
  }
  .split-old-row {
    display: flex;
    align-items: baseline;
    width: max-content;
    min-width: 100%;
    line-height: var(--lh);
  }
  .split-old-row.del {
    background: color-mix(in srgb, var(--bad) 11%, transparent);
  }
  .split-old-row.del :global(.diff-num),
  .split-old-row.del :global(.diff-sign) {
    color: var(--bad);
  }
  .old-code {
    padding-right: 1.2ch;
    white-space: pre;
  }
  :global(.split-pad-row) {
    line-height: var(--lh);
    background: color-mix(in srgb, var(--panel) 35%, transparent);
    user-select: none;
    -webkit-user-select: none;
  }
  .diff-row.change-active,
  .diff-del-row.change-active,
  .split-old-row.change-active,
  .split-left .split-pad-row.change-active,
  .split-right .diff-row.change-active {
    box-shadow: inset 2px 0 0 var(--accent);
  }
</style>
