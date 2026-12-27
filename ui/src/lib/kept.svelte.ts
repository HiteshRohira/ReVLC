import { invoke } from "@tauri-apps/api/core";

type Kept = { parts: [number, number][]; waiting: boolean };
const NONE: Kept = { parts: [], waiting: false };

/** What's in memory of the web video playing: the parts (from and to in ms)
    a skip into needs no download, and whether a download holds playback up. */
export const kept = $state<Kept>({ ...NONE });

/** Keeps `kept` up to date until the returned function is called. */
export function followKept() {
  let gone = false;
  let asking = false;
  const ask = async () => {
    if (asking || document.hidden) return;
    asking = true;
    const now = (await invoke<Kept | null>("player_kept").catch(() => null)) ?? NONE;
    asking = false;
    if (gone) return;
    kept.waiting = now.waiting;
    // Only when it differs, so the seek bar isn't redrawn four times a second.
    if (String(now.parts) !== String(kept.parts)) kept.parts = now.parts;
  };
  ask();
  const timer = setInterval(ask, 250);
  return () => {
    gone = true;
    clearInterval(timer);
    Object.assign(kept, NONE);
  };
}
