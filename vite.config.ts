import { defineConfig, type Plugin } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

/**
 * Svelte stops an effect that keeps setting itself off, and in the built app
 * its error names no code. This hands the effect and the state it was
 * writing to the app's loop watcher (src/lib/loopWatch.ts) just before the
 * error, so the log can say which code looped. The build fails if Svelte's
 * code no longer has the spot, so an upgrade can't quietly drop it.
 */
function nameLoops(): Plugin {
  const SPOT = "function infinite_loop_guard() {";
  return {
    name: "tilde-name-loops",
    enforce: "pre",
    transform(code, id) {
      if (!/svelte\/src\/internal\/client\/reactivity\/batch\.js/.test(id)) return null;
      if (!code.includes(SPOT)) this.error("Svelte's loop guard has moved: update nameLoops in vite.config.ts");
      return {
        code: code.replace(SPOT, `${SPOT}\n\ttry { globalThis.__tildeLoop?.(last_scheduled_effect, current_batch); } catch {}\n`),
        map: null,
      };
    },
  };
}

// Settings follow Tauri's guidance: fixed port, and don't watch the Rust side.
export default defineConfig({
  plugins: [nameLoops(), svelte()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: "127.0.0.1",
    watch: { ignored: ["**/src-tauri/**"] },
  },
});
