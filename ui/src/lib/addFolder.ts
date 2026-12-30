import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { player } from "./player.svelte";
import { ui } from "./ui.svelte";

/** Asks for a folder, adds it to the library and shows it there. Plays nothing. */
export async function addFolder() {
  const dir = await openDialog({ directory: true, title: "Add a folder" });
  if (typeof dir !== "string") return;
  const name = dir.split(/[\\/]/).filter(Boolean).pop() ?? dir;
  // A big folder, or one on a network drive, takes a while to go through.
  const slow = setTimeout(() => player.notify("info", `Looking through ${name}…`), 500);
  const folder = await player.addFolder(dir);
  clearTimeout(slow);
  if (folder === null) return;
  const has = (list: { root: string }[]) => list.some((i) => i.root === folder);
  // A folder of music shows in Music, and so does a mixed one added from there.
  if (has(player.library.music) && (ui.homeView === "music" || !has(player.library.items))) ui.homeView = "music";
  else {
    ui.homeView = "videos";
    ui.folderToShow = folder;
  }
  // Over a video the library isn't on show.
  if (player.showing) player.notify("info", `Added ${name} to your library`);
}
