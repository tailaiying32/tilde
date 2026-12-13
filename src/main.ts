import { mount } from "svelte";
import App from "./App.svelte";
import MenubarApp from "./lib/menubar/MenubarApp.svelte";
import { logUi } from "./lib/ipc";
import { watchLoops } from "./lib/loopWatch";

const isMenubar = new URLSearchParams(window.location.search).get("window") === "menubar";

// On a Mac the window draws into its own title bar (see tauri.conf.json), and
// the sidebar leaves room at its top for the window buttons.
if (navigator.userAgent.includes("Mac")) document.documentElement.classList.add("mac");
if (navigator.userAgent.includes("Windows")) document.documentElement.classList.add("win");
if (isMenubar) document.documentElement.classList.add("menubar");

// Settings saved before the app was renamed from Harness keep working: each
// `harness.` entry is copied to its `tilde.` name once, unless that is set.
if (!isMenubar) {
  for (const key of Object.keys(localStorage)) {
    if (!key.startsWith("harness.")) continue;
    const renamed = "tilde." + key.slice("harness.".length);
    if (localStorage.getItem(renamed) === null) localStorage.setItem(renamed, localStorage.getItem(key)!);
  }
}

// Errors in the window's own code go to the app's log file, the menu bar
// popup's marked as its own.
const from = isMenubar ? "menubar: " : "";
addEventListener("error", (e) => logUi("error", `${from}${e.message} (${e.filename}:${e.lineno})`));
addEventListener("unhandledrejection", (e) => logUi("error", `${from}unhandled: ${e.reason?.stack ?? String(e.reason)}`));
watchLoops(isMenubar ? "menubar" : "main");

mount(isMenubar ? MenubarApp : App, { target: document.getElementById("app")! });
