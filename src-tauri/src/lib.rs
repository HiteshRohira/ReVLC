// Our own errors go to the Messages panel as well as to stderr.
macro_rules! eprintln {
    ($($arg:tt)*) => {{
        let text = format!($($arg)*);
        std::eprintln!("{text}");
        $crate::messages::own($crate::messages::Level::Error, &text);
    }};
}

mod web;
mod web_art;
mod advanced;
mod beside;
mod bookmarks;
mod capture;
mod cli;
mod container;
mod convert;
mod disc;
mod effects;
mod engine;
mod engine_error;
mod extension_host;
mod extensions;
mod failure;
mod history;
mod kept;
mod keyframes;
#[cfg(target_os = "macos")]
mod late_answers;
mod library;
mod links;
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
mod machine;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod menu;
mod messages;
mod meta;
mod mini_player;
mod network;
mod now_playing;
mod opensubtitles;
mod perf;
mod placement;
mod playlist;
mod playlist_file;
mod playlists;
mod podcasts;
mod preview;
mod quality;
mod quit;
mod radio;
mod record;
mod refused;
mod remote;
mod roster;
mod scrub;
mod secrets;
mod settings;
mod snapshot;
mod sound;
mod store;
mod stream;
mod soundtrack;
mod subsync;
mod subtitle_search;
mod telemetry;
#[cfg(test)]
mod bench;
#[cfg(test)]
mod data_compat_tests;
#[cfg(test)]
mod prop_tests;
#[cfg(test)]
mod test_media;
#[cfg(target_os = "linux")]
mod surface_linux;
#[cfg(target_os = "macos")]
mod surface_macos;
#[cfg(windows)]
mod surface_windows;
#[cfg(windows)]
mod system_windows;
#[cfg(windows)]
mod webview_windows;
mod picture;
mod pictures;
mod shortcut_recording;
mod shuffle;
mod updater;
mod visualisation;
mod vlc;
mod webcache;

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WebviewWindowBuilder, WindowEvent};

use bookmarks::{Bookmark, Bookmarks};
use capture::{Capture, Devices};
use disc::{Disc, DiscKind};
use effects::{Adjust, Effects, Equalizer, Filter, FilterSpec, Logo, Marquee, StereoMode, Transform};
use engine::{
    Chapter, Engine, EngineEvent, EqualizerInfo, EventKind, Found, MediaInfo, Navigate, State, Stats,
    SubitemExpansion, Title, Tracks,
};
use history::{History, TrackKind, TrackPick, UiEntry};
use library::{Library, LibraryItem, Song};
use meta::MetaCache;
use network::{Listing, Place, Server, Servers};
use playlist::{Item, Playlist, Repeat, SortKey};
use playlist_file::file_uri;
use playlists::{Playlists, Saved};
use radio::{Favorites, Station};
use roster::Roster;
use settings::Settings;
use vlc::VlcEngine;

/// UI event sink abstracted from Tauri's `AppHandle` so a [`Session`] can be
/// tested directly with a mock `Engine`.
trait UiEvents: Send + Sync {
    /// Sends an event to every window.
    fn emit_json(&self, event: &str, payload: serde_json::Value);
    /// Sends an event to the window `label` only.
    fn emit_to_json(&self, label: &str, event: &str, payload: serde_json::Value);
    fn exit(&self, code: i32);
    /// Hints the platform webview to enter or leave low-memory mode (Windows WebView2).
    fn set_window_memory_low(&self, _label: &str, _low: bool) {}
    /// Another visualisation was chosen, for the menu bar's check mark.
    fn visualisation_changed(&self, _chosen: visualisation::Visualisation) {}
    /// A window started or stopped playing, or its queue filled or emptied,
    /// for what the menu bar greys out.
    fn menu_changed(&self) {}
}

impl UiEvents for AppHandle {
    fn emit_json(&self, event: &str, payload: serde_json::Value) {
        let _ = self.emit(event, payload);
    }

    fn emit_to_json(&self, label: &str, event: &str, payload: serde_json::Value) {
        let _ = self.emit_to(label, event, payload);
    }

    fn exit(&self, code: i32) {
        AppHandle::exit(self, code);
    }

    #[cfg(windows)]
    fn set_window_memory_low(&self, label: &str, low: bool) {
        webview_windows::set_label_memory_low(self, label, low);
    }

    #[cfg(target_os = "macos")]
    fn visualisation_changed(&self, chosen: visualisation::Visualisation) {
        visualisation::menu_bar::sync(self, chosen);
    }

    #[cfg(target_os = "macos")]
    fn menu_changed(&self) {
        let app = self.clone();
        // Queued rather than waited for: the caller can hold locks.
        let _ = self.run_on_main_thread(move || {
            let Some(shared) = shared_of(&app) else { return };
            // Commands go to this window's player, whichever changed.
            let has = shared.target_session().map(|s| s.menu_has()).unwrap_or_default();
            menu::sync(&app, has);
        });
    }
}

/// Active focus-priority state for a running FFmpeg scrub pass.
struct ScrubActive {
    grid: ScrubGrid,
    ffmpeg: PathBuf,
    accel: keyframes::Accel,
    made: Arc<Mutex<HashSet<i64>>>,
    focus_cancel: Mutex<Arc<keyframes::CancelToken>>,
    focus_in_flight: AtomicUsize,
}

/// State shared by every player window: the settings, history, library,
/// bookmarks and thumbnails, plus the engine and the windows.
struct Shared {
    /// For work that isn't any window's playback: thumbnails, metadata,
    /// audio devices, network discovery. Each window has its own player.
    engine: Arc<dyn Engine>,
    ui: Arc<dyn UiEvents>,
    history: Mutex<History>,
    settings: Mutex<Settings>,
    data_dir: PathBuf,
    /// The user's preferred languages, for the default subtitle language.
    languages: Vec<String>,
    /// Installed font families (loaded lazily on the main thread when Settings opens).
    fonts: OnceLock<Vec<String>>,
    library: Mutex<Library>,
    thumbs: Thumbnails,
    /// Parallel pure-Rust metadata scanner (decoupled from thumbnail frame grabs).
    meta_scanner: MetaScanner,
    /// Where cached thumbnails and artwork go.
    thumbs_dir: PathBuf,
    /// Where raw cover images extracted from tags/attachments are cached.
    embedded_art_dir: PathBuf,
    /// Temporary scratch directory for libVLC thumbnail fallback (cleaned on startup).
    scrub_dir: PathBuf,
    /// Bounds concurrent scrub pass workers across rapid track/video changes
    /// and across windows.
    scrub_passes_active: Arc<(Mutex<usize>, Condvar)>,
    meta: Mutex<MetaCache>,
    bookmarks: Mutex<Bookmarks>,
    /// The videos with settings of their own.
    kept_store: kept::Store,
    /// The playlists the user saved.
    playlists: Mutex<Playlists>,
    /// Saved network servers.
    servers: Mutex<Servers>,
    /// Favourite radio stations.
    radio: Mutex<Favorites>,
    /// The last library scan, reused for a little while.
    library_scan: Mutex<Option<LibraryScan>>,
    /// Folders just taken out of the library, which can still be put back.
    removed_folders: Mutex<Vec<RemovedFolder>>,
    /// Wakes the thread that writes the history (see [`Shared::save_history`]).
    history_saves: mpsc::Sender<()>,
    /// Held while writing the history, so writes land in order.
    history_write: Mutex<()>,
    /// Held while applying a settings change, so changes apply in order, and
    /// while a new player is set up, so it can't miss one.
    settings_change: Mutex<()>,
    /// The volume the user last set, in percent; negative until they set one.
    /// New players start at it, like VLC's saved volume.
    volume: AtomicI32,
    /// Set while the volume has changed since it was last written.
    volume_save_queued: AtomicBool,
    /// Set while a thread is waiting to write the volume.
    volume_write_scheduled: AtomicBool,
    /// Whether a libVLC startup option (`--auhal-volume`,
    /// `--directx-volume`…) sets the volume, so a player's 0 is meant, not
    /// the 0 libVLC reports with no output device or PulseAudio stream.
    startup_volume: bool,
    /// Set once an update restart has begun: the installer ends the app
    /// without the usual exit, so the volume is written then and later
    /// changes aren't, rather than being cut off partway.
    volume_frozen: AtomicBool,
    /// Held while a change is recorded and while freezing, so no change
    /// lands between the freeze and the write that follows it.
    volume_publish: Mutex<()>,
    /// Held while writing the volume, so writes don't overlap and quitting
    /// waits for one under way.
    volume_write: Mutex<()>,
    /// The player windows and their sessions.
    registry: Mutex<Registry>,
    /// Held while choosing which window an opened video plays in, so two
    /// opens arriving together can't both pick the same idle window.
    routing: Mutex<()>,
    /// The windows showing the network view. Discovery is shared, so it
    /// stops only once none is.
    network_users: Mutex<HashSet<String>>,
    /// Files other copies of ReVLC handed over, waiting to be opened in turn.
    hand_overs: Mutex<Option<mpsc::Sender<HandOver>>>,
    /// VLC-style Lua extensions, acting on the window menu actions go to.
    extensions: extension_host::Extensions,
    /// What extensions' links were played as.
    links: links::Links,
}

/// Whether a libVLC option sets an audio output's volume, like
/// `--auhal-volume=64` or `--directx-volume 0.5`.
fn sets_volume(arg: &str) -> bool {
    arg.starts_with("--") && arg[2..].split('=').next().is_some_and(|name| name.ends_with("-volume"))
}

/// The volume as saved between launches.
#[derive(Serialize, Deserialize)]
struct SavedVolume {
    volume: i32,
}

fn volume_file(data_dir: &Path) -> PathBuf {
    data_dir.join("volume.json")
}

/// The saved volume, or -1 if there is none (or it can't be read).
fn load_volume(data_dir: &Path) -> i32 {
    match store::read_json::<SavedVolume>(&volume_file(data_dir)) {
        Ok(Some(saved)) => saved.volume.clamp(0, 200),
        _ => -1,
    }
}

/// The open player windows, and the session each one plays with.
#[derive(Default)]
struct Registry {
    windows: Roster,
    sessions: HashMap<String, Arc<Session>>,
}

/// One player window's state: its own player and queue. Everything
/// app-wide is reached through [`Shared`] (a `Session` derefs to it).
struct Session {
    shared: Arc<Shared>,
    /// The window's label, which events for it are addressed to.
    label: String,
    /// This window's player.
    engine: Arc<dyn Engine>,
    /// What an extension had follow the last in the queue.
    lined_up: Mutex<Option<String>>,
    /// What didn't play, while the player stays on it: to say why, or for
    /// another of an extension's links to be picked.
    failed_link: Mutex<Option<FailedLink>>,
    saved_place: Mutex<Option<(String, i64)>>,
    /// When what's open was last played before that, in case it doesn't play.
    played_before: Mutex<Option<(String, u64)>>,
    /// What's open, if that's the stream of a download, and the file it ends
    /// up in: that goes into the history, as the stream's address soon is
    /// nobody's.
    downloading: Mutex<Option<(String, String)>>,
    /// Bumped when another link is picked and when anything else is played or
    /// stopped: a link still being checked then no longer takes over.
    link_pick: AtomicU64,
    /// The pick being checked, or 0.
    link_trying: AtomicU64,
    /// The volume set for this window, else the saved one, else the
    /// player's own (100 unless a startup option says otherwise). It's what's shown, and what each new audio output is set to:
    /// libVLC has none while stopped, a new output starts at the volume
    /// last set in any window, and PulseAudio reports 0 until it has a
    /// stream.
    chosen_volume: AtomicI32,
    /// Held while setting the volume, so the user's change and setting a
    /// new output to `chosen_volume` can't interleave.
    volume_lock: Mutex<()>,
    playlist: Mutex<Playlist>,
    /// Monotonic revision bumped under `playlist` on every full or delta emit.
    playlist_rev: AtomicU64,
    /// Playback is being stopped, which can take libVLC seconds with a
    /// network stream. The UI is told it has stopped already.
    stopping: AtomicBool,
    /// Set once the video view exists; opens before that are queued so
    /// libVLC never falls back to its own window.
    ready: AtomicBool,
    pending: Mutex<Pending>,
    /// Set once the window is closing: nothing more may start playing in it.
    closing: AtomicBool,
    /// Set while an open routed here hasn't started playing yet, so another
    /// open doesn't take this window for an idle one meanwhile.
    claimed: AtomicBool,
    /// Lock-free flag tracking whether playback is active (opening, buffering,
    /// playing, or paused) so window focus/resize handlers never lock mutexes
    /// or call into libVLC on the OS UI thread.
    active_playback: AtomicBool,
    /// What the menu bar was last told: whether something is playing or
    /// paused, whether the player says why it didn't play, and whether
    /// anything is queued.
    menu_playing: AtomicBool,
    menu_failed: AtomicBool,
    menu_queued: AtomicBool,
    /// What to do once the current item starts playing.
    resume: Mutex<Option<PendingSeek>>,
    /// Where it was sent, while it may still be on its way there.
    sent: Mutex<Option<Sent>>,
    /// The media that has said what time it's at, or was sent somewhere by the
    /// user. Until then its time is 0, wherever it is to start.
    timed: AtomicU64,
    /// The address last looked for in the podcast feeds, and its title there.
    episode: Mutex<Option<(String, Option<String>)>>,
    /// Serializes `scrub_prepare` and `scrub_cancel` so two concurrent calls can
    /// never share a run ID or cancel token.
    scrub_lock: Mutex<()>,
    /// Bounded in-memory LRU cache of decoded preview JPEGs served via `scrub://`.
    scrub_cache: Arc<preview::cache::ScrubCache>,
    /// Priority queue for the active warm-session preview run (hover before sweep).
    scrub_priority: Mutex<Option<Arc<preview::PriorityQueue>>>,
    /// Bumped whenever previews are asked for again, which ends the previous run.
    scrub_run: AtomicU64,
    /// Cancellation token for the active scrub run (immediately kills child processes).
    scrub_cancel_token: Mutex<Arc<keyframes::CancelToken>>,
    /// Active FFmpeg scrub run metadata so `scrub_focus` can prioritize hovered slots.
    scrub_active: Mutex<Option<Arc<ScrubActive>>>,
    /// The current run's preview frames still to make, which the pointer
    /// reorders. Each run has its own queue, so a worker from an ended run
    /// can never take (and make, from the wrong video) a later run's work.
    scrub_jobs: Mutex<Arc<Mutex<VecDeque<ScrubJob>>>>,
    /// A–B loop points in ms.
    ab_loop: Mutex<(Option<i64>, Option<i64>)>,
    sleep: Mutex<SleepTimer>,
    /// Held while changing what plays, so a finished item can't advance
    /// the queue while the user is picking another.
    transition: Mutex<()>,
    /// What the window was last told, for while libVLC closes a video.
    last_state: Mutex<Option<PlayerState>>,
    /// What the user asked for meanwhile, in order (see [`Session::once_open`]);
    /// first `None` while that one is being done.
    once_open: Mutex<VecDeque<Option<OnceOpen>>>,
    /// Bumped by each settings change that reopens the video; only the last
    /// one of a burst does it.
    reloads: AtomicU64,
    /// Subtitle files added to what's playing, to add again when a settings
    /// change reopens it.
    subtitles: Mutex<Vec<String>>,
    /// The tracks last picked for what's opening, to pick again once it lists them.
    track_restore: Mutex<Option<TrackRestore>>,
    /// Automatic subtitle synchronization state and cancellation for this window.
    subsync: SubSyncState,
    /// What the UI is told before it's listening, handed over with its
    /// first snapshot. `None` once it has been.
    early: Mutex<Option<Early>>,
    /// The recording of what's playing, if any.
    recorder: record::Recorder,
    /// Playback quality measurements, for analytics.
    quality: Mutex<quality::Quality>,
    /// Equaliser, stereo mode, video effects and zoom; they stay on from
    /// one item to the next.
    effects: Mutex<Effects>,
    /// Where the picture is: zoom, pan and crop.
    picture: picture::SessionPicture,
    /// What else this window's player is set to, and which of it is only
    /// for the video that's open.
    kept: Mutex<kept::Now>,
    /// `--fullscreen`: video goes fullscreen when it starts (first window only).
    start_fullscreen: bool,
    /// `--play-and-exit`: quit when the queue has played to its end (first window only).
    play_and_exit: bool,
}

/// Per-window automatic subtitle sync state, run generation, and cancellation.
struct SubSyncState {
    /// Held while a run starts, ends or has its delay set, so that none of
    /// those gets in between another.
    turn: Mutex<()>,
    run: AtomicU64,
    cancel: Mutex<Arc<keyframes::CancelToken>>,
    status: Mutex<subsync::SubSyncStatus>,
    /// True once the user manually changes subtitle delay for the current track.
    manual_override: AtomicBool,
    /// `(generation, source_key)` pairs already auto-synced so duplicate engine
    /// events don't re-run analysis for the same subtitle track.
    auto_tried: Mutex<HashSet<(u64, String)>>,
    /// Most recently added local subtitle file on the current media generation.
    last_added: Mutex<Option<(u64, PathBuf)>>,
    /// The delay syncing set, for the subtitles it was measured on.
    shift: Mutex<Option<SyncShift>>,
}

/// A delay set by syncing, and the one to go back to for other subtitles.
struct SyncShift {
    generation: u64,
    track: i32,
    to: i64,
    from: i64,
}

/// How far the user can fine-tune a synced delay with it still counting as
/// that one: further is a delay of their own.
const FINE_TUNED_MS: i64 = 2_000;

impl Default for SubSyncState {
    fn default() -> Self {
        Self {
            turn: Mutex::new(()),
            run: AtomicU64::new(0),
            cancel: Mutex::new(keyframes::CancelToken::new()),
            status: Mutex::new(subsync::SubSyncStatus::Idle),
            manual_override: AtomicBool::new(false),
            auto_tried: Mutex::new(HashSet::new()),
            last_added: Mutex::new(None),
            shift: Mutex::new(None),
        }
    }
}

/// The queue was cleared: which time, to undo it, and how much that took out.
#[derive(Serialize)]
struct Cleared {
    id: u64,
    removed: usize,
}

/// See [`Session::failed_link`].
struct FailedLink {
    uri: String,
    /// Where it was, or was to start (ms), for what takes its place.
    at: Option<i64>,
    /// Nothing until it's known, or when it isn't a link's server's fault.
    why: Option<String>,
    /// An extension's link, which may have others to the same thing.
    link: bool,
    /// Some of it played.
    played: bool,
    /// The file isn't where it was.
    missing: bool,
}

impl std::ops::Deref for Session {
    type Target = Shared;
    fn deref(&self) -> &Shared {
        &self.shared
    }
}

struct LibraryScan {
    folders: Vec<String>,
    at: Instant,
    found: library::Scan,
    images: meta::Images,
    /// What `found` was made from, so adding or removing a folder doesn't
    /// mean going through the others again.
    files: library::FolderFiles,
}

struct RemovedFolder {
    folder: String,
    /// Its place in the list.
    at: usize,
    /// What was in it, if that was known.
    files: Option<Vec<(PathBuf, u64)>>,
    when: Instant,
}

/// How long what's known of a removed folder's files is kept. The UI offers
/// to put it back for a few seconds, longer while the pointer is on that.
const REMOVED_FOLDER_KEPT: Duration = Duration::from_secs(60);

/// How long a library scan is reused. Refreshes come every couple of
/// seconds while thumbnails are made; new files show up after this.
const LIBRARY_SCAN_TTL: Duration = Duration::from_secs(30);
/// The last library listing, kept in the cache folder so Home's first frame
/// shows the library instead of filling it in when the scan lands.
const LIBRARY_LIST_CACHE: &str = "library-list.json";
/// Larger listings aren't put in the boot data; Home fills them in after the scan.
const BOOT_LIBRARY_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// Files macOS hands over before `setup` has made the player: on a cold
/// launch from Finder, the open event can come first. `setup` plays them.
/// Only touched on the main thread.
static EARLY_OPENS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// What other copies of ReVLC hand over before `setup` has made the first
/// window (WebView2 handles messages while it starts), in the order they
/// came; `None` once `setup` has passed them on. Callbacks may run on
/// another thread (D-Bus on Linux), so checking and adding happen under
/// the lock that `setup` empties it under.
#[cfg(any(windows, target_os = "linux"))]
static EARLY_HAND_OVERS: Mutex<Option<Vec<HandOver>>> = Mutex::new(Some(Vec::new()));

/// What was opened before the UI was ready, to play once it is.
#[derive(Default)]
struct Pending {
    items: Vec<Item>,
    subtitles: Vec<String>,
}

#[derive(Default)]
struct SleepTimer {
    /// When to pause, in Unix ms.
    at: Option<u64>,
    /// Stop once the current item ends instead of playing the next.
    after_item: bool,
    /// Bumped on every change so an old timer thread knows to give up.
    generation: u64,
}

fn unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Inputs that are live devices rather than media.
fn is_capture(uri: &str) -> bool {
    ["avcapture://", "avaudiocapture://", "screen://", "dshow://", "v4l2://", "pulse://", "alsa://"].iter().any(|s| uri.starts_with(s))
}

/// How long after media starts playing its remembered tracks are held:
/// libVLC picks tracks of its own as their streams appear.
const TRACK_RESTORE_HOLD: Duration = Duration::from_secs(3);

/// The tracks remembered for the media being opened, to pick again.
struct TrackRestore {
    /// The media they're for.
    generation: u64,
    audio: Option<TrackPick>,
    subtitle: Option<TrackPick>,
    /// Until when they're held, from when it starts playing.
    until: Option<Instant>,
}

/// What became of a subtitle file saved for a video.
#[derive(Clone, Copy, PartialEq)]
enum SavedSubtitle {
    Added,
    /// The player has it.
    Already,
    /// Another video is playing: it's loaded with its own next time.
    Remembered,
}

/// A video about to open, and the subtitle files found next to it
/// ([`Session::look_beside`]). Of no use for another video.
type Beside = Option<(String, Vec<(i64, PathBuf)>)>;

/// Where a local item is: its path, also if it was given as a file URI.
fn item_path(item: &Item) -> String {
    playlist_file::file_uri_path(&item.uri).unwrap_or_else(|| item.uri.clone())
}

/// Reads the start and end of a file, for the system to keep in its cache.
fn read_ends(path: &Path) {
    use std::io::{Read, Seek, SeekFrom};
    const START: u64 = 4 * 1024 * 1024;
    const END: u64 = 1024 * 1024;
    if !path.is_file() {
        return;
    }
    let Ok(mut file) = std::fs::File::open(path) else { return };
    let len = file.metadata().map_or(0, |m| m.len());
    let _ = std::io::copy(&mut (&mut file).take(START), &mut std::io::sink());
    if file.seek(SeekFrom::Start(len.saturating_sub(END).max(START))).is_ok() {
        let _ = std::io::copy(&mut file, &mut std::io::sink());
    }
}

/// Whether to remember `uri` in the history: not devices, and not URLs
/// with a password in them (history is a plain file). An item says it for
/// itself: [`Item::in_history`].
fn in_history(uri: &str) -> bool {
    let has_password = uri.split_once("://").is_some_and(|(_, rest)| {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        authority.rsplit_once('@').is_some_and(|(userinfo, _)| userinfo.contains(':'))
    });
    !is_capture(uri) && !has_password
}

/// Whether `uri` names a video or audio file, here or on the web. Not an HLS
/// or DASH playlist: libVLC takes four times as long to start those part-way
/// as to seek in them.
fn is_one_file(uri: &str) -> bool {
    let path = if uri.contains("://") { uri.split(['?', '#']).next().unwrap_or(uri) } else { uri };
    let path = Path::new(path);
    library::is_media(path)
}

/// Whether a libVLC option counts from where a video starts, so starting it
/// part-way would change what it does.
fn from_the_start(option: &str) -> bool {
    [":stop-time=", ":run-time=", ":input-repeat="].iter().any(|o| option.starts_with(o))
}

/// Where to go once it plays, optionally with a "Resuming from…" message,
/// unless it was opened there.
#[derive(Clone, Copy)]
struct PendingSeek {
    ms: i64,
    announce: bool,
    opened_there: bool,
    /// The user picked it, so that's its place already.
    asked: bool,
}

/// How long what's open may take to get where it was sent. A slow server can
/// take a while.
const SEEK_WITHIN: Duration = Duration::from_secs(10);

/// See [`Session::sent`].
#[derive(Clone, Copy)]
struct Sent {
    ms: i64,
    /// When to stop waiting: one that can't go there never does.
    until: Instant,
    /// By the user, rather than back to where it was left.
    asked: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SettingsInfo {
    settings: Settings,
    defaults: Settings,
    system_languages: Vec<String>,
    audio_devices: Vec<(String, String)>,
    fonts: Vec<String>,
}

/// Metadata jobs waiting to be scanned in parallel by pure-Rust parsers
/// (with `Engine::parse` fallback for exotic formats).
#[derive(Default)]
struct MetaScanner {
    queue: Mutex<VecDeque<String>>,
    wake: Condvar,
    /// Paths already attempted this session so unreadable files aren't retried forever.
    tried: Mutex<HashSet<String>>,
    /// Throttles `library://thumb` notifications so scanning hundreds of files in
    /// milliseconds never floods the webview with one event per file.
    last_emit: Mutex<Option<Instant>>,
    pending_emit: AtomicBool,
}

/// Separate deques for video frames and artwork so workers serving artwork
/// during playback never scan thousands of paused video-frame jobs.
#[derive(Default)]
struct ThumbQueues {
    art: VecDeque<ThumbJob>,
    frames: VecDeque<ThumbJob>,
}

impl ThumbQueues {
    fn is_empty(&self) -> bool {
        self.art.is_empty() && self.frames.is_empty()
    }

    fn push_back(&mut self, job: ThumbJob) {
        match job.kind {
            JobKind::Art(_) => self.art.push_back(job),
            JobKind::Frame(_) => self.frames.push_back(job),
        }
    }

    fn push_front(&mut self, job: ThumbJob) {
        match job.kind {
            JobKind::Art(_) => self.art.push_front(job),
            JobKind::Frame(_) => self.frames.push_front(job),
        }
    }

    fn iter(&self) -> impl Iterator<Item = &ThumbJob> {
        self.frames.iter().chain(self.art.iter())
    }

    fn retain(&mut self, mut f: impl FnMut(&ThumbJob) -> bool) {
        self.frames.retain(&mut f);
        self.art.retain(f);
    }
}

/// Thumbnails and artwork waiting to be made, handled by a small pool of
/// low-priority background workers (paused while video plays).
#[derive(Default)]
struct Thumbnails {
    queue: Mutex<ThumbQueues>,
    wake: Condvar,
    /// Jobs already attempted this session, so failures aren't retried forever.
    tried: Mutex<HashSet<String>>,
    /// Output paths currently being rendered by a worker, so two workers never
    /// race on the same destination file.
    in_flight: Mutex<HashSet<PathBuf>>,
    /// Throttles `library://thumb` notifications for newly created library thumbnails.
    last_emit: Mutex<Option<Instant>>,
    pending_emit: AtomicBool,
    /// Serializes fallback libVLC `vmem` thumbnail calls for exotic formats so
    /// parallel workers never spin up multiple heavy software decoders at once.
    fallback_lock: Mutex<()>,
    /// Jobs (by output path) the native extractor couldn't read, waiting for libVLC.
    /// They go back in the queue, and only one worker at a time takes them
    /// (`fallback_busy`), so the others keep making the quick ones instead of
    /// queueing behind the slow software decoder.
    needs_fallback: Mutex<HashSet<PathBuf>>,
    fallback_busy: AtomicBool,
}

struct ThumbJob {
    uri: String,
    /// The file to write.
    out: PathBuf,
    kind: JobKind,
    /// True when overwriting an existing thumbnail path in place (resume
    /// thumbnails or modified library files), so the UI busts only that URI.
    replaced: bool,
    /// True only for resume-point thumbnails queued during playback/stop, so
    /// the pending-resume cap never drops modified library video thumbnails.
    is_resume: bool,
}

enum JobKind {
    /// A video frame, this far into the media (0–1).
    Frame(f64),
    /// A resized copy of a poster or cover image.
    Art(PathBuf),
}

impl ThumbJob {
    fn key(&self) -> String {
        self.out.to_string_lossy().into_owned()
    }
}

impl Thumbnails {
    /// Takes the next job a worker can start, marking its output as in flight.
    fn pop_next(&self, queue: &mut ThumbQueues, playing: bool) -> Option<(ThumbJob, PathBuf)> {
        let mut in_flight = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        let needs_fallback = self.needs_fallback.lock().unwrap_or_else(|e| e.into_inner());
        let fallback_busy = self.fallback_busy.load(Ordering::Acquire);
        let eligible = |j: &ThumbJob| {
            !in_flight.contains(&j.out) && !(fallback_busy && needs_fallback.contains(&j.out))
        };
        let pick_from = |deque: &mut VecDeque<ThumbJob>| -> Option<ThumbJob> {
            let idx = deque.iter().position(eligible)?;
            deque.remove(idx)
        };
        // Only artwork while a video plays; otherwise video frames first.
        let frame = if playing { None } else { pick_from(&mut queue.frames) };
        let job = frame.or_else(|| pick_from(&mut queue.art))?;
        let out = job.out.clone();
        if needs_fallback.contains(&out) {
            self.fallback_busy.store(true, Ordering::Release);
        }
        in_flight.insert(out.clone());
        Some((job, out))
    }
}

#[derive(Clone, Serialize)]
struct LibraryList {
    folders: Vec<String>,
    /// The videos.
    items: Vec<LibraryItem>,
    music: Vec<Song>,
}

/// The app-wide state, in Tauri's managed state. libVLC may be missing, in
/// which case every command reports the error.
struct Players(Result<Arc<Shared>, String>);

const NO_ENGINE: &str = "The playback engine couldn't start";

/// What a command works with: the shared state, and the session of the
/// window that called it (none for Settings). Resolved from the calling
/// window's label, so a command acts on its own window's player.
struct Player {
    shared: Result<Arc<Shared>, String>,
    session: Option<Arc<Session>>,
}

impl Player {
    /// The calling window's session. Without an engine only [`snapshot`]
    /// says what went wrong with it, under "Technical details".
    fn core(&self) -> Result<&Arc<Session>, String> {
        match (&self.shared, &self.session) {
            (Err(_), _) => Err(NO_ENGINE.into()),
            (_, Some(session)) => Ok(session),
            (_, None) => Err("this window has no player".into()),
        }
    }

    /// The app-wide state, which every window (Settings too) can use.
    fn shared(&self) -> Result<&Arc<Shared>, String> {
        self.shared.as_ref().map_err(|_| NO_ENGINE.into())
    }
}

impl<'de, R: tauri::Runtime> tauri::ipc::CommandArg<'de, R> for Player {
    fn from_command(command: tauri::ipc::CommandItem<'de, R>) -> Result<Self, tauri::ipc::InvokeError> {
        let webview = command.message.webview();
        let shared = webview.try_state::<Players>().map(|p| p.0.clone()).unwrap_or_else(|| Err("ReVLC is still starting".into()));
        let session = shared.as_ref().ok().and_then(|s| s.session(webview.label()));
        Ok(Player { shared, session })
    }
}

type OnceOpen = Box<dyn FnOnce(&Session) + Send>;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PlayerState {
    state: State,
    time: i64,
    length: i64,
    seekable: bool,
    has_video: bool,
    /// A visualisation is showing, for something without video.
    visualising: bool,
    rate: f32,
    volume: i32,
    muted: bool,
    /// Input cache fill, 0–100; below 100 while loading or after a seek.
    buffering: f32,
    audio_delay: i64,
    subtitle_delay: i64,
    /// Index of the current title and chapter, or -1.
    title: i32,
    chapter: i32,
    loop_a: Option<i64>,
    loop_b: Option<i64>,
    /// When the sleep timer pauses playback, in Unix ms.
    sleep_at: Option<u64>,
    sleep_after_item: bool,
    /// What's open is an extension's link that didn't play: why, or nothing
    /// while that isn't known. Another can be picked.
    link_failed: Option<String>,
    /// Anything else that didn't play, with nothing to go on to.
    failure: Option<failure::View>,
    /// Another link is being checked, to take over.
    link_trying: bool,
}

#[derive(Clone, Serialize)]
struct Notice {
    kind: &'static str,
    text: String,
    /// What was "skipped", which `text` says why.
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
}

/// Notices from before the UI was listening (a damaged history, say).
#[derive(Clone, Default, Serialize)]
struct Early {
    notices: Vec<Notice>,
}

/// Which of the items added to the queue plays now.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Play {
    No,
    /// The first, which the user picked; the others follow it.
    First,
    /// The first too, but with shuffle on any of them, as in VLC.
    Any,
}

impl From<bool> for Play {
    fn from(play: bool) -> Self {
        if play { Self::Any } else { Self::No }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    state: Option<PlayerState>,
    tracks: Option<Tracks>,
    playlist: Option<Playlist>,
    playlist_rev: u64,
    chapters: Vec<Chapter>,
    titles: Vec<Title>,
    bookmarks: Vec<Bookmark>,
    effects: Effects,
    kept: Option<kept::View>,
    picture: Option<picture::Shown>,
    sub_sync: subsync::SubSyncStatus,
    /// `--fullscreen` was given.
    start_fullscreen: bool,
    engine: Result<String, String>,
    early: Early,
    #[serde(skip_serializing_if = "Option::is_none")]
    settings: Option<Settings>,
}

#[derive(Clone, Serialize)]
struct PlaylistSnapshot {
    rev: u64,
    #[serde(flatten)]
    playlist: Playlist,
}

#[derive(Clone, Serialize)]
#[serde(tag = "op", rename_all = "camelCase")]
enum PlaylistDelta {
    Current { base: u64, rev: u64, current: Option<usize> },
    Title { base: u64, rev: u64, index: usize, title: String },
    Flags { base: u64, rev: u64, repeat: Repeat, shuffle: bool },
    Remove { base: u64, rev: u64, index: usize, current: Option<usize> },
    Move { base: u64, rev: u64, from: usize, to: usize, current: Option<usize> },
}

impl Session {
    /// Sends an event to this window only.
    fn emit<T: Serialize>(&self, event: &str, payload: T) {
        if let Ok(value) = serde_json::to_value(payload) {
            self.ui.emit_to_json(&self.label, event, value);
        }
    }

    /// Whether something is playing, paused or loading in this window, or
    /// is about to: an open routed here that hasn't started yet counts.
    fn is_busy(&self) -> bool {
        self.has_open()
            || self.claimed.load(Ordering::Acquire)
            || !self.pending.lock().unwrap_or_else(|e| e.into_inner()).items.is_empty()
    }

    /// Whether something is playing, paused or loading, so subtitles have
    /// something to go into. What was stopped or has ended is still the
    /// current item, but takes none.
    fn has_open(&self) -> bool {
        let state = self.engine.state();
        matches!(state, State::Playing | State::Paused | State::Opening | State::Buffering)
            // Just opened: libVLC reports Opening only once its input starts.
            || (state == State::Idle && self.playlist().current.is_some())
    }

    /// This window has left the network view.
    fn leave_network(&self) {
        self.stop_network_for(&self.label);
    }

    /// Whether this window is closing, so nothing more may start in it.
    fn is_closing(&self) -> bool {
        self.closing.load(Ordering::Acquire)
    }

    /// Marks the window as closing and records where it got to. Safe on the
    /// main thread (it doesn't wait for the transition lock or for libVLC),
    /// so it can run before the app quits when this was the last window.
    fn begin_close(&self, why: &'static str) {
        self.closing.store(true, Ordering::Release);
        self.active_playback.store(false, Ordering::Release);
        #[cfg(any(target_os = "macos", windows))]
        if self.label == roster::MAIN {
            signal_direct_first_frame();
        }
        self.save_progress(false);
        self.quality().close(why);
        now_playing::closed(&self.label);
    }

    /// Ends the window's player: stops it, its previews and its sleep timer,
    /// and its event thread. Waits for libVLC, so not on the main thread.
    fn shutdown(self: &Arc<Self>) {
        self.closing.store(true, Ordering::Release);
        self.active_playback.store(false, Ordering::Release);
        self.set_sleep_timer(None, false);
        let _transition = self.transition();
        self.scrub_cancel();
        self.subsync_reset(true);
        self.engine.shutdown();
    }

    fn playlist(&self) -> MutexGuard<'_, Playlist> {
        self.playlist.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn transition(&self) -> MutexGuard<'_, ()> {
        self.transition.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Reopens the current item at the same position, so settings that
    /// only apply when a video starts take effect now. Changes often come
    /// in bursts (dragging a slider), so it waits and only the last runs.
    fn reload(&self) {
        let reload = self.reloads.fetch_add(1, Ordering::AcqRel) + 1;
        thread::sleep(Duration::from_millis(300));
        if self.reloads.load(Ordering::Acquire) != reload {
            return;
        }
        let beside = self.current_item().and_then(|item| self.look_beside(&item));
        let (state, generation) = {
            let _transition = self.transition();
            if self.is_closing() {
                return;
            }
            let Some(item) = self.current_item() else { return };
            let state = self.engine.state();
            if !matches!(state, State::Playing | State::Paused) {
                return;
            }
            *self.resume.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(PendingSeek { ms: self.time_or_target(), announce: false, opened_there: false, asked: false });
            let subtitles_on = self.engine.subtitle_track() >= 0;
            self.quality().close("settings_changed");
            advanced::opened(&self.label);
            self.kept_reopened();
            let subtitles = self.subtitles().clone();
            let shown = if item.in_history() { self.shown_file(&self.in_history_as(&item.uri)) } else { subtitles.last().filter(|_| subtitles_on).cloned() };
            let _ = self.open_with_subtitles(&item, self.user_options(&item), &subtitles, shown.as_deref(), beside);
            (state, self.engine.generation())
        };
        if state == State::Paused {
            // Let it show a frame at the old position, then pause again,
            // unless something else has been opened since.
            thread::sleep(Duration::from_millis(400));
            let _transition = self.transition();
            if self.engine.generation() == generation {
                self.engine.set_pause(true);
            }
        }
    }

    fn subtitles(&self) -> MutexGuard<'_, Vec<String>> {
        self.subtitles.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Adds a subtitle file or URL to what's playing and selects it.
    fn add_subtitle(&self, uri: String) -> Res {
        // So it can't land on an item that's being replaced.
        let _transition = self.transition();
        self.add_subtitle_locked(uri)
    }

    /// Adds a subtitle file saved for `video`, `new` if it wasn't there
    /// before. If something else has started meanwhile, it's only remembered
    /// for the next time `video` is opened.
    fn add_saved_subtitle(&self, video: &str, file: &Path, new: bool) -> Result<SavedSubtitle, String> {
        // Held throughout, so it's still the same video when it's added.
        let _transition = self.transition();
        let uri = file_uri(&file.to_string_lossy());
        if self.current_uri().as_deref() != Some(video) {
            if in_history(video) {
                self.history().add_subtitle_file(video, &uri);
                self.save_history();
            }
            return Ok(SavedSubtitle::Remembered);
        }
        // Adding it again would list it twice. The player says what it has:
        // a file on disk may be from another window, or put there since.
        let has = |uri: &String| playlist_file::file_uri_path(uri).is_some_and(|f| beside::same(Path::new(&f), file));
        if !new && self.engine.subtitle_files().iter().any(has) {
            return Ok(SavedSubtitle::Already);
        }
        self.add_subtitle_locked(uri)?;
        Ok(SavedSubtitle::Added)
    }

    /// Only with the transition lock held.
    fn add_subtitle_locked(&self, uri: String) -> Res {
        self.engine.add_subtitle(&uri, true)?;
        if let Some(r) = self.track_restore().as_mut() {
            r.subtitle = None;
        }
        if let Some(media) = self.current_in_history() {
            self.history().add_subtitle_file(&media, &uri);
            self.save_history();
        }
        let local_path = playlist_file::file_uri_path(&uri).map(PathBuf::from).or_else(|| {
            (!uri.contains("://")).then(|| PathBuf::from(&uri))
        });
        let mut subtitles = self.subtitles();
        subtitles.retain(|s| *s != uri);
        subtitles.push(uri);
        drop(subtitles);

        self.subsync_reset(false);
        self.subsync_take_back();
        self.subsync.manual_override.store(false, Ordering::Release);
        if let Some(path) = local_path {
            let generation = self.engine.generation();
            *self.subsync.last_added.lock().unwrap_or_else(|e| e.into_inner()) = Some((generation, path.clone()));
            if self.settings().sub_auto_sync {
                self.start_subsync(true, Some(subsync::SubtitleSource::External(path)));
            }
        }
        Ok(())
    }

    fn subsync_status(&self) -> subsync::SubSyncStatus {
        self.subsync.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_subsync_status(&self, next: subsync::SubSyncStatus) {
        let changed = {
            let mut cur = self.subsync.status.lock().unwrap_or_else(|e| e.into_inner());
            if *cur == next {
                false
            } else {
                *cur = next.clone();
                true
            }
        };
        if changed {
            self.emit("player://subsync", next);
        }
    }

    fn subsync_turn(&self) -> MutexGuard<'_, ()> {
        self.subsync.turn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Cancels any active subtitle sync run and optionally resets manual-override
    /// and per-media tracking (on video/track changes).
    fn subsync_reset(&self, clear_media: bool) {
        let _turn = self.subsync_turn();
        self.subsync.run.fetch_add(1, Ordering::AcqRel);
        let prev = std::mem::replace(
            &mut *self.subsync.cancel.lock().unwrap_or_else(|e| e.into_inner()),
            keyframes::CancelToken::new(),
        );
        prev.cancel();
        if clear_media {
            self.subsync.manual_override.store(false, Ordering::Release);
            self.subsync.auto_tried.lock().unwrap_or_else(|e| e.into_inner()).clear();
            *self.subsync.last_added.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *self.subsync.shift.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        self.set_subsync_status(subsync::SubSyncStatus::Idle);
    }

    /// Other subtitles were picked: takes back the delay syncing set. The
    /// delay is the player's, not the track's, and what was right for the
    /// subtitles it was measured on would put these out of sync.
    fn subsync_take_back(&self) {
        let Some(shift) = self.subsync.shift.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
        if shift.generation != self.engine.generation() || (self.engine.subtitle_delay() - shift.to).abs() > FINE_TUNED_MS {
            return;
        }
        // So they're synced again if they're picked again.
        self.subsync.auto_tried.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.engine.set_subtitle_delay(shift.from);
        self.adjusted(|look| look.subtitle_delay = shift.from);
        self.emit_state();
    }

    /// Notes that syncing changed the delay, for [`Session::subsync_take_back`].
    fn subsync_shifted(&self, generation: u64, from: i64, to: i64) {
        let track = self.engine.tracks().subtitle_current;
        let mut shift = self.subsync.shift.lock().unwrap_or_else(|e| e.into_inner());
        // Synced again: what was there before the first time still counts.
        let from = shift.as_ref().filter(|s| s.generation == generation).map_or(from, |s| s.from);
        *shift = Some(SyncShift { generation, track, to, from });
    }

    /// Another sound track was picked: what's being heard is the one before.
    fn subsync_audio_changed(&self) {
        let subsync::SubSyncStatus::Syncing { auto } = self.subsync_status() else { return };
        self.subsync_reset(false);
        self.subsync.auto_tried.lock().unwrap_or_else(|e| e.into_inner()).clear();
        if auto { self.maybe_auto_sync_current() } else { self.start_subsync(false, None) }
    }

    /// Cancels an in-flight automatic sync when the user disables auto-sync in Settings.
    fn subsync_cancel_auto(&self) {
        let syncing_auto = matches!(self.subsync_status(), subsync::SubSyncStatus::Syncing { auto: true });
        if syncing_auto {
            self.subsync_reset(false);
        }
    }

    /// Notes that the user manually changed subtitle delay (slider, tap-to-sync, or shortcut).
    fn subsync_manual_delay_set(&self) {
        let _turn = self.subsync_turn();
        self.subsync.manual_override.store(true, Ordering::Release);
        let syncing = matches!(self.subsync_status(), subsync::SubSyncStatus::Syncing { .. });
        if syncing {
            self.subsync.run.fetch_add(1, Ordering::AcqRel);
            let prev = std::mem::replace(
                &mut *self.subsync.cancel.lock().unwrap_or_else(|e| e.into_inner()),
                keyframes::CancelToken::new(),
            );
            prev.cancel();
            self.set_subsync_status(subsync::SubSyncStatus::Idle);
        }
    }

    /// Resolves the active subtitle track to either an external file on disk or
    /// an embedded subtitle stream index in the container.
    fn resolve_active_subtitle(&self) -> Option<subsync::SubtitleSource> {
        let tracks = self.engine.tracks();
        if tracks.subtitle_current < 0 {
            return None;
        }
        let active_subs: Vec<&engine::Track> = tracks.subtitles.iter().filter(|t| t.id >= 0).collect();
        let selected_pos = active_subs.iter().position(|t| t.id == tracks.subtitle_current)?;

        let mut ext_files: Vec<PathBuf> = self
            .engine
            .subtitle_files()
            .into_iter()
            .filter_map(|u| playlist_file::file_uri_path(&u).map(PathBuf::from).or_else(|| (!u.contains("://")).then(|| PathBuf::from(u))))
            .filter(|p| p.is_file())
            .collect();
        // Include files tracked by Session::subtitles if libVLC hasn't listed them yet.
        for u in self.subtitles().iter() {
            if let Some(p) = playlist_file::file_uri_path(u).map(PathBuf::from)
                && p.is_file()
                && !ext_files.iter().any(|existing| beside::same(existing, &p))
            {
                ext_files.push(p);
            }
        }

        // 1. If only one active subtitle track and one external file, it must be that file.
        if active_subs.len() == 1 && ext_files.len() == 1 {
            return Some(subsync::SubtitleSource::External(ext_files[0].clone()));
        }

        // 2. Most recently added local subtitle file if the last track is selected.
        if selected_pos + 1 == active_subs.len()
            && let Some((generation, path)) = self.subsync.last_added.lock().unwrap_or_else(|e| e.into_inner()).clone()
            && generation == self.engine.generation()
            && path.is_file()
        {
            return Some(subsync::SubtitleSource::External(path));
        }

        // 3. libVLC lists embedded container subtitle tracks first, then external
        // slave files. Names don't say which: "en.srt" is in "Track 1 - [English]".
        let n_embedded = active_subs.len().saturating_sub(ext_files.len());
        if selected_pos >= n_embedded
            && let Some(ext) = ext_files.get(selected_pos - n_embedded)
        {
            return Some(subsync::SubtitleSource::External(ext.clone()));
        }

        Some(subsync::SubtitleSource::Embedded { stream_index: selected_pos })
    }

    /// Resolves the 0-based audio stream index matching the active audio track.
    fn active_audio_stream_index(&self) -> usize {
        let tracks = self.engine.tracks();
        tracks
            .audio
            .iter()
            .filter(|t| t.id >= 0)
            .position(|t| t.id == tracks.audio_current)
            .unwrap_or(0)
    }

    /// Triggers background automatic sync for an already-selected external
    /// subtitle track (e.g. auto-detected beside the video or chosen in menu).
    fn maybe_auto_sync_current(&self) {
        if !self.settings().sub_auto_sync || self.subsync.manual_override.load(Ordering::Acquire) {
            return;
        }
        // Respect a saved per-video delay from "Remember for this video".
        if self.kept_subtitle_delay() != 0 {
            return;
        }
        // Wait while remembered track restoration is still about to switch subtitle tracks.
        if self.track_restore().as_ref().is_some_and(|r| r.subtitle.is_some()) {
            return;
        }
        if let Some(src @ subsync::SubtitleSource::External(_)) = self.resolve_active_subtitle() {
            self.start_subsync(true, Some(src));
        }
    }

    /// Starts automatic or manual subtitle synchronization on a background thread.
    fn start_subsync(&self, auto: bool, explicit: Option<subsync::SubtitleSource>) {
        if self.is_closing() {
            return;
        }
        let Some(item) = self.current_item() else {
            if !auto {
                self.set_subsync_status(subsync::SubSyncStatus::Failed {
                    reason: "Nothing is playing".into(),
                    auto: false,
                });
            }
            return;
        };
        let uri = item_path(&item);
        let fail = |err: subsync::SyncError| {
            if !auto {
                self.set_subsync_status(subsync::SubSyncStatus::Failed { reason: err.user_message(), auto: false });
            }
        };
        // Not what unit tests have for a video, a few bytes.
        let heard = if uri.contains("://") { web::is_http(&uri) && item.stream.is_none() } else { Path::new(&uri).metadata().is_ok_and(|m| m.is_file() && m.len() >= 1024) };
        if !heard || is_capture(&item.uri) {
            return fail(subsync::SyncError::RemoteStream);
        }
        let shared = Arc::clone(&self.shared);
        let Some(subtitle) = explicit.or_else(|| self.resolve_active_subtitle()) else {
            if !auto {
                self.set_subsync_status(subsync::SubSyncStatus::Failed {
                    reason: "Turn subtitles on to sync them".into(),
                    auto: false,
                });
            }
            return;
        };

        let generation = self.engine.generation();
        let source_key = match &subtitle {
            subsync::SubtitleSource::External(p) => format!("ext:{}", p.to_string_lossy()),
            subsync::SubtitleSource::Embedded { stream_index } => format!("emb:{stream_index}"),
        };
        if auto {
            if self.subsync.manual_override.load(Ordering::Acquire) {
                return;
            }
            let mut tried = self.subsync.auto_tried.lock().unwrap_or_else(|e| e.into_inner());
            if !tried.insert((generation, source_key)) {
                return;
            }
        } else {
            self.subsync.manual_override.store(false, Ordering::Release);
        }

        let Some(session) = self.registry().sessions.get(&self.label).cloned() else {
            return;
        };

        let turn = self.subsync_turn();
        // Closing stops what's running only once.
        if self.is_closing() || self.engine.generation() != generation {
            return;
        }
        let run_id = self.subsync.run.fetch_add(1, Ordering::AcqRel) + 1;
        let cancel = keyframes::CancelToken::new();
        let prev_cancel = std::mem::replace(
            &mut *self.subsync.cancel.lock().unwrap_or_else(|e| e.into_inner()),
            Arc::clone(&cancel),
        );
        prev_cancel.cancel();

        self.set_subsync_status(subsync::SubSyncStatus::Syncing { auto });
        drop(turn);

        let playing = soundtrack::Playing {
            uri,
            options: item.options.iter().chain(&item.user_options).cloned().collect(),
            track: self.active_audio_stream_index(),
            now: {
                let session = Arc::clone(&session);
                Arc::new(move || (session.engine.length().max(0), session.engine.time().max(0)))
            },
        };
        let req = subsync::SyncRequest {
            playing,
            subtitle,
            encoding_hint: self.settings().sub_encoding.clone(),
            scratch: shared.scrub_dir.clone(),
            patience: Duration::from_secs(if auto { 600 } else { 120 }),
        };
        let player: soundtrack::MakePlayer = Arc::new(move || shared.engine.new_player(&convert::job_settings(&shared)).map_err(|e| e.message));

        let _ = thread::Builder::new().name("subsync".into()).spawn(move || {
            let result = subsync::synchronize(&req, player, &cancel);
            let over = || session.subsync.run.load(Ordering::Acquire) != run_id || session.engine.generation() != generation || session.is_closing();
            let mut turn = session.subsync_turn();
            if over() {
                return;
            }
            if auto && session.subsync.manual_override.load(Ordering::Acquire) {
                return;
            }
            match result {
                Ok(est) => {
                    let prev_delay = session.engine.subtitle_delay();
                    let audio_delay = session.engine.audio_delay();
                    let target_delay = (est.offset_ms + audio_delay).clamp(-subsync::MAX_OFFSET_MS, subsync::MAX_OFFSET_MS);
                    let delta = (target_delay - prev_delay).abs();
                    let threshold = if auto {
                        subsync::ALREADY_SYNCED_THRESHOLD_MS
                    } else {
                        subsync::MANUAL_NO_CHANGE_THRESHOLD_MS
                    };
                    let applied = delta >= threshold;
                    if applied {
                        session.subsync_shifted(generation, prev_delay, target_delay);
                        session.engine.set_subtitle_delay(target_delay);
                        session.adjusted(|look| look.subtitle_delay = target_delay);
                        if !matches!(session.engine.state(), State::Playing | State::Paused) {
                            session.kept_reopened();
                        }
                        // Takes locks of its own, so not during the turn.
                        drop(turn);
                        session.emit_state();
                        turn = session.subsync_turn();
                        if over() {
                            return;
                        }
                    }
                    session.set_subsync_status(subsync::SubSyncStatus::Synced {
                        offset_ms: target_delay,
                        previous_delay_ms: prev_delay,
                        applied,
                        confidence: est.confidence,
                        auto,
                    });
                }
                Err(subsync::SyncError::Cancelled) => session.set_subsync_status(subsync::SubSyncStatus::Idle),
                Err(err) => {
                    session.set_subsync_status(subsync::SubSyncStatus::Failed {
                        reason: err.user_message(),
                        auto,
                    });
                }
            }
            drop(turn);
        });
    }

    fn track_restore(&self) -> MutexGuard<'_, Option<TrackRestore>> {
        self.track_restore.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Remembers the user's pick of track `id` for what's playing.
    fn remember_track(&self, kind: TrackKind, id: i32) {
        if let Some(r) = self.track_restore().as_mut() {
            match kind {
                TrackKind::Audio => r.audio = None,
                TrackKind::Subtitle => r.subtitle = None,
            }
        }
        let Some(uri) = self.current_in_history() else { return };
        let pick = if id < 0 {
            TrackPick::Off
        } else {
            let tracks = self.engine.tracks();
            let list = match kind {
                TrackKind::Audio => tracks.audio,
                TrackKind::Subtitle => tracks.subtitles,
            };
            let Some(track) = list.into_iter().find(|t| t.id == id) else { return };
            TrackPick::Track { id, name: track.name }
        };
        self.history().set_track(&uri, kind, pick);
        self.save_history();
    }

    /// Whether libVLC looks for the subtitle files next to `item`, and how
    /// loosely it matches their names.
    fn detection(&self, item: &Item, user_options: &[String]) -> (bool, i64) {
        let set = {
            let settings = self.settings();
            (settings.sub_autodetect, settings.sub_autodetect_fuzzy)
        };
        beside::detection(set, item.options.iter().chain(user_options))
    }

    /// Whether this subtitle file is loaded with `item` without being asked for.
    fn loads_with(&self, item: &Item, file: &Path) -> bool {
        let (autodetect, fuzzy) = self.detection(item, &self.user_options(item));
        autodetect && beside::autodetects(Path::new(&item_path(item)), file, fuzzy)
    }

    /// The subtitle file remembered as the one `uri` shows, if it's a file.
    fn shown_file(&self, uri: &str) -> Option<String> {
        match self.history().tracks(uri).1 {
            Some(TrackPick::File(file)) => Some(file),
            _ => None,
        }
    }

    /// Before `item` is opened: finds the subtitle files next to it, if one
    /// there may have to be shown. Without the transition lock: a network
    /// folder can take its time.
    fn look_beside(&self, item: &Item) -> Beside {
        let video = PathBuf::from(item_path(item));
        let shown = Some(item).filter(|i| i.in_history()).and_then(|i| self.shown_file(&i.uri));
        let shown = shown.and_then(|f| playlist_file::file_uri_path(&f)).filter(|f| beside::autodetects(&video, Path::new(f), 1));
        shown.and_then(|_| beside::files(&video)).map(|files| (item.uri.clone(), files))
    }

    /// Opens `item` with these subtitle `files`, showing `shown`, and gets
    /// ready to pick its remembered tracks.
    fn open_with_subtitles(&self, item: &Item, mut user_options: Vec<String>, files: &[String], shown: Option<&str>, beside: Beside) -> Res {
        let video = PathBuf::from(item_path(item));
        let (autodetect, fuzzy) = self.detection(item, &user_options);
        let near = |uri: &str| {
            let file = playlist_file::file_uri_path(uri).filter(|_| autodetect).map(PathBuf::from);
            file.filter(|f| beside::autodetects(&video, f, fuzzy))
        };
        // An option of the video's own that says what to show has its way.
        const OWN: &[&str] = &[":sub-file=", ":sub-track=", ":sub-track-id=", ":sub-language="];
        let shown = shown.filter(|_| !user_options.iter().any(|o| OWN.iter().any(|name| o.starts_with(name))));
        // libVLC finds the ones near the video by itself, and picks what to
        // show: adding them too lists them twice.
        let mut add: Vec<(String, bool)> = files.iter().filter(|f| near(f).is_none()).map(|f| (f.clone(), shown == Some(f.as_str()))).collect();
        // Unless one of them is to be shown, and is still there.
        if let Some(shown) = shown.and_then(near)
            && let Some((_, mut found)) = beside.filter(|(uri, _)| *uri == item.uri)
            && let Some(level) = found.iter().find(|(_, f)| beside::same(f, &shown)).map(|(level, _)| *level)
        {
            found.retain(|(level, _)| *level >= fuzzy);
            if found.iter().all(|(l, f)| *l < level || beside::same(f, &shown)) {
                // libVLC's first choice, but for the preferred languages: an
                // empty list of them (not an empty option, which it ignores).
                user_options.push(":sub-language=,".into());
            } else {
                user_options.push(":no-sub-autodetect-file".into());
                add.splice(0..0, found.iter().map(|(_, f)| (file_uri(&f.to_string_lossy()), beside::same(f, &shown))));
            }
        }
        // libVLC goes there itself before it plays anything, rather than
        // starting from 0 and seeking once that has loaded.
        if let Some(PendingSeek { ms, opened_there, .. }) = &mut *self.resume.lock().unwrap_or_else(|e| e.into_inner()) {
            *opened_there = is_one_file(&item.uri) && !item.options.iter().chain(&user_options).any(|o| from_the_start(o));
            if *opened_there {
                // Paused from the start, libVLC says it's at 0 until it's sought.
                *opened_there = !user_options.iter().any(|o| o == ":start-paused");
                user_options.push(format!(":start-time={}.{:03}", *ms / 1000, *ms % 1000));
            }
        }
        self.engine.open(&item.uri, &item.options, item.trusted, &user_options)?;
        for (file, show) in &add {
            let _ = self.engine.add_subtitle(file, *show);
        }
        self.plan_track_restore(item);
        Ok(())
    }

    /// Gets ready to pick `item`'s remembered tracks once the media just
    /// opened lists them.
    fn plan_track_restore(&self, item: &Item) {
        if !item.in_history() {
            *self.track_restore() = None;
            return;
        }
        let known_as = self.in_history_as(&item.uri);
        let (audio, subtitle, _) = self.history().tracks(&known_as);
        // A file is picked as it's added.
        let subtitle = subtitle.filter(|p| !matches!(p, TrackPick::File(_)));
        *self.track_restore() = (audio.is_some() || subtitle.is_some()).then(|| TrackRestore {
            generation: self.engine.generation(),
            audio,
            subtitle,
            until: None,
        });
    }

    /// Picks the remembered tracks that what's playing lists now, if they
    /// aren't already. `playing`: it has started, which starts the hold.
    fn restore_tracks(&self, playing: bool) {
        let mut restore = self.track_restore();
        let Some(r) = restore.as_mut() else { return };
        if r.generation != self.engine.generation() || r.until.is_some_and(|t| Instant::now() > t) {
            *restore = None;
            return;
        }
        if playing && r.until.is_none() {
            r.until = Some(Instant::now() + TRACK_RESTORE_HOLD);
        }
        let tracks = self.engine.tracks();
        if let Some(id) = r.audio.as_ref().and_then(|p| p.find(&tracks.audio))
            && id != tracks.audio_current
        {
            self.engine.set_audio_track(id);
        }
        if let Some(id) = r.subtitle.as_ref().and_then(|p| p.find(&tracks.subtitles))
            && id != tracks.subtitle_current
        {
            self.engine.set_subtitle_track(id);
        }
    }

    fn quality(&self) -> MutexGuard<'_, quality::Quality> {
        self.quality.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Tells the quality measurements about a seek the user asked for.
    fn seeking(&self, target: i64, kind: &'static str) {
        self.sent_to(target.max(0));
        self.quality().seek_requested(&*self.engine, self.engine.time(), target, kind);
    }

    /// The user picked where what's open goes: that's its place from now on.
    /// Before it plays, it's sent there once it does, not to where it was left.
    fn sent_to(&self, ms: i64) {
        // Held for both, as by the event thread when it starts playing.
        let mut resume = self.resume.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pending) = resume.as_mut() {
            *pending = PendingSeek { ms, announce: false, opened_there: false, asked: true };
        }
        *self.sent.lock().unwrap_or_else(|e| e.into_inner()) = Some(Sent { ms, until: Instant::now() + SEEK_WITHIN, asked: true });
        self.timed.store(self.engine.generation(), Ordering::Release);
    }

    /// Where what's open is on its way to, and whether the user sent it there.
    fn target(&self) -> Option<(i64, bool)> {
        if let Some(pending) = self.pending_seek() {
            return Some((pending.ms, pending.asked));
        }
        let mut sent = self.sent.lock().unwrap_or_else(|e| e.into_inner());
        let time = self.engine.time();
        // At 0 it hasn't said where it is yet, however long that takes.
        *sent = sent.filter(|s| {
            let on_its_way = if s.asked { (time - s.ms).abs() } else { s.ms - time } > 3_000;
            let can_go = !s.asked || self.engine.seekable();
            on_its_way && (time <= 0 || can_go && Instant::now() < s.until)
        });
        sent.map(|s| (s.ms, s.asked))
    }

    /// Where it's on its way to, else where it is: what to skip from.
    fn time_or_target(&self) -> i64 {
        self.target().map_or_else(|| self.engine.time(), |(ms, _)| ms)
    }

    /// Queues a "continue watching" thumbnail at `time`.
    fn queue_resume_thumbnail(&self, uri: &str, time: i64) {
        let length = self.engine.length();
        if length > 0 && self.engine.has_video() {
            let out = self.history().thumb_path(uri);
            let kind = JobKind::Frame(time as f64 / length as f64);
            self.queue_thumbnails(
                // From the stream, while the file isn't all there.
                vec![ThumbJob { uri: self.current_uri().filter(|open| self.in_history_as(open) == uri).unwrap_or_else(|| uri.to_string()), out, kind, replaced: true, is_resume: true }],
                false,
            );
        }
    }

    fn current_item(&self) -> Option<Item> {
        let playlist = self.playlist();
        playlist.current.and_then(|i| playlist.items.get(i)).cloned()
    }

    fn current_uri(&self) -> Option<String> {
        self.current_item().map(|it| it.uri)
    }

    /// What the history has for the current item, if it's for it.
    fn current_in_history(&self) -> Option<String> {
        self.current_item().filter(Item::in_history).map(|it| self.in_history_as(&it.uri))
    }

    /// What's open, as the history and the bookmarks know it.
    fn known_uri(&self) -> Option<String> {
        self.current_uri().map(|uri| self.in_history_as(&uri))
    }

    /// What `uri`, if it's open, goes by in the history.
    fn in_history_as(&self, uri: &str) -> String {
        let downloading = self.downloading.lock().unwrap_or_else(|e| e.into_inner());
        downloading.as_ref().filter(|d| d.0 == uri).map_or(uri, |d| &d.1).to_string()
    }

    /// The names of the formats of what's open.
    fn formats(&self) -> Vec<String> {
        let tracks = self.engine.media_info().map(|i| i.tracks).unwrap_or_default();
        let mut names: Vec<String> = tracks.into_iter().filter(|t| t.kind == "video" || t.kind == "audio").filter_map(|t| t.codec_name).collect();
        names.dedup();
        names
    }

    /// The current item's title, for messages.
    fn current_title(&self) -> String {
        self.current_item().map_or_else(|| "this media".into(), |it| it.title)
    }

    /// Records the current position, and grabs a thumbnail if there's video.
    fn save_progress(&self, thumbnail: bool) {
        self.kept_save();
        let Some(uri) = self.current_in_history() else { return };
        let Some(time) = self.place_to_save() else { return };
        let open = match self.engine.state() {
            State::Playing | State::Paused | State::Opening | State::Buffering => true,
            // For a moment after it's opened.
            State::Idle => self.pending_seek().is_some(),
            _ => false,
        };
        if !open {
            return;
        }
        if thumbnail {
            self.queue_resume_thumbnail(&uri, time);
        }
        // Paused since: it may have been played on elsewhere, which is later.
        let place = Some((uri, time));
        if self.engine.state() == State::Paused && *self.saved_place() == place {
            return;
        }
        self.save_place(time);
    }

    /// Where what's open has got to, or was sent by the user. `None` before
    /// it's back where it was left, or says where it is: its place is as it was.
    fn place_to_save(&self) -> Option<i64> {
        if let Some((ms, asked)) = self.target() {
            return asked.then_some(ms);
        }
        let time = self.engine.time();
        (time > 0 || self.timed.load(Ordering::Acquire) == self.engine.generation()).then_some(time)
    }

    /// The address and time last written to the history.
    fn saved_place(&self) -> MutexGuard<'_, Option<(String, i64)>> {
        self.saved_place.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save_place(&self, time: i64) {
        let Some(uri) = self.current_in_history() else { return };
        self.history().update(&uri, time, self.engine.length());
        *self.saved_place() = Some((uri, time));
        self.save_history();
    }

    fn emit_chapters(&self) {
        self.emit("player://chapters", self.engine.chapters());
        self.emit("player://titles", self.engine.titles());
    }

    fn current_bookmarks(&self) -> Vec<Bookmark> {
        self.known_uri().map(|uri| self.bookmarks().list(&uri)).unwrap_or_default()
    }

    fn emit_bookmarks(&self) {
        self.emit("player://bookmarks", self.current_bookmarks());
    }

    fn ab_loop(&self) -> MutexGuard<'_, (Option<i64>, Option<i64>)> {
        self.ab_loop.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn sleep(&self) -> MutexGuard<'_, SleepTimer> {
        self.sleep.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Pauses after `minutes`, or stops after the current item, or (with
    /// neither) cancels the timer.
    fn set_sleep_timer(self: &Arc<Self>, minutes: Option<u32>, after_item: bool) {
        let generation = {
            let mut sleep = self.sleep();
            sleep.generation += 1;
            sleep.at = minutes.map(|m| unix_ms() + m as u64 * 60_000);
            sleep.after_item = after_item && minutes.is_none();
            sleep.generation
        };
        if let Some(m) = minutes {
            let core = self.clone();
            thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(m as u64 * 60);
                while Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(500));
                    if core.sleep().generation != generation {
                        return;
                    }
                }
                *core.sleep() = SleepTimer { generation: generation + 1, ..Default::default() };
                if matches!(core.engine.state(), State::Playing | State::Buffering | State::Opening) {
                    core.engine.set_pause(true);
                    core.notice("info", "Sleep timer: playback paused");
                }
                core.emit_state();
            });
        }
        self.emit_state();
    }

    /// Notes whether the output device chosen in Settings is still there.
    fn watch_output(&self) {
        let device = self.settings().audio_device.clone();
        if !device.is_empty() {
            self.engine.watch_output(&device);
        }
    }

    /// Sets a new audio output to this window's volume. False while there
    /// is no output yet.
    fn restore_volume(&self) -> bool {
        let _setting = self.volume_lock.lock().unwrap_or_else(|e| e.into_inner());
        let volume = self.engine.volume();
        if volume < 0 {
            return false;
        }
        let chosen = self.chosen_volume.load(Ordering::Relaxed);
        if volume != chosen {
            self.engine.set_volume(chosen);
        }
        true
    }

    fn state(&self) -> PlayerState {
        let e = &*self.engine;
        let (loop_a, loop_b) = *self.ab_loop();
        let (sleep_at, sleep_after_item) = {
            let sleep = self.sleep();
            (sleep.at, sleep.after_item)
        };
        let link_failed = self.failed_link().as_ref().filter(|f| f.link).map(|f| f.why.clone().unwrap_or_default());
        let failure = self.failure();
        let link_trying = self.link_trying.load(Ordering::Acquire) != 0;
        // Asking libVLC now would wait for it to close what was open.
        let held = e.hold();
        if held.is_none()
            && let Some(last) = self.last_state.lock().unwrap_or_else(|e| e.into_inner()).clone()
        {
            let volume = self.chosen_volume.load(Ordering::Relaxed);
            return PlayerState { volume, muted: e.muted(), loop_a, loop_b, sleep_at, sleep_after_item, link_failed, failure, link_trying, ..last };
        }
        PlayerState {
            state: if self.stopping.load(Ordering::Acquire) { State::Stopped } else { e.state() },
            time: e.time(),
            length: e.length(),
            seekable: e.seekable(),
            has_video: e.has_video(),
            visualising: e.visualising(),
            rate: e.rate(),
            volume: self.chosen_volume.load(Ordering::Relaxed),
            muted: e.muted(),
            buffering: e.buffering(),
            audio_delay: e.audio_delay(),
            subtitle_delay: e.subtitle_delay(),
            title: e.title(),
            chapter: e.chapter(),
            loop_a,
            loop_b,
            sleep_at,
            sleep_after_item,
            link_failed,
            failure,
            link_trying,
        }
    }

    /// What the player shows of a failure that isn't an extension's link's.
    fn failure(&self) -> Option<failure::View> {
        let mut view = {
            let failed = self.failed_link();
            let f = failed.as_ref().filter(|f| !f.link)?;
            failure::View {
                uri: f.uri.clone(),
                title: String::new(),
                kind: failure::kind(&f.uri),
                why: f.why.clone(),
                played: f.played,
                missing: f.missing,
                in_history: false,
            }
        };
        view.title = self.current_title();
        let known_as = self.in_history_as(&view.uri);
        view.in_history = self.history().entries().iter().any(|e| e.uri == known_as);
        Some(view)
    }

    /// Finds out why `case` didn't play, then says so: in the player if it
    /// `stays` on it, else in passing, as the queue has gone on.
    fn explain(self: &Arc<Self>, case: failure::Case, watch: Option<refused::Watch>, stays: bool) {
        let core = self.clone();
        tauri::async_runtime::spawn(async move {
            // A format ReVLC can't play is one however much of the file is there.
            let download = || core.extensions.download_trouble(&case.item.uri, core.links.of(&case.item.uri).map(|link| link.extension));
            let reason = match case.streams.filter(|used| !used).map_or_else(download, |_| None) {
                Some(why) => failure::Reason { text: why, missing: false },
                None => {
                    let refused = match watch {
                        Some(watch) => watch.reason().await,
                        None => None,
                    };
                    match refused {
                        Some(reason) => reason,
                        None => failure::reason(&case).await,
                    }
                }
            };
            messages::own(messages::Level::Error, &format!("{}: {}", case.item.title, reason.text));
            if !stays {
                return core.send_notice(Notice { kind: "skipped", text: reason.text, title: Some(case.item.title) });
            }
            if let Some(failed) = core.failed_link().as_mut().filter(|f| !f.link && f.uri == case.item.uri) {
                (failed.why, failed.missing) = (Some(reason.text), reason.missing);
            }
            core.emit_state();
        });
    }

    /// Plays the file at `path` in place of `from`, which didn't play as it
    /// isn't where it was: it has its place in the queue and the history,
    /// its bookmarks and its settings. What that file has already isn't lost.
    fn locate(&self, from: &str, path: String) -> Res {
        let _transition = self.transition();
        let Some(at) = self.failed_link().as_ref().filter(|f| f.uri == from).map(|f| f.at) else { return Ok(()) };
        let replaced = self.change_playlist(|p| {
            // The queue may have been changed meanwhile.
            let is_it = |i: &usize| p.items.get(*i).is_some_and(|item| item.uri == from);
            let index = p.current.filter(is_it).or_else(|| p.items.iter().position(|item| item.uri == from))?;
            let item = Item { user_options: p.items[index].user_options.clone(), ..Item::new(path.clone()) };
            p.replace(index, vec![item]);
            Some(index)
        });
        let Some(index) = replaced else { return Ok(()) };
        let played_since = self.history().moved(from, &path);
        self.save_history();
        let moved = self.bookmarks().moved(from, &path).and_then(|()| self.kept_store.moved(from, &path));
        if let Err(e) = moved {
            self.notice("error", e);
        }
        self.emit_playlist();
        self.play_index_from(index, None, at.filter(|_| !played_since))
    }

    fn failed_link(&self) -> MutexGuard<'_, Option<FailedLink>> {
        self.failed_link.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Does what the user asked of the video that's open. While libVLC closes
    /// one, on another thread once that's over: this is for commands, which
    /// run on the main thread, and that would freeze every window.
    fn once_open(self: &Arc<Self>, work: impl FnOnce(&Session) + Send + 'static) {
        let mut waiting = self.once_open.lock().unwrap_or_else(|e| e.into_inner());
        if waiting.is_empty()
            && let Some(_held) = self.engine.hold()
        {
            drop(waiting);
            return work(self);
        }
        waiting.push_back(Some(Box::new(work)));
        if waiting.len() > 1 {
            return;
        }
        let session = self.clone();
        thread::spawn(move || {
            // Whoever closes the video holds this until the next one is open.
            let _transition = session.transition();
            loop {
                // Its place is kept until it's done, so that what's asked for
                // meanwhile comes after it.
                let next = session.once_open.lock().unwrap_or_else(|e| e.into_inner()).front_mut().and_then(Option::take);
                let Some(work) = next else { return };
                work(&session);
                session.once_open.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
            }
        });
    }

    /// [`Session::once_open`] for what's about a place in the video that's
    /// open or its parts: nothing happens if that's what was being closed.
    fn once_open_here(self: &Arc<Self>, work: impl FnOnce(&Session) + Send + 'static) {
        // Goes up once it's closed.
        let generation = self.engine.generation();
        self.once_open(move |core| {
            if core.engine.generation() == generation {
                work(core);
            }
        });
    }

    fn tracks(&self) -> Tracks {
        self.engine.tracks()
    }

    fn emit_state(&self) {
        let state = self.state();
        *self.last_state.lock().unwrap_or_else(|e| e.into_inner()) = Some(state.clone());
        now_playing::changed(self, &state);
        // This runs many times a second; the menu bar only hears of a change.
        let playing = matches!(state.state, State::Opening | State::Buffering | State::Playing | State::Paused);
        let failed = state.failure.is_some() || state.link_failed.is_some();
        let changed = self.menu_playing.swap(playing, Ordering::AcqRel) != playing;
        if self.menu_failed.swap(failed, Ordering::AcqRel) != failed || changed {
            self.ui.menu_changed();
        }
        self.emit("player://state", state);
    }

    fn menu_queue(&self, queued: bool) {
        if self.menu_queued.swap(queued, Ordering::AcqRel) != queued {
            self.ui.menu_changed();
        }
    }

    #[cfg(target_os = "macos")]
    fn menu_has(&self) -> menu::Has {
        menu::Has {
            playing: self.menu_playing.load(Ordering::Acquire),
            queued: self.menu_queued.load(Ordering::Acquire),
            failed: self.menu_failed.load(Ordering::Acquire),
        }
    }

    fn emit_tracks(&self) {
        self.emit("player://tracks", self.tracks());
    }

    fn effects(&self) -> MutexGuard<'_, Effects> {
        self.effects.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes the effects with `change`, and tells the UI.
    fn update_effects(&self, change: impl FnOnce(&mut Effects)) -> Effects {
        let effects = {
            let mut effects = self.effects();
            change(&mut effects);
            effects.clone()
        };
        self.emit("player://effects", effects.clone());
        self.kept_changed();
        effects
    }

    /// Changes the queue as a whole. Its number changes along with it, under
    /// the same lock: whoever reads both never gets one without the other.
    /// [`Self::emit_playlist`] then tells the UI.
    fn change_playlist<T>(&self, change: impl FnOnce(&mut Playlist) -> T) -> T {
        let mut playlist = self.playlist();
        let done = change(&mut playlist);
        self.playlist_rev.fetch_add(1, Ordering::AcqRel);
        done
    }

    fn emit_playlist(&self) {
        let (rev, playlist) = {
            let playlist = self.playlist();
            let rev = self.playlist_rev.fetch_add(1, Ordering::AcqRel) + 1;
            (rev, playlist.clone())
        };
        self.menu_queue(!playlist.items.is_empty());
        self.emit("player://playlist", PlaylistSnapshot { rev, playlist });
        // Whether there's a next item, which no event tells while it's paused.
        if self.engine.state() == State::Paused {
            now_playing::changed(self, &self.state());
        }
    }

    fn emit_playlist_delta(&self, delta: PlaylistDelta) {
        let queued = !self.playlist().items.is_empty();
        self.menu_queue(queued);
        self.emit("player://playlist-delta", delta);
        if self.engine.state() == State::Paused {
            now_playing::changed(self, &self.state());
        }
    }

    fn notice(&self, kind: &'static str, text: impl Into<String>) {
        let notice = Notice { kind, text: text.into(), title: None };
        match kind {
            "error" => messages::own(messages::Level::Error, &notice.text),
            "info" => messages::own(messages::Level::Info, &notice.text),
            _ => {}
        }
        self.send_notice(notice);
    }

    fn send_notice(&self, notice: Notice) {
        match self.early().as_mut() {
            Some(early) => early.notices.push(notice),
            None => self.emit("player://notice", notice),
        }
    }

    fn early(&self) -> MutexGuard<'_, Option<Early>> {
        self.early.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn play_index(&self, index: usize) -> Result<(), String> {
        let beside = self.look_beside_index(index);
        let _transition = self.transition();
        self.play_index_locked(index, beside)
    }

    /// [`Session::look_beside`] for the queue's item `index`.
    fn look_beside_index(&self, index: usize) -> Beside {
        let item = self.playlist().items.get(index).cloned();
        item.and_then(|item| self.look_beside(&item))
    }

    /// [`Core::play_index`], with the transition lock already held.
    fn play_index_locked(&self, index: usize, beside: Beside) -> Result<(), String> {
        self.play_index_from(index, beside, None)
    }

    /// [`Session::play_index_locked`], but from the position `from` (from
    /// where it starts by itself for 0) rather than its resume point.
    fn play_index_from(&self, index: usize, beside: Beside, from: Option<i64>) -> Result<(), String> {
        if self.is_closing() {
            return Err("this window is closing".into());
        }
        self.drop_link_check();
        self.scrub_cancel();
        self.subsync_reset(true);
        self.save_progress(true);
        let known = self.playlist().items.get(index).ok_or("no such playlist item")?.uri.clone();
        let better = self.extensions.torrents().and_then(|torrents| torrents.better_source(&known));
        let moved = better.is_some();
        let (item, delta) = {
            let mut playlist = self.playlist();
            let item = playlist.items.get_mut(index).ok_or("no such playlist item")?;
            if let Some(better) = better.filter(|_| item.uri == known) {
                item.uri = better;
            }
            let item = item.clone();
            playlist.play(index);
            let base = self.playlist_rev.fetch_add(1, Ordering::AcqRel);
            (item, PlaylistDelta::Current { base, rev: base + 1, current: playlist.current })
        };
        let (uri, title) = (&item.uri, &item.title);
        *self.downloading.lock().unwrap_or_else(|e| e.into_inner()) = extensions::torrent::file_of(uri).map(|file| (uri.clone(), file));
        let known_as = &self.in_history_as(uri);
        // Tried again: from where it was.
        let from = from.or_else(|| self.failed_link().as_ref().filter(|f| f.uri == *uri).and_then(|f| f.at));
        *self.ab_loop() = (None, None);
        *self.sent.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.saved_place() = None;
        *self.resume.lock().unwrap_or_else(|e| e.into_inner()) =
            from.filter(|ms| *ms > 0).map(|ms| PendingSeek { ms, announce: false, opened_there: false, asked: false });
        *self.episode.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.picture_gone();
        let user_options = self.kept_open(&item);
        if item.in_history() {
            make_room(self);
            // Another link to the same episode may know where to resume.
            if uri.contains("://") {
                let played = self.history().uris();
                let others = self.links.same(uri, &played);
                if !others.is_empty() {
                    self.history().take_over(known_as, &others);
                }
            }
            if let Some(place) = self.links.place(uri) {
                self.history().played_elsewhere(known_as, &place);
            }
            // A start time it's opened with says where to start. One remembered
            // for it is for when there's nowhere to resume.
            if from.is_none() && !item.options.iter().chain(&item.user_options).any(|o| o.starts_with(":start-time=")) {
                self.set_resume(uri);
            }
            let mut history = self.history();
            let before = history.entries().iter().find(|e| e.uri == *known_as).map(|e| (known_as.clone(), e.updated));
            *self.played_before.lock().unwrap_or_else(|e| e.into_inner()) = before;
            history.touch(known_as, title);
            drop(history);
            self.save_history();
        }
        if moved {
            self.emit_playlist();
        } else {
            self.emit_playlist_delta(delta);
        }
        self.emit_bookmarks();
        let (_, picked, files) = if item.in_history() { self.history().tracks(known_as) } else { (None, None, Vec::new()) };
        let shown = match &picked {
            Some(TrackPick::File(file)) => Some(file.as_str()),
            _ => None,
        };
        *self.subtitles() = files.clone();
        advanced::opened(&self.label);
        let result = self.open_with_subtitles(&item, user_options, &files, shown, beside);
        // Only now: until something opens, the player stays for the one that failed.
        *self.failed_link() = None;
        if result.is_ok() {
            self.active_playback.store(true, Ordering::Release);
            self.ui.set_window_memory_low(&self.label, false);
        } else {
            self.active_playback.store(false, Ordering::Release);
            *self.track_restore() = None;
        }
        let resume_ms = self.pending_seek().map(|seek| seek.ms);
        let open = {
            let settings = self.settings();
            quality::Open {
                uri,
                resume_ms,
                hardware_decoding: settings.hardware_decoding,
                file_caching: settings.file_caching,
                network_caching: settings.network_caching,
            }
        };
        self.quality().opened(open, self.engine.generation(), result.as_ref().err().map(String::as_str));
        result
    }

    /// What to do about `uri`'s resume point once it starts playing.
    fn set_resume(&self, uri: &str) {
        let known_as = self.in_history_as(uri);
        let (played, mut point) = {
            let history = self.history();
            (history.has_played(&known_as), history.resume_point(&known_as))
        };
        if !played {
            point = self.links.place(uri).and_then(|place| place.resume_point());
        }
        *self.resume.lock().unwrap_or_else(|e| e.into_inner()) =
            point.map(|ms| PendingSeek { ms, announce: true, opened_there: false, asked: false });
    }

    /// Whether the file that's open may not be the one its place is from.
    fn replaced(&self) -> bool {
        let before = self.played_before.lock().unwrap_or_else(|e| e.into_inner()).clone();
        before.is_some_and(|(uri, at)| {
            !uri.contains("://") && self.current_uri() == Some(uri.clone()) && meta::replaced_since(Path::new(&uri), at)
        })
    }

    /// Where what's open is to go once it plays, until it does.
    fn pending_seek(&self) -> Option<PendingSeek> {
        *self.resume.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Stops playback, remembering where we were.
    fn stop(&self) {
        let _transition = self.transition();
        self.stop_locked(true);
    }

    /// `home`: nothing else is about to play, so Home shows while libVLC
    /// takes its time.
    fn stop_locked(&self, home: bool) {
        self.drop_link_check();
        *self.failed_link() = None;
        self.scrub_cancel();
        self.subsync_reset(true);
        self.save_progress(true);
        self.quality().close("stopped");
        self.active_playback.store(false, Ordering::Release);
        if home {
            self.stopping.store(true, Ordering::Release);
            self.emit_state();
        }
        self.engine.stop();
        self.stopping.store(false, Ordering::Release);
        advanced::closed(&self.label);
        self.picture_gone();
        self.kept_end();
        self.thumbs.wake.notify_all();
        self.emit_state();
        self.ui.set_window_memory_low(&self.label, true);
    }

    /// Takes the item at `index` out of the queue. If it's what's open, the
    /// one "next" goes to plays, and with none it stops.
    fn remove_item(&self, index: usize) -> Res {
        let next = {
            let playlist = self.playlist();
            playlist.next_index(false).filter(|&next| playlist.current == Some(index) && next != index)
        };
        let beside = next.and_then(|i| self.look_beside_index(i));
        let _transition = self.transition();
        let next = next.filter(|&i| {
            let playlist = self.playlist();
            playlist.current == Some(index) && i < playlist.items.len()
        });
        let open = self.has_open() || self.failed_link().is_some();
        // First, as closing the old one saves its place.
        let played = next.filter(|_| open).map(|i| self.play_index_locked(i, beside));
        let last = self.playlist().current == Some(index);
        if last {
            self.stop_locked(true);
        }
        let delta = {
            let mut playlist = self.playlist();
            playlist.remove(index);
            let base = self.playlist_rev.fetch_add(1, Ordering::AcqRel);
            PlaylistDelta::Remove { base, rev: base + 1, index, current: playlist.current }
        };
        self.emit_playlist_delta(delta);
        played.unwrap_or(Ok(()))
    }

    /// Takes everything but what's open out of the queue.
    fn clear_queue(&self) -> Cleared {
        static IDS: AtomicU64 = AtomicU64::new(1);
        let _transition = self.transition();
        let open = self.has_open() || self.failed_link().is_some();
        let id = IDS.fetch_add(1, Ordering::Relaxed);
        let removed = self.change_playlist(|p| {
            if !open {
                p.current = None;
            }
            p.clear_others(id)
        });
        self.emit_playlist();
        Cleared { id, removed }
    }

    /// Puts back what [`Session::clear_queue`] took out that time.
    fn restore_queue(&self, id: u64) {
        let _transition = self.transition();
        self.change_playlist(|p| p.restore(id));
        self.emit_playlist();
    }

    /// Adds paths or URLs to the playlist, optionally starting the first
    /// new item, or any of them with shuffle on. Folders add their media (and join the library); playlist
    /// files add their entries.
    fn add(&self, uris: Vec<String>, play: bool) -> Result<(), String> {
        self.add_with_options(uris, play, &[])
    }

    /// [`Core::add`], giving each new item the libVLC `options` the user gave
    /// (on the command line or under More options, like ":start-time=30").
    fn add_with_options(&self, uris: Vec<String>, play: impl Into<Play>, options: &[String]) -> Result<(), String> {
        let Opened { mut items, subtitles, mut folders, failed } = opened(uris);
        let mut empty = items.is_empty() && subtitles.is_empty() && failed.is_empty();
        folders.retain(|folder| {
            let why = unreadable(Path::new(folder));
            let readable = why.is_none();
            if let Some(why) = why {
                self.notice("error", why);
                empty = false;
            }
            readable
        });
        match folders.len() {
            1 if empty => self.notice("info", "No videos or music in this folder."),
            2.. if empty => self.notice("info", "No videos or music in these folders."),
            _ => {}
        }
        // A folder that can be read joins the library even if nothing in it, or in the rest, can play.
        let mut added_folders = false;
        for folder in folders {
            if let Err(e) = self.library().add(&folder) {
                self.notice("error", e);
            } else {
                added_folders = true;
            }
        }
        if added_folders {
            self.shared.emit("library://folders-changed", ());
        }
        // Nothing at all could be opened: that's the caller's error to show.
        if items.is_empty() && subtitles.is_empty() && !failed.is_empty() {
            return Err(failed.join("; "));
        }
        for e in failed {
            self.notice("error", e);
        }
        for item in &mut items {
            item.user_options.extend(options.iter().cloned());
        }
        self.add_with_subtitles(items, subtitles, play.into())
    }

    /// Plays `uris` in this window, which [`route_open`] picked and marked
    /// as taken. However the open ends, it no longer holds the window: once
    /// it plays (or waits for the video view) the window is busy instead.
    fn add_routed(&self, uris: Vec<String>, play: Play, options: &[String]) -> Result<(), String> {
        let result = self.add_with_options(uris, play, options);
        self.claimed.store(false, Ordering::Release);
        result
    }

    fn add_items(&self, items: Vec<Item>, play: bool) -> Result<(), String> {
        self.add_with_subtitles(items, Vec::new(), play.into())
    }

    /// Like VLC, subtitle files go into what's playing, or into the video
    /// opened along with them.
    fn add_with_subtitles(&self, items: Vec<Item>, subtitles: Vec<String>, play: Play) -> Result<(), String> {
        // Opened just as the window was closed: it has nowhere to play.
        if self.is_closing() {
            return Ok(());
        }
        {
            // Checked under the lock `mark_ready` takes, so nothing can land
            // in `pending` after it has been emptied.
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            if !self.ready.load(Ordering::Acquire) {
                pending.items.extend(items);
                pending.subtitles.extend(subtitles);
                return Ok(());
            }
        }
        // libVLC looks for subtitles when it opens a video, so only one
        // opened with it here can already have them.
        let opened_now = !items.is_empty() && play != Play::No;
        if !items.is_empty() {
            let count = items.len();
            let first = self.change_playlist(|p| if play == Play::No { p.enqueue(items) } else { p.open(items) });
            self.emit_playlist();
            if play != Play::No {
                let any = play == Play::Any && self.playlist().shuffle;
                self.play_index(if any { first + shuffle::random_index(count) } else { first })?;
            }
        }
        for uri in subtitles {
            let Some(video) = self.current_item().filter(|_| opened_now || self.has_open()) else {
                self.notice("error", NO_VIDEO_FOR_SUBTITLES);
                break;
            };
            // libVLC loads it with the video already; adding it lists it twice.
            if !(opened_now && self.loads_with(&video, Path::new(&uri))) {
                self.add_subtitle(file_uri(&uri))?;
            }
            self.notice("osd", "Subtitles added");
        }
        Ok(())
    }

    /// Plays `items` in the queue's place, from `index`, or with shuffle on
    /// from any of them when none was picked.
    fn play_instead(&self, items: Vec<Item>, index: Option<usize>) -> Res {
        let last = items.len().saturating_sub(1);
        let index = match index {
            Some(index) => index.min(last),
            None if self.playlist().shuffle => shuffle::random_index(last + 1),
            None => 0,
        };
        let beside = items.get(index).and_then(|item| self.look_beside(item));
        let _transition = self.transition();
        self.stop_locked(false);
        {
            let mut queue = self.playlist();
            queue.clear();
            queue.add(items);
        }
        self.emit_playlist();
        self.play_index_locked(index, beside)
    }

    fn mark_ready(&self) {
        if self.is_closing() {
            return;
        }
        let damaged = self.history().damaged.take();
        if let Some(aside) = damaged {
            self.notice("error", format!("Your history couldn't be read, so it starts empty. The old file is kept at {}", aside.display()));
        }
        // Restarted from Settings: what was playing then, not the command line's.
        let was = (self.label == roster::MAIN).then(advanced::take_reopen).flatten();
        let pending = {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            self.ready.store(true, Ordering::Release);
            // Busy while its files go from waiting to playing, too.
            if !pending.items.is_empty() || was.is_some() {
                self.claimed.store(true, Ordering::Release);
            }
            std::mem::take(&mut *pending)
        };
        let waited = !pending.items.is_empty() || was.is_some();
        let result = match was {
            Some(was) => self.reopen(was),
            None => self.add_with_subtitles(pending.items, pending.subtitles, Play::Any),
        };
        if let Err(e) = result {
            self.notice("error", e);
        }
        if waited {
            self.claimed.store(false, Ordering::Release);
        }
    }

    /// The current item's title, given the one libVLC reports. An episode of a
    /// podcast goes by what its feed says, as in Now Playing. For a web file
    /// without a title that's the end of its address: the name it was opened
    /// under (a podcast episode's, say), now or last time, says more.
    fn better_title(&self, reported: String) -> String {
        let Some(Item { uri, title, stream, .. }) = self.current_item() else { return reported };
        // A stream of ReVLC's own names itself after its address, or not at all.
        if stream.is_some() {
            return title;
        }
        if !container::source::is_http(&uri) {
            return reported;
        }
        if let Some(episode) = self.episode_title(&uri) {
            return episode;
        }
        let given = |t: &String| !t.trim().is_empty() && !playlist::named_by_address(&uri, t);
        match Some(title).filter(given).or_else(|| self.history().title(&uri).filter(given)) {
            // Old tags (ID3v1) cut a title off after 30 characters.
            Some(name) if playlist::named_by_address(&uri, &reported) || name.starts_with(&reported) => name,
            _ => reported,
        }
    }

    /// What the extension or podcast feed that `uri` came from calls it. Looked
    /// for once for what's playing, as it reads files.
    fn episode_title(&self, uri: &str) -> Option<String> {
        let mut known = self.episode.lock().unwrap_or_else(|e| e.into_inner());
        if known.as_ref().is_none_or(|(of, _)| of != uri) {
            let title = self.links.title(uri).or_else(|| podcasts::episode(self, uri).map(|e| e.title)).filter(|t| !t.trim().is_empty());
            *known = Some((uri.to_string(), title));
        }
        known.as_ref().and_then(|(_, title)| title.clone())
    }

    /// Replaces the current item (a playlist URL) with what it lists, and
    /// plays the first. Transition lock held.
    fn expand_current(&self, subitems: Vec<(String, Option<String>)>) -> Res {
        let Some(index) = self.playlist().current else { return Ok(()) };
        let uri = self.current_uri().unwrap_or_default();
        let items = subitems
            .into_iter()
            .map(|(mrl, title)| {
                // Without a title of its own, libVLC reports the location.
                let title = title.filter(|t| *t != mrl && !t.contains("://"));
                let mut item = Item::new(playlist_file::file_uri_path(&mrl).unwrap_or(mrl));
                item.title = title.unwrap_or(item.title);
                item
            })
            .collect();
        self.change_playlist(|p| p.replace(index, items));
        self.emit_playlist();
        // Its entries get their own history; the list itself wasn't watched.
        self.history().remove(&uri);
        self.save_history();
        // The lock is held, and these are rarely local files.
        self.play_index_locked(index, None)
    }

    /// Whether `uri` plays and nothing comes after it.
    fn ends_with(&self, uri: &str) -> bool {
        let playlist = self.playlist();
        playlist.current.is_some_and(|i| i + 1 == playlist.items.len() && playlist.items[i].uri == uri)
    }

    /// Adds `item`, found for after `uri`, if that's still the last.
    fn line_up(&self, uri: &str, item: Item) -> bool {
        let added = self.change_playlist(|playlist| {
            if !playlist.current.is_some_and(|i| i + 1 == playlist.items.len() && playlist.items[i].uri == uri) {
                return false;
            }
            *self.lined_up.lock().unwrap_or_else(|e| e.into_inner()) = Some(item.uri.clone());
            playlist.add(vec![item]);
            true
        });
        if added {
            self.emit_playlist();
            self.prepare_next();
        }
        added
    }

    /// Something else was picked, played or stopped: a link still being
    /// checked no longer takes over.
    fn drop_link_check(&self) {
        self.link_pick.fetch_add(1, Ordering::AcqRel);
        self.link_trying.store(0, Ordering::Release);
    }

    /// Takes what [`Session::line_up`] added back out, if it hasn't
    /// played: another was picked instead.
    fn drop_lined_up(&self) {
        let Some(uri) = self.lined_up.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
        let removed = self.change_playlist(|playlist| {
            let after = playlist.current.map_or(0, |i| i + 1);
            let Some(at) = playlist.items.iter().skip(after).position(|i| i.uri == uri) else { return false };
            playlist.remove(after + at);
            true
        });
        if removed {
            self.emit_playlist();
        }
    }

    /// Where what's open is, or is to start once it plays.
    fn place(&self) -> Option<i64> {
        let time = self.engine.time();
        if self.engine.length() > 0 && time > 0 {
            return Some(time);
        }
        self.target().map(|(ms, _)| ms)
    }

    /// Plays `item`, another link to what the extension's link `from` plays (or
    /// didn't), in its place in the queue and from where it was. `remember`
    /// runs first. Does nothing, and says so, if something else was played,
    /// picked or stopped since [`Session::link_pick`] was `pick`.
    fn switch_link(&self, pick: u64, from: &str, item: Item, remember: impl FnOnce()) -> Result<bool, String> {
        let _transition = self.transition();
        let is_from = |p: &Playlist| p.current.filter(|&i| p.items[i].uri == from);
        if self.link_pick.load(Ordering::Acquire) != pick || is_from(&self.playlist()).is_none() {
            return Ok(false);
        }
        let failed = self.failed_link().as_ref().map(|f| f.at);
        let at = failed.unwrap_or_else(|| self.place());
        remember();
        // What follows is looked for again, to go with this link.
        self.drop_lined_up();
        // Beside the old one while that's closed, which still saves its place.
        let index = self.change_playlist(|p| {
            let index = is_from(p)?;
            let old = p.items[index].clone();
            p.replace(index, vec![old, item]);
            Some(index)
        });
        let Some(index) = index else { return Ok(false) };
        self.emit_playlist();
        let result = self.play_index_from(index + 1, None, at);
        self.change_playlist(|p| p.remove(index));
        self.emit_playlist();
        result.map(|()| true)
    }

    /// Reads what opening the next item takes ahead of time, so it starts at
    /// once from a slow server or drive too. Not with shuffle, which only
    /// picks it when it's time.
    fn prepare_next(&self) {
        let item = {
            let playlist = self.playlist();
            let next = playlist.next_index(true).filter(|i| !playlist.shuffle && Some(*i) != playlist.current);
            next.and_then(|i| playlist.items.get(i)).cloned()
        };
        let Some(item) = item.filter(|i| i.stream.is_none() && !i.options.iter().chain(&i.user_options).any(|o| webcache::is_http_option(o))) else { return };
        if item.uri.contains("://") {
            webcache::prepare(&item.uri);
        } else {
            let _ = thread::Builder::new().name("read-next".into()).spawn(move || read_ends(Path::new(&item.uri)));
        }
    }

    /// Moves to the next item; `auto` means the current one just finished.
    fn advance(&self, auto: bool) -> Result<(), String> {
        let next = self.playlist().next_index(auto);
        let beside = next.and_then(|i| self.look_beside_index(i));
        let _transition = self.transition();
        // Shuffled, asking again would give another.
        let next = {
            let playlist = self.playlist();
            if playlist.shuffle { next.filter(|i| *i < playlist.items.len()) } else { playlist.next_index(auto) }
        };
        match next {
            Some(i) => self.play_index_locked(i, beside),
            None if auto => Ok(()),
            None => {
                self.notice("osd", "That was the last one in the queue.");
                Ok(())
            }
        }
    }
}

impl Shared {
    /// Sends an event to every window.
    fn emit<T: Serialize>(&self, event: &str, payload: T) {
        if let Ok(value) = serde_json::to_value(payload) {
            self.ui.emit_json(event, value);
        }
    }

    fn registry(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The session of the player window `label`.
    fn session(&self, label: &str) -> Option<Arc<Session>> {
        self.registry().sessions.get(label).cloned()
    }

    /// Every open player's session, least recently used first. Windows
    /// that are closing come first: they've left the roster but may still
    /// have a player, and the windows still open were used after them.
    fn sessions(&self) -> Vec<Arc<Session>> {
        let registry = self.registry();
        let closing = registry.sessions.iter().filter(|(l, _)| !registry.windows.contains(l)).map(|(_, s)| s.clone());
        let open = registry.windows.least_recent_first().iter().filter_map(|l| registry.sessions.get(l)).cloned();
        closing.chain(open).collect()
    }

    /// The session of the window that menu actions and opened files go to:
    /// the focused player window, else the newest. Never one that's closing.
    fn target_session(&self) -> Option<Arc<Session>> {
        let registry = self.registry();
        registry.windows.target().and_then(|label| registry.sessions.get(label)).filter(|s| !s.is_closing()).cloned()
    }

    /// Notes that window `label` no longer shows the network view, and stops
    /// discovery once no window does.
    fn stop_network_for(&self, label: &str) {
        let mut users = self.network_users.lock().unwrap_or_else(|e| e.into_inner());
        if users.remove(label) && users.is_empty() {
            self.engine.discovery_stop();
        }
    }

    /// Whether any window is playing or starting playback, so thumbnail decoding can wait.
    fn any_playing(&self) -> bool {
        self.sessions()
            .iter()
            .any(|s| matches!(s.engine.state(), State::Opening | State::Buffering | State::Playing))
    }

    fn history(&self) -> MutexGuard<'_, History> {
        self.history.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Writes the history if it changed (and, unless `force`, the last
    /// write was a while ago). The history isn't locked during the write.
    fn write_history(&self, force: bool) -> Res {
        let _writing = self.history_write.lock().unwrap_or_else(|e| e.into_inner());
        let Some((file, entries)) = self.history().unsaved(force) else { return Ok(()) };
        store::write_json(&file, &entries, false).inspect_err(|e| {
            eprintln!("revlc: {e}");
            self.history().save_failed();
        })
    }

    /// Writes the history soon, from its own thread: for callers holding
    /// the transition lock, which shouldn't wait for the disk.
    fn save_history(&self) {
        let _ = self.history_saves.send(());
    }

    /// Remembers the volume the user set, and writes it soon. Slider drags
    /// and held keys change it many times a second, so one write covers them.
    fn remember_volume(self: &Arc<Self>, volume: i32) {
        {
            let _publishing = self.volume_publish.lock().unwrap_or_else(|e| e.into_inner());
            if self.volume_frozen.load(Ordering::Acquire) {
                return;
            }
            self.volume.store(volume.clamp(0, 200), Ordering::Relaxed);
            self.volume_save_queued.store(true, Ordering::Release);
        }
        if self.volume_write_scheduled.swap(true, Ordering::AcqRel) {
            return;
        }
        let shared = self.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(500));
            shared.volume_write_scheduled.store(false, Ordering::Release);
            shared.flush_volume();
        });
    }

    /// Writes the volume, and stops saving changes: for an update restart,
    /// which the installer ends without the usual exit.
    fn freeze_volume(&self) {
        {
            let _publishing = self.volume_publish.lock().unwrap_or_else(|e| e.into_inner());
            self.volume_frozen.store(true, Ordering::Release);
        }
        self.flush_volume();
    }

    /// Writes the volume now if a write is waiting. Also called on quit, so
    /// a change made just before it isn't lost.
    fn flush_volume(&self) {
        let _writing = self.volume_write.lock().unwrap_or_else(|e| e.into_inner());
        if !self.volume_save_queued.swap(false, Ordering::AcqRel) {
            return;
        }
        let volume = self.volume.load(Ordering::Relaxed);
        if let Err(e) = store::write_json(&volume_file(&self.data_dir), &SavedVolume { volume }, false) {
            eprintln!("revlc: {e}");
            // Tried again on quit, or with the next change.
            self.volume_save_queued.store(true, Ordering::Release);
        }
    }

    /// A new player, at the volume the user last set.
    fn new_player(&self, settings: &Settings) -> Result<Arc<dyn Engine>, String> {
        let engine = self.engine.new_player(settings).map_err(|e| e.message)?;
        let volume = self.volume.load(Ordering::Relaxed);
        if volume >= 0 {
            engine.set_volume(volume);
        }
        Ok(engine)
    }

    fn settings(&self) -> MutexGuard<'_, Settings> {
        self.settings.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Saves and applies new settings to every window, reopening the
    /// current videos if a change only takes effect when a video starts.
    fn set_settings(&self, settings: Settings) -> Res {
        let _changing = self.settings_change.lock().unwrap_or_else(|e| e.into_inner());
        let previous = self.settings().clone();
        if previous == settings {
            return Ok(());
        }
        // Saved first: if that fails, nothing has changed.
        settings.save(&self.data_dir)?;
        let sessions = self.sessions();
        if previous.seekbar_preview && !settings.seekbar_preview {
            sessions.iter().for_each(|s| s.scrub_cancel());
        }
        if previous.sub_auto_sync && !settings.sub_auto_sync {
            sessions.iter().for_each(|s| s.subsync_cancel_auto());
        }
        // The engine's options are shared, so any player sets them; each
        // player keeps its own copy of a few, so every one is told.
        self.engine.apply_settings(&settings, Some(&previous), &self.languages);
        let reopen: Vec<_> = sessions
            .into_iter()
            .filter(|s| s.engine.apply_settings(&settings, Some(&previous), &self.languages))
            .collect();
        telemetry::set_enabled(settings.analytics);
        *self.settings() = settings.clone();
        if settings.visualisation != previous.visualisation {
            self.ui.visualisation_changed(settings.visualisation);
            // Paused players report nothing by themselves.
            self.sessions().iter().for_each(|s| s.emit_state());
        }
        self.emit("settings://changed", settings);
        for session in reopen {
            thread::spawn(move || session.reload());
        }
        Ok(())
    }

    fn library(&self) -> MutexGuard<'_, Library> {
        self.library.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Lists the library. Reads folders and files, so call it off the main thread.
    fn library_list(&self) -> LibraryList {
        let sp_total = perf::Span::start("library_list");
        let folders = self.library().folders.clone();
        let (library::Scan { videos: mut items, mut music }, mut images, scanned_at, scanned) = {
            let mut cache = self.library_scan.lock().unwrap_or_else(|e| e.into_inner());
            match cache.as_mut().filter(|c| c.folders == folders && c.at.elapsed() < LIBRARY_SCAN_TTL) {
                Some(c) => (c.found.clone(), std::mem::take(&mut c.images), c.at, false),
                None => {
                    let sp_walk = perf::Span::start("library_scan_folders");
                    // With other folders than last time, only the new ones are
                    // gone through, and the listing is as old as its oldest part.
                    let last = cache.take().filter(|c| c.folders != folders && c.files.keys().any(|f| folders.contains(f)));
                    let (last_at, images, mut files) = last.map(|c| (Some(c.at), c.images, c.files)).unwrap_or_default();
                    let found = library::scan_folders(&folders, &mut files);
                    sp_walk.end_with(serde_json::json!({ "videos": found.videos.len(), "music": found.music.len(), "folders": folders.len() }));
                    let at = last_at.unwrap_or_else(Instant::now);
                    *cache = Some(LibraryScan {
                        folders: folders.clone(),
                        at,
                        found: found.clone(),
                        images: meta::Images::default(),
                        files,
                    });
                    (found, images, at, true)
                }
            }
        };
        // Queue thumbnails for anything that doesn't have one yet, or (on a
        // fresh scan) whose file has changed since (the old one shows meanwhile).
        // A replaced file can be older than its thumbnail, so a change the
        // metadata cache noticed counts too.
        let changed: HashSet<String> = if scanned {
            let cache = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            items.iter().filter(|item| cache.is_stale_with_mtime(&item.uri, item.modified)).map(|item| item.uri.clone()).collect()
        } else {
            HashSet::new()
        };
        let mut jobs = Vec::new();
        let mut meta_jobs = Vec::new();
        let mut retry_thumbs: HashSet<String> = HashSet::new();
        let mut retry_meta: HashSet<String> = HashSet::new();
        let mut art_cache = meta::ArtCache::new(self.thumbs_dir.clone());
        for item in &mut items {
            let thumb = self.library_thumb_path(&item.uri);
            let made = meta::modified(&thumb);
            if made > 0 {
                item.thumb = Some(thumb.to_string_lossy().into_owned());
            }
            if made == 0 || (scanned && (made < item.modified || changed.contains(&item.uri))) {
                if made > 0 {
                    retry_thumbs.insert(thumb.to_string_lossy().into_owned());
                }
                jobs.push(ThumbJob {
                    uri: item.uri.clone(),
                    out: thumb,
                    kind: JobKind::Frame(0.3),
                    replaced: made > 0,
                    is_resume: false,
                });
            }
        }
        retry_meta.extend(self.add_metadata(&mut items, &mut jobs, &mut meta_jobs, &mut images, &mut art_cache));
        retry_meta.extend(self.add_music_metadata(&mut music, &mut jobs, &mut meta_jobs, &mut images, &mut art_cache));
        // Kept for the next refresh, unless there has been another scan since.
        {
            let mut cache = self.library_scan.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(c) = cache.as_mut().filter(|c| c.folders == folders && c.at == scanned_at) {
                c.images = images;
            }
        }
        // Changed files are worth another try even if they were tried this session.
        if !retry_thumbs.is_empty() {
            self.thumbs.tried.lock().unwrap_or_else(|e| e.into_inner()).retain(|key| !retry_thumbs.contains(key));
        }
        if !retry_meta.is_empty() {
            self.meta_scanner.tried.lock().unwrap_or_else(|e| e.into_inner()).retain(|key| !retry_meta.contains(key));
        }
        // Only when every folder is there: files on an unplugged drive keep
        // their thumbnails, and so do those of a folder that may be put back.
        if scanned && !self.keeps_removed_folder() && folders.iter().all(|f| Path::new(f).is_dir()) {
            self.prune_library_cache(&items, &music, &jobs);
        }
        let n_meta_jobs = meta_jobs.len();
        let n_thumb_jobs = jobs.len();
        self.queue_meta_jobs(meta_jobs);
        self.queue_thumbnails(jobs, true);
        sp_total.end_with(serde_json::json!({
            "scanned": scanned,
            "items": items.len(),
            "music": music.len(),
            "meta_jobs": n_meta_jobs,
            "thumb_jobs": n_thumb_jobs,
        }));
        let list = LibraryList { folders, items, music };
        self.save_library_list(&list);
        list
    }

    /// Keeps `list` for the next launch's boot data (see [`boot_library`]),
    /// writing only when it changed.
    fn save_library_list(&self, list: &LibraryList) {
        let Some(cache_dir) = self.thumbs_dir.parent() else { return };
        let path = cache_dir.join(LIBRARY_LIST_CACHE);
        let Ok(json) = serde_json::to_vec(list) else { return };
        // Not over the list of the folders there are now. Held until it's
        // written, so they stay the ones there are.
        let library = self.library();
        if library.folders != list.folders {
            return;
        }
        if std::fs::read(&path).is_ok_and(|old| old == json) {
            return;
        }
        if let Err(e) = store::write_json(&path, list, false) {
            eprintln!("{e}");
        }
    }

    /// Queues metadata scan jobs for the parallel pure-Rust metadata scanner pool.
    fn queue_meta_jobs(&self, uris: Vec<String>) {
        if uris.is_empty() {
            return;
        }
        let tried = self.meta_scanner.tried.lock().unwrap_or_else(|e| e.into_inner());
        let mut queue = self.meta_scanner.queue.lock().unwrap_or_else(|e| e.into_inner());
        let mut queued: HashSet<String> = queue.iter().cloned().collect();
        let mut added = false;
        for uri in uris {
            if !tried.contains(&uri) && queued.insert(uri.clone()) {
                queue.push_back(uri);
                added = true;
            }
        }
        if added {
            self.meta_scanner.wake.notify_all();
        }
    }

    /// Fills in song titles, artists, albums and covers, queueing jobs for
    /// whatever hasn't been read or cached yet. Returns the URIs of files
    /// read before that have changed since.
    fn add_music_metadata(
        &self,
        tracks: &mut [Song],
        jobs: &mut Vec<ThumbJob>,
        meta_jobs: &mut Vec<String>,
        images: &mut meta::Images,
        art_cache: &mut meta::ArtCache,
    ) -> Vec<String> {
        let mut changed = Vec::new();
        let cached: Vec<Option<engine::MediaMeta>> = {
            let cache = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            tracks
                .iter()
                .map(|track| match cache.lookup_with_mtime(&track.uri, track.modified) {
                    meta::CacheLookup::Hit(m) => Some(m.clone()),
                    meta::CacheLookup::Stale => {
                        changed.push(track.uri.clone());
                        meta_jobs.push(track.uri.clone());
                        None
                    }
                    meta::CacheLookup::Miss => {
                        meta_jobs.push(track.uri.clone());
                        None
                    }
                })
                .collect()
        };
        for (track, tags) in tracks.iter_mut().zip(cached) {
            let path = Path::new(&track.uri);
            let (number, title) = meta::parse_track_name(&track.name);
            let tags = tags.unwrap_or_default();
            // libVLC reports the file name as the title when there's no tag
            // (and the scanner drops it, but older caches can have it). A tag
            // that matches the name without its extension is a real title.
            let file = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            track.name = tags.title.filter(|t| *t != file).unwrap_or(title);
            track.track = tags.track.or(number);
            track.disc = tags.disc;
            track.artist = tags.artist;
            track.album = tags.album;
            track.album_artist = tags.album_artist;
            track.genre = tags.genre;
            track.year = tags.date.as_deref().and_then(|d| d.get(..4)).and_then(|y| y.parse().ok());
            track.duration = tags.duration;
            // The cover inside the file, or a cover file next to the songs.
            track.art = tags.artwork.map(PathBuf::from).or_else(|| images.album_cover(path)).and_then(|src: PathBuf| {
                let (out, exists) = art_cache.resolve_with_images(&src, images);
                if *exists {
                    return Some(out.to_string_lossy().into_owned());
                }
                jobs.push(ThumbJob {
                    uri: src.to_string_lossy().into_owned(),
                    out: out.clone(),
                    kind: JobKind::Art(src),
                    replaced: false,
                    is_resume: false,
                });
                None
            });
        }
        changed
    }

    fn library_thumb_path(&self, uri: &str) -> PathBuf {
        history::library_thumb_path_in(&self.thumbs_dir, uri)
    }

    /// Deletes cached thumbnails, artwork and metadata of files no longer
    /// in the library (or artwork that has since changed).
    fn prune_library_cache(&self, items: &[LibraryItem], music: &[Song], jobs: &[ThumbJob]) {
        let mut keep: HashSet<PathBuf> = jobs.iter().map(|j| j.out.clone()).collect();
        for item in items {
            keep.insert(self.library_thumb_path(&item.uri));
            keep.extend([&item.art, &item.group_art].into_iter().flatten().map(PathBuf::from));
        }
        keep.extend(music.iter().filter_map(|t| t.art.as_ref()).map(PathBuf::from));
        // Job keys of what's deleted, so it's made again if the file comes back.
        let mut forget_thumbs: HashSet<String> = HashSet::new();
        if let Ok(entries) = std::fs::read_dir(&self.thumbs_dir) {
            for path in entries.flatten().map(|e| e.path()) {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let stale_tmp = name.contains(".tmp.")
                    && path
                        .metadata()
                        .and_then(|m| m.modified())
                        .ok()
                        .is_none_or(|t| t.elapsed().is_ok_and(|d| d > Duration::from_secs(60)));
                if ((name.starts_with("lib-") || name.starts_with("art-")) && !keep.contains(&path)) || stale_tmp {
                    let _ = std::fs::remove_file(&path);
                    forget_thumbs.insert(path.to_string_lossy().into_owned());
                }
            }
        }
        let uris: HashSet<&str> = items.iter().map(|i| i.uri.as_str()).chain(music.iter().map(|t| t.uri.as_str())).collect();
        let mut meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        let forget_meta: HashSet<String> = meta.retain(&uris).into_iter().collect();
        let keep_embedded = meta.referenced_artwork();
        meta.save();
        drop(meta);
        if let Ok(entries) = std::fs::read_dir(&self.embedded_art_dir) {
            for path in entries.flatten().map(|e| e.path()) {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if name.starts_with("emb-") && !keep_embedded.contains(&path) {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        self.thumbs.tried.lock().unwrap_or_else(|e| e.into_inner()).retain(|key| !forget_thumbs.contains(key));
        self.meta_scanner.tried.lock().unwrap_or_else(|e| e.into_inner()).retain(|uri| !forget_meta.contains(uri));
    }

    fn removed_folders(&self) -> MutexGuard<'_, Vec<RemovedFolder>> {
        self.removed_folders.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether a folder was removed so lately that it can still be put back.
    fn keeps_removed_folder(&self) -> bool {
        let mut removed = self.removed_folders();
        removed.retain(|r| r.when.elapsed() < REMOVED_FOLDER_KEPT);
        !removed.is_empty()
    }

    /// Takes a folder out of the library, keeping what's known of its files
    /// for a while in case it's put back.
    fn remove_folder(&self, folder: &str) -> Res {
        let folder = library::normalize(folder);
        let Some(at) = self.library().folders.iter().position(|f| *f == folder) else { return Ok(()) };
        // Before it goes: a listing after that would clear all that away.
        {
            let mut removed = self.removed_folders();
            removed.retain(|r| r.folder != folder);
            removed.push(RemovedFolder { folder: folder.clone(), at, files: None, when: Instant::now() });
        }
        if let Err(e) = self.library().remove(&folder) {
            self.removed_folders().retain(|r| r.folder != folder);
            return Err(e);
        }
        let files = self.library_scan.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|c| c.files.get(&folder)).cloned();
        if let Some(r) = self.removed_folders().iter_mut().find(|r| r.folder == folder) {
            r.files = files;
        }
        Ok(())
    }

    /// Puts a folder back in the library, without going through it again if
    /// it was removed just now.
    fn restore_folder(&self, folder: &str) -> Res {
        let folder = library::normalize(folder);
        let removed = {
            let mut removed = self.removed_folders();
            removed.iter().position(|r| r.folder == folder).map(|i| removed.remove(i))
        };
        let (at, files) = removed.map_or((usize::MAX, None), |r| (r.at, r.files));
        if let (Some(files), Some(scan)) = (files, self.library_scan.lock().unwrap_or_else(|e| e.into_inner()).as_mut()) {
            scan.files.entry(folder.clone()).or_insert(files);
        }
        self.library().restore(&folder, at)
    }

    /// Forgets the last library scan, so the next list sees new files.
    fn rescan_library(&self) {
        *self.library_scan.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Fills in titles, episode numbers, durations and artwork, queueing
    /// jobs for whatever hasn't been read or cached yet. Returns the URIs of
    /// files read before that have changed since.
    fn add_metadata(
        &self,
        items: &mut [LibraryItem],
        jobs: &mut Vec<ThumbJob>,
        meta_jobs: &mut Vec<String>,
        images: &mut meta::Images,
        art_cache: &mut meta::ArtCache,
    ) -> Vec<String> {
        let mut changed = Vec::new();
        let cached: Vec<Option<engine::MediaMeta>> = {
            let cache = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            items
                .iter()
                .map(|item| match cache.lookup_with_mtime(&item.uri, item.modified) {
                    meta::CacheLookup::Hit(m) => Some(m.clone()),
                    meta::CacheLookup::Stale => {
                        changed.push(item.uri.clone());
                        meta_jobs.push(item.uri.clone());
                        None
                    }
                    meta::CacheLookup::Miss => {
                        meta_jobs.push(item.uri.clone());
                        None
                    }
                })
                .collect()
        };
        let art = |src: Option<PathBuf>, jobs: &mut Vec<ThumbJob>, images: &mut meta::Images, art_cache: &mut meta::ArtCache| {
            let src = src?;
            let (out, exists) = art_cache.resolve_with_images(&src, images);
            if *exists {
                return Some(out.to_string_lossy().into_owned());
            }
            jobs.push(ThumbJob {
                uri: src.to_string_lossy().into_owned(),
                out: out.clone(),
                kind: JobKind::Art(src),
                replaced: false,
                is_resume: false,
            });
            None
        };
        for (item, tags) in items.iter_mut().zip(cached) {
            let path = Path::new(&item.uri);
            let name = meta::parse_path(path);
            let tags = tags.unwrap_or_default();
            // libVLC reports the file name as the title when there's no tag.
            let tag_title = tags.title.filter(|t| {
                let file = path.file_name().map(|f| f.to_string_lossy()).unwrap_or_default();
                *t != file && *t != item.title && !meta::is_release_name(t)
            });
            item.show = tags.show.or(name.show);
            item.season = tags.season.or(name.season);
            item.episode = tags.episode.or(name.episode);
            item.name = tag_title.unwrap_or(name.title);
            item.year = name.year.or_else(|| tags.date.as_deref().and_then(|d| d.get(..4)).and_then(|y| y.parse().ok()));
            item.duration = tags.duration;
            let file_art = images.file_poster(path).or(tags.artwork.map(PathBuf::from));
            item.art = art(file_art, jobs, images, art_cache);
            let group_art = images.group_poster(path);
            item.group_art = art(group_art, jobs, images, art_cache);
        }
        changed
    }

    /// Queues thumbnail jobs. With `once`, jobs already attempted are skipped;
    /// otherwise a job replaces any queued one for the same output.
    fn queue_thumbnails(&self, jobs: Vec<ThumbJob>, once: bool) {
        const MAX_PENDING_RESUME: usize = 12;
        let tried = self.thumbs.tried.lock().unwrap_or_else(|e| e.into_inner());
        let mut queue = self.thumbs.queue.lock().unwrap_or_else(|e| e.into_inner());
        let mut queued: HashSet<String> = queue.iter().map(ThumbJob::key).collect();
        let mut added = false;
        for job in jobs {
            let key = job.key();
            if once {
                if !tried.contains(&key) && queued.insert(key) {
                    queue.push_back(job);
                    added = true;
                }
            } else {
                if !queued.insert(key.clone()) {
                    queue.retain(|j| j.key() != key);
                }
                // Resume-point thumbnails go first: they're what the home screen shows.
                queue.push_front(job);
                added = true;
            }
        }
        // Cap queued resume thumbnails so rapid video cycling never piles up an
        // unbounded backlog; Home auto-backfills any missing older ones later.
        if !once {
            let mut resume_seen = 0usize;
            queue.retain(|j| {
                if !j.is_resume {
                    return true;
                }
                resume_seen += 1;
                resume_seen <= MAX_PENDING_RESUME
            });
        }
        if added {
            self.thumbs.wake.notify_all();
        }
    }

    fn bookmarks(&self) -> MutexGuard<'_, Bookmarks> {
        self.bookmarks.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn playlists(&self) -> MutexGuard<'_, Playlists> {
        self.playlists.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn servers(&self) -> MutexGuard<'_, Servers> {
        self.servers.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn radio(&self) -> MutexGuard<'_, Favorites> {
        self.radio.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// What a list of paths and URLs holds.
#[derive(Default)]
struct Opened {
    items: Vec<Item>,
    subtitles: Vec<String>,
    /// Plain folders, which also join the library.
    folders: Vec<String>,
    /// Why some of them couldn't be opened; the rest still are.
    failed: Vec<String>,
}

/// Why nothing can be read from `folder`, if that's so.
fn unreadable(folder: &Path) -> Option<String> {
    let error = std::fs::read_dir(folder).err()?;
    let name = folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy();
    Some(match error.kind() {
        std::io::ErrorKind::PermissionDenied => format!("You don't have permission to open the folder “{name}”."),
        _ => format!("The folder “{name}” can't be read."),
    })
}

/// Sorts paths and URLs into what to play: folders give their media,
/// playlist files their entries, and a disc's folder plays as a disc.
fn opened(uris: Vec<String>) -> Opened {
    let mut found = Opened::default();
    for uri in uris.into_iter().map(playlist_file::native_path) {
        let path = Path::new(&uri);
        if uri.contains("://") {
            found.items.push(Item::new(uri));
        } else if path.is_dir() {
            // A disc's folder plays as a disc, not as a folder of files.
            match disc::kind_of(path) {
                Some(kind) => match disc::items(kind, &uri, true) {
                    Ok(items) => found.items.extend(items),
                    Err(e) => found.failed.push(e),
                },
                None => {
                    found.items.extend(library::expand(vec![uri.clone()]).into_iter().map(Item::new));
                    found.folders.push(uri);
                }
            }
        } else if playlist_file::is_playlist(path) {
            match playlist_file::read(path) {
                Ok(items) => found.items.extend(items),
                Err(e) => found.failed.push(e),
            }
        } else if library::is_subtitle(path) {
            found.subtitles.push(uri);
        } else {
            found.items.push(Item::new(uri));
        }
    }
    found
}

/// Parallel library metadata worker: parses MP4, Matroska/WebM, and audio
/// files in pure Rust (milliseconds, zero decoder spawn) and falls back to
/// `Engine::parse` only for exotic container formats.
fn scan_metadata_worker(core: Arc<Shared>) {
    const EMIT_INTERVAL: Duration = Duration::from_millis(250);
    let file_sig = |p: &Path| -> Option<(u64, u128)> {
        let m = std::fs::metadata(p).ok()?;
        let t = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
        Some((m.len(), t))
    };
    loop {
        let uri = {
            let mut queue = core.meta_scanner.queue.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(uri) = queue.pop_front() {
                    break uri;
                }
                core.meta.lock().unwrap_or_else(|e| e.into_inner()).save();
                // Flush any coalesced UI update once the batch drains.
                if core.meta_scanner.pending_emit.swap(false, Ordering::AcqRel) {
                    *core.meta_scanner.last_emit.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                    core.emit("library://thumb", String::new());
                }
                queue = core.meta_scanner.wake.wait(queue).unwrap_or_else(|e| e.into_inner());
            }
        };
        if uri.contains("://") {
            continue;
        }
        core.meta_scanner.tried.lock().unwrap_or_else(|e| e.into_inner()).insert(uri.clone());
        let path = Path::new(&uri);
        let sig_before = file_sig(path);
        let tags = metadata_with_fallback(container::parse_metadata(path, &core.embedded_art_dir), || {
            core.engine.parse(&uri, 5000).map(|meta| without_file_name_title(meta, path))
        });
        // Skip committing if the file was modified/replaced mid-parse so stale tags
        // aren't stamped with the replacement file's mtime.
        if sig_before.is_some() && file_sig(path) != sig_before {
            continue;
        }
        // Remember failures too, so unreadable files aren't parsed on every scan.
        core.meta.lock().unwrap_or_else(|e| e.into_inner()).insert(&uri, tags.clone().unwrap_or_default());
        match tags {
            Ok(_) => {
                let should_emit = {
                    let mut last = core.meta_scanner.last_emit.lock().unwrap_or_else(|e| e.into_inner());
                    if last.is_none_or(|t| t.elapsed() >= EMIT_INTERVAL) {
                        *last = Some(Instant::now());
                        core.meta_scanner.pending_emit.store(false, Ordering::Release);
                        true
                    } else {
                        core.meta_scanner.pending_emit.store(true, Ordering::Release);
                        false
                    }
                };
                if should_emit {
                    core.emit("library://thumb", uri);
                }
            }
            Err(e) => eprintln!("revlc: metadata scan failed: {e}"),
        }
    }
}

/// Drops the title libVLC reports when a file has no title tag: the file's
/// name, with or without its extension.
fn without_file_name_title(mut meta: engine::MediaMeta, path: &Path) -> engine::MediaMeta {
    let names = [path.file_name(), path.file_stem()].map(|n| n.map(|n| n.to_string_lossy().into_owned()));
    if meta.title.as_ref().is_some_and(|t| names.iter().flatten().any(|n| n == t)) {
        meta.title = None;
    }
    meta
}

/// Prefers the pure-Rust metadata and falls back to libVLC when the format
/// isn't handled. Some containers don't record a duration (fragmented MP4
/// with a zero movie-header duration, MKV without Info/Duration), so libVLC
/// fills it in while the Rust tags and artwork are kept.
fn metadata_with_fallback(rust: Option<engine::MediaMeta>, vlc: impl FnOnce() -> Result<engine::MediaMeta, String>) -> Result<engine::MediaMeta, String> {
    match rust {
        None => vlc(),
        Some(mut meta) => {
            if meta.duration <= 0
                && let Ok(v) = vlc()
            {
                meta.duration = v.duration;
            }
            Ok(meta)
        }
    }
}

/// Generates library and resume thumbnails using a small pool of background
/// workers. Video frames wait while video plays so decoding never competes
/// with playback; artwork goes ahead of them meanwhile. Prefers the fast
/// hardware-assisted native keyframe extractor (`preview::extract_thumbnail`)
/// and falls back to serialized libVLC `vmem` only for unsupported formats.
fn make_thumbnails(core: Arc<Shared>) {
    const EMIT_INTERVAL: Duration = Duration::from_millis(1500);
    struct InFlightGuard {
        core: Arc<Shared>,
        key: PathBuf,
    }
    impl Drop for InFlightGuard {
        fn drop(&mut self) {
            let _queue = self.core.thumbs.queue.lock().unwrap_or_else(|e| e.into_inner());
            self.core.thumbs.in_flight.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.key);
            self.core.thumbs.wake.notify_all();
        }
    }
    #[cfg(target_os = "linux")]
    keyframes::lower_priority(unsafe { libc::syscall(libc::SYS_gettid) } as u32);
    loop {
        let (job, _in_flight_guard) = {
            let mut queue = core.thumbs.queue.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                let playing = core.any_playing();
                if let Some((job, key)) = core.thumbs.pop_next(&mut queue, playing) {
                    let guard = InFlightGuard { core: Arc::clone(&core), key };
                    break (job, guard);
                }
                // Flush any coalesced library thumbnail notification once idle.
                if core.thumbs.pending_emit.swap(false, Ordering::AcqRel) {
                    *core.thumbs.last_emit.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                    core.emit("library://thumb", String::new());
                }
                queue = if queue.is_empty() {
                    core.thumbs.wake.wait(queue).unwrap_or_else(|e| e.into_inner())
                } else {
                    // Only frames left while video plays, or duplicate target already in flight.
                    core.thumbs.wake.wait_timeout(queue, Duration::from_secs(1)).unwrap_or_else(|e| e.into_inner()).0
                };
            }
        };
        // Only real files can be read locally.
        if job.uri.contains("://") {
            continue;
        }
        // Deleted, or on a drive that isn't there: libVLC would wait 20 s for
        // a frame. Not counted as tried, for when the drive is back.
        if matches!(job.kind, JobKind::Frame(_)) && !Path::new(&job.uri).exists() {
            // Going missing while it waits for the libVLC worker, it frees that too.
            let _queue = core.thumbs.queue.lock().unwrap_or_else(|e| e.into_inner());
            if core.thumbs.needs_fallback.lock().unwrap_or_else(|e| e.into_inner()).remove(&job.out) {
                core.thumbs.fallback_busy.store(false, Ordering::Release);
            }
            continue;
        }
        core.thumbs.tried.lock().unwrap_or_else(|e| e.into_inner()).insert(job.key());
        let result = match job.kind {
            JobKind::Frame(at) => {
                #[cfg(any(target_os = "macos", windows))]
                {
                    let fallback = core.thumbs.needs_fallback.lock().unwrap_or_else(|e| e.into_inner()).contains(&job.out);
                    if fallback {
                        let result = {
                            let _guard = core.thumbs.fallback_lock.lock().unwrap_or_else(|e| e.into_inner());
                            core.engine.thumbnail(&job.uri, &job.out, at, 480)
                        };
                        let _queue = core.thumbs.queue.lock().unwrap_or_else(|e| e.into_inner());
                        core.thumbs.needs_fallback.lock().unwrap_or_else(|e| e.into_inner()).remove(&job.out);
                        core.thumbs.fallback_busy.store(false, Ordering::Release);
                        core.thumbs.wake.notify_all();
                        result
                    } else if preview::extract_thumbnail(Path::new(&job.uri), &job.out, at, 480).is_ok() {
                        Ok(())
                    } else {
                        // Back in the queue for the one libVLC worker; this
                        // worker goes on to the next job.
                        let mut queue = core.thumbs.queue.lock().unwrap_or_else(|e| e.into_inner());
                        core.thumbs.needs_fallback.lock().unwrap_or_else(|e| e.into_inner()).insert(job.out.clone());
                        queue.push_back(job);
                        continue;
                    }
                }
                #[cfg(not(any(target_os = "macos", windows)))]
                {
                    let _guard = core.thumbs.fallback_lock.lock().unwrap_or_else(|e| e.into_inner());
                    core.engine.thumbnail(&job.uri, &job.out, at, 480)
                }
            }
            JobKind::Art(src) => meta::resize_art(&src, &job.out, 360),
        };
        match result {
            Ok(()) => {
                if job.is_resume {
                    core.emit(
                        "history://thumb",
                        serde_json::json!({
                            "uri": job.uri,
                            "thumb": job.out.to_string_lossy(),
                        }),
                    );
                } else if job.replaced {
                    // Overwritten in place: tell the UI which specific URI to cache-bust.
                    core.emit("library://thumb", job.uri);
                } else {
                    let should_emit = {
                        let mut last = core.thumbs.last_emit.lock().unwrap_or_else(|e| e.into_inner());
                        if last.is_none_or(|t| t.elapsed() >= EMIT_INTERVAL) {
                            *last = Some(Instant::now());
                            core.thumbs.pending_emit.store(false, Ordering::Release);
                            true
                        } else {
                            core.thumbs.pending_emit.store(true, Ordering::Release);
                            false
                        }
                    };
                    if should_emit {
                        core.emit("library://thumb", String::new());
                    }
                }
            }
            Err(e) => eprintln!("revlc: library job failed: {e}"),
        }
    }
}

/// Turns engine events into UI events. Time updates are throttled so the
/// web view isn't woken more than a few times a second.
fn pump_events(core: Arc<Session>, rx: Receiver<EngineEvent>) {
    const TIME_INTERVAL: Duration = Duration::from_millis(250);
    const PROGRESS_INTERVAL: Duration = Duration::from_secs(5);
    /// When the next item is read ahead, in ms: this far into the current one
    /// (its own reading ahead comes first) or this close to its end.
    const PREPARE_AFTER: i64 = 60_000;
    const PREPARE_BEFORE_END: i64 = 30_000;

    let mut last_time_emit = Instant::now() - TIME_INTERVAL;
    let mut last_progress = Instant::now();
    let mut loop_jump: Option<Instant> = None;
    // The last media that got past its start. Some broken files end
    // without an error, having played nothing.
    let mut played = None;
    // The media whose streams are known, and whether libVLC could play any:
    // it only selects a sound or picture it has a decoder for. With none, the media still
    // ends without an error, and its clock may have moved.
    let mut streams: Option<(u64, bool)> = None;
    // How far the current media got (its generation and time), from the
    // times its updates carry: a seek into data a truncated file lacks ends
    // it early, which isn't watching it to the end.
    let mut reached: Option<(u64, i64)> = None;
    // How often libVLC couldn't reach a web server before the current media played.
    let mut unreached = 0;
    // The media whose end or error has been dealt with, so one that sends
    // both, in the same batch of events or apart, is dealt with once.
    let mut over = None;
    // The queue items that were over in a row without playing anything.
    let mut failed: Vec<usize> = Vec::new();
    // The media the queue moved on to by itself. Failures only add up while
    // it does: whatever the user starts next begins a fresh count.
    let mut chained = None;
    // The media whose successor has been read ahead.
    let mut prepared = None;
    // The media that started part-way, and where it was to start.
    let mut resumed = None;
    // The replaced file that started part-way, and where, until its length is
    // known.
    let mut replaced: Option<(u64, i64)> = None;
    // The link that's being opened.
    let mut watch = None;
    // The media whose reported title has been looked at.
    let mut titled = None;
    // Whether a new audio output may need this window's volume: from a new
    // file or audio track until a second after it starts playing (when it
    // did, once it has), since PulseAudio reports its stream's own volume
    // a little after that.
    let mut volume_due: Option<Option<Instant>> = Some(None);
    // The audio track last seen, so other tracks' changes don't count.
    let mut audio_track = None;
    while let Ok(first) = rx.recv() {
        volume_settled(&mut volume_due);
        // A new output gets this window's volume at once, before it plays much.
        if (volume_due.is_some() || first.kind == EventKind::AudioDevice)
            && matches!(first.kind, EventKind::AudioVolume | EventKind::AudioDevice | EventKind::EsAdded | EventKind::Playing)
        {
            core.restore_volume();
        }
        #[cfg(any(target_os = "macos", windows))]
        let signaled_first = core.label == roster::MAIN
            && matches!(first.kind, EventKind::Vout | EventKind::Error | EventKind::EndReached);
        #[cfg(any(target_os = "macos", windows))]
        if signaled_first {
            signal_direct_first_frame();
        }
        // Let bursts of events arrive together, except immediate playback/frame
        // transitions where 20 ms adds directly to perceived start/pause latency.
        if !matches!(first.kind, EventKind::Vout | EventKind::Playing | EventKind::Paused) {
            thread::sleep(Duration::from_millis(20));
        }
        let batch: Vec<EngineEvent> = std::iter::once(first).chain(rx.try_iter()).collect();
        let events: Vec<EventKind> = batch.iter().map(|e| e.kind).collect();
        let has = |ty: EventKind| events.contains(&ty);
        #[cfg(any(target_os = "macos", windows))]
        if !signaled_first
            && core.label == roster::MAIN
            && (has(EventKind::Vout) || has(EventKind::Error) || has(EventKind::EndReached))
        {
            signal_direct_first_frame();
        }
        // Ending or failing only counts for what's open now, not for
        // media replaced since (the user picked another item meanwhile).
        let mut transition = core.transition();
        let generation = core.engine.generation();
        let current = |ty: EventKind| batch.iter().any(|e| e.kind == ty && e.generation == generation);
        if current(EventKind::TimeChanged) && core.engine.time() > 0 {
            if played != Some(generation) {
                unreached = core.engine.unreached();
            }
            played = Some(generation);
            core.timed.store(generation, Ordering::Release);
            // Once it's where it was sent, it goes on from there.
            core.target();
        }
        for e in batch.iter().filter(|e| e.generation == generation) {
            match e.kind {
                EventKind::EsAdded if streams.is_none_or(|s| s.0 != generation) => streams = Some((generation, false)),
                EventKind::EsSelected if e.plays => streams = streams.map(|(g, used)| (g, used || g == generation)),
                _ => {}
            }
        }
        if let Some(time) = batch
            .iter()
            .filter(|e| e.kind == EventKind::TimeChanged && e.generation == generation && e.time >= 0)
            .map(|e| e.time)
            .next_back()
        {
            reached = Some((generation, time));
        }

        // Web pages and remote playlists end by expanding into what they hold:
        // one stream plays in place, several replace the entry in the queue.
        // Not once its error has been dealt with: what happens to it is decided once.
        let expansion = if current(EventKind::EndReached) && over != Some(generation) {
            core.engine.expand_subitems()
        } else {
            SubitemExpansion::None
        };
        // Before the queue moves on, so a finished item counts as finished.
        if matches!(expansion, SubitemExpansion::None) {
            core.quality().handle(&batch, &*core.engine);
        } else {
            let events: Vec<EngineEvent> = batch.iter().filter(|e| e.kind != EventKind::EndReached).copied().collect();
            core.quality().handle(&events, &*core.engine);
        }
        if current(EventKind::Opening) {
            watch = refused::watch(&core, generation);
            refused::watch_the_rest(&core, generation);
        }
        match expansion {
            SubitemExpansion::Followed => {
                if chained == Some(generation) {
                    chained = Some(core.engine.generation());
                }
                core.quality().followed(core.engine.generation());
                // Its media is new to libVLC: the delays start over.
                core.kept_reopened();
                if let Some(uri) = core.current_uri() {
                    core.set_resume(&uri);
                }
            }
            SubitemExpansion::Replace(subitems) => {
                core.quality().forget();
                match core.expand_current(subitems) {
                    Ok(()) if chained == Some(generation) => chained = Some(core.engine.generation()),
                    Ok(()) => {}
                    Err(e) => core.notice("error", e),
                }
            }
            SubitemExpansion::None if (current(EventKind::EndReached) || current(EventKind::Error)) && over != Some(generation) => {
                over = Some(generation);
                advanced::closed(&core.label);
                let mut trouble = None;
                let length = core.engine.length();
                let from = core.pending_seek().map(|seek| seek.ms).or(resumed.filter(|r: &(u64, i64)| r.0 == generation).map(|r| r.1));
                // A shorter file has taken its place, with nothing where it was
                // left: it plays from its start, which has no place to go to.
                let start_over = played != Some(generation) && !current(EventKind::Error) && length > 0 && from.is_some_and(|ms| ms >= length);
                let did_play = match streams.filter(|s| s.0 == generation) {
                    _ if start_over => false,
                    Some((_, false)) => false,
                    // Over before a time update, as short as it is.
                    Some(_) if (1..500).contains(&length) => true,
                    // In a part of the file that isn't there, only the clock runs.
                    _ => played == Some(generation) && !core.engine.stats().is_some_and(|s| s.nothing_came()),
                };
                // libVLC also says it's over when a server stops sending.
                let so_far = reached.filter(|r| r.0 == generation).map_or(0, |r| r.1);
                let broke_off = (length <= 0 || !history::reached_the_end(so_far, length))
                    && core.current_uri().is_some_and(|uri| {
                        webcache::lost(&uri) || web::is_http(&uri) && core.engine.unreached() > unreached
                    });
                if start_over {
                    if let Some(uri) = core.current_in_history() {
                        core.history().update(&uri, 0, length);
                        core.save_history();
                    }
                } else if did_play && !current(EventKind::Error) && !broke_off {
                    if let Some(uri) = core.current_in_history()
                        && history::reached_the_end(so_far, length)
                    {
                        core.history().finish(&uri, length);
                        core.save_history();
                    }
                } else {
                    // An error part-way keeps its place in the history, to resume from.
                    let dry = core.current_uri().is_some_and(|uri| extensions::torrent::is_torrent_url(&uri));
                    let there = reached.filter(|r| r.0 == generation).map(|r| r.1);
                    let at = if dry { core.place().or(there) } else if did_play { there } else { core.place() };
                    // Its extension may have other links to the same thing, so the
                    // player stays for one to be picked, and says so itself.
                    let link = core.current_uri().filter(|uri| !core.play_and_exit && extension_host::minds(&core, uri));
                    match link {
                        Some(uri) => {
                            messages::own(messages::Level::Error, &format!("Could not play {}", core.current_title()));
                            *core.failed_link() = Some(FailedLink { uri, at, why: None, link: true, played: did_play, missing: false });
                            extension_host::link_failed(&core);
                        }
                        None => {
                            let streams = streams.filter(|s| s.0 == generation).map(|s| s.1);
                            let formats = if streams == Some(false) { core.formats() } else { Vec::new() };
                            trouble = core.current_item().map(|item| (at, failure::Case { item, played: did_play, streams, formats }));
                        }
                    }
                    // One that never played at all doesn't belong there.
                    if !did_play && let Some(uri) = core.current_in_history() {
                        let before = core.played_before.lock().unwrap_or_else(|e| e.into_inner()).take();
                        if let Some((_, at)) = before.filter(|b| b.0 == uri) {
                            core.history().did_not_play(&uri, at);
                            core.save_history();
                        }
                        let forgotten = core.history().forget_unplayed(&uri);
                        if forgotten {
                            core.save_history();
                            core.emit("history://changed", ());
                        }
                    }
                }
                if did_play || chained != Some(generation) {
                    failed.clear();
                }
                if !did_play && !start_over && let Some(index) = core.playlist().current {
                    failed.push(index);
                }
                let stop_after_each = !start_over && core.settings().stop_after_each;
                let sleep_now = !start_over && std::mem::take(&mut core.sleep().after_item);
                // What someone chose to play says why it doesn't, rather than going on.
                let chosen = chained != Some(generation) && !core.play_and_exit;
                // Not what just failed again, and not round and round a queue where nothing plays.
                let next = if start_over {
                    core.playlist().current
                } else if core.failed_link().is_some() || (chosen && !did_play) {
                    None
                } else {
                    core.playlist().next_after(&failed)
                };
                // Like VLC's --play-and-exit: quit once there's nothing left to play.
                if core.play_and_exit && next.is_none() {
                    core.ui.exit(0);
                }
                if sleep_now || stop_after_each || next.is_none() {
                    core.kept_end();
                }
                if let Some((at, case)) = trouble {
                    // Not going on, the player stays on it to say why.
                    let stays = sleep_now || stop_after_each || next.is_none();
                    if stays {
                        // libVLC may still wait for more of a download.
                        if extensions::torrent::is_torrent_url(&case.item.uri) {
                            core.engine.stop();
                        }
                        let (uri, played) = (case.item.uri.clone(), case.played);
                        *core.failed_link() = Some(FailedLink { uri, at, why: None, link: false, played, missing: false });
                        core.emit_state();
                    }
                    core.explain(case, watch.take().filter(|w| w.generation == generation), stays);
                }
                if sleep_now {
                    core.active_playback.store(false, Ordering::Release);
                    core.scrub_cancel();
                    core.subsync_reset(true);
                    core.thumbs.wake.notify_all();
                    core.ui.set_window_memory_low(&core.label, true);
                    core.notice("info", "Sleep timer: stopped after this item");
                } else if !stop_after_each && let Some(index) = next {
                    // Let go of while looking for its subtitle files: something
                    // else may be opened, or playback stopped, meanwhile.
                    drop(transition);
                    let beside = core.look_beside_index(index);
                    transition = core.transition();
                    let same = core.engine.generation() == generation && !core.is_closing();
                    match same.then(|| core.play_index_locked(index, beside)) {
                        None => {}
                        Some(Ok(())) => chained = Some(core.engine.generation()),
                        Some(Err(e)) => {
                            core.active_playback.store(false, Ordering::Release);
                            core.ui.set_window_memory_low(&core.label, true);
                            core.notice("error", e);
                        }
                    }
                } else {
                    core.active_playback.store(false, Ordering::Release);
                    core.scrub_cancel();
                    core.subsync_reset(true);
                    core.thumbs.wake.notify_all();
                    core.ui.set_window_memory_low(&core.label, true);
                }
            }
            SubitemExpansion::None => {}
        }
        // Something else was opened above: the rest of this batch belongs to
        // what was open before, so it mustn't touch the new media's resume point.
        let moved_on = core.engine.generation() != generation;
        if current(EventKind::Playing) && !moved_on {
            core.kept_playing();
        }
        // The resume point belongs to what's open now: only its own start
        // may use it, and before anything else can be opened.
        if current(EventKind::Playing) && !moved_on {
            // Held until it's sent there, so that where the user sends it comes after.
            let mut resume = core.resume.lock().unwrap_or_else(|e| e.into_inner());
            let pending = resume.take();
            if let Some(PendingSeek { ms, opened_there, asked, .. }) = pending {
                resumed = Some((generation, ms));
                *core.sent.lock().unwrap_or_else(|e| e.into_inner()) = Some(Sent { ms, until: Instant::now() + SEEK_WITHIN, asked });
                if !opened_there {
                    core.engine.set_time(ms);
                }
            }
            drop(resume);
            if let Some(PendingSeek { ms, announce: true, .. }) = pending {
                if core.replaced() {
                    replaced = Some((generation, ms));
                } else {
                    core.notice("osd", format!("Resuming from {}", format_time(ms)));
                }
            }
        }
        // Where the file before it was left can be right at this one's end.
        if let Some((_, ms)) = replaced.filter(|r| r.0 == generation && !moved_on)
            && let length @ 1.. = core.engine.length()
        {
            replaced = None;
            if history::worth_resuming(ms, length) {
                core.notice("osd", format!("Resuming from {}", format_time(ms)));
            } else if ms < length {
                let mut sent = core.sent.lock().unwrap_or_else(|e| e.into_inner());
                // Unless the user has sent it elsewhere.
                if !sent.is_some_and(|sent| sent.asked) {
                    *sent = Some(Sent { ms: 0, until: Instant::now() + SEEK_WITHIN, asked: false });
                    core.engine.set_time(0);
                }
            }
        }
        drop(transition);
        if (has(EventKind::Opening) || has(EventKind::Buffering) || has(EventKind::Playing) || has(EventKind::Paused))
            && matches!(core.engine.state(), State::Opening | State::Buffering | State::Playing | State::Paused)
        {
            core.active_playback.store(true, Ordering::Release);
        }
        if has(EventKind::Playing) {
            let settings = core.settings().clone();
            let effects = core.effects().clone();
            core.engine.on_playing(&settings, &effects);
        }
        if has(EventKind::Vout) || has(EventKind::EsSelected) {
            core.picture_changed(has(EventKind::Vout));
        }
        if has(EventKind::Opening) {
            volume_due = Some(None);
            audio_track = None;
        }
        // A new stream on the output, which PulseAudio may start at
        // another window's volume.
        if has(EventKind::AudioDevice) {
            volume_due = Some(None);
        }
        if [EventKind::EsAdded, EventKind::EsDeleted, EventKind::EsSelected].iter().any(|&e| has(e)) {
            let current = core.engine.tracks().audio_current;
            if audio_track.replace(current) != Some(current) {
                volume_due = Some(None);
            }
        }
        volume_settled(&mut volume_due);
        if let Some(playing_since) = volume_due
            && [EventKind::Playing, EventKind::AudioVolume, EventKind::AudioDevice, EventKind::EsAdded, EventKind::TimeChanged]
                .iter()
                .any(|&e| has(e))
            && core.restore_volume()
            && playing_since.is_none()
            && matches!(core.engine.state(), State::Playing | State::Paused)
        {
            volume_due = Some(Some(Instant::now()));
        }
        if has(EventKind::Paused) {
            core.watch_output();
            core.save_progress(true);
        }
        if has(EventKind::TimeChanged) {
            if perf::enabled()
                && last_progress.elapsed() >= PROGRESS_INTERVAL
                && let Some(st) = core.engine.stats()
            {
                perf::mark(
                    "playback_stats",
                    None,
                    serde_json::json!({
                        "label": core.label,
                        "time_ms": core.engine.time(),
                        "displayed": st.displayed_pictures,
                        "lost": st.lost_pictures,
                        "decoded_video": st.decoded_video,
                        "decoded_audio": st.decoded_audio,
                        "demux_bitrate": st.demux_bitrate,
                        "read_bytes": st.read_bytes,
                    }),
                );
            }
            // A–B loop: back to A whenever playback passes B. Time events
            // can lag a seek, so jump once until we're back before B.
            if let (Some(a), Some(b)) = *core.ab_loop() {
                let time = core.engine.time();
                if time < b {
                    loop_jump = None;
                } else if loop_jump.is_none_or(|at| at.elapsed() > Duration::from_secs(1)) {
                    core.seeking(a, "loop");
                    core.engine.set_time(a);
                    loop_jump = Some(Instant::now());
                }
            }
        }
        // Once it's being watched, or soon over: not while flicking through the queue.
        if prepared != Some(generation) && current(EventKind::TimeChanged) && !moved_on {
            let (time, length) = (core.engine.time(), core.engine.length());
            if time >= PREPARE_AFTER || (length > 0 && length - time <= PREPARE_BEFORE_END) {
                prepared = Some(generation);
                core.prepare_next();
            }
        }
        if has(EventKind::TimeChanged) && !moved_on && last_progress.elapsed() >= PROGRESS_INTERVAL {
            last_progress = Instant::now();
            // Windows takes a while to list its devices.
            if cfg!(target_os = "macos") {
                core.watch_output();
            }
            core.kept_save();
            if let Some(time) = core.place_to_save() {
                core.save_place(time);
            }
        }
        if [EventKind::Playing, EventKind::LengthChanged, EventKind::MediaChanged, EventKind::TitleChanged].iter().any(|&e| has(e)) {
            core.emit_chapters();
        }
        // The title the engine reports for what's open, once it has one. It
        // can come after the start of playback, and when depends on timing,
        // so it's looked for until found: otherwise two windows playing the
        // same file could end up with different titles.
        let mut title_changed = false;
        let wants_title = has(EventKind::Playing)
            || ([EventKind::LengthChanged, EventKind::MediaChanged, EventKind::TitleChanged, EventKind::TimeChanged]
                .iter()
                .any(|&e| has(e))
                && titled != Some(generation));
        if wants_title && let Some(title) = core.engine.media_title() {
            titled = Some(generation);
            // A stream without one reports the end of its address, password,
            // query and all, which can hold a token.
            let title = match core.current_uri() {
                Some(uri) if uri.contains("://") && (uri.ends_with(&title) || playlist::percent_decode(&uri).ends_with(&title)) => playlist::title_for(&uri),
                _ => title,
            };
            let title = core.better_title(title);
            let title_delta = {
                let mut playlist = core.playlist();
                match playlist.current.and_then(|i| playlist.items.get_mut(i).map(|item| (i, item))) {
                    Some((index, item)) if item.title != title => {
                        item.title = title.clone();
                        let base = core.playlist_rev.fetch_add(1, Ordering::AcqRel);
                        Some(PlaylistDelta::Title { base, rev: base + 1, index, title: title.clone() })
                    }
                    _ => None,
                }
            };
            if let Some(uri) = core.current_in_history() {
                // The history can have an older one than the queue.
                let mut history = core.history();
                if history.title(&uri).is_some_and(|t| t != title) {
                    history.set_title(&uri, &title);
                }
            }
            if let Some(delta) = title_delta {
                core.emit_playlist_delta(delta);
                title_changed = true;
            }
        }
        if current(EventKind::Playing) || has(EventKind::EsAdded) || has(EventKind::EsSelected) {
            core.restore_tracks(current(EventKind::Playing));
            if !moved_on && matches!(core.engine.state(), State::Playing | State::Paused) {
                core.maybe_auto_sync_current();
            }
        }
        if [EventKind::Playing, EventKind::Vout, EventKind::EsAdded, EventKind::EsDeleted, EventKind::EsSelected]
            .iter()
            .any(|&e| has(e))
        {
            core.emit_tracks();
        }

        core.engine.update_visualisation();
        extension_host::player_events(&core, &events, title_changed);

        // Time and buffering progress arrive many times a second; throttle
        // them, but always send the moment buffering finishes.
        let minor = events.iter().all(|&e| e == EventKind::TimeChanged || e == EventKind::Buffering)
            && !(has(EventKind::Buffering) && core.engine.buffering() >= 100.0);
        if !minor || last_time_emit.elapsed() >= TIME_INTERVAL {
            core.emit_state();
            last_time_emit = Instant::now();
        }
    }
}

type Res = Result<(), String>;

/// Ends the second after playback started in which a new audio output is
/// held to the window's volume (see [`pump_events`]), paused or not.
fn volume_settled(due: &mut Option<Option<Instant>>) {
    if let Some(Some(at)) = *due
        && at.elapsed() >= Duration::from_secs(1)
    {
        *due = None;
    }
}

fn format_time(ms: i64) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[tauri::command]
async fn snapshot(player: Player) -> Result<Snapshot, String> {
    perf::mark("cmd_snapshot", None, serde_json::Value::Null);
    if let Err(e) = player.core() {
        let e = player.shared.as_ref().err().cloned().unwrap_or(e);
        return Ok(Snapshot {
            state: None,
            tracks: None,
            playlist: None,
            playlist_rev: 0,
            chapters: Vec::new(),
            titles: Vec::new(),
            bookmarks: Vec::new(),
            effects: Effects::default(),
            kept: None,
            picture: None,
            sub_sync: subsync::SubSyncStatus::Idle,
            start_fullscreen: false,
            engine: Err(e),
            early: Early::default(),
            settings: None,
        });
    }
    // Discs can take a while to list their titles and chapters.
    off_main(player, |core| {
        let bookmarks = core.current_bookmarks();
        let (playlist, playlist_rev) = {
            let p = core.playlist();
            (p.clone(), core.playlist_rev.load(Ordering::Acquire))
        };
        Snapshot {
            bookmarks,
            state: Some(core.state()),
            tracks: Some(core.tracks()),
            playlist: Some(playlist),
            playlist_rev,
            chapters: core.engine.chapters(),
            titles: core.engine.titles(),
            effects: core.effects().clone(),
            kept: Some(core.kept_view()),
            picture: Some(core.picture_shown()),
            sub_sync: core.subsync_status(),
            start_fullscreen: core.start_fullscreen,
            engine: Ok(core.engine.name_and_version()),
            early: core.early().take().unwrap_or_default(),
            settings: Some(core.settings().clone()),
        }
    })
    .await
}

#[tauri::command]
fn playlist_snapshot(player: Player) -> Result<PlaylistSnapshot, String> {
    let core = player.core()?;
    let playlist = core.playlist();
    let rev = core.playlist_rev.load(Ordering::Acquire);
    Ok(PlaylistSnapshot { rev, playlist: playlist.clone() })
}

/// Seek bar preview frames of what's playing: one every `step` ms through
/// the whole video, frame `k` being the file `{prefix}{k}.jpg`.
#[derive(Clone, Serialize)]
struct ScrubInfo {
    /// Tells this run's events from an earlier one's.
    run: u64,
    prefix: String,
    step: i64,
    /// The frames that exist already.
    ready: Vec<i64>,
}

/// The preview frames of one run: frame `k` of `count`, `step` ms apart, is
/// stored in [`Core::scrub_cache`] and served over `scrub://` at `{prefix}{k}.jpg`.
#[derive(Clone)]
struct ScrubGrid {
    run: u64,
    uri: Arc<String>,
    length: i64,
    /// The selected video track, by position among the video tracks.
    track: usize,
    /// Whether libVLC may make frames: only when the file has one video
    /// stream. Its thumbnail player decodes the file's default stream, which
    /// needn't be the first or the selected one, and can't be told otherwise.
    libvlc: bool,
    step: i64,
    count: i64,
    /// The frames still to make with libVLC fallback.
    queue: Arc<Mutex<VecDeque<ScrubJob>>>,
}

/// What previews are made from: the current video's URI and length, the
/// selected video track by position among its video streams (the way FFmpeg's
/// `0:V:n` counts them; libVLC's track ids aren't stream numbers), and how many
/// video streams it has.
struct ScrubSource {
    uri: String,
    length: i64,
    track: usize,
    streams: usize,
}

/// A frame to make via libVLC fallback: how far in, its slot number, and
/// whether to force an exact decode.
struct ScrubJob {
    at: i64,
    k: i64,
    /// Exact whatever the plan: a redo of a frame that repeated its neighbour.
    exact: bool,
}

/// Moves the jobs for slots `from..=to` to the front, the middle first.
fn scrub_first(queue: &Mutex<VecDeque<ScrubJob>>, from: i64, to: i64) {
    let (from, to) = (from.min(to), from.max(to));
    let mid = (from + to) / 2;
    let mut queue = queue.lock().unwrap_or_else(|e| e.into_inner());
    let (mut wanted, rest): (Vec<ScrubJob>, Vec<ScrubJob>) = queue.drain(..).partition(|j| (from..=to).contains(&j.k));
    wanted.sort_by_key(|j| (j.k - mid).abs());
    queue.extend(wanted);
    queue.extend(rest);
}

impl Session {
    /// What previews are made from, if they can be. See [`ScrubSource`].
    fn scrub_source(&self) -> Option<ScrubSource> {
        let uri = self.current_uri()?;
        let length = self.engine.length();
        let ok = self.settings().seekbar_preview && length > 0 && self.engine.has_video() && self.engine.seekable();
        if !ok {
            return None;
        }
        // Local files, and video files on the web: not live streams (RTSP,
        // HLS and so on), which can't be read ahead of playback.
        if uri.contains("://") {
            // Only the native decoders (Windows, macOS) make them: the
            // fallbacks would download all of it alongside playback.
            // Skip loopback torrent streams so keyframe reads don't compete
            // with sequential playback or trigger false buffering indicators.
            if !cfg!(any(windows, target_os = "macos"))
                || !scrub::previewable_url(&uri)
                || extensions::torrent::is_torrent_url(&uri)
            {
                return None;
            }
        } else if !Path::new(&uri).is_file() {
            return None;
        }
        let current = self.engine.video_track();
        let tracks: Vec<i32> = self.engine.video_tracks().iter().map(|t| t.id).filter(|&id| id >= 0).collect();
        let track = tracks.iter().position(|&id| id == current).unwrap_or(0);
        Some(ScrubSource { uri, length, track, streams: tracks.len() })
    }

    /// Ends the current preview run immediately: signals cancellation, wakes
    /// any waiting warm-session coordinator, kills any running FFmpeg fallback
    /// children, clears pending queues, and drops cached frames from memory.
    fn scrub_cancel(&self) {
        let _guard = self.scrub_lock.lock().unwrap_or_else(|e| e.into_inner());
        let had = self.scrub_priority.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        let (next, _) = self.scrub_cancel_locked();
        // The seek bar keeps them while the mini player hides it.
        if had {
            self.emit("player://scrub-failed", serde_json::json!({ "run": next - 1 }));
        }
    }

    fn scrub_cancel_locked(&self) -> (u64, Arc<keyframes::CancelToken>) {
        let next_run = self.scrub_run.fetch_add(1, Ordering::SeqCst) + 1;
        let next_token = keyframes::CancelToken::new();
        let prev = std::mem::replace(
            &mut *self.scrub_cancel_token.lock().unwrap_or_else(|e| e.into_inner()),
            Arc::clone(&next_token),
        );
        prev.cancel();
        if let Some(priority) = self.scrub_priority.lock().unwrap_or_else(|e| e.into_inner()).take() {
            priority.cancel();
        }
        if let Some(active) = self.scrub_active.lock().unwrap_or_else(|e| e.into_inner()).take() {
            active.focus_cancel.lock().unwrap_or_else(|e| e.into_inner()).cancel();
        }
        self.scrub_jobs.lock().unwrap_or_else(|e| e.into_inner()).lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.scrub_cache.reset_for_run(next_run);
        // Acquire the condvar mutex before notifying so a waiter checking the
        // predicate cannot miss the wakeup.
        let _active_lock = self.scrub_passes_active.0.lock().unwrap_or_else(|e| e.into_inner());
        self.scrub_passes_active.1.notify_all();
        (next_run, next_token)
    }

    /// Starts making seek-bar preview frames for the current video into the
    /// bounded in-memory [`preview::cache::ScrubCache`], served via `scrub://`.
    /// Prefers a warm native hardware decode session (VideoToolbox on macOS,
    /// Media Foundation + D3D11VA on Windows) with instant hover prioritization,
    /// falling back to optional system `ffmpeg` on PATH or libVLC for exotic formats.
    fn scrub_prepare(self: &Arc<Self>) -> Option<ScrubInfo> {
        let _guard = self.scrub_lock.lock().unwrap_or_else(|e| e.into_inner());
        let (run, cancel) = self.scrub_cancel_locked();
        let ScrubSource { uri, length, track, streams } = self.scrub_source()?;
        let step = scrub::step(length);
        let count = ((length - 1) / step + 1).clamp(1, scrub::MAX_SLOTS);
        let prefix = preview::scrub_url_prefix(run);
        let queue = Arc::default();
        *self.scrub_jobs.lock().unwrap_or_else(|e| e.into_inner()) = Arc::clone(&queue);
        let priority = preview::PriorityQueue::new(count);
        *self.scrub_priority.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&priority));
        let libvlc = streams <= 1;
        let grid = ScrubGrid { run, uri: Arc::new(uri), length, track, libvlc, step, count, queue };
        let core = self.clone();
        let _ = thread::Builder::new().name("scrub-preview".into()).spawn(move || {
            core.scrub_coordinate(grid, priority, cancel);
        });
        Some(ScrubInfo { run, prefix, step, ready: Vec::new() })
    }

    /// Tells the UI preview frame `k` is made; false if the run has ended.
    fn scrub_made(&self, grid: &ScrubGrid, k: i64) -> bool {
        if self.scrub_run.load(Ordering::SeqCst) != grid.run {
            return false;
        }
        self.emit("player://scrub", serde_json::json!({ "run": grid.run, "k": k }));
        true
    }

    /// Stores a decoded JPEG into the bounded in-memory LRU cache if not yet
    /// present for this run, and notifies the UI.
    fn scrub_store_frame(&self, grid: &ScrubGrid, made: &Mutex<HashSet<i64>>, k: i64, jpeg: Vec<u8>) -> bool {
        if self.scrub_run.load(Ordering::SeqCst) != grid.run {
            return false;
        }
        if !made.lock().unwrap_or_else(|e| e.into_inner()).insert(k) {
            return self.scrub_run.load(Ordering::SeqCst) == grid.run;
        }
        if !self.scrub_cache.insert_if_active(grid.run, k, jpeg) {
            return false;
        }
        self.scrub_made(grid, k)
    }

    /// Single bounded preview coordinator per active run:
    /// 1. Tries a warm native OS hardware decoder (`WarmSession`) using our
    ///    pure-Rust MP4/MKV/WebM keyframe index (works across all video tracks).
    /// 2. Falls back to optional system `ffmpeg` on PATH if installed (for
    ///    exotic containers/codecs, Linux, or mid-video decoder failures).
    /// 3. Falls back to `Engine::thumbnail_at` (single-video-track files only).
    fn scrub_coordinate(
        self: Arc<Self>,
        grid: ScrubGrid,
        priority: Arc<preview::PriorityQueue>,
        cancel: Arc<keyframes::CancelToken>,
    ) {
        // Bound active preview runs to 1 across rapid track/video switches.
        // Not a web video's: one whose server stops answering can wait 20 s
        // for it, doing nothing, and would hold up the next video's previews.
        let web = grid.uri.contains("://");
        if !web {
            let (lock, cvar) = &*self.scrub_passes_active;
            let mut active = lock.lock().unwrap_or_else(|e| e.into_inner());
            while *active >= 1 {
                if cancel.is_cancelled() || priority.is_cancelled() || self.scrub_run.load(Ordering::SeqCst) != grid.run {
                    return;
                }
                active = cvar.wait(active).unwrap_or_else(|e| e.into_inner());
            }
            if cancel.is_cancelled() || priority.is_cancelled() || self.scrub_run.load(Ordering::SeqCst) != grid.run {
                return;
            }
            *active += 1;
        }
        struct PassGuard(Arc<(Mutex<usize>, Condvar)>);
        impl Drop for PassGuard {
            fn drop(&mut self) {
                let (lock, cvar) = &*self.0;
                let mut active = lock.lock().unwrap_or_else(|e| e.into_inner());
                *active = active.saturating_sub(1);
                cvar.notify_all();
            }
        }
        let _guard = (!web).then(|| PassGuard(Arc::clone(&self.scrub_passes_active)));
        background_priority();

        // Primary path: warm OS hardware decoder session (zero subprocesses, zero disk I/O).
        let mut succeeded: HashSet<i64> = HashSet::new();
        let mut need_fallback = true;
        let sp_scrub = perf::Span::start("scrub_warm_session_total");
        let sp_open = perf::Span::start("scrub_warm_session_open");
        let need = {
            let priority = Arc::clone(&priority);
            Arc::new(move || priority.need())
        };
        if let Ok(mut session) = preview::WarmSession::open_uri(&grid.uri, grid.track, need) {
            sp_open.end();
            let mut consecutive_errors = 0usize;
            let mut aborted_by_errors = false;
            let mut logged_first = false;
            while let Some(k) = priority.pop_next() {
                if cancel.is_cancelled() || self.scrub_run.load(Ordering::SeqCst) != grid.run {
                    return;
                }
                let target_ms = scrub::time_at(grid.length, grid.step, k);
                if !session.covers(target_ms) {
                    continue;
                }
                match session.decode_nearest(target_ms, scrub::WIDTH) {
                    Ok((_, jpeg)) => {
                        consecutive_errors = 0;
                        if !logged_first {
                            logged_first = true;
                            perf::mark("scrub_first_frame", None, serde_json::json!({ "run": grid.run, "k": k }));
                        }
                        if !self.scrub_cache.insert_if_active(grid.run, k, jpeg) {
                            return;
                        }
                        succeeded.insert(k);
                        if !self.scrub_made(&grid, k) {
                            return;
                        }
                    }
                    Err(_) => {
                        consecutive_errors += 1;
                        if consecutive_errors >= 5 {
                            aborted_by_errors = true;
                            break;
                        }
                    }
                }
            }
            // Complete unless we aborted on sustained errors or produced nothing at all.
            if !aborted_by_errors && !succeeded.is_empty() {
                need_fallback = false;
            }
            sp_scrub.end_with(serde_json::json!({ "run": grid.run, "frames": succeeded.len(), "count": grid.count }));
        } else {
            sp_open.end_with(serde_json::json!({ "ok": false }));
        }

        if !need_fallback || cancel.is_cancelled() || self.scrub_run.load(Ordering::SeqCst) != grid.run {
            return;
        }
        // A video on the web gets previews only from the keyframes read
        // above: FFmpeg and libVLC would download all of it (more than once,
        // in parallel) alongside playback.
        if grid.uri.contains("://") {
            if succeeded.is_empty() {
                // None at all (no range support, a codec the decoders don't
                // know): the seek bar goes back to showing just the time.
                self.emit("player://scrub-failed", serde_json::json!({ "run": grid.run }));
            }
            return;
        }

        // Past where a truncated file's data runs out there's nothing to show
        // (or play): count those slots as done so no fallback fills them.
        let data_end = container::index_video(Path::new(&*grid.uri))
            .ok()
            .and_then(|m| m.video_tracks.get(grid.track).and_then(|t| t.data_end_ms));
        if let Some(end) = data_end {
            succeeded.extend((0..grid.count).filter(|&k| scrub::time_at(grid.length, grid.step, k) >= end));
        }

        // Fallback 1: system `ffmpeg` on PATH (exotic containers/codecs, Linux, or mid-stream error).
        if let Some(ffmpeg) = keyframes::ffmpeg() {
            self.scrub_pass_ffmpeg(grid, &ffmpeg, succeeded, cancel);
        } else if grid.libvlc {
            // Fallback 2: libVLC thumbnail player (only safe when there is 1 video stream).
            self.scrub_fill(grid, &succeeded, cancel);
        }
    }

    /// Fallback keyframe pass via system FFmpeg, writing decoded JPEGs straight
    /// into the bounded in-memory `ScrubCache`.
    fn scrub_pass_ffmpeg(
        self: Arc<Self>,
        grid: ScrubGrid,
        ffmpeg: &Path,
        have: HashSet<i64>,
        cancel: Arc<keyframes::CancelToken>,
    ) {
        let accel = keyframes::accel_cancelable(ffmpeg, &grid.uri, grid.track, scrub::WIDTH, &cancel);
        if cancel.is_cancelled() || self.scrub_run.load(Ordering::SeqCst) != grid.run {
            return;
        }
        let parts = if accel.gpu() { 4 } else { thread::available_parallelism().map_or(2, |n| n.get() / 2).max(1) as i64 };
        let span = grid.length / parts + 1;
        let made = Arc::new(Mutex::new(have));
        let active_state = Arc::new(ScrubActive {
            grid: grid.clone(),
            ffmpeg: ffmpeg.to_path_buf(),
            accel: accel.clone(),
            made: Arc::clone(&made),
            focus_cancel: Mutex::new(keyframes::CancelToken::new()),
            focus_in_flight: AtomicUsize::new(0),
        });
        *self.scrub_active.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&active_state));

        let passes: Vec<_> = (0..parts)
            .map(|part| {
                let (core, grid, made, accel, ffmpeg, cancel) = (
                    self.clone(),
                    grid.clone(),
                    made.clone(),
                    accel.clone(),
                    ffmpeg.to_path_buf(),
                    Arc::clone(&cancel),
                );
                thread::spawn(move || {
                    keyframes::pass_cancelable(&ffmpeg, &grid.uri, grid.track, &accel, part * span, span, scrub::WIDTH, &cancel, |at, jpeg| {
                        let k = ((at + grid.step / 2) / grid.step).clamp(0, grid.count - 1);
                        core.scrub_store_frame(&grid, &made, k, jpeg)
                    })
                })
            })
            .collect();
        for pass in passes {
            if let Ok(Err(e)) = pass.join() {
                eprintln!("revlc: keyframe pass failed: {e}");
            }
        }
        // Cancel any in-flight focus child and clear active focus state cleanly.
        active_state.focus_cancel.lock().unwrap_or_else(|e| e.into_inner()).cancel();
        {
            let mut slot = self.scrub_active.lock().unwrap_or_else(|e| e.into_inner());
            if slot.as_ref().is_some_and(|a| Arc::ptr_eq(a, &active_state)) {
                *slot = None;
            }
        }
        if !cancel.is_cancelled() && self.scrub_run.load(Ordering::SeqCst) == grid.run && grid.libvlc {
            let made = made.lock().unwrap_or_else(|e| e.into_inner()).clone();
            self.scrub_fill(grid, &made, cancel);
        }
    }

    /// Fallback frame generator using `Engine::thumbnail_at` when neither the
    /// native hardware previewer nor system FFmpeg could handle the file.
    /// Joins all worker threads before returning so the coordinator's active
    /// permit stays held until every worker has exited.
    fn scrub_fill(self: &Arc<Self>, grid: ScrubGrid, have: &HashSet<i64>, cancel: Arc<keyframes::CancelToken>) {
        const WORKERS: usize = 4;
        *grid.queue.lock().unwrap_or_else(|e| e.into_inner()) = scrub::order(grid.count as usize)
            .into_iter()
            .map(|k| k as i64)
            .filter(|k| !have.contains(k))
            .map(|k| ScrubJob { at: scrub::time_at(grid.length, grid.step, k), k, exact: false })
            .collect();
        // Pointed at before this queue was there: that spot goes first.
        let asked = self.scrub_priority.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|p| p.asked());
        if let Some((from, to)) = asked {
            scrub_first(&grid.queue, from, to);
        }
        let plan = Arc::new(scrub::Plan::new());
        let mut workers = Vec::with_capacity(WORKERS);
        for worker_id in 0..WORKERS {
            let (core, grid, plan, cancel) = (self.clone(), grid.clone(), plan.clone(), Arc::clone(&cancel));
            if let Ok(handle) = thread::Builder::new().name("scrub".into()).spawn(move || {
                background_priority();
                loop {
                    if cancel.is_cancelled() || core.scrub_run.load(Ordering::SeqCst) != grid.run {
                        return;
                    }
                    let Some(job) = grid.queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front() else { return };
                    // Runs are numbered per window, so the window is in the name too.
                    let tmp = std::env::temp_dir().join(format!(
                        "revlc-scrub-{}-{}-{}-{}-{worker_id}.jpg",
                        std::process::id(),
                        core.label,
                        grid.run,
                        job.k
                    ));
                    let exact = job.exact || !plan.keyframes();
                    let began = Instant::now();
                    let decoded = core.engine.thumbnail_at(&grid.uri, &tmp, job.at, scrub::WIDTH, exact);
                    let bytes = if decoded.is_ok() { std::fs::read(&tmp).ok() } else { None };
                    let _ = std::fs::remove_file(&tmp);
                    if let Some(jpeg) = bytes
                        && !cancel.is_cancelled()
                        && core.scrub_run.load(Ordering::SeqCst) == grid.run
                    {
                        if exact && !job.exact {
                            plan.exact_took(began.elapsed());
                        }
                        if !exact {
                            let redo = [(job.k - 1, job.k), (job.k + 1, job.k + 1)]
                                .into_iter()
                                .find(|&(other, _)| {
                                    other >= 0
                                        && core
                                            .scrub_cache
                                            .get(grid.run, other)
                                            .is_some_and(|prev| scrub::same_picture_bytes(&jpeg, &prev))
                                })
                                .map(|(_, later)| later);
                            if let Some(k) = redo {
                                let job = ScrubJob { at: scrub::time_at(grid.length, grid.step, k), k, exact: true };
                                grid.queue.lock().unwrap_or_else(|e| e.into_inner()).push_back(job);
                            }
                        }
                        if !core.scrub_cache.insert_if_active(grid.run, job.k, jpeg) {
                            return;
                        }
                        if !core.scrub_made(&grid, job.k) {
                            return;
                        }
                    }
                }
            }) {
                workers.push(handle);
            }
        }
        for w in workers {
            let _ = w.join();
        }
    }

    /// Moves the frames `from..=to` still to make to the front of the queue,
    /// the middle first: they're what the user is looking at. For the warm
    /// native decoder this reorders its priority queue immediately with zero
    /// subprocesses; for an active FFmpeg fallback pass it also triggers a
    /// bounded focused decode.
    fn scrub_focus(self: &Arc<Self>, from: i64, to: i64) {
        if let Some(priority) = self.scrub_priority.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            priority.prioritize(from, to);
        }

        let (from, to) = (from.min(to), from.max(to));
        let queue = Arc::clone(&self.scrub_jobs.lock().unwrap_or_else(|e| e.into_inner()));
        scrub_first(&queue, from, to);

        // Immediate hover priority during an active FFmpeg fallback pass.
        let active = self.scrub_active.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(active) = active else { return };
        if self.scrub_run.load(Ordering::SeqCst) != active.grid.run {
            return;
        }
        let lo = from.clamp(0, active.grid.count - 1);
        let hi = to.clamp(0, active.grid.count - 1);
        {
            let made = active.made.lock().unwrap_or_else(|e| e.into_inner());
            if (lo..=hi).all(|k| made.contains(&k)) {
                return;
            }
        }
        let focus_token = keyframes::CancelToken::new();
        {
            let mut slot = active.focus_cancel.lock().unwrap_or_else(|e| e.into_inner());
            slot.cancel();
            *slot = Arc::clone(&focus_token);
        }
        if active.focus_in_flight.fetch_add(1, Ordering::AcqRel) >= 2 {
            active.focus_in_flight.fetch_sub(1, Ordering::AcqRel);
            return;
        }
        let start_ms = (lo * active.grid.step).saturating_sub(active.grid.step).max(0);
        let len_ms = ((hi - lo + 3) * active.grid.step).min(active.grid.length - start_ms).max(active.grid.step);
        let core = self.clone();
        let _ = thread::Builder::new().name("scrub-focus".into()).spawn(move || {
            let _ = keyframes::pass_cancelable(
                &active.ffmpeg,
                &active.grid.uri,
                active.grid.track,
                &active.accel,
                start_ms,
                len_ms,
                scrub::WIDTH,
                &focus_token,
                |at, jpeg| {
                    let k = ((at + active.grid.step / 2) / active.grid.step).clamp(0, active.grid.count - 1);
                    core.scrub_store_frame(&active.grid, &active.made, k, jpeg)
                },
            );
            active.focus_in_flight.fetch_sub(1, Ordering::AcqRel);
        });
    }
}

#[tauri::command]
fn perf_mark(phase: String, detail: Option<serde_json::Value>) {
    perf::mark(&phase, None, detail.unwrap_or(serde_json::Value::Null));
}

#[tauri::command]
async fn scrub_prepare(player: Player) -> Result<Option<ScrubInfo>, String> {
    let core = player.core()?.clone();
    tauri::async_runtime::spawn_blocking(move || core.scrub_prepare()).await.map_err(|e| e.to_string())
}

#[tauri::command]
fn scrub_cancel(player: Player) -> Res {
    player.core()?.scrub_cancel();
    Ok(())
}

#[tauri::command]
fn scrub_focus(player: Player, from: i64, to: i64) -> Res {
    player.core()?.scrub_focus(from, to);
    Ok(())
}

/// Lowers the calling thread's priority, so preview frames give way to
/// playback. libVLC's threads for the frame's player inherit it.
fn background_priority() {
    #[cfg(target_os = "linux")]
    // SAFETY: gettid has no preconditions.
    keyframes::lower_priority(unsafe { libc::syscall(libc::SYS_gettid) } as u32);
}

// Commands that change what plays run off the main thread: they wait for
// the transition lock, and the event thread can hold it while libVLC needs
// the main thread to close the previous video.

/// `chosen`: the user picked the first of `uris`, so that's the one to play.
#[tauri::command]
async fn open(app: AppHandle, player: Player, uris: Vec<String>, play: bool, chosen: Option<bool>) -> Res {
    if !play {
        return off_main(player, move |core| core.add(uris, false)).await?;
    }
    // With "Open each video in a new window", a video that would replace
    // what's playing starts in a new window instead.
    let (shared, here) = (player.shared()?.clone(), player.core()?.clone());
    let play = if chosen == Some(true) { Play::First } else { Play::Any };
    tauri::async_runtime::spawn_blocking(move || open_routed(&app, &shared, Some(here), uris, play, Vec::new()).map(|_| ()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn play_index(player: Player, index: usize) -> Res {
    off_main(player, move |core| core.play_index(index)).await?
}

#[tauri::command]
async fn toggle_pause(player: Player) -> Res {
    off_main(player, toggle_pause_now).await?
}

fn toggle_pause_now(core: &Session) -> Res {
    match core.engine.state() {
        State::Playing | State::Buffering | State::Opening => core.engine.set_pause(true),
        State::Paused => core.engine.set_pause(false),
        _ => {
            let index = {
                let playlist = core.playlist();
                playlist.current.or_else(|| playlist.next_index(false))
            };
            if let Some(i) = index {
                return core.play_index(i);
            }
        }
    }
    Ok(())
}

#[tauri::command]
async fn stop(player: Player) -> Res {
    off_main(player, Session::stop).await
}

/// Where to start looking for the file `uri`, which isn't there any more.
#[tauri::command]
async fn closest_folder(uri: String) -> Option<PathBuf> {
    failure::closest_folder(&uri).await
}

/// Plays `path`, where the file that didn't play has gone.
#[tauri::command]
async fn locate_file(player: Player, uri: String, path: String) -> Res {
    off_main(player, move |core| core.locate(&uri, playlist_file::native_path(path))).await?
}

/// Runs `work` on a background thread: Tauri runs synchronous commands on
/// the main thread, where disk access would freeze the window.
async fn off_main<T: Send + 'static>(player: Player, work: impl FnOnce(&Session) -> T + Send + 'static) -> Result<T, String> {
    let core = player.core()?.clone();
    tauri::async_runtime::spawn_blocking(move || work(&core)).await.map_err(|e| e.to_string())
}

/// [`off_main`] for work on the app-wide state, which Settings can do too.
async fn off_shared<T: Send + 'static>(player: Player, work: impl FnOnce(&Shared) -> T + Send + 'static) -> Result<T, String> {
    let shared = player.shared()?.clone();
    tauri::async_runtime::spawn_blocking(move || work(&shared)).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn history_list(player: Player) -> Result<Vec<UiEntry>, String> {
    let shared = player.shared()?.clone();
    let list = off_shared(player, history_entries).await?;
    web_art::fetch_missing(shared, list.iter().filter(|e| e.thumb.is_none()).map(|e| e.entry.uri.clone()).collect());
    Ok(list)
}

/// Leaves one entry, the latest, of each episode or film that was played from
/// several links. Now they're joined when played: this is for those from before.
fn one_of_each(core: &Shared) {
    let mut history = core.history();
    let older = core.links.repeats(&history.uris(), |l| &l.id);
    older.iter().for_each(|uri| history.remove(uri));
    drop(history);
    if !older.is_empty() {
        core.save_history();
    }
}

/// What Home shows of `list`, most recent first: of a series, say, only the
/// episode played last. The others keep their place for when they're played.
fn for_home(links: &links::Links, mut list: Vec<UiEntry>) -> Vec<UiEntry> {
    let uris: Vec<_> = list.iter().map(|e| e.entry.uri.clone()).collect();
    let left_out = links.repeats(&uris, |l| &l.group);
    list.retain(|e| !left_out.contains(&e.entry.uri));
    list
}

/// Before a full history lets go of its oldest: forgets what [`for_home`]
/// leaves out, unless it was left part-way through.
fn make_room(core: &Shared) {
    let mut history = core.history();
    if history.is_full() {
        for uri in core.links.repeats(&history.uris(), |l| &l.group) {
            if !history.unfinished(&uri) {
                history.remove(&uri);
            }
        }
    }
}

/// Takes `uri` out of the history, and the others it stood for.
fn forget(core: &Shared, uri: &str) {
    let all = core.history().uris();
    let others = core.links.group(uri, &all);
    others.iter().map(String::as_str).chain([uri]).for_each(|uri| core.history().remove(uri));
}

fn history_entries(core: &Shared) -> Vec<UiEntry> {
    one_of_each(core);
    let list = core.history().list();
    let mut list = for_home(&core.links, list);
    let web_missing: Vec<String> = list
        .iter()
        .filter(|e| e.thumb.is_none() && e.entry.uri.contains("://"))
        .map(|e| e.entry.uri.clone())
        .collect();
    if !web_missing.is_empty() {
        web_art::warm(core, &web_missing);
    }
    for entry in list.iter_mut().filter(|e| e.thumb.is_none()) {
        entry.thumb = web_art::kept(core, &entry.entry.uri);
    }
    // Fill in thumbnails that are missing, e.g. because the app quit first.
    // Not for audio files: there's no frame to find, and looking takes up to 30 s.
    let missing: Vec<_> = list
        .iter()
        .filter(|e| {
            e.thumb.is_none()
                && e.entry.length > 0
                && !e.entry.uri.contains("://")
                && !library::has_ext(Path::new(&e.entry.uri), library::AUDIO_EXTENSIONS)
        })
        .map(|e| ThumbJob {
            uri: e.entry.uri.clone(),
            out: core.history().thumb_path(&e.entry.uri),
            kind: JobKind::Frame(if e.entry.position > 0 { e.entry.position as f64 / e.entry.length as f64 } else { 0.3 }),
            replaced: false,
            is_resume: false,
        })
        .collect();
    core.queue_thumbnails(missing, true);
    list
}

#[tauri::command]
async fn settings_get(app: AppHandle, player: Player, full: Option<bool>) -> Result<SettingsInfo, String> {
    let full = full.unwrap_or(true);
    let shared = player.shared()?.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let settings = shared.settings().clone();
        let defaults = Settings::default();
        if !full {
            return SettingsInfo {
                settings,
                defaults,
                system_languages: Vec::new(),
                audio_devices: Vec::new(),
                fonts: Vec::new(),
            };
        }
        let audio_devices = shared.engine.audio_devices();
        let fonts = if let Some(cached) = shared.fonts.get() {
            cached.clone()
        } else {
            let fetched = fetch_font_families(&app);
            shared.fonts.get_or_init(|| fetched).clone()
        };
        SettingsInfo {
            settings,
            defaults,
            system_languages: shared.languages.clone(),
            audio_devices,
            fonts,
        }
    })
    .await
    .map_err(|e| e.to_string())
}

/// Saves new settings, applies them, and reopens the current video if a
/// change only takes effect when a video starts.
#[tauri::command]
async fn settings_set(player: Player, settings: Settings) -> Res {
    off_shared(player, move |core| core.set_settings(settings)).await?
}

/// Async: on Windows, creating a window from a synchronous command (which
/// runs on the main thread) deadlocks WebView2.
#[tauri::command]
async fn open_settings(app: AppHandle) -> Res {
    show_settings(&app).map_err(|e| e.to_string())
}

/// Windows whose page listens for menu commands. Until it does, commands
/// for it wait in `MENU_WAITING`: a launch with a file plays, and shows its
/// menus, before the page has loaded.
static MENU_READY: Mutex<Vec<String>> = Mutex::new(Vec::new());
static MENU_WAITING: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// Sends a menu command to `label`'s page, or keeps it until the page is ready.
fn send_menu_action(app: &AppHandle, label: &str, id: &str) {
    let ready = MENU_READY.lock().unwrap_or_else(|e| e.into_inner());
    if ready.iter().any(|l| l == label) {
        let _ = app.emit_to(label, "menu://action", id.to_string());
    } else {
        let mut waiting = MENU_WAITING.lock().unwrap_or_else(|e| e.into_inner());
        // A page that never gets there mustn't collect them forever.
        if waiting.len() < 16 {
            waiting.push((label.to_string(), id.to_string()));
        }
    }
}

/// The page now listens for menu commands: hands it the ones that waited.
#[tauri::command]
fn menu_ready(window: tauri::Window) -> Vec<String> {
    let label = window.label();
    let mut ready = MENU_READY.lock().unwrap_or_else(|e| e.into_inner());
    if !ready.iter().any(|l| l == label) {
        ready.push(label.to_string());
    }
    let mut waiting = MENU_WAITING.lock().unwrap_or_else(|e| e.into_inner());
    let (mine, rest) = std::mem::take(&mut *waiting).into_iter().partition::<Vec<_>, _>(|(l, _)| l == label);
    *waiting = rest;
    mine.into_iter().map(|(_, id)| id).collect()
}

/// A page (re)loading isn't listening yet.
fn menu_not_ready(label: &str) {
    MENU_READY.lock().unwrap_or_else(|e| e.into_inner()).retain(|l| l != label);
}

#[cfg(target_os = "macos")]
static MENU_INSTALLED: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "macos")]
static LAST_MENU_KEYS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

/// For the check mark in the menu bar. "Off" until the settings are loaded;
/// the page has the menu bar built again after that.
#[cfg(target_os = "macos")]
fn chosen_visualisation(app: &AppHandle) -> visualisation::Visualisation {
    shared_of(app).map(|shared| shared.settings().visualisation).unwrap_or_default()
}

/// Rebuilds the menu bar with the current shortcut bindings.
#[tauri::command]
fn set_menu_shortcuts(app: AppHandle, keys: HashMap<String, String>) -> Res {
    // Only macOS has a menu bar; elsewhere the UI handles every shortcut.
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, keys);
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        if MENU_INSTALLED.load(Ordering::Acquire)
            && LAST_MENU_KEYS.lock().unwrap_or_else(|e| e.into_inner()).as_ref() == Some(&keys)
        {
            return Ok(());
        }
        let menu = menu::build(&app, &keys, chosen_visualisation(&app)).map_err(|e| e.to_string())?;
        app.set_menu(menu).map(|_| ()).map_err(|e| e.to_string())?;
        shortcut_recording::menu_replaced();
        *LAST_MENU_KEYS.lock().unwrap_or_else(|e| e.into_inner()) = Some(keys);
        MENU_INSTALLED.store(true, Ordering::Release);
        Ok(())
    }
}

/// Runs a menu item that isn't a player action, for the macOS menu bar and
/// the menus the UI draws on Windows. False if `id` isn't one of them.
fn run_app_item(app: &AppHandle, id: &str) -> bool {
    match id {
        "checkUpdates" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move { updater::check(&app, true).await });
        }
        "github" => open_externally("https://github.com/HiteshRohira/ReVLC"),
        // For the About box and Help menu the UI draws where there is no menu bar.
        "licenses" => {
            if let Ok(dir) = app.path().resource_dir() {
                // The Linux package keeps "../licenses/" under "_up_".
                let folder = ["licenses", "_up_/licenses"].map(|p| dir.join(p)).into_iter().find(|p| p.is_dir());
                // Explorer can't open a \\?\ path.
                open_externally(dunce::simplified(&folder.unwrap_or(dir)));
            }
        }
        "newWindow" => {
            // Off the main thread, which creating a window can block.
            let app = app.clone();
            thread::spawn(move || {
                if let Some(shared) = shared_of(&app)
                    && let Err(e) = open_player(&app, &shared, Launch::default())
                {
                    eprintln!("revlc: could not open a new window: {e}");
                    if let Some(session) = shared.target_session() {
                        session.notice("error", format!("Could not open a new window: {e}"));
                    }
                }
            });
        }
        "quit" => {
            if !quit::hold(app) {
                app.exit(0);
            }
        }
        _ => {
            let Some(chosen) = visualisation::menu_bar::choice(id) else { return false };
            // Off the main thread: it writes the settings file.
            let app = app.clone();
            thread::spawn(move || {
                let Some(shared) = shared_of(&app) else { return };
                let settings = Settings { visualisation: chosen, ..shared.settings().clone() };
                if let Err(e) = shared.set_settings(settings)
                    && let Some(session) = shared.target_session()
                {
                    session.notice("error", e);
                }
                // The click flipped the item's own check mark, even with nothing to change.
                shared.ui.visualisation_changed(shared.settings().visualisation);
            });
        }
    }
    true
}

/// Opens a web page or folder in the system's app for it.
#[cfg(not(windows))]
fn open_externally(target: impl AsRef<std::ffi::OsStr>) {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let _ = std::process::Command::new(opener).arg(target).spawn();
}

/// Opens a web page or folder in the system's app for it. Asks Windows itself:
/// `explorer` opens Documents instead of an address with a "=" in it.
#[cfg(windows)]
fn open_externally(target: impl AsRef<std::ffi::OsStr>) {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};
    use windows_sys::Win32::UI::Shell::{SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let target: Vec<u16> = target.as_ref().encode_wide().chain([0]).collect();
    // Its own thread: the app it opens can take a while to answer.
    thread::spawn(move || {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            // This thread ends right after, so it has to be done by then.
            fMask: SEE_MASK_NOASYNC,
            lpFile: target.as_ptr(),
            nShow: SW_SHOWNORMAL,
            ..Default::default()
        };
        // SAFETY: `target` ends in a NUL and outlives the call, the fields left
        // out may be null, and COM is only closed if this thread opened it.
        unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            ShellExecuteExW(&mut info);
            if com.is_ok() {
                CoUninitialize();
            }
        }
    });
}

#[tauri::command]
fn app_menu_item(app: AppHandle, id: String) {
    run_app_item(&app, &id);
}

fn show_settings(app: &AppHandle) -> tauri::Result<()> {
    show_in_player(app, "ui://open-settings")
}

/// Brings the player window that last had the focus to the front, and sends it `event`.
fn show_in_player(app: &AppHandle, event: &str) -> tauri::Result<()> {
    let label = target_label(app).unwrap_or_else(|| roster::MAIN.to_string());
    if let Some(window) = app.get_webview_window(&label) {
        let _ = window.unminimize();
        let _ = window.set_focus();
    } else if let Some(window) = app.get_window(&label) {
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
    app.emit_to(label.as_str(), event, ())
}

/// Turns off what WebView2 does as a browser: its shortcuts (F5 and Ctrl+R
/// reload the UI mid-playback, Ctrl+P prints, Ctrl+F finds, F7 turns on caret
/// browsing), form autofill, pinch zoom and swipe navigation. Copy, paste and
/// the other editing keys aren't browser shortcuts and keep working.
#[cfg(windows)]
fn quiet_webview(window: &tauri::WebviewWindow) {
    webview_windows::quiet(window.as_ref());
}

/// Fetches installed font families, hopping onto the main thread on macOS/Linux
/// where AppKit / GTK require it.
fn fetch_font_families(app: &AppHandle) -> Vec<String> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        let (tx, rx) = mpsc::sync_channel(1);
        if app.run_on_main_thread(move || { let _ = tx.send(font_families()); }).is_ok() {
            return rx.recv().unwrap_or_default();
        }
        Vec::new()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = app;
        font_families()
    }
}

/// Installed font families, for the subtitle font picker. Main thread only.
fn font_families() -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        let Some(mtm) = objc2::MainThreadMarker::new() else { return Vec::new() };
        let manager = objc2_app_kit::NSFontManager::sharedFontManager(mtm);
        let mut fonts: Vec<String> = manager.availableFontFamilies().iter().map(|f| f.to_string()).collect();
        fonts.retain(|f| !f.starts_with('.'));
        fonts.sort_by_key(|f| f.to_lowercase());
        fonts
    }
    #[cfg(windows)]
    {
        system_windows::font_families()
    }
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        let context = gtk::Label::new(None).pango_context();
        let mut fonts: Vec<String> = context.list_families().iter().map(|f| f.name().to_string()).collect();
        fonts.sort_by_key(|f| f.to_lowercase());
        fonts
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    Vec::new()
}

#[tauri::command]
async fn library_list(player: Player) -> Result<LibraryList, String> {
    off_shared(player, Shared::library_list).await
}

/// The library as it was last listed, to show until a scan has gone through
/// the folders; null when it was for other folders.
#[tauri::command]
async fn library_last(player: Player) -> Result<tauri::ipc::Response, String> {
    off_shared(player, |core| {
        let folders = core.library().folders.clone();
        let last = core.thumbs_dir.parent().and_then(|dir| last_library(dir, &folders));
        tauri::ipc::Response::new(last.unwrap_or_else(|| "null".into()))
    })
    .await
}

/// Lists the library from a fresh scan, picking up new files.
#[tauri::command]
async fn library_rescan(player: Player) -> Result<LibraryList, String> {
    off_shared(player, |core| {
        core.rescan_library();
        core.library_list()
    })
    .await
}

#[tauri::command]
async fn library_add(player: Player, path: String) -> Result<LibraryList, String> {
    off_shared(player, move |core| {
        if let Some(why) = unreadable(Path::new(&path)) {
            return Err(why);
        }
        core.library().add(&path)?;
        Ok(core.library_list())
    })
    .await?
}

#[tauri::command]
async fn library_remove(player: Player, path: String) -> Result<LibraryList, String> {
    off_shared(player, move |core| {
        core.remove_folder(&path)?;
        Ok(core.library_list())
    })
    .await?
}

/// Undoes [`library_remove`].
#[tauri::command]
async fn library_restore(player: Player, path: String) -> Result<LibraryList, String> {
    off_shared(player, move |core| {
        core.restore_folder(&path)?;
        Ok(core.library_list())
    })
    .await?
}

/// Shows a file in Finder or Explorer.
#[tauri::command]
async fn show_in_folder(path: String) -> Res {
    let path = Path::new(&path);
    if !path.exists() {
        return Err(format!("{} isn't there any more", path.display()));
    }
    convert::files::reveal(path);
    Ok(())
}

#[tauri::command]
async fn history_remove(player: Player, uri: String) -> Res {
    off_shared(player, move |core| {
        forget(core, &uri);
        core.write_history(true)
    })
    .await?
}

#[tauri::command]
fn seek(player: Player, ms: i64) -> Res {
    player.core()?.once_open_here(move |core| seek_now(core, ms));
    Ok(())
}

fn seek_now(core: &Session, ms: i64) {
    core.seeking(ms, "jump");
    core.engine.set_time(ms);
    core.emit_state();
}

#[tauri::command]
fn seek_by(player: Player, delta_ms: i64) -> Res {
    player.core()?.once_open_here(move |core| {
        let target = core.time_or_target() + delta_ms;
        let length = core.engine.length();
        let target = if length > 0 { target.min(length - 500) } else { target };
        core.seeking(target, "skip");
        core.engine.set_time(target);
        core.emit_state();
    });
    Ok(())
}

#[tauri::command]
async fn next(player: Player) -> Res {
    off_main(player, |core| core.advance(false)).await?
}

#[tauri::command]
async fn previous(player: Player) -> Res {
    off_main(player, previous_now).await?
}

fn previous_now(core: &Session) -> Res {
    // Like most players: restart the current item unless we're near its start.
    if core.engine.time() > 3000 {
        core.sent_to(0);
        core.engine.set_time(0);
        return Ok(());
    }
    let prev = core.playlist().prev_index();
    match prev {
        Some(i) => core.play_index(i),
        None => Ok(()),
    }
}

#[tauri::command]
fn next_frame(player: Player) -> Res {
    player.core()?.once_open_here(|core| {
        core.engine.next_frame();
        core.emit_state();
    });
    Ok(())
}

#[tauri::command]
fn set_volume(player: Player, volume: i32) -> Res {
    set_volume_now(player.core()?, volume);
    Ok(())
}

/// Sets the window's volume, in percent, and remembers it for new players.
fn set_volume_now(core: &Session, volume: i32) {
    let volume = volume.clamp(0, 200);
    {
        let _setting = core.volume_lock.lock().unwrap_or_else(|e| e.into_inner());
        core.chosen_volume.store(volume, Ordering::Relaxed);
        core.engine.set_start_volume(volume);
        core.engine.set_volume(volume);
    }
    if !core.kept_volume() {
        core.shared.remember_volume(volume);
    }
    if volume > 0 && core.engine.muted() {
        core.engine.set_muted(false);
    }
    core.emit_state();
}

#[tauri::command]
fn set_muted(player: Player, muted: bool) -> Res {
    let core = player.core()?;
    core.engine.set_muted(muted);
    core.emit_state();
    Ok(())
}

#[tauri::command]
fn set_rate(player: Player, rate: f32) -> Res {
    player.core()?.once_open(move |core| {
        core.engine.set_rate(rate);
        core.adjusted(|look| look.rate = rate);
        core.emit_state();
        extension_host::rate_changed(core);
    });
    Ok(())
}

#[tauri::command]
fn set_audio_track(player: Player, id: i32) -> Res {
    player.core()?.once_open_here(move |core| {
        core.engine.set_audio_track(id);
        core.remember_track(TrackKind::Audio, id);
        core.emit_tracks();
        core.subsync_audio_changed();
    });
    Ok(())
}

#[tauri::command]
fn set_subtitle_track(player: Player, id: i32) -> Res {
    player.core()?.once_open_here(move |core| {
        core.subsync_reset(false);
        // Off and on again, they're still the ones it was measured on.
        let same = core.subsync.shift.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|s| s.track == id);
        if id >= 0 && !same {
            core.subsync_take_back();
        }
        core.subsync.manual_override.store(false, Ordering::Release);
        core.engine.set_subtitle_track(id);
        core.remember_track(TrackKind::Subtitle, id);
        core.emit_tracks();
        if id >= 0 {
            core.maybe_auto_sync_current();
        }
    });
    Ok(())
}

#[tauri::command]
fn subtitle_auto_sync(player: Player) -> Res {
    player.core()?.once_open(move |core| {
        core.start_subsync(false, None);
    });
    Ok(())
}

#[tauri::command]
fn subtitle_auto_sync_cancel(player: Player) -> Res {
    player.core()?.subsync_reset(false);
    Ok(())
}

const NO_VIDEO_FOR_SUBTITLES: &str = "Open a video first, then add subtitles";

#[tauri::command]
async fn add_subtitle(player: Player, uri: String) -> Res {
    let uri = if uri.contains("://") { uri } else { file_uri(&uri) };
    off_main(player, move |core| if core.has_open() { core.add_subtitle(uri) } else { Err(NO_VIDEO_FOR_SUBTITLES.into()) }).await?
}

#[tauri::command]
fn set_audio_delay(player: Player, ms: i64) -> Res {
    player.core()?.once_open(move |core| {
        core.engine.set_audio_delay(ms);
        core.adjusted(|look| look.audio_delay = ms);
        core.emit_state();
    });
    Ok(())
}

#[tauri::command]
fn set_subtitle_delay(player: Player, ms: i64) -> Res {
    player.core()?.once_open(move |core| {
        core.subsync_manual_delay_set();
        core.engine.set_subtitle_delay(ms);
        core.adjusted(|look| look.subtitle_delay = ms);
        core.emit_state();
    });
    Ok(())
}

#[tauri::command]
fn set_deinterlace(player: Player, mode: Option<String>) -> Res {
    player.core()?.once_open(move |core| {
        core.engine.set_deinterlace(mode.as_deref());
        core.adjusted(|look| look.deinterlace = Some(mode.unwrap_or_default()));
    });
    Ok(())
}

#[tauri::command]
fn set_video_track(player: Player, id: i32) -> Res {
    player.core()?.once_open_here(move |core| {
        core.engine.set_video_track(id);
        core.emit_tracks();
    });
    Ok(())
}

#[tauri::command]
fn set_stereo_mode(player: Player, mode: StereoMode) -> Res {
    let core = player.core()?;
    // Kept even with nothing playing; it's applied when playback starts.
    core.engine.set_stereo_mode(mode);
    core.update_effects(|e| e.stereo = mode);
    Ok(())
}

#[tauri::command]
fn equalizer_info(player: Player) -> Result<EqualizerInfo, String> {
    Ok(player.core()?.engine.equalizer_info())
}

fn apply_equalizer(core: &Session, eq: Equalizer) {
    let effects = core.update_effects(|e| e.equalizer = eq);
    core.engine.apply_equalizer(&effects);
}

/// Loads one of the engine's presets and turns the equaliser on.
#[tauri::command]
fn set_equalizer_preset(player: Player, index: u32) -> Res {
    let core = player.core()?;
    let (preamp, bands) = core.engine.equalizer_preset(index).ok_or("no such preset")?;
    let band_count = core.engine.equalizer_info().bands.len();
    let eq = Equalizer { enabled: true, preset: Some(index), preamp, bands }.normalized(band_count);
    apply_equalizer(core, eq);
    Ok(())
}

/// Sets the equaliser from the UI's values. Once they no longer match the
/// preset they came from, it counts as a custom setting.
#[tauri::command]
fn set_equalizer(player: Player, equalizer: Equalizer) -> Res {
    let core = player.core()?;
    let band_count = core.engine.equalizer_info().bands.len();
    let mut eq = equalizer.normalized(band_count);
    if let Some(index) = eq.preset
        && !core.engine.equalizer_preset(index).is_some_and(|(preamp, bands)| eq.matches(preamp, &bands))
    {
        eq.preset = None;
    }
    apply_equalizer(core, eq);
    Ok(())
}

#[tauri::command]
fn set_adjust(player: Player, adjust: Adjust) -> Res {
    let core = player.core()?;
    let adjust = adjust.normalized();
    let effects = core.update_effects(|e| e.adjust = adjust);
    core.engine.apply_adjust(&effects);
    Ok(())
}

#[derive(Serialize)]
struct FilterSpecs {
    video: &'static [FilterSpec],
    audio: &'static [FilterSpec],
}

/// The video and audio filters the effects panel offers.
#[tauri::command]
fn filter_specs() -> FilterSpecs {
    FilterSpecs { video: effects::VIDEO_FILTERS, audio: effects::AUDIO_FILTERS }
}

/// Turns a video or audio filter on or off, or changes its settings.
#[tauri::command]
fn set_filter(player: Player, id: String, filter: Filter) -> Res {
    let core = player.core()?;
    let audio = effects::AUDIO_FILTERS.iter().any(|s| s.id == id);
    let (prev, next) = {
        let mut effects = core.effects();
        let prev = effects.clone();
        if !effects.set_filter(&id, filter) {
            return Err(format!("no such filter: {id}"));
        }
        (prev, effects.clone())
    };
    if audio {
        core.engine.apply_audio_filters(&next, &prev);
    } else {
        core.engine.apply_video_filters(&next);
    }
    core.update_effects(|_| {});
    Ok(())
}

#[tauri::command]
async fn set_transform(player: Player, transform: Transform) -> Res {
    off_main(player, move |core| {
        let effects = core.update_effects(|e| e.transform = transform);
        core.engine.apply_video_filters(&effects);
        core.picture_turned();
    })
    .await
}

#[tauri::command]
fn set_logo(player: Player, logo: Logo) -> Res {
    let core = player.core()?;
    let logo = logo.normalized();
    core.engine.apply_logo(&logo);
    core.update_effects(|e| e.logo = logo);
    Ok(())
}

#[tauri::command]
fn set_marquee(player: Player, marquee: Marquee) -> Res {
    let core = player.core()?;
    let marquee = marquee.normalized();
    core.engine.apply_marquee(&marquee);
    core.update_effects(|e| e.marquee = marquee);
    Ok(())
}

/// Shows a teletext page, sends a coloured key, or with 0 turns teletext off.
#[tauri::command]
fn set_teletext(player: Player, page: i32) -> Res {
    let core = player.core()?;
    core.engine.set_teletext(page);
    core.emit_tracks();
    Ok(())
}

/// Teletext's background.
#[tauri::command]
async fn set_teletext_transparent(player: Player, transparent: bool) -> Res {
    off_main(player, move |core| {
        core.engine.set_teletext_transparent(transparent);
        core.update_effects(|e| e.teletext_transparent = transparent);
        core.emit_tracks();
    })
    .await
}

#[tauri::command]
fn media_info(player: Player) -> Result<Option<MediaInfo>, String> {
    Ok(player.core()?.engine.media_info())
}

#[tauri::command]
fn media_stats(player: Player) -> Result<Option<Stats>, String> {
    Ok(player.core()?.engine.stats())
}

#[tauri::command]
async fn take_snapshot(app: AppHandle, player: Player) -> Res {
    // VLC's default folder: the Desktop on macOS, Pictures on Windows.
    let default = if cfg!(target_os = "macos") { app.path().desktop_dir() } else { app.path().picture_dir() };
    let dir = player.core()?.settings().snapshot_dir(default.ok()).ok_or("no snapshot folder")?;
    // The engine waits for the video to hand over a frame.
    off_main(player, move |core| {
        let saved = save_snapshot(core, &dir)?;
        // Says where it went, as VLC does.
        let name = saved.file_name().unwrap_or_default().to_string_lossy();
        core.notice("info", format!("Snapshot saved: {name} in {}", folder_name(&dir)));
        Ok(())
    })
    .await?
}

fn folder_name(dir: &Path) -> String {
    dir.file_name().unwrap_or(dir.as_os_str()).to_string_lossy().into_owned()
}

/// Saves the frame on show as a picture in `dir`, and returns its file.
fn save_snapshot(core: &Session, dir: &Path) -> Result<PathBuf, String> {
    // libVLC takes a folder that isn't there for the picture's own name.
    std::fs::create_dir_all(dir)
        .map_err(|_| format!("Couldn't save the snapshot: the folder “{}” is missing and can't be made. Choose another in Settings", folder_name(dir)))?;
    let format = core.settings().snapshot_format.clone();
    if let Some(saved) = snapshot::save(core, dir, &format) {
        return saved;
    }
    // libVLC couldn't hand over the frame itself: it saves a PNG.
    let _taking = snapshot::TAKING.lock().unwrap_or_else(|e| e.into_inner());
    let before = snapshot_pngs(dir);
    core.engine.snapshot(dir, 0)?;
    // libVLC's snapshot call always writes PNG, whatever the format setting.
    // Its name comes from the prefix setting, cleaned of characters a file
    // name can't have, so the new file is found by what wasn't there before.
    // It doesn't say when it couldn't write one.
    let made: Vec<PathBuf> = snapshot_pngs(dir).difference(&before).cloned().collect();
    let mut saved = made.first().cloned().ok_or_else(|| format!("Couldn't save the snapshot in “{}”. Check that you can add files to that folder", folder_name(dir)))?;
    if format != "png" {
        for png in &made {
            saved = convert_snapshot(png, &format)?;
        }
    }
    Ok(saved)
}

/// The PNG files in `dir`.
fn snapshot_pngs(dir: &Path) -> HashSet<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return HashSet::new() };
    entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"))).collect()
}

/// Re-encodes the PNG snapshot at `png` as `format` ("jpg" or "tiff") beside
/// it, under the same name when that's free, and removes the PNG.
fn convert_snapshot(png: &Path, format: &str) -> Result<PathBuf, String> {
    let ext = if format == "tiff" { "tiff" } else { "jpg" };
    let image = image::open(png).map_err(|e| format!("could not read the snapshot: {e}"))?.to_rgb8();
    let free = |p: &Path| !p.exists() && !p.with_extension("png").exists();
    let mut out = png.with_extension(ext);
    if out.exists() {
        let stem = png.file_stem().and_then(|s| s.to_str()).unwrap_or("snapshot");
        out = snapshot::next_names(stem)
            .map(|name| png.with_file_name(format!("{name}.{ext}")))
            .find(|p| free(p))
            .ok_or("no free snapshot name")?;
    }
    let bytes = snapshot::encode(image.width(), image.height(), image.as_raw(), ext).map_err(|e| format!("could not save the snapshot: {e}"))?;
    std::fs::write(&out, bytes).map_err(|e| format!("could not save the snapshot: {e}"))?;
    let _ = std::fs::remove_file(png);
    Ok(out)
}

/// An uncompressed baseline TIFF of 8-bit RGB pixels.
fn tiff_rgb(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
    const ENTRIES: u16 = 10;
    let ifd = 8u32;
    let bits = ifd + 2 + ENTRIES as u32 * 12 + 4;
    let pixels = bits + 6;
    let mut out = Vec::with_capacity(pixels as usize + rgb.len());
    out.extend_from_slice(b"II*\0");
    out.extend_from_slice(&ifd.to_le_bytes());
    out.extend_from_slice(&ENTRIES.to_le_bytes());
    let mut entry = |tag: u16, kind: u16, count: u32, value: u32| {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&kind.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
    };
    const SHORT: u16 = 3;
    const LONG: u16 = 4;
    entry(256, LONG, 1, width); // ImageWidth
    entry(257, LONG, 1, height); // ImageLength
    entry(258, SHORT, 3, bits); // BitsPerSample, at `bits`
    entry(259, SHORT, 1, 1); // Compression: none
    entry(262, SHORT, 1, 2); // Photometric: RGB
    entry(273, LONG, 1, pixels); // StripOffsets
    entry(277, SHORT, 1, 3); // SamplesPerPixel
    entry(278, LONG, 1, height); // RowsPerStrip
    entry(279, LONG, 1, rgb.len() as u32); // StripByteCounts
    entry(284, SHORT, 1, 1); // PlanarConfiguration: chunky
    out.extend_from_slice(&0u32.to_le_bytes());
    for _ in 0..3 {
        out.extend_from_slice(&8u16.to_le_bytes());
    }
    out.extend_from_slice(rgb);
    out
}

#[tauri::command]
fn hide_cursor(app: AppHandle) {
    #[cfg(target_os = "macos")]
    let _ = app.run_on_main_thread(surface_macos::hide_cursor);
    #[cfg(not(target_os = "macos"))]
    let _ = app;
}

#[tauri::command]
async fn playlist_remove(player: Player, index: usize) -> Res {
    off_main(player, move |core| core.remove_item(index)).await?
}

#[tauri::command]
fn playlist_move(player: Player, from: usize, to: usize) -> Res {
    let core = player.core()?;
    let delta = {
        let mut playlist = core.playlist();
        playlist.move_item(from, to);
        let base = core.playlist_rev.fetch_add(1, Ordering::AcqRel);
        PlaylistDelta::Move { base, rev: base + 1, from, to, current: playlist.current }
    };
    core.emit_playlist_delta(delta);
    Ok(())
}

/// Empties the queue but for what's playing.
#[tauri::command]
async fn playlist_clear(player: Player) -> Result<Cleared, String> {
    off_main(player, Session::clear_queue).await
}

/// Undoes the [`playlist_clear`] that gave `id`.
#[tauri::command]
async fn playlist_restore(player: Player, id: u64) -> Res {
    off_main(player, move |core| core.restore_queue(id)).await
}

/// Stops, and empties the queue: what `vlc.playlist.clear` does.
fn playlist_clear_now(core: &Session) {
    let _transition = core.transition();
    core.stop_locked(true);
    core.change_playlist(Playlist::clear);
    core.emit_playlist();
}

#[tauri::command]
fn set_repeat(player: Player, repeat: Repeat) -> Res {
    let core = player.core()?;
    let delta = {
        let mut playlist = core.playlist();
        playlist.repeat = repeat;
        let base = core.playlist_rev.fetch_add(1, Ordering::AcqRel);
        PlaylistDelta::Flags { base, rev: base + 1, repeat: playlist.repeat, shuffle: playlist.shuffle }
    };
    core.emit_playlist_delta(delta);
    Ok(())
}

#[tauri::command]
fn set_shuffle(player: Player, shuffle: bool) -> Res {
    let core = player.core()?;
    let delta = {
        let mut playlist = core.playlist();
        playlist.set_shuffle(shuffle);
        let base = core.playlist_rev.fetch_add(1, Ordering::AcqRel);
        PlaylistDelta::Flags { base, rev: base + 1, repeat: playlist.repeat, shuffle: playlist.shuffle }
    };
    core.emit_playlist_delta(delta);
    Ok(())
}

#[tauri::command]
fn playlist_sort(player: Player, by: SortKey) -> Res {
    let core = player.core()?;
    core.change_playlist(|p| p.sort(by));
    core.emit_playlist();
    Ok(())
}

/// Saves the queue as M3U, PLS or XSPF (chosen by the file's extension).
#[tauri::command]
fn playlist_save(player: Player, path: String) -> Res {
    let core = player.core()?;
    let items = core.playlist().items.clone();
    playlist_file::write(Path::new(&path), &items)
}

/// Sets the A–B loop points (ms); `None` clears one.
#[tauri::command]
fn set_ab_loop(player: Player, a: Option<i64>, b: Option<i64>) -> Res {
    let core = player.core()?;
    *core.ab_loop() = match (a, b) {
        (Some(a), Some(b)) if b < a => (Some(b), Some(a)),
        ab => ab,
    };
    core.emit_state();
    Ok(())
}

#[tauri::command]
fn set_sleep_timer(player: Player, minutes: Option<u32>, after_item: bool) -> Res {
    player.core()?.set_sleep_timer(minutes, after_item);
    Ok(())
}

#[tauri::command]
fn set_title(player: Player, index: i32) -> Res {
    player.core()?.once_open_here(move |core| {
        core.engine.set_title(index);
        core.emit_state();
    });
    Ok(())
}

#[tauri::command]
fn set_chapter(player: Player, index: i32) -> Res {
    player.core()?.once_open_here(move |core| {
        if let Some(chapter) = core.engine.chapters().get(index.max(0) as usize) {
            core.seeking(chapter.start, "chapter");
        }
        core.engine.set_chapter(index);
        core.emit_state();
    });
    Ok(())
}

#[tauri::command]
fn navigate(player: Player, action: Navigate) -> Res {
    player.core()?.once_open_here(move |core| core.engine.navigate(action));
    Ok(())
}

/// Bookmarks the current position.
#[tauri::command]
async fn bookmark_add(player: Player, name: Option<String>) -> Res {
    off_main(player, move |core| {
        let uri = core.known_uri().ok_or("Nothing is playing")?;
        let time = core.engine.time();
        core.bookmarks().add(&uri, time, name)?;
        core.emit_bookmarks();
        core.notice("osd", format!("Bookmark added at {}", format_time(time)));
        Ok(())
    })
    .await?
}

#[tauri::command]
async fn bookmark_remove(player: Player, time: i64) -> Res {
    off_main(player, move |core| {
        let uri = core.known_uri().ok_or("Nothing is playing")?;
        core.bookmarks().remove(&uri, time)?;
        core.emit_bookmarks();
        Ok(())
    })
    .await?
}

#[tauri::command]
async fn bookmark_rename(player: Player, time: i64, name: String) -> Res {
    off_main(player, move |core| {
        let uri = core.known_uri().ok_or("Nothing is playing")?;
        core.bookmarks().rename(&uri, time, &name)?;
        core.emit_bookmarks();
        Ok(())
    })
    .await?
}

#[tauri::command]
fn disc_list() -> Vec<Disc> {
    disc::detect()
}

/// Plays a disc: a mounted volume, a disc folder or a disc image.
#[tauri::command]
async fn open_disc(player: Player, kind: DiscKind, path: String, menus: bool) -> Res {
    off_main(player, move |core| core.add_items(disc::items(kind, &path, menus)?, true)).await?
}

/// Lists capture devices. Runs on the main thread (Tauri runs synchronous
/// commands there), which AppKit needs for the screen list.
#[tauri::command]
fn capture_devices() -> Devices {
    capture::devices()
}

#[tauri::command]
async fn open_capture(player: Player, capture: Capture) -> Res {
    off_main(player, move |core| core.add_items(vec![capture::item(&capture)], true)).await?
}

/// Paths and URLs as queue items: folders give their media, playlist files
/// their entries. Subtitle files are left out.
fn media_items(uris: Vec<String>) -> Result<Vec<Item>, String> {
    let mut items = Vec::new();
    for uri in uris.into_iter().map(playlist_file::native_path) {
        let path = Path::new(&uri);
        if uri.contains("://") {
            items.push(Item::new(uri));
        } else if path.is_dir() {
            items.extend(library::expand(vec![uri]).into_iter().map(Item::new));
        } else if playlist_file::is_playlist(path) {
            items.extend(playlist_file::read(path)?);
        } else if !library::is_subtitle(path) {
            items.push(Item::new(uri));
        }
    }
    Ok(items)
}

#[tauri::command]
async fn playlists_list(player: Player) -> Result<Vec<Saved>, String> {
    off_main(player, |core| core.playlists().lists.clone()).await
}

/// Makes a playlist, empty or holding what's in the queue.
#[tauri::command]
async fn playlists_create(player: Player, name: String, from_queue: bool) -> Result<Vec<Saved>, String> {
    off_main(player, move |core| {
        // Cameras and screens aren't something to come back to.
        let items = if from_queue { core.playlist().items.iter().filter(|i| !is_capture(&i.uri)).cloned().collect() } else { Vec::new() };
        let mut lists = core.playlists();
        lists.create(&name, items)?;
        Ok(lists.lists.clone())
    })
    .await?
}

/// Makes a playlist from an M3U, PLS or XSPF file, named after the file.
#[tauri::command]
async fn playlists_import(player: Player, path: String) -> Result<Vec<Saved>, String> {
    off_main(player, move |core| {
        let path = Path::new(&path);
        let items = playlist_file::read(path)?;
        let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let mut lists = core.playlists();
        lists.create_numbered(&name, items)?;
        Ok(lists.lists.clone())
    })
    .await?
}

#[tauri::command]
async fn playlists_rename(player: Player, id: String, name: String) -> Result<Vec<Saved>, String> {
    off_main(player, move |core| {
        let mut lists = core.playlists();
        lists.rename(&id, &name)?;
        Ok(lists.lists.clone())
    })
    .await?
}

#[tauri::command]
async fn playlists_delete(player: Player, id: String) -> Result<Vec<Saved>, String> {
    off_main(player, move |core| {
        let mut lists = core.playlists();
        lists.delete(&id)?;
        Ok(lists.lists.clone())
    })
    .await?
}

/// Adds files, folders or URLs to a saved playlist.
#[tauri::command]
async fn playlists_add(player: Player, id: String, uris: Vec<String>) -> Result<Vec<Saved>, String> {
    off_main(player, move |core| {
        let items = media_items(uris)?;
        let mut lists = core.playlists();
        lists.add(&id, items)?;
        Ok(lists.lists.clone())
    })
    .await?
}

#[tauri::command]
async fn playlists_remove_item(player: Player, id: String, index: usize, uri: String) -> Result<Vec<Saved>, String> {
    off_main(player, move |core| {
        let mut lists = core.playlists();
        lists.remove_item(&id, index, &uri)?;
        Ok(lists.lists.clone())
    })
    .await?
}

/// Plays a saved playlist from its item `index`, which the user picked, or
/// all of it. It takes the queue's place. `queue`: adds that one or all of
/// it to the end of the queue instead.
#[tauri::command]
async fn playlists_play(player: Player, id: String, index: Option<usize>, queue: Option<bool>) -> Res {
    off_main(player, move |core| play_saved(core, &id, index, queue == Some(true))).await?
}

fn play_saved(core: &Session, id: &str, index: Option<usize>, queue: bool) -> Res {
    let mut items = core.playlists().items(id)?;
    if items.is_empty() {
        return Err("That playlist is empty".to_string());
    }
    if queue {
        if let Some(index) = index {
            items = items.into_iter().skip(index).take(1).collect();
        }
        return core.add_items(items, false);
    }
    core.play_instead(items, index)
}

/// Where to find media on the network.
#[derive(Clone, Serialize)]
struct Places {
    /// Network volumes the system has mounted.
    mounted: Vec<Place>,
    /// Servers the user saved.
    servers: Vec<Server>,
    /// Servers found on the local network so far.
    found: Vec<Found>,
    /// Why nothing is being looked for, if that couldn't start.
    problem: Option<&'static str>,
}

/// Lists network places, and starts looking for servers on the local
/// network if that isn't running. The UI asks again every few seconds
/// while it shows them. `again`: starts over.
#[tauri::command]
async fn network_places(player: Player, again: Option<bool>) -> Result<Places, String> {
    off_main(player, move |core| {
        // Discovery is shared by every window: it runs while any shows the network view.
        core.network_users.lock().unwrap_or_else(|e| e.into_inner()).insert(core.label.clone());
        if again == Some(true) {
            core.shared.engine.discovery_stop();
        }
        let looking = core.shared.engine.discovery_start();
        let problem = if stream::lan_address().is_none() {
            Some("This computer isn't connected to a network.")
        } else {
            (!looking).then_some("ReVLC couldn't start looking for servers and shared folders.")
        };
        Places { mounted: network::mounted(), servers: core.servers().list.clone(), found: core.shared.engine.discovered(), problem }
    })
    .await
}

/// Stops looking for servers: the UI has left the network view.
#[tauri::command]
async fn network_leave(player: Player) -> Res {
    off_main(player, |core| core.leave_network()).await
}

/// Lists a folder on a mounted volume or a server.
#[tauri::command]
async fn network_browse(player: Player, location: String, user: Option<String>, password: Option<String>) -> Result<Listing, String> {
    off_main(player, move |core| network::browse(&*core.engine, &location, user.as_deref().unwrap_or_default(), password.as_deref().unwrap_or_default())).await?
}

#[tauri::command]
async fn network_save(player: Player, url: String, name: String, user: Option<String>) -> Result<Vec<Server>, String> {
    off_main(player, move |core| {
        let mut servers = core.servers();
        servers.save(&url, &name, user)?;
        Ok(servers.list.clone())
    })
    .await?
}

#[tauri::command]
async fn network_forget(player: Player, url: String) -> Result<Vec<Server>, String> {
    off_main(player, move |core| {
        let mut servers = core.servers();
        servers.remove(&url)?;
        Ok(servers.list.clone())
    })
    .await?
}

/// Stations from the radio directory: by name, by genre, or the most played.
#[tauri::command]
async fn radio_stations(query: String, tag: String) -> Result<Vec<Station>, String> {
    radio::stations(&query, &tag).await
}

#[tauri::command]
async fn radio_favorites(player: Player) -> Result<Vec<Station>, String> {
    off_main(player, |core| core.radio().list.clone()).await
}

#[tauri::command]
async fn radio_favorite(player: Player, station: Station, on: bool) -> Result<Vec<Station>, String> {
    off_main(player, move |core| {
        let mut favorites = core.radio();
        favorites.set(station, on)?;
        Ok(favorites.list.clone())
    })
    .await?
}

/// Plays a station, under its name rather than its address, or adds it to
/// the end of the queue.
#[tauri::command]
async fn radio_play(player: Player, station: Station, queue: Option<bool>) -> Res {
    if !radio::playable(&station.url) {
        return Err("That station has no address to play".into());
    }
    let item = Item { uri: station.url, title: station.name, options: Vec::new(), trusted: false, user_options: Vec::new(), stream: None };
    off_main(player, move |core| core.add_items(vec![item], queue != Some(true))).await?
}

/// The user's preferred languages as two-letter codes, most preferred first.
fn preferred_languages() -> Vec<String> {
    #[cfg(target_os = "macos")]
    {
        let mut langs: Vec<String> = Vec::new();
        for lang in objc2_foundation::NSLocale::preferredLanguages().iter() {
            let code = lang.to_string().split(['-', '_']).next().unwrap_or_default().to_lowercase();
            if !code.is_empty() && !langs.contains(&code) {
                langs.push(code);
            }
        }
        langs
    }
    #[cfg(windows)]
    {
        system_windows::preferred_languages()
    }
    #[cfg(target_os = "linux")]
    {
        let mut langs = Vec::new();
        for lang in gtk::glib::language_names() {
            let code = lang.split(['-', '_', '.', '@']).next().unwrap_or_default().to_lowercase();
            if !code.is_empty() && code != "c" && !langs.contains(&code) {
                langs.push(code);
            }
        }
        langs
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    Vec::new()
}

/// The app-wide state, once `setup` has made it.
fn shared_of(app: &AppHandle) -> Option<Arc<Shared>> {
    app.try_state::<Players>().and_then(|p| p.0.as_ref().ok().cloned())
}

/// The label of the player window that menu actions and notices go to.
/// Without the engine there's still the first window, showing why.
fn target_label(app: &AppHandle) -> Option<String> {
    match shared_of(app) {
        Some(shared) => shared.registry().windows.target().map(String::from),
        None => Some(roster::MAIN.to_string()),
    }
}

/// Shows a notice in the player window that has the focus.
fn notify(app: &AppHandle, notice: Notice) {
    if let Some(label) = target_label(app) {
        let _ = app.emit_to(label.as_str(), "player://notice", notice);
    }
}

/// Tells `session` how large its window is: later sizes come as events, but a
/// video with a zoom of its own can start before any.
fn learn_window_size(app: &AppHandle, session: &Arc<Session>) {
    if let Some(size) = app.get_window(&session.label).and_then(|w| w.inner_size().ok()) {
        session.window_resized((size.width, size.height));
    }
}

/// What the command line gave the first window.
#[derive(Default)]
struct Launch {
    files: Vec<String>,
    media_options: Vec<String>,
    fullscreen: bool,
    play_and_exit: bool,
    shuffle: bool,
    repeat: Repeat,
}

impl Session {
    /// A window's session, with its own `engine` player. It plays nothing
    /// until [`Session::mark_ready`].
    fn new(shared: Arc<Shared>, label: String, engine: Arc<dyn Engine>, launch: &Launch) -> Self {
        // Not the idle player's own volume, which isn't a choice: PulseAudio
        // reports 0 until it has a stream.
        // Nothing saved: the player's own, which a startup option such as
        // --auhal-volume sets, else libVLC's 100. A 0 is only meant when an
        // option sets it: libVLC also reports 0 with no output device, and
        // PulseAudio until it has a stream.
        let saved = shared.volume.load(Ordering::Relaxed);
        let chosen_volume = AtomicI32::new(match engine.volume() {
            _ if saved >= 0 => saved,
            own if own > 0 || (own == 0 && shared.startup_volume) => own,
            _ => 100,
        });
        engine.set_start_volume(chosen_volume.load(Ordering::Relaxed));
        let mut playlist = Playlist::default();
        playlist.repeat = launch.repeat;
        playlist.set_shuffle(launch.shuffle);
        Session {
            shared,
            label,
            engine,
            lined_up: Mutex::default(),
            failed_link: Mutex::default(),
            saved_place: Mutex::default(),
            played_before: Mutex::default(),
            downloading: Mutex::default(),
            link_pick: AtomicU64::new(0),
            link_trying: AtomicU64::new(0),
            chosen_volume,
            volume_lock: Mutex::default(),
            playlist: Mutex::new(playlist),
            playlist_rev: AtomicU64::new(0),
            stopping: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            pending: Mutex::default(),
            closing: AtomicBool::new(false),
            claimed: AtomicBool::new(false),
            active_playback: AtomicBool::new(false),
            menu_playing: AtomicBool::new(false),
            menu_failed: AtomicBool::new(false),
            menu_queued: AtomicBool::new(false),
            resume: Mutex::default(),
            sent: Mutex::default(),
            timed: AtomicU64::new(0),
            episode: Mutex::default(),
            scrub_lock: Mutex::default(),
            scrub_cache: Arc::new(preview::cache::ScrubCache::default()),
            scrub_priority: Mutex::new(None),
            scrub_run: AtomicU64::new(0),
            scrub_cancel_token: Mutex::new(keyframes::CancelToken::new()),
            scrub_active: Mutex::new(None),
            scrub_jobs: Mutex::default(),
            ab_loop: Mutex::default(),
            sleep: Mutex::default(),
            transition: Mutex::default(),
            last_state: Mutex::default(),
            once_open: Mutex::default(),
            reloads: AtomicU64::new(0),
            subtitles: Mutex::new(Vec::new()),
            track_restore: Mutex::new(None),
            subsync: SubSyncState::default(),
            early: Mutex::new(Some(Early::default())),
            recorder: record::Recorder::default(),
            quality: Mutex::default(),
            effects: Mutex::default(),
            picture: Default::default(),
            kept: Mutex::default(),
            start_fullscreen: launch.fullscreen,
            play_and_exit: launch.play_and_exit,
        }
    }
}

/// Opens a player window with a player of its own. The first one is the
/// window in `tauri.conf.json`; later ones are made here, with the same
/// settings. Not for the main thread (window creation can block there).
fn open_player(app: &AppHandle, shared: &Arc<Shared>, launch: Launch) -> Result<Arc<Session>, String> {
    open_player_with_engine(app, shared, launch, None)
}

fn open_player_with_engine(
    app: &AppHandle,
    shared: &Arc<Shared>,
    launch: Launch,
    precreated_engine: Option<Arc<dyn Engine>>,
) -> Result<Arc<Session>, String> {
    let label = shared.registry().windows.open();
    let mut built = None;
    let result = open_player_as(app, shared, &label, launch, precreated_engine, &mut built);
    if result.is_err() {
        // Nothing may be left of it: neither its player nor a window
        // with no player behind it.
        close_player(app, shared, &label);
        if let Some(window) = built {
            let _ = window.destroy();
        }
    }
    result
}

/// [`open_player`] for the window `label`. A window it had to make is put
/// in `built`, so a failure after that can close it again.
fn open_player_as(
    app: &AppHandle,
    shared: &Arc<Shared>,
    label: &str,
    launch: Launch,
    precreated_engine: Option<Arc<dyn Engine>>,
    built: &mut Option<tauri::WebviewWindow>,
) -> Result<Arc<Session>, String> {
    let sp_open = perf::Span::start("open_player_as");
    let session = {
        // With the settings lock held, so a change can't land between reading
        // them here and the player being registered to get changes.
        let _changing = shared.settings_change.lock().unwrap_or_else(|e| e.into_inner());
        let engine: Arc<dyn Engine> = match precreated_engine {
            Some(engine) => engine,
            None if launch.files.is_empty() && !shared.startup_volume => {
                let settings = shared.settings().clone();
                let lazy = Arc::new(engine::LazyEngine::new(Arc::clone(&shared.engine), settings));
                let volume = shared.volume.load(Ordering::Relaxed);
                if volume >= 0 {
                    lazy.set_volume(volume);
                }
                lazy
            }
            None => {
                let settings = shared.settings().clone();
                let sp_np = perf::Span::start("open_player_new_engine");
                let engine = shared.new_player(&settings)?;
                sp_np.end();
                engine
            }
        };
        let session = Arc::new(Session::new(shared.clone(), label.to_string(), engine, &launch));
        // Registered before the window exists: its page asks for a snapshot as soon as it loads.
        shared.registry().sessions.insert(label.to_string(), session.clone());
        session
    };
    let (tx, rx) = mpsc::channel();
    session.engine.subscribe(tx);
    let pump = session.clone();
    thread::Builder::new().name(format!("vlc-events-{label}")).spawn(move || pump_events(pump, rx)).map_err(|e| e.to_string())?;

    let window = match app.get_webview_window(label) {
        Some(window) => window,
        None => {
            let sp_win = perf::Span::start("open_player_create_window");
            let mut config = app.config().app.windows.iter().find(|w| w.label == roster::MAIN).cloned().ok_or("main window missing from tauri.conf")?;
            config.label = label.to_string();
            let min = (config.min_width.unwrap_or(0.0), config.min_height.unwrap_or(0.0));
            let spot = next_spot(app, min);
            if let Some(spot) = &spot {
                spot.set(&mut config);
            }
            #[cfg(windows)]
            let browser_args = webview_windows::additional_browser_args();
            let window = WebviewWindowBuilder::from_config(app, &config)
                .and_then(|b| {
                    #[cfg(windows)]
                    let b = b.additional_browser_args(&browser_args);
                    b.build()
                })
                .map_err(|e| e.to_string())?;
            *built = Some(window.clone());
            // It opens in front, but the focus event for that can come before
            // Tauri knows the window, and is lost.
            if let Some(window) = app.get_window(label) {
                placement::opened(&window, spot.as_ref());
                placement::tracker().focus(label);
            }
            sp_win.end_with(serde_json::json!({ "label": label }));
            window
        }
    };
    #[cfg(windows)]
    quiet_webview(&window);
    if label == roster::MAIN {
        advanced::restore_window(app);
    }
    learn_window_size(app, &session);
    // Files passed on the command line; they wait until the video view exists.
    if let Err(e) = session.add_with_options(launch.files, true, &launch.media_options) {
        session.notice("error", e);
    }
    attach_surface(&session, &window).map_err(|e| e.to_string())?;
    sp_open.end_with(serde_json::json!({ "label": label }));
    Ok(session)
}

/// Where a new player window goes: next to the player window used last, at
/// its size. If that one is fullscreen or a mini player now, its normal
/// place and size count, also for which screen that's on.
fn next_spot(app: &AppHandle, min: (f64, f64)) -> Option<placement::Spot> {
    let label = placement::tracker().last()?.0.to_string();
    let front = app.get_window(&label)?;
    placement::note(&front);
    let at = placement::tracker().last().filter(|(l, _)| *l == label)?.1;
    let scale = front.scale_factor().ok()?;
    let screens: Vec<_> = app.available_monitors().unwrap_or_default().iter().map(placement::Area::of).collect();
    let screen = match placement::screen_of(&at, &screens) {
        Some(screen) => screen,
        None => placement::Area::of(&front.current_monitor().ok()??),
    };
    // The size is the inside of the window; its frame (a few pixels of border
    // on Windows) comes on top and has to fit too.
    // Minimized on Windows, it's a small box with no inside.
    let frame = if front.is_minimized().unwrap_or(false) {
        (0.0, 0.0)
    } else {
        let (outer, inner) = (front.outer_size().ok()?, front.inner_size().ok()?);
        (outer.width.saturating_sub(inner.width) as f64 / scale, outer.height.saturating_sub(inner.height) as f64 / scale)
    };
    placement::cascade(at, screen, frame, min)
}

/// The first player window's tauri.conf entry, at the size and position the
/// last run ended with, and that spot, to settle the window in once it's made.
fn first_window_config(app: &tauri::App) -> Result<(tauri::utils::config::WindowConfig, Option<placement::Spot>), Box<dyn std::error::Error>> {
    let mut config = app.config().app.windows.iter().find(|w| w.label == roster::MAIN).ok_or("main window missing from tauri.conf")?.clone();
    let saved = app.path().app_data_dir().ok().and_then(|dir| placement::load(&dir));
    let spot = saved.map(|saved| {
        // The main screen first: that's where a window whose screen is gone opens.
        let screens: Vec<_> =
            app.primary_monitor().ok().flatten().iter().chain(&app.available_monitors().unwrap_or_default()).map(placement::Area::of).collect();
        let min = (config.min_width.unwrap_or(0.0), config.min_height.unwrap_or(0.0));
        placement::fit(saved, &screens, min)
    });
    if let Some(spot) = &spot {
        spot.set(&mut config);
    }
    Ok((config, spot))
}

#[cfg(target_os = "macos")]
thread_local! {
    /// Each player window's video view and AppKit hooks, by window label.
    /// Main thread only: AppKit objects can't leave it.
    static SURFACES: std::cell::RefCell<HashMap<String, surface_macos::Surface>> = std::cell::RefCell::default();
    /// Video view attached to the bare native `"main"` window on direct file
    /// launches before the child `WKWebView` overlay is added.
    static EARLY_VIDEO: std::cell::RefCell<Option<objc2::rc::Retained<objc2_app_kit::NSView>>> = const { std::cell::RefCell::new(None) };
}

/// Puts the video view in `window`, for `session`'s player to draw into.
fn attach_surface(session: &Arc<Session>, window: &tauri::WebviewWindow) -> tauri::Result<()> {
    #[cfg(windows)]
    let hwnd = window.hwnd()?.0 as isize;
    let attach = session.clone();
    window.with_webview(move |webview| {
        #[cfg(target_os = "macos")]
        {
            let (ui, label) = (attach.ui.clone(), attach.label.clone());
            let last = std::cell::Cell::new(Instant::now() - Duration::from_secs(1));
            let on_pointer = move || {
                // Throttled: the UI only needs to know the pointer is active.
                if last.get().elapsed() >= Duration::from_millis(150) {
                    last.set(Instant::now());
                    ui.emit_to_json(&label, "native://pointer", serde_json::Value::Null);
                }
            };
            match surface_macos::attach(webview.inner(), webview.ns_window(), on_pointer) {
                Ok(surface) => {
                    attach.engine.set_nsview(surface.view());
                    SURFACES.with(|s| s.borrow_mut().insert(attach.label.clone(), surface));
                }
                Err(e) => eprintln!("revlc: could not create the video view: {e}"),
            }
        }
        // The web view covers the whole window and gets every mouse event,
        // so Windows needs no pointer monitor.
        #[cfg(windows)]
        {
            let _ = webview;
            match surface_windows::attach(hwnd as *mut std::ffi::c_void) {
                Ok(video) => attach.engine.set_hwnd(video),
                Err(e) => eprintln!("revlc: could not create the video window: {e}"),
            }
        }
        #[cfg(target_os = "linux")]
        {
            let frames = Arc::new(Mutex::new(None));
            match surface_linux::attach(&webview.inner(), frames.clone()) {
                Ok(()) => attach.engine.set_gtk_surface(frames),
                Err(e) => {
                    eprintln!("revlc: could not create the video surface: {e}");
                    return;
                }
            }
        }
        #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
        let _ = webview;
        // Off the main thread, like the commands that open media.
        perf::mark("surface_attached", None, serde_json::json!({ "label": attach.label }));
        thread::spawn(move || attach.mark_ready());
    })
}

/// Forgets a player window that has closed, and ends its player. Returns
/// whether it was the last one, which quits the app.
///
/// Its position is saved here, before anything else: when it's the last
/// window the app quits next, and the quit only writes what's saved by then.
fn close_player(app: &AppHandle, shared: &Arc<Shared>, label: &str) -> bool {
    perf::mark("close_player", None, serde_json::json!({ "label": label }));
    let (session, last) = forget_player(shared, label);
    if let Some(session) = session {
        let app = app.clone();
        // Stopping waits for libVLC, and releasing the player for its video
        // output, which may need the main thread: not from here.
        thread::spawn(move || {
            record::finish(&session);
            session.leave_network();
            session.shutdown();
            // Only now that nothing draws into it can the video view go.
            #[cfg(target_os = "macos")]
            {
                let label = session.label.clone();
                let _ = app.run_on_main_thread(move || drop(SURFACES.with(|s| s.borrow_mut().remove(&label))));
            }
            #[cfg(windows)]
            if !last {
                let busy: Vec<String> = session
                    .shared
                    .sessions()
                    .into_iter()
                    .filter(|s| s.is_busy())
                    .map(|s| s.label.clone())
                    .collect();
                webview_windows::trim_idle_windows(&app, &busy);
            }
            #[cfg(not(any(target_os = "macos", windows)))]
            let _ = app;
        });
    }
    last
}

/// The bookkeeping half of [`close_player`]: takes window `label` out of the
/// registry and saves where its player got to. Returns its session, to shut
/// down, and whether it was the last window.
fn forget_player(shared: &Shared, label: &str) -> (Option<Arc<Session>>, bool) {
    // While it's still one of the sessions: the quit, which comes next for
    // the last window, only sees those.
    if let Some(session) = shared.session(label) {
        record::stop(&session);
    }
    let (session, last) = {
        let mut registry = shared.registry();
        (registry.sessions.remove(label), registry.windows.close(label))
    };
    if let Some(session) = &session {
        session.begin_close(if last { "quit" } else { "closed" });
    }
    // The menu bar is about another window's player now, and extensions may be.
    if !last {
        shared.ui.menu_changed();
        shared.extensions.windows_changed(shared, Some(label.into()));
    }
    (session, last)
}

/// Closes one of several player windows: takes it out of the windows that
/// opens and menu actions can go to, stops its player (saving the position)
/// so libVLC isn't left drawing into a window that's gone, then closes it.
fn close_window_gracefully(window: tauri::Window, shared: Arc<Shared>) {
    let session = leave_roster(&shared, window.label());
    #[cfg(windows)]
    webview_windows::prepare_close(&window);
    thread::spawn(move || {
        if let Some(session) = session {
            record::finish(&session);
            session.stop();
        }
        #[cfg(target_os = "macos")]
        {
            for wv in window.webviews() {
                let (tx, rx) = mpsc::sync_channel(1);
                if wv
                    .with_webview(move |platform_wv| {
                        surface_macos::teardown_webview(platform_wv.inner());
                        let _ = tx.send(());
                    })
                    .is_ok()
                {
                    let _ = rx.recv_timeout(Duration::from_secs(2));
                }
            }
        }
        let _ = window.destroy();
    });
}

/// Takes a window that's about to close out of the roster, so opens and
/// menu actions stop going to it, and marks its session as closing. New
/// windows don't open next to it any more, nor is its place the one saved.
fn leave_roster(shared: &Shared, label: &str) -> Option<Arc<Session>> {
    let session = {
        let mut registry = shared.registry();
        registry.windows.close(label);
        registry.sessions.get(label).cloned()
    };
    placement::tracker().leave(label);
    if let Some(session) = &session {
        session.closing.store(true, Ordering::Release);
    }
    shared.extensions.windows_changed(shared, Some(label.into()));
    session
}

/// Whether `uris` are only subtitle files, which go to the video playing.
fn only_subtitles(uris: &[String]) -> bool {
    !uris.is_empty() && uris.iter().all(|u| library::is_subtitle(Path::new(u)))
}

/// Where opened media plays: in `here` (the window it was opened in, else
/// the one used last), or, with "Open each video in a new window" on and
/// that window busy, in a new one. A window picked while idle is marked as
/// taken until its open starts, so a second open meanwhile doesn't pick it too.
/// Subtitles on their own go to the video they're for: this window's if it
/// shows one, else the one in the window used last that does; failing that,
/// whatever has a file open, in the same order.
fn route_open(shared: &Shared, here: Option<Arc<Session>>, uris: &[String]) -> Option<Arc<Session>> {
    let _routing = shared.routing.lock().unwrap_or_else(|e| e.into_inner());
    let target = here.filter(|s| !s.is_closing()).or_else(|| shared.target_session())?;
    if only_subtitles(uris) {
        let others = shared.sessions().into_iter().rev().filter(|s| !s.is_closing() && s.label != target.label);
        let candidates: Vec<_> = std::iter::once(target.clone()).chain(others).collect();
        let opened = |s: &&Arc<Session>| s.current_uri().is_some();
        let showing = candidates.iter().filter(opened).find(|s| s.engine.has_video());
        let opened = candidates.iter().find(opened);
        return Some(showing.or(opened).cloned().unwrap_or(target));
    }
    let new_window = shared.settings().open_in_new_window;
    if new_window && target.is_busy() {
        return None;
    }
    target.claimed.store(true, Ordering::Release);
    Some(target)
}

/// Plays `uris` where [`route_open`] says. Blocks (it may make a window),
/// so not on the main thread.
fn open_routed(app: &AppHandle, shared: &Arc<Shared>, here: Option<Arc<Session>>, uris: Vec<String>, play: Play, options: Vec<String>) -> Result<Arc<Session>, String> {
    match route_open(shared, here, &uris) {
        Some(session) => session.add_routed(uris, play, &options).map(|()| session),
        None => open_player(app, shared, Launch { files: uris, media_options: options, ..Launch::default() }),
    }
}

/// Files another copy of ReVLC handed over, with their libVLC options.
#[cfg_attr(target_os = "macos", allow(dead_code))]
struct HandOver {
    files: Vec<String>,
    options: Vec<String>,
}

/// Queues files another copy of ReVLC handed over, to open in the order
/// they arrived, off the main thread (creating a window can block it).
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn hand_over(app: &AppHandle, shared: &Arc<Shared>, files: Vec<String>, options: Vec<String>) {
    let hand_over = HandOver { files, options };
    let mut queue = shared.hand_overs.lock().unwrap_or_else(|e| e.into_inner());
    let hand_over = match queue.as_ref() {
        Some(tx) => match tx.send(hand_over) {
            Ok(()) => return,
            // The worker is gone: start another.
            Err(mpsc::SendError(h)) => h,
        },
        None => hand_over,
    };
    let (tx, rx) = mpsc::channel::<HandOver>();
    let _ = tx.send(hand_over);
    *queue = Some(tx);
    let (app, shared) = (app.clone(), shared.clone());
    thread::spawn(move || {
        for hand_over in rx {
            match open_handed_over(&app, &shared, hand_over) {
                // Shows the window they went to, which may be a new one.
                Ok(session) => {
                    if let Some(window) = app.get_window(&session.label) {
                        let _ = window.unminimize();
                        let _ = window.set_focus();
                    }
                }
                Err(e) => match shared.target_session() {
                    Some(session) => session.notice("error", e),
                    None => eprintln!("revlc: could not open the file: {e}"),
                },
            }
        }
    });
}

/// Plays files another copy of ReVLC handed over, where [`route_open`]
/// says. Explorer starts a copy for each file selected, so with "Open each
/// video in a new window" on, each selected video gets a window, as VLC
/// does. Blocks, so not on the main thread.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn open_handed_over(app: &AppHandle, shared: &Arc<Shared>, hand_over: HandOver) -> Result<Arc<Session>, String> {
    open_routed(app, shared, None, hand_over.files, Play::Any, hand_over.options)
}

/// Saves the audio device under the id the audio output now uses (see
/// [`VlcEngine::audio_device_id`]), so Settings shows the one in use.
fn carry_over_audio_device(vlc: &VlcEngine, mut settings: Settings, data_dir: &Path) -> Settings {
    let id = vlc.audio_device_id(&settings.audio_device);
    if id != settings.audio_device {
        settings.audio_device = id;
        if let Err(e) = settings.save(data_dir) {
            eprintln!("revlc: could not save the audio device: {e}");
        }
    }
    settings
}

/// Data pre-injected into the main window so the first frame hydrates without
/// waiting for initial IPC round-trips.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BootData {
    settings: Settings,
    defaults: Settings,
    history: Vec<UiEntry>,
    has_launch_files: bool,
    /// The last library listing, when it was made for the current folders.
    #[serde(skip_serializing_if = "Option::is_none")]
    library: Option<serde_json::Value>,
}

/// The library listing saved by the last launch, for Home's first frame. None
/// when there's no library, the folders have changed since, or it's too big
/// to inline.
fn boot_library(cache_dir: &Path, folders: &[String]) -> Option<serde_json::Value> {
    if std::fs::metadata(cache_dir.join(LIBRARY_LIST_CACHE)).ok()?.len() > BOOT_LIBRARY_MAX_BYTES {
        return None;
    }
    serde_json::from_str(&last_library(cache_dir, folders)?).ok()
}

/// The saved library listing (a [`LibraryList`] as JSON) if it was made for
/// these folders, whatever its size.
fn last_library(cache_dir: &Path, folders: &[String]) -> Option<String> {
    #[derive(Deserialize)]
    struct Saved {
        folders: Vec<String>,
        #[serde(rename = "items")]
        _items: Vec<serde::de::IgnoredAny>,
        #[serde(rename = "music")]
        _music: Vec<serde::de::IgnoredAny>,
    }
    if folders.is_empty() {
        return None;
    }
    let json = std::fs::read_to_string(cache_dir.join(LIBRARY_LIST_CACHE)).ok()?;
    (serde_json::from_str::<Saved>(&json).ok()?.folders == folders).then_some(json)
}

/// Background startup preload either still running or already joined (e.g. when
/// the macOS direct fast-path fell back to normal `setup()`).
enum PreloadState {
    Pending(thread::JoinHandle<Preloaded>),
    #[cfg(target_os = "macos")]
    Ready(Box<Preloaded>),
}

/// Everything loaded on a background thread at process entry, overlapping with
/// AppKit/Tauri initialization on the main thread.
struct Preloaded {
    data_dir: PathBuf,
    cache_dir: PathBuf,
    resource_dir: Option<PathBuf>,
    languages: Vec<String>,
    settings: Settings,
    settings_damaged: Option<store::Damaged>,
    cli: cli::Cli,
    startup_volume: bool,
    engine: Result<VlcEngine, engine::LoadError>,
    first_player: Option<Arc<dyn Engine>>,
    history: History,
    library: Library,
    meta: MetaCache,
    bookmarks: Bookmarks,
    playlists: Playlists,
    servers: Servers,
    radio: Favorites,
    vol: i32,
}

/// Computes Tauri's standard platform directories before `tauri::App` exists so
/// startup I/O and libVLC initialization can overlap with AppKit/Tauri boot.
fn predict_dirs() -> Option<(PathBuf, PathBuf, Option<PathBuf>)> {
    #[cfg(target_os = "macos")]
    {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        let data_dir = home.join("Library/Application Support/app.revlc");
        let cache_dir = home.join("Library/Caches/app.revlc");
        let resource_dir = std::env::current_exe().ok().and_then(|exe| {
            let macos = exe.parent()?;
            let contents = macos.parent()?;
            let res = contents.join("Resources");
            res.is_dir().then_some(res)
        });
        Some((data_dir, cache_dir, resource_dir))
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Builds the `initialization_script` injected into the main WebView.
fn build_init_script(boot: Option<&BootData>) -> String {
    let mut script = String::new();
    if perf::enabled() {
        script.push_str("window.__REVLC_PERF__=true;");
    }
    if std::env::var_os("REVLC_SKIP_ONBOARDING").is_some_and(|v| !v.is_empty() && v != "0") {
        script.push_str("try{localStorage.setItem('revlc.onboarded','1');}catch(_){}");
    }
    if let Some(boot) = boot
        && let Ok(json) = serde_json::to_string(boot)
    {
        // Prevent any literal `</script>` sequence inside JSON strings.
        let safe = json.replace("</", "<\\/");
        script.push_str("window.__REVLC_BOOT__=");
        script.push_str(&safe);
        script.push(';');
    }
    script
}

fn spawn_preload() -> Option<(mpsc::Receiver<BootData>, thread::JoinHandle<Preloaded>)> {
    let (data_dir, cache_dir, resource_dir) = predict_dirs()?;
    // Set VLC env vars on the main thread before spawning workers (POSIX-safe).
    vlc::prepare_env(resource_dir.as_deref());
    let args: Vec<String> = std::env::var("REVLC_VLC_ARGS").unwrap_or_default().split_whitespace().map(String::from).collect();
    let mut cli = cli::parse(std::env::args().skip(1));
    if let Ok(cwd) = std::env::current_dir() {
        cli.resolve_paths(&cwd);
    }
    let startup_volume = args.iter().chain(&cli.vlc_args).any(|a| sets_volume(a));
    let (boot_tx, boot_rx) = mpsc::sync_channel(1);
    let handle = thread::Builder::new()
        .name("startup-preload".into())
        .spawn(move || {
            let sp_total = perf::Span::start("preload_total");
            let sp_boot = perf::Span::start("preload_boot_json");
            let (settings, settings_damaged) = Settings::load(&data_dir);
            let history = History::load(data_dir.clone(), cache_dir.clone());
            let library = Library::load(&data_dir);
            // A direct launch opens on the player; returning Home lists the library.
            let has_launch_files = !cli.files.is_empty();
            let _ = boot_tx.send(BootData {
                settings: settings.clone(),
                defaults: Settings::default(),
                history: for_home(&links::Links::new(&data_dir), history.list()),
                has_launch_files,
                library: if has_launch_files { None } else { boot_library(&cache_dir, &library.folders) },
            });
            sp_boot.end();

            let sp_stores = perf::Span::start("preload_stores");
            let languages = preferred_languages();
            let meta = MetaCache::load(&cache_dir);
            let bookmarks = Bookmarks::load(&data_dir);
            let playlists = Playlists::load(&data_dir);
            let servers = Servers::load(&data_dir);
            let radio = Favorites::load(&data_dir);
            let vol = load_volume(&data_dir);
            sp_stores.end();

            let sp_vlc = perf::Span::start("preload_vlc");
            let engine = advanced::load_engine(&data_dir, resource_dir.as_deref(), &args, &cli.vlc_args, &settings, &languages);
            let settings = match &engine {
                Ok(vlc) => carry_over_audio_device(vlc, settings, &data_dir),
                Err(_) => settings,
            };
            telemetry::start(&data_dir, settings.analytics, engine.as_ref().map_or("unavailable", |v| v.version()));
            let first_player: Option<Arc<dyn Engine>> = if !cli.files.is_empty() || startup_volume {
                engine
                    .as_ref()
                    .ok()
                    .and_then(|vlc| vlc.sibling(&settings).ok())
                    .map(|p| Arc::new(p) as Arc<dyn Engine>)
            } else {
                None
            };
            sp_vlc.end();
            sp_total.end();
            Preloaded {
                data_dir,
                cache_dir,
                resource_dir,
                languages,
                settings,
                settings_damaged,
                cli,
                startup_volume,
                engine,
                first_player,
                history,
                library,
                meta,
                bookmarks,
                playlists,
                servers,
                radio,
                vol,
            }
        })
        .ok()?;
    Some((boot_rx, handle))
}

#[cfg(any(target_os = "macos", windows))]
static DIRECT_FIRST_FRAME: OnceLock<(Mutex<bool>, Condvar)> = OnceLock::new();

#[cfg(any(target_os = "macos", windows))]
fn direct_first_frame_gate() -> &'static (Mutex<bool>, Condvar) {
    DIRECT_FIRST_FRAME.get_or_init(|| (Mutex::new(false), Condvar::new()))
}

#[cfg(any(target_os = "macos", windows))]
fn signal_direct_first_frame() {
    let (lock, cv) = direct_first_frame_gate();
    let mut ready = lock.lock().unwrap_or_else(|e| e.into_inner());
    if !*ready {
        *ready = true;
        cv.notify_all();
    }
}

#[cfg(windows)]
fn attach_windows_direct_webview(window: tauri::Window, width: f64, height: f64, init_script: String) {
    let _ = thread::Builder::new().name("attach-webview-main".into()).spawn(move || {
        let (lock, cv) = direct_first_frame_gate();
        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if !*guard {
            let _ = cv.wait_timeout_while(guard, Duration::from_millis(250), |ready| !*ready);
        }
        let sp_child = perf::Span::start("direct_add_webview_child");
        let browser_args = webview_windows::additional_browser_args();
        let built = retry_while_busy(Duration::from_secs(10), Duration::from_millis(250), || {
            let (w, h) = window
                .inner_size()
                .ok()
                .zip(window.scale_factor().ok())
                .map(|(phys, scale)| {
                    let logical: tauri::LogicalSize<f64> = phys.to_logical(scale);
                    (logical.width, logical.height)
                })
                .filter(|&(w, h)| w > 0.0 && h > 0.0)
                .unwrap_or((width, height));
            let mut wb = tauri::webview::WebviewBuilder::new(roster::MAIN, tauri::WebviewUrl::App("index.html".into()))
                .auto_resize()
                .transparent(true)
                .background_color(tauri::window::Color(0, 0, 0, 0))
                .additional_browser_args(&browser_args);
            if !init_script.is_empty() {
                wb = wb.initialization_script(&init_script);
            }
            window.add_child(wb, tauri::LogicalPosition::new(0.0, 0.0), tauri::LogicalSize::new(w, h))
        });
        sp_child.end();
        match built {
            Ok(wv) => webview_windows::quiet(&wv),
            Err(e) => eprintln!("revlc: could not attach main webview: {e}"),
        }
    });
}

#[cfg(target_os = "macos")]
fn schedule_macos_menu_fallback(app_handle: AppHandle) {
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(250));
        if MENU_INSTALLED.load(Ordering::Acquire) {
            return;
        }
        let app_inner = app_handle.clone();
        let _ = app_handle.run_on_main_thread(move || {
            if MENU_INSTALLED.load(Ordering::Acquire) {
                return;
            }
            let keys: HashMap<String, String> = [
                ("newWindow", "Shift+Cmd+N"),
                ("open", "Cmd+O"),
                ("openFolder", "Shift+Cmd+O"),
                ("openUrl", "Cmd+N"),
                ("queue", "Cmd+L"),
            ]
            .into_iter()
            .map(|(a, k)| (a.to_string(), k.to_string()))
            .collect();
            if let Ok(menu) = menu::build(&app_inner, &keys, chosen_visualisation(&app_inner)) {
                let _ = app_inner.set_menu(menu);
                shortcut_recording::menu_replaced();
                MENU_INSTALLED.store(true, Ordering::Release);
            }
        });
    });
}

/// On macOS direct file launches (`revlc video.mp4`), builds a bare native
/// `Window`, attaches the video `NSView`, initializes `Shared`/`Session`, and
/// starts libVLC decoding *before* `app.run()` and *before* `WKWebView` init.
/// Returns `Ok(true)` if the direct fast-path succeeded (so `setup` only needs
/// to attach the transparent `WKWebView` child overlay).
#[cfg(target_os = "macos")]
fn start_macos_direct_playback(
    app: &tauri::App,
    preload_slot: &Mutex<Option<PreloadState>>,
) -> Result<bool, Box<dyn std::error::Error>> {
    let resource_dir = app.path().resource_dir().ok();
    let data_dir = app.path().app_data_dir()?;
    let cache_dir = app.path().app_cache_dir()?;
    let sp_join = perf::Span::start("direct_preload_join");
    let joined = match preload_slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
        Some(PreloadState::Pending(h)) => h.join().ok(),
        Some(PreloadState::Ready(p)) => Some(*p),
        None => None,
    };
    let preloaded = joined.filter(|p| p.data_dir == data_dir && p.cache_dir == cache_dir && p.resource_dir == resource_dir);
    sp_join.end_with(serde_json::json!({ "hit": preloaded.is_some() }));

    let Some(p) = preloaded else {
        return Ok(false);
    };
    if p.engine.is_err() || p.first_player.is_none() {
        // Preserve the already-joined Preloaded so setup() doesn't double-load
        // libVLC or lose damaged-file notices.
        *preload_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(PreloadState::Ready(Box::new(p)));
        return Ok(false);
    }

    let sp_win = perf::Span::start("early_native_window");
    let (config, spot) = first_window_config(app)?;
    let window = tauri::WindowBuilder::from_config(app, &config)?.build()?;
    placement::opened(&window, spot.as_ref());
    sp_win.end();

    let (Ok(vlc), Some(first_player)) = (p.engine, p.first_player) else {
        unreachable!("validated above");
    };

    let ns_window = window.ns_window()?;
    let video = surface_macos::attach_window(ns_window).map_err(std::io::Error::other)?;
    let video_ptr = objc2::rc::Retained::as_ptr(&video) as *mut std::ffi::c_void;
    first_player.set_nsview(video_ptr);
    EARLY_VIDEO.with(|slot| *slot.borrow_mut() = Some(video));
    perf::mark("surface_attached", None, serde_json::json!({ "label": roster::MAIN, "direct": true }));

    let (history_saves, history_rx) = mpsc::channel();
    let app_handle = app.handle().clone();
    let ui: Arc<dyn UiEvents> = Arc::new(app_handle.clone());
    let shared = Arc::new_cyclic(|me| Shared {
        engine: Arc::new(vlc),
        extensions: extension_host::Extensions::new(me.clone(), ui.clone(), &data_dir),
        links: links::Links::new(&data_dir),
        ui,
        history: Mutex::new(p.history),
        settings: Mutex::new(p.settings),
        languages: p.languages,
        fonts: OnceLock::new(),
        library: Mutex::new(p.library),
        thumbs: Thumbnails::default(),
        meta_scanner: MetaScanner::default(),
        thumbs_dir: cache_dir.join("thumbs"),
        embedded_art_dir: cache_dir.join("embedded"),
        scrub_dir: cache_dir.join("scrub"),
        scrub_passes_active: Arc::new((Mutex::new(0), Condvar::new())),
        meta: Mutex::new(p.meta),
        bookmarks: Mutex::new(p.bookmarks),
        kept_store: kept::Store::new(&data_dir),
        playlists: Mutex::new(p.playlists),
        servers: Mutex::new(p.servers),
        radio: Mutex::new(p.radio),
        library_scan: Mutex::default(),
        removed_folders: Mutex::default(),
        history_saves,
        history_write: Mutex::default(),
        settings_change: Mutex::default(),
        volume: AtomicI32::new(p.vol),
        volume_save_queued: AtomicBool::new(false),
        volume_write_scheduled: AtomicBool::new(false),
        startup_volume: p.startup_volume,
        volume_frozen: AtomicBool::new(false),
        volume_publish: Mutex::default(),
        volume_write: Mutex::default(),
        registry: Mutex::default(),
        routing: Mutex::default(),
        network_users: Mutex::default(),
        hand_overs: Mutex::default(),
        data_dir,
    });

    let scrub_dir = shared.scrub_dir.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(5));
        scrub::prune(&scrub_dir);
    });
    let thumb_workers = thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(2, 3));
    for i in 0..thumb_workers {
        let thumbs = shared.clone();
        thread::Builder::new().name(format!("thumbnails-{i}")).spawn(move || make_thumbnails(thumbs))?;
    }
    let meta_workers = thread::available_parallelism().map_or(4, |n| n.get().clamp(2, 6));
    for i in 0..meta_workers {
        let scanner = shared.clone();
        thread::Builder::new().name(format!("meta-scan-{i}")).spawn(move || scan_metadata_worker(scanner))?;
    }
    let saver = shared.clone();
    thread::Builder::new().name("history".into()).spawn(move || {
        while history_rx.recv().is_ok() {
            history_rx.try_iter().for_each(drop);
            let _ = saver.write_history(true);
        }
    })?;
    app.manage(Players(Ok(shared.clone())));

    let launch = Launch { files: p.cli.files, media_options: p.cli.media_options, fullscreen: p.cli.fullscreen, play_and_exit: p.cli.play_and_exit, shuffle: p.cli.shuffle, repeat: p.cli.repeat };
    let label = shared.registry().windows.open();
    let session = Arc::new(Session::new(shared.clone(), label.clone(), first_player, &launch));
    shared.registry().sessions.insert(label.clone(), session.clone());
    let (tx, rx) = mpsc::channel();
    session.engine.subscribe(tx);
    let pump = session.clone();
    thread::Builder::new().name(format!("vlc-events-{label}")).spawn(move || pump_events(pump, rx))?;

    advanced::restore_window(app.handle());
    learn_window_size(app.handle(), &session);
    if let Err(e) = session.add_with_options(launch.files, true, &launch.media_options) {
        session.notice("error", e);
    }
    if !p.cli.ignored.is_empty() {
        session.notice("error", format!("Ignored command-line options: {}", p.cli.ignored.join(" ")));
    }
    if !shared.engine.rejected_args().is_empty() {
        session.notice("error", format!("These start-up options don't work, so ReVLC started without them: {}", shared.engine.rejected_args().join(" ")));
    }
    if let Some(text) = advanced::take_notice() {
        session.notice("error", text);
    }
    let kept = |d: &store::Damaged| d.aside.as_ref().map(|p| format!(" The old file is kept at {}", p.display())).unwrap_or_default();
    if let Some(d) = &p.settings_damaged {
        session.notice("error", format!("Your settings couldn't be read, so they're back to the defaults, with usage statistics off.{}", kept(d)));
    }
    if let Some(d) = shared.bookmarks().damaged.take() {
        session.notice("error", format!("Your bookmarks couldn't be read, so they start empty.{}", kept(&d)));
    }
    if let Some(d) = shared.library().damaged.take() {
        session.notice("error", format!("Your library folders couldn't be read, so the library starts empty.{}", kept(&d)));
    }

    // The extensions that were on, now that there is a window for them.
    let restoring = shared.clone();
    thread::Builder::new().name("extensions".into()).spawn(move || restoring.extensions.restore())?;

    // Start libVLC decoding immediately on a worker thread before app.run()!
    let ready_session = session.clone();
    thread::spawn(move || {
        perf::mark("direct_mark_ready", None, serde_json::Value::Null);
        ready_session.mark_ready();
        if !ready_session.active_playback.load(Ordering::Acquire) {
            signal_direct_first_frame();
        }
    });
    Ok(true)
}

fn setup(
    app: &mut tauri::App,
    boot_rx: Option<mpsc::Receiver<BootData>>,
    preload: Option<PreloadState>,
    direct_overlay_script: Option<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    perf::mark("setup_enter", None, serde_json::Value::Null);
    let sp_setup = perf::Span::start("setup_total");
    #[cfg(target_os = "macos")]
    if let Some(init_script) = direct_overlay_script {
        updater::start(app.handle());
        schedule_macos_menu_fallback(app.handle().clone());
        if let Some(shared) = shared_of(app.handle()) {
            let early = std::mem::take(&mut *EARLY_OPENS.lock().unwrap_or_else(|e| e.into_inner()));
            if !early.is_empty()
                && let Some(session) = shared.session(roster::MAIN)
                && let Err(e) = session.add(early, true)
            {
                session.notice("error", e);
            }
            if let Some(window) = app.get_window(roster::MAIN) {
                let config = app.config().app.windows.iter().find(|w| w.label == roster::MAIN).ok_or("main window missing from tauri.conf")?.clone();
                let session = shared.session(roster::MAIN);
                let app_handle = app.handle().clone();
                // `window.add_child` dispatches onto the main thread via channel,
                // so invoke it from a worker thread to avoid deadlocking `setup`.
                // Wait briefly for libVLC's video output (`EventKind::Vout`) to
                // present its first frame so WKWebView creation never starves
                // `vout_macosx` on the main thread during direct video launches.
                thread::spawn(move || {
                    let (lock, cv) = direct_first_frame_gate();
                    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    if !*guard {
                        let _ = cv.wait_timeout_while(guard, Duration::from_millis(250), |ready| !*ready);
                    }
                    if session.as_ref().is_none_or(|s| s.is_closing()) {
                        let _ = app_handle.run_on_main_thread(|| {
                            EARLY_VIDEO.with(|slot| drop(slot.borrow_mut().take()));
                        });
                        return;
                    }
                    let sp_child = perf::Span::start("direct_add_webview_child");
                    let mut wb = tauri::webview::WebviewBuilder::from_config(&config);
                    if !init_script.is_empty() {
                        wb = wb.initialization_script(&init_script);
                    }
                    let (w, h) = window
                        .inner_size()
                        .ok()
                        .zip(window.scale_factor().ok())
                        .map(|(phys, scale)| {
                            let logical: tauri::LogicalSize<f64> = phys.to_logical(scale);
                            (logical.width, logical.height)
                        })
                        .filter(|&(w, h)| w > 0.0 && h > 0.0)
                        .unwrap_or((config.width, config.height));
                    let res = window.add_child(
                        wb,
                        tauri::LogicalPosition::new(0.0, 0.0),
                        tauri::LogicalSize::new(w, h),
                    );
                    sp_child.end();
                    match (res, session) {
                        (Ok(webview), Some(session)) => {
                            let app_cleanup = app_handle.clone();
                            let with_res = webview.with_webview(move |wv| {
                                let Some(video) = EARLY_VIDEO.with(|slot| slot.borrow_mut().take()) else {
                                    return;
                                };
                                if session.is_closing() {
                                    drop(video);
                                    return;
                                }
                                let (ui, label) = (session.ui.clone(), session.label.clone());
                                let last = std::cell::Cell::new(Instant::now() - Duration::from_secs(1));
                                let on_pointer = move || {
                                    if last.get().elapsed() >= Duration::from_millis(150) {
                                        last.set(Instant::now());
                                        ui.emit_to_json(&label, "native://pointer", serde_json::Value::Null);
                                    }
                                };
                                match surface_macos::finish_overlay(video, wv.inner(), wv.ns_window(), on_pointer) {
                                    Ok(surface) => {
                                        SURFACES.with(|s| s.borrow_mut().insert(session.label.clone(), surface));
                                    }
                                    Err(e) => eprintln!("revlc: could not finish video overlay: {e}"),
                                }
                            });
                            if with_res.is_err() {
                                let _ = app_cleanup.run_on_main_thread(|| {
                                    EARLY_VIDEO.with(|slot| drop(slot.borrow_mut().take()));
                                });
                            }
                        }
                        (res, _) => {
                            if let Err(e) = res {
                                eprintln!("revlc: could not attach main webview: {e}");
                            }
                            let _ = app_handle.run_on_main_thread(|| {
                                EARLY_VIDEO.with(|slot| drop(slot.borrow_mut().take()));
                            });
                        }
                    }
                });
            } else {
                EARLY_VIDEO.with(|slot| drop(slot.borrow_mut().take()));
            }
        } else {
            EARLY_VIDEO.with(|slot| drop(slot.borrow_mut().take()));
        }
        sp_setup.end();
        return Ok(());
    }
    #[cfg(not(target_os = "macos"))]
    let _ = direct_overlay_script;

    // On Windows, load BootData (settings + history) up front (~1 ms) so both
    // Home and Direct launches get zero-IPC window.__REVLC_BOOT__ hydration,
    // and avoid running libVLC DLL loading concurrently with window/WebView2
    // creation (which triggers Windows LdrpLoaderLock contention).
    #[cfg(windows)]
    let win_boot = {
        let resource_dir = app.path().resource_dir().ok();
        let data_dir = app.path().app_data_dir()?;
        let cache_dir = app.path().app_cache_dir()?;
        let sp_boot = perf::Span::start("setup_boot_json");
        let (settings, settings_damaged) = Settings::load(&data_dir);
        let history = History::load(data_dir.clone(), cache_dir.clone());
        let args: Vec<String> = std::env::var("REVLC_VLC_ARGS").unwrap_or_default().split_whitespace().map(String::from).collect();
        let mut cli = cli::parse(std::env::args().skip(1));
        if let Ok(cwd) = std::env::current_dir() {
            cli.resolve_paths(&cwd);
        }
        let startup_volume = args.iter().chain(&cli.vlc_args).any(|a| sets_volume(a));
        let has_launch_files = !cli.files.is_empty();
        let boot = BootData {
            settings: settings.clone(),
            defaults: Settings::default(),
            history: for_home(&links::Links::new(&data_dir), history.list()),
            has_launch_files,
            library: if has_launch_files { None } else { boot_library(&cache_dir, &Library::load(&data_dir).folders) },
        };
        sp_boot.end();
        (resource_dir, data_dir, cache_dir, settings, settings_damaged, history, args, cli, startup_volume, boot)
    };

    #[cfg(windows)]
    if !win_boot.7.files.is_empty() {
        let (resource_dir, data_dir, cache_dir, settings, settings_damaged, history, args, cli, startup_volume, mut boot) = win_boot;
        // Direct file launch on Windows:
        // 1. Create bare native window + video HWND first (~35 ms, no LdrpLoaderLock contention).
        // 2. Load libVLC sequentially (~26 ms with plugins.dat) and start playback immediately.
        // 3. Attach transparent WebView2 overlay after EventKind::Vout (250 ms fallback).
        let sp_nwin = perf::Span::start("early_native_window");
        let (config, spot) = first_window_config(app)?;
        let mut wb = tauri::Window::builder(app, roster::MAIN)
            .title(&config.title)
            .inner_size(config.width, config.height)
            .decorations(config.decorations)
            .background_color(tauri::window::Color(0, 0, 0, 255));
        if let (Some(mw), Some(mh)) = (config.min_width, config.min_height) {
            wb = wb.min_inner_size(mw, mh);
        }
        if let (Some(x), Some(y)) = (config.x, config.y) {
            wb = wb.position(x, y);
        } else if config.center {
            wb = wb.center();
        }
        let win = wb.build()?;
        placement::opened(&win, spot.as_ref());
        sp_nwin.end();
        let video_hwnd = surface_windows::attach(win.hwnd()?.0)?;
        perf::mark("surface_attached", None, serde_json::json!({ "label": roster::MAIN, "direct": true }));

        updater::start(app.handle());
        let languages = preferred_languages();
        let sp_vlc = perf::Span::start("setup_vlc_load");
        let engine = advanced::load_engine(&data_dir, resource_dir.as_deref(), &args, &cli.vlc_args, &settings, &languages);
        sp_vlc.end();
        let settings = match &engine {
            Ok(vlc) => carry_over_audio_device(vlc, settings, &data_dir),
            Err(_) => settings,
        };
        boot.settings = settings.clone();
        let init_script = build_init_script(Some(&boot));
        telemetry::start(&data_dir, settings.analytics, engine.as_ref().map_or("unavailable", |v| v.version()));
        let sp_stores = perf::Span::start("setup_stores_load");
        let library = Library::load(&data_dir);
        let meta = MetaCache::load(&cache_dir);
        let bookmarks = Bookmarks::load(&data_dir);
        let playlists = Playlists::load(&data_dir);
        let servers = Servers::load(&data_dir);
        let radio = Favorites::load(&data_dir);
        let vol = load_volume(&data_dir);
        sp_stores.end();

        let engine: Arc<dyn Engine> = match engine {
            Ok(vlc) => Arc::new(vlc),
            Err(e) => {
                telemetry::capture("engine_failed", serde_json::json!({ "stage": e.stage }));
                eprintln!("revlc: {}", e.message);
                app.manage(Players(Err(e.message)));
                signal_direct_first_frame();
                attach_windows_direct_webview(win, config.width, config.height, init_script);
                sp_setup.end();
                return Ok(());
            }
        };

        let (history_saves, history_rx) = mpsc::channel();
        let app_handle = app.handle().clone();
        let ui: Arc<dyn UiEvents> = Arc::new(app_handle.clone());
        let shared = Arc::new_cyclic(|me| Shared {
            engine,
            extensions: extension_host::Extensions::new(me.clone(), ui.clone(), &data_dir),
            links: links::Links::new(&data_dir),
            ui,
            history: Mutex::new(history),
            settings: Mutex::new(settings.clone()),
            languages,
            fonts: OnceLock::new(),
            library: Mutex::new(library),
            thumbs: Thumbnails::default(),
            meta_scanner: MetaScanner::default(),
            thumbs_dir: cache_dir.join("thumbs"),
            embedded_art_dir: cache_dir.join("embedded"),
            scrub_dir: cache_dir.join("scrub"),
            scrub_passes_active: Arc::new((Mutex::new(0), Condvar::new())),
            meta: Mutex::new(meta),
            bookmarks: Mutex::new(bookmarks),
            kept_store: kept::Store::new(&data_dir),
            playlists: Mutex::new(playlists),
            servers: Mutex::new(servers),
            radio: Mutex::new(radio),
            library_scan: Mutex::default(),
            removed_folders: Mutex::default(),
            history_saves,
            history_write: Mutex::default(),
            settings_change: Mutex::default(),
            volume: AtomicI32::new(vol),
            volume_save_queued: AtomicBool::new(false),
            volume_write_scheduled: AtomicBool::new(false),
            startup_volume,
            volume_frozen: AtomicBool::new(false),
            volume_publish: Mutex::default(),
            volume_write: Mutex::default(),
            registry: Mutex::default(),
            routing: Mutex::default(),
            network_users: Mutex::default(),
            hand_overs: Mutex::default(),
            data_dir,
        });
        let scrub_dir = shared.scrub_dir.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(5));
            scrub::prune(&scrub_dir);
        });
        let thumb_workers = thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(2, 3));
        for i in 0..thumb_workers {
            let thumbs = shared.clone();
            thread::Builder::new().name(format!("thumbnails-{i}")).spawn(move || make_thumbnails(thumbs))?;
        }
        let meta_workers = thread::available_parallelism().map_or(4, |n| n.get().clamp(2, 6));
        for i in 0..meta_workers {
            let scanner = shared.clone();
            thread::Builder::new().name(format!("meta-scan-{i}")).spawn(move || scan_metadata_worker(scanner))?;
        }
        let saver = shared.clone();
        thread::Builder::new().name("history".into()).spawn(move || {
            while history_rx.recv().is_ok() {
                history_rx.try_iter().for_each(drop);
                let _ = saver.write_history(true);
            }
        })?;
        app.manage(Players(Ok(shared.clone())));

        let launch = Launch { files: cli.files, media_options: cli.media_options, fullscreen: cli.fullscreen, play_and_exit: cli.play_and_exit, shuffle: cli.shuffle, repeat: cli.repeat };
        let label = shared.registry().windows.open();
        let session = {
            let _changing = shared.settings_change.lock().unwrap_or_else(|e| e.into_inner());
            let s = shared.settings().clone();
            let engine = shared.new_player(&s)?;
            let session = Arc::new(Session::new(shared.clone(), label.clone(), engine, &launch));
            shared.registry().sessions.insert(label.clone(), session.clone());
            session
        };
        let (tx, rx) = mpsc::channel();
        session.engine.subscribe(tx);
        let pump = session.clone();
        thread::Builder::new().name(format!("vlc-events-{label}")).spawn(move || pump_events(pump, rx))?;
        session.engine.set_hwnd(video_hwnd);
        advanced::restore_window(app.handle());
        learn_window_size(app.handle(), &session);
        if let Err(e) = session.add_with_options(launch.files, true, &launch.media_options) {
            session.notice("error", e);
        }
        let ready_session = session.clone();
        thread::spawn(move || {
            perf::mark("direct_mark_ready", None, serde_json::Value::Null);
            ready_session.mark_ready();
            if !ready_session.active_playback.load(Ordering::Acquire) {
                signal_direct_first_frame();
            }
        });
        attach_windows_direct_webview(win, config.width, config.height, init_script);
        // The extensions that were on, now that there is a window for them.
        let restoring = shared.clone();
        thread::Builder::new().name("extensions".into()).spawn(move || restoring.extensions.restore())?;

        if !cli.ignored.is_empty() {
            session.notice("error", format!("Ignored command-line options: {}", cli.ignored.join(" ")));
        }
        if !shared.engine.rejected_args().is_empty() {
            session.notice("error", format!("These start-up options don't work, so ReVLC started without them: {}", shared.engine.rejected_args().join(" ")));
        }
        if let Some(text) = advanced::take_notice() {
            session.notice("error", text);
        }
        let kept = |d: &store::Damaged| d.aside.as_ref().map(|p| format!(" The old file is kept at {}", p.display())).unwrap_or_default();
        if let Some(d) = &settings_damaged {
            session.notice("error", format!("Your settings couldn't be read, so they're back to the defaults, with usage statistics off.{}", kept(d)));
        }
        if let Some(d) = shared.bookmarks().damaged.take() {
            session.notice("error", format!("Your bookmarks couldn't be read, so they start empty.{}", kept(&d)));
        }
        if let Some(d) = shared.library().damaged.take() {
            session.notice("error", format!("Your library folders couldn't be read, so the library starts empty.{}", kept(&d)));
        }
        let early = std::mem::take(&mut *EARLY_OPENS.lock().unwrap_or_else(|e| e.into_inner()));
        if let Err(e) = session.add(early, true) {
            session.notice("error", e);
        }
        {
            let mut early = EARLY_HAND_OVERS.lock().unwrap_or_else(|e| e.into_inner());
            for HandOver { files, options } in early.take().unwrap_or_default() {
                hand_over(&app_handle, &shared, files, options);
            }
        }
        sp_setup.end();
        return Ok(());
    }

    #[cfg(windows)]
    let (boot_data, win_home_preloaded) = {
        let (_, _, _, settings, settings_damaged, history, args, cli, startup_volume, boot) = win_boot;
        (Some(boot), Some((settings, settings_damaged, history, args, cli, startup_volume)))
    };
    #[cfg(not(windows))]
    let boot_data = boot_rx.and_then(|rx| rx.recv_timeout(Duration::from_millis(50)).ok());
    #[cfg(windows)]
    let _ = boot_rx;
    let init_script = build_init_script(boot_data.as_ref());
    if app.get_webview_window("main").is_none() {
        let sp = perf::Span::start("setup_main_window");
        main_window(app, &init_script)?;
        sp.end();
    }
    let sp = perf::Span::start("setup_updater");
    updater::start(app.handle());
    sp.end();
    let resource_dir = app.path().resource_dir().ok();
    let data_dir = app.path().app_data_dir()?;
    let cache_dir = app.path().app_cache_dir()?;

    // Defer default macOS menu creation off the launch critical path: in normal
    // boots App.svelte installs the full shortcut menu right after first paint.
    // This fallback ensures Settings... is still reachable if the engine fails.
    #[cfg(target_os = "macos")]
    schedule_macos_menu_fallback(app.handle().clone());

    let sp_join = perf::Span::start("setup_preload_join");
    let preloaded = preload
        .and_then(|state| match state {
            PreloadState::Pending(h) => h.join().ok(),
            #[cfg(target_os = "macos")]
            PreloadState::Ready(p) => Some(*p),
        })
        .filter(|p| p.data_dir == data_dir && p.cache_dir == cache_dir && p.resource_dir == resource_dir);
    sp_join.end_with(serde_json::json!({ "hit": preloaded.is_some() }));

    let (
        languages,
        settings,
        settings_damaged,
        cli,
        startup_volume,
        engine,
        first_player,
        history,
        library,
        meta,
        bookmarks,
        playlists,
        servers,
        radio,
        vol,
    ) = if let Some(p) = preloaded {
        (
            p.languages,
            p.settings,
            p.settings_damaged,
            p.cli,
            p.startup_volume,
            p.engine,
            p.first_player,
            p.history,
            p.library,
            p.meta,
            p.bookmarks,
            p.playlists,
            p.servers,
            p.radio,
            p.vol,
        )
    } else {
        let languages = preferred_languages();
        #[cfg(windows)]
        let (settings, settings_damaged, history, args, cli, startup_volume) = win_home_preloaded.unwrap();
        #[cfg(not(windows))]
        let (settings, settings_damaged, history, args, cli, startup_volume) = {
            let sp = perf::Span::start("setup_settings_load");
            let (settings, settings_damaged) = Settings::load(&data_dir);
            sp.end();
            // Extra libVLC options for debugging, e.g. REVLC_VLC_ARGS="--verbose=2".
            let args: Vec<String> = std::env::var("REVLC_VLC_ARGS").unwrap_or_default().split_whitespace().map(String::from).collect();
            let mut cli = cli::parse(std::env::args().skip(1));
            if let Ok(cwd) = std::env::current_dir() {
                cli.resolve_paths(&cwd);
            }
            let startup_volume = args.iter().chain(&cli.vlc_args).any(|a| sets_volume(a));
            let history = History::load(data_dir.clone(), cache_dir.clone());
            (settings, settings_damaged, history, args, cli, startup_volume)
        };
        let sp_vlc = perf::Span::start("setup_vlc_load");
        let engine = advanced::load_engine(&data_dir, resource_dir.as_deref(), &args, &cli.vlc_args, &settings, &languages);
        sp_vlc.end();
        let sp_audio = perf::Span::start("setup_audio_device_carryover");
        let settings = match &engine {
            Ok(vlc) => carry_over_audio_device(vlc, settings, &data_dir),
            Err(_) => settings,
        };
        sp_audio.end();
        let sp_tel = perf::Span::start("setup_telemetry_start");
        telemetry::start(&data_dir, settings.analytics, engine.as_ref().map_or("unavailable", |v| v.version()));
        sp_tel.end();
        let sp_stores = perf::Span::start("setup_stores_load");
        let library = Library::load(&data_dir);
        let meta = MetaCache::load(&cache_dir);
        let bookmarks = Bookmarks::load(&data_dir);
        let playlists = Playlists::load(&data_dir);
        let servers = Servers::load(&data_dir);
        let radio = Favorites::load(&data_dir);
        let vol = load_volume(&data_dir);
        sp_stores.end();
        (languages, settings, settings_damaged, cli, startup_volume, engine, None, history, library, meta, bookmarks, playlists, servers, radio, vol)
    };

    let engine: Arc<dyn Engine> = match engine {
        Ok(vlc) => Arc::new(vlc),
        Err(e) => {
            // Nothing can play. The message names paths, so only the stage is sent.
            telemetry::capture("engine_failed", serde_json::json!({ "stage": e.stage }));
            eprintln!("revlc: {}", e.message);
            app.manage(Players(Err(e.message)));
            return Ok(());
        }
    };
    let (history_saves, history_rx) = mpsc::channel();
    let app_handle = app.handle().clone();
    let ui: Arc<dyn UiEvents> = Arc::new(app_handle.clone());
    let shared = Arc::new_cyclic(|me| Shared {
        engine,
        extensions: extension_host::Extensions::new(me.clone(), ui.clone(), &data_dir),
        links: links::Links::new(&data_dir),
        ui,
        history: Mutex::new(history),
        settings: Mutex::new(settings.clone()),
        languages,
        fonts: OnceLock::new(),
        library: Mutex::new(library),
        thumbs: Thumbnails::default(),
        meta_scanner: MetaScanner::default(),
        thumbs_dir: cache_dir.join("thumbs"),
        embedded_art_dir: cache_dir.join("embedded"),
        scrub_dir: cache_dir.join("scrub"),
        scrub_passes_active: Arc::new((Mutex::new(0), Condvar::new())),
        meta: Mutex::new(meta),
        bookmarks: Mutex::new(bookmarks),
        kept_store: kept::Store::new(&data_dir),
        playlists: Mutex::new(playlists),
        servers: Mutex::new(servers),
        radio: Mutex::new(radio),
        library_scan: Mutex::default(),
        removed_folders: Mutex::default(),
        history_saves,
        history_write: Mutex::default(),
        settings_change: Mutex::default(),
        volume: AtomicI32::new(vol),
        volume_save_queued: AtomicBool::new(false),
        volume_write_scheduled: AtomicBool::new(false),
        startup_volume,
        volume_frozen: AtomicBool::new(false),
        volume_publish: Mutex::default(),
        volume_write: Mutex::default(),
        registry: Mutex::default(),
        routing: Mutex::default(),
        network_users: Mutex::default(),
        hand_overs: Mutex::default(),
        data_dir,
    });

    let sp_threads = perf::Span::start("setup_threads_spawn");
    let scrub_dir = shared.scrub_dir.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(5));
        scrub::prune(&scrub_dir);
    });
    let thumb_workers = thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(2, 3));
    for i in 0..thumb_workers {
        let thumbs = shared.clone();
        thread::Builder::new().name(format!("thumbnails-{i}")).spawn(move || make_thumbnails(thumbs))?;
    }
    let meta_workers = thread::available_parallelism().map_or(4, |n| n.get().clamp(2, 6));
    for i in 0..meta_workers {
        let scanner = shared.clone();
        thread::Builder::new().name(format!("meta-scan-{i}")).spawn(move || scan_metadata_worker(scanner))?;
    }
    let saver = shared.clone();
    thread::Builder::new().name("history".into()).spawn(move || {
        while history_rx.recv().is_ok() {
            // One write covers every request that came meanwhile.
            history_rx.try_iter().for_each(drop);
            let _ = saver.write_history(true);
        }
    })?;
    sp_threads.end_with(serde_json::json!({ "meta_workers": meta_workers }));
    app.manage(Players(Ok(shared.clone())));

    // The first window gets the command line: its files, then any Finder
    // opened before now.
    let launch = Launch { files: cli.files, media_options: cli.media_options, fullscreen: cli.fullscreen, play_and_exit: cli.play_and_exit, shuffle: cli.shuffle, repeat: cli.repeat };
    let session = open_player_with_engine(&app_handle, &shared, launch, first_player)?;
    // The extensions that were on, now that there is a window for them.
    let restoring = shared.clone();
    thread::Builder::new().name("extensions".into()).spawn(move || restoring.extensions.restore())?;
    if !cli.ignored.is_empty() {
        session.notice("error", format!("Ignored command-line options: {}", cli.ignored.join(" ")));
    }
    if !shared.engine.rejected_args().is_empty() {
        session.notice("error", format!("These start-up options don't work, so ReVLC started without them: {}", shared.engine.rejected_args().join(" ")));
    }
    if let Some(text) = advanced::take_notice() {
        session.notice("error", text);
    }
    // Files that couldn't be read were moved aside; say so, like the history's.
    let kept = |d: &store::Damaged| d.aside.as_ref().map(|p| format!(" The old file is kept at {}", p.display())).unwrap_or_default();
    if let Some(d) = &settings_damaged {
        session.notice("error", format!("Your settings couldn't be read, so they're back to the defaults, with usage statistics off.{}", kept(d)));
    }
    if let Some(d) = shared.bookmarks().damaged.take() {
        session.notice("error", format!("Your bookmarks couldn't be read, so they start empty.{}", kept(&d)));
    }
    if let Some(d) = shared.library().damaged.take() {
        session.notice("error", format!("Your library folders couldn't be read, so the library starts empty.{}", kept(&d)));
    }
    let early = std::mem::take(&mut *EARLY_OPENS.lock().unwrap_or_else(|e| e.into_inner()));
    if let Err(e) = session.add(early, true) {
        session.notice("error", e);
    }
    // Other copies' files, routed like any open now that there's a window.
    // Queued under the lock, so a hand-over coming meanwhile goes after them.
    #[cfg(any(windows, target_os = "linux"))]
    {
        let mut early = EARLY_HAND_OVERS.lock().unwrap_or_else(|e| e.into_inner());
        for HandOver { files, options } in early.take().unwrap_or_default() {
            hand_over(&app_handle, &shared, files, options);
        }
    }
    #[cfg(windows)]
    {
        let trim_app = app_handle.clone();
        let trim_shared = shared.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(250));
            let busy: Vec<String> = trim_shared
                .sessions()
                .into_iter()
                .filter(|s| s.is_busy())
                .map(|s| s.label.clone())
                .collect();
            webview_windows::trim_idle_windows(&trim_app, &busy);
        });
    }
    sp_setup.end();
    Ok(())
}

/// Builds the player window from its tauri.conf entry (marked not to be made
/// there, in each platform's file too: those replace the list). Started again right after a copy was closed or killed, Windows can
/// still have that copy's WebView2 helpers holding the profile folder for a
/// few seconds, and making the web view fails with "the requested resource is
/// in use"; that failure is waited out.
fn main_window(app: &tauri::App, init_script: &str) -> Result<(), Box<dyn std::error::Error>> {
    let (config, spot) = first_window_config(app)?;
    #[cfg(windows)]
    let browser_args = webview_windows::additional_browser_args();
    retry_while_busy(Duration::from_secs(10), Duration::from_millis(250), || {
        let mut b = WebviewWindowBuilder::from_config(app, &config)?;
        #[cfg(windows)]
        {
            b = b.additional_browser_args(&browser_args);
        }
        if !init_script.is_empty() {
            b = b.initialization_script(init_script);
        }
        b.build()
    })?;
    if let Some(window) = app.get_window(roster::MAIN) {
        placement::opened(&window, spot.as_ref());
    }
    Ok(())
}

/// Runs `attempt` until it succeeds, fails some other way, or `limit` passes
/// with it still failing because the web view's profile is busy.
fn retry_while_busy<T, E: std::fmt::Display>(limit: Duration, pause: Duration, mut attempt: impl FnMut() -> Result<T, E>) -> Result<T, E> {
    let start = Instant::now();
    loop {
        match attempt() {
            Err(e) if webview_busy(&e.to_string()) && start.elapsed() < limit => {
                eprintln!("revlc: web view busy, trying again: {e}");
                thread::sleep(pause);
            }
            done => return done,
        }
    }
}

/// Whether a web view error is WebView2's ERROR_BUSY (0x800700AA): another
/// process is still using the profile folder.
fn webview_busy(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    error.contains("0x800700aa") || error.contains("resource is in use")
}

/// Tells the user ReVLC can't start, in a dialog on Windows (where there's no
/// terminal to read), and exits.
fn fail_to_start(error: &dyn std::fmt::Display) -> ! {
    let error = error.to_string();
    let mut message = format!("ReVLC couldn't start.\n\n{error}");
    if webview_busy(&error) {
        message.push_str("\n\nA copy of ReVLC that was just closed may still be shutting down. Wait a moment, then open ReVLC again.");
    }
    eprintln!("revlc: {message}");
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let (text, caption) = (wide(&message), wide("ReVLC"));
        // SAFETY: both strings are NUL-terminated and outlive the call.
        unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), MB_OK | MB_ICONERROR) };
    }
    std::process::exit(1)
}

/// Has a panic on any thread end the app, once it's been reported. Going on
/// would leave a thread missing or something half done, and libVLC and the
/// system can't be unwound through. (Not `panic = "abort"`, which would end
/// it for errors in add-ons too: see Cargo.toml.)
fn end_on_panic() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        report(panic);
        std::process::abort();
    }));
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    end_on_panic();
    perf::init();
    now_playing::name_app();
    #[cfg(target_os = "linux")]
    surface_linux::init();
    let (boot_rx, preload_handle) = match spawn_preload() {
        Some((rx, h)) => (Some(rx), Some(h)),
        None => (None, None),
    };
    let preload_shared: Arc<Mutex<Option<PreloadState>>> = Arc::new(Mutex::new(preload_handle.map(PreloadState::Pending)));
    let preload_for_setup = Arc::clone(&preload_shared);
    let direct_overlay_shared: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let direct_overlay_for_setup = Arc::clone(&direct_overlay_shared);
    #[cfg(not(target_os = "macos"))]
    let mut boot_slot = boot_rx;
    #[cfg(target_os = "macos")]
    let mut boot_slot: Option<mpsc::Receiver<BootData>> = None;
    #[cfg(target_os = "macos")]
    late_answers::ignore();
    let builder = tauri::Builder::default().manage(convert::Jobs::default()).manage(stream::Streams::default());
    // Windows starts a new process for each file opened from Explorer; it
    // hands its files to the running copy and exits. They play where
    // [`open_handed_over`] says.
    #[cfg(any(windows, target_os = "linux"))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, cwd| {
        // libVLC has started, so only the files and their start times count.
        let mut cli = cli::parse(args.into_iter().skip(1));
        cli.resolve_paths(Path::new(&cwd));
        if cli.files.is_empty() {
            // Started again with nothing to open: show the window used last.
            if let Some(window) = target_label(app).and_then(|label| app.get_window(&label)) {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
            return;
        }
        {
            let mut early = EARLY_HAND_OVERS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(early) = early.as_mut() {
                early.push(HandOver { files: cli.files, options: cli.media_options });
                return;
            }
        }
        if let Some(shared) = shared_of(app) {
            hand_over(app, &shared, cli.files, cli.media_options);
        }
    }));
    let sp_ctx = perf::Span::start("tauri_generate_context");
    let mut context = tauri::generate_context!();
    remote::set_apart(context.config_mut());
    sp_ctx.end();
    let sp_plug = perf::Span::start("tauri_plugins_init");
    let dialog_plugin = tauri_plugin_dialog::init();
    let updater_plugin = tauri_plugin_updater::Builder::new().build();
    sp_plug.end();
    let sp_build = perf::Span::start("tauri_builder_build");
    let app = match builder
        .enable_macos_default_menu(false)
        .plugin(dialog_plugin)
        .plugin(updater_plugin)
        // Serves seek-bar preview JPEGs directly from the bounded in-memory LRU
        // cache without touching disk (`scrub://localhost/{nonce}-{run}/{k}.jpg`).
        // Each window's frames are its own: the asking window's are served.
        .register_uri_scheme_protocol("scrub", |ctx, req| {
            let cache = shared_of(ctx.app_handle())
                .and_then(|shared| shared.session(ctx.webview_label()))
                .map(|session| Arc::clone(&session.scrub_cache));
            scrub_protocol_response(cache.as_deref(), req.uri().path())
        })
        .on_page_load(|webview, payload| {
            if matches!(payload.event(), tauri::webview::PageLoadEvent::Started) {
                menu_not_ready(webview.label());
            }
            perf::mark("page_load", None, serde_json::json!({ "label": webview.label(), "event": format!("{:?}", payload.event()), "url": payload.url().as_str() }));
        })
        // Tauri panics on a setup error, which closes the app without a word.
        .setup(move |app| {
            let preload = preload_for_setup.lock().unwrap_or_else(|e| e.into_inner()).take();
            let direct_script = direct_overlay_for_setup.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Err(e) = setup(app, boot_slot.take(), preload, direct_script) {
                fail_to_start(&e);
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            mini_player::on_window_event(window, event);
            shortcut_recording::on_window_event(window, event);
            // Before the check for the engine: the first window moves and
            // closes without it too.
            match event {
                WindowEvent::Moved(_) | WindowEvent::Resized(_) => placement::note(window),
                WindowEvent::Focused(true) => {
                    placement::note(window);
                    placement::tracker().focus(window.label());
                }
                WindowEvent::Destroyed => placement::tracker().close(window.label()),
                _ => {}
            }
            if matches!(event, WindowEvent::Destroyed) {
                menu_not_ready(window.label());
                MENU_WAITING.lock().unwrap_or_else(|e| e.into_inner()).retain(|(l, _)| l != window.label());
            }
            let Some(shared) = shared_of(window.app_handle()) else {
                // Without the engine there's only the first window, showing
                // why: closing it quits, even with Settings open.
                if window.label() == roster::MAIN && matches!(event, WindowEvent::Destroyed) {
                    window.app_handle().exit(0);
                }
                return;
            };
            // Settings isn't a player window. One that's closing has left the
            // roster but still has its session until it's gone.
            let (is_player, active_playback) = {
                let registry = shared.registry();
                let is_player = registry.windows.contains(window.label()) || registry.sessions.contains_key(window.label());
                let active = registry
                    .sessions
                    .get(window.label())
                    .is_some_and(|s| s.active_playback.load(Ordering::Acquire));
                (is_player, active)
            };
            #[cfg(not(windows))]
            let _ = active_playback;
            if !is_player {
                return;
            }
            if let WindowEvent::Resized(size) = event
                && let Some(session) = shared.session(window.label())
            {
                session.window_resized((size.width, size.height));
            }
            match event {
                WindowEvent::Focused(true) => {
                    let mut registry = shared.registry();
                    let before = registry.windows.target().map(String::from);
                    registry.windows.focus(window.label());
                    let moved = registry.windows.target() != before.as_deref();
                    drop(registry);
                    // The menu bar follows the window menu actions go to, and
                    // extensions mostly do.
                    if moved {
                        shared.ui.menu_changed();
                    }
                    shared.extensions.windows_changed(&shared, before);
                    #[cfg(windows)]
                    webview_windows::on_focused(window, true, active_playback);
                }
                #[cfg(windows)]
                WindowEvent::Focused(false) => {
                    webview_windows::on_focused(window, false, active_playback);
                }
                #[cfg(windows)]
                WindowEvent::Resized(size) => {
                    webview_windows::on_resized(window, *size, active_playback);
                }
                // Already closing (its close button clicked again): that
                // close stops the player before the window goes.
                WindowEvent::CloseRequested { api, .. } if !shared.registry().windows.contains(window.label()) => {
                    api.prevent_close();
                }
                // With others open, stop this window's player before it goes.
                WindowEvent::CloseRequested { api, .. } if shared.registry().windows.len() > 1 => {
                    api.prevent_close();
                    close_window_gracefully(window.clone(), shared.clone());
                }
                WindowEvent::CloseRequested { api, .. } if quit::hold(window.app_handle()) => api.prevent_close(),
                // The last player window closing quits, even with Settings
                // open, rather than leaving the app running with nothing to show.
                WindowEvent::Destroyed if close_player(window.app_handle(), &shared, window.label()) => window.app_handle().exit(0),
                _ => {}
            }
        })
        .on_menu_event(|app, event| match event.id().as_ref() {
            "settings" => {
                if let Err(e) = show_settings(app) {
                    eprintln!("revlc: could not open settings: {e}");
                }
            }
            // Everything else is a player action the UI knows how to run,
            // in the window that has the focus.
            id => {
                if !run_app_item(app, id)
                    && let Some(label) = target_label(app)
                {
                    send_menu_action(app, &label, id);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            menu_ready,
            updater::update_state,
            updater::update_check,
            updater::update_install,
            updater::update_restart,
            snapshot,
            playlist_snapshot,
            visualisation::visualisations,
            sound::player_sound,
            webcache::player_kept,
            perf_mark,
            scrub_prepare,
            scrub_focus,
            scrub_cancel,
            open,
            play_index,
            toggle_pause,
            stop,
            closest_folder,
            locate_file,
            engine_error::engine_details,
            engine_error::engine_retry,
            history_list,
            history_remove,
            settings_get,
            settings_set,
            open_settings,
            set_menu_shortcuts,
            shortcut_recording::shortcut_recording,
            app_menu_item,
            library_list,
            library_last,
            library_rescan,
            library_add,
            library_remove,
            library_restore,
            show_in_folder,
            seek,
            seek_by,
            next,
            previous,
            next_frame,
            set_volume,
            set_muted,
            set_rate,
            set_audio_track,
            set_subtitle_track,
            add_subtitle,
            subtitle_auto_sync,
            subtitle_auto_sync_cancel,
            subtitle_search::subtitle_search_start,
            subtitle_search::subtitle_search,
            subtitle_search::subtitle_download,
            subtitle_search::subtitle_account,
            subtitle_search::subtitle_sign_in,
            subtitle_search::subtitle_sign_out,
            subtitle_search::subtitle_set_key,
            subtitle_search::subtitle_site,
            set_audio_delay,
            set_subtitle_delay,
            picture::set_aspect_ratio,
            picture::set_crop,
            set_deinterlace,
            set_video_track,
            set_stereo_mode,
            equalizer_info,
            set_equalizer_preset,
            set_equalizer,
            set_adjust,
            filter_specs,
            set_filter,
            set_transform,
            set_logo,
            set_marquee,
            picture::set_zoom,
            picture::zoom_picture,
            picture::pan_picture,
            picture::menu_pointer,
            set_teletext,
            set_teletext_transparent,
            media_info,
            media_stats,
            take_snapshot,
            record::record_toggle,
            stream::stream_preview,
            stream::stream_start,
            stream::stream_play,
            stream::stream_list,
            stream::stream_stop,
            stream::stream_retry,
            convert::convert_options,
            convert::convert_profile_save,
            convert::convert_profile_delete,
            convert::convert_inspect,
            convert::convert_start,
            convert::convert_jobs,
            convert::convert_stop,
            convert::convert_clear,
            convert::convert_reveal,
            hide_cursor,
            playlist_remove,
            playlist_move,
            playlist_clear,
            playlist_restore,
            set_repeat,
            set_shuffle,
            playlist_sort,
            playlist_save,
            set_ab_loop,
            set_sleep_timer,
            set_title,
            set_chapter,
            navigate,
            bookmark_add,
            bookmark_remove,
            bookmark_rename,
            disc_list,
            open_disc,
            capture_devices,
            open_capture,
            playlists_list,
            playlists_create,
            playlists_import,
            playlists_rename,
            playlists_delete,
            playlists_add,
            playlists_remove_item,
            playlists_play,
            network_places,
            network_leave,
            network_browse,
            network_save,
            network_forget,
            radio_stations,
            radio_favorites,
            radio_favorite,
            radio_play,
            advanced::advanced_options,
            advanced::advanced_set,
            advanced::advanced_reset,
            advanced::advanced_resume,
            advanced::advanced_reopen,
            advanced::advanced_restart,
            mini_player::mini_enter,
            mini_player::mini_exit,
            mini_player::mini_fit,
            mini_player::mini_card,
            messages::messages_read,
            messages::messages_close,
            messages::messages_clear,
            messages::messages_save,
            kept::open_with_options,
            kept::keep_video_settings,
            podcasts::podcasts_list,
            podcasts::podcasts_search,
            podcasts::podcasts_import,
            podcasts::podcasts_export,
            podcasts::podcast_open,
            podcasts::podcast_refresh,
            podcasts::podcast_subscribe,
            podcasts::podcast_add,
            podcasts::podcast_play,
            podcasts::podcast_artwork,
            pictures::web_picture,
            extension_host::link_extensions,
            extension_host::extensions_list,
            extension_host::extension_allow,
            extension_host::extension_set_active,
            extension_host::extension_trigger,
            extension_host::extensions_menus,
            extension_host::extension_menu_item,
            extension_host::extension_dialog_event,
            extension_host::extensions_dialogs,
            extension_host::extensions_shown,
            extension_host::extension_used,
            extension_host::extensions_log,
            extension_host::extensions_open_folder,
            extension_host::extensions_catalog,
            extension_host::extension_install_bundled,
            extension_host::extension_install_url,
            extension_host::extension_install_file,
            extension_host::extension_uninstall,
            extension_host::open_addons,
        ])
        .build(context)
    {
        Ok(app) => {
            sp_build.end();
            now_playing::start(app.handle());
            remote::start(app.handle());
            app
        }
        Err(e) => fail_to_start(&e),
    };
    #[cfg(target_os = "macos")]
    {
        let boot_data = boot_rx.and_then(|rx| rx.recv_timeout(Duration::from_millis(50)).ok());
        let init_script = build_init_script(boot_data.as_ref());
        let has_launch_files = boot_data.as_ref().is_some_and(|b| b.has_launch_files);
        if has_launch_files {
            match start_macos_direct_playback(&app, &preload_shared) {
                Ok(true) => {
                    *direct_overlay_shared.lock().unwrap_or_else(|e| e.into_inner()) = Some(init_script);
                }
                Ok(false) => {
                    let sp_early_win = perf::Span::start("early_main_window");
                    if let Err(e) = main_window(&app, &init_script) {
                        fail_to_start(&e);
                    }
                    sp_early_win.end();
                }
                Err(e) => fail_to_start(&e),
            }
        } else {
            let sp_early_win = perf::Span::start("early_main_window");
            if let Err(e) = main_window(&app, &init_script) {
                fail_to_start(&e);
            }
            sp_early_win.end();
        }
    }
    perf::mark("before_app_run", None, serde_json::Value::Null);

    app.run(|handle, event| {
        // The Quit menu item ends the app without asking: only Exit comes.
        if matches!(event, RunEvent::ExitRequested { .. } | RunEvent::Exit) {
            quit::clean_up(handle, if matches!(event, RunEvent::Exit) { quit::Way::Quit } else { quit::Way::Asked });
        }
        // Files opened from Finder ("Open With", double-click, dock drop).
        #[cfg(target_os = "macos")]
        if let RunEvent::Opened { urls } = event {
            let uris: Vec<String> = urls
                .into_iter()
                .map(|u| u.to_file_path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| u.to_string()))
                .collect();
            // Before there is a window, `setup` plays them. After that, into the
            // window used last, or a new window if "Open each video in a new
            // window" is on and that one is busy.
            match handle.try_state::<Players>() {
                Some(players) => {
                    if let Ok(shared) = players.0.clone() {
                        let app = handle.clone();
                        // Off the main thread, which creating a window can block.
                        thread::spawn(move || {
                            if let Err(e) = open_routed(&app, &shared, None, uris, Play::Any, Vec::new()) {
                                match shared.target_session() {
                                    Some(session) => session.notice("error", e),
                                    None => eprintln!("revlc: could not open the file: {e}"),
                                }
                            }
                        });
                    }
                }
                None => EARLY_OPENS.lock().unwrap_or_else(|e| e.into_inner()).extend(uris),
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (handle, event);
    });
}

/// Builds the HTTP response for `scrub://` custom-protocol requests directly
/// from the bounded in-memory [`preview::cache::ScrubCache`].
fn scrub_protocol_response(cache: Option<&preview::cache::ScrubCache>, path: &str) -> tauri::http::Response<Vec<u8>> {
    let body = cache.and_then(|c| {
        let (run, k) = preview::parse_scrub_uri_path(path)?;
        c.get(run, k)
    });
    match body {
        Some(bytes) => tauri::http::Response::builder()
            .status(200)
            .header("Content-Type", "image/jpeg")
            .header("Cache-Control", "no-store")
            .body(bytes.to_vec())
            .unwrap_or_else(|_| tauri::http::Response::new(Vec::new())),
        None => tauri::http::Response::builder()
            .status(404)
            .header("Content-Type", "text/plain")
            .body(b"not found".to_vec())
            .unwrap_or_else(|_| tauri::http::Response::new(Vec::new())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_skips_devices_and_passwords() {
        assert!(in_history("/Movies/a.mkv"));
        assert!(in_history("https://example.com/live.m3u8?x=a@b"));
        assert!(in_history("rtsp://user@cam.local/stream"));
        assert!(!in_history("rtsp://user:secret@cam.local/stream"));
        assert!(!in_history("dshow://"));
        assert!(!in_history("avcapture://"));
        // ReVLC's own stream, but not what else is at its address later.
        let item = Item::new("http://127.0.0.1:8080/");
        assert!(item.in_history());
        assert!(!Item { stream: Some(1), ..item }.in_history());
    }

    // As WebView2 reports a profile folder another process still holds.
    const BUSY: &str = "failed to create webview: WebView2 error: WindowsError(Error { code: HRESULT(0x800700AA), message: \"The requested resource is in use.\" })";

    #[test]
    fn busy_web_view_is_waited_out() {
        let mut tries = 0;
        let got = retry_while_busy(Duration::from_secs(5), Duration::ZERO, || {
            tries += 1;
            if tries < 3 { Err(BUSY) } else { Ok("window") }
        });
        assert_eq!((got, tries), (Ok("window"), 3));
    }

    #[test]
    fn other_failures_and_lasting_busy_give_up() {
        let mut tries = 0;
        let got: Result<(), _> = retry_while_busy(Duration::from_secs(5), Duration::ZERO, || {
            tries += 1;
            Err("failed to create webview: WebView2 runtime not found")
        });
        assert!(got.is_err());
        assert_eq!(tries, 1);
        let got: Result<(), _> = retry_while_busy(Duration::from_millis(30), Duration::from_millis(5), || Err(BUSY));
        assert_eq!(got, Err(BUSY));
    }

    #[test]
    fn every_config_leaves_the_main_window_to_setup() {
        // A platform file's window list replaces the main one, so each needs
        // "create": false, or Tauri makes the window and setup's fails.
        for (file, json) in [
            ("tauri.conf.json", include_str!("../tauri.conf.json")),
            ("tauri.linux.conf.json", include_str!("../tauri.linux.conf.json")),
            ("tauri.windows.conf.json", include_str!("../tauri.windows.conf.json")),
            ("tauri.macos.conf.json", include_str!("../tauri.macos.conf.json")),
        ] {
            let config: serde_json::Value = serde_json::from_str(json).unwrap();
            for window in config["app"]["windows"].as_array().into_iter().flatten() {
                assert_eq!(window["create"], false, "{file}: window {}", window["label"]);
            }
        }
    }

    #[test]
    fn one_unreadable_playlist_leaves_the_rest_to_open() {
        let dir = std::env::temp_dir().join(format!("revlc-opened-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
        std::fs::write(dir.join("good.m3u"), "one.mkv\ntwo.mkv\n").unwrap();
        // gone.m3u isn't there, so it can't be read.
        let found = opened(vec![path("good.m3u"), path("gone.m3u"), path("film.mkv"), path("film.srt"), "https://example.com/live.m3u8".into()]);
        let uris: Vec<&str> = found.items.iter().map(|i| i.uri.as_str()).collect();
        assert_eq!(uris, [path("one.mkv"), path("two.mkv"), path("film.mkv"), "https://example.com/live.m3u8".to_string()]);
        assert_eq!(found.subtitles, [path("film.srt")]);
        assert!(found.folders.is_empty());
        assert_eq!(found.failed.len(), 1);
        assert!(found.failed[0].contains("gone.m3u"), "{}", found.failed[0]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn busy_is_told_apart() {
        assert!(webview_busy(BUSY));
        assert!(webview_busy("error encountered during setup hook: HRESULT(0x800700aa)"));
        assert!(!webview_busy("failed to create webview: HRESULT(0x80070002)"));
    }

    pub(crate) struct TestUi {
        events: Mutex<Vec<(String, serde_json::Value)>>,
        /// The window each targeted event went to, and the event.
        targets: Mutex<Vec<(String, String)>>,
        exited: AtomicBool,
    }

    impl TestUi {
        fn new() -> Arc<Self> {
            Arc::new(Self { events: Mutex::default(), targets: Mutex::default(), exited: AtomicBool::new(false) })
        }

        pub(crate) fn events(&self) -> Vec<(String, serde_json::Value)> {
            self.events.lock().unwrap().clone()
        }
    }

    impl UiEvents for TestUi {
        fn emit_json(&self, event: &str, payload: serde_json::Value) {
            self.events.lock().unwrap().push((event.to_string(), payload));
        }

        fn emit_to_json(&self, label: &str, event: &str, payload: serde_json::Value) {
            self.events.lock().unwrap().push((event.to_string(), payload));
            self.targets.lock().unwrap().push((label.to_string(), event.to_string()));
        }

        fn exit(&self, _code: i32) {
            self.exited.store(true, Ordering::Release);
        }
    }

    /// App-wide state on a mock engine, in a fresh folder.
    pub(crate) fn test_shared(name: &str) -> (Arc<Shared>, Arc<engine::mock::MockEngine>, Arc<TestUi>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("revlc-core-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mock = Arc::new(engine::mock::MockEngine::default());
        let ui = TestUi::new();
        let (history_saves, _rx) = mpsc::channel();
        let shared = Arc::new_cyclic(|me| Shared {
            engine: mock.clone(),
            extensions: extension_host::Extensions::new(me.clone(), ui.clone(), &dir),
            links: links::Links::new(&dir),
            ui: ui.clone(),
            history: Mutex::new(History::load(dir.clone(), dir.clone())),
            settings: Mutex::new(Settings { analytics: false, ..Settings::default() }),
            data_dir: dir.clone(),
            languages: vec!["en".into()],
            fonts: OnceLock::new(),
            library: Mutex::new(Library::load(&dir)),
            thumbs: Thumbnails::default(),
            meta_scanner: MetaScanner::default(),
            thumbs_dir: dir.join("thumbs"),
            embedded_art_dir: dir.join("embedded"),
            scrub_dir: dir.join("scrub"),
            scrub_passes_active: Arc::new((Mutex::new(0), Condvar::new())),
            meta: Mutex::new(MetaCache::load(&dir)),
            bookmarks: Mutex::new(Bookmarks::load(&dir)),
            kept_store: kept::Store::new(&dir),
            playlists: Mutex::new(Playlists::load(&dir)),
            servers: Mutex::new(Servers::load(&dir)),
            radio: Mutex::new(Favorites::load(&dir)),
            library_scan: Mutex::default(),
            removed_folders: Mutex::default(),
            history_saves,
            history_write: Mutex::default(),
            settings_change: Mutex::default(),
            volume: AtomicI32::new(-1),
            volume_save_queued: AtomicBool::new(false),
            volume_write_scheduled: AtomicBool::new(false),
            startup_volume: false,
            volume_frozen: AtomicBool::new(false),
            volume_publish: Mutex::default(),
            volume_write: Mutex::default(),
            registry: Mutex::default(),
            routing: Mutex::default(),
            network_users: Mutex::default(),
            hand_overs: Mutex::default(),
        });
        (shared, mock, ui, dir)
    }

    /// A ready player window on `shared`, playing with `engine`.
    pub(crate) fn test_window(shared: &Arc<Shared>, engine: Arc<dyn Engine>) -> Arc<Session> {
        let label = shared.registry().windows.open();
        let session = Arc::new(Session::new(shared.clone(), label.clone(), engine, &Launch::default()));
        session.ready.store(true, Ordering::Release);
        *session.early() = None;
        shared.registry().sessions.insert(label, session.clone());
        session
    }

    pub(crate) fn test_core(name: &str) -> (Arc<Session>, Arc<engine::mock::MockEngine>, Arc<TestUi>, PathBuf) {
        let (shared, mock, ui, dir) = test_shared(name);
        let core = test_window(&shared, mock.clone());
        (core, mock, ui, dir)
    }

    fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if pred() {
                return true;
            }
            thread::sleep(Duration::from_millis(5));
        }
        pred()
    }

    /// A window playing `name` (a file under `dir`) at `ms`, on its own mock player.
    fn playing_window(shared: &Arc<Shared>, dir: &Path, name: &str, ms: i64) -> (Arc<Session>, Arc<engine::mock::MockEngine>, String) {
        let mock = Arc::new(engine::mock::MockEngine::default());
        let session = test_window(shared, mock.clone());
        let uri = dir.join(name).to_string_lossy().into_owned();
        session.add(vec![uri.clone()], true).unwrap();
        mock.time.store(ms, Ordering::Release);
        (session, mock, uri)
    }

    #[test]
    fn a_restart_goes_back_to_what_was_playing() {
        let (shared, _, _, dir) = test_shared("reopen");
        let (session, mock, film) = playing_window(&shared, &dir, "film.mp4", 52_000);
        session.add(vec![dir.join("next.mp4").to_string_lossy().into_owned()], false).unwrap();
        session.playlist().items[0].options = vec![":from-a-playlist".into()];
        session.playlist().items[0].user_options = vec![":start-time=30".into()];
        let queue = session.playlist().items.clone();
        std::fs::write(dir.join("film.en.srt"), "").unwrap();
        session.add_subtitle(file_uri(&dir.join("film.en.srt").to_string_lossy())).unwrap();
        session.engine.set_pause(true);
        // One of ReVLC's own streams ends with it.
        {
            let mut playlist = session.playlist();
            playlist.items.insert(0, Item { stream: Some(1), ..Item::new("http://127.0.0.1:8080/") });
            playlist.current = Some(1);
        }
        let was = advanced::Reopen::of(&session, None);
        // As it is read back after the restart.
        let was: advanced::Reopen = serde_json::from_value(serde_json::to_value(was).unwrap()).unwrap();
        session.stop();
        let idle = advanced::Reopen::of(&session, None);

        let after = test_window(&shared, mock.clone());
        after.reopen(idle).unwrap();
        assert_eq!(after.current_uri(), None, "nothing was playing");
        after.reopen(was).unwrap();
        assert_eq!((after.current_uri(), after.playlist().items.clone()), (Some(film), queue));
        assert_eq!(mock.user_options.lock().unwrap().as_slice(), [":start-time=30", ":start-paused", ":sub-language=,", ":start-time=52.000"], "with its subtitles, where it was");
        assert!(matches!(*after.resume.lock().unwrap(), Some(PendingSeek { ms: 52_000, opened_there: false, .. })));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_video_left_part_way_opens_there() {
        let (shared, _, _, dir) = test_shared("open-there");
        let (session, mock, film) = playing_window(&shared, &dir, "film.mp4", 52_000);
        let opened_at = |uri: &str, own: &str| {
            session.stop();
            shared.history().touch(uri, "Film");
            shared.history().update(uri, 65_250, 600_000);
            let item = Item { user_options: Some(own.to_string()).filter(|o| !o.is_empty()).into_iter().collect(), ..Item::new(uri) };
            session.play_instead(vec![item], None).unwrap();
            let there = matches!(*session.resume.lock().unwrap(), Some(PendingSeek { ms: 65_250, opened_there: true, .. }));
            assert_eq!(there, mock.user_options.lock().unwrap().iter().any(|o| o == ":start-time=65.250"));
            there
        };
        assert!(opened_at(&film, ""));
        assert!(opened_at("https://example.com/film.mkv?token=1", ""));
        // These start where they did, and are sought in once they play.
        assert!(!opened_at("https://example.com/live/index.m3u8", ""));
        assert!(!opened_at(&film, ":run-time=100"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn leaving_before_it_is_back_where_it_was_keeps_its_place() {
        let (core, mock, _, dir) = test_core("left-early");
        let (tx, rx) = mpsc::channel();
        mock.subscribe(tx);
        let pump_core = core.clone();
        let pump = thread::spawn(move || pump_events(pump_core, rx));
        let [a, film, b] = ["a.mp4", "film.mp4", "b.mp4"].map(|f| dir.join(f).to_string_lossy().into_owned());
        mock.length.store(7_200_000, Ordering::Release);
        core.history().touch(&film, "film.mp4");
        core.add(vec![a, film.clone(), b], false).unwrap();
        // Playing, though it hasn't said where yet.
        let resumes = || {
            core.history().update(&film, 3_600_000, 7_200_000);
            mock.time.store(0, Ordering::Release);
            core.play_index(1).unwrap();
            mock.send_event(EventKind::Playing, 100.0, -1);
            assert!(wait_until(Duration::from_secs(2), || core.pending_seek().is_none()));
        };
        let place = || core.history().resume_point(&film);
        let leave: [(&str, &dyn Fn()); 6] = [
            ("stop", &|| core.stop()),
            ("next", &|| core.advance(false).unwrap()),
            ("previous", &|| previous_now(&core).unwrap()),
            ("a jump in the queue", &|| core.play_index(2).unwrap()),
            ("quit", &|| core.save_progress(false)),
            ("pause", &|| core.save_progress(true)),
        ];
        for (how, leave) in leave {
            resumes();
            leave();
            assert_eq!(place(), Some(3_600_000), "{how}");
        }

        // Sent to its start by the user: that's its place now.
        resumes();
        seek_now(&core, 0);
        core.stop();
        assert_eq!(place(), None);
        // Or back there from further on, and paused.
        resumes();
        mock.time.store(3_600_000, Ordering::Release);
        previous_now(&core).unwrap();
        core.engine.set_pause(true);
        core.save_progress(false);
        assert_eq!(place(), None);
        // Or while it's still loading there.
        resumes();
        seek_now(&core, 0);
        *mock.state.lock().unwrap() = State::Buffering;
        core.stop();
        assert_eq!(place(), None);

        // Before it plays at all: it goes there, not back to where it was.
        for (to, left_at) in [(0, None), (1_800_000, Some(1_800_000))] {
            let opens = || {
                core.history().update(&film, 3_600_000, 7_200_000);
                mock.time.store(0, Ordering::Release);
                core.play_index(1).unwrap();
                *mock.state.lock().unwrap() = State::Opening;
                seek_now(&core, to);
                mock.time.store(0, Ordering::Release);
            };
            opens();
            core.stop();
            assert_eq!(place(), left_at, "left before it played");
            opens();
            mock.seeks.lock().unwrap().clear();
            mock.send_event(EventKind::Playing, 100.0, -1);
            assert!(wait_until(Duration::from_secs(2), || core.pending_seek().is_none()));
            assert_eq!(mock.seeks.lock().unwrap().as_slice(), [to]);
            core.stop();
            assert_eq!(place(), left_at);
        }

        *mock.tx.lock().unwrap() = None;
        let _ = pump.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn closing_the_last_window_saves_where_it_got_to() {
        let (shared, _, _, dir) = test_shared("close-last");
        let (session, mock, uri) = playing_window(&shared, &dir, "film.mp4", 52_000);
        let (closed, last) = forget_player(&shared, &session.label);
        assert!(last, "it was the only window");
        assert!(closed.is_some_and(|s| s.is_closing()));
        // Saved before the app quits, which only writes what's saved by then.
        assert!(shared.sessions().is_empty());
        assert_eq!(shared.history().resume_point(&uri), Some(52_000));
        assert_eq!(mock.stops.load(Ordering::Acquire), 0, "stopping waits for libVLC, so it's left to another thread");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recordings_are_saved_however_they_end() {
        let (shared, _, _, dir) = test_shared("recordings");
        let folder = dir.join("Movies");
        std::fs::create_dir_all(&folder).unwrap();
        let begin = |name: &str| {
            let (session, mock, _) = playing_window(&shared, &dir, name, 1_000);
            record::start(&session, folder.clone()).unwrap();
            // Paused for so long that it looks left behind by a crash.
            let hidden = mock.recording.lock().unwrap().as_ref().unwrap().0.clone();
            let file = std::fs::File::create(hidden.join("vlc-record.ts")).unwrap();
            file.set_len(100_000).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
            (session, mock, hidden)
        };
        let saved = |name: &str| std::fs::read_dir(&folder).unwrap().flatten().any(|e| e.file_name().to_string_lossy().ends_with(&format!("-{name}.ts")));
        let (one, mock, hidden) = begin("one.mp4");
        // Another window's recording begins, and leaves the first alone.
        let (two, other, _) = begin("two.mp4");
        assert!(hidden.join("vlc-record.ts").exists());
        // What it recorded goes, and libVLC never says that it's over.
        mock.generation.fetch_add(1, Ordering::AcqRel);
        assert!(wait_until(Duration::from_secs(3), || !one.recorder.is_on()) && saved("one"));
        // Closing its window ends the other, before the app quits.
        forget_player(&shared, &two.label);
        assert_eq!(other.record_stops.load(Ordering::Acquire), 1);
        other.recording.lock().unwrap().as_ref().unwrap().1.report(false);
        assert!(wait_until(Duration::from_secs(3), || !two.recorder.is_on()) && saved("two"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_podcast_episode_keeps_its_place_and_its_own_speed() {
        let (shared, _, _, dir) = test_shared("kept-episode");
        let (session, mock, _) = playing_window(&shared, &dir, "film.mp4", 1_000);
        let episode = |n: u32| Item { title: format!("Episode {n}"), ..Item::new(format!("https://example.com/show/ep{n}.mp3?from=feed")) };
        session.add_items(vec![episode(1), episode(2)], true).unwrap();
        let rate = || *mock.rate.lock().unwrap();
        let resume = || match *session.resume.lock().unwrap() {
            Some(PendingSeek { ms, .. }) => Some(ms),
            _ => None,
        };
        let uri = session.current_uri().unwrap();
        session.engine.set_rate(1.5);
        session.adjusted(|look| look.rate = 1.5);
        session.kept_set(true, false, vec![":start-time=30".into()]).unwrap();
        // The next episode plays at the usual speed.
        session.play_index(2).unwrap();
        assert_eq!((rate(), resume()), (1.0, None));
        // Back where it was left, though it remembers where to start.
        shared.history().update(&uri, 600_000, 3_600_000);
        session.play_index(1).unwrap();
        assert_eq!((rate(), resume()), (1.5, Some(600_000)));
        assert_eq!(session.better_title("ep1.mp3".into()), "Episode 1");
        // The feed's title wins over the file's own tag, once there's a feed.
        assert_eq!(session.better_title("Song A".into()), "Song A");
        let feed = serde_json::json!({ "feed": { "episodes": [{ "url": uri, "title": "Episode 1" }] } });
        std::fs::create_dir_all(dir.join("podcasts")).unwrap();
        std::fs::write(dir.join("podcasts/show.json"), feed.to_string()).unwrap();
        session.play_index(1).unwrap();
        assert_eq!(session.better_title("Song A".into()), "Episode 1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_snapshot_is_only_saved_when_there_is_a_picture() {
        let (shared, _, _, dir) = test_shared("snapshot-folder");
        let (session, _, _) = playing_window(&shared, &dir, "film.mp4", 1_000);
        // The folder was deleted: it's made again. The mock writes no picture.
        let folder = dir.join("Pictures/Snapshots");
        assert!(save_snapshot(&session, &folder).unwrap_err().contains("Couldn't save the snapshot"));
        assert!(folder.is_dir());
        // It can't be made where there's a file.
        std::fs::write(dir.join("stray"), b"").unwrap();
        assert!(save_snapshot(&session, &dir.join("stray")).unwrap_err().contains("can't be made"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_videos_own_settings_end_with_it() {
        let (shared, _, _, dir) = test_shared("kept");
        let (session, mock, film) = playing_window(&shared, &dir, "film.mp4", 1_000);
        let other = dir.join("other.mp4").to_string_lossy().into_owned();
        session.add(vec![other.clone()], false).unwrap();
        let rate = || *mock.rate.lock().unwrap();
        let set_rate = |rate: f32| {
            session.engine.set_rate(rate);
            session.adjusted(|look| look.rate = rate);
        };
        // Changed for the film, then remembered: the next one gets the usual back.
        set_rate(1.5);
        session.update_effects(|e| e.zoom = 2.0);
        session.kept_set(true, false, vec![":start-time=30".into()]).unwrap();
        // Changes made while it's on are the film's too.
        set_rate(1.25);
        session.play_index(1).unwrap();
        assert_eq!((rate(), session.effects().zoom), (1.0, 0.0));
        // Without the switch, changes stay from one video to the next.
        set_rate(2.0);
        session.play_index(0).unwrap();
        assert_eq!((rate(), session.effects().zoom), (1.25, 2.0));
        assert_eq!(session.user_options(&session.current_item().unwrap()), [":start-time=30"]);
        session.play_index(1).unwrap();
        assert_eq!((rate(), session.effects().zoom), (2.0, 0.0));
        // Forgotten: back to the usual at once, and from then on.
        session.play_index(0).unwrap();
        session.kept_set(false, false, Vec::new()).unwrap();
        assert_eq!((rate(), session.effects().zoom), (2.0, 0.0));
        assert_eq!(std::fs::read_to_string(dir.join("video-settings.json")).unwrap(), "{}", "{film}");
        // A volume of its own isn't the one ReVLC starts with.
        session.chosen_volume.store(80, Ordering::Relaxed);
        session.play_index(0).unwrap();
        // Lowered for this one, then remembered: the usual is as before.
        session.chosen_volume.store(50, Ordering::Relaxed);
        session.kept_set(true, true, Vec::new()).unwrap();
        session.chosen_volume.store(30, Ordering::Relaxed);
        assert!(session.kept_volume());
        session.play_index(1).unwrap();
        assert_eq!(session.chosen_volume.load(Ordering::Relaxed), 80);
        session.play_index(0).unwrap();
        assert_eq!(session.chosen_volume.load(Ordering::Relaxed), 30);
        // Stopped: what's changed now isn't the film's.
        session.stop();
        assert_eq!((session.chosen_volume.load(Ordering::Relaxed), session.kept_volume()), (80, false));
        set_rate(1.75);
        session.play_index(0).unwrap();
        assert_eq!((rate(), session.chosen_volume.load(Ordering::Relaxed)), (2.0, 30));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_videos_own_zoom_ends_with_it() {
        let (shared, _, _, dir) = test_shared("kept-zoom");
        let (session, _, _) = playing_window(&shared, &dir, "film.mp4", 1_000);
        session.add(vec![dir.join("other.mp4").to_string_lossy().into_owned()], false).unwrap();
        let magnify = || session.picture_shown().magnify;
        session.kept_set(true, false, Vec::new()).unwrap();
        session.zoom_by(0, Some(2.0), (0.5, 0.5));
        session.play_index(1).unwrap();
        assert_eq!(magnify(), 1.0);
        // Without the switch it stays from one video to the next.
        session.zoom_by(0, Some(1.5), (0.5, 0.5));
        session.play_index(0).unwrap();
        assert_eq!(magnify(), if cfg!(target_os = "linux") { 1.0 } else { 2.0 });
        session.play_index(1).unwrap();
        assert_eq!(magnify(), if cfg!(target_os = "linux") { 1.0 } else { 1.5 });
        let _ = std::fs::remove_dir_all(&dir);
    }

    const WIDE: picture::Source = picture::Source { width: 1280, height: 720, sar: 1.0, orientation: 0 };

    /// Linux doesn't zoom.
    #[cfg(not(target_os = "linux"))]
    #[test]
    fn the_last_videos_size_goes_with_it() {
        let (shared, _, _, dir) = test_shared("picture-gone");
        let (session, mock, _) = playing_window(&shared, &dir, "film.mp4", 1_000);
        session.add(vec![dir.join("song.mp3").to_string_lossy().into_owned()], false).unwrap();
        session.window_resized((1280, 720));
        let zoomed = |on: bool| {
            assert_eq!(session.picture_shown().pannable, on);
            assert_eq!(mock.crops.lock().unwrap().last().cloned().flatten().is_some(), on);
        };
        let video = |source| {
            *mock.source.lock().unwrap() = source;
            session.picture_changed(true);
        };
        session.zoom_by(0, Some(2.0), (0.5, 0.5));
        video(Some(WIDE));
        zoomed(true);
        // Another opens: its size isn't known yet, and a song never has one.
        session.play_index(1).unwrap();
        zoomed(false);
        video(None);
        zoomed(false);
        video(Some(WIDE));
        zoomed(true);
        session.stop();
        zoomed(false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_newest_window_size_wins_while_libvlc_is_busy() {
        let (shared, _, _, dir) = test_shared("picture-resize");
        let (session, mock, _) = playing_window(&shared, &dir, "film.mp4", 1_000);
        session.window_resized((1280, 720));
        *mock.source.lock().unwrap() = Some(WIDE);
        session.zoom_by(0, Some(2.0), (0.5, 0.5));
        session.picture_changed(true);
        // libVLC takes its time over a crop, and the window goes on changing.
        let busy = mock.crops.lock().unwrap();
        let zooming = session.clone();
        let zoom = thread::spawn(move || zooming.zoom_by(0, Some(1.5), (0.5, 0.5)));
        thread::sleep(Duration::from_millis(50));
        for size in 1..200 {
            session.window_resized((1280 - size, 720));
        }
        session.window_resized((500, 500));
        drop(busy);
        zoom.join().unwrap();
        // A third of the width shows, and as much of the height as the window's square has room for.
        let last = || mock.crops.lock().unwrap().last().cloned().flatten();
        assert!(wait_until(Duration::from_secs(5), || last().as_deref() == Some("427+147+426+146")), "{:?}", last());
        thread::sleep(Duration::from_millis(100));
        assert!(last().as_deref() == Some("427+147+426+146"), "{:?}", last());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shuffled_a_batch_starts_anywhere_but_a_picked_file_starts_first() {
        let (shared, _, _, dir) = test_shared("shuffle-first");
        let (session, _, _) = playing_window(&shared, &dir, "film.mp4", 1_000);
        let files: Vec<_> = (0..40).map(|i| dir.join(format!("{i}.mp4")).to_string_lossy().into_owned()).collect();
        // Which of the batch plays, each time it's opened.
        let starts = |play: Play, files: &[String]| -> Vec<usize> {
            (0..8)
                .map(|_| {
                    session.add_with_options(files.to_vec(), play, &[]).unwrap();
                    let current = session.current_uri().unwrap();
                    files.iter().position(|f| *f == current).unwrap()
                })
                .collect()
        };
        assert_eq!(starts(Play::Any, &files), [0; 8]);
        session.playlist().set_shuffle(true);
        assert_ne!(starts(Play::Any, &files), [0; 8]);
        assert_eq!(starts(Play::First, &files), [0; 8]);
        assert_eq!(starts(Play::Any, &files[..1]), [0; 8]);
        // A saved playlist likewise, in the queue's place.
        let playlist = |index| -> Vec<_> {
            (0..8)
                .map(|_| {
                    session.play_instead(files.iter().map(Item::new).collect(), index).unwrap();
                    assert_eq!(session.playlist().items.len(), files.len());
                    session.playlist().current
                })
                .collect()
        };
        assert_eq!(playlist(Some(3)), [Some(3); 8]);
        assert_ne!(playlist(None), [Some(0); 8]);
        session.playlist().set_shuffle(false);
        assert_eq!(playlist(None), [Some(0); 8]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_restart_with_nothing_open_shows_its_shuffle_and_repeat() {
        let (shared, mock, ui, dir) = test_shared("reopen-empty");
        let session = test_window(&shared, mock);
        session.playlist().set_shuffle(true);
        session.playlist().repeat = Repeat::All;
        let was = advanced::Reopen::of(&session, None);
        session.playlist().set_shuffle(false);
        session.playlist().repeat = Repeat::Off;
        session.reopen(was).unwrap();
        let events = ui.events.lock().unwrap();
        let sent = &events.iter().rfind(|(event, _)| event == "player://playlist").expect("the queue is sent").1;
        assert_eq!((sent["shuffle"].as_bool(), sent["repeat"].as_str()), (Some(true), Some("all")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reopened_queue_plays_on_as_it_was_not_as_the_command_line_says() {
        let (shared, _, _, dir) = test_shared("reopen-mode");
        let (session, _, _) = playing_window(&shared, &dir, "a.mp4", 1_000);
        session.playlist().repeat = Repeat::One;
        let was = advanced::Reopen::of(&session, None);
        session.playlist().repeat = Repeat::All;
        session.playlist().set_shuffle(true);
        session.reopen(was).unwrap();
        let playlist = session.playlist().clone();
        assert_eq!((playlist.repeat, playlist.shuffle), (Repeat::One, false));
        assert!(matches!(*session.resume.lock().unwrap(), Some(PendingSeek { ms: 1_000, opened_there: true, .. })), "and where it was");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_closing_window_starts_nothing_and_gets_no_opens() {
        let (shared, mock, _, dir) = test_shared("closing");
        let first = test_window(&shared, mock.clone());
        let (second, second_mock, _) = playing_window(&shared, &dir, "a.mp4", 60_000);
        shared.registry().windows.focus(&second.label);
        assert!(leave_roster(&shared, &second.label).is_some());
        // Opens and menu actions go elsewhere now.
        assert_eq!(shared.target_session().map(|s| s.label.clone()), Some(first.label.clone()));
        assert!(route_open(&shared, None, &[dir.join("b.mp4").to_string_lossy().into_owned()]).is_some_and(|s| s.label == first.label));
        // An open that was already under way when it closed plays nothing.
        let before = second_mock.opened_uris.lock().unwrap().len();
        second.add(vec![dir.join("c.mp4").to_string_lossy().into_owned()], true).unwrap();
        assert!(second.play_index(0).is_err());
        assert_eq!(second_mock.opened_uris.lock().unwrap().len(), before);
        // Its position is still saved as it goes.
        assert!(!forget_player(&shared, &second.label).1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extensions_stay_with_the_film_while_an_idle_window_is_in_front() {
        let (shared, _, _, dir) = test_shared("acts-on");
        let (film, _, _) = playing_window(&shared, &dir, "film.mp4", 60_000);
        let idle = test_window(&shared, Arc::new(engine::mock::MockEngine::default()));
        let focus = |session: &Session| {
            let before = shared.registry().windows.target().map(String::from);
            shared.registry().windows.focus(&session.label);
            shared.extensions.windows_changed(&shared, before);
            shared.extensions.window(&shared).unwrap().label.clone()
        };
        assert_eq!(focus(&film), film.label);
        assert_eq!(focus(&idle), film.label);
        // What the user does with one in the idle window is meant for that.
        shared.extensions.used_in(&shared, Some(idle.label.clone()));
        assert_eq!(shared.extensions.window(&shared).unwrap().label, idle.label);
        assert_eq!(focus(&film), film.label);
        assert_eq!(focus(&idle), film.label);
        // Something is opened in the one in front.
        idle.add(vec![dir.join("b.mp4").to_string_lossy().into_owned()], true).unwrap();
        assert_eq!(shared.extensions.window(&shared).unwrap().label, idle.label);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extensions_leave_a_window_that_stops_or_closes() {
        let (shared, _, _, dir) = test_shared("acts-on-open");
        let acts_on = || shared.extensions.window(&shared).unwrap().label.clone();
        let focus = |session: &Session| {
            shared.registry().windows.focus(&session.label);
            shared.extensions.windows_changed(&shared, None);
        };
        let (a, stopped, _) = playing_window(&shared, &dir, "a.mp4", 60_000);
        let (b, _, _) = playing_window(&shared, &dir, "b.mp4", 60_000);
        // Its film is still the current one in its queue.
        *stopped.state.lock().unwrap() = State::Stopped;
        focus(&a);
        assert_eq!(acts_on(), b.label);
        // Nothing is open anywhere: the one in front.
        let empty = test_window(&shared, Arc::new(engine::mock::MockEngine::default()));
        focus(&empty);
        assert_eq!(acts_on(), b.label);
        b.stop();
        assert_eq!(acts_on(), empty.label);

        // The one in front closes, which moves them without any focus.
        b.play_index(0).unwrap();
        focus(&b);
        *stopped.state.lock().unwrap() = State::Paused;
        assert_eq!(acts_on(), b.label);
        leave_roster(&shared, &b.label);
        assert_eq!(acts_on(), a.label);
        assert!(!shared.extensions.windows_changed(&shared, None), "they were told already");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn subtitles_go_to_the_video_playing_even_with_new_windows_on() {
        let (shared, _, _, dir) = test_shared("route-subs");
        shared.settings().open_in_new_window = true;
        let (session, _, _) = playing_window(&shared, &dir, "film.mp4", 60_000);
        let srt = dir.join("film.srt").to_string_lossy().into_owned();
        let video = dir.join("other.mp4").to_string_lossy().into_owned();
        let here = route_open(&shared, Some(session.clone()), std::slice::from_ref(&srt));
        assert!(here.is_some_and(|s| s.label == session.label));
        let elsewhere = route_open(&shared, Some(session.clone()), std::slice::from_ref(&video));
        assert!(elsewhere.is_none(), "a video goes to a new window");
        // A video and its subtitles stay together, in the new window.
        assert!(route_open(&shared, Some(session.clone()), &[video, srt.clone()]).is_none());
        // From Finder, the window used last may have nothing open: they go
        // to the video in another window instead.
        let idle = test_window(&shared, Arc::new(engine::mock::MockEngine::default()));
        shared.registry().windows.focus(&idle.label);
        let routed = route_open(&shared, None, std::slice::from_ref(&srt));
        assert!(routed.is_some_and(|s| s.label == session.label));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_open_leaves_the_window_free() {
        let (shared, mock, _, dir) = test_shared("route-failed");
        shared.settings().open_in_new_window = true;
        let idle = test_window(&shared, mock);
        let missing = vec![dir.join("missing.m3u").to_string_lossy().into_owned()];
        let routed = route_open(&shared, None, &missing).expect("the idle window takes it");
        assert!(routed.add_routed(missing, Play::Any, &[]).is_err());
        // Nothing opened, so the next video still goes to the idle window.
        let next = vec![dir.join("b.mp4").to_string_lossy().into_owned()];
        assert!(route_open(&shared, None, &next).is_some_and(|s| s.label == idle.label));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn videos_opened_one_after_another_each_get_a_window() {
        let (shared, mock, _, dir) = test_shared("route-in-a-row");
        shared.settings().open_in_new_window = true;
        let idle = test_window(&shared, mock.clone());
        let uri = |n: &str| vec![dir.join(n).to_string_lossy().into_owned()];
        let first = route_open(&shared, None, &uri("a.mp4")).expect("the idle window takes the first");
        first.add_routed(uri("a.mp4"), Play::Any, &[]).unwrap();
        // libVLC hasn't reported Opening yet: the window is busy all the same.
        *mock.state.lock().unwrap() = State::Idle;
        assert!(!idle.claimed.load(Ordering::Acquire));
        assert!(idle.is_busy());
        assert!(route_open(&shared, None, &uri("b.mp4")).is_none(), "the second gets a window of its own");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn subtitles_go_to_the_window_showing_video() {
        let (shared, _, _, dir) = test_shared("route-subs-video");
        let (film, _, _) = playing_window(&shared, &dir, "film.mp4", 60_000);
        // Music plays in the window used last.
        let (music, music_mock, _) = playing_window(&shared, &dir, "song.mp3", 10_000);
        music_mock.has_video.store(false, Ordering::Release);
        shared.registry().windows.focus(&music.label);
        let srt = vec![dir.join("film.srt").to_string_lossy().into_owned()];
        assert!(route_open(&shared, Some(music.clone()), &srt).is_some_and(|s| s.label == film.label));
        assert!(route_open(&shared, None, &srt).is_some_and(|s| s.label == film.label));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_window_closing_saves_before_the_ones_still_open() {
        let (shared, _, _, dir) = test_shared("close-order");
        let (closing, _, _) = playing_window(&shared, &dir, "film.mp4", 52_000);
        let (open, _, _) = playing_window(&shared, &dir, "film.mp4", 80_000);
        shared.registry().windows.focus(&closing.label);
        leave_roster(&shared, &closing.label);
        let order: Vec<_> = shared.sessions().iter().map(|s| s.label.clone()).collect();
        assert_eq!(order, vec![closing.label.clone(), open.label.clone()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_opens_together_dont_share_an_idle_window() {
        let (shared, mock, _, dir) = test_shared("route-claim");
        shared.settings().open_in_new_window = true;
        let idle = test_window(&shared, mock.clone());
        let uri = |n: &str| vec![dir.join(n).to_string_lossy().into_owned()];
        // The first takes the idle window; until it starts playing, the second can't.
        assert!(route_open(&shared, None, &uri("a.mp4")).is_some_and(|s| s.label == idle.label));
        assert!(route_open(&shared, None, &uri("b.mp4")).is_none());
        // Once its open has run, it's busy playing, and the claim is gone.
        idle.add_routed(uri("a.mp4"), Play::Any, &[]).unwrap();
        assert!(!idle.claimed.load(Ordering::Acquire));
        assert!(idle.is_busy());
        // A window still waiting for its video view counts as busy too.
        let waiting = test_window(&shared, Arc::new(engine::mock::MockEngine::default()));
        waiting.ready.store(false, Ordering::Release);
        waiting.add(uri("c.mp4"), true).unwrap();
        assert!(waiting.is_busy());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_window_used_last_keeps_its_place_in_a_shared_file() {
        let (shared, _, _, dir) = test_shared("same-file");
        let (a, _, uri) = playing_window(&shared, &dir, "film.mp4", 80_000);
        let (b, b_mock, _) = playing_window(&shared, &dir, "film.mp4", 3_000);
        // A was used last: at quit it saves last, so its 1:20 is kept, not B's start over.
        shared.registry().windows.focus(&b.label);
        shared.registry().windows.focus(&a.label);
        for session in shared.sessions() {
            session.save_progress(false);
        }
        assert_eq!(shared.history().resume_point(&uri), Some(80_000));
        // And the other way round.
        shared.registry().windows.focus(&b.label);
        b_mock.time.store(60_000, Ordering::Release);
        for session in shared.sessions() {
            session.save_progress(false);
        }
        assert_eq!(shared.history().resume_point(&uri), Some(60_000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discovery_stops_once_no_window_shows_the_network() {
        let (shared, mock, _, dir) = test_shared("discovery");
        let (a, b) = (test_window(&shared, mock.clone()), test_window(&shared, mock.clone()));
        for label in [&a.label, &b.label] {
            shared.network_users.lock().unwrap().insert(label.clone());
        }
        a.leave_network();
        assert_eq!(mock.discovery_stops.load(Ordering::Acquire), 0, "the other window still shows it");
        a.leave_network();
        b.leave_network();
        assert_eq!(mock.discovery_stops.load(Ordering::Acquire), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn player_events_go_to_their_own_window() {
        let (shared, _, ui, dir) = test_shared("targets");
        let (a, _, _) = playing_window(&shared, &dir, "a.mp4", 1_000);
        let (b, _, _) = playing_window(&shared, &dir, "b.mp4", 1_000);
        ui.targets.lock().unwrap().clear();
        a.emit_state();
        b.emit_playlist();
        assert_eq!(
            ui.targets.lock().unwrap().as_slice(),
            [(a.label.clone(), "player://state".to_string()), (b.label.clone(), "player://playlist".to_string())]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn picked_tracks_and_subtitle_files_come_back_next_time() {
        let (core, mock, _, dir) = test_core("tracks");
        let (tx, rx) = mpsc::channel();
        mock.subscribe(tx);
        let pump_core = core.clone();
        let pump = thread::spawn(move || pump_events(pump_core, rx));
        let track = |id, name: &str| engine::Track { id, name: name.into() };
        // What libVLC lists, and picks by itself, each time it opens the film.
        let listed = || Tracks {
            audio: vec![track(-1, "Disable"), track(1, "Main"), track(2, "Commentary")],
            audio_current: 1,
            subtitles: vec![track(-1, "Disable"), track(3, "English - [English]"), track(4, "English - SDH - [English]")],
            subtitle_current: 3,
            ..Tracks::default()
        };
        let film = dir.join("film.mkv").to_string_lossy().into_owned();
        core.add(vec![film.clone()], true).unwrap();
        *mock.tracks.lock().unwrap() = listed();

        // The user picks the SDH subtitles and the commentary.
        core.engine.set_subtitle_track(4);
        core.remember_track(TrackKind::Subtitle, 4);
        core.engine.set_audio_track(2);
        core.remember_track(TrackKind::Audio, 2);

        // Opened again, libVLC picks its own; once it lists them, they're picked again.
        let reopen = || {
            core.play_index(0).unwrap();
            *mock.tracks.lock().unwrap() = listed();
            mock.send_event(EventKind::EsAdded, 100.0, -1);
        };
        reopen();
        assert!(wait_until(Duration::from_secs(2), || {
            let t = mock.tracks.lock().unwrap();
            t.subtitle_current == 4 && t.audio_current == 2
        }));

        // Libvlc picking its own as more streams appear, soon after it
        // starts playing, is undone too.
        *mock.state.lock().unwrap() = State::Playing;
        mock.send_event(EventKind::Playing, 100.0, -1);
        thread::sleep(Duration::from_millis(100));
        mock.tracks.lock().unwrap().subtitle_current = 3;
        mock.send_event(EventKind::EsSelected, 100.0, -1);
        assert!(wait_until(Duration::from_secs(2), || mock.tracks.lock().unwrap().subtitle_current == 4));
        // But not the user's own pick.
        core.engine.set_subtitle_track(3);
        core.remember_track(TrackKind::Subtitle, 3);
        mock.send_event(EventKind::EsSelected, 100.0, -1);
        thread::sleep(Duration::from_millis(200));
        assert_eq!(mock.tracks.lock().unwrap().subtitle_current, 3);

        // Subtitles off stay off.
        core.engine.set_subtitle_track(-1);
        core.remember_track(TrackKind::Subtitle, -1);
        reopen();
        assert!(wait_until(Duration::from_secs(2), || mock.tracks.lock().unwrap().subtitle_current == -1));

        // An added subtitle file is added again, and shown.
        core.add_subtitle("file:///subs/film.en.srt".into()).unwrap();
        mock.added_subtitles.lock().unwrap().clear();
        core.play_index(0).unwrap();
        assert_eq!(mock.added_subtitles.lock().unwrap().as_slice(), [("file:///subs/film.en.srt".to_string(), true)]);
        assert_eq!(core.subtitles().as_slice(), ["file:///subs/film.en.srt"]);
        // Picking an embedded track after keeps the file, unshown.
        *mock.tracks.lock().unwrap() = listed();
        core.remember_track(TrackKind::Subtitle, 4);
        mock.added_subtitles.lock().unwrap().clear();
        core.play_index(0).unwrap();
        assert_eq!(mock.added_subtitles.lock().unwrap().as_slice(), [("file:///subs/film.en.srt".to_string(), false)]);
        // One beside the film is left to libVLC, which finds it by itself,
        // and shows it if it's the best match and no language is preferred.
        let beside = |name: &str| file_uri(&dir.join(name).to_string_lossy());
        std::fs::write(dir.join("film.fr.srt"), "").unwrap();
        core.add_subtitle(beside("film.fr.srt")).unwrap();
        let reopened = || {
            mock.added_subtitles.lock().unwrap().clear();
            core.play_index(0).unwrap();
            (mock.added_subtitles.lock().unwrap().clone(), mock.user_options.lock().unwrap().concat())
        };
        let elsewhere = ("file:///subs/film.en.srt".to_string(), false);
        let alone = (vec![elsewhere.clone()], String::new());
        assert_eq!(reopened(), (vec![elsewhere.clone()], ":sub-language=,".into()));
        // With another as good, libVLC may take either: they're added here.
        std::fs::write(dir.join("film.de.srt"), "").unwrap();
        let all = vec![(beside("film.de.srt"), false), (beside("film.fr.srt"), true), elsewhere.clone()];
        assert_eq!(reopened(), (all, ":no-sub-autodetect-file".into()));
        // Not if the film's own options say what to show, ...
        core.playlist().items[0].user_options = vec![":sub-track=1".into()];
        assert_eq!(reopened(), (vec![elsewhere.clone()], ":sub-track=1".into()));
        // ... wherever the file is, and whether libVLC looks or not, ...
        core.playlist().items[0].user_options = vec![":no-sub-autodetect-file".into(), ":sub-language=de".into()];
        assert_eq!(reopened().0, [elsewhere.clone(), (beside("film.fr.srt"), false)]);
        core.playlist().items[0].user_options.clear();
        // ... subtitles are off or another track was picked, or it's gone.
        core.remember_track(TrackKind::Subtitle, -1);
        assert_eq!(reopened(), alone);
        core.add_subtitle(beside("film.fr.srt")).unwrap();
        std::fs::remove_file(dir.join("film.fr.srt")).unwrap();
        assert_eq!(reopened(), alone);

        *mock.tx.lock().unwrap() = None;
        let _ = pump.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_window_gets_its_own_player() {
        let (shared, mock, _, dir) = test_shared("new-player");
        let settings = shared.settings().clone();
        let player = shared.engine.new_player(&settings).unwrap();
        assert_eq!(mock.players.lock().unwrap().len(), 1);
        let window = test_window(&shared, player);
        window.add(vec![dir.join("a.mp4").to_string_lossy().into_owned()], true).unwrap();
        assert!(mock.opened_uris.lock().unwrap().is_empty(), "the shared player plays nothing");
        assert_eq!(mock.players.lock().unwrap()[0].opened_uris.lock().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn core_state_machine_opens_resumes_loops_and_advances_queue() {
        let (core, mock, ui, dir) = test_core("sm");
        let (tx, rx) = mpsc::channel();
        mock.subscribe(tx);
        let pump_core = core.clone();
        let pump = thread::spawn(move || pump_events(pump_core, rx));

        // Seed a resume position for track 1. Use platform-native
        // paths under `dir` so Windows path normalization (`\` vs `/`) matches identically.
        let path_a = dir.join("a.mp4").to_string_lossy().into_owned();
        let path_b = dir.join("b.mp4").to_string_lossy().into_owned();
        core.history().touch(&path_a, "a.mp4");
        core.history().update(&path_a, 42_000, 120_000);

        core.add(vec![path_a.clone(), path_b.clone()], true).unwrap();
        assert_eq!(mock.opened_uris.lock().unwrap().as_slice(), [path_a.as_str()]);

        // It opens at its resume point, so there's nothing to seek to once it plays.
        assert_eq!(mock.user_options.lock().unwrap().as_slice(), [":start-time=42.000"]);
        mock.send_event(EventKind::Playing, 100.0, -1);
        assert!(wait_until(Duration::from_secs(2), || core.resume.lock().unwrap().is_none()));
        assert!(mock.seeks.lock().unwrap().is_empty());

        // A-B loop jumps back to A when playback passes B.
        *core.ab_loop() = (Some(10_000), Some(20_000));
        mock.time.store(21_000, Ordering::Release);
        mock.send_event(EventKind::TimeChanged, 100.0, 21_000);
        assert!(wait_until(Duration::from_secs(2), || mock.seeks.lock().unwrap().last().copied() == Some(10_000)));
        *core.ab_loop() = (None, None);

        // EndReached after playback advances to track 2.
        mock.send_event(EventKind::EndReached, 100.0, -1);
        assert!(wait_until(Duration::from_secs(2), || {
            mock.opened_uris.lock().unwrap().as_slice() == [path_a.as_str(), path_b.as_str()]
        }));
        assert_eq!(core.playlist().current, Some(1));

        // Subitem Replace expands track 2 into two new entries and plays the first.
        *mock.subitems.lock().unwrap() = SubitemExpansion::Replace(vec![
            ("https://example.com/1.m3u8".into(), Some("Stream 1".into())),
            ("https://example.com/2.m3u8".into(), Some("Stream 2".into())),
        ]);
        mock.send_event(EventKind::EndReached, 100.0, -1);
        assert!(wait_until(Duration::from_secs(2), || {
            core.current_uri().as_deref() == Some("https://example.com/1.m3u8")
        }));
        assert_eq!(core.playlist().items.len(), 3);

        // Stop & close channel cleanly.
        core.stop();
        assert!(mock.stops.load(Ordering::Acquire) >= 1);
        assert!(ui.events().iter().any(|(e, _)| e == "player://playlist"));
        *mock.tx.lock().unwrap() = None;
        let _ = pump.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_shorter_file_under_the_same_name_starts_over() {
        let (core, mock, ui, dir) = test_core("shorter");
        let (tx, rx) = mpsc::channel();
        mock.subscribe(tx);
        let pump_core = core.clone();
        let pump = thread::spawn(move || pump_events(pump_core, rx));
        let file = dir.join("export.mp4").to_string_lossy().into_owned();
        std::fs::write(&file, b"x").unwrap();
        core.history().touch(&file, "export.mp4");
        core.history().update(&file, 600_000, 1_200_000);

        mock.length.store(30_000, Ordering::Release);
        core.add(vec![file.clone()], true).unwrap();
        assert_eq!(mock.user_options.lock().unwrap().as_slice(), [":start-time=600.000"]);
        let nothing_plays = || {
            mock.send_event(EventKind::EsAdded, 100.0, -1);
            mock.send_event(EventKind::EsSelected, 100.0, -1);
            mock.send_event(EventKind::Playing, 100.0, -1);
            mock.send_event(EventKind::EndReached, 100.0, -1);
        };
        nothing_plays();
        assert!(wait_until(Duration::from_secs(2), || mock.opened_uris.lock().unwrap().len() == 2));
        assert!(mock.user_options.lock().unwrap().is_empty(), "from its start");
        assert_eq!(core.history().resume_point(&file), None);
        assert!(core.state().failure.is_none());

        // Once: if it still doesn't play, that's said.
        nothing_plays();
        assert!(wait_until(Duration::from_secs(2), || core.state().failure.is_some()));
        assert_eq!(mock.opened_uris.lock().unwrap().len(), 2);
        assert!(!ui.events().iter().any(|(e, p)| e == "player://notice" && p["kind"] == "skipped"));

        // One that's over before it says what time it's at, too.
        core.stop();
        core.history().update(&file, 600_000, 1_200_000);
        mock.length.store(300, Ordering::Release);
        core.play_index(0).unwrap();
        nothing_plays();
        assert!(wait_until(Duration::from_secs(2), || mock.opened_uris.lock().unwrap().len() == 4));
        assert!(mock.user_options.lock().unwrap().is_empty());
        nothing_plays();
        assert!(wait_until(Duration::from_secs(2), || core.history().list().iter().any(|e| e.entry.finished)));
        assert_eq!(mock.opened_uris.lock().unwrap().len(), 4, "once");

        *mock.tx.lock().unwrap() = None;
        let _ = pump.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The place is before this file's end, but only just.
    #[test]
    fn a_replaced_file_nearly_over_at_the_old_place_starts_over() {
        let (core, mock, ui, dir) = test_core("replaced");
        let (tx, rx) = mpsc::channel();
        mock.subscribe(tx);
        let pump_core = core.clone();
        let pump = thread::spawn(move || pump_events(pump_core, rx));
        let file = dir.join("export.mp4").to_string_lossy().into_owned();
        std::fs::write(&file, b"x").unwrap();
        let resumes = |length: i64, left_after: u64| {
            core.stop();
            ui.events.lock().unwrap().clear();
            core.history().touch(&file, "export.mp4");
            core.history().update(&file, 61_000, 120_000);
            core.history().merge_entries(&[history::MergeEntry {
                uri: file.clone(),
                title: String::new(),
                position: 61.0,
                length: 120.0,
                updated: history::now() + left_after,
                finished: false,
            }]);
            mock.length.store(length, Ordering::Release);
            mock.time.store(61_000, Ordering::Release);
            core.add(vec![file.clone()], true).unwrap();
            mock.send_event(EventKind::Playing, 100.0, -1);
            mock.send_event(EventKind::LengthChanged, 100.0, -1);
            wait_until(Duration::from_millis(300), || mock.time.load(Ordering::Acquire) == 0);
            let said = ui.events().iter().any(|(e, p)| e == "player://notice" && p["text"] == "Resuming from 1:01");
            (mock.time.load(Ordering::Acquire), said)
        };
        assert_eq!(resumes(63_000, 0), (0, false));
        assert_eq!(resumes(100_000, 0), (61_000, true), "with enough left");
        // Some lengths are only guessed at first, so the same file keeps its place.
        assert_eq!(resumes(63_000, 60), (61_000, true));

        *mock.tx.lock().unwrap() = None;
        let _ = pump.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_clip_that_ends_before_any_progress_update_keeps_its_length() {
        let (core, mock, _, dir) = test_core("short-clip");
        let (tx, rx) = mpsc::channel();
        mock.subscribe(tx);
        let pump_core = core.clone();
        let pump = thread::spawn(move || pump_events(pump_core, rx));

        let clip = dir.join("short.mp4").to_string_lossy().into_owned();
        mock.length.store(2_000, Ordering::Release);
        core.add(vec![clip.clone()], true).unwrap();
        mock.send_event(EventKind::Playing, 100.0, -1);
        mock.time.store(1_900, Ordering::Release);
        mock.send_event(EventKind::TimeChanged, 100.0, 1_900);
        mock.send_event(EventKind::EndReached, 100.0, -1);
        // Well inside the progress interval, so only the end can record it.
        assert!(wait_until(Duration::from_secs(2), || {
            core.history().list().iter().any(|e| e.entry.uri == clip && e.entry.finished && e.entry.length == 2_000)
        }));

        *mock.tx.lock().unwrap() = None;
        let _ = pump.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_libvlc_has_no_decoder_for_is_reported_and_short_clips_are_not() {
        let (core, mock, ui, dir) = test_core("no-decoder");
        let (tx, rx) = mpsc::channel();
        mock.subscribe(tx);
        let pump_core = core.clone();
        let pump = thread::spawn(move || pump_events(pump_core, rx));
        let notices = || ui.events().iter().filter(|(e, _)| e == "player://notice").count();
        let files = ["short.wav", "picture.webp"].map(|f| dir.join(f).to_string_lossy().into_owned());
        core.add(files.to_vec(), true).unwrap();

        // Over before any time update, but played.
        mock.length.store(50, Ordering::Release);
        mock.send_event(EventKind::EsAdded, 100.0, -1);
        mock.send_event(EventKind::EsSelected, 100.0, -1);
        mock.send_event(EventKind::EndReached, 100.0, -1);
        assert!(wait_until(Duration::from_secs(2), || mock.opened_uris.lock().unwrap().len() == 2));
        assert_eq!(notices(), 0);

        // Time passes, but only a subtitle is ever selected.
        mock.send_event(EventKind::EsAdded, 100.0, -1);
        let subtitle = EngineEvent { kind: EventKind::EsSelected, generation: mock.generation(), at: Instant::now(), cache: 100.0, time: -1, plays: false };
        mock.tx.lock().unwrap().as_ref().unwrap().send(subtitle).unwrap();
        mock.time.store(40, Ordering::Release);
        mock.send_event(EventKind::TimeChanged, 100.0, 40);
        mock.send_event(EventKind::EndReached, 100.0, -1);
        assert!(wait_until(Duration::from_secs(2), || core.state().failure.is_some_and(|f| !f.played)));

        *mock.tx.lock().unwrap() = None;
        let _ = pump.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_web_film_whose_server_goes_away_says_so() {
        let (core, mock, _, dir) = test_core("server-gone");
        let (tx, rx) = mpsc::channel();
        mock.subscribe(tx);
        let pump_core = core.clone();
        let pump = thread::spawn(move || pump_events(pump_core, rx));
        mock.length.store(120_000, Ordering::Release);
        mock.time.store(21_000, Ordering::Release);
        let film = "http://127.0.0.1:9/film.mkv";
        for gone in [false, true] {
            core.add(vec![film.into()], true).unwrap();
            mock.send_event(EventKind::TimeChanged, 100.0, 21_000);
            let generation = core.engine.generation();
            assert!(wait_until(Duration::from_secs(2), || core.timed.load(Ordering::Acquire) == generation));
            if gone {
                mock.unreached.fetch_add(1, Ordering::AcqRel);
            }
            mock.send_event(EventKind::EndReached, 100.0, -1);
            assert!(wait_until(Duration::from_secs(2), || !core.active_playback.load(Ordering::Acquire)));
            // A film that's shorter than it says just ends.
            assert_eq!(core.state().failure.is_some_and(|f| f.uri == film && f.played), gone);
        }
        assert_eq!(core.failed_link().as_ref().and_then(|f| f.at), Some(21_000), "to go on from there");
        *mock.tx.lock().unwrap() = None;
        let _ = pump.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn core_skips_unplayable_items_without_looping_forever() {
        let (core, mock, ui, dir) = test_core("unplayable");
        let (tx, rx) = mpsc::channel();
        mock.subscribe(tx);
        let pump_core = core.clone();
        let pump = thread::spawn(move || pump_events(pump_core, rx));

        let [good, bad_1, bad_2] = ["0.mp4", "1.mp4", "2.mp4"].map(|name| dir.join(name).to_string_lossy().into_owned());
        let opened = |uris: &[&String]| wait_until(Duration::from_secs(2), || mock.opened_uris.lock().unwrap().iter().eq(uris.iter().copied()));
        let skipped = |title: &str| ui.events().iter().any(|(e, p)| e == "player://notice" && p["kind"] == "skipped" && p["title"] == title && p["text"].as_str().is_some_and(|t| t.contains("isn't there")));
        let says_why = |uri: &String| wait_until(Duration::from_secs(2), || core.state().failure.is_some_and(|f| &f.uri == uri && !f.played && f.missing && f.why.is_some()));
        core.playlist().repeat = Repeat::All;
        core.add(vec![good.clone(), bad_1.clone(), bad_2.clone()], true).unwrap();
        // Once the first is over, the queue goes on past what doesn't play,
        // which says why once the next is on.
        mock.time.store(1_000, Ordering::Release);
        mock.send_event(EventKind::TimeChanged, 100.0, 1_000);
        mock.send_event(EventKind::EndReached, 100.0, -1);
        assert!(opened(&[&good, &bad_1]));
        mock.time.store(0, Ordering::Release);
        mock.send_event(EventKind::Error, 0.0, -1);
        assert!(opened(&[&good, &bad_1, &bad_2]));
        assert!(wait_until(Duration::from_secs(2), || skipped("1.mp4")));
        assert!(core.state().failure.is_none());
        mock.send_event(EventKind::Error, 0.0, -1);
        assert!(opened(&[&good, &bad_1, &bad_2, &good]));

        // With nothing left that plays it doesn't go round again.
        mock.send_event(EventKind::Error, 0.0, -1);
        assert!(says_why(&good));
        assert_eq!(mock.opened_uris.lock().unwrap().len(), 4);
        assert!(!skipped("0.mp4"));

        // What's chosen isn't gone past: the player stays on it.
        core.play_index(1).unwrap();
        mock.send_event(EventKind::Error, 0.0, -1);
        assert!(says_why(&bad_1));
        // Also if only its clock ran, as in a part of a file that isn't there.
        *mock.stats.lock().unwrap() = Some(engine::Stats { demux_read_bytes: 1, ..Default::default() });
        core.play_index(2).unwrap();
        mock.time.store(1_000, Ordering::Release);
        mock.send_event(EventKind::TimeChanged, 100.0, 1_000);
        mock.send_event(EventKind::EndReached, 100.0, -1);
        assert!(says_why(&bad_2));
        assert_eq!(mock.opened_uris.lock().unwrap().len(), 6);
        // Neither played, so neither stays in the history.
        assert!(wait_until(Duration::from_secs(2), || {
            core.history().list().iter().all(|e| e.entry.uri != bad_1 && e.entry.uri != bad_2)
        }));
        assert!(ui.events().iter().any(|(e, _)| e == "history://changed"));

        // Stopping leaves it.
        core.stop();
        assert!(core.state().failure.is_none());

        *mock.tx.lock().unwrap() = None;
        let _ = pump.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What's watched while it downloads goes into the history as the file it
    /// becomes: the address it's streamed from is nobody's after a restart.
    #[test]
    fn a_download_goes_on_from_its_file() {
        use std::io::{Read, Write};
        let (core, mock, _ui, dir) = test_core("download");
        let (tx, rx) = mpsc::channel();
        mock.subscribe(tx);
        let pump_core = core.clone();
        let pump = thread::spawn(move || pump_events(pump_core, rx));
        let torrents = core.extensions.torrents().unwrap();
        std::fs::create_dir_all(dir.join("made")).unwrap();
        let content: Vec<u8> = (1..=40_000).map(|i| (i % 251) as u8).collect();
        std::fs::write(dir.join("made/film.mkv"), &content).unwrap();
        let source = dir.join("film.torrent");
        tauri::async_runtime::block_on(async {
            let options = librqbit::CreateTorrentOptions { name: Some("Film"), piece_length: Some(16_384), ..Default::default() };
            let made = librqbit::create_torrent(&dir.join("made"), options, &librqbit::spawn_utils::BlockingSpawner::new(1)).await.unwrap();
            std::fs::write(&source, made.as_bytes().unwrap()).unwrap();
        });
        let add = || {
            let owner = torrents.owner("t.lua");
            let info = torrents.add(source.to_string_lossy().into_owned(), dir.join("downloads").to_string_lossy().into_owned(), false, owner);
            tauri::async_runtime::block_on(info).unwrap()
        };
        let (hash, film) = { let info = add(); (info.info_hash, info.files[0].clone()) };
        let stream = film.stream_url.clone().unwrap();
        let known = || core.history().uris();
        core.add(vec![stream.clone()], true).unwrap();
        assert_eq!((core.current_uri(), known()), (Some(stream.clone()), vec![film.path.clone()]));

        // Another link to it, from an earlier start, was played further: the
        // file goes on from there, and only that is in the history.
        let old = "http://127.0.0.1:1/torrent/a1/0/0/film.mkv";
        for link in [old, &stream] {
            let mut kept = links::Link::to(link, "t.lua");
            kept.id = "film".into();
            core.links.remember(kept);
        }
        core.history().touch(old, "Film");
        core.history().update(old, 200_000, 600_000);
        core.add(vec![stream.clone()], true).unwrap();
        assert_eq!(known(), std::slice::from_ref(&film.path));
        assert!(matches!(*core.resume.lock().unwrap(), Some(PendingSeek { ms: 200_000, .. })));

        // Picked from the history, it goes on, and still waits for what isn't there.
        core.history().update(&film.path, 120_000, 600_000);
        core.add(vec![film.path.clone()], true).unwrap();
        assert_eq!((core.current_uri(), known()), (Some(stream.clone()), vec![film.path.clone()]));
        assert!(matches!(*core.resume.lock().unwrap(), Some(PendingSeek { ms: 120_000, .. })));

        // Turned off, only the part that's there plays. Then it says why.
        assert!(wait_until(Duration::from_secs(5), || std::fs::metadata(&film.path).is_ok_and(|m| m.len() == 40_000)));
        torrents.stopped("t.lua");
        let half = content.iter().enumerate().map(|(i, b)| if i < 20_000 { *b } else { 0 }).collect::<Vec<_>>();
        std::fs::write(&film.path, half).unwrap();
        add();
        let get = |stream: String| {
            thread::spawn(move || {
                let (host, path) = stream.strip_prefix("http://").unwrap().split_once('/').unwrap();
                let mut server = std::net::TcpStream::connect(host).unwrap();
                server.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                write!(server, "GET /{path} HTTP/1.1\r\nHost: {host}\r\nRange: bytes=0-\r\n\r\n").unwrap();
                let mut answer = Vec::new();
                server.read_to_end(&mut answer).unwrap();
                let head = answer.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                (String::from_utf8_lossy(&answer[9..12]).into_owned(), answer[head..].to_vec())
            })
        };
        core.play_index(0).unwrap();
        mock.length.store(600_000, Ordering::Release);
        mock.time.store(300_000, Ordering::Release);
        mock.send_event(EventKind::TimeChanged, 0.0, 300_000);
        let (host, path) = stream.strip_prefix("http://").unwrap().split_once('/').unwrap();
        let mut player = std::net::TcpStream::connect(host).unwrap();
        write!(player, "GET /{path} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
        assert!(wait_until(Duration::from_secs(5), || extensions::torrent::kept(&stream, 1).is_some_and(|k| k.waiting)));
        thread::sleep(Duration::from_secs(1));
        assert!(core.failed_link().is_none());
        torrents.stopped("t.lua");
        let why = || core.state().failure.and_then(|f| f.why);
        assert!(wait_until(Duration::from_secs(10), || why().is_some_and(|why| why.starts_with("This file hasn't finished downloading, and “T” isn't installed."))), "{:?}", why());
        assert_eq!(core.failed_link().as_ref().and_then(|f| f.at), Some(300_000));

        // Not running at all, it isn't played from the disk either, as what's
        // missing could be anything. It waits for its torrent.
        add();
        torrents.stopped("t.lua");
        assert_eq!(core.extensions.torrents().unwrap().list().len(), 0);
        // It's kept for the player until that has hung up.
        drop(player);
        assert!(wait_until(Duration::from_secs(10), || extensions::torrent::kept(&stream, 1).is_none()));
        core.add(vec![film.path.clone()], true).unwrap();
        assert_eq!((core.current_uri(), known()), (Some(stream.clone()), vec![film.path.clone()]));
        assert_eq!(get(stream.clone()).join().unwrap().0, "503");
        let watching = get(stream.clone());
        std::fs::write(&film.path, &content).unwrap();
        add();
        assert!(watching.join().unwrap() == ("206".into(), content));

        // Once it's all there, the file itself plays, running or not.
        assert!(wait_until(Duration::from_secs(5), || torrents.get(&hash).is_some_and(|t| t.finished)));
        core.add(vec![stream.clone()], true).unwrap();
        assert_eq!((core.current_uri(), known()), (Some(film.path.clone()), vec![film.path.clone()]));
        torrents.stopped("t.lua");
        core.add(vec![stream], true).unwrap();
        assert_eq!(mock.opened_uris.lock().unwrap().last(), Some(&film.path));
        let trouble = |uri: &str| core.extensions.download_trouble(uri, Some("some-loader.lua".into()));
        assert!(trouble(&film.path).unwrap().starts_with("This file may still be incomplete."));
        assert_eq!(trouble(&source.to_string_lossy()), None);
        torrents.shutdown();
        assert!(trouble(&film.stream_url.unwrap()).unwrap().starts_with("It came from “T”, which isn't installed."));
        assert!(trouble("http://127.0.0.1:1/torrent/a1/0/1/old.mkv").unwrap().starts_with("It came from “Some Loader”, which isn't installed."));
        *mock.tx.lock().unwrap() = None;
        let _ = pump.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_found_elsewhere_goes_on_from_where_it_was() {
        let (core, mock, _ui, dir) = test_core("located");
        let (tx, rx) = mpsc::channel();
        mock.subscribe(tx);
        let pump_core = core.clone();
        let pump = thread::spawn(move || pump_events(pump_core, rx));
        let [old, new, other] = ["old.mp4", "new.mp4", "other.mp4"].map(|f| dir.join(f).to_string_lossy().into_owned());
        std::fs::write(&new, b"x").unwrap();
        core.history().touch(&old, "Old");
        core.history().update(&old, 120_000, 600_000);
        core.bookmarks().add(&old, 5_000, None).unwrap();
        core.add(vec![other.clone(), old.clone()], true).unwrap();
        core.play_index(1).unwrap();

        *mock.state.lock().unwrap() = State::Error;
        mock.send_event(EventKind::Error, 0.0, -1);
        assert!(wait_until(Duration::from_secs(2), || core.state().failure.is_some_and(|f| f.missing && f.in_history)));
        core.locate(&old, new.clone()).unwrap();
        assert!(core.state().failure.is_none());
        assert_eq!(core.playlist().items.iter().map(|i| i.uri.clone()).collect::<Vec<_>>(), [other, new.clone()]);
        assert_eq!((core.current_uri(), mock.opened_uris.lock().unwrap().last().cloned()), (Some(new.clone()), Some(new.clone())));
        assert_eq!(core.history().resume_point(&new), Some(120_000));
        assert_eq!(core.history().resume_point(&old), None);
        assert!(matches!(*core.resume.lock().unwrap(), Some(PendingSeek { ms: 120_000, .. })));
        assert_eq!(core.bookmarks().list(&new).len(), 1);

        // One that was played on since goes on from there, however often the
        // old one has been tried.
        let [gone, kept] = ["gone.mp4", "kept.mp4"].map(|f| dir.join(f).to_string_lossy().into_owned());
        std::fs::write(&kept, b"x").unwrap();
        for (uri, place, at) in [(&gone, 100_000, 1_000), (&kept, 500_000, 2_000)] {
            core.history().touch(uri, uri);
            core.history().update(uri, place, 600_000);
            core.history().did_not_play(uri, at);
        }
        for _ in 0..2 {
            core.add(vec![gone.clone()], true).unwrap();
            *mock.state.lock().unwrap() = State::Error;
            mock.send_event(EventKind::Error, 0.0, -1);
            assert!(wait_until(Duration::from_secs(2), || core.state().failure.is_some_and(|f| f.missing)));
        }
        core.locate(&gone, kept.clone()).unwrap();
        assert_eq!(core.history().resume_point(&kept), Some(500_000));
        assert_eq!(core.history().resume_point(&gone), None);
        assert!(matches!(*core.resume.lock().unwrap(), Some(PendingSeek { ms: 500_000, .. })));

        *mock.tx.lock().unwrap() = None;
        let _ = pump.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scrub_focus_prioritizes_hovered_slots_middle_first() {
        let (core, _mock, _ui, dir) = test_core("scrub-focus");
        let queue = Arc::new(Mutex::new(
            (0..20)
                .map(|k| ScrubJob { at: k * 2000, k, exact: false })
                .collect::<VecDeque<_>>(),
        ));
        *core.scrub_jobs.lock().unwrap() = Arc::clone(&queue);
        let priority = preview::PriorityQueue::new(20);
        *core.scrub_priority.lock().unwrap() = Some(Arc::clone(&priority));
        core.scrub_focus(10, 14);
        let order: Vec<i64> = queue.lock().unwrap().iter().map(|j| j.k).collect();
        // Middle of 10..=14 is 12, followed by 11/13, then 10/14, then the rest.
        assert_eq!(order[0], 12);
        assert!(order[..5].iter().all(|k| (10..=14).contains(k)));
        // Warm-session PriorityQueue is also reordered middle-first.
        assert_eq!(priority.pop_next(), Some(12));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_spot_pointed_at_before_the_fallback_starts_goes_first() {
        let (core, mock, _ui, dir) = test_core("scrub-asked");
        let (run, cancel) = core.scrub_cancel_locked();
        *core.scrub_priority.lock().unwrap() = Some(preview::PriorityQueue::new(200));
        core.scrub_focus(136, 138);
        let grid = ScrubGrid {
            run,
            uri: Arc::new("/media/a.avi".into()),
            length: 400_000,
            track: 0,
            libvlc: true,
            step: 2_000,
            count: 200,
            queue: Arc::default(),
        };
        // Held here, each of the four workers waits on the first job it took.
        let calls = mock.thumbnail_calls.lock().unwrap();
        let queue = Arc::clone(&grid.queue);
        let fill = thread::spawn(move || core.scrub_fill(grid, &HashSet::new(), cancel));
        assert!(wait_until(Duration::from_secs(20), || queue.lock().unwrap().len() == 196));
        assert!(!queue.lock().unwrap().iter().any(|job| job.k == 137));
        drop(calls);
        fill.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scrub_protocol_and_cancel_isolate_runs_without_spawning_children() {
        let (core, _mock, ui, dir) = test_core("scrub-proto-iso");
        let (run1, _tok1) = {
            let _guard = core.scrub_lock.lock().unwrap();
            core.scrub_cancel_locked()
        };
        let (run2, _tok2) = {
            let _guard = core.scrub_lock.lock().unwrap();
            core.scrub_cancel_locked()
        };
        assert!(run2 > run1);

        let grid1 = ScrubGrid {
            run: run1,
            uri: Arc::new("/media/a.mp4".into()),
            length: 10_000,
            track: 0,
            libvlc: false,
            step: 2_000,
            count: 5,
            queue: Arc::default(),
        };
        let grid2 = ScrubGrid { run: run2, ..grid1.clone() };
        let made = Mutex::new(HashSet::new());
        // Stale run 1 store must be rejected and emit zero UI events.
        assert!(!core.scrub_store_frame(&grid1, &made, 0, vec![0xFF, 0xD8, 0xFF, 0xD9]));
        assert!(ui.events().is_empty());

        // Active run 2 store populates cache, emits player://scrub, and serves 200 image/jpeg no-store.
        let payload = vec![0xFF, 0xD8, 0xFF, 0xE0, 0xAA, 0xBB];
        assert!(core.scrub_store_frame(&grid2, &made, 3, payload.clone()));
        let nonce = preview::session_nonce();
        let ok_resp = scrub_protocol_response(Some(&core.scrub_cache), &format!("/{nonce}-{run2}/3.jpg?v=1"));
        assert_eq!(ok_resp.status(), 200);
        assert_eq!(ok_resp.headers().get("Content-Type").and_then(|v| v.to_str().ok()), Some("image/jpeg"));
        assert_eq!(ok_resp.headers().get("Cache-Control").and_then(|v| v.to_str().ok()), Some("no-store"));
        assert_eq!(ok_resp.body(), &payload);

        // Wrong session nonce and unknown slot return 404.
        let bad_nonce = scrub_protocol_response(Some(&core.scrub_cache), &format!("/{}-{run2}/3.jpg", nonce.wrapping_add(1)));
        assert_eq!(bad_nonce.status(), 404);
        assert_eq!(scrub_protocol_response(Some(&core.scrub_cache), &format!("/{nonce}-{run2}/99.jpg")).status(), 404);

        // After cancel, previously cached frame immediately returns 404.
        core.scrub_cancel();
        assert_eq!(scrub_protocol_response(Some(&core.scrub_cache), &format!("/{nonce}-{run2}/3.jpg")).status(), 404);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adding_or_removing_a_folder_goes_through_no_other() {
        let (shared, _mock, _ui, dir) = test_shared("library-folders");
        let folder = |name: &str| {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            std::fs::write(dir.join(name).join("poster.jpg"), b"x").unwrap();
            std::fs::write(dir.join(name).join("1.mkv"), b"x").unwrap();
            // As the system writes it, which the library does too.
            dir.join(name).components().collect::<PathBuf>().to_string_lossy().into_owned()
        };
        let (a, b, inner) = (folder("a"), folder("b"), folder("a/inner"));
        let listed = || shared.library_list().items.iter().map(|i| (Path::new(&i.uri).strip_prefix(&dir).unwrap().to_string_lossy().replace('\\', "/"), i.root.clone())).collect::<Vec<_>>();
        let item = |uri: &str, root: &String| (uri.to_string(), root.clone());
        shared.library().add(&a).unwrap();
        assert_eq!(listed(), [item("a/1.mkv", &a), item("a/inner/1.mkv", &a)]);
        // Shows up with the next scan of `a`, which these aren't.
        std::fs::write(dir.join("a/2.mkv"), b"x").unwrap();
        shared.library().add(&b).unwrap();
        shared.library().add(&inner).unwrap();
        assert_eq!(listed(), [item("a/1.mkv", &a), item("a/inner/1.mkv", &inner), item("b/1.mkv", &b)]);
        shared.library().remove(&inner).unwrap();
        shared.library().remove(&b).unwrap();
        assert_eq!(listed(), [item("a/1.mkv", &a), item("a/inner/1.mkv", &a)]);
        shared.rescan_library();
        assert_eq!(listed(), [item("a/1.mkv", &a), item("a/2.mkv", &a), item("a/inner/1.mkv", &a)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_removed_folder_comes_back_as_it_was() {
        let (shared, _mock, _ui, dir) = test_shared("library-undo");
        let folder = |name: &str| {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            std::fs::write(dir.join(name).join("1.mkv"), b"x").unwrap();
            dir.join(name).to_string_lossy().into_owned()
        };
        let (a, b) = (folder("a"), folder("b"));
        let uris = || shared.library_list().items.into_iter().map(|i| i.uri).collect::<Vec<_>>();
        std::fs::create_dir_all(&shared.thumbs_dir).unwrap();
        for f in [&a, &b] {
            shared.library().add(f).unwrap();
            let video = Path::new(f).join("1.mkv").to_string_lossy().into_owned();
            std::fs::write(shared.library_thumb_path(&video), b"x").unwrap();
        }
        let before = uris();
        let thumbs = || std::fs::read_dir(&shared.thumbs_dir).unwrap().count();
        shared.remove_folder(&a).unwrap();
        assert_eq!(uris().len(), 1);
        // The last one too: nothing is left of the scan then.
        shared.remove_folder(&b).unwrap();
        assert!(uris().is_empty());
        assert_eq!(thumbs(), 2);
        // Not gone through again, which would find this.
        std::fs::write(dir.join("a/2.mkv"), b"x").unwrap();
        shared.restore_folder(&b).unwrap();
        shared.restore_folder(&a).unwrap();
        assert_eq!(shared.library().folders, [a.clone(), b.clone()]);
        assert_eq!(uris(), before);
        // Not put back in time: the next scan clears up after it.
        shared.remove_folder(&a).unwrap();
        for r in shared.removed_folders().iter_mut() {
            r.when = Instant::now().checked_sub(REMOVED_FOLDER_KEPT).unwrap();
        }
        assert_eq!((uris().len(), thumbs()), (1, 1));
        // It can still be added back, from a new scan.
        shared.restore_folder(&a).unwrap();
        assert_eq!(uris().len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_saved_playlist_plays_or_goes_to_the_end_of_the_queue() {
        let (shared, _, _, dir) = test_shared("saved-playlist");
        let (session, mock, film) = playing_window(&shared, &dir, "film.mp4", 1_000);
        let queue = || session.playlist().items.iter().map(|i| i.uri.clone()).collect::<Vec<_>>();
        let id = shared.playlists().create("Trip", ["a.mp4", "b.mp4"].map(Item::new).to_vec()).unwrap();
        play_saved(&session, &id, Some(1), true).unwrap();
        assert_eq!(queue(), [film.as_str(), "b.mp4"]);
        play_saved(&session, &id, None, true).unwrap();
        assert_eq!(queue(), [film.as_str(), "a.mp4", "b.mp4"]);
        assert_eq!((session.current_uri(), mock.opened_uris.lock().unwrap().len()), (Some(film), 1), "still what plays");
        play_saved(&session, &id, Some(1), false).unwrap();
        assert_eq!((queue(), session.playlist().current), (vec!["a.mp4".into(), "b.mp4".into()], Some(1)));
        // Nothing comes after the last one, which is no error.
        session.advance(false).unwrap();
        assert_eq!(session.playlist().current, Some(1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn opening_a_folder_with_nothing_to_play_says_so() {
        let (shared, _, ui, dir) = test_shared("empty-folder");
        let (session, _, film) = playing_window(&shared, &dir, "film.mp4", 1_000);
        let folder = dir.join("Papers");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("notes.txt"), "").unwrap();
        session.add(vec![folder.to_string_lossy().into_owned()], true).unwrap();
        let told = |text: &str| ui.events().into_iter().any(|(event, notice)| event == "player://notice" && notice["text"] == text);
        assert!(told("No videos or music in this folder."));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked = dir.join("Locked");
            std::fs::create_dir_all(&locked).unwrap();
            std::fs::set_permissions(&locked, PermissionsExt::from_mode(0o000)).unwrap();
            // Root may read it all the same.
            let refused = std::fs::read_dir(&locked).is_err();
            session.add(vec![locked.to_string_lossy().into_owned()], true).unwrap();
            assert_eq!(told("You don't have permission to open the folder “Locked”."), refused);
            assert_eq!(session.library().folders.iter().any(|f| f.ends_with("Locked")), !refused);
        }
        assert_eq!(session.current_uri(), Some(film));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removing_what_plays_goes_on_to_the_next() {
        let (shared, _, ui, dir) = test_shared("remove-playing");
        let (session, mock, film) = playing_window(&shared, &dir, "film.mp4", 1_000);
        let uri = |name: &str| dir.join(name).to_string_lossy().into_owned();
        session.add(["a.mp4", "b.mp4", "c.mp4"].map(uri).to_vec(), false).unwrap();
        let now = || (session.current_uri(), session.playlist().items.len(), mock.stops.load(Ordering::Acquire));
        mock.time.store(60_000, Ordering::Release);
        mock.length.store(600_000, Ordering::Release);
        session.remove_item(0).unwrap();
        assert_eq!(now(), (Some(uri("a.mp4")), 3, 0));
        assert_eq!(session.history().resume_point(&film), Some(60_000), "its place is kept, as with next");
        // Another one goes without a change to what plays.
        session.remove_item(1).unwrap();
        assert_eq!((now(), mock.opened_uris.lock().unwrap().len()), ((Some(uri("a.mp4")), 2, 0), 2));
        // The last one stops, but goes round on repeat, also shuffled.
        session.play_index(1).unwrap();
        session.playlist().repeat = Repeat::All;
        session.playlist().set_shuffle(true);
        session.remove_item(1).unwrap();
        assert_eq!(now(), (Some(uri("a.mp4")), 1, 0));
        session.remove_item(0).unwrap();
        assert_eq!(now(), (None, 0, 1));
        // Without repeat, and with what was cleared to be put back.
        session.playlist().repeat = Repeat::Off;
        session.playlist().set_shuffle(false);
        session.add(["a.mp4", "b.mp4"].map(uri).to_vec(), true).unwrap();
        session.play_index(1).unwrap();
        session.remove_item(1).unwrap();
        assert_eq!(now(), (None, 1, 2));
        assert_eq!(session.history().resume_point(&uri("b.mp4")), Some(60_000), "the last one's place too");
        session.play_index(0).unwrap();
        session.add(vec![uri("c.mp4")], false).unwrap();
        let cleared = session.clear_queue();
        session.remove_item(0).unwrap();
        session.restore_queue(cleared.id);
        assert_eq!(now(), (None, 1, 3));
        assert_eq!(session.playlist().items[0].uri, uri("c.mp4"));
        // One that failed has stopped already: its failure screen goes with it.
        session.play_index(0).unwrap();
        *session.failed_link() = Some(FailedLink { uri: uri("c.mp4"), at: None, why: None, link: false, played: false, missing: false });
        ui.targets.lock().unwrap().clear();
        session.remove_item(0).unwrap();
        assert!(ui.targets.lock().unwrap().iter().any(|(_, event)| event == "player://state"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clearing_the_queue_goes_on_playing_and_can_be_undone() {
        let (shared, _, _, dir) = test_shared("clear-queue");
        let (session, mock, film) = playing_window(&shared, &dir, "film.mp4", 1_000);
        let uri = |name: &str| dir.join(name).to_string_lossy().into_owned();
        session.add(vec![uri("a.mp4"), uri("b.mp4")], false).unwrap();
        session.play_index(1).unwrap();
        let queue = || session.playlist().items.iter().map(|i| i.uri.clone()).collect::<Vec<_>>();
        let first = session.clear_queue();
        assert_eq!(first.removed, 2);
        assert_eq!((queue(), session.playlist().current), (vec![uri("a.mp4")], Some(0)));
        assert_eq!(mock.opened_uris.lock().unwrap().len(), 2, "still the same playback");
        assert!(session.has_open());
        // Nothing more to take out.
        assert_eq!(session.clear_queue().removed, 0);
        session.restore_queue(first.id);
        assert_eq!((queue(), session.playlist().current), (vec![film.clone(), uri("a.mp4"), uri("b.mp4")], Some(1)));
        session.restore_queue(first.id);
        assert_eq!(queue().len(), 3);
        // Cleared twice, each undo brings back its own, whichever comes first.
        for first_first in [true, false] {
            let first = session.clear_queue();
            session.add(vec![uri("c.mp4")], false).unwrap();
            let second = session.clear_queue();
            assert_eq!((first.removed, second.removed), (2, 1));
            let (one, other) = if first_first { (first.id, second.id) } else { (second.id, first.id) };
            session.restore_queue(one);
            session.restore_queue(other);
            assert_eq!(queue(), [film.clone(), uri("a.mp4"), uri("b.mp4"), uri("c.mp4")]);
            assert_eq!(session.current_uri(), Some(uri("a.mp4")), "still what plays");
            session.change_playlist(|p| p.remove(3));
        }
        // What was taken out by hand since stays out.
        let first = session.clear_queue();
        session.add(vec![uri("c.mp4")], false).unwrap();
        let second = session.clear_queue();
        session.restore_queue(first.id);
        session.change_playlist(|p| p.remove(2));
        session.restore_queue(second.id);
        assert_eq!(queue(), [film.clone(), uri("a.mp4"), uri("c.mp4")]);
        session.change_playlist(|p| p.remove(2));
        session.add(vec![uri("b.mp4")], false).unwrap();
        // Opening one that's there plays it where it is.
        session.add(vec![film.clone()], true).unwrap();
        assert_eq!((queue().len(), session.playlist().current), (3, Some(0)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_next_launch_gets_the_last_library_listing_for_the_same_folders() {
        let (shared, _mock, _ui, dir) = test_shared("boot-library");
        let cache_dir = shared.thumbs_dir.parent().unwrap().to_path_buf();
        let media = dir.join("media");
        std::fs::create_dir_all(media.join("Show/Season 1")).unwrap();
        std::fs::write(media.join("Show/Season 1/Show S01E01.mkv"), b"x").unwrap();
        std::fs::write(media.join("song.mp3"), b"x").unwrap();
        shared.library().add(&media.to_string_lossy()).unwrap();
        let folders = shared.library().folders.clone();
        assert_eq!(boot_library(&cache_dir, &folders), None, "nothing listed yet");

        let listed = serde_json::to_value(shared.library_list()).unwrap();
        let boot = boot_library(&cache_dir, &folders).expect("the listing is kept for the next launch");
        assert_eq!(boot, listed);
        assert_eq!(boot["items"].as_array().unwrap().len(), 1);
        assert_eq!(boot["music"].as_array().unwrap().len(), 1);
        assert_eq!(boot["items"][0]["show"], "Show");

        // Another folder list, or none, starts from an empty library as before.
        assert_eq!(boot_library(&cache_dir, &[dir.join("other").to_string_lossy().into_owned()]), None);
        assert_eq!(boot_library(&cache_dir, &[]), None);
        // So does a damaged or oversized file.
        let path = cache_dir.join(LIBRARY_LIST_CACHE);
        std::fs::write(&path, b"{\"folders\":").unwrap();
        assert_eq!(boot_library(&cache_dir, &folders), None);
        std::fs::write(&path, vec![b' '; BOOT_LIBRARY_MAX_BYTES as usize + 1]).unwrap();
        assert_eq!(boot_library(&cache_dir, &folders), None);
        assert_eq!(last_library(&cache_dir, &folders), None);
        // An oversized listing is still there to ask for.
        let big = format!("{}{}", serde_json::to_string(&listed).unwrap(), " ".repeat(BOOT_LIBRARY_MAX_BYTES as usize));
        std::fs::write(&path, &big).unwrap();
        assert_eq!(boot_library(&cache_dir, &folders), None);
        assert_eq!(last_library(&cache_dir, &folders), Some(big));
        assert_eq!(last_library(&cache_dir, &[]), None);
        // The next listing writes it again.
        let list = shared.library_list();
        assert_eq!(boot_library(&cache_dir, &folders), Some(listed));
        // One that lands after a folder was removed doesn't take the place of the newer one.
        shared.library().remove(&folders[0]).unwrap();
        shared.library_list();
        shared.save_library_list(&list);
        assert_eq!(last_library(&cache_dir, &folders), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_library_cache_keeps_shared_embedded_art_and_drops_unreferenced() {
        let (core, _mock, _ui, dir) = test_core("prune-emb");
        std::fs::create_dir_all(&core.embedded_art_dir).unwrap();
        let shared_art = core.embedded_art_dir.join("emb-1111.jpg");
        let drop_art = core.embedded_art_dir.join("emb-2222.jpg");
        std::fs::write(&shared_art, b"shared").unwrap();
        std::fs::write(&drop_art, b"drop").unwrap();
        let song1_path = dir.join("song1.mp3");
        let song2_path = dir.join("song2.mp3");
        std::fs::write(&song1_path, b"mp3-1").unwrap();
        std::fs::write(&song2_path, b"mp3-2").unwrap();
        let song1_uri = song1_path.to_string_lossy().into_owned();
        let song2_uri = song2_path.to_string_lossy().into_owned();
        // Both songs reference the same embedded cover; song2 is removed from the library,
        // while song1 remains -> shared cover MUST stay, unrelated drop_art MUST be removed.
        for uri in [&song1_uri, &song2_uri] {
            core.meta.lock().unwrap().insert(
                uri,
                engine::MediaMeta { artwork: Some(shared_art.to_string_lossy().into_owned()), ..Default::default() },
            );
        }
        let make_song = |uri: String| Song {
            uri,
            name: "song".into(),
            root: dir.to_string_lossy().into_owned(),
            folder: String::new(),
            modified: 0,
            artist: None,
            album: None,
            album_artist: None,
            genre: None,
            track: None,
            disc: None,
            year: None,
            duration: 0,
            art: None,
        };
        core.prune_library_cache(&[], &[make_song(song1_uri)], &[]);
        assert!(shared_art.exists(), "shared embedded art still referenced by song1 must stay");
        assert!(!drop_art.exists(), "unreferenced embedded art must be pruned");
        assert!(core.meta.lock().unwrap().get(&song2_uri).is_none(), "removed song metadata must be pruned");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scrub_fill_stores_frames_in_memory_cache_and_cleans_up_after_errors() {
        let (core, mock, ui, dir) = test_core("scrub-fill-mem");
        let mut jpeg = Vec::new();
        let img = image::RgbImage::from_fn(8, 8, |x, y| image::Rgb([(x * 30) as u8, (y * 30) as u8, 128]));
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80)
            .encode_image(&img)
            .unwrap();
        *mock.thumbnail_bytes.lock().unwrap() = Some(jpeg.clone());
        // Inject an error AFTER partial write on slot 2 (timestamp 4000 ms).
        *mock.thumbnail_fail_at.lock().unwrap() = Some(4_000);

        let (run, cancel) = {
            let _guard = core.scrub_lock.lock().unwrap();
            core.scrub_cancel_locked()
        };
        let uri = dir.join("clip.avi").to_string_lossy().into_owned();
        let grid = ScrubGrid {
            run,
            uri: Arc::new(uri.clone()),
            length: 10_000,
            track: 0,
            libvlc: true,
            step: 2_000,
            count: 5,
            queue: Arc::default(),
        };
        core.scrub_fill(grid, &HashSet::new(), cancel);

        // Slots 0, 1, 3, 4 succeeded into memory cache; slot 2 failed and was NOT cached.
        for k in [0i64, 1, 3, 4] {
            assert_eq!(core.scrub_cache.get(run, k).as_deref(), Some(jpeg.as_slice()), "slot {k} missing");
        }
        assert!(core.scrub_cache.get(run, 2).is_none(), "failed slot 2 must not be cached");
        // Verify recorded engine calls passed exact URI and scrub::WIDTH.
        let calls = mock.thumbnail_calls.lock().unwrap();
        assert!(calls.iter().all(|(u, _, w, _)| u == &uri && *w == scrub::WIDTH));
        assert!(calls.iter().any(|(_, at, _, _)| *at == 4_000));
        drop(calls);

        let scrub_events: Vec<i64> = ui
            .events()
            .into_iter()
            .filter(|(name, _)| name == "player://scrub")
            .filter_map(|(_, payload)| (payload["run"].as_u64() == Some(run)).then(|| payload["k"].as_i64()).flatten())
            .collect();
        for k in [0i64, 1, 3, 4] {
            assert!(scrub_events.contains(&k), "missing player://scrub event for slot {k}");
        }
        assert!(!scrub_events.contains(&2), "failed slot 2 must not emit player://scrub");

        // Zero files created in `scrub_dir` and zero leftover temp files in temp_dir for this run.
        assert!(!core.scrub_dir.exists(), "scrub_fill must never touch cache/scrub on disk");
        let prefix = format!("revlc-scrub-{}-{}-{run}-", std::process::id(), core.label);
        let leftovers: Vec<_> = std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
            .collect();
        assert!(leftovers.is_empty(), "leftover scrub temp files: {leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn metadata_fallback_fills_a_missing_duration_and_keeps_rust_tags() {
        let vlc = || Ok(engine::MediaMeta { duration: 180_021, title: Some("vlc".into()), ..Default::default() });
        // Fragmented MP4 / MKV without Info/Duration: Rust found tags but no length.
        let rust = engine::MediaMeta { title: Some("rust".into()), artwork: Some("art.jpg".into()), ..Default::default() };
        let meta = metadata_with_fallback(Some(rust), vlc).unwrap();
        assert_eq!(meta.duration, 180_021);
        assert_eq!(meta.title.as_deref(), Some("rust"));
        assert_eq!(meta.artwork.as_deref(), Some("art.jpg"));
        // A known duration never asks libVLC.
        let rust = engine::MediaMeta { duration: 5_000, ..Default::default() };
        let meta = metadata_with_fallback(Some(rust), || panic!("libVLC parse not needed")).unwrap();
        assert_eq!(meta.duration, 5_000);
        // Unsupported formats go to libVLC; a libVLC failure keeps the Rust tags.
        assert_eq!(metadata_with_fallback(None, vlc).unwrap().duration, 180_021);
        let rust = engine::MediaMeta { title: Some("rust".into()), ..Default::default() };
        let meta = metadata_with_fallback(Some(rust), || Err("timeout".into())).unwrap();
        assert_eq!((meta.duration, meta.title.as_deref()), (0, Some("rust")));
    }

    #[test]
    fn snapshots_are_saved_in_the_chosen_format() {
        let dir = std::env::temp_dir().join(format!("revlc-snapshot-format-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let png = |name: &str| {
            let path = dir.join(name);
            image::RgbImage::from_pixel(4, 2, image::Rgb([200, 10, 20])).save(&path).unwrap();
            path
        };
        png("earlier.png");
        let before = snapshot_pngs(&dir);
        let first = png("snap-00001.png");
        let new: Vec<_> = snapshot_pngs(&dir).difference(&before).cloned().collect();
        assert_eq!(new, vec![first.clone()], "only the new snapshot is converted");

        convert_snapshot(&first, "jpg").unwrap();
        let jpg = std::fs::read(dir.join("snap-00001.jpg")).unwrap();
        assert_eq!(&jpg[..3], &[0xFF, 0xD8, 0xFF], "JPEG signature");
        assert!(!first.exists(), "the PNG is replaced");

        // A later run where libVLC reuses number 1: the next free number is taken.
        convert_snapshot(&png("snap-00001.png"), "jpg").unwrap();
        assert!(dir.join("snap-00002.jpg").exists());

        convert_snapshot(&png("snap-2026-11-23-10h00m00s123.png"), "tiff").unwrap();
        let tiff = std::fs::read(dir.join("snap-2026-11-23-10h00m00s123.tiff")).unwrap();
        assert_eq!(&tiff[..4], b"II*\0", "TIFF signature");
        assert_eq!(&tiff[tiff.len() - 3..], &[200, 10, 20], "pixels stored uncompressed");
        assert_eq!(tiff.len(), 8 + 2 + 10 * 12 + 4 + 6 + 4 * 2 * 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_title_tag_matching_the_file_name_keeps_its_number() {
        let (core, _mock, _ui, dir) = test_core("music-title-stem");
        let song = |name: &str| Song {
            uri: dir.join(format!("{name}.mp3")).to_string_lossy().into_owned(),
            name: name.into(),
            root: dir.to_string_lossy().into_owned(),
            folder: String::new(),
            modified: 0,
            artist: None,
            album: None,
            album_artist: None,
            genre: None,
            track: None,
            disc: None,
            year: None,
            duration: 0,
            art: None,
        };
        let mut songs = [song("31-id3v23"), song("07 Untagged"), song("02 Old cache")];
        let title = |t: &str| engine::MediaMeta { title: Some(t.into()), ..Default::default() };
        core.meta.lock().unwrap().insert(&songs[0].uri, title("31-id3v23"));
        core.meta.lock().unwrap().insert(&songs[1].uri, engine::MediaMeta::default());
        // libVLC's file-name title, cached by an older version.
        core.meta.lock().unwrap().insert(&songs[2].uri, title("02 Old cache.mp3"));
        let mut images = meta::Images::default();
        let mut art_cache = meta::ArtCache::new(core.thumbs_dir.clone());
        core.add_music_metadata(&mut songs, &mut Vec::new(), &mut Vec::new(), &mut images, &mut art_cache);
        let names: Vec<_> = songs.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["31-id3v23", "Untagged", "Old cache"]);

        // libVLC's stand-in title (the file name, with or without extension) isn't a tag.
        let path = Path::new("/music/07 Song.flac");
        assert_eq!(without_file_name_title(title("07 Song.flac"), path).title, None);
        assert_eq!(without_file_name_title(title("07 Song"), path).title, None);
        assert_eq!(without_file_name_title(title("Song"), path).title.as_deref(), Some("Song"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn subtitles_libvlc_autodetects_are_not_added_again() {
        let dir = Path::new("/films");
        let video = dir.join("The Film (2020).mkv");
        let at = |name: &str, fuzzy| beside::autodetects(&video, &dir.join(name), fuzzy);
        assert!(at("The Film (2020).srt", 3));
        assert!(at("the.film.2020.en.srt", 3), "case and punctuation don't matter");
        assert!(!at("Extras - The Film 2020.srt", 3));
        assert!(at("Extras - The Film 2020.srt", 2), "contains the name");
        assert!(at("Other.srt", 1) && !at("Other.srt", 2));
        assert!(!at("The Film (2020).en.srt", 4) && at("The Film (2020).srt", 4));
        assert!(!at("The Film (2020).srt", 0), "autodetection off");
        assert!(!beside::autodetects(&video, Path::new("/elsewhere/The Film (2020).srt"), 3), "another folder");
        assert!(!at("The Film (2020).mks", 3), "libVLC doesn't look for .mks files");
        assert!(!beside::autodetects(&dir.join("---.mkv"), &dir.join("Other.srt"), 3), "a name of only punctuation matches nothing");
    }

    #[test]
    fn the_volume_set_is_saved_once_and_new_players_start_at_it() {
        let (shared, _mock, _ui, dir) = test_shared("volume-saved");
        let player = shared.new_player(&Settings::default()).unwrap();
        assert_eq!(player.volume(), 100, "nothing set yet: libVLC's default");

        for volume in [120, 130, 140] {
            shared.remember_volume(volume);
        }
        shared.flush_volume();
        assert_eq!(load_volume(&dir), 140, "quitting writes the last change");
        assert!(!shared.volume_save_queued.load(Ordering::Acquire));
        let player = shared.new_player(&Settings::default()).unwrap();
        assert_eq!(player.volume(), 140, "a new window starts at it");

        // Nothing queued: the file is left alone.
        std::fs::write(volume_file(&dir), br#"{"volume":55}"#).unwrap();
        shared.flush_volume();
        assert_eq!(load_volume(&dir), 55);

        // The delayed write lands on its own, clamped.
        shared.remember_volume(250);
        assert!(wait_until(Duration::from_secs(5), || load_volume(&dir) == 200), "written shortly after the change");

        // Once an update restart has begun, changes aren't saved.
        shared.remember_volume(150);
        shared.freeze_volume();
        assert_eq!(load_volume(&dir), 150, "written by the freeze");
        shared.remember_volume(33);
        shared.flush_volume();
        assert_eq!(load_volume(&dir), 150);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// libVLC makes whoever asks about a video wait while it closes it, for as
    /// long as a stalled drive takes, and can need the main thread for it.
    #[test]
    fn keys_pressed_while_a_video_closes_dont_wait_for_it() {
        let (core, mock, ui, dir) = test_core("closing-keys");
        core.add(vec![dir.join("a.mp4").to_string_lossy().into_owned()], true).unwrap();
        mock.time.store(5_000, Ordering::Release);
        core.emit_state();
        let changing = core.transition();
        let closing = mock.closing.write().unwrap();
        // libVLC has let go of it, so it says there's nothing.
        mock.time.store(0, Ordering::Release);
        mock.has_video.store(false, Ordering::Release);
        core.chosen_volume.store(40, Ordering::Relaxed);
        mock.muted.store(true, Ordering::Release);
        core.emit_state();
        let sent = ui.events().last().unwrap().1.clone();
        assert_eq!((&sent["volume"], &sent["muted"], &sent["time"], &sent["hasVideo"]), (&40.into(), &true.into(), &5_000.into(), &true.into()));
        for rate in [1.25, 1.5, 1.75] {
            core.once_open(move |core| core.engine.set_rate(rate));
        }
        core.once_open(|core| seek_now(core, 9_000));
        assert_eq!((core.engine.rate(), mock.seeks.lock().unwrap().len()), (1.0, 0), "not yet");
        drop(closing);
        drop(changing);
        assert!(wait_until(Duration::from_secs(2), || *mock.seeks.lock().unwrap() == [9_000]));
        assert_eq!(core.engine.rate(), 1.75, "in the order they were pressed");
        assert!(wait_until(Duration::from_secs(2), || core.once_open.lock().unwrap().is_empty()));
        core.once_open(|core| core.engine.set_rate(1.0));
        assert_eq!(core.engine.rate(), 1.0, "at once when nothing is closing");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn what_was_asked_while_a_video_closed_stays_in_order_and_with_that_video() {
        let (core, mock, _ui, dir) = test_core("closing-order");
        let changing = core.transition();
        let closing = mock.closing.write().unwrap();
        let (started, has_started) = mpsc::channel();
        let (go_on, may_go_on) = mpsc::channel::<()>();
        core.once_open_here(|core| core.engine.set_time(9_000));
        let again = core.clone();
        core.once_open(move |core| {
            started.send(()).unwrap();
            may_go_on.recv().unwrap();
            again.once_open(|core| core.engine.set_rate(2.0));
            core.engine.set_rate(1.25);
        });
        // Another video opens.
        mock.generation.fetch_add(1, Ordering::AcqRel);
        drop(closing);
        drop(changing);
        has_started.recv_timeout(Duration::from_secs(2)).unwrap();
        // One is being done, so this waits, though nothing is closing.
        core.once_open(|core| core.engine.set_rate(1.5));
        core.once_open_here(|core| core.engine.set_time(7_000));
        assert_eq!(core.engine.rate(), 1.0, "not before the one asked for first");
        go_on.send(()).unwrap();
        assert!(wait_until(Duration::from_secs(2), || core.once_open.lock().unwrap().is_empty()));
        assert_eq!(core.engine.rate(), 2.0, "in the order they were asked for");
        assert_eq!(*mock.seeks.lock().unwrap(), [7_000], "only the one for the video that's open now");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_volume_write_is_tried_again() {
        let (shared, _mock, _ui, dir) = test_shared("volume-retry");
        // A folder where the file goes makes the write fail.
        std::fs::create_dir_all(volume_file(&dir).join("x")).unwrap();
        shared.remember_volume(70);
        shared.flush_volume();
        assert!(shared.volume_save_queued.load(Ordering::Acquire), "still waiting to be written");
        std::fs::remove_dir_all(volume_file(&dir)).unwrap();
        shared.flush_volume();
        assert_eq!(load_volume(&dir), 70, "written on the next try");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_window_keeps_its_volume_across_new_audio_outputs() {
        let (core, mock, _ui, dir) = test_core("volume-window");
        let (tx, rx) = mpsc::channel();
        mock.subscribe(tx);
        let pump_core = core.clone();
        let pump = thread::spawn(move || pump_events(pump_core, rx));
        let volume = || mock.volume.load(Ordering::Acquire);

        // Nothing saved or set: libVLC's 100, not PulseAudio's 0 before it
        // has a stream (or for a video without sound). Each new media is set
        // to it before it plays.
        assert_eq!(core.chosen_volume.load(Ordering::Relaxed), 100);
        assert_eq!(mock.start_volume.load(Ordering::Acquire), 100);
        mock.volume.store(0, Ordering::Release);
        assert_eq!(core.state().volume, 100);
        *mock.state.lock().unwrap() = State::Playing;
        assert_eq!(core.state().volume, 100);
        mock.send_event(EventKind::Opening, 100.0, -1);
        mock.volume.store(100, Ordering::Release);
        *mock.state.lock().unwrap() = State::Playing;
        mock.send_event(EventKind::Playing, 100.0, -1);
        thread::sleep(Duration::from_millis(200));
        assert_eq!(volume(), 100);

        // Set to 60, then stopped: libVLC has no audio output, so no volume.
        core.chosen_volume.store(60, Ordering::Relaxed);
        mock.volume.store(-1, Ordering::Release);
        *mock.state.lock().unwrap() = State::Stopped;
        assert_eq!(core.state().volume, 60, "shown while there's no output");
        mock.volume.store(0, Ordering::Release);
        assert_eq!(core.state().volume, 60, "nor while PulseAudio has no stream yet");
        mock.volume.store(-1, Ordering::Release);

        // The next file's output starts at another window's volume.
        mock.send_event(EventKind::Opening, 100.0, -1);
        mock.volume.store(90, Ordering::Release);
        *mock.state.lock().unwrap() = State::Playing;
        mock.send_event(EventKind::Playing, 100.0, -1);
        assert!(wait_until(Duration::from_secs(2), || volume() == 60), "set back to this window's");

        // A stream that takes over a second to open, then reports its own
        // volume a little after it starts playing.
        *mock.state.lock().unwrap() = State::Opening;
        mock.send_event(EventKind::Opening, 100.0, -1);
        thread::sleep(Duration::from_millis(1100));
        *mock.state.lock().unwrap() = State::Playing;
        mock.send_event(EventKind::Playing, 100.0, -1);
        thread::sleep(Duration::from_millis(100));
        mock.volume.store(100, Ordering::Release);
        mock.send_event(EventKind::AudioVolume, 100.0, -1);
        assert!(wait_until(Duration::from_secs(2), || volume() == 60), "within a second of playing");

        // So does a new stream for another audio track.
        thread::sleep(Duration::from_millis(1100));
        mock.send_event(EventKind::TimeChanged, 100.0, 1000);
        mock.tracks.lock().unwrap().audio_current = 2;
        mock.send_event(EventKind::EsSelected, 100.0, -1);
        mock.volume.store(80, Ordering::Release);
        mock.send_event(EventKind::AudioVolume, 100.0, -1);
        assert!(wait_until(Duration::from_secs(2), || volume() == 60), "set back after a track change");

        // Once the output has settled, even paused, a change from elsewhere
        // (the system mixer) isn't undone.
        *mock.state.lock().unwrap() = State::Paused;
        mock.send_event(EventKind::Paused, 100.0, -1);
        thread::sleep(Duration::from_millis(1100));
        mock.volume.store(75, Ordering::Release);
        mock.send_event(EventKind::AudioVolume, 100.0, -1);
        thread::sleep(Duration::from_millis(200));
        assert_eq!(volume(), 75);
        // A stream started again on the output (a stereo mode change, or
        // audio that starts late) is set to the window's volume again.
        mock.send_event(EventKind::AudioDevice, 100.0, -1);
        assert!(wait_until(Duration::from_secs(2), || volume() == 60), "set back for a new stream");
        // It settles while paused too, after which the mixer is left alone.
        thread::sleep(Duration::from_millis(1100));
        mock.volume.store(75, Ordering::Release);
        mock.send_event(EventKind::AudioVolume, 100.0, -1);
        thread::sleep(Duration::from_millis(200));
        assert_eq!(volume(), 75, "paused, a second after the new stream");

        // Nor by another subtitle track: the audio stream stays.
        *mock.state.lock().unwrap() = State::Playing;
        mock.tracks.lock().unwrap().subtitle_current = 3;
        mock.send_event(EventKind::EsSelected, 100.0, -1);
        mock.send_event(EventKind::TimeChanged, 100.0, 4000);
        thread::sleep(Duration::from_millis(200));
        assert_eq!(volume(), 75);

        *mock.tx.lock().unwrap() = None;
        let _ = pump.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stopped_window_is_not_busy_and_clears_active_playback() {
        let (core, mock, _ui, dir) = test_core("stopped-not-busy");
        let uri = dir.join("movie.mp4").to_string_lossy().into_owned();
        core.add(vec![uri], true).unwrap();
        assert!(core.active_playback.load(Ordering::Acquire));
        assert!(core.is_busy());

        core.stop();
        assert_eq!(mock.state(), State::Stopped);
        assert!(!core.active_playback.load(Ordering::Acquire));
        assert!(!core.is_busy(), "a stopped window must be reusable even with a playlist item");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn any_playing_includes_opening_and_buffering() {
        let (core, mock, _ui, dir) = test_core("any-playing-states");
        *mock.state.lock().unwrap() = State::Idle;
        assert!(!core.any_playing());
        *mock.state.lock().unwrap() = State::Opening;
        assert!(core.any_playing());
        *mock.state.lock().unwrap() = State::Buffering;
        assert!(core.any_playing());
        *mock.state.lock().unwrap() = State::Playing;
        assert!(core.any_playing());
        *mock.state.lock().unwrap() = State::Paused;
        assert!(!core.any_playing());
        *mock.state.lock().unwrap() = State::Stopped;
        assert!(!core.any_playing());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resume_thumbnail_cap_keeps_modified_library_video_jobs() {
        let (shared, _mock, _ui, dir) = test_shared("resume-cap-keeps-lib");
        let lib_jobs: Vec<ThumbJob> = (0..5)
            .map(|i| ThumbJob {
                uri: format!("/lib/video-{i}.mp4"),
                out: dir.join(format!("lib-{i}.jpg")),
                kind: JobKind::Frame(0.3),
                replaced: true,
                is_resume: false,
            })
            .collect();
        shared.queue_thumbnails(lib_jobs, true);

        for i in 0..20 {
            shared.queue_thumbnails(
                vec![ThumbJob {
                    uri: format!("/watch/resume-{i}.mp4"),
                    out: dir.join(format!("resume-{i}.jpg")),
                    kind: JobKind::Frame(0.5),
                    replaced: true,
                    is_resume: true,
                }],
                false,
            );
        }

        let queue = shared.thumbs.queue.lock().unwrap();
        let lib_count = queue.iter().filter(|j| !j.is_resume).count();
        let resume_count = queue.iter().filter(|j| j.is_resume).count();
        assert_eq!(lib_count, 5, "modified library thumbnails must not be dropped by resume cap");
        assert_eq!(resume_count, 12, "resume thumbnails are capped at MAX_PENDING_RESUME");
        drop(queue);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_synced_delay_goes_with_its_subtitles() {
        let (core, mock, _ui, dir) = test_core("subsync-shift");
        core.add(vec![dir.join("movie.mkv").to_string_lossy().into_owned()], true).unwrap();
        let generation = mock.generation();
        let synced = |from, to| {
            core.subsync_shifted(generation, from, to);
            mock.set_subtitle_delay(to);
            core.adjusted(|look| look.subtitle_delay = to);
        };

        // Other subtitles get back what was there before, and can be synced.
        synced(0, 30_000);
        core.subsync_take_back();
        assert_eq!((mock.subtitle_delay(), core.kept_subtitle_delay()), (0, 0));

        // Synced twice, and fine-tuned: still not theirs.
        synced(0, 30_000);
        synced(30_000, 31_000);
        mock.set_subtitle_delay(31_100);
        core.subsync_take_back();
        assert_eq!(mock.subtitle_delay(), 0);

        // A delay of the user's own stays, as it always has.
        synced(0, 30_000);
        mock.set_subtitle_delay(5_000);
        core.subsync_take_back();
        assert_eq!(mock.subtitle_delay(), 5_000);

        // Once only.
        core.subsync_take_back();
        assert_eq!(mock.subtitle_delay(), 5_000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn subsync_resolves_external_and_embedded_tracks_and_handles_streams_and_override() {
        let (core, mock, _ui, dir) = test_core("subsync-session");
        let track = |id, name: &str| engine::Track { id, name: name.into() };

        // What can't be heard but by playing it fails gracefully when asked for,
        // and stays quiet on automatic trigger.
        core.add(vec!["rtsp://example.org/live".into()], true).unwrap();
        *mock.tracks.lock().unwrap() = Tracks { subtitles: vec![track(-1, "Disable"), track(2, "English")], subtitle_current: 2, ..Tracks::default() };
        core.start_subsync(true, None);
        assert_eq!(core.subsync_status(), subsync::SubSyncStatus::Idle);
        core.start_subsync(false, None);
        assert_eq!(core.subsync_status(), subsync::SubSyncStatus::Failed { reason: subsync::SyncError::RemoteStream.user_message(), auto: false });

        // Switch to a local video resets subsync status and resolves embedded vs external tracks.
        let video = dir.join("movie.mkv");
        let sub = dir.join("movie.en.srt");
        std::fs::write(&video, vec![0u8; 2048]).unwrap();
        std::fs::write(&sub, "1\n00:00:01,000 --> 00:00:03,000\nHello\n").unwrap();
        core.add(vec![video.to_string_lossy().into_owned()], true).unwrap();
        assert_eq!(core.subsync_status(), subsync::SubSyncStatus::Idle);

        *mock.tracks.lock().unwrap() = Tracks {
            subtitles: vec![track(-1, "Disable"), track(2, "English (Embedded)"), track(3, "Track 2")],
            subtitle_current: 2,
            ..Tracks::default()
        };
        mock.subtitle_files.lock().unwrap().push(file_uri(&sub.to_string_lossy()));
        assert_eq!(core.resolve_active_subtitle(), Some(subsync::SubtitleSource::Embedded { stream_index: 0 }));

        mock.tracks.lock().unwrap().subtitle_current = 3;
        assert_eq!(core.resolve_active_subtitle(), Some(subsync::SubtitleSource::External(sub.clone())));

        // A file named like the language of a track inside isn't that track.
        let named = dir.join("English.srt");
        std::fs::copy(&sub, &named).unwrap();
        *mock.subtitle_files.lock().unwrap() = vec![file_uri(&named.to_string_lossy())];
        mock.tracks.lock().unwrap().subtitle_current = 2;
        assert_eq!(core.resolve_active_subtitle(), Some(subsync::SubtitleSource::Embedded { stream_index: 0 }));
        mock.tracks.lock().unwrap().subtitle_current = 3;
        assert_eq!(core.resolve_active_subtitle(), Some(subsync::SubtitleSource::External(named)));

        // Turning subtitles off resolves to None.
        mock.tracks.lock().unwrap().subtitle_current = -1;
        assert_eq!(core.resolve_active_subtitle(), None);

        // Manual delay adjustment sets manual_override and cancels any in-flight sync.
        core.set_subsync_status(subsync::SubSyncStatus::Syncing { auto: true });
        core.subsync_manual_delay_set();
        assert!(core.subsync.manual_override.load(Ordering::Acquire));
        assert_eq!(core.subsync_status(), subsync::SubSyncStatus::Idle);

        // Another sound track ends a sync to the one before.
        let run = core.subsync.run.load(Ordering::Acquire);
        core.subsync_audio_changed();
        assert_eq!(core.subsync.run.load(Ordering::Acquire), run);
        core.set_subsync_status(subsync::SubSyncStatus::Syncing { auto: true });
        core.subsync_audio_changed();
        assert!(core.subsync.run.load(Ordering::Acquire) > run);
        assert_eq!(core.subsync_status(), subsync::SubSyncStatus::Idle);

        // Nothing starts in a window that's closing.
        mock.tracks.lock().unwrap().subtitle_current = 3;
        core.closing.store(true, Ordering::Release);
        core.start_subsync(false, None);
        assert_eq!(core.subsync_status(), subsync::SubSyncStatus::Idle);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod volume_tests {
    use super::*;

    #[test]
    fn saved_volume_is_read_back_and_bad_files_mean_none() {
        let dir = std::env::temp_dir().join(format!("revlc-volume-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(load_volume(&dir), -1, "nothing saved yet");
        store::write_json(&volume_file(&dir), &SavedVolume { volume: 135 }, false).unwrap();
        assert_eq!(load_volume(&dir), 135);
        store::write_json(&volume_file(&dir), &SavedVolume { volume: 900 }, false).unwrap();
        assert_eq!(load_volume(&dir), 200, "clamped to VLC's range");
        std::fs::write(volume_file(&dir), b"nonsense").unwrap();
        assert_eq!(load_volume(&dir), -1, "a damaged file is ignored");
        assert!(sets_volume("--auhal-volume=0") && sets_volume("--directx-volume"));
        assert!(!sets_volume("--volume-step=5") && !sets_volume("--no-audio") && !sets_volume("-volume"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
