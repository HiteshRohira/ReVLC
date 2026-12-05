import { invoke } from "@tauri-apps/api/core";
import type { HistoryEntry, Library } from "./player.svelte";
import type { Settings } from "./settings.svelte";

export interface BootData {
  settings: Settings;
  defaults: Settings;
  history: HistoryEntry[];
  hasLaunchFiles: boolean;
  /** The library as the last launch listed it, so Home's first frame shows it. */
  library?: Library;
}

declare global {
  interface Window {
    __REVLC_PERF__?: boolean;
    __REVLC_BOOT__?: BootData;
  }
}

export const perfEnabled = () => Boolean(window.__REVLC_PERF__);

export function perfMark(phase: string, detail?: Record<string, unknown>) {
  if (!window.__REVLC_PERF__) return;
  invoke("perf_mark", { phase, detail: detail ?? null }).catch(() => {});
}

export function getBootData(): BootData | null {
  return window.__REVLC_BOOT__ ?? null;
}
