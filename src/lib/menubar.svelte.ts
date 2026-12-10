// Main-window bridge for the Mac menu bar icon and quick-act dropdown.
// Keeps the main window as the single source of truth: watches blocked chats
// and theme changes, pushes a lightweight snapshot to Rust, triggers auto-pop
// on newly arriving asks, and executes answers relayed back from the dropdown.

import { listen } from "@tauri-apps/api/event";
import {
  menubarPop,
  menubarSync,
  type MenubarAction,
  type MenubarActivity,
  type MenubarItem,
  type MenubarSnapshot,
} from "./ipc";
import type { AppState } from "./state/app.svelte";
import { PLAN_TAB, type ApprovalItem, type Chat } from "./state/chat.svelte";
import { currentTheme, loadPrefs, LOOK_CHANGED, themeVars } from "./themes";

const folderName = (path: string) => path.split(/[\\/]/).filter(Boolean).pop() ?? "";

/**
 * Starts syncing blocked chats and look settings to the menu bar dropdown, and
 * listening for user actions sent back from it. Returns a teardown function.
 */
export function mountMenubarBridge(app: AppState): () => void {
  let loadedChats = $state<Record<string, Chat>>({});
  let lookTick = $state(0);
  const inFlight = new Set<string>();
  const seenRequests = new Set<string>();
  let initialized = false;
  let lastSyncKey = "";

  const onLook = () => {
    lookTick++;
  };
  window.addEventListener(LOOK_CHANGED, onLook);

  // Relay actions performed inside the menu bar dropdown onto the real Chat instances.
  let unlisten: (() => void) | null = null;
  let disposed = false;
  void listen<MenubarAction>("menubar:action", (event) => {
    if (!disposed) void handleAction(app, event.payload);
  }).then((fn) => {
    if (disposed) fn();
    else unlisten = fn;
  });

  const stop = $effect.root(() => {
    $effect(() => {
      void lookTick;
      const loaded = app.loaded;
      const waiting = app.waiting;
      const currentChat = app.current;
      const paused = !app.menubarPopups;
      const always = app.menubarPopupsInFront;

      // Ensure every waiting chat is loaded so we can read its openAsk and lastSaid.
      let pendingLoads = false;
      for (const { session } of waiting) {
        if (session.id === currentChat.sessionId) continue;
        if (!loadedChats[session.id]) {
          pendingLoads = true;
          if (!inFlight.has(session.id)) {
            inFlight.add(session.id);
            void app
              .peek(session.id)
              .then((found) => {
                if (found && !disposed) loadedChats = { ...loadedChats, [session.id]: found };
              })
              .finally(() => inFlight.delete(session.id));
          }
        }
      }

      // Build ordered blocked items (newest first, including app.current).
      const items: MenubarItem[] = [];
      const seenSession = new Set<string>();
      for (const { session, project } of waiting) {
        const chat = session.id === currentChat.sessionId ? currentChat : loadedChats[session.id];
        const ask = chat?.openAsk ?? null;
        if (!chat || !ask) continue;
        seenSession.add(session.id);
        items.push({
          sessionId: session.id,
          title: session.title || "untitled",
          projectName: folderName(project.path),
          root: chat.root,
          agent: chat.agent,
          said: chat.lastSaid,
          ask: cloneAsk(ask),
        });
      }

      // A brand-new chat on turn 1 may block before its first sidebar refresh completes.
      if (currentChat.openAsk && !seenSession.has(currentChat.sessionId)) {
        items.unshift({
          sessionId: currentChat.sessionId,
          title: currentChat.title || "untitled",
          projectName: folderName(currentChat.projectPath),
          root: currentChat.root,
          agent: currentChat.agent,
          said: currentChat.lastSaid,
          ask: cloneAsk(currentChat.openAsk),
        });
      }

      // What the other chats are doing, for the dropdown when nothing waits.
      const activity: MenubarActivity = { working: [], unseen: [] };
      let currentListed = false;
      for (const project of app.projects) {
        for (const session of project.sessions) {
          if (session.id === currentChat.sessionId) currentListed = true;
          const dot = app.dot(session.id);
          if (dot !== "working" && dot !== "unseen") continue;
          activity[dot].push({
            sessionId: session.id,
            title: session.title || "untitled",
            projectName: folderName(project.path),
          });
        }
      }
      // A brand-new chat works through its first turn before the sidebar lists it.
      if (!currentListed && app.dot(currentChat.sessionId) === "working") {
        activity.working.unshift({
          sessionId: currentChat.sessionId,
          title: currentChat.title || "untitled",
          projectName: folderName(currentChat.projectPath),
        });
      }
      activity.unseen.sort((a, b) => (app.needsAt[b.sessionId] ?? 0) - (app.needsAt[a.sessionId] ?? 0));

      const theme = currentTheme();
      const prefs = loadPrefs();
      const snapshot: MenubarSnapshot = {
        items,
        activity,
        paused,
        themeVars: themeVars(theme),
        dark: theme.dark,
        size: prefs.size,
        fontSize: prefs.fontSize,
      };

      const key = JSON.stringify(snapshot);
      let synced: Promise<void> | null = null;
      if (key !== lastSyncKey) {
        lastSyncKey = key;
        synced = menubarSync(snapshot, items.length).catch(() => {});
      }

      // Seed existing requests once startup finishes so old asks never pop on launch.
      if (!initialized) {
        if (loaded && !pendingLoads) {
          for (const item of items) {
            const ask = item.ask as ApprovalItem;
            seenRequests.add(ask.requestId);
          }
          initialized = true;
        }
        return;
      }

      // Trigger auto-drop for any newly arriving blocked ask after the snapshot syncs.
      let newestFresh: string | null = null;
      let inFront = false;
      for (const item of items) {
        const ask = item.ask as ApprovalItem;
        if (!seenRequests.has(ask.requestId)) {
          seenRequests.add(ask.requestId);
          if (!newestFresh) {
            newestFresh = ask.requestId;
            // The chat on screen shows its own ask: no pop-up for it while Tilde is in front.
            inFront = always && item.sessionId !== currentChat.sessionId;
          }
        }
      }
      if (newestFresh && !paused) {
        const reqId = newestFresh;
        const front = inFront;
        if (synced) void synced.then(() => menubarPop(reqId, front).catch(() => {}));
        else void menubarPop(reqId, front).catch(() => {});
      }
    });
  });

  return () => {
    disposed = true;
    window.removeEventListener(LOOK_CHANGED, onLook);
    unlisten?.();
    stop();
  };
}

/** Strips Svelte proxies so the ask serializes cleanly over Tauri IPC. */
function cloneAsk(ask: ApprovalItem): ApprovalItem {
  return JSON.parse(JSON.stringify(ask)) as ApprovalItem;
}

async function handleAction(app: AppState, action: MenubarAction): Promise<void> {
  switch (action.kind) {
    case "toggle_pause":
      app.setMenubarPopups(!app.menubarPopups);
      return;
    case "open_tilde":
      return;
    case "open_chat":
      await app.open(action.sessionId);
      return;
    case "open_plan":
      await app.open(action.sessionId);
      app.current.openPanel(PLAN_TAB);
      return;
    case "open_doc":
      await app.open(action.sessionId);
      void app.current.openFile(action.path);
      return;
    case "open_image":
      await app.open(action.sessionId);
      app.current.openImage({ path: action.path });
      return;
    case "answer":
    case "worktree":
    case "site":
    case "new_chats": {
      const chat =
        action.sessionId === app.current.sessionId
          ? app.current
          : await app.peek(action.sessionId);
      if (!chat) return;
      const ask = chat.openAsk;
      if (!ask || ask.requestId !== action.requestId) return;
      if (action.kind === "answer") {
        await chat.answer(ask, action.decision, action.message, action.answers);
      } else if (action.kind === "worktree") {
        await chat.chooseWorktree(ask, action.choice);
      } else if (action.kind === "site") {
        await chat.chooseSite(ask, action.decision);
      } else if (action.kind === "new_chats") {
        await chat.chooseNewChats(ask, action.choice);
      }
      return;
    }
  }
}
