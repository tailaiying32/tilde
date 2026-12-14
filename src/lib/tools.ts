// How tool calls are worded and summarised in the chat.
// Tool names and input fields here are Claude Code's; unknown tools fall back
// to their own name, so a new tool never breaks the view.

import { DOC_FILE } from "./paths";

export type ToolCall = {
  toolId: string;
  name: string;
  input: unknown;
  /** Undefined while the tool is still running. */
  result?: string;
  isError?: boolean;
  /** The user denied it, or it was cancelled while waiting for an answer. */
  declined?: boolean;
  /** Pictures its result handed the agent, kept by the core. */
  images?: { n: number; media_type: string }[];
  /** For a read of an earlier chat: that chat's title, once the read is back. */
  chatTitle?: string;
};

export type DiffLine = { sign: "+" | "-"; text: string };

function field(input: unknown, key: string): string {
  if (input && typeof input === "object" && key in input) {
    const value = (input as Record<string, unknown>)[key];
    if (typeof value === "string") return value;
  }
  return "";
}

const fileName = (path: string) => path.split(/[\\/]/).pop() || path;
const clip = (text: string, max: number) => (text.length > max ? text.slice(0, max - 1) + "…" : text);
const firstLine = (text: string) => text.split("\n")[0];

function host(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

/**
 * A tool's name as the app calls it today. The app's own tool groups were
 * `harness_*` before it was renamed (2026-11-21), and chats saved then hold
 * those names: read as the new ones, their lines keep their wording and links.
 */
export function currentToolName(name: string): string {
  return name.startsWith("mcp__harness_") ? `mcp__tilde_${name.slice("mcp__harness_".length)}` : name;
}

/** The side panel's browser, driven by Claude (see browser.rs). */
const BROWSER = "mcp__tilde_browser__";

function browserWording(tool: string, input: unknown): [string, string, string] {
  const target = clip(field(input, "text") || field(input, "selector"), 30);
  switch (tool) {
    case "open": {
      const url = field(input, "url").replace(/^https?:\/\//, "");
      const where = input && typeof input === "object" && (input as Record<string, unknown>).new_tab === true ? " in a new tab" : "";
      return [`opened ${url}${where}`, `Opening ${url}${where}`, `open ${url}${where}`];
    }
    case "tabs":
      return [`listed the browser's tabs`, `Listing the browser's tabs`, `list the browser's tabs`];
    case "close": {
      const tab = field(input, "tab");
      return [`closed browser tab ${tab}`, `Closing browser tab ${tab}`, `close browser tab ${tab}`];
    }
    case "read":
      return [`read the page`, `Reading the page`, `read the page`];
    case "click":
      return [`clicked ${target}`, `Clicking ${target}`, `click ${target}`];
    case "type":
      return [`typed into the page`, `Typing into the page`, `type into the page`];
    case "console":
      return [`checked the page's console`, `Checking the page's console`, `check the page's console`];
    case "run":
      return [`ran a script in the page`, `Running a script in the page`, `run a script in the page`];
    case "screenshot":
      return [`looked at the page`, `Looking at the page`, `look at the page`];
    case "resize": {
      const raw = input && typeof input === "object" ? (input as Record<string, unknown>).width : 0;
      const width = typeof raw === "number" ? raw : 0;
      const what = width > 0 ? `${Math.round(width)} px wide` : `the panel's width`;
      return [`set the page to ${what}`, `Setting the page to ${what}`, `set the page to ${what}`];
    }
    default:
      return [`used the browser`, `Using the browser`, `use the browser`];
  }
}

/** The project's terminal in the side panel, which Claude can read (see terminal.rs). */
const TERMINAL = "mcp__tilde_terminal__";

function terminalWording(tool: string, input: unknown): [string, string, string] {
  if (tool === "tabs") return [`looked at the terminal tabs`, `Looking at the terminal tabs`, `look at the terminal tabs`];
  const tab = clip(field(input, "tab"), 30);
  const what = tab ? `terminal ${tab}` : "the terminal";
  return [`read ${what}`, `Reading ${what}`, `read ${what}`];
}

/** The project's earlier chats, which an agent can search and read (see chats.rs). */
const CHATS = "mcp__tilde_chats__";

/** The app's worktree tool, how every agent asks for a worktree (see sessions/worktrees.rs). */
const WORKTREE = "mcp__tilde_worktree__ask";
const NEW_CHATS = "mcp__tilde_new_chats__start";
/** How a side chat's agent asks to become a chat of its own (see side_chat.rs). */
const SIDE_MOVE = "mcp__tilde_side__move";

/** Which of the earlier-chats tools a call is ("search", "recent", "read"), or "" for another tool. */
export const chatsTool = (tool: ToolCall) => (tool.name.startsWith(CHATS) ? tool.name.slice(CHATS.length) : "");

function chatsWording(tool: ToolCall): [string, string, string] {
  const { input } = tool;
  switch (chatsTool(tool)) {
    case "search": {
      const what = `chats for “${clip(field(input, "query"), 40)}”`;
      return [`searched ${what}`, `Searching ${what}`, `search ${what}`];
    }
    case "recent":
      return [`listed recent chats`, `Listing recent chats`, `list recent chats`];
    case "read": {
      const chat = tool.chatTitle ? `chat “${clip(tool.chatTitle, 50)}”` : "a chat";
      const doc = field(input, "doc");
      const what = doc ? `${clip(doc, 40)} from ${chat}` : chat;
      return [`read ${what}`, `Reading ${what}`, `read ${what}`];
    }
    default:
      return [`looked at earlier chats`, `Looking at earlier chats`, `look at earlier chats`];
  }
}

/** One chat in what `search` and `recent` hand back (see `chat_line` in chats.rs). */
export type ChatLine = { id: string; age: string; title: string; about: string };

/**
 * The lines of a search or a list of recent chats: each chat as its parts,
 * and any other line (a match's words, a count of the rest) as plain text.
 */
export function chatLines(result: string): (ChatLine | string)[] {
  return result
    .trimEnd()
    .split("\n")
    .map((line) => {
      const chat = line.match(/^(\S{1,8})  (.+?)  (.+)  \(([^()]*)\)$/);
      return chat ? { id: chat[1], age: chat[2], title: chat[3], about: chat[4] } : line.trim();
    });
}

/** [past tense, present tense, "to ..." form], each followed by what it acted on. */
function wording(tool: ToolCall): [string, string, string] {
  const { name, input } = tool;
  if (name.startsWith(BROWSER)) return browserWording(name.slice(BROWSER.length), input);
  if (name.startsWith(TERMINAL)) return terminalWording(name.slice(TERMINAL.length), input);
  if (name.startsWith(CHATS)) return chatsWording(tool);
  const file = fileName(field(input, "file_path") || field(input, "notebook_path"));
  const pattern = clip(field(input, "pattern"), 30);
  const query = clip(field(input, "query"), 30);
  const site = host(field(input, "url"));
  switch (name) {
    case "Read":
      return [`read ${file}`, `Reading ${file}`, `read ${file}`];
    case "Edit":
    case "MultiEdit":
    case "NotebookEdit":
      return [`edited ${file}`, `Editing ${file}`, `edit ${file}`];
    case "Write":
      return [`wrote ${file}`, `Writing ${file}`, `write ${file}`];
    case "Delete":
      return [`deleted ${file}`, `Deleting ${file}`, `delete ${file}`];
    case "Move":
      return [`moved ${file}`, `Moving ${file}`, `move ${file}`];
    case "Bash": {
      const command = clip(firstLine(field(input, "command")), 40);
      return [`ran ${command}`, `Running ${command}`, `run ${command}`];
    }
    case "Grep":
      return [`searched for ${pattern}`, `Searching for ${pattern}`, `search for ${pattern}`];
    case "Glob":
      return [`listed ${field(input, "pattern")}`, `Listing ${field(input, "pattern")}`, `list ${field(input, "pattern")}`];
    case "WebFetch":
      return [`fetched ${site}`, `Fetching ${site}`, `fetch ${site}`];
    case "WebSearch":
      return [`searched the web for ${query}`, `Searching the web`, `search the web for ${query}`];
    case "Task":
    case "Agent":
      return [`ran a subagent`, `Running a subagent`, `run a subagent`];
    case "TodoWrite":
    case "TaskUpdate":
      return [`updated its task list`, `Updating its task list`, `update its task list`];
    // Claude Code 2.1.3xx keeps its task list with these instead of TodoWrite.
    case "TaskCreate":
      return [`added a task`, `Adding a task`, `add a task`];
    case "TaskList":
    case "TaskGet":
      return [`checked its task list`, `Checking its task list`, `check its task list`];
    case "ExitPlanMode":
      return [`presented a plan`, `Presenting a plan`, `present a plan`];
    case "AskUserQuestion":
      return [`asked a question`, `Asking a question`, `ask a question`];
    case "ToolSearch":
      return [`looked up a tool`, `Looking up a tool`, `look up a tool`];
    // The app's worktree tool, and Claude Code's own one in older chats.
    case WORKTREE:
    case "EnterWorktree":
      return [`asked for a worktree`, `Asking for a worktree`, `ask for a worktree`];
    case NEW_CHATS:
      return [`asked to start chats`, `Asking to start chats`, `ask to start chats`];
    case SIDE_MOVE:
      return [`asked to move to the sidebar`, `Asking to move to the sidebar`, `ask to move to the sidebar`];
    default:
      return [`used ${name}`, `Using ${name}`, `use ${name}`];
  }
}

/** Tools whose output is shown when a folded run is opened. Errors always are. */
export const showsOutput = (tool: ToolCall) =>
  !tool.declined &&
  (Boolean(tool.isError) ||
    ["Bash", "Grep", "Glob", "WebSearch"].includes(tool.name) ||
    // The chats a search found: each can be opened, or picked for the agent.
    ["search", "recent"].includes(chatsTool(tool)));

/** Plans, questions and worktree requests have their own card, which says how they went. */
const hasOwnCard = (tool: ToolCall) =>
  ["ExitPlanMode", "AskUserQuestion", WORKTREE, "EnterWorktree", NEW_CHATS, SIDE_MOVE].includes(tool.name);

/** True when the call never ran because the user said no. */
export const skipped = (tool: ToolCall) => Boolean(tool.declined) && !hasOwnCard(tool);

/** "ran npm test" becomes "skipped npm test": the verb is swapped for "skipped". */
export function past(tool: ToolCall): string {
  const text = wording(tool)[0];
  return skipped(tool) ? text.replace(/^\S+/, "skipped") : text;
}
export const present = (tool: ToolCall) => wording(tool)[1];

/**
 * True while the call waits for the user to allow it. Plans and questions
 * don't count: showing their card is the call.
 */
export const awaitsAnswer = (tool: ToolCall) => tool.result === undefined && !hasOwnCard(tool);

/** "waiting to run npm test": for a call that hasn't been allowed yet. */
export const pending = (tool: ToolCall) => `waiting to ${wording(tool)[2]}`;

/** A path as seen from the project folder, when it is inside it. */
function relative(path: string, root: string): string {
  const base = root.replace(/[\\/]$/, "");
  if (base && path.startsWith(base) && /[\\/]/.test(path.charAt(base.length))) {
    return path.slice(base.length + 1);
  }
  return path;
}

/** One line naming the call in full, for an opened run. `root` is the project folder. */
export function title(tool: ToolCall, root = ""): { verb: string; target: string } {
  const { name, input } = tool;
  const chats = chatsTool(tool);
  if (chats) {
    const target = chats === "read" ? [tool.chatTitle || field(input, "id"), field(input, "doc")].filter(Boolean).join(" · ") : field(input, "query");
    return { verb: `chats ${chats}`, target };
  }
  const target =
    relative(field(input, "file_path") || field(input, "notebook_path"), root) ||
    firstLine(field(input, "command")) ||
    field(input, "pattern") ||
    field(input, "url") ||
    field(input, "query") ||
    field(input, "description");
  return { verb: name, target };
}

/** Removed and added lines of an edit, or null if this call isn't one. */
export function diffLines(tool: ToolCall): DiffLine[] | null {
  const { name, input } = tool;
  // A final newline is not an extra line.
  const lines = (text: string, sign: "+" | "-"): DiffLine[] =>
    text === "" ? [] : text.replace(/\n$/, "").split("\n").map((line) => ({ sign, text: line }));

  if (name === "Edit") {
    return [...lines(field(input, "old_string"), "-"), ...lines(field(input, "new_string"), "+")];
  }
  if (name === "MultiEdit" && input && typeof input === "object" && "edits" in input) {
    const edits = (input as { edits: unknown }).edits;
    if (!Array.isArray(edits)) return null;
    return edits.flatMap((edit) => [
      ...lines(field(edit, "old_string"), "-"),
      ...lines(field(edit, "new_string"), "+"),
    ]);
  }
  if (name === "Write") return lines(field(input, "content"), "+");
  return null;
}

/** Lines added and removed across a run of calls. */
export function editCounts(tools: ToolCall[]): { added: number; removed: number } {
  let added = 0;
  let removed = 0;
  for (const tool of tools) {
    if (tool.declined) continue; // nothing was written
    for (const line of diffLines(tool) ?? []) {
      if (line.sign === "+") added++;
      else removed++;
    }
  }
  return { added, removed };
}

// ---- The side panel: plans and the documents a chat wrote ----

/** The doc (a markdown or HTML file) a call writes or edits, or "" if it isn't one. */
export function docPath(tool: ToolCall): string {
  if (!["Write", "Edit", "MultiEdit"].includes(tool.name)) return "";
  const path = field(tool.input, "file_path");
  return DOC_FILE.test(path) ? path : "";
}

/**
 * A document's text after a call that wrote or edited it. `before` is what it
 * held, when the chat has seen it written. Null means the text can't be told:
 * an edit to a file this chat never wrote in full.
 */
export function textAfter(tool: ToolCall, before: string | undefined): string | null {
  const { name, input } = tool;
  if (name === "Write") return field(input, "content");
  if (before === undefined) return null;
  // Not String.replace with a string: "$" in the new text would be read as a pattern.
  const apply = (text: string, edit: unknown): string => {
    const from = field(edit, "old_string");
    const to = field(edit, "new_string");
    if (!from) return text;
    if ((edit as { replace_all?: unknown })?.replace_all === true) return text.split(from).join(to);
    const at = text.indexOf(from);
    return at < 0 ? text : text.slice(0, at) + to + text.slice(at + from.length);
  };
  if (name === "Edit") return apply(before, input);
  if (name === "MultiEdit") {
    const edits = (input as { edits?: unknown })?.edits;
    return Array.isArray(edits) ? edits.reduce(apply, before) : before;
  }
  return null;
}

/** A plan request's text, and the file Claude Code keeps the plan in. */
export function planOf(input: unknown): { text: string; path: string } {
  return { text: field(input, "plan"), path: field(input, "planFilePath") };
}

/** A file's name without its folders. */
export const baseName = fileName;
