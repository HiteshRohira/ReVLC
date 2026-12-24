import { player } from "./player.svelte";
import { ui } from "./ui.svelte";

// A click on the picture plays or pauses; a double click goes fullscreen.
// The pause waits a moment to see whether a second click follows, so going
// fullscreen doesn't stutter the video. A double click slower than that
// wait undoes the pause it already made.
const WAIT_MS = 220;
/** How long after the first click a second one still counts as a double
 *  click: the longest double-click time Windows and macOS let users set. */
const DOUBLE_MS = 1000;

let timer: ReturnType<typeof setTimeout> | undefined;
let firstAt = 0;
let toggledAt = -Infinity;
/** The press closed a menu: that click only closes it. */
let closingMenu = false;

// Capture, and registered before any component's listener, so it sees
// whether a menu, popover or dropdown was open before the press closes it.
if (typeof window !== "undefined") {
  window.addEventListener(
    "pointerdown",
    () => (closingMenu = ui.openMenus > 0 || ui.menu !== null || !!document.querySelector('[role="menu"], [role="listbox"]')),
    { capture: true },
  );
}

/** Whether the last press only closed a menu. */
export const closedMenu = () => closingMenu;

/** On the video itself, or what stands in for it (the audio screen), not a control. */
function onBackdrop(e: MouseEvent) {
  return e.target === e.currentTarget || !!(e.target as Element | null)?.closest?.("[data-backdrop]");
}

/** For the click handler of the video's backdrop (not its controls). */
export function videoClick(e: MouseEvent) {
  if (!onBackdrop(e) || e.button !== 0) return;
  // The zoomed strip is open: the click closes it and plays from its spot.
  if (player.closeStrip) {
    player.closeStrip();
    return;
  }
  // The second click of a double click: `videoDoubleClick` takes it.
  if (e.detail > 1) {
    clearTimeout(timer);
    timer = undefined;
    return;
  }
  if (closingMenu || !player.active) return;
  firstAt = e.timeStamp;
  clearTimeout(timer);
  timer = setTimeout(() => {
    timer = undefined;
    // Stopped (Back, Escape) in the meantime: nothing to pause.
    if (!player.active) return;
    toggledAt = firstAt;
    player.togglePause();
  }, WAIT_MS);
}

export function videoDoubleClick(e: MouseEvent, fullscreen: () => void) {
  if (!onBackdrop(e)) return;
  clearTimeout(timer);
  timer = undefined;
  if (toggledAt === firstAt && e.timeStamp - firstAt < DOUBLE_MS) {
    toggledAt = -Infinity;
    player.togglePause();
  }
  fullscreen();
}
