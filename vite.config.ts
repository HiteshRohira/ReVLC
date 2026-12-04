import { defineConfig } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

// https://v2.tauri.app/start/frontend/vite/
export default defineConfig({
  root: "ui",
  plugins: [svelte()],
  clearScreen: false,
  server: { port: 1420, strictPort: true, watch: { ignored: ["**/src-tauri/**"] } },
  build: {
    outDir: "../dist",
    emptyOutDir: true,
    target: "safari16",
    rollupOptions: {
      output: {
        // Keep core startup code together so WKWebView/WebView2 avoids a
        // multi-file module graph waterfall before first paint, while lazy-
        // loaded views and dialogs remain separate chunks.
        manualChunks(id) {
          if (
            id.includes("/node_modules/svelte/") ||
            id.includes("/node_modules/@tauri-apps/") ||
            id.includes("/ui/src/lib/player.svelte.ts") ||
            id.includes("/ui/src/lib/settings.svelte.ts") ||
            id.includes("/ui/src/lib/theme.svelte.ts") ||
            id.includes("/ui/src/lib/ui.svelte.ts") ||
            id.includes("/ui/src/lib/updater.svelte.ts") ||
            id.includes("/ui/src/lib/actions.ts") ||
            id.includes("/ui/src/lib/boot.ts") ||
            id.includes("/ui/src/lib/events.ts") ||
            id.includes("/ui/src/lib/platform.ts") ||
            id.includes("/ui/src/lib/releaseName.ts") ||
            id.includes("/ui/src/lib/tooltip.ts") ||
            id.includes("/ui/src/lib/videoClick.ts") ||
            id.includes("/ui/src/lib/Home.svelte") ||
            id.includes("/ui/src/lib/UpdateButton.svelte")
          ) {
            return "index";
          }
        },
      },
    },
  },
});
