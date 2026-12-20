// A stand-in for the core, so the window can be looked at in a plain browser
// with sample data: `npm run dev`, then open /preview.html. For working on the
// look only. It is not part of the built app (the build starts from index.html).

import { mount } from "svelte";
import { dropFiles, type AgentEvent, type AgentId, type PrInfo, type ProjectRow, type SessionRow } from "./lib/ipc";
import App from "./App.svelte";
import MenubarApp from "./lib/menubar/MenubarApp.svelte";
import { docTitle, isBlankDoc, isUntitled, NEW_DOC, pageTitle } from "./lib/state/docTitle";
import { folderOf, isPage } from "./lib/paths";

type Callback = (message: unknown) => void;
const callbacks = new Map<number, Callback>();
let nextCallback = 1;
let channel = 0;
let index = 0;

/** Delivers an event the way the core's channel does. */
function emit(session_id: string, event: AgentEvent) {
  callbacks.get(channel)?.({ message: { session_id, event }, index: index++ });
}

/** How many times the terminal command was installed. */
let cliTries = 0;

/** The user's preferences file. */
let preferences = "# Working preferences\n\n- Be brief.\n- Ask before anything hard to undo.\n";

// Each chat's browser tabs, as the core keeps them.
type PreviewBrowserTab = { id: string; url: string; title: string; loading: boolean; width: number | null; height: number | null; mobile: boolean };
type PreviewTabs = { tabs: PreviewBrowserTab[]; shown: string | null; next: number };
const browsers = new Map<string, PreviewTabs>([
  ["planning", { tabs: [{ id: "1", url: "http://localhost:5173/", title: "My app", loading: false, width: null, height: null, mobile: false }], shown: "1", next: 1 }],
]);
function browserOf(chat: string): PreviewTabs {
  let pages = browsers.get(chat);
  if (!pages) browsers.set(chat, (pages = { tabs: [], shown: null, next: 0 }));
  return pages;
}
function newBrowserTab(chat: string): string {
  const pages = browserOf(chat);
  const id = String(++pages.next);
  pages.tabs.push({ id, url: "", title: "", loading: false, width: null, height: null, mobile: false });
  pages.shown = id;
  return id;
}
function emitBrowser(chat: string) {
  const pages = browserOf(chat);
  emit(chat, { kind: "browser_tabs", tabs: pages.tabs.map((t) => ({ ...t })), shown: pages.shown });
}

const home = "/Users/you";
const now = Date.now();
const part = (number: number, state: PrInfo["state"], branch: string): PrInfo => ({
  number,
  state,
  url: `https://github.com/you/tilde/pull/${number}`,
  head: "abc",
  branch,
});
const row = (
  id: string,
  project_path: string,
  title: string,
  minutesAgo: number,
  branch: string | null = null,
  // One state makes a single pull request for `branch`; a list is used as given.
  pr: PrInfo["state"] | PrInfo[] | null = null,
): SessionRow => ({
  id,
  project_path,
  title,
  mode: "default",
  model: "default",
  effort: "default",
  agent_session_id: "agent-" + id,
  last_used_at: now - minutesAgo * 60_000,
  work_path: branch ? `${home}/Library/Application Support/Tilde/worktrees/${id}` : null,
  branch,
  wt_status: branch ? "live" : null,
  prs: !pr ? [] : typeof pr === "string" ? [part(40 + minutesAgo, pr, branch ?? "")] : pr,
  trashed_at: null,
  agent: "claude-code",
  pinned_at: null,
});

/** A task split into pull requests: one landed, two open, the last built on the second. */
const split = [
  part(61, "merged", "tilde/split-task-part-1"),
  part(62, "open", "tilde/split-task-part-2"),
  part(63, "open", "tilde/split-task-part-3"),
];

/** The app's own skills, for Settings. */
let skills = [
  {
    name: "update-kb",
    description:
      "Assess and draft updates to the public knowledge base for customer-visible product changes. Use while implementing, reviewing, or finishing a ticket, pull request, or code change.",
  },
  { name: "local-qa", description: "Click through the app locally before a review." },
];

/** Chats in the trash, for the sidebar's trash list. */
let trash: SessionRow[] = [
  { ...row("trashed1", `${home}/code/tilde`, "Try a blur on the side panel", 4000), trashed_at: now - 3 * 86_400_000 },
  { ...row("trashed2", `${home}/code/tilde`, "Old spike: Electron comparison", 9000, "tilde/old-spike-1a2b3c"), trashed_at: now - 29.5 * 86_400_000 },
];

/** The git section's stand-in state: a branch with edits, never pushed. */
const previewGit = {
  branch: "tilde/bump-dependencies-5e6f7a",
  base: "main",
  changed: 3,
  has_remote: true,
  upstream: false,
  ahead: 1,
  behind: 2,
  behind_upstream: 1,
  merging: false,
  clashes: [] as string[],
  unmerged: 1,
  head: "a1b2c3d",
  last_subject: "Bump dependencies",
  github: true,
};


/** The git section's state for one sample chat. */
function previewGitOf(sessionId: string) {
  // A chat with a pull request is past committing and pushing: the next step is merge.
  const s = projects.flatMap((p) => p.sessions).find((s) => s.id === sessionId);
  if (s?.prs.length) {
    // A merged one has landed: same head, nothing left to merge.
    const merged = s.prs.find((pr) => pr.state === "merged" && !s.prs.some((p) => p.state === "open" || p.state === "draft"));
    const head = merged ? merged.head : previewGit.head;
    return { ...previewGit, branch: s.branch, changed: 0, ahead: 0, behind_upstream: 0, upstream: true, head, unmerged: merged ? 0 : 1, behind: merged ? 3 : 2 };
  }
  return { ...previewGit };
}

let previewMtime = Date.now();
const previewFiles = new Map<string, string>([
  [
    "src/lib/diff/timer.ts",
    `export const IDLE_SECONDS = 300;\n\nexport function scheduleClose(id: string, ms = IDLE_SECONDS * 1000): number {\n  if (ms <= 0) return 0;\n  return window.setTimeout(() => closeSession(id), ms);\n}\n\nexport function cancelClose(handle: number): void {\n  clearTimeout(handle);\n}\n`,
  ],
  [
    "src-tauri/src/diff.rs",
    `pub fn snapshot_tree(dir: &Path) -> Result<String, String> {\n    let top = repo_top(dir)?;\n    let tree = write_temp_index(&top)?;\n    Ok(tree)\n}\n`,
  ],
]);

/** The sample diff, with its first file moved 20 lines down and, asked for
    whole, the unchanged lines above and below it filled in. */
function previewDiffOf(scope: { kind: string }, whole = false) {
  const diff = previewDiffAt(scope);
  const file = diff.files[0];
  const hunk = file.hunks[0];
  const SHIFT = 20;
  const lines = hunk.lines.map((l) => ({
    ...l,
    old_line: l.old_line === null ? null : l.old_line + SHIFT,
    new_line: l.new_line === null ? null : l.new_line + SHIFT,
  }));
  const plain = (n: number, from: number) =>
    Array.from({ length: n }, (_, i) => ({
      kind: "context",
      old_line: from + i,
      new_line: from + i + (from > SHIFT ? 2 : 0),
      text: `// unchanged line ${from + i}`,
    }));
  const all = whole ? [...plain(SHIFT, 1), ...lines, ...plain(6, SHIFT + 8)] : lines;
  file.hunks[0] = {
    ...hunk,
    header: `@@ -${whole ? 1 : SHIFT + 1},${whole ? 33 : 7} +${whole ? 1 : SHIFT + 1},${whole ? 35 : 9} @@ export const IDLE_SECONDS`,
    old_start: whole ? 1 : SHIFT + 1,
    old_count: whole ? 33 : 7,
    new_start: whole ? 1 : SHIFT + 1,
    new_count: whole ? 35 : 9,
    lines: all as typeof hunk.lines,
  };
  return diff;
}

function previewDiffAt(scope: { kind: string }) {
  const kind = scope?.kind ?? "uncommitted";
  return {
    scope: kind,
    base_label: kind === "branch" ? "main" : null,
    // An earlier turn's changes can only be read.
    editable: kind !== "turn",
    total_added: 9,
    total_removed: 3,
    files: [
      {
        path: "src/lib/diff/timer.ts",
        old_path: null,
        status: "modified",
        binary: false,
        large: false,
        added: 4,
        removed: 2,
        file_mtime_ms: previewMtime,
        hunks: [
          {
            header: "@@ -1,7 +1,9 @@ export const IDLE_SECONDS",
            old_start: 1,
            old_count: 7,
            new_start: 1,
            new_count: 9,
            lines: [
              { kind: "context", old_line: 1, new_line: 1, text: "export const IDLE_SECONDS = 300;" },
              { kind: "context", old_line: 2, new_line: 2, text: "" },
              { kind: "del", old_line: 3, new_line: null, text: "export function scheduleClose(id: string): number {" },
              { kind: "del", old_line: 4, new_line: null, text: "  return window.setTimeout(() => closeSession(id), 300_000);" },
              { kind: "add", old_line: null, new_line: 3, text: "export function scheduleClose(id: string, ms = IDLE_SECONDS * 1000): number {" },
              { kind: "add", old_line: null, new_line: 4, text: "  if (ms <= 0) return 0;" },
              { kind: "add", old_line: null, new_line: 5, text: "  return window.setTimeout(() => closeSession(id), ms);" },
              { kind: "context", old_line: 5, new_line: 6, text: "}" },
              { kind: "context", old_line: 6, new_line: 7, text: "" },
              { kind: "add", old_line: null, new_line: 8, text: "export function cancelClose(handle: number): void {" },
              { kind: "context", old_line: 7, new_line: 9, text: "  clearTimeout(handle);" },
            ],
          },
        ],
      },
      {
        path: "src-tauri/src/diff.rs",
        old_path: null,
        status: "added",
        binary: false,
        large: false,
        added: 5,
        removed: 0,
        file_mtime_ms: previewMtime,
        hunks: [
          {
            header: "@@ -0,0 +1,5 @@",
            old_start: 0,
            old_count: 0,
            new_start: 1,
            new_count: 5,
            lines: [
              { kind: "add", old_line: null, new_line: 1, text: "pub fn snapshot_tree(dir: &Path) -> Result<String, String> {" },
              { kind: "add", old_line: null, new_line: 2, text: "    let top = repo_top(dir)?;" },
              { kind: "add", old_line: null, new_line: 3, text: "    let tree = write_temp_index(&top)?;" },
              { kind: "add", old_line: null, new_line: 4, text: "    Ok(tree)" },
              { kind: "add", old_line: null, new_line: 5, text: "}" },
            ],
          },
        ],
      },
    ],
  };
}

let projects: ProjectRow[] = [
  {
    id: "p1",
    path: `${home}/code/tilde`,
    sessions: [
      row("planning", `${home}/code/tilde`, "Idle timeout for chat processes", 1),
      row("agents", `${home}/code/tilde`, "Find where idle chats get closed", 1.2),
      row("images", `${home}/code/tilde`, "Settings list cut off", 1.5),
      row("saved", `${home}/code/tilde`, "Add a sidebar with saved chats", 2, "tilde/add-a-sidebar-9f2c1e", "open"),
      row("working", `${home}/code/tilde`, "Why is the idle timer late when hidden?", 9, "tilde/idle-timer-late-4be0a1"),
      row("waiting", `${home}/code/tilde`, "Bump dependencies and run the tests", 30),
      { ...row("site", `${home}/code/tilde`, "Docs sidebar like Stripe's", 40), pinned_at: now - 86_400_000 },
      row("command", `${home}/code/tilde`, "Clear the stale build cache", 45),
      row("unseen", `${home}/code/tilde`, "Tidy the footer so it stays on one line", 55, "tilde/tidy-the-footer-77d3aa", "merged"),
      row("looks", `${home}/code/tilde`, "Move the idle timer to the core", 70, "tilde/idle-timer-core-c01d5e", "draft"),
      row("split", `${home}/code/tilde`, "Several pull requests per chat", 80, "tilde/split-task-part-3", split),
      row("landed", `${home}/code/tilde`, "Rename the settings keys", 90, null, [
        part(71, "merged", "tilde/rename-keys-1"),
        part(72, "closed", "tilde/rename-keys-2"),
        part(73, "closed", "tilde/rename-keys-3"),
      ]),
      row("dropped", `${home}/code/tilde`, "Try a native menu bar", 95, null, [
        part(74, "closed", "tilde/native-menu-1"),
        part(75, "closed", "tilde/native-menu-2"),
      ]),
      // Past the sidebar's cap of eight: hidden behind "more", except the
      // one with an open pull request.
      row("old1", `${home}/code/tilde`, "Pick a monospace font", 2000),
      row("old2", `${home}/code/tilde`, "Check memory against the desktop app", 3000),
      row("oldpr", `${home}/code/tilde`, "Windows build script", 3500, "tilde/windows-build-5e6f7a", "open"),
      row("old3", `${home}/code/tilde`, "First window", 5000),
      row("old4", `${home}/code/tilde`, "Font size setting", 5200),
      row("old5", `${home}/code/tilde`, "Theme list: twenty palettes", 5400),
      row("old6", `${home}/code/tilde`, "Keep a chat process alive briefly", 5600),
      row("old7", `${home}/code/tilde`, "Resume by session ID", 5800),
      row("old8", `${home}/code/tilde`, "Sign-in card when login fails", 6000),
      row("old9", `${home}/code/tilde`, "Trash and purge after 30 days", 6200),
      row("old10", `${home}/code/tilde`, "Code block tint per theme", 6400),
      row("old11", `${home}/code/tilde`, "Tool calls folded into one line", 6600),
      row("old12", `${home}/code/tilde`, "Window buttons in the sidebar", 6800),
      row("old13", `${home}/code/tilde`, "Native picker for folders", 7000),
    ],
  },
  {
    id: "p2",
    path: `${home}/code/a-rather-long-folder-name/website`,
    sessions: [
      row("old1", `${home}/code/a-rather-long-folder-name/website`, "Fix the broken image links on the pricing page", 600, "tilde/fix-the-broken-image-0aa1b2", "closed"),
      row("old2", `${home}/code/a-rather-long-folder-name/website`, "Draft the launch post", 2000),
      row("long", `${home}/code/a-rather-long-folder-name/website`, "A very long chat (300 turns)", 3000),
    ],
  },
  // A project whose folder was moved or renamed: dim, with "locate" to point at where it is now.
  {
    id: "p3",
    path: `${home}/code/old-notes-app`,
    missing: true,
    sessions: [row("moved", `${home}/code/old-notes-app`, "Sync notes between devices", 9000)],
  },
];

const text = (message_id: string, body: string): AgentEvent => ({
  kind: "assistant_block",
  message_id,
  block: { type: "text", text: body },
  parent_tool_id: null,
});
const tool = (tool_id: string, name: string, input: unknown): AgentEvent => ({
  kind: "assistant_block",
  message_id: "m-" + tool_id,
  block: { type: "tool_call", tool_id, name, input },
  parent_tool_id: null,
});
const result = (tool_id: string, content: string, is_error = false): AgentEvent => ({
  kind: "tool_result",
  tool_id,
  content,
  is_error,
  parent_tool_id: null,
});
const ended: AgentEvent = { kind: "turn_ended", ok: true, duration_ms: 4200 };

/** A subagent's step: a tool call or text under the main chat's tool call `parent`. */
const sub = (parent: string, tool_id: string, name: string, input: unknown): AgentEvent => ({
  kind: "assistant_block",
  message_id: "m-" + tool_id,
  block: { type: "tool_call", tool_id, name, input },
  parent_tool_id: parent,
});
const subSaid = (parent: string, body: string): AgentEvent => ({
  kind: "assistant_block",
  message_id: "t-" + parent + body.length,
  block: { type: "text", text: body },
  parent_tool_id: parent,
});
const subResult = (parent: string, tool_id: string, content: string): AgentEvent => ({
  kind: "tool_result",
  tool_id,
  content,
  is_error: false,
  parent_tool_id: parent,
});

/** A long turn with subagents, for chat info: one finished, one failed, one
    still running (played live after the chat opens, see load_session). */
const agentsChat: AgentEvent[] = [
  // An earlier turn's batch, finished, so the page has more than one to fold.
  { kind: "user_message", text: "Why does the app use so much memory with a lot of chats open?" },
  { kind: "session_started", agent_session_id: "agent-agents", model: "claude-fable-5-2", mode: "auto" },
  tool("e1", "Agent", { description: "Measure memory per chat", prompt: "Open five chats and measure each process's memory." }),
  { kind: "batch_titled", tool_id: "e1", title: "Looking into memory use" },
  sub("e1", "e1a", "Bash", { command: "ps -o pid,rss,command | grep claude" }),
  subResult("e1", "e1a", "4412  268144  claude --output-format stream-json"),
  result("e1", "About 260 MB per chat, idle or not."),
  tool("e2", "Agent", { description: "Check for leaks in the panel", prompt: "Look for listeners the side panel never removes." }),
  sub("e2", "e2a", "Grep", { pattern: "addEventListener", path: "src/lib/panel" }),
  subResult("e2", "e2a", "PanelBar.svelte:41  window.addEventListener(\"keydown\", onKey)"),
  result("e2", "No leaks: every listener is removed when its view closes."),
  ended,
  { kind: "user_message", text: "Chats I've walked away from should stop using memory. Find every place a chat's process is closed, and measure an idle chat." },
  tool("k1", "TaskCreate", { subject: "Find where chats close", description: "" }),
  result("k1", "Task #1 created successfully: Find where chats close"),
  tool("k2", "TaskCreate", { subject: "Measure an idle chat", description: "" }),
  result("k2", "Task #2 created successfully: Measure an idle chat"),
  tool("k3", "TaskCreate", { subject: "Write the plan", description: "" }),
  result("k3", "Task #3 created successfully: Write the plan"),
  tool("k4", "TaskUpdate", { taskId: "1", status: "completed" }),
  result("k4", "Updated task #1 status"),
  tool("k5", "TaskUpdate", { taskId: "2", status: "in_progress" }),
  result("k5", "Updated task #2 status"),
  text("a1", "Two things can run at once here, so I'll hand them to subagents."),
  tool("ag1", "Agent", {
    description: "find where chats close",
    prompt: "Find every place a chat's Claude Code process is closed or killed in src-tauri, and what triggers each. Report file and line for each.",
    subagent_type: "Explore",
  }),
  { kind: "task_started", task_id: "t1", tool_id: "ag1", description: "find where chats close", agent_type: "Explore", background: true },
  result("ag1", "Async agent launched successfully."),
  { kind: "batch_titled", tool_id: "ag1", title: "Tracing how chats close" },
  sub("ag1", "s1", "Grep", { pattern: "kill|close_idle|shutdown", path: "src-tauri" }),
  subResult("ag1", "s1", "sessions.rs:512   fn close_idle(&self, id: &SessionId)\nsessions.rs:688   child.kill().await\nterminal.rs:97    fn shutdown_all(&mut self)"),
  sub("ag1", "s2", "Read", { file_path: `${home}/code/tilde/src-tauri/src/sessions.rs` }),
  subResult("ag1", "s2", ""),
  subSaid("ag1", "`close_idle` is the only timer path. The kill at 688 is for quit."),
  sub("ag1", "s3", "Read", { file_path: `${home}/code/tilde/src-tauri/src/terminal.rs` }),
  subResult("ag1", "s3", ""),
  subSaid("ag1", "Chats close in two places: `close_idle` (sessions.rs:512) after the idle timer, and `child.kill()` (sessions.rs:688) on quit. Terminals close their own shells separately."),
  { kind: "task_ended", task_id: "t1", tool_id: "ag1", status: "completed", summary: "Chats close in two places: `close_idle` (sessions.rs:512) after the idle timer, and `child.kill()` (sessions.rs:688) on quit. Terminals close their own shells separately.", duration_ms: 108000, total_tokens: 21_799 },
  tool("ag3", "Agent", { description: "run session tests", prompt: "Run the session black-box tests and report failures." }),
  sub("ag3", "s9", "Bash", { command: "cargo test sessions::tests" }),
  subResult("ag3", "s9", "test black_box::idle_closes ... FAILED\nerror: test failed"),
  result("ag3", "cargo test exited 101", true),
  { kind: "context_usage", used: 92_400, max: 200_000, parts: [
    { name: "Messages", tokens: 61_200 },
    { name: "System tools", tokens: 14_800 },
    { name: "Skills", tokens: 7_300 },
    { name: "System prompt", tokens: 3_500 },
    { name: "Memory files", tokens: 900 },
  ] },
];

/** The running subagent and a background command, sent live once the chat is open. */
function playAgents() {
  const say = (event: AgentEvent, after: number) => setTimeout(() => emit("agents", event), after);
  say({ kind: "status", state: "working" }, 50);
  say(tool("ag2", "Agent", {
    description: "measure an idle chat",
    prompt: "Build in release mode, open three chats, leave them idle, and measure each process's memory every minute for five minutes.",
  }), 100);
  say({ kind: "task_started", task_id: "t2", tool_id: "ag2", description: "measure an idle chat", agent_type: "general-purpose", background: true }, 120);
  say(result("ag2", "Async agent launched successfully."), 140);
  say({ kind: "background_work", running: 2, agents: 1, tasks: [
    { id: "b1", kind: "local_bash", description: "npm run dev" },
    { id: "t2", kind: "local_agent", description: "measure an idle chat" },
  ] }, 160);
  say(sub("ag2", "s5", "Bash", { command: "cargo build --release" }), 300);
  say(subResult("ag2", "s5", "   Compiling tilde v0.4.0\n    Finished `release` profile [optimized] target(s) in 1m 48s"), 600);
  say(sub("ag2", "s6", "Bash", { command: "ps -o pid,rss,command | grep claude" }), 800);
  say(subResult("ag2", "s6", "4412  268144  claude --output-format stream-json\n4419  259872  claude --output-format stream-json"), 1000);
  say(subSaid("ag2", "About 260 MB each at rest. Sampling once a minute to see whether it grows."), 1200);
  say(sub("ag2", "s7", "Bash", { command: "sleep 60 && ps -o rss -p 4412" }), 1400);
  say({ kind: "task_progress", task_id: "t2", tool_id: "ag2", description: "Running sleep 60 && ps -o rss -p 4412", tool_uses: 3, last_tool: "Bash", total_tokens: 14_200 }, 1450);
}

/** A chat where the agent asked for a worktree, waiting for the answer. */
const askingChat: AgentEvent[] = [
  { kind: "user_message", text: "Bump dependencies and run the tests." },
  { kind: "session_started", agent_session_id: "agent-waiting", model: "claude-fable-5-2", mode: "auto" },
  tool("w1", "Read", { file_path: `${home}/code/tilde/package.json` }),
  result("w1", "…"),
  tool("w2", "mcp__tilde_worktree__ask", { name: "bump dependencies" }),
  { kind: "worktree_ask", request_id: "wt-1", repo_root: `${home}/code/tilde`, tool_id: "w2", name: "bump dependencies" },
];

/** A chat waiting for a command to be allowed. For the sidebar's peek card. */
const commandChat: AgentEvent[] = [
  { kind: "user_message", text: "The build keeps using old files. Clear the cache." },
  { kind: "session_started", agent_session_id: "agent-command", model: "claude-fable-5-2", mode: "auto" },
  tool("c1", "Bash", { command: "ls dist/.cache | wc -l", description: "Count cached files" }),
  result("c1", "1824"),
  text("c2", "The cache holds 1,824 files and nothing clears it between builds. I'll remove it, then rebuild to check the output is fresh."),
  tool("c3", "Bash", { command: "rm -rf dist/.cache", description: "Remove the build cache" }),
  {
    kind: "approval_request",
    request_id: "command-r1",
    approval: "tool",
    tool_name: "Bash",
    title: "Remove the build cache",
    input: { command: "rm -rf dist/.cache" },
    tool_id: "c3",
    always_label: null,
  },
];

/** A chat that finished while another was open. */
const unseenChat: AgentEvent[] = [
  { kind: "user_message", text: "Tidy the footer so it stays on one line." },
  { kind: "session_started", agent_session_id: "agent-unseen", model: "claude-fable-5-2", mode: "auto" },
  text("u1", "Done. The footer stays on one line at every window width.\n\n- The two buttons no longer wrap; the update button takes the place of settings.\n- Checked at 720, 1000 and 1400 pixels wide.\n\nI did not touch the narrow layout, where the sidebar is hidden."),
  ended,
];

/** The sites each preview project lets the agent use. */
const previewSites = new Map<string, string[]>([
  [`${home}/code/tilde`, ["*.vercel.app", "docs.stripe.com"]],
  [`${home}/code/a-rather-long-folder-name/website`, []],
]);

/** A chat whose agent reached a site the project doesn't allow yet. */
const siteChat: AgentEvent[] = [
  { kind: "user_message", text: "Make our docs sidebar work like Stripe's." },
  { kind: "session_started", agent_session_id: "agent-site", model: "claude-fable-5-2", mode: "auto" },
  tool("s1", "mcp__tilde_browser__open", { url: "docs.stripe.com/payments" }),
  result("s1", "docs.stripe.com isn't one of the sites this project allows. The user is being asked whether you may use it. End your turn now. Their answer comes as your next message."),
  { kind: "site_ask", request_id: "site-1", site: "docs.stripe.com", url: "https://docs.stripe.com/payments" },
  ended,
];

/** A chat that moved to a worktree, then was put away and brought back. */
const movedChat: AgentEvent[] = [
  { kind: "user_message", text: "Why is the idle timer late when hidden?" },
  { kind: "session_started", agent_session_id: "agent-working", model: "claude-fable-5-2", mode: "auto" },
  tool("v1", "mcp__tilde_worktree__ask", { name: "idle timer late" }),
  { kind: "worktree_ask", request_id: "wt-2", repo_root: `${home}/code/tilde`, tool_id: "v1", name: "idle timer late" },
  { kind: "worktree_chosen", choice: "worktree" },
  { kind: "worktree_changed", status: "created", branch: "tilde/idle-timer-late-4be0a1" },
  result("v1", "The user is being asked whether to do this work in a new worktree. End your turn now and make no changes. Their answer comes as your next message."),
  text("v2", "Moved. The timer runs in the window, which the system slows down when hidden."),
  ended,
  { kind: "worktree_changed", status: "put_away", branch: "tilde/idle-timer-late-4be0a1" },
  { kind: "user_message", text: "Move it to the core then." },
  { kind: "worktree_changed", status: "restored", branch: "tilde/idle-timer-late-4be0a1" },
  text("v3", "Done: the core now times it."),
  ended,
  { kind: "user_message", text: "Split the follow-ups into separate chats." },
  tool("v4", "mcp__tilde_new_chats__start", { parts: [] }),
  { kind: "new_chats_ask", request_id: "nc-1", tool_id: "v4", from: "main", parts: [
    { title: "Idle timer in the core", summary: "Move the timer out of the window.", why: "The window is slowed down when hidden.", brief: "Move the idle timer from the window into the core.\n\n- Files: `src-tauri/src/sessions.rs`\n- Done when the tests pass." },
    { title: "Timer setting", summary: "A setting for the idle time.", why: "Users asked to change it.", brief: "Add an idle time setting to Settings.", agent: "cursor" },
  ] },
  result("v4", "The user is being asked whether to start these chats. End your turn now and make no changes."),
  ended,
  { kind: "new_chats_chosen", request_id: "nc-1", choice: "start" },
  {
    kind: "new_chats_started",
    request_id: "nc-1",
    chats: [
      { title: "Idle timer in the core", session_id: "preview-child-1", error: null },
      { title: "Timer setting", session_id: null, error: "Cursor couldn't be found" },
    ],
  },
  { kind: "user_message", text: "Now one more, branched off this chat." },
  tool("v5", "mcp__tilde_new_chats__start", { parts: [] }),
  { kind: "new_chats_ask", request_id: "nc-2", tool_id: "v5", from: "this_chat", parts: [
    { title: "Idle timer in the core", summary: "Move the timer out of the window.", why: "The window is slowed down when hidden.", brief: "Move the idle timer from the window into the core.\n\n- Files: `src-tauri/src/sessions.rs`\n- Done when the tests pass." },
    { title: "Timer setting", summary: "A setting for the idle time.", why: "Users asked to change it.", brief: "Add an idle time setting to Settings.", agent: "cursor" },
  ] },
];

/** A chat with a pasted screenshot, and one a tool took. For images. */
const imagesChat: AgentEvent[] = [
  {
    kind: "user_message",
    text: "The theme list on the settings page gets cut off at the bottom (reported in https://github.com/you/tilde/issues/12). [image 1]",
    images: [{ n: 1, media_type: "image/png" }],
  },
  { kind: "session_started", agent_session_id: "agent-images", model: "claude-opus-5-5", mode: "default" },
  text("i1", "I see it: the list stops at Tokyo Night and there's no way to scroll. Checking the layout."),
  // A look at earlier chats: a search (opened, it lists the chats found) and a read.
  tool("ic1", "mcp__tilde_chats__search", { query: "settings list height" }),
  result(
    "ic1",
    "looks  3 days ago  Move the idle timer to the core  (Claude Code, 4 turns, PR #31 draft)\n" +
      "    turn 2: …the settings list keeps a fixed height so the footer stays put…\n" +
      "saved  2 hours ago  Add a sidebar with saved chats  (Cursor, 9 turns, PR #28 open)\n" +
      "    turn 5: …height of the list follows the window…\n" +
      "(2 more matches not shown)\n",
  ),
  tool("ic2", "mcp__tilde_chats__read", { id: "looks" }),
  result("ic2", "# Move the idle timer to the core · Claude Code · last used 3 days ago · 4 turns · PR #31 draft\n\n## Turn 1 of 4\n\n### User\n\n…"),
  tool("it1", "Read", { file_path: `${home}/code/tilde/src/lib/Settings.svelte` }),
  result("it1", "…"),
  text("i2", "The list had a fixed height taller than the window. It now fills the space left and scrolls. Here's the page after the change:"),
  tool("it2", "Edit", {
    file_path: `${home}/code/tilde/src/lib/Settings.svelte`,
    old_string: "  height: 640px;",
    new_string: "  flex: 1;\n  min-height: 0;\n  overflow-y: auto;",
  }),
  result("it2", "ok"),
  tool("it3", "Read", { file_path: `${home}/code/tilde/after.png` }),
  {
    kind: "tool_result",
    tool_id: "it3",
    content: [{ type: "image_ref", n: 2, media_type: "image/png" }],
    is_error: false,
    parent_tool_id: null,
  },
  // A long address, to show the page line cut short with "…".
  tool("it4", "mcp__tilde_browser__open", {
    url: "localhost:5173/settings/themes/6ad870ba-ad9b-4475-9f7c-2abca1a5dec3/preview/13facc18-24ed-44d9-a7b8-2019fc4c5bae",
  }),
  result("it4", "Opened."),
  ended,
];

/** Images pasted in the preview, by chat, numbered from 1 like the core does. */
const pasted = new Map<string, ArrayBuffer[]>();
const docImages = new Map<string, ArrayBuffer>();

/** A stand-in screenshot for the sample chat's images. */
async function sampleImage(n: number): Promise<ArrayBuffer> {
  const canvas = document.createElement("canvas");
  canvas.width = 1440;
  canvas.height = 900;
  const ctx = canvas.getContext("2d")!;
  ctx.fillStyle = "#111210";
  ctx.fillRect(0, 0, 1440, 900);
  ctx.fillStyle = "#1a1b17";
  ctx.fillRect(380, 200, 420, n === 1 ? 700 : 470);
  ctx.font = "20px Menlo, monospace";
  ["Tilde Dark", "Tilde Light", "Solarized Dark", "Solarized Light", "Gruvbox Dark", "Gruvbox Light", "Dracula", "Nord", "Tokyo Ni"]
    .slice(0, n === 1 ? 9 : 8)
    .forEach((name, i) => {
      ctx.fillStyle = i === 0 ? "#d9a35b" : "#cfccc2";
      ctx.fillText(name, 404, 245 + i * 72);
    });
  ctx.fillStyle = "#d9a35b";
  ctx.font = "bold 26px Menlo, monospace";
  ctx.fillText(n === 1 ? "Settings (before)" : "Settings (after)", 380, 120);
  const blob = await new Promise<Blob>((done) => canvas.toBlob((b) => done(b!), "image/png"));
  return blob.arrayBuffer();
}

const savedChat: AgentEvent[] = [
  { kind: "user_message", text: "Add a sidebar with saved chats. Keep the look." },
  { kind: "session_started", agent_session_id: "agent-saved", model: "claude-fable-5-2", mode: "default" },
  tool("t1", "Read", { file_path: `${home}/code/tilde/src/App.svelte` }),
  result("t1", "…"),
  tool("t2", "Grep", { pattern: "projectPath" }),
  result("t2", "src/lib/state/chat.svelte.ts:63\nsrc/lib/chat/Composer.svelte:39"),
  // Edits that don't carry the file's text (Cursor's): the project's doc gets a tab, the repo's file none.
  tool("t2a", "Edit", { file_path: `${home}/.tilde/projects/-Users-you-code-tilde/docs/TODO.md` }),
  result("t2a", "Edited."),
  tool("t2b", "Edit", { file_path: `${home}/code/tilde/CHANGES.md` }),
  result("t2b", "Edited."),
  tool("t3", "Edit", {
    file_path: `${home}/code/tilde/src/App.svelte`,
    old_string: "<main>\n  <ChatView />",
    new_string: "<div class=\"app\">\n  <Sidebar {app} />\n  <main>\n    <ChatView />",
  }),
  {
    kind: "approval_request",
    request_id: "r1",
    approval: "tool",
    tool_name: "Edit",
    title: "src/App.svelte",
    input: { file_path: `${home}/code/tilde/src/App.svelte`, old_string: "<main>", new_string: "<div class=\"app\">" },
    tool_id: "t3",
    always_label: "Allow all edits this chat",
  },
  { kind: "approval_answered", request_id: "r1", decision: "always_allow", answers: null },
  { kind: "mode_changed", mode: "acceptEdits" },
  result("t3", "ok"),
  text(
    "m1",
    "# The sidebar is in\n\nChats are grouped by **project folder**, newest first.\n\n## What changed\n\n- A small database holds projects, chats and their history.\n- Reopening a chat *replays* its saved events.\n- [ ] Still to do: the side panel.\n\n```ts\nconst chat = Chat.fromSaved(row, events, live);\napp.open(chat.sessionId);\n```\n\nRun `npm run tauri dev` to try it. The plan is in [PLAN.md](PLAN.md) and the look in [the notes](docs/look.md#colours); the [Tauri docs](https://tauri.app) have more. A [missing file](gone.md) shows an error.",
  ),
  ended,
  { kind: "user_message", text: "Run the tests too." },
  tool("t4", "Bash", { command: "cargo test", description: "Run the core's tests" }),
  {
    kind: "approval_request",
    request_id: "r2",
    approval: "tool",
    tool_name: "Bash",
    title: "Run the core's tests",
    input: { command: "cargo test" },
    tool_id: "t4",
    always_label: "Always allow cargo test",
  },
  { kind: "approval_answered", request_id: "r2", decision: "allow", answers: null },
  result("t4", "running 29 tests\ntest result: ok. 29 passed; 0 failed"),
  text("m2", "All 29 tests pass."),
  ended,
  {
    kind: "turn_changes",
    turn: 1,
    before_tree: "aaaa1111",
    after_tree: "bbbb2222",
    files: 2,
    added: 9,
    removed: 3,
  },
];

// A chat in plan mode: it wrote two documents, then presented a plan that is
// still waiting for an answer. For the side panel.
const notesPath = `${home}/code/tilde/docs/memory-notes.md`;
// In the chat's own folder, so its tab has the save-to-project button.
// Written when chat folders were still under the app's data folder: the chat's
// folder has moved since (see `chatFolder`), and its tab shows it from there.
const testPlanPath = `${home}/Library/Application Support/Tilde/notes/planning/test-plan.md`;
const planPath = `${home}/.claude/plans/idle-timeout.md`;
const notesText =
  "# Memory per chat\n\nWhat each part of the app holds, measured on this Mac with a release build and the window hidden.\n\n## Readings\n\n- A waiting chat's process holds about 260 MB.\n- After a few turns it rises to about 310 MB.\n- The app alone, with a short chat open: 105 to 160 MB.\n\n## Takeaway\n\nFour idle chats cost over 1 GB today. With `IDLE_TIMEOUT` at five minutes they cost nothing.\n\n| Part | Memory |\n|---|---|\n| App alone | 105 to 160 MB |\n| One chat's process | 260 to 310 MB |\n";
const planText = (revised: boolean) =>
  "# Idle timeout for chats\n\nClose a chat's process " +
  (revised ? "**ten** minutes" : "five minutes") +
  " after its last answer, and resume it on the next message.\n\n## What changes\n\n- Each session gets an idle timer, started when a turn ends.\n- A new message cancels the timer.\n- When it fires, the process is asked to exit. It finishes background work first.\n- The next message resumes the chat by its session ID.\n\n## Order of work\n\n1. Add the timer to the session manager in `sessions.rs`\n2. Close on fire, cancel on message\n3. Resume on the next send\n4. Test at 5 and 45 seconds with the window hidden\n\n```rust\nfn spawn_idle_timer(id: SessionId, after: Duration) -> JoinHandle<()> {\n    tokio::spawn(async move { sleep(after).await; close(id); })\n}\n```\n\n## Not covered\n\n- Chats with background work still running are left alone.\n- The timeout is fixed until the settings page has it.\n";
const planRequest = (request_id: string, tool_id: string, revised: boolean): AgentEvent => ({
  kind: "approval_request",
  request_id,
  approval: "plan",
  tool_name: "ExitPlanMode",
  title: "Plan",
  input: { plan: planText(revised), planFilePath: planPath },
  tool_id,
  always_label: "Approve, auto-accept edits",
});

const planningChat: AgentEvent[] = [
  { kind: "user_message", text: "Chats I've walked away from should stop using memory. Plan it out before changing anything." },
  { kind: "session_started", agent_session_id: "agent-planning", model: "claude-fable-5-2", mode: "plan" },
  text("p1", "I'll look at how chats are tracked, measure what an idle one holds, then write a plan."),
  tool("pt1", "Read", { file_path: `${home}/code/tilde/src-tauri/src/sessions.rs` }),
  result("pt1", "…"),
  tool("pt2", "Grep", { pattern: "SessionState::Idle" }),
  result("pt2", "src-tauri/src/sessions.rs:88"),
  text("p2", "The session manager already knows when a turn ends, so the timer can start there. I wrote down what I measured, and a short list of what to test."),
  tool("pt3", "Bash", { command: "ps -o rss,command -ax | grep claude" }),
  result("pt3", "264112 claude -p"),
  tool("pt4", "Write", { file_path: notesPath, content: notesText }),
  result("pt4", "ok"),
  tool("pt5", "Write", { file_path: testPlanPath, content: "# What to test\n\n- [ ] The timer fires at 5 seconds\n- [ ] A message cancels it\n- [x] Resume works after an exit\n" }),
  result("pt5", "ok"),
  // The plan's own file: it becomes the plan tab, not a document tab.
  tool("pt6", "Write", { file_path: planPath, content: planText(false) }),
  result("pt6", "ok"),
  tool("pt7", "ExitPlanMode", { plan: planText(false), planFilePath: planPath }),
  planRequest("plan-r1", "pt7", false),
];

/** What the preview does when the sample plan is answered. */
async function afterPlan(id: string, decision: string) {
  const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
  emit(id, { kind: "status", state: "working" });
  await wait(700);
  if (decision === "deny") {
    // Keep planning: a revised plan replaces the old one in the same tab.
    emit(id, result("pt7", "The user wants changes.", true));
    emit(id, text("p3", "Understood. I've moved the timeout to ten minutes."));
    emit(id, tool("pt8", "ExitPlanMode", { plan: planText(true), planFilePath: planPath }));
    emit(id, planRequest("plan-r2", "pt8", true));
    emit(id, { kind: "status", state: "waiting_approval" });
    return;
  }
  emit(id, { kind: "mode_changed", mode: decision === "always_allow" ? "acceptEdits" : "default" });
  emit(id, result("pt7", "Plan approved."));
  // An edit to a document the chat wrote: its tab follows.
  emit(id, tool("pt9", "Edit", { file_path: notesPath, old_string: "## Takeaway", new_string: "## Takeaway (after the change)" }));
  emit(id, result("pt9", "ok"));
  emit(id, text("p4", "The timer is in. I updated the notes with the new readings."));
  emit(id, ended);
  emit(id, { kind: "status", state: "idle" });
}

/** Short and long messages from both sides, for judging how the user's messages stand out. */
const looksChat: AgentEvent[] = [
  { kind: "user_message", text: "Why is the idle timer late when the window is hidden?" },
  tool("k1", "Grep", { pattern: "setTimeout" }),
  result("k1", "src/lib/state/app.svelte.ts:112"),
  tool("k2", "Read", { file_path: `${home}/code/tilde/src/lib/state/app.svelte.ts` }),
  result("k2", "…"),
  text(
    "k-m1",
    "The timer runs in the window, and a hidden window's timers are slowed down by the system.\n\n## What happens\n\n- The chat goes quiet and a 10 minute timer starts in the page.\n- The window is hidden, so the system only lets the timer fire about once a minute, sometimes less.\n- The shutdown lands late, or not until the window is shown again.\n\nThe fix is to keep the clock in the core, which is never slowed down, and have it tell the window when time is up.",
  ),
  ended,
  {
    kind: "user_message",
    text: "ok, move it to the core. last time a change like this broke the approvals flow and it took most of an evening to work out why, so please go slowly and check each step before moving on. a few things to keep in mind:\n\n- the timer should restart on any activity, not just my messages\n- an approval that is waiting on me should never be shut down\n- keep the 10 minutes as a setting we can change later\n\nalso here is the log from last night in case it helps:\n\n22:14:03 idle timer armed (600s)\n22:31:47 idle timer fired, 1064s after arming\n22:31:47 closing session agent-working",
  },
  tool("k3", "Edit", { file_path: `${home}/code/tilde/src-tauri/src/sessions.rs`, old_string: "a", new_string: "b" }),
  result("k3", "ok"),
  tool("k4", "Edit", { file_path: `${home}/code/tilde/src/lib/state/app.svelte.ts`, old_string: "a", new_string: "b" }),
  result("k4", "ok"),
  text(
    "k-m2",
    "The clock now lives in the core.\n\n- Any event from the agent or from you restarts it.\n- A chat waiting on an approval is skipped.\n- The length is one constant, `IDLE_AFTER`, ready to become a setting.\n\nYour log matches the cause: 1064 seconds instead of 600.",
  ),
  ended,
  { kind: "user_message", text: "nice. run the tests" },
  tool("k5", "Bash", { command: "cargo test", description: "Run the core's tests" }),
  result("k5", "test result: ok. 31 passed; 0 failed"),
  text("k-m3", "All 31 tests pass, including two new ones for the idle clock."),
  ended,
  { kind: "user_message", text: "and the window side?" },
  // Saved before the app was renamed, under the tool's old name: it reads like the calls beside it.
  tool("k6", "mcp__harness_browser__open", { url: "localhost:1420" }),
  result("k6", "Opened http://localhost:1420/ (Tilde)"),
  tool("k6b", "mcp__tilde_browser__open", { url: "localhost:5173" }),
  result("k6b", "Opened http://localhost:5173/ (My app)"),
  tool("k7", "mcp__tilde_browser__screenshot", {}),
  result("k7", ""),
  text("k-m4", "I opened the app in the browser and checked it: the chat's idle mark now clears on time."),
  ended,
  { kind: "agent_switched", from: "claude-code", to: "codex", model: "gpt-5.4" },
  { kind: "user_message", text: "What should we clean up next?" },
  tool("k8", "AskUserQuestion", { questions: [] }),
  {
    kind: "approval_request",
    request_id: "looks-q1",
    approval: "question",
    tool_name: "AskUserQuestion",
    title: "Question",
    input: {
      questions: [
        {
          question: "Which polish items should go in this pass?",
          multiSelect: true,
          options: [
            { label: "Settings layout", description: "Consolidate Usage under Providers and fix scrollbar air" },
            { label: "Browser allowed sites", description: "Show localhost as always allowed and add the prompt marker" },
            { label: "Preview data", description: "Seed sample limits and cards so every spot can be checked" },
          ],
        },
      ],
    },
    tool_id: "k8",
    always_label: null,
  },
];

/** Three hundred short turns, for checking that a long chat stays light. */
const longChat: AgentEvent[] = Array.from({ length: 300 }, (_, n) => [
  { kind: "user_message", text: `Question ${n + 1}` } as AgentEvent,
  tool(`long-${n}`, "Read", { file_path: `${home}/code/site/page${n}.ts` }),
  result(`long-${n}`, "…"),
  text(`long-m${n}`, `## Answer ${n + 1}\n\nA paragraph with **bold** text and \`code\`.\n\n- one\n- two`),
  ended,
]).flat();

/** Chats with a scripted answer under way, and the messages sent to each meanwhile. */
const playing = new Map<string, string[]>();

/** A scripted answer to any message typed in the preview. */
async function play(id: string, messageId: string) {
  const wait = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
  playing.set(id, []);
  emit(id, { kind: "session_started", agent_session_id: "agent-" + id, model: "claude-fable-5-2", mode: "default" });
  emit(id, { kind: "status", state: "working" });
  await wait(300);
  emit(id, { kind: "message_seen", id: messageId });
  await wait(600);
  // A few blocks, so comments on the finished ones can be tried while the rest streams in.
  const answer =
    "Here is a **sample answer**, streamed a few words at a time so the live text can be checked.\n\n" +
    "It has a second paragraph, so the first one is finished while this one is still being written.\n\n" +
    "- a list item with `some code` in it\n- another item that runs on a bit longer\n\n" +
    "And a last paragraph to close it off.";
  const words = answer.split(/(?<= )/);
  for (const word of words) {
    emit(id, { kind: "text_delta", message_id: "live", block_index: 0, text: word });
    await wait(90);
  }
  emit(id, text("live", answer));
  emit(id, tool("live-t", "Bash", { command: "npm test", description: "Run the tests" }));
  emit(id, {
    kind: "approval_request",
    request_id: "live-r",
    approval: "tool",
    tool_name: "Bash",
    title: "Run the tests",
    input: { command: "npm test" },
    tool_id: "live-t",
    always_label: "Always allow npm test",
  });
  emit(id, { kind: "status", state: "waiting_approval" });
}

function finish(id: string) {
  emit(id, { kind: "status", state: "working" });
  emit(id, result("live-t", "12 passed"));
  // Messages sent while the answer was under way are taken in after the step.
  for (const messageId of playing.get(id) ?? []) emit(id, { kind: "message_seen", id: messageId });
  playing.delete(id);
  emit(id, text("live-2", "Done. The tests pass."));
  emit(id, ended);
  emit(id, { kind: "status", state: "idle" });
}

type Args = Record<string, any>;

// Keep awake, as the core holds it.
let keepAwake: { mode: "until_done" | "two_hours" | "overnight"; ends_at: number } | null = null;

/** Documents edited in a tab, kept for the page's life. */
const docsByPath = new Map<string, string>();

/** A project's folder in the app's home folder, named from its path as the core names it. */
const projectHome = (project: string) => `${home}/.tilde/projects/${project.replace(/[^A-Za-z0-9]/g, "-")}`;
/** A chat's own folder: its docs, under its project. */
const chatFolder = (project: string, chatId: string) => `${projectHome(project)}/chats/${chatId}`;
const projectOf = (chatId: string) =>
  [...projects.flatMap((p) => p.sessions), ...trash].find((s) => s.id === chatId)?.project_path ?? `${home}/code/tilde`;

/** Side chats that have answered once, so "@gone" can play a deleted copy (see side_send). */
const sidesAnswered = new Set<string>();
/** What was said in each side chat, so one moved to the sidebar keeps it (see side_move). */
const sideLogs = new Map<string, AgentEvent[]>();
/** The saved history of chats that were side chats. */
const movedChats = new Map<string, AgentEvent[]>();
/** A side chat's event, kept as its history too. */
function emitSide(id: string, event: AgentEvent) {
  if (event.kind !== "title_changed" && event.kind !== "side_move_ask") sideLogs.get(id)?.push(event);
  emit(id, event);
}

/** Notes from before docs took their place: the "planning" chat has some, shown as a doc. */
const OLD_NOTES =
  "## Idle timeout\n\n- Five minutes feels right, but **measure** first.\n- Background work must never be cut off.\n\nSee [the plan file](../PLAN.md).";
/** Each project's pinned docs, by path, in the order pinned. */
const pinnedByProject = new Map<string, string[]>();

let previewConnected: AgentId[] = ["claude-code", "codex", "antigravity"];
function previewSetup() {
  const has = (id: AgentId) => previewConnected.includes(id);
  return {
    binary: has("claude-code") ? "claude" : null,
    cursor: has("cursor") ? "agent" : null,
    codex: has("codex") ? "codex" : null,
    antigravity: has("antigravity") ? "agy" : null,
    agents: ["claude-code", "codex", "antigravity", "cursor"].filter((id) => has(id as AgentId)),
    problem: null,
  };
}

const commands: Record<string, (args: Args) => unknown> = {
  subscribe: (args) => {
    channel = args.onEvent.id;
    // Give the sidebar one of each mark.
    setTimeout(() => {
      emit("working", { kind: "status", state: "working" });
      // Worktree and site questions come as the turn ends, as in the core.
      emit("waiting", { kind: "worktree_ask", request_id: "wt-1", repo_root: `${home}/code/tilde`, tool_id: "w2", name: "bump dependencies" });
      emit("site", { kind: "site_ask", request_id: "site-1", site: "docs.stripe.com", url: "https://docs.stripe.com/payments" });
      emit("planning", { kind: "status", state: "waiting_approval" });
      emit("command", { kind: "status", state: "waiting_approval" });
      emit("unseen", ended);
      emit("site", ended);
      // Seed usage limits for connected providers so Settings → Providers shows them.
      const hour = 3600;
      const nowSec = Math.floor(Date.now() / 1000);
      emit("planning", { kind: "usage_update", agent: "claude-code", window: "five_hour", utilization: 0.38, resets_at: nowSec + 3 * hour });
      emit("planning", { kind: "usage_update", agent: "claude-code", window: "seven_day", utilization: 0.64, resets_at: nowSec + 72 * hour });
      emit("planning", { kind: "usage_update", agent: "claude-code", window: "seven_day_overage_included", utilization: 0.18, resets_at: nowSec + 72 * hour });
      emit("planning", { kind: "usage_update", agent: "codex", window: "5h", utilization: 0.12, resets_at: nowSec + 4 * hour });
      emit("planning", { kind: "usage_update", agent: "codex", window: "week", utilization: 0.28, resets_at: nowSec + 96 * hour });
      emit("planning", { kind: "usage_update", agent: "antigravity", window: "gemini 5h", utilization: 0.04, resets_at: nowSec + 4 * hour });
      emit("planning", { kind: "usage_update", agent: "antigravity", window: "claude and gpt week", utilization: 0.21, resets_at: nowSec + 120 * hour });
      emit("planning", { kind: "usage_update", agent: "cursor", window: "included", utilization: 0.07, resets_at: nowSec + 264 * hour });
      emit("planning", { kind: "usage_update", agent: "cursor", window: "auto", utilization: 0.01, resets_at: nowSec + 264 * hour });
      emit("planning", { kind: "usage_update", agent: "cursor", window: "api", utilization: 0.71, resets_at: nowSec + 264 * hour });
    }, 50);
  },
  check_setup: () => previewSetup(),
  connect_provider: (args) => {
    const id = String(args.agent) as AgentId;
    if (!previewConnected.includes(id)) previewConnected = [...previewConnected, id];
    return previewSetup();
  },
  disconnect_provider: (args) => {
    const id = String(args.agent) as AgentId;
    previewConnected = previewConnected.filter((a) => a !== id);
    return previewSetup();
  },
  sign_in: () => undefined,
  keep_awake_state: () => keepAwake,
  keep_awake_start: (args) => {
    const hours = args.mode === "until_done" ? 12 : 2;
    const ends_at = args.mode === "overnight" ? args.endsAt : Date.now() + hours * 60 * 60 * 1000;
    keepAwake = { mode: args.mode, ends_at };
    emit("", { kind: "keep_awake", ...keepAwake });
    return keepAwake;
  },
  keep_awake_stop: () => {
    keepAwake = null;
    emit("", { kind: "keep_awake", mode: null, ends_at: null });
  },
  on_battery: () => false,
  sidebar: () => projects,
  list_trash: () => trash,
  restore_chat: (args) => {
    const chat = trash.find((s) => s.id === args.sessionId);
    trash = trash.filter((s) => s.id !== args.sessionId);
    if (chat) projects[0].sessions.unshift({ ...chat, trashed_at: null });
  },
  empty_trash: () => {
    trash = [];
  },
  merged_hours: () => 4,
  set_merged_hours: () => {},
  list_skills: () => skills,
  import_skill: (args) => {
    const name = String(args.path).split("/").pop()!.replace(/\.(zip|md)$/i, "").toLowerCase();
    if (name.startsWith("bad")) throw "SKILL.md has no description";
    const skill = { name, description: "Turn a pull request into a short demo video." };
    skills = [...skills.filter((s) => s.name !== name), skill].sort((a, b) => a.name.localeCompare(b.name));
    return skill;
  },
  remove_skill: (args) => {
    skills = skills.filter((s) => s.name !== args.name);
  },
  choose_site: (args) => {
    emit(args.sessionId, { kind: "site_chosen", request_id: args.requestId, decision: args.decision });
    if (args.decision === "always_allow") {
      const folder = projectOf(args.sessionId);
      const list = previewSites.get(folder) ?? [];
      if (!list.includes("docs.stripe.com")) previewSites.set(folder, [...list, "docs.stripe.com"]);
    }
  },
  browser_sites: (args) => [...(previewSites.get(String(args.project ?? "")) ?? [])],
  add_browser_site: (args) => {
    const folder = String(args.project ?? "");
    const site = String(args.site).trim().toLowerCase();
    if (!/^(\*\.)?[a-z0-9-]+(\.[a-z0-9-]+)+$/.test(site)) throw `Not a site: ${site}. Type a host like docs.example.com or *.example.com.`;
    const list = previewSites.get(folder) ?? [];
    const next = list.includes(site) ? list : [...list, site];
    previewSites.set(folder, next);
    return [...next];
  },
  remove_browser_site: (args) => {
    const folder = String(args.project ?? "");
    const next = (previewSites.get(folder) ?? []).filter((s) => s !== args.site);
    previewSites.set(folder, next);
    return [...next];
  },
  choose_worktree: (args) => {
    emit(args.sessionId, { kind: "worktree_chosen", choice: args.choice });
    if (args.choice === "worktree") {
      emit(args.sessionId, { kind: "worktree_changed", status: "created", branch: "tilde/bump-dependencies-5e6f7a" });
      for (const p of projects)
        for (const s of p.sessions)
          if (s.id === args.sessionId) Object.assign(s, row(s.id, s.project_path, s.title, 0, "tilde/bump-dependencies-5e6f7a"));
    }
    finish(args.sessionId);
  },
  check_prs: () => undefined,
  git_state: (args) => previewGitOf(args.sessionId),
  git_action: (args) => {
    if (args.action === "commit") Object.assign(previewGit, { changed: 0, ahead: previewGit.ahead + 1, last_subject: args.text });
    else if (args.action === "sync") Object.assign(previewGit, { ahead: 0, behind_upstream: 0, upstream: true });
    else if (args.action === "push") Object.assign(previewGit, { ahead: 0, upstream: true });
    else if (args.action === "merge") {
      Object.assign(previewGit, { merging: true, clashes: ["src/app.ts", "src/lib/ipc.ts"] });
      return { kind: "clash", files: previewGit.clashes };
    } else if (args.action === "abort_merge") Object.assign(previewGit, { merging: false, clashes: [] });
    return { kind: "done", state: previewGitOf(args.sessionId) };
  },
  git_diff: (args) => previewDiffOf(args.scope, !!args.wholeFile),
  diff_read_file: (args) => ({
    path: String(args.path),
    text: previewFiles.get(String(args.path)) ?? "// sample file\nexport const ready = true;\n",
    mtime_ms: previewMtime,
    changed_lines: [
      { line: 3, kind: "mod" },
      { line: 4, kind: "add" },
      { line: 5, kind: "add" },
    ],
  }),
  diff_write_file: (args) => {
    previewFiles.set(String(args.path), String(args.text));
    return ++previewMtime;
  },
  diff_patch_hunk: (args) => {
    const path = String(args.path);
    const cur = (previewFiles.get(path) ?? "").split("\n");
    const start = Math.max(0, Number(args.newStart) - 1);
    const count = Number(args.oldLineCount);
    const rep = (args.replacementLines as string[]) ?? [];
    cur.splice(start, count, ...rep);
    previewFiles.set(path, cur.join("\n"));
    return ++previewMtime;
  },
  load_session: (args) => ({
    session: [...projects.flatMap((p) => p.sessions), ...trash].find((s) => s.id === args.sessionId),
    events: movedChats.has(args.sessionId) ? [...movedChats.get(args.sessionId)!] : args.sessionId === "agents" ? (setTimeout(playAgents, 300), agentsChat) : args.sessionId === "images" ? imagesChat : args.sessionId === "planning" ? planningChat : args.sessionId === "saved" ? savedChat : args.sessionId === "long" ? longChat : args.sessionId === "looks" ? looksChat : args.sessionId === "waiting" ? askingChat : args.sessionId === "site" ? siteChat : args.sessionId === "command" ? commandChat : args.sessionId === "unseen" ? unseenChat : args.sessionId === "working" ? movedChat : [{ kind: "user_message", text: "(sample chat)" }, text("m", "Nothing saved for this one in the preview."), ended],
    live: args.sessionId === "planning" || args.sessionId === "waiting" || args.sessionId === "command" || args.sessionId === "agents",
    chat_folder: chatFolder(projectOf(args.sessionId), args.sessionId),
  }),
  title_batch: (args) => {
    setTimeout(() => emit(args.sessionId, { kind: "batch_titled", tool_id: args.toolId, title: "Measuring idle memory" }), 600);
  },
  pin_chat: (args) => {
    for (const p of projects) for (const s of p.sessions) if (s.id === args.sessionId) s.pinned_at = args.pinned ? (s.pinned_at ?? Date.now()) : null;
  },
  rename_session: (args) => {
    for (const p of projects) for (const s of p.sessions) if (s.id === args.sessionId) s.title = args.title.trim();
  },
  delete_session: (args) => {
    const chat = projects.flatMap((p) => p.sessions).find((s) => s.id === args.sessionId);
    if (chat) trash = [{ ...chat, trashed_at: Date.now() }, ...trash];
    projects = projects
      .map((p) => ({ ...p, sessions: p.sessions.filter((s) => s.id !== args.sessionId) }))
      .filter((p) => p.sessions.length > 0);
  },
  send_message: (args) => {
    const known = projects.flatMap((p) => p.sessions).some((s) => s.id === args.sessionId);
    if (!known) {
      const project = projects.find((p) => p.path === args.projectPath) ?? { id: args.projectPath, path: args.projectPath, sessions: [] };
      project.sessions = [row(args.sessionId, args.projectPath, args.text.slice(0, 60), 0), ...project.sessions];
      projects = [project, ...projects.filter((p) => p !== project)];
    }
    const waiting = playing.get(args.sessionId);
    if (waiting) waiting.push(args.messageId);
    else void play(args.sessionId, args.messageId);
  },
  // Side chats answer at once and are named from their first question.
  side_send: (args) => {
    const id = String(args.sideId);
    const asked = String(args.text);
    // "@gone" to a side chat that has answered: its saved copy was deleted while it sat idle.
    if (asked.includes("@gone") && sidesAnswered.has(id)) throw "side chat gone";
    sidesAnswered.add(id);
    if (!sideLogs.has(id)) sideLogs.set(id, []);
    sideLogs.get(id)!.push({ kind: "user_message", text: asked, id: String(args.messageId) });
    setTimeout(() => {
      emitSide(id, { kind: "title_changed", title: asked.split(/\s+/).slice(0, 3).join(" ") });
      // "@write": asked for work that changes files, the agent asks to become a chat.
      if (asked.includes("@write")) {
        const toolId = `move-${args.messageId}`;
        emitSide(id, text(`side-${args.messageId}`, "That needs a change to the code, which a side chat can't make."));
        emitSide(id, tool(toolId, "mcp__tilde_side__move", { reason: "fix the idle timer" }));
        emitSide(id, { kind: "tool_result", tool_id: toolId, content: "The user is being asked.", is_error: false, parent_tool_id: null });
        emitSide(id, { kind: "side_move_ask", request_id: `ask-${args.messageId}`, tool_id: toolId, reason: "fix the idle timer" });
      } else {
        emitSide(id, text(`side-${args.messageId}`, `A side answer to: ${asked}`));
      }
      emitSide(id, { kind: "turn_ended", ok: true, duration_ms: 300 });
    }, 300);
  },
  // The side chat becomes a chat in its chat's project, with what was said in it.
  side_move: (args) => {
    const side = String(args.sideId);
    const from = [...projects.flatMap((p) => p.sessions), ...trash].find((s) => s.id === side.split("#side-")[0]);
    const log = sideLogs.get(side) ?? [];
    sideLogs.delete(side);
    sidesAnswered.delete(side);
    const id = `moved-${side.split("#side-")[1]}`;
    const path = from?.project_path ?? String(args.projectPath);
    const first = log.find((e) => e.kind === "user_message");
    const title = first?.kind === "user_message" ? first.text.split(/\s+/).slice(0, 3).join(" ") : "side chat";
    const project = projects.find((p) => p.path === path) ?? { id: path, path, sessions: [] };
    project.sessions = [row(id, path, title, 0), ...project.sessions];
    projects = [project, ...projects.filter((p) => p !== project)];
    movedChats.set(id, [{ kind: "from_side", title: from?.title ?? "" }, ...log]);
    if (args.goOn) {
      setTimeout(() => {
        for (const event of [text(`${id}-go`, "Moved. Fixing the idle timer now."), ended]) {
          movedChats.get(id)?.push(event);
          emit(id, event);
        }
      }, 600);
    }
    return id;
  },
  side_decline_move: (args) =>
    emit(String(args.sideId), { kind: "approval_answered", request_id: String(args.requestId), decision: "deny", answers: null }),
  side_interrupt: () => undefined,
  side_withdraw_message: (args) => emit(args.sideId, { kind: "message_withdrawn", id: args.messageId, ok: false }),
  // A message still waiting for the scripted answer can be taken back.
  withdraw_message: (args) => {
    const waiting = playing.get(args.sessionId) ?? [];
    const at = waiting.indexOf(args.messageId);
    if (at >= 0) waiting.splice(at, 1);
    emit(args.sessionId, { kind: "message_withdrawn", id: args.messageId, ok: at >= 0 });
  },
  side_end: () => undefined,
  side_end_all: () => undefined,
  answer_approval: (args) =>
    String(args.requestId).startsWith("plan-") ? void afterPlan(args.sessionId, args.decision) : finish(args.sessionId),
  // The waiting plan goes to another agent: answered first, then the switch.
  hand_over_plan: (args) => {
    emit(args.sessionId, { kind: "approval_answered", request_id: "plan-r1", decision: args.decision, answers: null });
    emit(args.sessionId, { kind: "status", state: "exited" });
    emit(args.sessionId, { kind: "agent_switched", from: "claude-code", to: args.agent, model: args.model });
    void afterPlan(args.sessionId, args.decision);
  },
  interrupt: (args) => {
    playing.delete(args.sessionId);
    emit(args.sessionId, { kind: "interrupted" });
    emit(args.sessionId, { kind: "turn_ended", ok: false, duration_ms: null });
    emit(args.sessionId, { kind: "status", state: "idle" });
  },
  set_mode: (args) => emit(args.sessionId, { kind: "mode_changed", mode: args.mode }),
  set_model: () => undefined,
  set_effort: () => undefined,
  list_installed_skills: (args) => {
    if (args.agent === "codex")
      return [
        { name: "imagegen", description: "Generate or edit images", hint: null, aliases: [], skill: true },
        { name: "installed-x", description: "Skill installed via npx skills", hint: null, aliases: [], skill: true },
      ];
    return [
      { name: "installed-x", description: "Skill installed via npx skills", hint: null, aliases: [], skill: true },
    ];
  },
  list_commands: async (args) => {
    // Late, as from a real agent process, so the menu is seen filling in.
    await new Promise((r) => setTimeout(r, 2500));
    // As the core sends them (trimmed): Claude Code's, then Cursor's and Codex's.
    if (args.agent === "codex")
      return [
        { name: "compact", description: "Summarize the conversation to free up context", hint: null, aliases: [] },
        { name: "imagegen", description: "Generate or edit images", hint: null, aliases: [], skill: true },
      ];
    if (args.agent === "antigravity")
      return [
        { name: "goal", description: "Run until the specified goal is completely finished.", hint: null, aliases: [] },
        { name: "compact", description: "Compact the conversation now (summarize history to free up the context window).", hint: null, aliases: [] },
        { name: "grill-me", description: "Interview me to align on a plan.", hint: null, aliases: [] },
        { name: "learn", description: "Reflect on recent successes or corrections to capture reusable skills or rules.", hint: null, aliases: [] },
      ];
    if (args.agent === "cursor")
      return [
        {"name": "autopilot", "description": "Keep a PR merge-ready by triaging comments, resolving clear conflicts, and fixing CI in a loop. (builtin skill)", "hint": null, "aliases": []},
        {"name": "create-rule", "description": "Create Cursor rules for persistent AI guidance. (builtin skill)", "hint": null, "aliases": []},
        {"name": "rename-chat", "description": "Rename the current chat to match its focus. (builtin skill)", "hint": null, "aliases": []},
        {"name": "statusline", "description": "Configure a custom status line in the CLI.", "hint": null, "aliases": []},
        {"name": "split-to-prs", "description": "Split current work into small reviewable PRs. (builtin skill)", "hint": null, "aliases": []},
      ];
    return [
      {"name": "design:ux-copy", "description": "(design) Write or review UX copy \u2014 microcopy, error messages, empty states, CTAs. Trigger with \"write copy for\", \"what should this button...", "hint": "<context or copy to review>", "aliases": ["ux-copy"], "skill": true},
      {"name": "verify", "description": "Verify that a code change actually does what it's supposed to by exercising it end-to-end and observing behavior \u2014 drive the affected flo...", "hint": null, "aliases": []},
      {"name": "debug", "description": "Enable debug logging for this session and help diagnose issues", "hint": "[issue description]", "aliases": []},
      {"name": "code-review", "description": "Review the current diff, or a PR number/branch/path target, for correctness bugs (plus reuse/simplification/efficiency cleanups where the...", "hint": "[low|medium|high|xhigh|max|ultra] [--fix] [--comment] [<pr#>|<branch>|<path>] [--max-findings <n>|all]", "aliases": ["review"]},
      {"name": "simplify", "description": "Review the changed code for reuse, simplification, efficiency, and altitude cleanups, then apply the fixes. Quality only \u2014 it does not hu...", "hint": "[<target>]", "aliases": [], "skill": true},
      {"name": "batch", "description": "Research and plan a large-scale change, then execute it in parallel across 5\u201330 isolated worktree agents that each open a PR.", "hint": "<instruction>", "aliases": []},
      {"name": "doctor", "description": "Health-check the user's Claude Code setup and fix issues: diagnose installation health \u2014 what the `claude doctor` terminal diagnostics co...", "hint": "[prompt-audit [<path>]]", "aliases": ["checkup"]},
      {"name": "loop", "description": "Run a prompt or slash command on a recurring interval (e.g. /loop 5m /foo). Omit the interval to let the model self-pace.", "hint": "[interval] [prompt]", "aliases": ["proactive"]},
      {"name": "schedule", "description": "Create, update, list, or run scheduled cloud agents (routines) that execute on a cron schedule.", "hint": null, "aliases": ["routines"]},
      {"name": "clear", "description": "Start a new session with empty context; previous session stays on disk (resumable with /resume)", "hint": "[name]", "aliases": ["reset", "new"]},
      {"name": "color", "description": "Set the prompt bar color for this session", "hint": "[red|blue|green|yellow|purple|orange|pink|cyan|default]", "aliases": []},
      {"name": "compact", "description": "Free up context by summarizing the conversation so far", "hint": "<optional custom summarization instructions>", "aliases": []},
      {"name": "config", "description": "Set a setting by key", "hint": "key=value", "aliases": ["settings"]},
      {"name": "context", "description": "Show current context usage", "hint": null, "aliases": []},
      {"name": "effort", "description": "Set the model's effort level", "hint": "<low|medium|high|xhigh|max|auto|ultracode [on|off]>", "aliases": []},
      {"name": "init", "description": "Initialize a new CLAUDE.md file with codebase documentation", "hint": null, "aliases": []},
      {"name": "mcp", "description": "Manage MCP servers", "hint": "[reconnect|enable|disable [<server>|all]]", "aliases": []},
      {"name": "model", "description": "Set the AI model for Claude Code", "hint": "<model>", "aliases": []},
      {"name": "security-review", "description": "Complete a security review of the pending changes on the current branch", "hint": null, "aliases": []},
      {"name": "usage", "description": "Show session cost, plan usage, and what's contributing to your limits", "hint": null, "aliases": ["cost", "stats"]},
      {"name": "recap", "description": "Generate a one-line session recap now", "hint": null, "aliases": []},
      {"name": "goal", "description": "Set a goal \u2014 keep working until the condition is met", "hint": null, "aliases": []},
      {"name": "learn", "description": "Use this skill when the user wants intellectual understanding \u2014 learning how or why something works, not getting a task done or solicitin...", "hint": null, "aliases": ["anthropic-skills:learn"], "skill": true},
      {"name": "pdf", "description": "Use this skill whenever the user wants to do anything with PDF files. This includes reading or extracting text/tables from PDFs, combinin...", "hint": null, "aliases": ["anthropic-skills:pdf"], "skill": true},
      {"name": "skill-creator", "description": "Create new skills, modify and improve existing skills, and measure skill performance. Use when users want to create a skill from scratch,...", "hint": null, "aliases": ["anthropic-skills:skill-creator"], "skill": true},
      {"name": "xlsx", "description": "Use this skill any time a spreadsheet file is the primary input or output. This means any task where the user wants to: open, read, edit,...", "hint": null, "aliases": ["anthropic-skills:xlsx"], "skill": true},
    ];
  },
  list_models: (args) => {
    const all = ["low", "medium", "high", "xhigh", "max"];
    // Codex's, as the core sends them: its default first.
    if (args.agent === "codex")
      return [
        { value: "gpt-6-luna", name: "GPT-6-Luna", detail: "Fast and affordable model for easier tasks.", efforts: all, default_effort: "medium" },
        { value: "gpt-5.6-terra", name: "GPT-5.6-Terra", detail: "Legacy balanced model for agentic coding.", efforts: all, default_effort: "medium" },
      ];
    // Antigravity's, as the core sends them: its default first, one thinking level for all.
    if (args.agent === "antigravity") {
      const levels = ["low", "medium", "high", "xhigh"];
      return [
        { value: "gemini-4-neon", name: "Gemini 4 Neon", detail: null, efforts: levels, default_effort: "high" },
        { value: "gemini-4-argon", name: "Gemini 4 Argon", detail: null, efforts: levels, default_effort: "high" },
        { value: "gemini-3.8-flash", name: "Gemini 3.8 Flash", detail: null, efforts: levels, default_effort: "high" },
        { value: "claude-opus-5-5", name: "Claude Opus 5.5", detail: null, efforts: levels, default_effort: "high" },
        { value: "gpt-oss-120b-medium", name: "GPT-OSS 120B (Medium)", detail: null, efforts: levels, default_effort: "high" },
      ];
    }
    // Cursor's, as the core sends them: Auto first, then all offered models.
    if (args.agent === "cursor")
      return [
        { value: "default", name: "Auto", detail: null, efforts: [], default_effort: null },
        { value: "claude-opus-5-5", name: "Claude Opus 5.5", detail: null, efforts: all, default_effort: "medium" },
        { value: "claude-sonnet-5-5", name: "Claude Sonnet 5.5", detail: null, efforts: all, default_effort: "medium" },
        { value: "claude-opus-4-7", name: "Claude Opus 4.7", detail: null, efforts: all, default_effort: "medium" },
        { value: "gpt-5.6-sol", name: "GPT-5.6 Sol", detail: null, efforts: ["none", "low", "medium", "high", "xhigh", "max"], default_effort: "medium" },
        { value: "gpt-5.5", name: "GPT-5.5", detail: null, efforts: ["low", "medium", "high"], default_effort: "medium" },
        { value: "gpt-5.4-mini", name: "GPT-5.4 Mini", detail: null, efforts: ["low", "medium", "high"], default_effort: "medium" },
        { value: "gemini-4-hydrogen", name: "Gemini 4 Hydrogen", detail: null, efforts: ["low", "medium", "high", "xhigh"], default_effort: "high" },
        { value: "gemini-4-neon", name: "Gemini 4 Neon", detail: null, efforts: ["low", "medium", "high", "xhigh"], default_effort: "high" },
        { value: "gemini-3.8-flash", name: "Gemini 3.8 Flash", detail: null, efforts: ["low", "medium", "high"], default_effort: "medium" },
        { value: "grok-4.7", name: "Grok 4.7", detail: null, efforts: ["low", "medium", "high", "xhigh"], default_effort: "high" },
        { value: "deepseek-r2", name: "DeepSeek R2", detail: null, efforts: [], default_effort: null },
        { value: "composer-2.5", name: "Composer 2.5", detail: null, efforts: [], default_effort: null },
        { value: "composer-2", name: "Composer 2", detail: null, efforts: [], default_effort: null },
      ];
    // As the core sends it: recommended first, other short names, then pinned older versions.
    return [
      { value: "opus", name: "Opus 5.5", detail: null, efforts: all, default_effort: "high" },
      { value: "fable", name: "Fable 5.2", detail: null, efforts: all, default_effort: "medium" },
      { value: "sonnet", name: "Sonnet 5.5", detail: null, efforts: all, default_effort: "medium" },
      { value: "haiku", name: "Haiku 5.5", detail: null, efforts: all, default_effort: "medium" },
      { value: "claude-opus-4-7", name: "Opus 4.7", detail: null, efforts: all, default_effort: "high" },
      { value: "claude-sonnet-4-6", name: "Sonnet 4.6", detail: null, efforts: all, default_effort: "medium" },
    ];
  },
  close_session: () => undefined,
  autotest: () => null,
  "plugin:path|resolve_directory": () => home,
  // Only the skill file picker answers, so the folder picker stays a cancel.
  // A zip for an import; a folder for "locate" (the only folder picker asked for one from a start folder).
  "plugin:dialog|open": (args) =>
    args.options?.filters ? "/Users/you/Downloads/pr-to-video.zip" : args.options?.directory ? `${home}/code/notes-app` : null,
  "plugin:opener|open_url": () => undefined,
  "plugin:opener|reveal_item_in_dir": () => undefined,
  // Dropped files. `__drop([...paths])` in the console stands in for a drop.
  file_kind: (args: Args) => (String(args.path).endsWith("/") ? "folder" : "file"),
  open_file: () => undefined,
  clipboard_files: () => [],
  log_ui: () => undefined,
  bug_report: () =>
    "Tilde 0.6.0 · macos aarch64 · 2026-12-08 14:03:30 -05:00\n\n## Log (last 2 lines)\n" +
    "2026-12-08 14:03:22.123 INFO  app: started Tilde 0.6.0 · macos aarch64\n" +
    "2026-12-08 14:03:25.901 INFO  chat planning: → Working\n",
  show_logs: () => undefined,
  // The terminal command: the first try finds no folder to write, the next one does.
  cli_installed: () => null,
  install_cli: () =>
    cliTries++ % 2 === 0
      ? { path: null, line: 'export PATH="$HOME/.tilde/bin:$PATH"', file: "~/.zshrc" }
      : { path: "/opt/homebrew/bin/tilde", line: null, file: null },
  chats_added: () => [],
  read_image_file: () => {
    throw "The preview can't read files.";
  },
  save_doc_image: (args: Args) => {
    docImages.set(`${folderOf(args.path)}/${args.src}`, Uint8Array.from(atob(args.data), c => c.charCodeAt(0)).buffer);
  },
  read_shown_image: (args: Args) => {
    const bytes = docImages.get(args.path);
    if (bytes) return bytes;
    throw "The preview can't read files.";
  },
  open_shown_video: () => {
    throw "The preview can't play local video files.";
  },
  save_image: (args: Args) => {
    const id = String(args.sessionId);
    const list = pasted.get(id) ?? [];
    pasted.set(id, list);
    // Like the core: the full-size original is what's looked at.
    const shown = args.original?.data ?? args.data;
    const bytes = Uint8Array.from(atob(String(shown)), (c) => c.charCodeAt(0));
    list.push(bytes.buffer);
    // The sample chat's own two images come first.
    const n = list.length + (id === "images" ? 2 : 0);
    return { n, media_type: args.mediaType };
  },
  read_image: (args: Args) => {
    const id = String(args.sessionId);
    const n = Number(args.n);
    const first = id === "images" ? 2 : 0;
    if (n <= first) return sampleImage(n);
    const bytes = pasted.get(id)?.[n - first - 1];
    if (!bytes) throw "Image gone";
    return bytes;
  },
  // The browser: no page is drawn here (the real ones are separate web views
  // the core places over the panel); the tabs and address line still work.
  browser_navigate: (args: Args) => {
    const chat = String(args.chatId);
    const url = String(args.url).trim();
    if (!url || /\s/.test(url) || (url.includes("://") && !/^https?:\/\//.test(url))) throw `Not a web address: ${url}`;
    const local = /^(localhost|127\.0\.0\.1|\[::1\])(:|\/|$)/.test(url);
    const full = url.includes("://") ? url : url.startsWith(":") ? `http://localhost${url}` : `${local ? "http" : "https"}://${url}`;
    const pages = browserOf(chat);
    const id = (args.tab as string | null) ?? pages.shown ?? newBrowserTab(chat);
    const tab = pages.tabs.find((t) => t.id === id);
    if (!tab) throw `There is no tab ${id}`;
    Object.assign(tab, { url: full, title: "", loading: true });
    emitBrowser(chat);
    setTimeout(() => {
      Object.assign(tab, { title: "Sample page", loading: false });
      emitBrowser(chat);
    }, 400);
  },
  browser_new_tab: (args: Args) => {
    const id = newBrowserTab(String(args.chatId));
    emitBrowser(String(args.chatId));
    return id;
  },
  browser_pick: (args: Args) => {
    browserOf(String(args.chatId)).shown = String(args.tab);
    emitBrowser(String(args.chatId));
  },
  browser_close_tab: (args: Args) => {
    const pages = browserOf(String(args.chatId));
    const at = pages.tabs.findIndex((t) => t.id === args.tab);
    if (at < 0) return;
    pages.tabs.splice(at, 1);
    if (pages.shown === args.tab) pages.shown = pages.tabs[Math.min(at, pages.tabs.length - 1)]?.id ?? null;
    emitBrowser(String(args.chatId));
  },
  browser_move: (args: Args) => {
    const pages = browserOf(String(args.chatId));
    const at = pages.tabs.findIndex((t) => t.id === args.tab);
    if (at < 0) return;
    const [tab] = pages.tabs.splice(at, 1);
    pages.tabs.splice(Number(args.to), 0, tab);
    emitBrowser(String(args.chatId));
  },
  browser_reload: () => {},
  browser_resize: (args: Args) => {
    const chat = String(args.chatId);
    const pages = browserOf(chat);
    const id = (args.tab as string | null) ?? pages.shown ?? newBrowserTab(chat);
    const tab = pages.tabs.find((t) => t.id === id);
    if (!tab) return;
    const width = args.width ? Math.round(Number(args.width)) : null;
    const height = width && args.height ? Math.round(Number(args.height)) : null;
    Object.assign(tab, { width, height });
    if (typeof args.mobile === "boolean") tab.mobile = args.mobile;
    emitBrowser(chat);
  },
  browser_snapshot: () => null,
  browser_place: () => {},
  browser_close: (args: Args) => {
    browsers.delete(String(args.chatId));
    emit(String(args.chatId), { kind: "browser_tabs", tabs: [], shown: null });
  },
  browser_current: (args: Args) => {
    const pages = browserOf(String(args.chatId));
    return { tabs: pages.tabs.map((t) => ({ ...t })), shown: pages.shown };
  },
  // The page as an address that holds it: no server here, so no helper in
  // it (no find or comments), but it draws and runs.
  open_page: (args: Args) =>
    `data:text/html;charset=utf-8,${encodeURIComponent(docsByPath.get(String(args.path)) ?? "<p>Read from disk.</p>")}`,
  read_doc: (args: Args) => {
    const path = String(args.path);
    if (path.endsWith("gone.md") || goneDocs.has(path)) throw "That file doesn't exist.";
    return (
      docsByPath.get(path) ??
      `# ${path.split("/").pop()}\n\nRead from \`${path}\` on disk.\n\nA [link back](../PLAN.md) opens the plan file.`
    );
  },
  write_doc: (args: Args) => {
    if (goneDocs.has(String(args.path))) throw "That file doesn't exist any more.";
    docsByPath.set(String(args.path), String(args.text));
  },
  read_preferences: () => preferences,
  write_preferences: (args: Args) => void (preferences = String(args.text)),
  relocate_project: (args: Args) => {
    const at = projects.findIndex((p) => p.path === args.from);
    if (at < 0) throw "That folder isn't one of the projects.";
    // New rows, as the core's next listing would be: the window's own copy is
    // left alone until it asks again.
    const sessions = projects[at].sessions.map((session) => ({
      ...session,
      former_paths: [...(session.former_paths ?? []), String(args.from)],
      project_path: String(args.to),
    }));
    projects = projects.map((p, i) => (i === at ? { ...p, path: String(args.to), missing: false, sessions } : p));
  },
  save_doc_to_project: (args: Args) => {
    const from = String(args.path);
    const to = `${projectHome(String(args.project))}/docs/${from.split("/").pop()}`;
    moveDoc(from, to);
    emit(String(args.chatId), { kind: "doc_saved", from, to });
    return to;
  },
  // The docs menu: docs in `docsByPath` under the chat's folder or the project's docs folder.
  list_docs: (args: Args) => {
    const project = String(args.project) || projectOf(String(args.chatId));
    seedDocs(project, String(args.chatId));
    const inside = (folder: string) =>
      [...docsByPath.keys()]
        .filter((path) => path.startsWith(`${folder}/`) && !path.slice(folder.length + 1).includes("/"))
        .filter((path) => !(isUntitled(path) && isBlankDoc(docsByPath.get(path) ?? "")))
        .map((path) => docEntry(project, path))
        .sort((a, b) => b.modified - a.modified);
    return { chat: inside(chatFolder(project, String(args.chatId))), project: inside(`${projectHome(project)}/docs`) };
  },
  create_doc: (args: Args) => {
    const project = String(args.project) || projectOf(String(args.chatId));
    const folder = args.group === "project" ? `${projectHome(project)}/docs` : chatFolder(project, String(args.chatId));
    const path = freePath(folder, "untitled");
    docsByPath.set(path, NEW_DOC);
    goneDocs.delete(path);
    docTimes.set(path, Date.now());
    return path;
  },
  name_doc: (args: Args) => {
    const from = String(args.path);
    const stem = String(args.title)
      .toLowerCase()
      .split(/[^\p{L}\p{N}]+/u)
      .filter(Boolean)
      .join("-");
    if (!isUntitled(from) || !stem || isUntitled(`${stem}.md`)) return from;
    const to = freePath(from.slice(0, from.lastIndexOf("/")), stem);
    moveDoc(from, to);
    emit(String(args.chatId), { kind: "doc_saved", from, to });
    return to;
  },
  discard_doc: (args: Args) => {
    const path = String(args.path);
    if (!isUntitled(path) || !isBlankDoc(docsByPath.get(path) ?? "")) return false;
    docsByPath.delete(path);
    goneDocs.add(path);
    return true;
  },
  pin_doc: (args: Args) => {
    const project = String(args.project) || projectOf(String(args.chatId));
    let path = String(args.path);
    if (!path.startsWith(`${projectHome(project)}/docs/`)) {
      const to = freePath(`${projectHome(project)}/docs`, path.split("/").pop()!.replace(/\.(md|markdown)$/i, ""));
      moveDoc(path, to);
      emit(String(args.chatId), { kind: "doc_saved", from: path, to });
      path = to;
    }
    const pinned = pinnedByProject.get(project) ?? [];
    if (!pinned.includes(path)) pinnedByProject.set(project, [...pinned, path]);
    return path;
  },
  unpin_doc: (args: Args) => void unpin(String(args.path)),
  all_pinned_docs: () =>
    [...pinnedByProject].flatMap(([project, pinned]) =>
      pinned.filter((path) => docsByPath.has(path)).map((path) => ({ ...docEntry(project, path), project })),
    ),
  chat_folder: (args: Args) => chatFolder(projectOf(String(args.chatId)), String(args.chatId)),
  rename_doc: (args: Args) => {
    const from = String(args.path);
    let name = String(args.name).trim();
    if (!name) throw "Give it a name.";
    if (isPage(from)) name += isPage(name) ? "" : ".html";
    else if (!/\.(md|markdown)$/i.test(name)) name += ".md";
    const to = `${from.slice(0, from.lastIndexOf("/"))}/${name}`;
    if (to === from) return from;
    if ([...docsByPath.keys()].some((p) => p.toLowerCase() === to.toLowerCase() && p !== from)) throw `There's already a doc named ${name}.`;
    moveDoc(from, to);
    for (const [project, pinned] of pinnedByProject) pinnedByProject.set(project, pinned.map((p) => (p === from ? to : p)));
    emit(String(args.chatId), { kind: "doc_saved", from, to });
    return to;
  },
  move_doc_to_chat: (args: Args) => {
    const from = String(args.path);
    const to = `${chatFolder(String(args.project), String(args.chatId))}/${from.split("/").pop()}`;
    unpin(from);
    moveDoc(from, to);
    emit(String(args.chatId), { kind: "doc_saved", from, to });
    return to;
  },
  delete_doc: (args: Args) => {
    const path = String(args.path);
    unpin(path);
    docsByPath.delete(path);
    goneDocs.add(path);
  },
};

/** A doc as the docs menu lists it. */
function docEntry(project: string, path: string) {
  return {
    path,
    name: path.split("/").pop()!,
    title: isPage(path) ? pageTitle(docsByPath.get(path) ?? "") : docTitle(docsByPath.get(path) ?? ""),
    modified: docTimes.get(path) ?? 0,
    pinned: (pinnedByProject.get(project) ?? []).includes(path),
  };
}

/** `<folder>/<stem>.md`, or `-2`, `-3`... when a doc has that name. */
function freePath(folder: string, stem: string): string {
  for (let n = 1; ; n++) {
    const path = `${folder}/${n === 1 ? stem : `${stem}-${n}`}.md`;
    if (![...docsByPath.keys()].some((p) => p.toLowerCase() === path.toLowerCase())) return path;
  }
}

function unpin(path: string) {
  for (const [project, pinned] of pinnedByProject) pinnedByProject.set(project, pinned.filter((p) => p !== path));
}

/** When each doc last changed, for the docs menu's order. */
const docTimes = new Map<string, number>();
/** Docs deleted in the docs menu: reading one fails as it would on disk. */
const goneDocs = new Set<string>();
const seeded = new Set<string>();

/** A few docs per chat and project, so the docs menu has something to show. */
function seedDocs(project: string, chatId: string) {
  if (seeded.has(chatId)) return;
  seeded.add(chatId);
  const put = (path: string, text: string, ago: number) => {
    if (docsByPath.has(path) || goneDocs.has(path)) return;
    docsByPath.set(path, text);
    docTimes.set(path, Date.now() - ago * 60_000);
  };
  put(`${chatFolder(project, chatId)}/memory-notes.md`, "# Memory notes\n\nWhat each part holds.", 5);
  put(`${chatFolder(project, chatId)}/pr-badge-timing.md`, "# PR badge timing\n\nWhen the badge checks.", 50);
  put(
    `${chatFolder(project, chatId)}/sign-in-mockup.html`,
    "<!doctype html><title>Sign-in mockup</title><style>body{font:16px system-ui;margin:2rem}</style>" +
      "<h1>Sign in</h1><p>A page drawn as it is written.</p><button onclick=\"this.textContent='Pressed'\">Continue</button>",
    20,
  );
  if (chatId === "planning") put(`${chatFolder(project, chatId)}/notes.md`, OLD_NOTES, 90);
  put(`${projectHome(project)}/docs/TODO.md`, "- [ ] Docs menu\n- [ ] Pinned docs", 20);
  put(`${projectHome(project)}/docs/ADE chat search and memory.md`, "# ADE chat search and memory", 2000);
}

function moveDoc(from: string, to: string) {
  const text = docsByPath.get(from) ?? "";
  for (const [, src] of text.matchAll(/\((assets\/paste-[\w.-]+)\)/g)) {
    const image = docImages.get(`${folderOf(from)}/${src}`);
    if (image) docImages.set(`${folderOf(to)}/${src}`, image);
  }
  docsByPath.set(to, text);
  docsByPath.delete(from);
  goneDocs.add(from);
  goneDocs.delete(to);
  docTimes.set(to, docTimes.get(from) ?? Date.now());
}

// ---- The terminal: a pretend shell that echoes and answers a few commands ----

type PreviewTab = { id: string; project: string; label: string; running: string | null; closed: boolean; worktree: string | null; failed?: boolean };
const termTabs: PreviewTab[] = [];
const termOutput = new Map<string, string>();
const termSinks = new Map<string, { callback: number; index: number }>();
const termLine = new Map<string, string>();
let nextTab = 1;
const esc = "\x1b";
const promptFor = (tab: PreviewTab) =>
  `${esc}[36m~/${tab.project.split("/").pop()}${esc}[0m ${esc}[90mmain${esc}[0m % `;

function termInfo(project: string) {
  return termTabs
    .filter((t) => t.project === project)
    .map((t) => ({ id: t.id, title: t.running ? t.running.split(" ")[0] : t.label, running: t.running, closed: t.closed, done: false, failed: !!t.failed, worktree: t.worktree }));
}
function termSend(id: string, text: string) {
  termOutput.set(id, (termOutput.get(id) ?? "") + text);
  const sink = termSinks.get(id);
  if (sink) callbacks.get(sink.callback)?.({ message: text, index: sink.index++ });
}
function termTabsChanged(project: string) {
  emit("", { kind: "terminal_tabs", project, tabs: termInfo(project) });
}
function addTab(project: string, label: string, worktree: string | null, output = ""): PreviewTab {
  const tab: PreviewTab = { id: `t${nextTab++}`, project, label, running: null, closed: false, worktree };
  termTabs.push(tab);
  termOutput.set(tab.id, output || promptFor(tab));
  return tab;
}
{
  const project = `${home}/code/tilde`;
  const shell = addTab(project, "tilde", null);
  termOutput.set(
    shell.id,
    [
      `${promptFor(shell)}ls src/lib/panel`,
      "BrowserView.svelte  PanelBar.svelte  SidePanel.svelte  TerminalView.svelte",
      `${promptFor(shell)}git status -s`,
      ` ${esc}[31mM${esc}[0m src/lib/panel/SidePanel.svelte`,
      `${esc}[31m??${esc}[0m scratch/`,
      promptFor(shell),
    ].join("\r\n"),
  );
  const server = addTab(project, "tilde", null);
  server.running = "python3 -m http.server 8000";
  termOutput.set(
    server.id,
    [
      `${promptFor(server)}python3 -m http.server 8000`,
      "Serving HTTP on :: port 8000 (http://[::]:8000/) ...",
      `::1 - - [15/Nov/2026 14:02:11] "GET / HTTP/1.1" ${esc}[32m200${esc}[0m -`,
      `::1 - - [15/Nov/2026 14:02:14] "GET /api/items HTTP/1.1" ${esc}[31m404${esc}[0m -`,
      "",
    ].join("\r\n"),
  );
  // A tab an agent opened, whose command failed.
  const tests = addTab(project, "tilde", null);
  tests.failed = true;
  termOutput.set(
    tests.id,
    [
      `${promptFor(tests)}npm test`,
      `${esc}[31m✗${esc}[0m sidebar > folds a project (12 ms)`,
      "Tests: 1 failed, 41 passed",
      promptFor(tests),
    ].join("\r\n"),
  );
}

Object.assign(commands, {
  terminal_tabs: (args: Args) => termInfo(String(args.project)),
  terminal_new: (args: Args) => {
    const project = String(args.project);
    const worktree = args.worktree ? String(args.worktree) : null;
    const tab = addTab(project, args.label ? String(args.label) : project.split("/").pop() ?? "shell", worktree);
    termTabsChanged(project);
    return termInfo(project).find((t) => t.id === tab.id);
  },
  terminal_attach: (args: Args) => {
    const id = String(args.tab);
    const callback = (args.onData as { id: number }).id;
    termSinks.set(id, { callback, index: 0 });
    const kept = termOutput.get(id) ?? "";
    termOutput.set(id, "");
    termSend(id, kept);
  },
  terminal_write: (args: Args) => {
    const id = String(args.tab);
    const tab = termTabs.find((t) => t.id === id);
    if (!tab) throw "That terminal tab is gone";
    const data = String(args.data);
    if (tab.running && data === "\x03") {
      tab.running = null;
      termSend(id, `^C\r\n${promptFor(tab)}`);
      termTabsChanged(tab.project);
      return;
    }
    if (tab.running) return;
    for (const ch of data) {
      const line = termLine.get(id) ?? "";
      if (ch === "\r") {
        termLine.set(id, "");
        if (tab.failed) {
          tab.failed = false;
          termTabsChanged(tab.project);
        }
        const answer: Record<string, string> = {
          ls: "PLAN.md  package.json  src  src-tauri",
          pwd: tab.worktree ?? tab.project,
          "echo hello": "hello",
        };
        if (line.startsWith("sleep") || line.startsWith("python3")) {
          tab.running = line;
          termSend(id, "\r\n");
          termTabsChanged(tab.project);
        } else termSend(id, `\r\n${line && (answer[line] ?? `zsh: command not found: ${line.split(" ")[0]}`)}${line ? "\r\n" : ""}${promptFor(tab)}`);
      } else if (ch === "\x7f") {
        if (line) {
          termLine.set(id, line.slice(0, -1));
          termSend(id, "\b \b");
        }
      } else if (ch >= " ") {
        termLine.set(id, line + ch);
        termSend(id, ch);
      }
    }
  },
  terminal_resize: () => {},
  terminal_place: () => {},
  terminal_running: (args: Args) => termTabs.find((t) => t.id === args.tab)?.running ?? null,
  terminal_close: (args: Args) => {
    const at = termTabs.findIndex((t) => t.id === args.tab);
    if (at < 0) return;
    const [tab] = termTabs.splice(at, 1);
    termTabsChanged(tab.project);
  },
  terminal_move: (args: Args) => {
    const tab = termTabs.find((t) => t.id === args.tab);
    if (!tab) return;
    const others = termTabs.filter((t) => t !== tab && t.project === tab.project);
    termTabs.splice(termTabs.indexOf(tab), 1);
    const next = others[Number(args.to)];
    termTabs.splice(next ? termTabs.indexOf(next) : termTabs.length, 0, tab);
    termTabsChanged(tab.project);
  },
  terminal_text: (args: Args) => termOutput.get(String(args.tab)) ?? "",
  close_window: () => {},
  title_bar: () => {},
  dev_build: () => false,
  set_app_icon: () => {},
  "plugin:window|current_monitor": () => {
    const scaleFactor = window.devicePixelRatio || 1;
    const fullW = window.screen?.width || 1512;
    const fullH = window.screen?.height || 982;
    const availW = window.screen?.availWidth || 1512;
    const availH = window.screen?.availHeight || 944;
    return {
      name: "Built-in Retina Display",
      scaleFactor,
      position: { x: 0, y: 0 },
      size: { width: Math.round(fullW * scaleFactor), height: Math.round(fullH * scaleFactor) },
      workArea: {
        position: { x: 0, y: 0 },
        size: { width: Math.round(availW * scaleFactor), height: Math.round(availH * scaleFactor) },
      },
    };
  },
  update_check: () => null,
  update_install: () => {},
  // The dropdown is a second page here (`/preview.html?window=menubar`), fed by
  // what the main page last sent, as the core passes it on.
  menubar_sync: (args: Args) => localStorage.setItem("preview.menubar", JSON.stringify(args.snapshot)),
  menubar_state: () => JSON.parse(localStorage.getItem("preview.menubar") ?? "null"),
  menubar_pop: () => {},
  menubar_show: () => {},
  menubar_hide: () => {},
  menubar_resize: () => {},
  menubar_action: () => {},
});

(window as any).__TAURI_INTERNALS__ = {
  transformCallback(callback: Callback) {
    const id = nextCallback++;
    callbacks.set(id, callback);
    return id;
  },
  unregisterCallback(id: number) {
    callbacks.delete(id);
  },
  async invoke(command: string, args: Args = {}) {
    const handler = commands[command];
    if (!handler) throw new Error(`The preview has no stand-in for "${command}"`);
    return handler(args);
  },
};

const isMenubar = new URLSearchParams(location.search).get("window") === "menubar";
if (isMenubar) document.documentElement.classList.add("menubar");
mount(isMenubar ? MenubarApp : App, { target: document.getElementById("app")! });
(window as any).__drop = dropFiles;

// For screenshots: `#open=<chat id>` opens that chat, `&trash` opens the
// sidebar's trash list, `&browser` the panel's browser view, `&terminal`
// its terminal and `&info` chat info (`&agent` also opens the first subagent).
const wanted = new URLSearchParams(location.hash.slice(1));
setTimeout(() => {
  const title = [...projects.flatMap((p) => p.sessions), ...trash].find((s) => s.id === wanted.get("open"))?.title;
  if (wanted.has("trash")) document.querySelector<HTMLButtonElement>("aside .trash button")?.click();
  setTimeout(() => {
    if (!title) return;
    const buttons = [...document.querySelectorAll<HTMLButtonElement>("aside button.open")];
    buttons.find((b) => b.textContent?.includes(title))?.click();
    if (wanted.has("browser")) {
      setTimeout(() => {
        document.querySelector<HTMLButtonElement>('header.bar button[title="browser"]')?.click();
      }, 200);
    }
    if (wanted.has("info")) {
      setTimeout(() => {
        document.querySelector<HTMLButtonElement>('header.bar button[title="chat info"]')?.click();
        if (wanted.has("agent")) setTimeout(() => document.querySelector<HTMLButtonElement>(".page .agent")?.click(), 200);
      }, 600);
    }
    if (wanted.has("terminal")) {
      setTimeout(() => {
        document.querySelector<HTMLButtonElement>('header.bar button[title="terminal"]')?.click();
      }, 200);
    }
  }, 100);
}, 400);
