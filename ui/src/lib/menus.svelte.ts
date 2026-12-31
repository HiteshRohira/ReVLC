import { asksForMenu, type MenuSpot } from "./ContextMenu.svelte";
import { isMac, isWindows } from "./platform";
import { player } from "./player.svelte";

/** What a menu's row says, and does. */
export type MenuItem = [string, () => unknown];

/** The right-click menu of a tile or row, one at a time. Home draws it. */
let shown = $state.raw<{ key: string; at: MenuSpot; name: string; items: MenuItem[] } | null>(null);

export const contextMenu = {
  get shown() {
    return shown;
  },
  close: () => (shown = null),
  /** Whether the menu is open for `key`, which stays lit meanwhile. */
  isFor: (key: string) => shown?.key === key,
  /** What a tile or row needs to have a menu, from the mouse and the keyboard. */
  on(key: string, name: string, items: () => MenuItem[]) {
    const open = (e: Event, at: MenuSpot) => {
      e.preventDefault();
      shown = { key, at, name, items: items() };
    };
    return {
      oncontextmenu: (e: MouseEvent) => open(e, { x: e.clientX, y: e.clientY }),
      onkeydown: (e: KeyboardEvent) => {
        if (!asksForMenu(e)) return;
        e.stopPropagation();
        const r = (e.target as Element).getBoundingClientRect();
        open(e, { x: r.left + 12, y: r.top + 12 });
      },
    };
  },
};

/** The menu of something that plays. `file`: where it is, if that's a file here. */
export function playMenu(play: () => unknown, queue: () => unknown, file?: string): MenuItem[] {
  const items: MenuItem[] = [["Play", play], ["Add to queue", queue]];
  if (file && !file.includes("://")) items.push([isMac ? "Show in Finder" : isWindows ? "Show in Explorer" : "Show in folder", () => player.showInFolder(file)]);
  return items;
}
