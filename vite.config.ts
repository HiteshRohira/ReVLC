import fs from "node:fs";
import path from "node:path";
import { defineConfig, type Plugin } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

/**
 * Rewrites barrel imports (`import { Play, Pause } from "@lucide/svelte"`) into
 * direct per-icon subpath imports (`@lucide/svelte/icons/play`). Without this,
 * Vite/Rolldown parses and transforms all ~4,200 Lucide icon modules on every
 * build.
 */
function lucideDirectImports(): Plugin {
  let iconMap: Map<string, string> | null = null;
  let rootDir = process.cwd();

  function loadIconMap(): Map<string, string> {
    if (iconMap) return iconMap;
    const map = new Map<string, string>();
    const distDir = path.resolve(rootDir, "../node_modules/@lucide/svelte/dist");
    const sources = [
      path.join(distDir, "icons/index.js"),
      path.join(distDir, "aliases/aliases.js"),
      path.join(distDir, "aliases/prefixed.js"),
      path.join(distDir, "aliases/suffixed.js"),
    ];
    // Matches `export { default as Name } from './foo.svelte'` and
    // `export { /* ... */ default as Alias } from '../icons/bar.js'`.
    const re = /export\s*\{[\s\S]*?default\s+as\s+(\w+)\s*\}\s*from\s*['"](?:\.\.?\/(?:icons\/)?)([^'"]+?)(?:\.svelte|\.js)['"]/g;
    for (const file of sources) {
      if (!fs.existsSync(file)) continue;
      const content = fs.readFileSync(file, "utf8");
      for (const m of content.matchAll(re)) {
        map.set(m[1], `@lucide/svelte/icons/${m[2]}`);
      }
    }
    iconMap = map;
    return map;
  }

  return {
    name: "revlc-lucide-direct-imports",
    // Not for the dev server: it bundles the icons once and keeps them, and
    // finding them one by one instead makes it reload pages that are open.
    apply: "build",
    configResolved(config) {
      rootDir = config.root;
    },
    transform(code, id) {
      if (id.includes("node_modules") || !code.includes("@lucide/svelte")) return null;
      const map = loadIconMap();
      if (map.size === 0) return null;

      let changed = false;
      const next = code.replace(
        /import\s*\{([^}]*)\}\s*from\s*(['"])@lucide\/svelte\2\s*;?/g,
        (full, specifiers: string) => {
          const direct: string[] = [];
          const fallback: string[] = [];
          for (const raw of specifiers.split(",")) {
            const spec = raw.trim();
            if (!spec) continue;
            if (spec.startsWith("type ")) {
              fallback.push(spec);
              continue;
            }
            const m = spec.match(/^(\w+)(?:\s+as\s+(\w+))?$/);
            const target = m ? map.get(m[1]) : undefined;
            if (m && target) {
              direct.push(`import ${m[2] ?? m[1]} from "${target}";`);
            } else {
              fallback.push(spec);
            }
          }
          if (direct.length === 0) return full;
          changed = true;
          if (fallback.length > 0) {
            direct.push(`import { ${fallback.join(", ")} } from "@lucide/svelte";`);
          }
          return direct.join("\n");
        },
      );
      return changed ? { code: next, map: null } : null;
    },
  };
}

// https://v2.tauri.app/start/frontend/vite/
export default defineConfig({
  root: "ui",
  plugins: [svelte(), lucideDirectImports()],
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
            return "core";
          }
        },
      },
    },
  },
});
