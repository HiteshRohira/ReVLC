import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listenHere as listen } from "./events";
import { settings, type Settings } from "./settings.svelte";
import { releaseTitle } from "./releaseName";
import { getBootData, perfMark } from "./boot";
import type { Episode } from "./podcasts.svelte";

export type PlayState = "idle" | "opening" | "buffering" | "playing" | "paused" | "stopped" | "ended" | "error";
export type Repeat = "off" | "all" | "one";

export interface PlayerState {
  state: PlayState;
  time: number;
  length: number;
  seekable: boolean;
  hasVideo: boolean;
  /** A visualisation is showing, for something without video. */
  visualising: boolean;
  rate: number;
  volume: number;
  muted: boolean;
  /** Input cache fill, 0–100; below 100 while loading or after a seek. */
  buffering: number;
  audioDelay: number;
  subtitleDelay: number;
  /** Index of the current title and chapter, or -1. */
  title: number;
  chapter: number;
  loopA: number | null;
  loopB: number | null;
  /** When the sleep timer pauses playback, in Unix ms. */
  sleepAt: number | null;
  sleepAfterItem: boolean;
  /** What's open is an extension's link that didn't play: why, or "" while
   *  that isn't known. Another can be picked. */
  linkFailed: string | null;
  /** Anything else that's open and didn't play, with nothing to go on to. */
  failure: Failure | null;
  /** Another link is being checked, to take over. */
  linkTrying: boolean;
}

/** What didn't play, and why; mirrors src-tauri/src/failure.rs. */
export interface Failure {
  uri: string;
  title: string;
  kind: "file" | "link" | "disc" | "device";
  /** Null while that's being looked into. */
  why: string | null;
  /** It stopped part-way. */
  played: boolean;
  /** The file isn't where it was. */
  missing: boolean;
  inHistory: boolean;
}

export interface Track {
  id: number;
  name: string;
}

export interface Tracks {
  audio: Track[];
  audioCurrent: number;
  video: Track[];
  videoCurrent: number;
  subtitles: Track[];
  subtitleCurrent: number;
  /** Whether what's playing has teletext, and whether a teletext track is selected. */
  teletext: boolean;
  teletextOn: boolean;
}

export type StereoMode = "stereo" | "reverse" | "left" | "right" | "dolby" | "mono";

/** Mirrors src-tauri/src/effects.rs. */
export interface Equalizer {
  enabled: boolean;
  /** The preset the values came from; null once a band is moved by hand. */
  preset: number | null;
  preamp: number;
  bands: number[];
}

export interface Adjust {
  enabled: boolean;
  brightness: number;
  contrast: number;
  hue: number;
  saturation: number;
  gamma: number;
}

export interface Logo {
  enabled: boolean;
  file: string;
  position: number;
  opacity: number;
}

export interface Marquee {
  enabled: boolean;
  text: string;
  position: number;
  size: number;
  color: number;
  opacity: number;
  timeout: number;
}

export type Transform = "none" | "rotate90" | "rotate180" | "rotate270" | "flipHorizontal" | "flipVertical" | "transpose" | "antiTranspose";

/** A VLC filter: on or off, and its settings by key. */
export interface Filter {
  enabled: boolean;
  values: Record<string, number>;
}

/** Mirrors effects::Param and effects::FilterSpec. */
export interface FilterParam {
  key: string;
  label: string;
  min: number;
  max: number;
  step: number;
  default: number;
  int: boolean;
  unit: string;
}

export interface FilterSpec {
  id: string;
  label: string;
  module: string;
  params: FilterParam[];
}

export interface Effects {
  equalizer: Equalizer;
  stereo: StereoMode;
  adjust: Adjust;
  logo: Logo;
  marquee: Marquee;
  /** 0 fits the window. */
  zoom: number;
  teletextTransparent: boolean;
  transform: Transform;
  /** Video and audio filters by FilterSpec id. */
  filters: Record<string, Filter>;
}

export interface TrackInfo {
  kind: "audio" | "video" | "text" | "unknown";
  id: number;
  codec: string;
  codecName: string | null;
  language: string | null;
  description: string | null;
  bitrate: number;
  channels: number;
  rate: number;
  width: number;
  height: number;
  fps: number;
  sar: string | null;
  encoding: string | null;
}

export interface MediaInfo {
  location: string;
  meta: [string, string][];
  tracks: TrackInfo[];
}

export interface Stats {
  readBytes: number;
  inputBitrate: number;
  demuxReadBytes: number;
  demuxBitrate: number;
  demuxCorrupted: number;
  demuxDiscontinuity: number;
  decodedVideo: number;
  decodedAudio: number;
  displayedPictures: number;
  lostPictures: number;
  playedAbuffers: number;
  lostAbuffers: number;
}

export interface Chapter {
  start: number;
  duration: number;
  name: string;
}

/** A DVD or Blu-ray title (files have one). */
export interface Title {
  duration: number;
  name: string;
  /** A disc menu, navigated with the arrow keys and Enter. */
  menu: boolean;
}

export interface Bookmark {
  time: number;
  name: string;
}

export type DiscKind = "dvd" | "bluray" | "cd" | "vcd";

export interface Disc {
  kind: DiscKind;
  name: string;
  path: string;
}

export interface Device {
  id: string;
  name: string;
}

export interface Devices {
  video: Device[];
  audio: Device[];
  screens: Device[];
}

export interface Capture {
  kind: "camera" | "microphone" | "screen";
  device: string;
  audio: string | null;
  fps: number | null;
}

export type SortKey = "title" | "path" | "reverse";

export interface HistoryEntry {
  uri: string;
  title: string;
  position: number;
  length: number;
  updated: number;
  finished: boolean;
  thumb: string | null;
}

export interface LibraryItem {
  uri: string;
  title: string;
  root: string;
  folder: string;
  modified: number;
  thumb: string | null;
  /** Clean title: the movie's name or the episode's title. */
  name: string;
  year: number | null;
  show: string | null;
  season: number | null;
  episode: number | null;
  duration: number;
  art: string | null;
  groupArt: string | null;
}

/** A music file in the library. */
export interface Song {
  uri: string;
  /** The song's title: its tag, or its file name without a track number. */
  name: string;
  root: string;
  folder: string;
  modified: number;
  artist: string | null;
  album: string | null;
  albumArtist: string | null;
  genre: string | null;
  track: number | null;
  disc: number | null;
  year: number | null;
  duration: number;
  /** The album cover (a cached copy). */
  art: string | null;
}

export interface Library {
  folders: string[];
  /** The videos. */
  items: LibraryItem[];
  music: Song[];
}

/** A playlist the user saved (not the queue of what's playing). */
export interface SavedPlaylist {
  id: string;
  name: string;
  items: Item[];
  /** When it last changed, Unix seconds. */
  updated: number;
}

/** A folder or a media file on a server or a mounted share. */
export interface BrowseEntry {
  uri: string;
  name: string;
  dir: boolean;
}

export interface Listing {
  /** A local path, or a URL without a password. */
  location: string;
  name: string;
  /** A folder on this computer (a mounted share), which can join the library. */
  local: boolean;
  entries: BrowseEntry[];
}

/** A server the user saved. Passwords are never saved. */
export interface Server {
  url: string;
  name: string;
  user: string | null;
}

export interface Places {
  /** Network volumes the system has mounted. */
  mounted: { name: string; path: string }[];
  servers: Server[];
  /** Servers and streams found on the local network so far. */
  found: { uri: string; name: string; dir: boolean; source: string }[];
  /** Why nothing is being looked for, if that couldn't start. */
  problem: string | null;
}

/** A radio station from the directory. */
export interface Station {
  id: string;
  name: string;
  url: string;
  /** Two-letter country code, or "". */
  country: string;
  tags: string[];
  codec: string;
  /** kbit/s, 0 when unknown. */
  bitrate: number;
}

export interface Item {
  uri: string;
  title: string;
  options?: string[];
}

export interface Playlist {
  items: Item[];
  current: number | null;
  repeat: Repeat;
  shuffle: boolean;
}

/** Mirrors `View` in src-tauri/src/kept.rs. */
export interface Kept {
  /** Whether what's playing can have settings of its own. */
  available: boolean;
  /** "Remember for this video" is on. */
  on: boolean;
  /** Its volume is remembered too. */
  volume: boolean;
  /** libVLC options it's opened with, as text. */
  options: string;
  aspect: string | null;
  crop: string | null;
  /** `null` while Settings decides. */
  deinterlace: boolean | null;
}

interface PlaylistSnapshot extends Playlist {
  rev: number;
}

type PlaylistDelta =
  | { op: "current"; base: number; rev: number; current: number | null }
  | { op: "title"; base: number; rev: number; index: number; title: string }
  | { op: "flags"; base: number; rev: number; repeat: Repeat; shuffle: boolean }
  | { op: "remove"; base: number; rev: number; index: number; current: number | null }
  | { op: "move"; base: number; rev: number; from: number; to: number; current: number | null };

/** Mirrors `SubSyncStatus` in src-tauri/src/subsync.rs. */
export type SubSyncStatus =
  | { status: "idle" }
  | { status: "syncing"; auto: boolean }
  | { status: "synced"; offsetMs: number; previousDelayMs: number; applied: boolean; confidence: number; auto: boolean }
  | { status: "failed"; reason: string; auto: boolean };

interface Snapshot {
  state: PlayerState | null;
  tracks: Tracks | null;
  playlist: Playlist | null;
  playlistRev: number;
  chapters: Chapter[];
  titles: Title[];
  bookmarks: Bookmark[];
  effects: Effects;
  kept: Kept | null;
  picture?: { magnify: number; pannable: boolean } | null;
  subSync?: SubSyncStatus;
  /** `--fullscreen` was given on the command line. */
  startFullscreen: boolean;
  engine: { Ok: string } | { Err: string };
  /** What was sent before the UI was listening. */
  early: { notices: Told[] };
  /** Canonical post-startup settings (reconciles boot hydration after audio-device migration). */
  settings?: Settings | null;
}

/** A notice from the backend. "skipped": the queue went on without `title`, and `text` says why. */
type Told = { kind: Notice["kind"]; text: string } | { kind: "skipped"; title: string; text: string };

export interface Notice {
  id: number;
  kind: "info" | "error" | "osd";
  text: string;
  action?: NoticeAction;
}

/** A button on a notice, which then stays for a while. */
export interface NoticeAction {
  label: string;
  run: () => unknown;
  /** The keyboard led here, so the button takes the focus. */
  focus?: boolean;
  /** It's for this time only: the same words again are another offer. */
  own?: boolean;
}

export const SUBTITLE_EXTENSIONS = ["srt", "ass", "ssa", "vtt", "sub", "idx", "sup", "smi", "ttml", "mks"];
export const ASPECT_RATIOS = [null, "16:9", "4:3", "1:1", "16:10", "2.21:1", "2.35:1", "2.39:1", "5:4"];
export const CROPS = [null, "16:9", "4:3", "1:1", "16:10", "2.21:1", "2.35:1", "2.39:1", "5:4"];
export const SPEEDS = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 1.75, 2, 3, 4];
/** Sleep timer choices in minutes; "end" stops after the current item. */
export const SLEEP_PRESETS: (number | "end" | null)[] = [null, 15, 30, 45, 60, 90, "end"];
export const PLAYLIST_EXTENSIONS = ["m3u", "m3u8", "pls", "xspf"];
export const STEREO_MODES: [StereoMode, string][] = [
  ["stereo", "Stereo"], ["mono", "Mono"], ["left", "Left"], ["right", "Right"], ["reverse", "Reverse stereo"], ["dolby", "Dolby Surround"],
];
/** VLC's zoom presets; 0 fits the window. */
export const ZOOMS: [number, string][] = [[0, "Fit to window"], [0.25, "1:4 Quarter"], [0.5, "1:2 Half"], [1, "1:1 Original"], [2, "2:1 Double"]];
/** Teletext's coloured keys and index (libvlc_teletext_key_t). */
export const TELETEXT_KEYS: [string, number, string][] = [
  ["Red", 0x72 << 16, "#e5484d"], ["Green", 0x67 << 16, "#30a46c"], ["Yellow", 0x79 << 16, "#f5d90a"], ["Blue", 0x62 << 16, "#3e63dd"],
];
export const TELETEXT_INDEX = 0x69 << 16;

export const DEFAULT_EFFECTS: Effects = {
  // libVLC's "Flat" preset: its preamp makes up for the filter's 12 dB cut.
  equalizer: { enabled: false, preset: 0, preamp: 12, bands: Array(10).fill(0) },
  stereo: "stereo",
  adjust: { enabled: false, brightness: 1, contrast: 1, hue: 0, saturation: 1, gamma: 1 },
  logo: { enabled: false, file: "", position: 6, opacity: 255 },
  marquee: { enabled: false, text: "", position: 5, size: 0, color: 0xffffff, opacity: 255, timeout: 0 },
  zoom: 0,
  teletextTransparent: true,
  transform: "none",
  filters: {},
};

export const TRANSFORMS: [Transform, string][] = [
  ["none", "None"], ["rotate90", "Rotate 90°"], ["rotate180", "Rotate 180°"], ["rotate270", "Rotate 270°"],
  ["flipHorizontal", "Flip horizontally"], ["flipVertical", "Flip vertically"], ["transpose", "Transpose"], ["antiTranspose", "Anti-transpose"],
];

const ACTIVE: PlayState[] = ["opening", "buffering", "playing", "paused"];

class Player {
  state = $state<PlayerState>({
    state: "idle",
    time: 0,
    length: 0,
    seekable: false,
    hasVideo: false,
    visualising: false,
    rate: 1,
    volume: 100,
    muted: false,
    buffering: 100,
    audioDelay: 0,
    subtitleDelay: 0,
    title: -1,
    chapter: -1,
    loopA: null,
    loopB: null,
    sleepAt: null,
    sleepAfterItem: false,
    linkFailed: null,
    failure: null,
    linkTrying: false,
  });
  tracks = $state<Tracks>({ audio: [], audioCurrent: -1, video: [], videoCurrent: -1, subtitles: [], subtitleCurrent: -1, teletext: false, teletextOn: false });
  /** Set for a moment after picking another video track: libVLC drops its
   *  video output while it switches, which shouldn't flash the audio screen. */
  switchingVideo = $state(false);
  #switchTimer?: ReturnType<typeof setTimeout>;
  /** Whether what's playing has a picture of its own. */
  hasPicture = $derived(this.state.hasVideo || (this.switchingVideo && this.state.state !== "stopped"));
  /** Whether to show the picture rather than the audio screen. */
  showsVideo = $derived(this.hasPicture || this.state.visualising);
  effects = $state<Effects>(structuredClone(DEFAULT_EFFECTS));
  /** Live state of automatic subtitle synchronization. */
  subSync = $state<SubSyncStatus>({ status: "idle" });
  /** The settings remembered for what's playing. */
  kept = $state<Kept>({ available: false, on: false, volume: false, options: "", aspect: null, crop: null, deinterlace: null });
  /** `--fullscreen` was given on the command line. */
  startFullscreen = $state(false);
  playlist = $state.raw<Playlist>({ items: [], current: null, repeat: "off", shuffle: false });
  #playlistRev = 0;
  /** The newest queue change heard of, applied or not. */
  #playlistSeen = 0;
  #resyncingPlaylist = false;
  #chapters = $state.raw<Chapter[]>([]);
  titles = $state.raw<Title[]>([]);
  bookmarks = $state.raw<Bookmark[]>([]);
  history = $state.raw<HistoryEntry[]>(getBootData()?.history ?? []);
  /** Set once `init()` has applied the initial backend snapshot. */
  initialized = $state(false);
  library = $state.raw<Library>(getBootData()?.library ?? { folders: [], items: [], music: [] });
  /** The playlists the user saved. */
  playlists = $state.raw<SavedPlaylist[]>([]);
  /** Favourite radio stations. */
  stations = $state.raw<Station[]>([]);
  /** Per-URI cache-buster bumped only when a thumbnail file is overwritten in place. */
  thumbVersions = $state<Record<string, number>>({});
  /** Bumped on fallback global invalidation; kept for compatibility. */
  thumbVersion = $state(0);

  thumbVersionFor(uri: string) {
    return this.thumbVersions[uri] ?? this.thumbVersion;
  }
  /**
   * Seek bar preview frames of what's playing, one every `step` ms: frame `k`
   * is the file `{prefix}{k}.jpg`, once `ready` has it.
   */
  scrub = $state.raw<{ run: number; prefix: string; step: number; ready: Set<number> } | null>(null);
  /** What `scrub` is for (see SeekBar), while the backend still has it. */
  scrubKey: string | null = null;
  #scrubWatchMin = -1;
  #scrubWatchMax = -1;
  /** Bumped when a preview frame is made again, so the web view reloads it. */
  scrubVersion = $state(0);
  /** Bumped when a frame the seek bar shows is first made. `ready` isn't reactive, so frames elsewhere cost nothing. */
  #scrubArrived = $state(0);
  /** The preview frame shown over the video while the user scrubs, like YouTube. */
  scrubShown = $state<string | null>(null);
  /** Closes the seek bar's zoomed strip and plays from its chosen spot, while it's open. */
  closeStrip: (() => void) | null = null;
  /** Moves the strip's chosen spot from where it is, while it's open: jumps go there, and the video stays where it is. */
  moveStrip: ((to: (from: number) => number) => void) | null = null;
  /** The spot being chosen on the seek bar or its strip, until the video goes there. */
  chosenTime = $state<number | null>(null);
  engine = $state("");
  engineError = $state<string | null>(null);
  notices = $state<Notice[]>([]);
  /** What the queue went on without, and why, until that's dismissed. */
  skipped = $state<{ title: string; text: string }[]>([]);
  /** Those of them that the player isn't already saying didn't play. */
  skippedToShow = $derived(this.skipped.filter((s) => s.title !== this.state.failure?.title));
  /** Zoomed in or out from the chosen preset, and whether the picture is larger than the window. */
  picture = $state({ magnify: 1, pannable: false });
  /** The picture can be dragged. Not while there's none, as with music, with or without a visualisation. */
  pannable = $derived(this.hasPicture && this.picture.pannable);
  zoomText = $derived(
    Math.abs(this.picture.magnify - 1) < 0.001
      ? (ZOOMS.find(([z]) => z === this.effects.zoom)?.[1] ?? "Fit to window")
      : `${Math.round(this.picture.magnify * (this.effects.zoom || 1) * 100)}%`,
  );
  aspect = $state<string | null>(null);
  crop = $state<string | null>(null);
  /** The player's own deinterlace choice; `null` until it's toggled, while Settings decides. */
  deinterlaceChoice = $state<boolean | null>(null);
  deinterlace = $derived(this.deinterlaceChoice ?? settings.value?.deinterlace === 1);

  /** What's open didn't play, and the player stays on it to say so. */
  failed = $derived(this.state.linkFailed !== null || this.state.failure !== null);
  active = $derived(ACTIVE.includes(this.state.state));
  /** The player is on show: something is open, or didn't play. */
  showing = $derived(this.active || this.failed);
  playing = $derived(this.state.state === "playing" || this.state.state === "buffering" || this.state.state === "opening");
  /** Waiting for data: opening, or refilling the cache after a seek. */
  loading = $derived(
    this.state.state === "opening" ||
      this.state.state === "buffering" ||
      (this.state.state === "playing" && this.state.buffering < 100),
  );
  current = $derived(this.playlist.current != null ? (this.playlist.items[this.playlist.current] ?? null) : null);
  /** In a DVD or Blu-ray menu: arrow keys and Enter move around it. */
  inMenu = $derived(this.titles[this.state.title]?.menu ?? false);
  /** None in a disc's menu: libVLC lists its menus there (Root, Angle and so on). */
  chapters = $derived(this.inMenu ? [] : this.#chapters);
  chapter = $derived(chapterAt(this.chapters, this.state.time));
  /** The chapter that's on, or the one the chosen spot is in, by its place in the list. */
  chapterIndex = $derived(this.chosenTime === null ? this.state.chapter : this.chapters.indexOf(chapterAt(this.chapters, this.chosenTime)!));

  #noticeId = 0;
  /** A resume point waiting for the user's answer; it lapses after a while. */

  /** Shows the whole queue as it was at `rev`, unless a newer one is shown: they can arrive out of order. */
  #setPlaylist(playlist: Playlist, rev: number) {
    if (rev < this.#playlistRev) return;
    this.#playlistRev = rev;
    this.#playlistSeen = Math.max(this.#playlistSeen, rev);
    this.playlist = playlist;
  }

  #applyPlaylistDelta(d: PlaylistDelta) {
    if (d.rev <= this.#playlistRev) return;
    this.#playlistSeen = Math.max(this.#playlistSeen, d.rev);
    if (d.base !== this.#playlistRev) {
      void this.#resyncPlaylist();
      return;
    }
    this.#playlistRev = d.rev;
    const p = this.playlist;
    switch (d.op) {
      case "current":
        this.playlist = { ...p, current: d.current };
        break;
      case "flags":
        this.playlist = { ...p, repeat: d.repeat, shuffle: d.shuffle };
        break;
      case "title": {
        const items = p.items.slice();
        items[d.index] = { ...items[d.index], title: d.title };
        this.playlist = { ...p, items };
        break;
      }
      case "remove": {
        const items = p.items.slice();
        items.splice(d.index, 1);
        this.playlist = { ...p, items, current: d.current };
        break;
      }
      case "move": {
        // The backend leaves the queue as it was then.
        if (d.from >= p.items.length || d.to >= p.items.length) return;
        const items = p.items.slice();
        const [moved] = items.splice(d.from, 1);
        items.splice(d.to, 0, moved);
        this.playlist = { ...p, items, current: d.current };
        break;
      }
    }
  }

  async #resyncPlaylist() {
    if (this.#resyncingPlaylist) return;
    this.#resyncingPlaylist = true;
    try {
      // Again if a change was missed while it was on its way.
      do {
        const { rev, ...playlist } = await invoke<PlaylistSnapshot>("playlist_snapshot");
        this.#setPlaylist(playlist, rev);
      } while (this.#playlistRev < this.#playlistSeen);
    } catch {
      // Ignored if player is closing.
    } finally {
      this.#resyncingPlaylist = false;
    }
  }

  async init() {
    // Register event listeners before requesting `snapshot`, which drains
    // `early` notices on the backend, so none can be lost between draining
    // them and subscribing.
    await Promise.all([
      listen<PlayerState>("player://state", (e) => {
        const next = e.payload;
        for (const k of Object.keys(next) as (keyof PlayerState)[]) {
          if (this.state[k] !== next[k]) (this.state as unknown as Record<string, unknown>)[k] = next[k];
        }
        if (this.showing) this.#added = [];
      }),
      listen<Tracks>("player://tracks", (e) => (this.tracks = e.payload)),
      listen<PlaylistSnapshot>("player://playlist", (e) => {
        const { rev, ...playlist } = e.payload;
        this.#setPlaylist(playlist, rev);
      }),
      listen<PlaylistDelta>("player://playlist-delta", (e) => this.#applyPlaylistDelta(e.payload)),
      listen<Chapter[]>("player://chapters", (e) => (this.#chapters = e.payload)),
      listen<Title[]>("player://titles", (e) => (this.titles = e.payload)),
      listen<Bookmark[]>("player://bookmarks", (e) => (this.bookmarks = e.payload)),
      listen<{ run: number; k: number }>("player://scrub", (e) => {
        const s = this.scrub;
        if (!s || s.run !== e.payload.run) {
          // Buffer frames arriving while `scrub_prepare`'s invoke promise is still in flight.
          if (this.#scrubPreparing) {
            const list = this.#scrubPending.get(e.payload.run) ?? [];
            list.push(e.payload.k);
            this.#scrubPending.set(e.payload.run, list);
          }
          return;
        }
        // A frame made again (it repeated its neighbour) keeps its file name.
        if (s.ready.has(e.payload.k)) {
          this.scrubVersion++;
        } else {
          s.ready.add(e.payload.k);
          if (e.payload.k >= this.#scrubWatchMin && e.payload.k <= this.#scrubWatchMax) this.#scrubArrived++;
        }
      }),
      listen<{ run: number }>("player://scrub-failed", (e) => {
        if (this.scrub?.run === e.payload.run) this.scrub = null;
        else if (this.#scrubPreparing) this.#scrubFailed = e.payload.run;
      }),
      listen<{ magnify: number; pannable: boolean }>("player://picture", (e) => (this.picture = e.payload)),
      listen<Effects>("player://effects", (e) => (this.effects = e.payload)),
      listen<SubSyncStatus>("player://subsync", (e) => {
        const next = e.payload;
        this.subSync = next;
        if (next.status === "synced" && next.applied && next.auto) {
          const delta = next.offsetMs - next.previousDelayMs;
          const sec = (Math.abs(delta) / 1000).toFixed(2);
          const dir = delta < 0 ? "earlier" : "later";
          const prev = next.previousDelayMs;
          this.notify("info", `Subtitles synced (${sec} s ${dir})`, {
            label: "Undo",
            run: () => this.setSubtitleDelay(prev, true),
            own: true,
          });
        }
      }),
      listen<Kept>("player://kept", (e) => this.#setKept(e.payload)),
      listen<string>("library://thumb", (e) => {
        if (e.payload) {
          this.thumbVersions[e.payload] = (this.thumbVersions[e.payload] ?? 0) + 1;
        }
        this.#refreshLibrarySoon();
      }),
      listen("library://folders-changed", () => {
        void this.loadLibrary(true);
      }),
      listen<{ uri: string; thumb: string }>("history://thumb", (e) => {
        const { uri, thumb } = e.payload;
        this.thumbVersions[uri] = (this.thumbVersions[uri] ?? 0) + 1;
        const idx = this.history.findIndex((h) => h.uri === uri);
        if (idx < 0) this.loadHistory();
        else if (this.history[idx].thumb !== thumb) {
          const next = this.history.slice();
          next[idx] = { ...next[idx], thumb };
          this.history = next;
        }
      }),
      listen<Told>("player://notice", (e) => this.#told(e.payload)),
      listen("history://changed", () => this.loadHistory()),
      listen("playlists://changed", () => this.loadPlaylists()),
    ]);
    const snap = await invoke<Snapshot>("snapshot");
    perfMark("ui_snapshot_done", { perfNow: performance.now(), state: snap.state?.state ?? null });
    if ("Err" in snap.engine) {
      this.engineError = snap.engine.Err;
      this.initialized = true;
      return;
    }
    this.engine = snap.engine.Ok;
    if (snap.settings) settings.sync(snap.settings);
    if (snap.state) this.state = snap.state;
    if (snap.tracks) this.tracks = snap.tracks;
    if (snap.playlist) this.#setPlaylist(snap.playlist, snap.playlistRev);
    this.#chapters = snap.chapters;
    this.titles = snap.titles;
    this.bookmarks = snap.bookmarks;
    this.effects = snap.effects;
    if (snap.kept) this.#setKept(snap.kept);
    if (snap.picture) this.picture = snap.picture;
    if (snap.subSync) this.subSync = snap.subSync;
    this.startFullscreen = snap.startFullscreen;
    for (const n of snap.early.notices) this.#told(n);
    this.initialized = true;
    // Skip library & history scans on direct video launches; returning Home loads them.
    if (!this.active) {
      const boot = getBootData();
      if (boot) {
        // Boot data already hydrated history for first paint; still fetch
        // history in the background so missing resume thumbnails get queued.
        void this.loadHistory();
        await this.loadLibrary(false);
      } else {
        await Promise.all([this.loadLibrary(false), this.loadHistory()]);
      }
    }
    perfMark("ui_init_done", { perfNow: performance.now(), items: this.library.items.length, music: this.library.music.length });
  }

  /** A video opened, which may have settings of its own. */
  #setKept(kept: Kept) {
    this.kept = kept;
    this.aspect = kept.aspect;
    this.crop = kept.crop;
    this.deinterlaceChoice = kept.deinterlace;
  }

  #scrubEpoch = 0;
  #scrubPreparing = false;
  #scrubPending = new Map<number, number[]>();
  /** A run that made no previews at all, told while `scrub_prepare` was in flight. */
  #scrubFailed: number | null = null;

  /** Starts making seek bar preview frames for what's playing (none when off or not a local video). */
  async prepareScrub(key: string | null = null) {
    const epoch = ++this.#scrubEpoch;
    this.scrub = null;
    this.scrubKey = key;
    this.#scrubPreparing = true;
    this.#scrubPending.clear();
    this.#scrubFailed = null;
    try {
      const info = await invoke<{ run: number; prefix: string; step: number; ready: number[] } | null>("scrub_prepare");
      if (epoch !== this.#scrubEpoch) return;
      this.#scrubPreparing = false;
      if (!info || info.run === this.#scrubFailed) {
        this.#scrubPending.clear();
        this.scrubKey = null;
        return;
      }
      const ready = new Set<number>(info.ready);
      for (const k of this.#scrubPending.get(info.run) ?? []) ready.add(k);
      this.#scrubPending.clear();
      this.scrub = { ...info, ready };
    } catch {
      if (epoch === this.#scrubEpoch) {
        this.#scrubPreparing = false;
        this.#scrubPending.clear();
        this.scrubKey = null;
      }
      // No previews; the seek bar works without them.
    }
  }

  /** Stops making preview frames and forgets them, until the next prepareScrub. */
  cancelScrub() {
    this.#scrubEpoch++;
    this.#scrubPreparing = false;
    this.#scrubPending.clear();
    this.scrub = null;
    this.scrubKey = null;
    invoke("scrub_cancel").catch(() => {});
  }

  /** Has preview frames `from..=to` made next. */
  focusScrub(from: number, to: number) {
    invoke("scrub_focus", { from, to }).catch(() => {});
  }

  /** Registers the range of preview slots the seek bar currently displays. */
  watchScrub(min: number, max: number) {
    this.#scrubWatchMin = min;
    this.#scrubWatchMax = max;
  }

  /**
   * The preview frame for `ms` into a video `length` ms long: the one there,
   * or the nearest made so far within about 1/120 of the video. One from
   * further away would show the wrong scene. Frames are made coarse to fine,
   * so this soon finds one.
   */
  nearestScrubFrame(ms: number, length: number) {
    void this.#scrubArrived;
    const s = this.scrub;
    if (!s) return null;
    const at = Math.round(ms / s.step);
    const reach = Math.max(1, Math.round(length / 120 / s.step));
    for (let d = 0; d <= reach; d++) {
      for (const k of [at - d, at + d]) {
        if (s.ready.has(k)) return `${s.prefix}${k}.jpg`;
      }
    }
    return null;
  }

  /** The file of preview frame `k`, if it's been made. */
  scrubFrame(k: number) {
    void this.#scrubArrived;
    const s = this.scrub;
    return s?.ready.has(k) ? `${s.prefix}${k}.jpg` : null;
  }

  /** Set once the library has been listed since launch. */
  #listed = false;

  /**
   * Shows the library as it was last listed while the first listing is on
   * its way: that goes through every folder, which takes a while on a
   * network drive. (Boot data has it already unless the library is big or a
   * file was opened.)
   */
  async #showLastLibrary() {
    if (this.#listed || this.library.folders.length) return;
    const last = await invoke<Library | null>("library_last").catch(() => null);
    if (last && !this.#listed) this.library = last;
  }

  /** How many times folders have been added or removed. */
  #folderChanges = 0;

  /** Lists the library; `rescan` looks for new files instead of reusing the last scan. */
  async loadLibrary(rescan = true) {
    const changes = this.#folderChanges;
    let library: Library = { folders: [], items: [], music: [] };
    try {
      const listing = invoke<Library>(rescan ? "library_rescan" : "library_list");
      void this.#showLastLibrary();
      library = await listing;
    } catch {
      // Shows as empty.
    }
    // A folder added or removed meanwhile has brought a newer list.
    if (changes === this.#folderChanges) this.library = library;
    this.#listed = true;
  }

  async loadPlaylists() {
    try {
      this.playlists = await invoke<SavedPlaylist[]>("playlists_list");
    } catch {
      this.playlists = [];
    }
  }

  /** Runs a command that answers with the saved playlists. Returns whether it worked. */
  async #playlists(cmd: string, args: Record<string, unknown>): Promise<boolean> {
    try {
      this.playlists = await invoke<SavedPlaylist[]>(cmd, args);
      return true;
    } catch (e) {
      this.notify("error", String(e));
      return false;
    }
  }

  createPlaylist = (name: string, fromQueue: boolean) => this.#playlists("playlists_create", { name, fromQueue });
  importPlaylist = (path: string) => this.#playlists("playlists_import", { path });
  renamePlaylist = (id: string, name: string) => this.#playlists("playlists_rename", { id, name });
  deletePlaylist = (id: string) => this.#playlists("playlists_delete", { id });
  addToPlaylist = (id: string, uris: string[]) => this.#playlists("playlists_add", { id, uris });
  removeFromPlaylist = (id: string, index: number, uri: string) => this.#playlists("playlists_remove_item", { id, index, uri });
  /** Plays a saved playlist from the item picked, or all of it: with shuffle on that starts anywhere. */
  playPlaylist = (id: string, index?: number) => this.#call("playlists_play", { id, index });
  /** Adds one item of a saved playlist to the end of the queue, or all of them. */
  queuePlaylist = (list: SavedPlaylist, index?: number) => this.#queue(list.items[index ?? 0].uri, this.#call("playlists_play", { id: list.id, index, queue: true }));

  async loadStations() {
    try {
      this.stations = await invoke<Station[]>("radio_favorites");
    } catch {
      this.stations = [];
    }
  }

  async setFavoriteStation(station: Station, on: boolean) {
    try {
      this.stations = await invoke<Station[]>("radio_favorite", { station: $state.snapshot(station), on });
    } catch (e) {
      this.notify("error", String(e));
    }
  }

  /** ReVLC's own stream, by its id. */
  playStream = (id: number) => this.#call("stream_play", { id });
  playStation = (station: Station) => this.#call("radio_play", { station: $state.snapshot(station) });
  queueStation = (station: Station) => this.#queue(station.url, this.#call("radio_play", { station: $state.snapshot(station), queue: true }));

  /** Plays podcast episodes one after another. */
  playEpisodes = (list: Episode[]) => this.#call("podcast_play", { episodes: list.map(({ url, title }) => ({ url, title })) });
  queueEpisode = ({ url, title }: Episode) => this.#queue(url, this.#call("podcast_play", { episodes: [{ url, title }], queue: true }));

  #refreshTimer: ReturnType<typeof setTimeout> | undefined;
  // Thumbnails arrive one by one; refresh the lists at most every couple of seconds.
  #refreshLibrarySoon() {
    this.#refreshTimer ??= setTimeout(() => {
      this.#refreshTimer = undefined;
      this.loadLibrary(false);
      this.loadHistory();
    }, 1500);
  }

  /** Runs a command that changes the library's folders and answers with it. Returns whether it worked. */
  async #folders(cmd: string, args: { path: string }): Promise<boolean> {
    try {
      this.library = await invoke<Library>(cmd, args);
      this.#folderChanges++;
      this.#listed = true;
      return true;
    } catch (e) {
      this.notify("error", String(e));
      return false;
    }
  }

  /** Adds a folder to the library. Returns it as it's listed there, or null if that failed. */
  async addFolder(path: string): Promise<string | null> {
    const before = new Set(this.library.folders);
    if (!(await this.#folders("library_add", { path }))) return null;
    return this.library.folders.find((f) => !before.has(f)) ?? path;
  }

  async removeFolder(path: string, byKeyboard = false) {
    if (!(await this.#folders("library_remove", { path }))) return;
    const name = path.split(/[\\/]/).filter(Boolean).pop() ?? path;
    this.notify("info", `Removed ${name} from your library`, { label: "Undo", run: () => this.#folders("library_restore", { path }), focus: byKeyboard });
  }

  async loadHistory() {
    try {
      this.history = await invoke<HistoryEntry[]>("history_list");
    } catch {
      this.history = [];
    }
  }

  async forget(uri: string) {
    await this.#call("history_remove", { uri });
    await this.loadHistory();
  }

  notify(kind: Notice["kind"], text: string, action?: NoticeAction) {
    const id = ++this.#noticeId;
    // Only one OSD message at a time; it replaces the previous one. So does an offer made again.
    this.notices = [...this.notices.filter((n) => (action ? action.own || n.text !== text : kind !== "osd" || n.kind !== "osd")), { id, kind, text, action }];
    // One with a button goes by itself (see NoticeAction). A long one, such as
    // where a recording was saved, stays long enough to be read.
    if (!action) setTimeout(() => this.dismiss(id), kind === "error" ? 6000 : Math.min(6000, Math.max(1500, text.length * 60)));
  }

  #told(notice: Told) {
    if (notice.kind !== "skipped") return this.notify(notice.kind, notice.text);
    const { title, text } = notice;
    // Once, though a queue on repeat comes past it again and again.
    this.skipped = [...this.skipped.filter((s) => s.title !== title || s.text !== text), { title, text }];
  }

  dismiss = (id: number) => (this.notices = this.notices.filter((n) => n.id !== id));

  /** Runs a command, showing any error. Returns whether it worked. */
  async #call(cmd: string, args?: Record<string, unknown>): Promise<boolean> {
    try {
      await invoke(cmd, args);
      return true;
    } catch (e) {
      this.notify("error", String(e));
      return false;
    }
  }

  open = (uris: string[], play = true) => this.#call("open", { uris, play });
  /** Adds files to the end of the queue. */
  enqueue = (uris: string[]) => this.#queue(uris[0], this.open(uris, false));
  /** What's been added to the queue since something last played: the first of each time. */
  #added: string[] = [];
  /** Says that `adding`, which starts with `first`, is in the queue. With nothing playing, offers to
   *  start it, from the first when several were added one after another. */
  async #queue(first: string, adding: Promise<boolean>) {
    if (!(await adding)) return;
    if (!this.showing) this.#added = [...this.#added.filter((uri) => uri !== first), first];
    const run = () => {
      // Wherever the queue has it by now: after what played last, which can be the same.
      const uris = this.playlist.items.map((i) => i.uri);
      const last = this.playlist.current ?? -1;
      const at = this.#added.map((uri) => (uris.includes(uri, last + 1) ? uris.indexOf(uri, last + 1) : uris.indexOf(uri)));
      return this.playIndex(at.find((i) => i >= 0) ?? 0);
    };
    this.notify("info", "Added to the queue", this.showing ? undefined : { label: "Play", run });
  }
  /** Shows a file in Finder or Explorer. */
  showInFolder = (path: string) => this.#call("show_in_folder", { path });
  /** Plays the first, which was picked, then the rest: shuffle only mixes those. */
  playFrom = (uris: string[]) => this.#call("open", { uris, play: true, chosen: true });
  /** Opens with libVLC options for just this time, written ":name=value", and perhaps another file to play along. */
  openWithOptions = (uris: string[], options: string, slave: string | null) => this.#call("open_with_options", { uris, options, slave });
  /** Remembers this video's settings as they are and change, or forgets them. */
  keepSettings = (on: boolean, volume = false, options = "") => this.#call("keep_video_settings", { on, volume, options });
  playIndex = (index: number) => this.#call("play_index", { index });
  /** The folder `uri` was in, or the closest one above it that's still there. */
  closestFolder = (uri: string) => invoke<string | null>("closest_folder", { uri }).catch(() => null);
  /** Plays the file at `path` in place of `uri`, which isn't there any more. */
  locate = (uri: string, path: string) => this.#call("locate_file", { uri, path });
  togglePause = () => this.#call("toggle_pause");
  stop = async () => {
    await this.#call("stop");
    await this.loadHistory();
  };
  next = () => this.#call("next");
  previous = () => this.#call("previous");
  nextFrame = () => this.#call("next_frame");

  /** Goes to `ms`, or has precise seeking choose it. */
  seekTo = (ms: number) => (this.moveStrip ? this.moveStrip(() => ms) : this.seek(ms));
  seek = (ms: number) => this.#call("seek", { ms: Math.round(ms) });
  seekBy = (deltaMs: number) => (this.moveStrip ? this.moveStrip((from) => from + deltaMs) : this.#call("seek_by", { deltaMs: Math.round(deltaMs) }));

  setVolume(volume: number) {
    volume = Math.max(0, Math.min(200, Math.round(volume)));
    this.state.volume = volume;
    return this.#call("set_volume", { volume });
  }
  setMuted = (muted: boolean) => this.#call("set_muted", { muted });

  setRate(rate: number) {
    rate = Math.max(0.25, Math.min(4, Math.round(rate * 100) / 100));
    this.notify("osd", `Speed ${rate}×`);
    return this.#call("set_rate", { rate });
  }

  setAudioTrack = (id: number) => this.#call("set_audio_track", { id });
  setVideoTrack = (id: number) => {
    clearTimeout(this.#switchTimer);
    this.switchingVideo = id >= 0 && this.showsVideo;
    if (this.switchingVideo) this.#switchTimer = setTimeout(() => (this.switchingVideo = false), 2000);
    return this.#call("set_video_track", { id });
  };
  setSubtitleTrack = (id: number) => this.#call("set_subtitle_track", { id });
  addSubtitle = (uri: string) => this.#call("add_subtitle", { uri });
  autoSyncSubtitles = () => this.#call("subtitle_auto_sync");
  cancelAutoSync = () => this.#call("subtitle_auto_sync_cancel");

  setAudioDelay(ms: number) {
    this.notify("osd", `Audio delay ${ms} ms`);
    return this.#call("set_audio_delay", { ms });
  }
  /** `quiet` where what sets it shows the delay itself. */
  setSubtitleDelay(ms: number, quiet = false) {
    if (!quiet) this.notify("osd", `Subtitle delay ${ms} ms`);
    return this.#call("set_subtitle_delay", { ms });
  }

  setAspect(ratio: string | null) {
    this.aspect = ratio;
    this.notify("osd", `Aspect ratio: ${ratio ?? "Default"}`);
    return this.#call("set_aspect_ratio", { ratio });
  }
  setCrop(geometry: string | null) {
    this.crop = geometry;
    this.notify("osd", `Crop: ${geometry ?? "None"}`);
    return this.#call("set_crop", { geometry });
  }
  /** Turns deinterlacing on, with Settings' method (Blend when that's Automatic, as Settings does), or off. */
  setDeinterlace(on: boolean) {
    this.deinterlaceChoice = on;
    this.notify("osd", `Deinterlace ${on ? "on" : "off"}`);
    const mode = settings.value?.deinterlaceMode ?? "auto";
    return this.#call("set_deinterlace", { mode: on ? (mode === "auto" ? "blend" : mode) : null });
  }

  snapshot = () => this.#call("take_snapshot");

  setStereoMode(mode: StereoMode) {
    this.notify("osd", `Stereo mode: ${STEREO_MODES.find(([m]) => m === mode)?.[1]}`);
    return this.#call("set_stereo_mode", { mode });
  }
  cycleStereoMode() {
    const i = STEREO_MODES.findIndex(([m]) => m === this.effects.stereo);
    return this.setStereoMode(STEREO_MODES[(i + 1) % STEREO_MODES.length][0]);
  }

  setEqualizer = (equalizer: Equalizer) => this.#call("set_equalizer", { equalizer: $state.snapshot(equalizer) });
  setEqualizerPreset = (index: number) => this.#call("set_equalizer_preset", { index });
  setAdjust = (adjust: Adjust) => this.#call("set_adjust", { adjust: $state.snapshot(adjust) });
  setLogo = (logo: Logo) => this.#call("set_logo", { logo: $state.snapshot(logo) });
  setMarquee = (marquee: Marquee) => this.#call("set_marquee", { marquee: $state.snapshot(marquee) });

  setFilter = (id: string, filter: Filter) => this.#call("set_filter", { id, filter: $state.snapshot(filter) });
  setTransform(transform: Transform) {
    this.notify("osd", TRANSFORMS.find(([t]) => t === transform)?.[1] ?? "");
    return this.#call("set_transform", { transform });
  }

  setZoom(zoom: number) {
    this.notify("osd", `Zoom: ${ZOOMS.find(([z]) => z === zoom)?.[1] ?? "Fit to window"}`);
    return this.#call("set_zoom", { zoom });
  }
  /** VLC's Z key: the next zoom preset. */
  cycleZoom() {
    const i = ZOOMS.findIndex(([z]) => z === this.effects.zoom);
    return this.setZoom(ZOOMS[(i + 1) % ZOOMS.length][0]);
  }

  /** The next step in (1) or out (-1). */
  zoomStep = (step: number) => this.#zoom({ step, factor: null, x: null, y: null });
  /** Zooms by `factor`, around a spot of the window (in fractions of it). */
  zoomBy = (factor: number, x: number, y: number) => this.#zoom({ step: 0, factor, x, y });
  async #zoom(args: { step: number; factor: number | null; x: number | null; y: number | null }) {
    if (!this.state.hasVideo) return;
    try {
      this.picture = await invoke<{ magnify: number; pannable: boolean }>("zoom_picture", args);
      this.notify("osd", `Zoom: ${this.zoomText}`);
    } catch (e) {
      this.notify("error", String(e));
    }
  }
  /** Moves the view over a picture larger than the window, by a tenth of the window. */
  look(right: number, down: number) {
    if (this.pannable) void this.#call("pan_picture", { dx: -right / 10, dy: -down / 10 });
  }

  setTeletext = (page: number) => this.#call("set_teletext", { page });
  setTeletextTransparent = (transparent: boolean) => this.#call("set_teletext_transparent", { transparent });

  remove = (index: number) => this.#call("playlist_remove", { index });
  move = (from: number, to: number) => this.#call("playlist_move", { from, to });
  /** Empties the queue but for what's playing. */
  async clear(byKeyboard = false) {
    try {
      const { id, removed } = await invoke<{ id: number; removed: number }>("playlist_clear");
      if (removed) this.notify("info", `Removed ${removed} item${removed === 1 ? "" : "s"} from the queue`, { label: "Undo", run: () => this.#call("playlist_restore", { id }), focus: byKeyboard, own: true });
    } catch (e) {
      this.notify("error", String(e));
    }
  }
  setRepeat = (repeat: Repeat) => this.#call("set_repeat", { repeat });
  setShuffle = (shuffle: boolean) => this.#call("set_shuffle", { shuffle });
  sort = (by: SortKey) => this.#call("playlist_sort", { by });
  savePlaylist = async (path: string) => {
    if (await this.#call("playlist_save", { path })) this.notify("info", "Playlist saved");
  };

  openDisc = (kind: DiscKind, path: string, menus: boolean) => this.#call("open_disc", { kind, path, menus });
  openCapture = (capture: Capture) => this.#call("open_capture", { capture });

  setTitle = (index: number) => this.#call("set_title", { index });
  /** In precise seeking, a chapter's start becomes the chosen spot. */
  setChapter = (index: number) => (this.moveStrip ? this.moveStrip(() => this.chapters[index].start) : this.#call("set_chapter", { index }));
  navigate = (action: "activate" | "up" | "down" | "left" | "right" | "popup") => this.#call("navigate", { action });

  /** Moves by one chapter; with no chapters, by one title. */
  stepChapter(delta: 1 | -1) {
    const chapter = this.chapterIndex;
    const target = chapter + delta;
    if (this.chapters.length > 1 && chapter >= 0) {
      if (target < 0 || target >= this.chapters.length) return;
      this.notify("osd", this.chapters[target].name);
      return this.setChapter(target);
    }
    return this.stepTitle(delta);
  }

  stepTitle(delta: 1 | -1) {
    const target = this.state.title + delta;
    if (this.state.title < 0 || target < 0 || target >= this.titles.length) return;
    this.notify("osd", this.titles[target].name);
    return this.setTitle(target);
  }

  setAbLoop(a: number | null, b: number | null) {
    return this.#call("set_ab_loop", { a, b });
  }

  /** VLC's A–B button: set A, then B, then clear. */
  abLoopStep() {
    const { loopA, loopB, time } = this.state;
    if (loopA === null) {
      this.notify("osd", `Loop from ${formatTime(time)}…`);
      return this.setAbLoop(time, null);
    }
    if (loopB === null) {
      if (time <= loopA) return this.notify("osd", "Loop end must be after its start");
      this.notify("osd", `Looping ${formatTime(loopA)} – ${formatTime(time)}`);
      return this.setAbLoop(loopA, time);
    }
    this.notify("osd", "Loop off");
    return this.setAbLoop(null, null);
  }

  setSleepTimer(preset: number | "end" | null) {
    this.notify("osd", preset === null ? "Sleep timer off" : preset === "end" ? "Sleep timer: end of this item" : `Sleep timer: ${preset} min`);
    return this.#call("set_sleep_timer", { minutes: typeof preset === "number" ? preset : null, afterItem: preset === "end" });
  }

  #sleepPreset: number | "end" | null = null;

  /** Steps through the sleep timer presets. */
  cycleSleepTimer() {
    const { sleepAt, sleepAfterItem } = this.state;
    const current = sleepAfterItem ? "end" : sleepAt !== null ? this.#sleepPreset : null;
    this.#sleepPreset = SLEEP_PRESETS[(SLEEP_PRESETS.indexOf(current) + 1) % SLEEP_PRESETS.length];
    return this.setSleepTimer(this.#sleepPreset);
  }

  addBookmark = (name?: string) => this.#call("bookmark_add", { name: name ?? null });
  removeBookmark = (time: number) => this.#call("bookmark_remove", { time });
  renameBookmark = (time: number, name: string) => this.#call("bookmark_rename", { time, name });

  #lastSubtitle = -1;

  /** Turns subtitles off, or back on to the last (or first) track. */
  toggleSubtitles() {
    const { subtitles, subtitleCurrent } = this.tracks;
    if (subtitleCurrent !== -1) {
      this.#lastSubtitle = subtitleCurrent;
      this.notify("osd", "Subtitles off");
      return this.setSubtitleTrack(-1);
    }
    const next = subtitles.find((t) => t.id === this.#lastSubtitle) ?? subtitles.find((t) => t.id !== -1);
    if (!next) return this.notify("osd", "No subtitles");
    this.notify("osd", `Subtitles: ${next.name}`);
    return this.setSubtitleTrack(next.id);
  }

  /** Selects the next entry in a track list, wrapping around. */
  cycle(kind: "audio" | "video" | "subtitles") {
    const { list, current, label, set } = {
      audio: { list: this.tracks.audio, current: this.tracks.audioCurrent, label: "Audio", set: this.setAudioTrack },
      video: { list: this.tracks.video, current: this.tracks.videoCurrent, label: "Video", set: this.setVideoTrack },
      subtitles: { list: this.tracks.subtitles, current: this.tracks.subtitleCurrent, label: "Subtitles", set: this.setSubtitleTrack },
    }[kind];
    if (list.length === 0) return;
    const next = list[(list.findIndex((t) => t.id === current) + 1) % list.length];
    this.notify("osd", `${label}: ${trackName(next.name)}`);
    return set(next.id);
  }
}

export const player = new Player();

export function isSubtitle(path: string) {
  const ext = path.split(".").pop()?.toLowerCase() ?? "";
  return SUBTITLE_EXTENSIONS.includes(ext);
}

const MEDIA_EXT = /\.(mp4|m4v|mkv|webm|mov|avi|ts|m2ts|mts|mpg|mpeg|wmv|flv|ogv|3gp|vob|mp3|m4a|aac|flac|wav|ogg|opus|wma|aiff)$/i;
const cleanTitleCache = new Map<string, string>();
const CLEAN_TITLE_CACHE_MAX = 20_000;

/** A display title: file names lose their extension, and release names
 *  ("Anora 2024 UHD BluRay 1080p …") their tags. */
export function cleanTitle(title: string) {
  const hit = cleanTitleCache.get(title);
  if (hit !== undefined) return hit;
  const name = title.replace(MEDIA_EXT, "");
  const out = releaseTitle(name) ?? name;
  if (cleanTitleCache.size >= CLEAN_TITLE_CACHE_MAX) cleanTitleCache.clear();
  cleanTitleCache.set(title, out);
  return out;
}

/** libVLC calls the "no track" entry "Disable". */
export function trackName(name: string) {
  return name === "Disable" ? "Off" : name;
}

/** URL for a thumbnail file in the app cache, or a custom-protocol preview URL. */
export function thumbUrl(path: string | null, version = 0) {
  if (!path) return null;
  if (path.startsWith("scrub://") || path.startsWith("http://") || path.startsWith("https://")) {
    const sep = path.includes("?") ? "&" : "?";
    return `${path}${sep}v=${version}`;
  }
  return `${convertFileSrc(path)}?v=${version}`;
}

/** True for placeholder chapter names like "Chapter 01". */
export function genericChapter(name: string) {
  return /^(chapter|chap\.?)\s*\d+$/i.test(name.trim());
}

export function chapterAt(chapters: Chapter[], ms: number): Chapter | null {
  let found: Chapter | null = null;
  for (const c of chapters) if (c.start <= ms) found = c;
  return found;
}

/** Whether a history entry was left part-way through (mirrors the backend's rule). */
export function resumable(e: HistoryEntry) {
  return !e.finished && e.position > 15_000 && e.length > 0 && e.position < e.length - 15_000;
}

/** Parses "1:02:03", "2:03" or "123" (seconds) into ms; null if invalid. */
export function parseTime(text: string): number | null {
  const parts = text.trim().split(":");
  if (parts.length > 3 || parts.some((p) => !/^\d+(\.\d+)?$/.test(p.trim()))) return null;
  return Math.round(parts.reduce((total, p) => total * 60 + Number(p), 0) * 1000);
}

export function formatTime(ms: number) {
  const total = Math.max(0, Math.floor(ms / 1000));
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  return h > 0 ? `${h}:${pad(m)}:${pad(s)}` : `${m}:${pad(s)}`;
}
