import { invoke } from "@tauri-apps/api/core";
import { readFullscreen } from "./fullscreen";
import { player } from "./player.svelte";
import { ui } from "./ui.svelte";

// The mini player: this window, made small and kept on top (see
// src-tauri/src/mini_player). `ui.mini` says whether it is one now.

/** The user's crop or aspect ratio as a number, which decides the picture's shape; else null. */
export function chosenAspect(): number | null {
  const [w, h] = (player.crop ?? player.aspect ?? "").split(":").map(Number);
  return w > 0 && h > 0 ? w / h : null;
}

// One change at a time: a second key press waits for the first.
let last: Promise<void> = Promise.resolve();
const inTurn = (work: () => Promise<void>) => (last = last.then(work));

export function enterMini() {
  return inTurn(async () => {
    if (ui.mini) return;
    if (!player.active) {
      player.notify("info", "Nothing is playing");
      return;
    }
    ui.menu = null;
    ui.dialog = null;
    ui.helpOpen = false;
    if (ui.side === "messages") ui.side = null;
    // Before the window shrinks, so the full controls are never squeezed into it.
    ui.mini = true;
    try {
      await invoke("mini_enter", { aspect: chosenAspect() });
      await readFullscreen();
    } catch (e) {
      ui.mini = false;
      player.notify("error", `The mini player couldn't open: ${e}`);
    }
  });
}

/** Back to the full window as it was, or to fullscreen. */
export function leaveMini(fullscreen = false) {
  return inTurn(async () => {
    if (!ui.mini) return;
    try {
      await invoke("mini_exit", { fullscreen });
      await readFullscreen();
    } catch (e) {
      player.notify("error", String(e));
    }
    ui.mini = false;
  });
}

export const toggleMini = () => (ui.mini ? leaveMini() : enterMini());
