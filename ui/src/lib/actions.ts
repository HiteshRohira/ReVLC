import { invoke } from "@tauri-apps/api/core";
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { player, ASPECT_RATIOS, CROPS, PLAYLIST_EXTENSIONS, SUBTITLE_EXTENSIONS } from "./player.svelte";
import { jobs } from "./jobs.svelte";
import { toggleSide, ui } from "./ui.svelte";
import { isMac, isWindows } from "./platform";
import { toggleMini } from "./mini.svelte";
import { cycleVisualisation } from "./visualisation.svelte";
import { settings } from "./settings.svelte";

/** App-level operations the actions need (provided by the main window). */
export interface Host {
  openFiles: () => void;
  openFolder: () => void;
  toggleFullscreen: () => void;
}

export interface Action {
  id: string;
  label: string;
  group: "Playback" | "Audio" | "Video" | "Subtitles" | "App";
  /** Default binding, VLC-style. "" means none. */
  keys: string;
  run: (host: Host) => unknown;
}

/** Actions that run again while their key is held; the rest (toggles, dialogs) run once. */
export const REPEATABLE = new Set([
  "seekForward", "seekBack", "seekForwardLong", "seekBackLong", "nextFrame", "faster", "slower",
  "volumeUp", "volumeDown", "audioDelayUp", "audioDelayDown", "subtitleDelayUp", "subtitleDelayDown",
  "zoomIn", "zoomOut", "panLeft", "panRight", "panUp", "panDown",
]);

/** Actions that open something the mini player has no room for: it becomes the full window first. */
export const NEEDS_ROOM = new Set(["convert", "conversions", "stream", "jumpToTime", "effects", "messages", "openUrl", "openDisc", "openCapture", "queue", "mediaInfo", "codecInfo", "findSubtitles", "subSync", "help"]);

function cycle<T>(list: T[], current: T): T {
  return list[(list.indexOf(current) + 1) % list.length];
}

const s = () => player.state;

/**
 * Every action that can have a shortcut. Ids match the menu bar items in
 * src-tauri/src/menu.rs.
 */
export const ACTIONS: Action[] = [
  { id: "playPause", label: "Play / pause", group: "Playback", keys: "Space", run: () => player.togglePause() },
  { id: "stop", label: "Stop", group: "Playback", keys: "Cmd+.", run: () => player.stop() },
  { id: "next", label: "Next", group: "Playback", keys: "N", run: () => player.next() },
  { id: "previous", label: "Previous", group: "Playback", keys: "P", run: () => player.previous() },
  { id: "seekForward", label: "Jump forward 5 s", group: "Playback", keys: "ArrowRight", run: () => player.seekBy(5_000) },
  { id: "seekBack", label: "Jump back 5 s", group: "Playback", keys: "ArrowLeft", run: () => player.seekBy(-5_000) },
  { id: "seekForwardLong", label: "Jump forward 30 s", group: "Playback", keys: "Shift+ArrowRight", run: () => player.seekBy(30_000) },
  { id: "seekBackLong", label: "Jump back 30 s", group: "Playback", keys: "Shift+ArrowLeft", run: () => player.seekBy(-30_000) },
  { id: "nextFrame", label: "Next frame", group: "Playback", keys: "E", run: () => player.nextFrame() },
  { id: "jumpToTime", label: "Jump to time…", group: "Playback", keys: "Cmd+T", run: () => player.active && (ui.dialog = "jump") },
  { id: "abLoop", label: "A–B loop", group: "Playback", keys: "Shift+L", run: () => player.abLoopStep() },
  { id: "record", label: "Record", group: "Playback", keys: "Shift+R", run: () => jobs.record() },
  { id: "nextChapter", label: "Next chapter", group: "Playback", keys: "Shift+N", run: () => player.stepChapter(1) },
  { id: "previousChapter", label: "Previous chapter", group: "Playback", keys: "Shift+P", run: () => player.stepChapter(-1) },
  { id: "nextTitle", label: "Next title", group: "Playback", keys: "", run: () => player.stepTitle(1) },
  { id: "previousTitle", label: "Previous title", group: "Playback", keys: "", run: () => player.stepTitle(-1) },
  { id: "discMenu", label: "Disc menu", group: "Playback", keys: "Shift+M", run: () => player.navigate("popup") },
  { id: "addBookmark", label: "Add bookmark", group: "Playback", keys: "Cmd+B", run: () => player.addBookmark() },
  { id: "sleepTimer", label: "Sleep timer", group: "Playback", keys: "", run: () => player.cycleSleepTimer() },
  { id: "faster", label: "Faster", group: "Playback", keys: "]", run: () => player.setRate(s().rate + 0.25) },
  { id: "slower", label: "Slower", group: "Playback", keys: "[", run: () => player.setRate(s().rate - 0.25) },
  { id: "normalSpeed", label: "Normal speed", group: "Playback", keys: "=", run: () => player.setRate(1) },

  {
    id: "volumeUp", label: "Increase volume", group: "Audio", keys: "ArrowUp",
    run: () => { player.setVolume(s().volume + 5); player.notify("osd", `Volume ${Math.min(200, s().volume)}%`); },
  },
  {
    id: "volumeDown", label: "Decrease volume", group: "Audio", keys: "ArrowDown",
    run: () => { player.setVolume(s().volume - 5); player.notify("osd", `Volume ${Math.max(0, s().volume)}%`); },
  },
  {
    id: "mute", label: "Mute", group: "Audio", keys: "M",
    run: () => { player.notify("osd", s().muted ? "Unmuted" : "Muted"); player.setMuted(!s().muted); },
  },
  { id: "cycleAudio", label: "Next audio track", group: "Audio", keys: "B", run: () => player.cycle("audio") },
  { id: "cycleStereo", label: "Next stereo mode", group: "Audio", keys: "", run: () => player.cycleStereoMode() },
  { id: "cycleVisualisation", label: "Next visualisation", group: "Audio", keys: "", run: () => cycleVisualisation() },
  { id: "audioDelayUp", label: "Increase audio delay", group: "Audio", keys: "K", run: () => player.setAudioDelay(s().audioDelay + 50) },
  { id: "audioDelayDown", label: "Decrease audio delay", group: "Audio", keys: "J", run: () => player.setAudioDelay(s().audioDelay - 50) },

  { id: "fullscreen", label: "Toggle fullscreen", group: "Video", keys: "F", run: (h) => h.toggleFullscreen() },
  // Not Ctrl+Shift+M: AMD's Radeon software takes that system-wide, with
  // Ctrl+Shift and E, G, I, J, O or S.
  { id: "miniPlayer", label: "Mini player", group: "Video", keys: "Shift+Cmd+P", run: () => toggleMini() },
  { id: "snapshot", label: "Take snapshot", group: "Video", keys: "Shift+S", run: () => player.snapshot() },
  { id: "cycleAspect", label: "Next aspect ratio", group: "Video", keys: "A", run: () => player.setAspect(cycle(ASPECT_RATIOS, player.aspect)) },
  { id: "cycleCrop", label: "Next crop", group: "Video", keys: "C", run: () => player.setCrop(cycle(CROPS, player.crop)) },
  { id: "deinterlace", label: "Toggle deinterlace", group: "Video", keys: "D", run: () => player.setDeinterlace(!player.deinterlace) },
  { id: "cycleVideo", label: "Next video track", group: "Video", keys: "", run: () => player.cycle("video") },
  { id: "cycleZoom", label: "Zoom", group: "Video", keys: "Z", run: () => player.cycleZoom() },
  { id: "resetZoom", label: "Reset zoom", group: "Video", keys: "Shift+Z", run: () => player.setZoom(0) },
  { id: "zoomIn", label: "Zoom in", group: "Video", keys: "Cmd+=", run: () => player.zoomStep(1) },
  { id: "zoomOut", label: "Zoom out", group: "Video", keys: "Cmd+-", run: () => player.zoomStep(-1) },
  { id: "panLeft", label: "Pan left when zoomed in", group: "Video", keys: "Alt+ArrowLeft", run: () => player.look(-1, 0) },
  { id: "panRight", label: "Pan right when zoomed in", group: "Video", keys: "Alt+ArrowRight", run: () => player.look(1, 0) },
  { id: "panUp", label: "Pan up when zoomed in", group: "Video", keys: "Alt+ArrowUp", run: () => player.look(0, -1) },
  { id: "panDown", label: "Pan down when zoomed in", group: "Video", keys: "Alt+ArrowDown", run: () => player.look(0, 1) },
  { id: "effects", label: "Effects and filters", group: "Video", keys: "Cmd+E", run: () => toggleSide("effects") },

  { id: "toggleSubtitles", label: "Subtitles on / off", group: "Subtitles", keys: "V", run: () => player.toggleSubtitles() },
  {
    id: "addSubtitle", label: "Add subtitle file…", group: "Subtitles", keys: "",
    run: async () => {
      const file = await openDialog({ multiple: false, title: "Add subtitles", filters: [{ name: "Subtitles", extensions: SUBTITLE_EXTENSIONS }] });
      if (typeof file === "string") player.addSubtitle(file);
    },
  },
  {
    id: "findSubtitles", label: "Find subtitles online…", group: "Subtitles", keys: "Shift+V",
    run: () => { if (player.active) ui.dialog = "subtitles"; else player.notify("info", "Nothing is playing"); },
  },
  {
    id: "subSync", label: "Sync subtitles (tap to sync)", group: "Subtitles", keys: "Shift+H",
    run: () => {
      if (player.active) {
        ui.syncAsked = ui.menu !== "subtitles";
        ui.menu = ui.syncAsked ? "subtitles" : null;
      } else {
        player.notify("info", "Nothing is playing");
      }
    },
  },
  { id: "subtitleDelayUp", label: "Increase subtitle delay", group: "Subtitles", keys: "H", run: () => player.setSubtitleDelay(s().subtitleDelay + 50) },
  { id: "subtitleDelayDown", label: "Decrease subtitle delay", group: "Subtitles", keys: "G", run: () => player.setSubtitleDelay(s().subtitleDelay - 50) },

  { id: "newWindow", label: "New window", group: "App", keys: "Shift+Cmd+N", run: () => invoke("app_menu_item", { id: "newWindow" }) },
  { id: "open", label: "Open files", group: "App", keys: "Cmd+O", run: (h) => h.openFiles() },
  { id: "openFolder", label: "Add folder", group: "App", keys: "Shift+Cmd+O", run: (h) => h.openFolder() },
  { id: "openUrl", label: "Open network stream", group: "App", keys: "Cmd+N", run: () => (ui.dialog = "url") },
  { id: "openDisc", label: "Open disc", group: "App", keys: "Cmd+D", run: () => (ui.dialog = "disc") },
  { id: "openCapture", label: "Open capture device", group: "App", keys: "", run: () => (ui.dialog = "capture") },
  { id: "convert", label: "Convert or save", group: "App", keys: "Cmd+R", run: () => (ui.dialog = "convert") },
  { id: "conversions", label: "Conversions", group: "App", keys: "", run: () => (ui.dialog = "jobs") },
  { id: "stream", label: "Stream to the network", group: "App", keys: isMac ? "Shift+Cmd+S" : "Cmd+U", run: () => (ui.dialog = "stream") },
  { id: "savePlaylist", label: "Save playlist", group: "App", keys: "Cmd+S", run: () => savePlaylist() },
  { id: "queue", label: "Up next", group: "App", keys: "Cmd+L", run: () => toggleSide("queue") },
  { id: "mediaInfo", label: "Media information", group: "App", keys: "Cmd+I", run: () => openInfo("general") },
  { id: "codecInfo", label: "Codec information", group: "App", keys: "Cmd+J", run: () => openInfo("codec") },
  // VLC's keys: ⌘M minimises on macOS.
  { id: "messages", label: "Messages", group: "App", keys: isMac ? "Shift+Cmd+M" : "Cmd+M", run: () => toggleSide("messages") },
  { id: "extensions", label: "Add-ons", group: "App", keys: "", run: () => (ui.dialog = "extensions") },
  { id: "help", label: "Keyboard shortcuts", group: "App", keys: "?", run: () => ((ui.settingsOpen = false), (ui.helpOpen = !ui.helpOpen)) },
];

/** Opens the media information dialog on `tab`, if something is playing. */
function openInfo(tab: typeof ui.infoTab) {
  if (!player.active) return player.notify("info", "Nothing is playing");
  ui.infoTab = tab;
  ui.dialog = "info";
}

/** Asks where to save the queue, as M3U, PLS or XSPF. */
export async function savePlaylist() {
  if (!player.playlist.items.length) return player.notify("info", "The queue is empty");
  const path = await saveDialog({
    title: "Save playlist",
    defaultPath: "Playlist.m3u8",
    filters: [{ name: "Playlist", extensions: PLAYLIST_EXTENSIONS }],
  });
  if (path) player.savePlaylist(path);
}

export const ACTION_BY_ID = new Map(ACTIONS.map((a) => [a.id, a]));

/** Fixed shortcuts that can't be changed, shown for reference. */
export const FIXED_SHORTCUTS: [string, string][] = [
  ["Cmd+,", "Settings"],
  ["Escape", "Close panel / exit fullscreen"],
  ["0–9", "Jump to 0–90%"],
  [isMac ? "Arrows, Return" : "Arrows, Enter", "Move around DVD and Blu-ray menus"],
  ["Double-click", "Toggle fullscreen"],
];

/** The binding currently in effect for each action. */
export function effectiveBindings(overrides: Record<string, string>): Record<string, string> {
  return Object.fromEntries(ACTIONS.map((a) => [a.id, overrides[a.id] ?? a.keys]));
}

/**
 * Converts a key event to a binding string like "Shift+Cmd+O", or null for
 * bare modifiers. "Cmd" is the primary modifier: ⌘ on macOS, Ctrl elsewhere,
 * so bindings carry over between platforms.
 */
export function eventBinding(e: KeyboardEvent): string | null {
  if (["Meta", "Shift", "Alt", "Control", "CapsLock"].includes(e.key)) return null;
  // The system sends these to the app itself (see now_playing in the
  // core), in the background too. Acting on them here would undo that.
  if ((isMac || isWindows) && e.key.startsWith("Media")) return null;
  const letter = /^Key[A-Z]$/.test(e.code);
  const digit = /^Digit\d$/.test(e.code);
  let key: string;
  if (letter) key = e.code.slice(3);
  else if (digit && !e.shiftKey) key = e.code.slice(5);
  else if (e.key === " ") key = "Space";
  else key = e.key.length === 1 ? e.key.toUpperCase() : e.key;
  // Zoom in is "Cmd+=": the same key with Shift, or a + key of its own.
  if (key === "+" && (isMac ? e.metaKey : e.ctrlKey)) key = "=";
  const mods: string[] = [];
  if (e.ctrlKey && isMac) mods.push("Ctrl");
  if (e.altKey) mods.push("Alt");
  // For symbols, Shift is already reflected in the character ("?" not "Shift+/").
  if (e.shiftKey && (letter || digit || key.length > 1)) mods.push("Shift");
  if (isMac ? e.metaKey : e.ctrlKey) mods.push("Cmd");
  return [...mods, key].join("+");
}

const SYMBOLS: Record<string, string> = {
  Cmd: "⌘", Shift: "⇧", Alt: "⌥", Ctrl: "⌃",
  ArrowLeft: "←", ArrowRight: "→", ArrowUp: "↑", ArrowDown: "↓", Escape: "Esc", Space: "Space",
};

const WINDOWS_KEYS: Record<string, string> = {
  ArrowLeft: "←", ArrowRight: "→", ArrowUp: "↑", ArrowDown: "↓", Escape: "Esc", Space: "Space",
};

/** Shown for "Shift+Cmd+O": "⇧⌘O" on macOS, "Ctrl+Shift+O" elsewhere. */
export function formatBinding(binding: string) {
  if (!binding) return "";
  const parts = binding.split("+");
  const key = parts.pop()!;
  if (!isMac) {
    const mods = ["Cmd", "Alt", "Shift"].filter((m) => parts.includes(m)).map((m) => (m === "Cmd" ? "Ctrl" : m));
    return [...mods, WINDOWS_KEYS[key] ?? key].join("+");
  }
  return parts.map((p) => SYMBOLS[p] ?? p).join("") + (SYMBOLS[key] ?? key);
}

/** A button's hint: `label` with the key that does the same, if there is one. */
export function withKey(label: string, id: string) {
  const binding = settings.value?.shortcuts?.[id] ?? ACTION_BY_ID.get(id)?.keys;
  return binding ? `${label} (${formatBinding(binding)})` : label;
}

/** The ⌘ keys of macOS's own menu commands, which come before any action's. */
export const MENU_BAR_KEYS: Record<string, string> = isMac
  ? {
      "Cmd+,": "Settings", "Cmd+Q": "Quit ReVLC", "Cmd+W": "Close Window", "Cmd+M": "Minimise", "Cmd+H": "Hide ReVLC", "Alt+Cmd+H": "Hide Others",
      "Cmd+Z": "Undo", "Shift+Cmd+Z": "Redo", "Cmd+X": "Cut", "Cmd+C": "Copy", "Cmd+V": "Paste", "Cmd+A": "Select All",
    }
  : {};

/** Tells the menu bar which bindings to show as accelerators. */
export function syncMenu(bindings: Record<string, string>) {
  return invoke("set_menu_shortcuts", { keys: bindings }).catch(() => {});
}
