// A stand-in for ReVLC's Rust backend, for the browser tests in tests/ui.
// It answers the commands the UI sends with fixed scenarios, records every
// call, and lets tests push events the way the backend does.
//
// The scenario comes from the page URL: ?scenario=home|playing|engine-error
// |settings-error, plus ?view=settings for the Settings window. Tests reach
// it through window.__mock.
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { emit } from "@tauri-apps/api/event";

type Json = Record<string, unknown>;

const params = new URLSearchParams(location.search);
const scenario = params.get("scenario") ?? "home";
const view = params.get("view");

const VIDEO = "/media/Big Buck Bunny.mp4";
const SECOND = "/media/Sintel.mkv";

const settingsDefaults: Json = {
  stopAfterEach: false, pauseWhenMinimized: false, openInNewWindow: false, seekbarChapters: true, seekbarPreview: true, wheel: "volume",
  wheelHorizontal: "seek", gestures: false, gestureButton: "left",
  autoUpdate: false, analytics: params.get("analytics") === "on",
  video: true, startFullscreen: false, alwaysOnTop: false, deinterlace: -1, deinterlaceMode: "auto",
  snapshotPath: "", snapshotPrefix: "revlc-", snapshotFormat: "png", snapshotSequential: false, recordPath: "",
  audio: true, audioDevice: "", audioLanguage: "", timeStretch: true, replayGain: "none", spdif: false, visualisation: "off",
  subtitleLanguage: null, subAutodetect: true, subAutodetectFuzzy: 3, subAutoSync: true, subEncoding: "", font: "Arial", fontSize: 0,
  fontColor: 0xffffff, fontOpacity: 255, bold: false, outlineThickness: 4, outlineColor: 0, backgroundOpacity: 0,
  backgroundColor: 0, shadowOpacity: 128, subMargin: 0, showTitle: false, titleTimeout: 5000, titlePosition: 4,
  hardwareDecoding: true, fileCaching: 1000, networkCaching: 1000, webCache: true, skipLoopFilter: 0, shortcuts: {},
};

const playing = scenario === "playing";
const state: Json = {
  state: playing ? "playing" : "idle", time: playing ? 12_000 : 0, length: playing ? 596_000 : 0, seekable: playing,
  hasVideo: playing, visualising: false, rate: 1, volume: 100, muted: false, buffering: 100, audioDelay: 0, subtitleDelay: 0,
  title: -1, chapter: playing ? 0 : -1, loopA: null, loopB: null, sleepAt: null, sleepAfterItem: false, linkFailed: null, failure: null, linkTrying: false,
};
const tracks: Json = {
  audio: [{ id: -1, name: "Disable" }, { id: 1, name: "Track 1 - [English]" }, { id: 2, name: "Track 2 - [French]" }],
  audioCurrent: 1,
  video: [{ id: -1, name: "Disable" }, { id: 0, name: "Track 1" }],
  videoCurrent: 0,
  subtitles: [{ id: -1, name: "Disable" }, { id: 3, name: "Track 1 - [English]" }],
  subtitleCurrent: -1,
  teletext: false,
  teletextOn: false,
};
const playlist: Json = {
  items: [{ uri: VIDEO, title: "Big Buck Bunny.mp4" }, { uri: SECOND, title: "Sintel.mkv" }],
  current: playing ? 0 : null,
  repeat: "off",
  shuffle: false,
};
const clearedQueues: Json[] = [];
let queueRev = 1000;
const effects: Json = {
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
const picture = { magnify: 1, pannable: false };
let settings: Json = { ...settingsDefaults };
/** A few of libVLC's options, one of each kind of place and value. */
const advancedOption = (name: string, label: string, kind: string, value: unknown, more: Json = {}): Json => ({
  name, label, kind, default: value, module: "core", moduleName: "core", category: 4, subcategory: 401, help: `Help for ${label}.`,
  min: null, max: null, choices: [], rule: { is: "editable" }, commandLine: false, ...more,
});
const advancedOptions = [
  advancedOption("gain", "Audio gain", "float", 1, { category: 2, subcategory: 201, min: 0, max: 8 }),
  advancedOption("audio-filter", "Audio filters", "modules", "", { category: 2, subcategory: 203, choices: [["compressor", "Dynamic range compressor"], ["karaoke", "Simple Karaoke filter"]] }),
  advancedOption("compressor-ratio", "Ratio", "float", 4, { category: 2, subcategory: 203, module: "compressor", moduleName: "Compressor", min: 1, max: 20 }),
  advancedOption("http-reconnect", "Auto re-connect", "bool", false, { subcategory: 402, module: "http", moduleName: "HTTP(S)" }),
  advancedOption("ftp-pwd", "FTP password", "password", "anonymous@example.com", { subcategory: 402, module: "ftp", moduleName: "FTP" }),
  advancedOption("clock-synchro", "Clock synchronisation", "int", -1, { choices: [[-1, "Default"], [0, "Disable"], [1, "Enable"]] }),
  advancedOption("network-caching", "Network caching (ms)", "int", 1000, { rule: { is: "elsewhere", why: "input" } }),
  advancedOption("vout", "Video output module", "module", "", { category: 3, subcategory: 302, rule: { is: "fixed", why: "It would take the picture out of ReVLC's window" } }),
  // Enough for the list to be drawn a screen at a time.
  ...Array.from({ length: 200 }, (_, i) => advancedOption(`x264-${i}`, `Encoder option ${i}`, "int", i, { category: 5, subcategory: 501 })),
];
let advanced = { values: {} as Json, suspended: false, restart: false, reopen: false };
/** What's remembered for the video playing. */
let kept: Json = { available: playing, on: false, volume: false, options: "", aspect: null, crop: null, deinterlace: null };
/** A library too big for the boot data, whose scan lands late. */
const lateScan = localStorage.getItem("mock.lateScan") === "1";
const history = [
  { uri: VIDEO, title: "Big Buck Bunny.mp4", position: 120_000, length: 596_000, updated: 1_790_000_000, finished: false, thumb: null },
];
const song = (file: string, name: string, track: number | null, album: string | null, artist: string | null, duration: number): Json => ({
  uri: `/media/Music/${file}`, name, root: "/media", folder: "Music/Mezzanine", modified: 1_790_000_000, artist, album, albumArtist: artist,
  genre: null, track, disc: null, year: album ? 1998 : null, duration, art: null,
});
/** 150 folders of up to 30 films, one in three with a poster and one with a very long name. */
const manyFolders = Array.from({ length: 150 }, (_, f) =>
  Array.from({ length: f % 50 === 7 ? 30 : 1 + (f % 3) }, (_, i) => ({
    uri: `/Films/Folder ${f}/${i}.mkv`, title: `${i}`, root: "/Films", folder: f === 3 ? `Folder 3 ${"with a very long name ".repeat(12)}` : `Folder ${f}`,
    modified: 1_790_000_000, thumb: null, name: `Film ${f}-${i}`, year: 2020, show: null, season: null, episode: null, duration: 600_000,
    art: null, groupArt: f % 3 === 0 ? `/art/${f}.jpg` : null,
  })),
).flat() as Json[];
const library =
  scenario === "many-folders"
  ? { folders: ["/Films"], items: manyFolders, music: [] as Json[] }
  : scenario === "large-library"
    ? {
        folders: ["/Movies", "/Archive"],
        items: [
          ...Array.from({ length: 40 }, (_, i) => ({
            uri: `/Movies/Clip ${i + 1}.mp4`,
            title: `Clip ${i + 1}.mp4`,
            root: "/Movies",
            folder: "",
            modified: 1_790_000_000 - i,
            thumb: null,
            name: `Movie Clip ${i + 1}`,
            year: 2024,
            show: null,
            season: null,
            episode: null,
            duration: 600_000,
            art: null,
            groupArt: null,
          })),
          ...Array.from({ length: 4 }, (_, i) => ({
            uri: `/Archive/Archive ${i + 1}.mp4`,
            title: `Archive ${i + 1}.mp4`,
            root: "/Archive",
            folder: "",
            modified: 1_780_000_000 - i,
            thumb: null,
            name: `Archive Clip ${i + 1}`,
            year: 2023,
            show: null,
            season: null,
            episode: null,
            duration: 300_000,
            art: null,
            groupArt: null,
          })),
        ] as Json[],
        music: [] as Json[],
      }
    : {
        folders: ["/media"],
        items: [] as Json[],
        music: [
          song("02 Risingson.flac", "Risingson", 2, "Mezzanine", "Massive Attack", 298_000),
          song("01 Angel.flac", "Angel", 1, "Mezzanine", "Massive Attack", 379_000),
          song("Loose/Field recording.wav", "Field recording", null, null, null, 61_000),
        ],
      };
let playlists: Json[] = [
  { id: "p1", name: "Road trip", updated: 1_790_000_000, items: [{ uri: VIDEO, title: "Big Buck Bunny.mp4" }, { uri: SECOND, title: "Sintel.mkv" }] },
];
let nextPlaylist = 2;
const said = (id: number, level: string, source: string, text: string): Json => ({ id, time: 1_700_000_000_000 + id * 250, level, source, text, count: 1 });
const log: Json[] = [
  said(1, "debug", "avcodec decoder", "using ffmpeg Lavc58"),
  said(2, "warning", "mp4 demux", "STTS table of 1 entries"),
  said(3, "error", "http access", "cannot open https://me:•••@example.com/a.mp4"),
];
let servers: Json[] = [{ url: "ftp://nas.local/films", name: "Films", user: "me" }];
const station = (id: string, name: string, tags: string[]): Json => ({ id, name, url: `https://radio.example/${id}`, country: "GB", tags, codec: "MP3", bitrate: 128 });
const directory = [station("s1", "BBC World Service", ["news", "talk"]), station("s2", "Jazz FM", ["jazz"]), station("s3", "Radio Paradise", ["eclectic"])];
let favorites: Json[] = [];
const show = (id: string, title: string): Json => ({ url: `https://podcasts.example/${id}`, title, author: "Ann Host", image: "", genre: "Science" });
const shows = [show("space", "Space Hour"), show("cooking", "Cooking Together")];
const episodes: Json[] = Array.from({ length: 2000 }, (_, i) => ({
  url: `https://cdn.example/${2000 - i}.mp3`, title: `Episode ${2000 - i}`, summary: "About <b>something</b>.",
  published: 1_790_000_000_000 - i * 86_400_000, duration: 1_800_000, video: false,
}));
// The one the history has part-way through.
episodes[1].url = VIDEO;
let subscribed: Json[] = [];
/** Folders the network view can open, by location. */
const folders: Record<string, Json[]> = {
  "/Volumes/films": [
    { uri: "/Volumes/films/Season 1", name: "Season 1", dir: true },
    { uri: "/Volumes/films/Pilot.mkv", name: "Pilot.mkv", dir: false },
    { uri: "/Volumes/films/Theme.mp3", name: "Theme.mp3", dir: false },
  ],
  "/Volumes/films/Season 1": [{ uri: "/Volumes/films/Season 1/Episode 1.mkv", name: "Episode 1.mkv", dir: false }],
  "ftp://nas.local/films": [{ uri: "ftp://nas.local/films/Trailer.mp4", name: "Trailer.mp4", dir: false }],
};

const subtitles = (fileId: number, language: string, release: string, more: Json = {}): Json => ({
  fileId, language, release, title: "Big Buck Bunny (2008)", downloads: 22_643, rating: 0, hashMatch: false, hearingImpaired: false, trusted: false, machine: false, foreignParts: false, ...more,
});
/** What OpenSubtitles has, and who's signed in to it. */
let subtitleAccount: Json = { user: null, lastUser: null, ownKey: false, builtIn: params.get("key") !== "none", place: "ReVLC's data folder" };
const mode = (over: Json) => ({ mode: "encode", bitrate: 0, ...over });
const videoSettings = (over: Json) => mode({ codec: "h264", quality: 0, width: 0, height: 0, scale: 0, fps: 0, baseline: false, deinterlace: false, denoise: false, sharpen: false, subtitles: false, ...over });
const audioSettings = (over: Json) => mode({ codec: "mp3", bitrate: 128, channels: 2, rate: 44_100, normalize: false, ...over });
const profiles = [
  { id: "h264-aac-mp4", name: "Video - H.264 + AAC (MP4)", profile: { container: "mp4", video: videoSettings({}), audio: audioSettings({ codec: "aac", bitrate: 192, rate: 48_000 }) } },
  { id: "h264-mp4", name: "Video - H.264 + MP3 (MP4)", profile: { container: "mp4", video: videoSettings({}), audio: audioSettings({}) } },
  { id: "h264-ts", name: "Video - H.264 + MP3 (TS)", profile: { container: "ts", video: videoSettings({ bitrate: 800 }), audio: audioSettings({}) } },
  { id: "mp3", name: "Audio - MP3", profile: { container: "mp3", video: videoSettings({ mode: "off" }), audio: audioSettings({}) } },
];
let savedProfiles: Json[] = [];
const containers = [
  { id: "mp4", name: "MP4", video: ["h264", "h265", "mpeg4"], audio: ["aac", "mp3", "ac3"], http: false, network: false },
  { id: "webm", name: "WebM", video: ["vp8"], audio: ["vorbis", "opus"], http: true, network: false },
  { id: "ts", name: "MPEG-TS", video: ["h264", "h265", "mpeg4", "mpeg2", "dirac"], audio: ["aac", "mp3", "mp2", "ac3"], http: true, network: true },
  { id: "mp3", name: "MP3", video: [], audio: ["mp3"], http: true, network: false },
];
/** The extensions folder: one with a menu, one run each time, one not allowed. */
const extension = (name: string, title: string, more: Json = {}): Json => ({
  name, title, version: "1.0", author: "ReVLC", description: `${title} for tests.`, shortdesc: null, url: null,
  trigger: false, allowed: true, changed: false, active: false, error: null, setup: null, hash: `hash-${name}`, hasData: false, official: null, ...more,
});
const extensionList: Json[] = [
  extension("discover.lua", "Discover", { version: "1.0.0", author: "ReVLC", description: "Browse and play curated streams and catalogues.", allowed: true, active: false, hasData: true }),
  extension("now_playing.lua", "Now Playing", { active: true }),
  extension("note_timestamp.lua", "Note Timestamp", { trigger: true }),
  extension("wikipedia_lookup.lua", "Wikipedia Lookup", { allowed: false }),
];
const catalogSpecs: Json[] = [
  { id: "trakt-sync", file: "trakt-sync.lua", title: "Trakt Sync", version: "1.1.0", author: "ReVLC", category: "Sync", icon: "tv", description: "Marks what you watch on Trakt and keeps your history in sync.", uses: [{ icon: "play", text: "Sees what you play and how far you got" }, { icon: "globe", text: "Connects to trakt.tv" }, { icon: "history", text: "Reads and updates your watch history" }] },
  { id: "watch-party", file: "watch-party.lua", title: "Watch Party", version: "1.1.0", author: "ReVLC", category: "Social", icon: "sync", description: "Watch the same film in time with friends, on your own server.", uses: [{ icon: "play", text: "Sees and controls what you play" }, { icon: "server", text: "Connects to the Watch Party server you choose" }, { icon: "users", text: "Shows your name, chat and progress to everyone in the room" }] },
  { id: "discord-rpc", file: "discord-rpc.lua", title: "Discord Rich Presence", version: "1.0.0", author: "ReVLC", category: "Social", icon: "activity", description: "Shows what you're watching as your Discord status.", uses: [{ icon: "play", text: "Sees what you play and how far you got" }, { icon: "activity", text: "Talks to the Discord app on this computer" }, { icon: "users", text: "Shows what's playing to people who can see your Discord status" }] },
  { id: "torrent-downloader", file: "torrent-downloader.lua", title: "Torrent Downloader", version: "1.2.0", author: "ReVLC", category: "Downloads", icon: "download", description: "Downloads magnets and .torrent files into the folder you choose.", uses: [{ icon: "folder", text: "Saves files in the folder you choose" }, { icon: "search", text: "Can look for new .torrent files in a folder you choose" }, { icon: "users", text: "Connects to other people sharing the same files, who can see your IP address" }, { icon: "film", text: "Can add your download folder to your library" }] },
];
/** Changes what's on offer, as the site does. `installs`: the hash of what's installed instead, as when the site can't be reached. */
function offer(id: string, patch: Json) {
  const spec = catalogSpecs.find((s) => s.id === id);
  if (spec) Object.assign(spec, patch);
  else catalogSpecs.push({ id, file: `${id}.lua`, version: "1.0", author: "ReVLC", category: "Test", icon: "tv", description: "", uses: [], ...patch });
  void push("extensions://changed", null);
}
/** What's left to do once they're on. */
const setups: Record<string, string> = { "trakt-sync.lua": "sign in to Trakt to start syncing" };
const extensionMenus: Record<string, [number, string][]> = { "now_playing.lua": [[1, "Show details"], [2, "Show on video"]] };
function setExtension(name: unknown, patch: Json) {
  const x = extensionList.find((e) => e.name === name);
  if (!x) throw `No extension called ${name}`;
  Object.assign(x, patch);
  // Taking the permission back turns it off; a changed file leaves it running.
  if (patch.allowed === false && !patch.changed) x.active = false;
  void push("extensions://changed", null);
}

/** Every command the UI sent, with its arguments. */
const calls: { cmd: string; args: unknown }[] = [];
/** Commands the mock doesn't know: a test fails on any. */
const unknown: string[] = [];
/** Commands made to fail, by name, with the error text. */
const failing: Record<string, unknown> = {};
/** Other answers for commands, by name: the file picked in a dialog, say. */
const answers: Record<string, unknown> = {};
/** Delays for a command's next replies, in ms, used up in call order: for
 *  answers that arrive late or out of order. */
const delays: Record<string, number[]> = {};
/** How many calls of each command were waiting for a reply at once, at most. */
const inFlight: Record<string, number> = {};
const maxInFlight: Record<string, number> = {};
/** The window's title as the window has it: the last set_title to finish. */
let windowTitle = "ReVLC";

/** Whether the window is in full screen. */
let fullscreen = false;

async function push(event: string, payload: unknown) {
  await emit(event, payload);
}

function setState(patch: Json) {
  Object.assign(state, patch);
  void push("player://state", { ...state });
}

let subSyncRun = 0;
let subSyncStatus: Json = { status: "idle" };

const handlers: Record<string, (args: Json) => unknown> = {
  playlist_snapshot: () => ({ rev: 20, ...playlist }),
  snapshot: () =>
    scenario === "engine-error"
      ? { state: null, tracks: null, playlist: null, chapters: [], titles: [], bookmarks: [], effects, kept, startFullscreen: false,
          engine: { Err: "Couldn't load C:\\ReVLC\\libvlccore.dll: LoadLibraryExW failed" }, early: { notices: [] } }
      : { state: { ...state }, tracks: playing ? tracks : null, playlist: playing ? playlist : null, playlistRev: 10,
          chapters: playing ? [{ start: 0, duration: 300_000, name: "Opening" }, { start: 300_000, duration: 296_000, name: "The chase" }] : [],
          titles: [], bookmarks: [], effects, kept, subSync: subSyncStatus, startFullscreen: false, engine: { Ok: "3.0.24 Vetinari" }, early: { notices: [] } },
  settings_get: () => {
    if (scenario === "engine-error" || scenario === "settings-error") throw "the playback engine couldn't start";
    return { settings, defaults: settingsDefaults, systemLanguages: ["en"], audioDevices: [["", "System default"]], fonts: ["Arial", "Helvetica Neue"] };
  },
  settings_set: (a) => {
    settings = a.settings as Json;
  },
  engine_details: () => "ReVLC 0.2.18\nWindows 11 (26100.4061), x86_64\nThe playback engine couldn't start: Couldn't load C:\\ReVLC\\libvlccore.dll: LoadLibraryExW failed",
  history_list: () => [...history],
  link_extensions: (a) => (a.uris as string[]).map((uri) => (uri.startsWith("https://links.example/") ? "Finds" : null)),
  // Menu commands chosen before the page was ready: a test sets them with
  // an init script.
  shortcut_recording: () => {},
  menu_ready: () => ((window as unknown as { __menuWaiting?: string[] }).__menuWaiting ?? []).splice(0),
  history_remove: (a) => {
    const i = history.findIndex((h) => h.uri === a.uri);
    if (i >= 0) history.splice(i, 1);
  },
  library_last: () => (lateScan ? library : null),
  library_list: () => library,
  library_rescan: () => library,
  library_add: (a) => {
    if (!(library.folders as string[]).includes(String(a.path))) (library.folders as string[]).push(String(a.path));
    return { ...library, folders: [...library.folders] };
  },
  library_remove: (a) => ({ ...library, folders: (library.folders as string[]).filter((f) => f !== a.path) }),
  library_restore: () => library,
  /** Leaves what's playing, as the app does. */
  playlist_clear: () => {
    const items = playlist.items as Json[];
    clearedQueues.push({ items, current: playlist.current });
    Object.assign(playlist, { items: playlist.current === null ? [] : [items[playlist.current as number]], current: playlist.current === null ? null : 0 });
    void push("player://playlist", { rev: ++queueRev, ...playlist });
    return { id: clearedQueues.length, removed: items.length - (playlist.items as Json[]).length };
  },
  playlist_restore: (a) => {
    Object.assign(playlist, clearedQueues[(a.id as number) - 1]);
    void push("player://playlist", { rev: ++queueRev, ...playlist });
  },
  playlists_list: () => playlists,
  playlists_create: (a) => {
    const name = String(a.name).trim();
    if (playlists.some((p) => String(p.name).toLowerCase() === name.toLowerCase())) throw `There's already a playlist called “${name}”`;
    playlists = [{ id: `p${nextPlaylist++}`, name, updated: 1_790_000_100, items: a.fromQueue ? [...(playlist.items as Json[])] : [] }, ...playlists];
    return playlists;
  },
  playlists_import: (a) => {
    const name = String(a.path).split("/").pop()!.replace(/\.[^.]+$/, "");
    playlists = [{ id: `p${nextPlaylist++}`, name, updated: 1_790_000_100, items: [{ uri: SECOND, title: "Sintel.mkv" }] }, ...playlists];
    return playlists;
  },
  playlists_rename: (a) => {
    playlists = playlists.map((p) => (p.id === a.id ? { ...p, name: String(a.name).trim() } : p));
    return playlists;
  },
  playlists_delete: (a) => {
    playlists = playlists.filter((p) => p.id !== a.id);
    return playlists;
  },
  playlists_add: (a) => {
    const added = (a.uris as string[]).map((uri) => ({ uri, title: uri.split("/").pop() }));
    playlists = playlists.map((p) => (p.id === a.id ? { ...p, items: [...(p.items as Json[]), ...added] } : p));
    return playlists;
  },
  playlists_remove_item: (a) => {
    playlists = playlists.map((p) => (p.id === a.id ? { ...p, items: (p.items as Json[]).filter((item, i) => !(i === a.index && (item as { uri: string }).uri === a.uri)) } : p));
    return playlists;
  },
  network_places: () => ({
    mounted: [{ name: "films", path: "/Volumes/films" }],
    servers,
    found: [
      { uri: "smb://attic.local", name: "Attic", dir: true, source: "Bonjour Network Discovery" },
      { uri: "rtp://239.0.0.1:5004", name: "Lobby camera", dir: false, source: "Network streams (SAP)" },
    ],
    problem: null,
  }),
  network_browse: (a) => {
    const location = String(a.location);
    if (location === "ftp://nas.local/films" && a.password !== "secret") throw "Couldn't open that folder. Check the address, and the user name and password if it needs them";
    if (!(location in folders)) throw "Couldn't connect to that server. Check the address and that it's turned on";
    return { location, name: location.split("/").pop(), local: !location.includes("://"), entries: folders[location] };
  },
  network_save: (a) => {
    servers = [...servers.filter((s) => s.url !== a.url), { url: a.url, name: String(a.url).split("://")[1], user: a.user }];
    return servers;
  },
  network_forget: (a) => {
    servers = servers.filter((s) => s.url !== a.url);
    return servers;
  },
  radio_stations: (a) => {
    const [query, tag] = [String(a.query).toLowerCase(), String(a.tag).toLowerCase()];
    return directory.filter((s) => String(s.name).toLowerCase().includes(query) && (!tag || (s.tags as string[]).includes(tag)));
  },
  radio_favorites: () => favorites,
  radio_favorite: (a) => {
    const s = a.station as Json;
    favorites = [...favorites.filter((f) => f.id !== s.id), ...(a.on ? [s] : [])];
    return favorites;
  },
  subtitle_search_start: () => ({
    uri: VIDEO, title: "Big Buck Bunny", season: null, episode: null, languages: ["en"], allLanguages: [["en", "English"], ["fr", "French"], ["de", "German"]],
    exact: true, account: subtitleAccount,
  }),
  subtitle_search: (a) => {
    const q = a.query as { exact: boolean; title: string; languages: string[]; page: number };
    if (q.exact) return { items: [subtitles(1, "en", "Big.Buck.Bunny.1080p", { hashMatch: true, trusted: true, hearingImpaired: true, rating: 8.3 })], pages: 1, exact: true };
    if (!q.title.toLowerCase().includes("bunny")) return { items: [], pages: 0, exact: false };
    const all = [subtitles(2, "en", "big_buck_bunny"), subtitles(3, "fr", "Le gros lapin", { machine: true })].filter((i) => q.languages.includes(i.language as string));
    return { items: q.page > 1 ? [...all, subtitles(4, "en", "Another page")] : all, pages: 2, exact: false };
  },
  subtitle_download: () => ({ name: "Big Buck Bunny.en.srt", besideVideo: true, loaded: true, already: false, remaining: 4 }),
  subtitle_auto_sync: () => {
    const run = ++subSyncRun;
    subSyncStatus = { status: "syncing", auto: false };
    void push("player://subsync", subSyncStatus);
    const delay = window.__mock.subSyncDelay;
    const finish = () => {
      if (run !== subSyncRun) return;
      const preset = window.__mock.subSyncResult;
      const result: Json =
        preset.status === "synced"
          ? { previousDelayMs: state.subtitleDelay, ...preset }
          : { ...preset };
      subSyncStatus = result;
      if (result.status === "synced" && result.applied) {
        setState({ subtitleDelay: result.offsetMs });
      }
      void push("player://subsync", subSyncStatus);
    };
    if (delay > 0) setTimeout(finish, delay);
    else queueMicrotask(finish);
  },
  subtitle_auto_sync_cancel: () => {
    subSyncRun++;
    subSyncStatus = { status: "idle" };
    void push("player://subsync", subSyncStatus);
  },
  subtitle_account: () => subtitleAccount,
  subtitle_sign_in: (a) => {
    if (a.password !== "secret") throw { kind: "login", text: "Wrong user name or password" };
    return (subtitleAccount = { ...subtitleAccount, user: a.user, lastUser: a.user });
  },
  subtitle_sign_out: () => (subtitleAccount = { ...subtitleAccount, user: null, lastUser: null }),
  subtitle_set_key: (a) => (subtitleAccount = { ...subtitleAccount, ownKey: a.key !== "" }),
  advanced_options: () => ({ options: advancedOptions, ...advanced }),
  advanced_set: (a) => {
    const { [a.name as string]: _, ...rest } = advanced.values;
    const o = advancedOptions.find((o) => o.name === a.name)!;
    const value = typeof a.value === "number" ? Math.min((o.max as number | null) ?? Infinity, a.value) : a.value;
    return (advanced = { ...advanced, values: value === null || value === o.default ? rest : { ...rest, [a.name as string]: value }, restart: true, reopen: true });
  },
  advanced_reset: () => (advanced = { ...advanced, values: {}, suspended: false, restart: false }),
  advanced_reopen: () => (advanced = { ...advanced, reopen: false }),
  advanced_resume: () => (advanced = { ...advanced, suspended: false }),
  keep_video_settings: (a) => {
    kept = { ...kept, on: a.on, volume: a.volume, options: a.options };
    void push("player://kept", kept);
  },
  messages_read: (a) => ({ messages: log.filter((m) => Number(m.id) > Number(a.since) && (a.verbosity === 2 || !["debug", "info"].includes(String(m.level)))), last: log.at(-1)?.id ?? 0, note: null }),
  messages_clear: () => void (log.length = 0),
  messages_close: () => {},
  messages_save: () => {},
  "plugin:dialog|open": () => window.__mock.picked,
  "plugin:dialog|save": (a) => `/media/${(a.options as Json).defaultPath}`,
  open_with_options: (a) => {
    if (String(a.options).includes(":sout")) throw "“:sout” can't be used in ReVLC";
  },
  podcasts_list: () => subscribed,
  podcasts_search: (a) => shows.filter((s) => String(s.title).toLowerCase().includes(String(a.query).toLowerCase())),
  podcasts_import: () => (subscribed = shows.map((s) => ({ ...s, latest: null, episodes: 0 }))),
  podcast_open: (a) => {
    const s = shows.find((s) => s.url === a.url);
    return s ? { ...s, description: "All about <script>space</script>.", serial: false, episodes } : null;
  },
  podcast_refresh: () => false,
  podcast_subscribe: (a) => {
    const s = shows.find((s) => s.url === a.url)!;
    subscribed = [...subscribed.filter((x) => x.url !== a.url), ...(a.on ? [{ ...s, latest: 1_790_000_000_000, episodes: episodes.length }] : [])];
    return subscribed;
  },
  podcast_add: (a) => {
    const s = shows.find((s) => s.url === a.address);
    if (!s) throw "That address isn't a podcast feed";
    handlers.podcast_subscribe({ url: s.url, on: true });
    return s.url;
  },
  podcast_artwork: () => null,
  filter_specs: () => ({
    video: [
      { id: "invert", label: "Invert colours", module: "invert", params: [] },
      { id: "sepia", label: "Sepia", module: "sepia", params: [{ key: "intensity", label: "Intensity", min: 0, max: 255, step: 1, default: 120, unit: "", int: true }] },
    ],
    audio: [{ id: "pitch", label: "Pitch", module: "scaletempo_pitch", params: [{ key: "pitch-shift", label: "Shift", min: -12, max: 12, step: 0.5, default: 0, unit: " semitones", int: false }] }],
  }),
  /** The next bit of sound, 30 looks a second, all as loud as `__mock.loudness`. */
  player_sound: () => (window.__mock.loudness === null ? null : Array.from({ length: 4 }, (_, i) => ({ wait: i * 33, bands: Array(16).fill(window.__mock.loudness) }))),
  player_kept: () => window.__mock.kept,
  visualisations: () => ["off", "spectrometer", "scope", "spectrum", "vuMeter", "goom"],
  equalizer_info: () => ({ presets: ["Flat", "Classical", "Club", "Dance", "Rock"], bands: [60, 170, 310, 600, 1000, 3000, 6000, 12000, 14000, 16000] }),
  media_info: () => ({
    location: VIDEO,
    meta: [["Title", "Big Buck Bunny"]],
    tracks: [{ kind: "video", id: 0, codec: "h264", codecName: "H.264", language: null, description: null, bitrate: 0, channels: 0, rate: 0,
               width: 1920, height: 1080, fps: 24, sar: null, encoding: null }],
  }),
  media_stats: () => ({ readBytes: 1_000_000, inputBitrate: 2.5, demuxReadBytes: 900_000, demuxBitrate: 2.4, demuxCorrupted: 0, demuxDiscontinuity: 0,
                        decodedVideo: 300, decodedAudio: 500, displayedPictures: 298, lostPictures: 0, playedAbuffers: 500, lostAbuffers: 0 }),
  update_state: () => ({ status: "idle", version: "", receiving: false, progress: null, byUser: false }),
  disc_list: () => [],
  convert_options: () => ({ containers, profiles, saved: savedProfiles, last: null, folder: "/Users/me/Movies" }),
  convert_profile_save: (a) => {
    const saved = { id: `my-${savedProfiles.length}`, name: a.name, profile: a.profile };
    savedProfiles = [...savedProfiles, saved];
    return saved;
  },
  convert_profile_delete: (a) => {
    savedProfiles = savedProfiles.filter((p) => p.id !== a.id);
  },
  convert_inspect: () => ({ length: 596_000, tracks: [{ kind: "text", language: "en", description: null }, { kind: "text", language: "fr", description: "Forced" }] }),
  convert_jobs: () => [],
  stream_list: () => [],
  stream_preview: (a) => {
    const { method, port, path } = a.target as Json;
    return { sout: `#std{access=${method},mux=ts,dst=':${port}${path}'}`, url: `${method}://192.168.1.20:${port}${path}`, online: true };
  },
  stream_start: (a) => {
    const { target } = a.request as { target: Json };
    (a.begun as { onmessage: (id: number) => void }).onmessage(1);
    if (target.path === "/slow") return new Promise(() => {});
    const stream = { id: 1, title: "Big Buck Bunny", method: target.method, state: "running", url: "http://192.168.1.20:8080/", address: null, since: Date.now(), error: null };
    void push("stream://changed", [stream]);
    return stream;
  },
  capture_devices: () => ({ video: [], audio: [] }),
  scrub_prepare: () => (window.__mock.scrubPrepare ? window.__mock.scrubPrepare() : null),
  toggle_pause: () => setState({ state: state.state === "playing" ? "paused" : "playing" }),
  seek_by: (a) => setState({ time: Math.max(0, (state.time as number) + (a.deltaMs as number)) }),
  seek: (a) => setState({ time: a.ms }),
  set_volume: (a) => setState({ volume: a.volume }),
  set_muted: (a) => setState({ muted: a.muted }),
  set_rate: (a) => setState({ rate: a.rate }),
  zoom_picture: (a) => {
    picture.magnify *= a.factor ? (a.factor as number) : (a.step as number) > 0 ? 1.25 : 0.8;
    picture.pannable = picture.magnify > 1.001;
    void push("player://picture", { ...picture });
    return { ...picture };
  },
  mini_card: () => ({ title: "Teardrop", artist: "Massive Attack", cover: null }),
  "plugin:window|is_fullscreen": () => fullscreen,
  "plugin:window|set_fullscreen": (a) => {
    // Without a resize, as on Windows when it was maximised and the taskbar hides itself.
    fullscreen = a.value as boolean;
  },
  stop: () => setState({ state: "stopped", time: 0, length: 0, hasVideo: false, linkFailed: null, failure: null }),
  extensions_list: () => ({ folder: "/data/extensions", extensions: extensionList.map((x) => ({ ...x })), failed: [{ file: "broken.lua", error: "“broken.lua” has a mistake in its code, so ReVLC can't use it. Download it again, or ask its author for a working version. The details are under Messages." }] }),
  extensions_menus: () =>
    extensionList
      .filter((x) => x.allowed)
      .map((x) => ({ name: x.name, title: x.title, trigger: x.trigger, active: x.active, entries: x.active ? (extensionMenus[x.name as string] ?? []) : [], error: null })),
  extensions_log: () => [{ extension: "broken.lua", level: "error", text: "syntax error: broken.lua:3: unexpected symbol near 'end'" }, { extension: "now_playing.lua", level: "info", text: "Now Playing is on" }],
  extensions_dialogs: () => [],
  // None unless a test shows some: extensions://shown.
  extensions_shown: () => ({ rev: 0, pages: [], panels: [] }),
  web_picture: () => null,
  extension_allow: (a) => setExtension(a.name, { allowed: a.allowed }),
  extension_set_active: (a) => setExtension(a.name, { active: a.active, setup: (a.active && setups[a.name as string]) || null }),
  extensions_catalog: () =>
    catalogSpecs.map((spec) => {
      const installed = extensionList.find((x) => x.name === spec.file);
      return {
        installed: Boolean(installed),
        active: Boolean(installed?.active),
        allowed: Boolean(installed?.allowed),
        available: true,
        updateAvailable: false,
        builtIn: true,
        installedVersion: (installed?.version as string | null) ?? null,
        hash: (installed?.hash as string | null) ?? null,
        offeredHash: `hash-${spec.file}`,
        ...spec,
      };
    }),
  extension_install_bundled: (a) => {
    const spec = catalogSpecs.find((s) => s.id === a.id || s.file === a.id);
    if (!spec) throw `unknown add-on “${a.id}”`;
    const file = spec.file as string;
    const existingIdx = extensionList.findIndex((x) => x.name === file);
    const created = extension(file, spec.title as string, {
      version: spec.version,
      author: spec.author,
      description: spec.description,
      allowed: false,
      active: false,
      hash: spec.installs ?? spec.offeredHash ?? `hash-${file}`,
      official: { author: spec.author, description: spec.description, uses: spec.uses, builtIn: spec.builtIn ?? true },
    });
    if (existingIdx >= 0) extensionList[existingIdx] = created;
    else extensionList.push(created);
    void push("extensions://changed", null);
    return { ...created };
  },
  extension_install_url: (a) => {
    const url = String(a.url ?? "");
    if (!/^https?:\/\//i.test(url)) throw "That isn't a web address. It should start with https:// and end in .lua.";
    const file = url.split(/[?#]/)[0].split("/").pop() || "custom.lua";
    const name = file.endsWith(".lua") ? file : `${file}.lua`;
    const title = name.replace(/\.lua$/i, "").replace(/[-_]+/g, " ");
    const created = extension(name, title, { version: "1.0.0", author: "Community", description: `Installed from ${url}`, allowed: false, active: false });
    const idx = extensionList.findIndex((x) => x.name === name);
    if (idx >= 0) extensionList[idx] = created;
    else extensionList.push(created);
    void push("extensions://changed", null);
    return { ...created };
  },
  extension_install_file: (a) => {
    const path = String(a.path ?? "");
    const file = path.split(/[\\/]/).pop() || "local.lua";
    if (!file.toLowerCase().endsWith(".lua")) throw `“${file}” isn't a Lua file. An add-on is one text file that ends in .lua.`;
    const title = file.replace(/\.lua$/i, "").replace(/[-_]+/g, " ");
    const created = extension(file, title, { version: "1.0.0", author: "Local", description: `Installed from ${path}`, allowed: false, active: false });
    const idx = extensionList.findIndex((x) => x.name === file);
    if (idx >= 0) extensionList[idx] = created;
    else extensionList.push(created);
    void push("extensions://changed", null);
    return { ...created };
  },
  extension_uninstall: (a) => {
    const idx = extensionList.findIndex((x) => x.name === a.name);
    if (idx >= 0) extensionList.splice(idx, 1);
    void push("extensions://changed", null);
  },
};

/**
 * Player commands the UI sends without needing an answer. Exact names, so a
 * misspelt or removed command fails the test (tests/ui/commands.spec.ts
 * checks this list and the handlers against the app's real commands).
 */
const NO_ANSWER = new Set([
  "add_subtitle", "advanced_restart", "app_menu_item", "bookmark_add", "bookmark_remove", "bookmark_rename", "closest_folder", "convert_clear", "convert_reveal",
  "convert_start", "convert_stop", "engine_retry", "extension_dialog_event", "extension_menu_item", "extension_trigger", "extension_used", "extensions_open_folder", "hide_cursor", "locate_file", "menu_pointer", "mini_enter", "mini_exit", "mini_fit", "navigate",
  "network_leave", "next", "next_frame", "open", "open_addons", "open_capture", "open_disc", "open_settings", "pan_picture", "perf_mark", "play_index",
  "playlist_move", "playlist_remove", "playlist_save", "playlist_sort", "playlists_play", "podcast_play", "podcasts_export",
  "previous", "radio_play", "record_toggle",
  "scrub_cancel", "scrub_focus", "set_ab_loop", "set_adjust", "set_aspect_ratio", "set_audio_delay", "set_audio_track",
  "set_chapter", "set_crop", "set_deinterlace", "set_equalizer", "set_equalizer_preset", "set_filter", "set_logo", "set_marquee",
  "set_menu_shortcuts", "set_repeat", "set_shuffle", "set_sleep_timer", "set_stereo_mode", "set_subtitle_delay",
  "set_subtitle_track", "subtitle_site", "set_teletext", "set_teletext_transparent", "set_title", "set_transform", "set_video_track", "set_zoom", "show_in_folder",
  "stream_play", "stream_retry", "stream_stop", "take_snapshot", "update_check", "update_install", "update_restart"
]);

mockWindows(view === "settings" ? "settings" : "main", "main", "settings");
// Every picture is the same blank one.
Object.assign((window as unknown as { __TAURI_INTERNALS__: Json }).__TAURI_INTERNALS__, { convertFileSrc: (path: string) => `/tests/blank.svg?file=${encodeURIComponent(path)}` });
mockIPC(
  async (cmd, args) => {
    calls.push({ cmd, args });
    inFlight[cmd] = (inFlight[cmd] ?? 0) + 1;
    maxInFlight[cmd] = Math.max(maxInFlight[cmd] ?? 0, inFlight[cmd]);
    const delay = delays[cmd]?.shift();
    if (delay) await new Promise((r) => setTimeout(r, delay));
    inFlight[cmd]--;
    if (cmd === "plugin:window|set_title") windowTitle = (args as Json).value as string;
    if (cmd in failing) throw failing[cmd];
    if (cmd in answers) return answers[cmd];
    if (cmd in handlers) return await handlers[cmd]((args ?? {}) as Json);
    // Window, webview and dialog plugin calls: nothing to do here.
    if (cmd.startsWith("plugin:")) return null;
    if (NO_ANSWER.has(cmd)) return null;
    unknown.push(cmd);
    return null;
  },
  { shouldMockEvents: true },
);

declare global {
  interface Window {
    __mock: {
      /** What `history_list` answers; emit `history://changed` after a change. */
      history: Json[];
      calls: typeof calls;
      unknown: string[];
      failing: Record<string, unknown>;
      answers: Record<string, unknown>;
      delays: Record<string, number[]>;
      maxInFlight: Record<string, number>;
      windowTitle(): string;
      /** How loud what plays is, 0 to 100; null when that can't be known. */
      loudness: number | null;
      /** What's in memory of the web video playing. */
      kept: { parts: [number, number][]; waiting: boolean } | null;
      /** What's picked when the app asks for a file or folder; null when that's cancelled. */
      picked: string | null;
      scrubPrepare: null | (() => Promise<Json | null> | Json | null);
      /** Artificial delay (ms) before `subtitle_auto_sync` emits its result. */
      subSyncDelay: number;
      /** Result payload emitted by `subtitle_auto_sync`. */
      subSyncResult: Json;
      emit: typeof push;
      setState: typeof setState;
      /** Settings changed elsewhere (the Settings window), as the app announces it. */
      setSettings(patch: Json): Promise<void>;
      /** An extension changed outside this window (its file, or another window). */
      setExtension(name: string, patch: Json): void;
      offer(id: string, patch: Json): void;
      callsTo(cmd: string): unknown[];
    };
  }
}

window.__mock = {
  calls,
  history,
  unknown,
  failing,
  answers,
  delays,
  maxInFlight,
  windowTitle: () => windowTitle,
  loudness: 0,
  kept: null,
  picked: null,
  scrubPrepare: null,
  subSyncDelay: 0,
  subSyncResult: { status: "synced", offsetMs: -1800, applied: true, confidence: 0.88, auto: false },
  emit: push,
  setState,
  setSettings: (patch) => {
    settings = { ...settings, ...patch };
    return push("settings://changed", settings);
  },
  setExtension,
  offer,
  callsTo: (cmd) => calls.filter((c) => c.cmd === cmd).map((c) => c.args),
};

if (lateScan) delays.library_list = [1500];

// `boot=1`: the app's boot data carries the library as the last launch listed
// it, and this launch's scan lands late.
if (params.get("boot") === "1") {
  delays.library_list = [1500];
  (window as unknown as { __REVLC_BOOT__: Json }).__REVLC_BOOT__ = {
    settings,
    defaults: settingsDefaults,
    history,
    hasLaunchFiles: false,
    library,
  };
}
