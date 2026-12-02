// Shared syntax highlighting for chat code blocks and the Changes diff viewer.
// Reuses the fixed highlight.js language set already bundled by Tilde, and
// provides both HTML-per-line highlighting (for read-only diff lines) and a
// lightweight CodeMirror decoration plugin (for editable hunks & full files).

import hljs from "highlight.js/lib/core";
import bash from "highlight.js/lib/languages/bash";
import c from "highlight.js/lib/languages/c";
import cpp from "highlight.js/lib/languages/cpp";
import css from "highlight.js/lib/languages/css";
import diff from "highlight.js/lib/languages/diff";
import go from "highlight.js/lib/languages/go";
import java from "highlight.js/lib/languages/java";
import javascript from "highlight.js/lib/languages/javascript";
import json from "highlight.js/lib/languages/json";
import markdown from "highlight.js/lib/languages/markdown";
import python from "highlight.js/lib/languages/python";
import rust from "highlight.js/lib/languages/rust";
import sql from "highlight.js/lib/languages/sql";
import swift from "highlight.js/lib/languages/swift";
import typescript from "highlight.js/lib/languages/typescript";
import xml from "highlight.js/lib/languages/xml";
import yaml from "highlight.js/lib/languages/yaml";

import { RangeSetBuilder, type Extension } from "@codemirror/state";
import { Decoration, EditorView, ViewPlugin, type DecorationSet, type ViewUpdate } from "@codemirror/view";

for (const [name, language] of Object.entries({
  bash, c, cpp, css, diff, go, java, javascript, json, markdown, python, rust, sql, swift, typescript, xml, yaml,
})) {
  hljs.registerLanguage(name, language);
}

export { hljs };

const EXT_TO_LANG: Record<string, string> = {
  ts: "typescript",
  tsx: "typescript",
  mts: "typescript",
  cts: "typescript",
  js: "javascript",
  jsx: "javascript",
  mjs: "javascript",
  cjs: "javascript",
  rs: "rust",
  py: "python",
  go: "go",
  c: "c",
  h: "c",
  cc: "cpp",
  cpp: "cpp",
  cxx: "cpp",
  hpp: "cpp",
  hh: "cpp",
  css: "css",
  scss: "css",
  less: "css",
  html: "xml",
  htm: "xml",
  xml: "xml",
  svg: "xml",
  svelte: "xml",
  vue: "xml",
  json: "json",
  jsonc: "json",
  md: "markdown",
  markdown: "markdown",
  sh: "bash",
  bash: "bash",
  zsh: "bash",
  sql: "sql",
  swift: "swift",
  java: "java",
  yml: "yaml",
  yaml: "yaml",
  toml: "yaml",
  diff: "diff",
  patch: "diff",
};

export function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

/** Maps a repo-relative file path to a registered highlight.js language, or null. */
export function languageForPath(path: string): string | null {
  const base = path.split(/[\\/]/).pop()?.toLowerCase() ?? "";
  if (base === "dockerfile" || base === "makefile") return "bash";
  const dot = base.lastIndexOf(".");
  if (dot < 0) return null;
  const ext = base.slice(dot + 1);
  const lang = EXT_TO_LANG[ext];
  return lang && hljs.getLanguage(lang) ? lang : null;
}

/** Highlights a single snippet of code into safe HTML. */
export function highlightCode(source: string, lang: string | null): string {
  if (!lang || !hljs.getLanguage(lang)) return escapeHtml(source);
  try {
    return hljs.highlight(source, { language: lang, ignoreIllegals: true }).value;
  } catch {
    return escapeHtml(source);
  }
}

const MAX_HLJS_LINE_CHARS = 2_000;
const MAX_HLJS_TOTAL_CHARS = 80_000;

/**
 * Highlights `lines` together so multi-line strings and comments colour across
 * line breaks, then splits the HTML cleanly into one string per input line.
 * Massive diffs or minified lines fall back to escaped plain text so highlighting
 * never stalls the UI thread.
 */
export function highlightLines(lines: string[], lang: string | null): string[] {
  if (!lines.length) return [];
  if (!lang || !hljs.getLanguage(lang)) return lines.map(escapeHtml);

  let total = 0;
  let hasLong = false;
  for (const line of lines) {
    total += line.length;
    if (line.length > MAX_HLJS_LINE_CHARS) {
      hasLong = true;
      break;
    }
  }
  if (hasLong || total > MAX_HLJS_TOTAL_CHARS) {
    let budget = MAX_HLJS_TOTAL_CHARS;
    return lines.map((line) => {
      if (line.length > MAX_HLJS_LINE_CHARS || budget <= 0) return escapeHtml(line);
      budget -= line.length;
      return highlightCode(line, lang);
    });
  }

  const html = highlightCode(lines.join("\n"), lang);
  const rawLines = html.split("\n");
  const openTags: string[] = [];
  const out: string[] = [];

  for (const part of rawLines) {
    const prefix = openTags.join("");
    // Track spans opened/closed within this line.
    const tagRe = /<(\/?)span([^>]*)>/g;
    let m: RegExpExecArray | null;
    while ((m = tagRe.exec(part)) !== null) {
      if (m[1] === "/") {
        openTags.pop();
      } else {
        openTags.push(`<span${m[2]}>`);
      }
    }
    const suffix = "</span>".repeat(openTags.length);
    out.push(prefix + part + suffix);
  }
  while (out.length < lines.length) out.push("");
  return out;
}

const ENTITY_RE = /&(?:amp|lt|gt|quot|#x27|#39|#(\d+)|#x([0-9a-fA-F]+));/g;
function decodeLength(text: string): number {
  return text.replace(ENTITY_RE, "x").length;
}

/** Builds CodeMirror mark decorations from highlight.js HTML over `docText`. */
function buildDecorations(docText: string, baseOffset: number, lang: string): DecorationSet {
  const builder = new RangeSetBuilder<Decoration>();
  if (!docText || !hljs.getLanguage(lang)) return builder.finish();
  let html: string;
  try {
    html = hljs.highlight(docText, { language: lang, ignoreIllegals: true }).value;
  } catch {
    return builder.finish();
  }

  // Parse nested <span class="..."> tokens into flat non-overlapping leaf ranges.
  const stack: string[] = [];
  const tokenRe = /<span class="([^"]+)">|<\/span>|([^<]+)/g;
  let pos = baseOffset;
  let m: RegExpExecArray | null;
  while ((m = tokenRe.exec(html)) !== null) {
    if (m[1] !== undefined) {
      stack.push(m[1]);
    } else if (m[0] === "</span>") {
      stack.pop();
    } else if (m[2] !== undefined) {
      const len = decodeLength(m[2]);
      if (len > 0 && stack.length > 0) {
        const cls = stack.join(" ");
        builder.add(pos, pos + len, Decoration.mark({ class: cls }));
      }
      pos += len;
    }
  }
  return builder.finish();
}

const MAX_FULL_HIGHLIGHT_CHARS = 120_000;

/**
 * CodeMirror extension that applies highlight.js token classes (`.hljs-*`)
 * using Tilde's theme CSS variables (`--syn-*`), with zero extra grammar deps.
 */
export function hljsCodeMirrorPlugin(lang: string | null): Extension {
  if (!lang || !hljs.getLanguage(lang)) return [];
  return ViewPlugin.fromClass(
    class {
      decorations: DecorationSet;
      constructor(view: EditorView) {
        this.decorations = this.compute(view);
      }
      update(update: ViewUpdate) {
        if (update.docChanged || update.viewportChanged) {
          this.decorations = this.compute(update.view);
        }
      }
      compute(view: EditorView): DecorationSet {
        const len = view.state.doc.length;
        if (len <= MAX_FULL_HIGHLIGHT_CHARS) {
          return buildDecorations(view.state.doc.toString(), 0, lang);
        }
        // For huge files, highlight only the visible viewport slice.
        const { from, to } = view.viewport;
        const startLine = view.state.doc.lineAt(from);
        const endLine = view.state.doc.lineAt(to);
        return buildDecorations(view.state.sliceDoc(startLine.from, endLine.to), startLine.from, lang);
      }
    },
    { decorations: (v) => v.decorations },
  );
}
