import { mount } from "svelte";
import App from "./App.svelte";
import "./app.css";
import "./forced-colors.css";
import { isMac, isWindows } from "./lib/platform";
import { installTooltips } from "./lib/tooltip";
import { getBootData, perfEnabled, perfMark } from "./lib/boot";

perfMark("ui_script_start", { perfNow: performance.now() });

// Lets styles make room for the macOS traffic lights or the Windows window buttons.
document.documentElement.dataset.platform = isMac ? "mac" : "windows";

// The webview's own right-click menu (Back, Reload, Print…) isn't the app's.
// Text fields keep theirs for cut, copy and paste.
document.addEventListener("contextmenu", (e) => {
  const t = e.target as HTMLElement | null;
  if (!t?.closest("input, textarea, [contenteditable]")) e.preventDefault();
});

// Nor is the window's menu, which a tap of Alt or F10 asks Windows for: there
// is none, and Windows would wait for a key in it (see surface_windows in the
// core, which has the last word). Shift+F10 is a right-click.
if (isWindows) {
  addEventListener("keyup", (e) => {
    if (e.key === "Alt" || (e.key === "F10" && !e.shiftKey)) e.preventDefault();
  });
}

installTooltips();

// One bundle serves both windows; the settings window opens with ?view=settings.
const view = new URLSearchParams(location.search).get("view");
const target = document.getElementById("app")!;

function recordMounted(viewName: string) {
  perfMark("ui_mounted", { view: viewName, perfNow: performance.now() });
  requestAnimationFrame(() => {
    const detail: Record<string, unknown> = { view: viewName, perfNow: performance.now() };
    if (perfEnabled()) {
      detail.bootLibraryItems = getBootData()?.library?.items.length ?? null;
      const nav = performance.getEntriesByType("navigation")[0] as PerformanceNavigationTiming | undefined;
      if (nav) {
        detail.nav = {
          fetchStart: Math.round(nav.fetchStart * 10) / 10,
          responseEnd: Math.round(nav.responseEnd * 10) / 10,
          domInteractive: Math.round(nav.domInteractive * 10) / 10,
          domContentLoaded: Math.round(nav.domContentLoadedEventEnd * 10) / 10,
        };
      }
      detail.resources = performance.getEntriesByType("resource").map((r) => ({
        name: r.name.split("/").pop(),
        start: Math.round(r.startTime * 10) / 10,
        dur: Math.round(r.duration * 10) / 10,
      }));
    }
    perfMark("ui_first_paint", detail);
  });
}

let app: ReturnType<typeof mount> | undefined;
if (view === "settings") {
  import("./lib/SettingsApp.svelte").then(({ default: SettingsApp }) => {
    app = mount(SettingsApp, { target });
    recordMounted("settings");
  });
} else {
  app = mount(App, { target });
  recordMounted("main");
}
export default app;
