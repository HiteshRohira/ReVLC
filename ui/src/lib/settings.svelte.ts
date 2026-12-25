import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getBootData } from "./boot";
import type { Visualisation } from "./visualisation.svelte";

export type Resume = "ask" | "always" | "never";

/** Mirrors src-tauri/src/settings.rs. */
export type Wheel = "volume" | "seek" | "seekreversed" | "none";

/** Mirrors src-tauri/src/settings.rs. */
export interface Settings {
  resume: Resume;
  stopAfterEach: boolean;
  pauseWhenMinimized: boolean;
  openInNewWindow: boolean;
  seekbarChapters: boolean;
  seekbarPreview: boolean;
  /** What the mouse wheel does over the video. */
  wheel: Wheel;
  /** The same for scrolling sideways. */
  wheelHorizontal: Wheel;
  /** Hold a mouse button over the video and draw a gesture. */
  gestures: boolean;
  gestureButton: "left" | "middle" | "right";
  autoUpdate: boolean;
  analytics: boolean;

  video: boolean;
  startFullscreen: boolean;
  /** Windows and Linux: the menus in the player's top row. */
  playerMenus: boolean;
  alwaysOnTop: boolean;
  deinterlace: number;
  deinterlaceMode: string;
  snapshotPath: string;
  recordPath: string;
  snapshotPrefix: string;
  snapshotFormat: string;
  snapshotSequential: boolean;

  audio: boolean;
  audioDevice: string;
  audioLanguage: string;
  timeStretch: boolean;
  replayGain: string;
  spdif: boolean;
  /** Drawn while something without video plays. */
  visualisation: Visualisation;

  subtitleLanguage: string | null;
  subAutodetect: boolean;
  subAutodetectFuzzy: number;
  subEncoding: string;
  font: string;
  fontSize: number;
  fontColor: number;
  fontOpacity: number;
  bold: boolean;
  outlineThickness: number;
  outlineColor: number;
  backgroundOpacity: number;
  backgroundColor: number;
  shadowOpacity: number;
  subMargin: number;
  showTitle: boolean;
  titleTimeout: number;
  titlePosition: number;

  hardwareDecoding: boolean;
  fileCaching: number;
  networkCaching: number;
  /** Keep what's been downloaded of web videos, for quick seeking. */
  webCache: boolean;
  skipLoopFilter: number;

  shortcuts: Record<string, string>;
}

interface Info {
  settings: Settings;
  defaults: Settings;
  systemLanguages: string[];
  audioDevices: [string, string][];
  fonts: string[];
}

const boot = getBootData();

class SettingsStore {
  info = $state<Info | null>(
    boot
      ? {
          settings: boot.settings,
          defaults: boot.defaults,
          systemLanguages: [],
          audioDevices: [],
          fonts: [],
        }
      : null,
  );
  /** Why the last change couldn't be saved, if it couldn't. */
  error = $state<string | null>(null);
  /** Why the settings couldn't be read (e.g. the engine didn't start). */
  loadError = $state<string | null>(null);
  #timer: ReturnType<typeof setTimeout> | undefined;
  #saving: Promise<unknown> = Promise.resolve();
  #listening = false;

  get value() {
    return this.info?.settings ?? null;
  }

  /** Reconciles hydrated boot settings with canonical post-startup settings (e.g. migrated audioDevice). */
  sync(remote: Settings) {
    if (this.info) this.info.settings = remote;
  }

  async load(full = true) {
    if (!this.#listening) {
      this.#listening = true;
      listen<Settings>("settings://changed", (e) => {
        if (this.info) this.info.settings = e.payload;
      });
    }
    // When full details aren't needed (main window) and boot data already hydrated
    // settings synchronously, skip the redundant startup IPC round-trip.
    if (!full && this.info) {
      this.loadError = null;
      return;
    }
    try {
      this.info = await invoke<Info>("settings_get", full ? {} : { full: false });
      this.loadError = null;
    } catch (e) {
      // Preserve any already-loaded settings for the main app if a full
      // Settings modal refresh fails.
      this.loadError = String(e);
    }
  }

  /**
   * Changes settings. Saving can restart the current video (for options
   * that only apply when it starts), so continuous controls like sliders
   * pass `debounce` to save once the user stops dragging.
   */
  set(patch: Partial<Settings>, debounce = false) {
    if (!this.info) return;
    this.info.settings = { ...this.info.settings, ...patch };
    clearTimeout(this.#timer);
    // One save at a time, in order, each sending the settings as they are by then.
    const save = () =>
      (this.#saving = this.#saving
        .then(() => invoke("settings_set", { settings: $state.snapshot(this.info!.settings) }))
        .then(
          () => (this.error = null),
          (e) => (this.error = String(e)),
        ));
    if (debounce) this.#timer = setTimeout(save, 450);
    else save();
  }

  /** Resets the given keys to their defaults. */
  reset(keys: (keyof Settings)[]) {
    if (!this.info) return;
    const d = this.info.defaults;
    this.set(Object.fromEntries(keys.map((k) => [k, d[k]])) as Partial<Settings>);
  }
}

export const settings = new SettingsStore();
