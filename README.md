# Tilde

A lightweight, native desktop workspace for your coding agents. **[usetilde.dev](https://www.usetilde.dev)**

Supports **Claude Code**, **Codex**, **Antigravity**, and **Cursor** using your existing CLI logins.

Download for [macOS](https://github.com/tailaiying32/tilde/releases/latest/download/Tilde_aarch64.dmg) or [Windows](https://github.com/tailaiying32/tilde/releases/latest/download/Tilde_x64-setup.exe), or see [all releases](https://github.com/tailaiying32/tilde/releases).

> **Windows:** the installer isn't code signed yet, so Windows may say "Windows protected your PC". Pick **More info**, then **Run anyway**.

<!-- ![Tilde workspace with an active chat, plan, and inline comment dock](assets/screenshot.png) -->
https://github.com/user-attachments/assets/9fc43054-52ff-42cc-94f3-959f1f8f3c0a



## Why Tilde?
Most agent tools either wrap heavy Electron shells around a single vendor or optimize for running large parallel agent fleets hands-off. Tilde is built for staying hands-on with normal setups and finite token budgets. It puts one lightweight native UI in front of the CLIs already installed on your machine and owns the local context layer, so chats, docs, memory, and preferences stay portable across every agent—paired with a quiet, terminal-inspired interface and everyday quality-of-life tools.

## Features

### Agents & sessions
- **Four CLIs, existing logins:** Connect **Claude Code**, **Codex**, **Antigravity**, and **Cursor** in Settings using the CLI subscriptions already signed in on your machine.
- **Mid-chat agent switching:** Switch to any agent from the model menu mid-thread. Tilde carries the conversation history forward so the next agent picks up where the previous one left off.
- **Model, effort, and native plan approval:** Per-chat model and effort controls plus native plan mode and plan approval cards (`Approve` / `Keep planning`) across all agents.
- **Cursor usage and context meter:** Cursor's usage limits show in Settings (Mac), and Cursor chats show how full their context is. `/compact` in a Cursor chat sums it up and carries on in a fresh conversation that starts from the summary.
- **Message queueing and automatic idle pause:** Send follow-ups while an agent is still working (`queued`), and step away without wasting RAM. Idle sessions shut down their background process automatically and resume transparently on your next message.

### Context, docs, & memory
- **Live markdown side panel:** Plans and markdown docs open beside the chat in an editor that stays synced with your agent. Embedded images render inline in docs and plans, clicking markdown file links opens them directly as panel tabs, and docs get spellcheck underlines (skipping code and links).
- **HTML docs as live pages:** An `.html` file opens as a doc tab and runs as the page it is, scripts and all, in a sandboxed frame. Handy for prototypes, mockups, and interactive demos an agent writes for you, with `Cmd+F` and select-to-comment working the same as in markdown docs.
- **Chat-scoped and project-scoped docs:** Each chat keeps its own docs, and any doc can be promoted to shared project scope so every chat and worktree in the project sees it. Start a blank doc yourself with `Cmd+T`; its first heading becomes its title.
- **Cross-agent session recall:** Type `@` in the composer to attach any earlier chat in the project, or just ask. Every agent can search and read any prior sessions in the project.
- **Shared memory, preferences, and skills:** Project memory, global standing preferences, and imported skills follow your project automatically even if you move or rename its folder.
- **Agent-native composer menus:** Commands and skill triggers adapt to the active chat's agent, showing built-in commands alongside Tilde's own commands and imported skills.

### Inline comments
- **Comment directly on plans, docs, replies, and diffs:** Highlight any passage in a plan, side-panel markdown or HTML doc, the latest agent reply, or uncommitted diff lines (or press `Cmd+Enter` on a selection) to attach a comment right on the text.
- **Batched delivery with exact quotes:** Comments collect in a collapsible dock at the foot of the composer, plan bar, or Changes view, can be edited in place, and send together on your next turn with their exact quoted passages.

### Changes view (diff viewer & editor)
- **Side panel or full screen:** Review changes beside the chat (stacked or one file at a time, chosen per size in Settings) or expand to full screen with a resizable file tree and unified/split toggle.
- **Uncommitted, branch, or by prompt:** Compare uncommitted edits, the full branch against its base, or what a single prompt changed (each turn is snapshotted as a hidden git tree).
- **Fast navigation and inline context:** Step between changes, expand or fold unchanged-line gaps in place (remembered per chat), and handle large diffs cleanly without freezing.
- **Read-only diffs, full-file editing:** Keep diffs safe from accidental edits and switch to **edit file** whenever you want to make direct changes in the built-in editor.

### Git worktrees & PRs
- **Isolated worktrees on demand:** When a task warrants its own branch, agents prompt via an in-app approval card to spin up a worktree instead of editing your main checkout.
- **Instant setup without disk bloat:** New and restored worktrees clone git-ignored build folders, packages, and local secrets from the main repo using copy-on-write, so builds stay fast without duplicating gigabytes on disk.
- **In-app git actions:** Commit, sync (fetch, merge upstream, push), open a PR, merge, and pull main directly from Chat Info with a next-step button and action menu. Tilde runs git and `gh` itself while you write the commit messages and PR details.
- **Live PR tracking:** Branch status glyphs in the sidebar and PR badges in the footer track open, draft, merged, and closed GitHub pull requests, even on tasks split across multiple PRs.
- **Automatic cleanup and 30-day trash:** Idle worktrees stow uncommitted changes into a hidden git ref after 14 days and restore cleanly on the next message. Merged PRs remove the worktree and branch automatically once a wait you choose in Settings > Workspace passes (right away, 4 hours, 1 day, or 1 week), keeping your disk clean and Tilde's footprint small.

### Embedded terminal & side-panel browser
- **Project-scoped terminal:** Real login shell tabs shared across the project, with options to open tabs in the main checkout or the active chat's worktree. Agents can open new tabs (e.g., for dev servers) and read terminal output directly.
- **Side-panel browser:** Preview localhost apps or browse any website right beside the chat, with viewport sizing (**Fit**, **Screen**, device presets, rotate, and mobile emulation), persistent sign-in storage, sign-in popups, an "open in default browser" button, and built-in agent inspection tools (navigate, read DOM, click, type, check console logs, run JS, and capture screenshots). Agent browser access works on localhost and a per-project allow list, prompting with an approval card for other sites.

### Tilde in the terminal
- **`tilde` from any folder:** Install the command from Settings > Workspace, then type `tilde` in a terminal to chat in the folder you're in, with the same chats, agents, memory, and preferences as the app. It works with the app closed. Mac only for now.
- **Chats and controls:** `tilde -c` continues the folder's latest chat, `tilde resume` picks one, and `tilde list` lists them. Inside a chat, `/model`, `/mode`, `/chats`, and `/new` sit beside the agent's own commands and your skills, with completion as you type. `tilde -p "..."` prints one reply and exits, for scripts.
- **In step with the app:** A chat runs in one place at a time, the app or a terminal. What a chat did in the terminal shows up in the app when its window comes back to the front.

### Long runs & multitasking
- **Chat info view:** Dedicated side-panel view tracking context window usage, active task lists, background commands, and subagents.
- **Read-only side chat:** Open a quick tangent thread in the side panel to ask questions without interrupting or crowding an active run. If the tangent turns into real work, move it to the sidebar (right-click or drag its tab, or accept the agent's card) and it becomes a chat of its own with the agent's context intact.
- **Keep-awake (caffeinate):** A menu in the top bar (also available as an agent tool) prevents sleep during long runs, with three modes: smart (until no chat is working), 2 hours, or overnight until 8:00.
- **Split plans into parallel chats:** Explicitly ask an agent to spin up separate chats for complex tasks. Each child chat gets its own isolated brief, inspects the codebase, and waits for your go-ahead before editing.

### Workspace & UI
- **Light native footprint:** Built with Tauri 2 instead of Electron so the app stays small on memory and responsive across long sessions.
- **Mac menu bar alerts:** Chats waiting on you (a plan, a question, or an approval) appear in the menu bar, and a quick-act dropdown lets you answer without opening the window. Your app stays in front after you answer, and the popup can show while Tilde is in front (a setting).
- **Pinned chats and docs:** A pinned section at the top of the sidebar holds the chats and docs you reach for most, from any project. Pin by right-click or by dragging a chat, doc tab, or docs-menu row onto it.
- **Quiet terminal interface:** A calm, terminal-inspired UI organizes settings by category (Appearance, Providers, Workspace, Labs, Trash) and folds low-frequency controls away so your workspace stays uncluttered.
- **Labs:** Experimental switches in Settings. Currently includes universal yolo mode, which works across all agents (per chat, off by default).
- **Fast in-page search:** `Cmd+F` searches across chat threads, docs, HTML pages, diffs, the file editor, and tables.
- **Images as text tokens:** Pasted, dropped, or tool-returned images stay clean as `[image N]` tokens in chat and open in a full-space viewer (fit-to-window or actual pixels) on click. Web images in chat open in the same viewer.
- **Themes, persistent icon, and layout controls:** 20 built-in themes, 3 font sizes, a customizable app icon (kept in the macOS Dock even while closed), and a resizable side panel that drags smoothly into full-screen or collapses cleanly.

## Architecture

### Stack
- **Backend (`src-tauri/`):** Rust + Tauri 2, Tokio async runtime, bundled SQLite (`rusqlite`) for chat history and session state, `portable-pty` for terminal tabs, git diffing and per-prompt tree snapshots (`diff.rs`), and Tauri child WebViews (`browser.rs`) for the side-panel browser.
- **Frontend (`src/`):** Svelte 5 + TypeScript, CodeMirror 6 for live markdown docs/plans and the Changes file editor, `xterm.js` for embedded terminals, `markdown-it` + `highlight.js` for chat rendering and diff syntax highlighting.
- **Landing page (`site/`):** Standalone Vite + Svelte build (`vite.site.config.ts`) sharing only `src/app.css`, `src/lib/themeData.ts`, and `src/lib/appIcon.ts`.

### Agent drivers (`src-tauri/src/agent/`)
Tilde spawns the real CLI binaries already authenticated on your machine—no proxy, no API-key intermediary, and no custom prompt wrappers:

- **Claude Code** (`claude_code.rs`): bidirectional streaming JSON over stdin/stdout with session resume and live model/effort control requests.
- **Codex** (`codex.rs`): Codex CLI app-server protocol.
- **Antigravity & Cursor** (`acp.rs`, `antigravity.rs`, `cursor.rs`): newline-delimited JSON-RPC 2.0 over ACP (`agy acp` / `agent acp`).

Idle agent subprocesses are shut down automatically after inactivity so background chats hold zero agent process memory; the next user message resumes the session transparently by session ID.

### Built-in MCP bridge (`mcp_http.rs`)
Workspace capabilities—earlier chat search/read, side-panel browser control, terminal tab reads, side panel navigation, worktree prompts, multi-chat splitting, side-chat moves, and keep-awake—are exposed over local MCP servers. Every supported agent receives the same tool surface natively without modifying the underlying agent.

### Local storage (`~/.tilde/`)
Everything Tilde keeps for you lives on disk as plain files (tracked per project, resilient to moving or renaming project directories):

```text
~/.tilde/
├── preferences.md          # global standing instructions read by every agent
├── skills/                 # imported skills shared across agents
└── projects/
    └── <project>/
        ├── chats/          # chat-scoped docs (markdown and HTML)
        ├── docs/           # shared project docs across all chats & worktrees
        └── memory/         # shared project memory index and notes
```

Each agent also keeps its own transcript of every chat in its own folder (`~/.claude`, `~/.codex` and so on). Deleting a chat in Tilde removes Tilde's copy only; the agent's transcript stays until you delete it there.

## Requirements

- macOS (Apple Silicon) or Windows 10/11 (x64)
- At least one supported CLI installed and signed in (`claude`, `codex`, `agy`, or `cursor`)

## Feedback

Found a bug or want a feature? [Open an issue](https://github.com/tailaiying32/tilde/issues).

## Developing locally

Requires Node.js and a Rust toolchain.

```bash
npm install
npm run tauri dev      # run the desktop app
npm run dev            # frontend dev server (visit /preview.html for sample-data UI preview)
npm run dev:site       # landing page dev server on http://127.0.0.1:1430
npm run check          # Svelte + TypeScript checks
npm run build:site     # build site/dist for Vercel
```

## License

See [LICENSE](LICENSE).
