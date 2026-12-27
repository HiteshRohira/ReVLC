import { invoke } from "@tauri-apps/api/core";

type Kept = { parts: [number, number][]; waiting: boolean };
const NONE: Kept = { parts: [], waiting: false };

/** What's in memory of the web video playing: the parts (from and to in ms)
    a skip into needs no download, and whether a download holds playback up. */
export const kept = $state<Kept>({ ...NONE });

/** Keeps `kept` up to date until the returned function is called. Stops after
    several `null` replies (radio, podcasts, HLS or uncached streams) and slows
    down while paused. */
export function followKept(isPaused: () => boolean = () => false) {
  let gone = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let misses = 0;

  const schedule = () => {
    if (gone) return;
    timer = setTimeout(ask, isPaused() ? 1000 : 250);
  };

  const ask = async () => {
    if (gone) return;
    if (document.hidden) {
      schedule();
      return;
    }
    const raw = await invoke<Kept | null>("player_kept").catch(() => null);
    if (gone) return;
    if (raw === null) {
      misses += 1;
      kept.waiting = false;
      if (kept.parts.length) kept.parts = [];
      if (misses >= 6) return;
    } else {
      misses = 0;
      kept.waiting = raw.waiting;
      // Only when it differs, so the seek bar isn't redrawn four times a second.
      if (String(raw.parts) !== String(kept.parts)) kept.parts = raw.parts;
    }
    schedule();
  };

  void ask();
  return () => {
    gone = true;
    clearTimeout(timer);
    Object.assign(kept, NONE);
  };
}
