import { getCurrentWindow } from "@tauri-apps/api/window";
import { ui } from "./ui.svelte";

/**
 * Notes whether the window is in fullscreen. Read after every change made here,
 * as a resize doesn't always tell: with a taskbar that hides by itself, a
 * maximised window on Windows is as large already. On macOS it's only settled
 * after the animation, which does resize it, as do changes made from outside.
 */
export async function readFullscreen() {
  ui.fullscreen = await getCurrentWindow().isFullscreen();
}

/** Puts the window in fullscreen or back as it was; without `on`, whichever it isn't. */
export async function setFullscreen(on?: boolean) {
  const win = getCurrentWindow();
  const now = await win.isFullscreen();
  if (now !== on) await win.setFullscreen(!now);
  await readFullscreen();
}
