import { invoke } from "@tauri-apps/api/core";
import { player } from "./player.svelte";
import { settings } from "./settings.svelte";

/** Mirrors src-tauri/src/visualisation.rs, with VLC's names, in VLC's order. */
export const VISUALISATIONS = {
  off: "Off",
  spectrometer: "Spectrometer",
  scope: "Scope",
  spectrum: "Spectrum",
  vuMeter: "VU meter",
  goom: "Goom",
  projectm: "projectM",
  glspectrum: "3D spectrum",
} as const;

export type Visualisation = keyof typeof VISUALISATIONS;

class Visualisations {
  /** The ones this libVLC can show, "off" first. Just that until loaded. */
  available = $state<Visualisation[]>(["off"]);
  #loading: Promise<void> | undefined;

  /** Asks once; they don't change while the app runs. */
  load() {
    return (this.#loading ??= invoke<Visualisation[]>("visualisations").then(
      (list) => void (this.available = list),
      () => void (this.#loading = undefined),
    ));
  }
}

export const visualisations = new Visualisations();

/** The next visualisation, "off" included, like VLC's hotkey for them. */
export async function cycleVisualisation() {
  await visualisations.load();
  const list = visualisations.available;
  // Linux without VLC's plugins for them: keep what's saved.
  if (list.length < 2) return player.notify("osd", "No visualisations available");
  const next = list[(list.indexOf(settings.value?.visualisation ?? "off") + 1) % list.length];
  settings.set({ visualisation: next });
  player.notify("osd", `Visualisation: ${VISUALISATIONS[next].replace(/^Off$/, "off")}`);
}
