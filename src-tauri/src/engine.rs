//! Engine-agnostic playback abstraction and domain types.
//!
//! Everything libVLC-specific (raw C event codes, config option names,
//! filter-chain formatting, stereo-widener/equaliser/teletext quirks,
//! subitem expansion) lives in [`crate::vlc::VlcEngine`]. Core, quality
//! telemetry, network browsing and unit tests talk only to [`Engine`].

#[cfg(any(target_os = "macos", windows))]
use std::ffi::c_void;
use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::effects::{Effects, Logo, Marquee, StereoMode};
use crate::picture::Source;
use crate::settings::Settings;
use crate::visualisation::Visualisation;

/// Engine-agnostic playback event kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    MediaChanged,
    Opening,
    Buffering,
    Playing,
    Paused,
    Stopped,
    EndReached,
    Error,
    TimeChanged,
    SeekableChanged,
    TitleChanged,
    SnapshotTaken,
    LengthChanged,
    Vout,
    EsAdded,
    EsDeleted,
    EsSelected,
    Muted,
    Unmuted,
    AudioVolume,
    /// The audio output started on a device, which it does each time it
    /// (re)connects: PulseAudio's stream, after a stereo mode change too.
    AudioDevice,
    ChapterChanged,
}

/// A player event emitted by an [`Engine`].
#[derive(Clone, Copy, Debug)]
pub struct EngineEvent {
    pub kind: EventKind,
    /// The media generation it belongs to (see [`Engine::generation`]).
    pub generation: u64,
    /// When the engine emitted it; events are handled in batches, a little later.
    pub at: Instant,
    /// How full the input cache was, 0–100.
    pub cache: f32,
    /// The new time in ms, for [`EventKind::TimeChanged`]; -1 otherwise.
    pub time: i64,
    /// For [`EventKind::EsSelected`]: it's a sound or picture track, not a
    /// subtitle, and wasn't turned off.
    pub plays: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Idle,
    Opening,
    Buffering,
    Playing,
    Paused,
    Stopped,
    Ended,
    Error,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct StreamInfo {
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub width: u32,
    pub height: u32,
    pub fps: f32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Chapter {
    pub start: i64,
    pub duration: i64,
    pub name: String,
}

/// A title of the current media: a DVD or Blu-ray title, or the single
/// title of a normal file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Title {
    pub duration: i64,
    pub name: String,
    /// A disc menu (navigated with the arrow keys and Enter).
    pub menu: bool,
}

/// Disc menu navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Navigate {
    Activate = 0,
    Up = 1,
    Down = 2,
    Left = 3,
    Right = 4,
    Popup = 5,
}

/// Metadata read from a media file (tags, embedded artwork, duration).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MediaMeta {
    pub title: Option<String>,
    pub show: Option<String>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub date: Option<String>,
    /// A local file holding the extracted artwork.
    pub artwork: Option<String>,
    /// Milliseconds, 0 when unknown.
    pub duration: i64,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub genre: Option<String>,
    /// Track and disc numbers ("3", or "3/12" in the tag).
    pub track: Option<u32>,
    pub disc: Option<u32>,
}

/// Something found while browsing a server or folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BrowseEntry {
    pub uri: String,
    pub name: String,
    pub dir: bool,
}

/// A server or share discovered on the local network.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Found {
    pub uri: String,
    pub name: String,
    /// A server to browse, rather than a stream to play.
    pub dir: bool,
    /// The kind of discovery that found it, such as "Bonjour Network Discovery".
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Track {
    pub id: i32,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tracks {
    pub audio: Vec<Track>,
    pub audio_current: i32,
    pub video: Vec<Track>,
    pub video_current: i32,
    pub subtitles: Vec<Track>,
    pub subtitle_current: i32,
    /// Whether what's playing has teletext, and whether a teletext track is selected.
    pub teletext: bool,
    pub teletext_on: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct EqualizerInfo {
    pub presets: Vec<String>,
    /// Band centre frequencies in Hz.
    pub bands: Vec<f32>,
}

/// What the media information dialog shows about one track.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackInfo {
    /// "audio", "video", "text" or "unknown".
    pub kind: &'static str,
    pub id: i32,
    /// The codec's fourcc, like "h264".
    pub codec: String,
    /// Engine's name for the codec, like "H264 - MPEG-4 AVC (part 10)".
    pub codec_name: Option<String>,
    pub language: Option<String>,
    pub description: Option<String>,
    /// Bits per second, 0 when unknown.
    pub bitrate: u32,
    pub channels: u32,
    /// Sample rate in Hz.
    pub rate: u32,
    pub width: u32,
    pub height: u32,
    pub fps: f32,
    /// Sample aspect ratio like "1:1", when known.
    pub sar: Option<String>,
    /// A text track's character encoding.
    pub encoding: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaInfo {
    /// The media's MRL.
    pub location: String,
    /// (field, value) for each tag the media has.
    pub meta: Vec<(&'static str, String)>,
    pub tracks: Vec<TrackInfo>,
}

/// Playback statistics of the current media (VLC's Statistics tab).
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub read_bytes: i64,
    /// kb/s.
    pub input_bitrate: f32,
    pub demux_read_bytes: i64,
    /// kb/s.
    pub demux_bitrate: f32,
    pub demux_corrupted: i64,
    pub demux_discontinuity: i64,
    pub decoded_video: i64,
    pub decoded_audio: i64,
    pub displayed_pictures: i64,
    pub lost_pictures: i64,
    pub played_abuffers: i64,
    pub lost_abuffers: i64,
}

impl Stats {
    /// Media was read, but no picture was shown and no sound played, nor lost
    /// on the way there (as without a sound device).
    pub fn nothing_came(&self) -> bool {
        self.demux_read_bytes > 0 && self.came() == 0
    }

    /// How many pictures and pieces of sound came through so far.
    pub fn came(&self) -> i64 {
        self.displayed_pictures + self.lost_pictures + self.played_abuffers + self.lost_abuffers
    }
}

/// Why an engine couldn't start. `stage` is safe to send with analytics; the
/// message names paths, so it stays on the machine.
#[derive(Clone, Debug)]
pub struct LoadError {
    /// `not_found`, `load`, `symbol`, `version`, `init` or `player`.
    pub stage: &'static str,
    pub message: String,
}

impl LoadError {
    pub fn new(stage: &'static str, message: String) -> Self {
        Self { stage, message }
    }
}

/// What happened when the current media expanded into subitems (e.g., a Lua
/// playlist script or remote playlist).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubitemExpansion {
    /// No subitems; the media genuinely ended.
    None,
    /// A single subitem was started in place (and `generation()` advanced).
    Followed,
    /// Several subitems should replace the current playlist entry: `(mrl, title)`.
    Replace(Vec<(String, Option<String>)>),
}

/// An owned CPU frame handed from the engine to the GTK video surface on Linux.
#[cfg(any(target_os = "linux", test))]
pub struct PresentedFrame {
    pub pixels: Vec<u8>,
    pub width: i32,
    pub height: i32,
    pub stride: i32,
}

/// Follows one recording made with [`Engine::record_start`].
#[derive(Default)]
pub struct Recording {
    state: Mutex<RecordState>,
    changed: std::sync::Condvar,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum RecordState {
    /// Asked for, not begun yet.
    #[default]
    Starting,
    On,
    /// The file, if there is one, is complete.
    Over,
}

impl Recording {
    /// The engine began (`on`) or ended it.
    pub fn report(&self, on: bool) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if *state != RecordState::Over {
            *state = if on { RecordState::On } else { RecordState::Over };
            self.changed.notify_all();
        }
    }

    /// Waits up to `wait` for it to be over, and says whether it is.
    pub fn over(&self, wait: std::time::Duration) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let (state, _) = self.changed.wait_timeout_while(state, wait, |s| *s != RecordState::Over).unwrap_or_else(|e| e.into_inner());
        *state == RecordState::Over
    }
}

/// Playback engine interface implemented by [`crate::vlc::VlcEngine`] and
/// mocked in unit tests.
pub trait Engine: Send + Sync {
    /// Human-readable engine name & version for the UI (e.g. "libVLC 3.0.24").
    fn name_and_version(&self) -> String;
    /// Raw engine version string (e.g. "3.0.24 Vetinari").
    fn version(&self) -> &str;
    /// User command-line arguments the engine rejected during startup.
    fn rejected_args(&self) -> &[String];

    /// Identifies the media currently open; increments on every open/stop/follow.
    fn generation(&self) -> u64;
    /// Subscribes `tx` to engine events.
    fn subscribe(&self, tx: Sender<EngineEvent>);
    /// Has what's open now count as failed, as [`EventKind::Error`] does.
    fn fail(&self);
    /// Stops playback and ends the event stream, so its reader finishes.
    /// The player is released once the last reference to it goes.
    fn shutdown(&self);
    /// Another player on the same engine (each player window has its own),
    /// with `settings` applied.
    fn new_player(&self, settings: &crate::settings::Settings) -> Result<std::sync::Arc<dyn Engine>, LoadError>;

    #[cfg(target_os = "macos")]
    fn set_nsview(&self, view: *mut c_void);
    #[cfg(windows)]
    fn set_hwnd(&self, hwnd: *mut c_void);
    #[cfg(target_os = "linux")]
    fn set_gtk_surface(&self, frames: std::sync::Arc<std::sync::Mutex<Option<PresentedFrame>>>);

    /// Makes the player now rather than when something is first opened, so
    /// it can be set up beforehand.
    fn prepare(&self) {}
    /// Opens a local path or URL and starts playback.
    /// `user_options` are trusted even when `options` aren't.
    fn open(&self, uri: &str, options: &[String], trusted: bool, user_options: &[String]) -> Result<(), String>;
    fn stop(&self);
    /// Has what's being opened fail at once, rather than after trying more.
    fn give_up(&self) {}
    /// How often it couldn't connect to a web server at any of its addresses.
    fn unreached(&self) -> u64 {
        0
    }
    /// Keeps what's open from being closed for as long as the answer lives, or
    /// `None` while it's being closed. libVLC makes everyone who asks about
    /// it wait for that, which takes as long as the drive it's on, and
    /// closing can need the main thread: that one asks here first.
    fn hold(&self) -> Option<Hold<'_>> {
        Some(Hold(None))
    }
    fn set_pause(&self, pause: bool);
    fn state(&self) -> State;
    fn time(&self) -> i64;
    fn set_time(&self, ms: i64);
    fn length(&self) -> i64;
    fn seekable(&self) -> bool;
    fn has_video(&self) -> bool;
    fn buffering(&self) -> f32;
    fn rate(&self) -> f32;
    fn set_rate(&self, rate: f32);
    fn next_frame(&self);
    fn volume(&self) -> i32;
    fn set_volume(&self, volume: i32);
    /// The volume each new media is set to before it plays (negative: none).
    fn set_start_volume(&self, volume: i32);
    fn muted(&self) -> bool;
    fn set_muted(&self, muted: bool);

    /// Inspects subitems produced by the current media on end-of-stream.
    /// If there is exactly one, plays it in place and returns [`SubitemExpansion::Followed`].
    fn expand_subitems(&self) -> SubitemExpansion;

    // Tracks, subtitles, chapters, titles, navigation, teletext.
    fn tracks(&self) -> Tracks;
    fn set_audio_track(&self, id: i32);
    fn video_tracks(&self) -> Vec<Track>;
    fn video_track(&self) -> i32;
    fn set_video_track(&self, id: i32);
    fn subtitle_track(&self) -> i32;
    fn set_subtitle_track(&self, id: i32);
    fn add_subtitle(&self, uri: &str, select: bool) -> Result<(), String>;
    /// The subtitle files loaded with what's playing, as URIs: those added,
    /// and those libVLC found by itself.
    fn subtitle_files(&self) -> Vec<String>;
    fn audio_delay(&self) -> i64;
    fn set_audio_delay(&self, ms: i64);
    fn subtitle_delay(&self) -> i64;
    fn set_subtitle_delay(&self, ms: i64);
    fn chapters(&self) -> Vec<Chapter>;
    fn titles(&self) -> Vec<Title>;
    fn title(&self) -> i32;
    fn set_title(&self, index: i32);
    fn chapter(&self) -> i32;
    fn set_chapter(&self, index: i32);
    fn navigate(&self, action: Navigate);
    fn set_teletext(&self, page: i32);
    fn set_teletext_transparent(&self, transparent: bool);

    // Settings, output devices, geometry & snapshots.
    /// Applies engine-backed settings (diffing against `previous` when present).
    /// Returns `true` if a change requires reopening the active media.
    fn apply_settings(&self, settings: &Settings, previous: Option<&Settings>, system_languages: &[String]) -> bool;
    fn audio_devices(&self) -> Vec<(String, String)>;
    fn set_aspect_ratio(&self, ratio: Option<&str>);
    fn set_crop(&self, geometry: Option<&str>);
    fn set_deinterlace(&self, mode: Option<&str>);
    /// Leaves deinterlacing to the settings again, after [`Engine::set_deinterlace`].
    fn reset_deinterlace(&self, _settings: &crate::settings::Settings) {}
    fn snapshot(&self, path: &Path, width: u32) -> Result<(), String>;
    /// The same at the video's own size, but uncompressed, as a PPM.
    fn snapshot_raw(&self, _dir: &Path) {}
    /// Saves what's playing from here on, as it is, into a file it names in
    /// `dir`. Seeking, another title and the end of the media end it, and
    /// `dir` has to stay the same for as long as the media is open.
    fn record_start(&self, _dir: &Path) -> Result<Arc<Recording>, String> {
        Err("this can't be recorded".into())
    }
    /// Asks for the recording to end; [`Recording::over`] says when it has.
    fn record_stop(&self) {}

    // Effects (engine handles backend-specific filter-chain & quirk details).
    fn set_stereo_mode(&self, mode: StereoMode) -> bool;
    /// The visualisations this engine can show, "off" first.
    fn visualisations(&self) -> Vec<Visualisation>;
    /// Shows the visualisation chosen in the settings once what's playing
    /// turns out to have no video. Called as playback goes on.
    fn update_visualisation(&self);
    /// Whether a visualisation is on screen.
    fn visualising(&self) -> bool;
    /// What's heard next, without what was given before, and `None` if the
    /// engine can't tell. Asked for often while the bars that follow it show.
    fn sound(&self) -> Option<Vec<crate::sound::Frame>> {
        None
    }
    /// Reapplies settings/effects that the backend resets when a new stream starts playing.
    fn on_playing(&self, settings: &Settings, effects: &Effects);
    /// Notes whether the chosen output device `device` is still there, so
    /// that [`Engine::on_playing`] goes back to it once it returns.
    fn watch_output(&self, _device: &str) {}
    fn equalizer_info(&self) -> EqualizerInfo;
    fn equalizer_preset(&self, index: u32) -> Option<(f32, Vec<f32>)>;
    fn apply_equalizer(&self, effects: &Effects);
    fn apply_adjust(&self, effects: &Effects);
    fn apply_video_filters(&self, effects: &Effects);
    fn apply_audio_filters(&self, effects: &Effects, previous: &Effects);
    fn apply_logo(&self, logo: &Logo);
    fn apply_marquee(&self, marquee: &Marquee);
    fn set_zoom(&self, factor: f32);
    /// The shape of the video track that's playing.
    fn source(&self) -> Option<Source> {
        None
    }
    /// Points at a pixel of the video, and with `click` clicks it: disc menus follow.
    fn menu_pointer(&self, _x: i32, _y: i32, _click: bool) {}

    // Info, stats, metadata parsing, thumbnails & network.
    fn stream_info(&self) -> StreamInfo;
    /// Width over height of the selected video track as it's meant to be
    /// seen: with its pixel shape and rotation, but not the user's effects.
    fn video_aspect(&self) -> Option<f64> {
        None
    }
    fn media_title(&self) -> Option<String>;
    fn media_info(&self) -> Option<MediaInfo>;
    fn stats(&self) -> Option<Stats>;
    fn parse(&self, path: &str, timeout_ms: i32) -> Result<MediaMeta, String>;
    /// The length in ms (0 when unknown) and tracks of something not playing.
    /// Gives up as soon as `stop` says so.
    fn inspect(&self, _uri: &str, _options: &[String], _timeout_ms: i32, _stop: &dyn Fn() -> bool) -> Result<(i64, Vec<TrackInfo>), String> {
        Err("not supported".into())
    }
    fn thumbnail(&self, path: &str, out: &Path, fraction: f64, width: u32) -> Result<(), String>;
    fn thumbnail_at(&self, path: &str, out: &Path, start: i64, width: u32, precise: bool) -> Result<(), String>;
    fn browse(&self, url: &str, timeout_ms: i32) -> Result<Vec<BrowseEntry>, String>;
    /// Whether it's looking now.
    fn discovery_start(&self) -> bool;
    fn discovery_stop(&self);
    fn discovered(&self) -> Vec<Found>;
}

/// See [`Engine::hold`].
pub struct Hold<'a>(#[allow(dead_code)] pub Option<std::sync::RwLockReadGuard<'a, ()>>);

struct LazyPending {
    settings: Settings,
    tx: Option<Sender<EngineEvent>>,
    #[cfg(target_os = "macos")]
    nsview: Option<usize>,
    #[cfg(windows)]
    hwnd: Option<usize>,
    #[cfg(target_os = "linux")]
    gtk_surface: Option<Arc<Mutex<Option<PresentedFrame>>>>,
    start_volume: i32,
    volume: i32,
    muted: bool,
    rate: f32,
    stereo: Option<StereoMode>,
    shut_down: bool,
}

/// Defers creating a window's underlying libVLC player until media is actually
/// opened, so idle Home windows and newly opened empty windows do not allocate
/// a playback instance, audio output setup, or extra OS handles.
pub struct LazyEngine {
    shared: Arc<dyn Engine>,
    live: OnceLock<Arc<dyn Engine>>,
    pending: Mutex<LazyPending>,
}

impl LazyEngine {
    pub fn new(shared: Arc<dyn Engine>, settings: Settings) -> Self {
        Self {
            shared,
            live: OnceLock::new(),
            pending: Mutex::new(LazyPending {
                settings,
                tx: None,
                #[cfg(target_os = "macos")]
                nsview: None,
                #[cfg(windows)]
                hwnd: None,
                #[cfg(target_os = "linux")]
                gtk_surface: None,
                start_volume: -1,
                volume: -1,
                muted: false,
                rate: 1.0,
                stereo: None,
                shut_down: false,
            }),
        }
    }

    fn materialize(&self) -> Result<Arc<dyn Engine>, String> {
        if let Some(live) = self.live.get() {
            return Ok(Arc::clone(live));
        }
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(live) = self.live.get() {
            return Ok(Arc::clone(live));
        }
        if pending.shut_down {
            return Err("this window is closing".into());
        }
        let sp = crate::perf::Span::start("lazy_engine_materialize");
        let player = self.shared.new_player(&pending.settings).map_err(|e| e.message)?;
        #[cfg(target_os = "macos")]
        if let Some(view) = pending.nsview {
            player.set_nsview(view as *mut c_void);
        }
        #[cfg(windows)]
        if let Some(hwnd) = pending.hwnd {
            player.set_hwnd(hwnd as *mut c_void);
        }
        #[cfg(target_os = "linux")]
        if let Some(frames) = pending.gtk_surface.clone() {
            player.set_gtk_surface(frames);
        }
        if let Some(tx) = pending.tx.take() {
            player.subscribe(tx);
        }
        if pending.start_volume >= 0 {
            player.set_start_volume(pending.start_volume);
        }
        if pending.volume >= 0 {
            player.set_volume(pending.volume);
        }
        if pending.muted {
            player.set_muted(true);
        }
        if (pending.rate - 1.0).abs() > f32::EPSILON {
            player.set_rate(pending.rate);
        }
        if let Some(mode) = pending.stereo {
            player.set_stereo_mode(mode);
        }
        let _ = self.live.set(Arc::clone(&player));
        sp.end();
        Ok(player)
    }
}

impl Engine for LazyEngine {
    fn name_and_version(&self) -> String {
        self.shared.name_and_version()
    }
    fn version(&self) -> &str {
        self.shared.version()
    }
    fn rejected_args(&self) -> &[String] {
        self.shared.rejected_args()
    }
    fn generation(&self) -> u64 {
        self.live.get().map_or(0, |e| e.generation())
    }
    fn fail(&self) {
        if let Some(e) = self.live.get() {
            e.fail();
        }
    }
    fn subscribe(&self, tx: Sender<EngineEvent>) {
        if let Some(e) = self.live.get() {
            e.subscribe(tx);
            return;
        }
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = self.live.get() {
            drop(pending);
            e.subscribe(tx);
        } else if !pending.shut_down {
            pending.tx = Some(tx);
        }
    }
    fn shutdown(&self) {
        let live = {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            pending.shut_down = true;
            pending.tx = None;
            #[cfg(target_os = "macos")]
            {
                pending.nsview = None;
            }
            #[cfg(windows)]
            {
                pending.hwnd = None;
            }
            #[cfg(target_os = "linux")]
            {
                pending.gtk_surface = None;
            }
            self.live.get().cloned()
        };
        if let Some(e) = live {
            e.shutdown();
        }
    }
    fn new_player(&self, settings: &Settings) -> Result<Arc<dyn Engine>, LoadError> {
        self.shared.new_player(settings)
    }
    #[cfg(target_os = "macos")]
    fn set_nsview(&self, view: *mut c_void) {
        if let Some(e) = self.live.get() {
            e.set_nsview(view);
            return;
        }
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = self.live.get() {
            drop(pending);
            e.set_nsview(view);
        } else if !pending.shut_down {
            pending.nsview = Some(view as usize);
        }
    }
    #[cfg(windows)]
    fn set_hwnd(&self, hwnd: *mut c_void) {
        if let Some(e) = self.live.get() {
            e.set_hwnd(hwnd);
            return;
        }
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = self.live.get() {
            drop(pending);
            e.set_hwnd(hwnd);
        } else if !pending.shut_down {
            pending.hwnd = Some(hwnd as usize);
        }
    }
    #[cfg(target_os = "linux")]
    fn set_gtk_surface(&self, frames: Arc<Mutex<Option<PresentedFrame>>>) {
        if let Some(e) = self.live.get() {
            e.set_gtk_surface(frames);
            return;
        }
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = self.live.get() {
            drop(pending);
            e.set_gtk_surface(frames);
        } else if !pending.shut_down {
            pending.gtk_surface = Some(frames);
        }
    }
    fn prepare(&self) {
        // An error comes up again, and is shown, when something is opened.
        let _ = self.materialize();
    }
    fn open(&self, uri: &str, options: &[String], trusted: bool, user_options: &[String]) -> Result<(), String> {
        self.materialize()?.open(uri, options, trusted, user_options)
    }
    fn stop(&self) {
        if let Some(e) = self.live.get() {
            e.stop();
        }
    }
    fn give_up(&self) {
        if let Some(e) = self.live.get() {
            e.give_up();
        }
    }
    fn unreached(&self) -> u64 {
        self.live.get().map_or(0, |e| e.unreached())
    }
    fn hold(&self) -> Option<Hold<'_>> {
        self.live.get().map_or(Some(Hold(None)), |e| e.hold())
    }
    fn set_pause(&self, pause: bool) {
        if let Some(e) = self.live.get() {
            e.set_pause(pause);
        }
    }
    fn state(&self) -> State {
        self.live.get().map_or(State::Idle, |e| e.state())
    }
    fn time(&self) -> i64 {
        self.live.get().map_or(0, |e| e.time())
    }
    fn set_time(&self, ms: i64) {
        if let Some(e) = self.live.get() {
            e.set_time(ms);
        }
    }
    fn length(&self) -> i64 {
        self.live.get().map_or(0, |e| e.length())
    }
    fn seekable(&self) -> bool {
        self.live.get().is_some_and(|e| e.seekable())
    }
    fn has_video(&self) -> bool {
        self.live.get().is_some_and(|e| e.has_video())
    }
    fn buffering(&self) -> f32 {
        self.live.get().map_or(100.0, |e| e.buffering())
    }
    fn rate(&self) -> f32 {
        if let Some(e) = self.live.get() {
            return e.rate();
        }
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).rate
    }
    fn set_rate(&self, rate: f32) {
        if let Some(e) = self.live.get() {
            e.set_rate(rate);
            return;
        }
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = self.live.get() {
            drop(pending);
            e.set_rate(rate);
        } else {
            pending.rate = rate;
        }
    }
    fn next_frame(&self) {
        if let Some(e) = self.live.get() {
            e.next_frame();
        }
    }
    fn volume(&self) -> i32 {
        if let Some(e) = self.live.get() {
            return e.volume();
        }
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).volume
    }
    fn set_volume(&self, volume: i32) {
        if let Some(e) = self.live.get() {
            e.set_volume(volume);
            return;
        }
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = self.live.get() {
            drop(pending);
            e.set_volume(volume);
        } else {
            pending.volume = volume;
        }
    }
    fn set_start_volume(&self, volume: i32) {
        if let Some(e) = self.live.get() {
            e.set_start_volume(volume);
            return;
        }
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = self.live.get() {
            drop(pending);
            e.set_start_volume(volume);
        } else {
            pending.start_volume = volume;
        }
    }
    fn muted(&self) -> bool {
        if let Some(e) = self.live.get() {
            return e.muted();
        }
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).muted
    }
    fn set_muted(&self, muted: bool) {
        if let Some(e) = self.live.get() {
            e.set_muted(muted);
            return;
        }
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = self.live.get() {
            drop(pending);
            e.set_muted(muted);
        } else {
            pending.muted = muted;
        }
    }
    fn expand_subitems(&self) -> SubitemExpansion {
        self.live.get().map_or(SubitemExpansion::None, |e| e.expand_subitems())
    }
    fn tracks(&self) -> Tracks {
        self.live.get().map_or_else(Tracks::default, |e| e.tracks())
    }
    fn set_audio_track(&self, id: i32) {
        if let Some(e) = self.live.get() {
            e.set_audio_track(id);
        }
    }
    fn video_tracks(&self) -> Vec<Track> {
        self.live.get().map_or_else(Vec::new, |e| e.video_tracks())
    }
    fn video_track(&self) -> i32 {
        self.live.get().map_or(-1, |e| e.video_track())
    }
    fn set_video_track(&self, id: i32) {
        if let Some(e) = self.live.get() {
            e.set_video_track(id);
        }
    }
    fn subtitle_track(&self) -> i32 {
        self.live.get().map_or(-1, |e| e.subtitle_track())
    }
    fn set_subtitle_track(&self, id: i32) {
        if let Some(e) = self.live.get() {
            e.set_subtitle_track(id);
        }
    }
    fn add_subtitle(&self, uri: &str, select: bool) -> Result<(), String> {
        match self.live.get() {
            Some(e) => e.add_subtitle(uri, select),
            None => Err("nothing is playing".into()),
        }
    }
    fn subtitle_files(&self) -> Vec<String> {
        self.live.get().map(|e| e.subtitle_files()).unwrap_or_default()
    }
    fn audio_delay(&self) -> i64 {
        self.live.get().map_or(0, |e| e.audio_delay())
    }
    fn set_audio_delay(&self, ms: i64) {
        if let Some(e) = self.live.get() {
            e.set_audio_delay(ms);
        }
    }
    fn subtitle_delay(&self) -> i64 {
        self.live.get().map_or(0, |e| e.subtitle_delay())
    }
    fn set_subtitle_delay(&self, ms: i64) {
        if let Some(e) = self.live.get() {
            e.set_subtitle_delay(ms);
        }
    }
    fn chapters(&self) -> Vec<Chapter> {
        self.live.get().map_or_else(Vec::new, |e| e.chapters())
    }
    fn titles(&self) -> Vec<Title> {
        self.live.get().map_or_else(Vec::new, |e| e.titles())
    }
    fn title(&self) -> i32 {
        self.live.get().map_or(-1, |e| e.title())
    }
    fn set_title(&self, index: i32) {
        if let Some(e) = self.live.get() {
            e.set_title(index);
        }
    }
    fn chapter(&self) -> i32 {
        self.live.get().map_or(-1, |e| e.chapter())
    }
    fn set_chapter(&self, index: i32) {
        if let Some(e) = self.live.get() {
            e.set_chapter(index);
        }
    }
    fn navigate(&self, action: Navigate) {
        if let Some(e) = self.live.get() {
            e.navigate(action);
        }
    }
    fn set_teletext(&self, page: i32) {
        if let Some(e) = self.live.get() {
            e.set_teletext(page);
        }
    }
    fn set_teletext_transparent(&self, transparent: bool) {
        if let Some(e) = self.live.get() {
            e.set_teletext_transparent(transparent);
        }
    }
    fn apply_settings(&self, settings: &Settings, previous: Option<&Settings>, system_languages: &[String]) -> bool {
        if let Some(e) = self.live.get() {
            return e.apply_settings(settings, previous, system_languages);
        }
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = self.live.get() {
            drop(pending);
            return e.apply_settings(settings, previous, system_languages);
        }
        pending.settings = settings.clone();
        false
    }
    fn audio_devices(&self) -> Vec<(String, String)> {
        self.shared.audio_devices()
    }
    fn set_aspect_ratio(&self, ratio: Option<&str>) {
        if let Some(e) = self.live.get() {
            e.set_aspect_ratio(ratio);
        }
    }
    fn set_crop(&self, geometry: Option<&str>) {
        if let Some(e) = self.live.get() {
            e.set_crop(geometry);
        }
    }
    fn set_deinterlace(&self, mode: Option<&str>) {
        if let Some(e) = self.live.get() {
            e.set_deinterlace(mode);
        }
    }
    fn reset_deinterlace(&self, settings: &Settings) {
        if let Some(e) = self.live.get() {
            e.reset_deinterlace(settings);
        }
    }
    fn snapshot(&self, path: &Path, width: u32) -> Result<(), String> {
        match self.live.get() {
            Some(e) => e.snapshot(path, width),
            None => Err("nothing is playing".into()),
        }
    }
    fn snapshot_raw(&self, dir: &Path) {
        if let Some(e) = self.live.get() {
            e.snapshot_raw(dir);
        }
    }
    fn record_start(&self, dir: &Path) -> Result<Arc<Recording>, String> {
        match self.live.get() {
            Some(e) => e.record_start(dir),
            None => Err("nothing is playing".into()),
        }
    }
    fn record_stop(&self) {
        if let Some(e) = self.live.get() {
            e.record_stop();
        }
    }
    fn set_stereo_mode(&self, mode: StereoMode) -> bool {
        if let Some(e) = self.live.get() {
            return e.set_stereo_mode(mode);
        }
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = self.live.get() {
            drop(pending);
            return e.set_stereo_mode(mode);
        }
        pending.stereo = Some(mode);
        true
    }
    fn on_playing(&self, settings: &Settings, effects: &Effects) {
        if let Some(e) = self.live.get() {
            e.on_playing(settings, effects);
        }
    }
    fn watch_output(&self, device: &str) {
        if let Some(e) = self.live.get() {
            e.watch_output(device);
        }
    }
    fn visualisations(&self) -> Vec<Visualisation> {
        self.shared.visualisations()
    }
    fn update_visualisation(&self) {
        if let Some(e) = self.live.get() {
            e.update_visualisation();
        }
    }
    fn visualising(&self) -> bool {
        self.live.get().is_some_and(|e| e.visualising())
    }
    fn sound(&self) -> Option<Vec<crate::sound::Frame>> {
        self.live.get()?.sound()
    }
    fn equalizer_info(&self) -> EqualizerInfo {
        self.shared.equalizer_info()
    }
    fn equalizer_preset(&self, index: u32) -> Option<(f32, Vec<f32>)> {
        self.shared.equalizer_preset(index)
    }
    fn apply_equalizer(&self, effects: &Effects) {
        if let Some(e) = self.live.get() {
            e.apply_equalizer(effects);
        }
    }
    fn apply_adjust(&self, effects: &Effects) {
        if let Some(e) = self.live.get() {
            e.apply_adjust(effects);
        }
    }
    fn apply_video_filters(&self, effects: &Effects) {
        if let Some(e) = self.live.get() {
            e.apply_video_filters(effects);
        }
    }
    fn apply_audio_filters(&self, effects: &Effects, previous: &Effects) {
        if let Some(e) = self.live.get() {
            e.apply_audio_filters(effects, previous);
        }
    }
    fn apply_logo(&self, logo: &Logo) {
        if let Some(e) = self.live.get() {
            e.apply_logo(logo);
        }
    }
    fn apply_marquee(&self, marquee: &Marquee) {
        if let Some(e) = self.live.get() {
            e.apply_marquee(marquee);
        }
    }
    fn set_zoom(&self, factor: f32) {
        if let Some(e) = self.live.get() {
            e.set_zoom(factor);
        }
    }
    fn source(&self) -> Option<Source> {
        self.live.get().and_then(|e| e.source())
    }
    fn menu_pointer(&self, x: i32, y: i32, click: bool) {
        if let Some(e) = self.live.get() {
            e.menu_pointer(x, y, click);
        }
    }
    fn stream_info(&self) -> StreamInfo {
        self.live.get().map_or_else(StreamInfo::default, |e| e.stream_info())
    }
    fn video_aspect(&self) -> Option<f64> {
        self.live.get().and_then(|e| e.video_aspect())
    }
    fn media_title(&self) -> Option<String> {
        self.live.get().and_then(|e| e.media_title())
    }
    fn media_info(&self) -> Option<MediaInfo> {
        self.live.get().and_then(|e| e.media_info())
    }
    fn stats(&self) -> Option<Stats> {
        self.live.get().and_then(|e| e.stats())
    }
    fn parse(&self, path: &str, timeout_ms: i32) -> Result<MediaMeta, String> {
        self.shared.parse(path, timeout_ms)
    }
    fn inspect(&self, uri: &str, options: &[String], timeout_ms: i32, stop: &dyn Fn() -> bool) -> Result<(i64, Vec<TrackInfo>), String> {
        self.shared.inspect(uri, options, timeout_ms, stop)
    }
    fn thumbnail(&self, path: &str, out: &Path, fraction: f64, width: u32) -> Result<(), String> {
        self.shared.thumbnail(path, out, fraction, width)
    }
    fn thumbnail_at(&self, path: &str, out: &Path, start: i64, width: u32, precise: bool) -> Result<(), String> {
        self.shared.thumbnail_at(path, out, start, width, precise)
    }
    fn browse(&self, url: &str, timeout_ms: i32) -> Result<Vec<BrowseEntry>, String> {
        self.shared.browse(url, timeout_ms)
    }
    fn discovery_start(&self) -> bool {
        self.shared.discovery_start()
    }
    fn discovery_stop(&self) {
        self.shared.discovery_stop();
    }
    fn discovered(&self) -> Vec<Found> {
        self.shared.discovered()
    }
}

#[cfg(test)]
pub mod mock {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU64, Ordering};
    use std::sync::Mutex;

    /// Configurable in-memory [`Engine`] for unit-testing `Core` and `Quality`.
    pub struct MockEngine {
        pub stats: Mutex<Option<Stats>>,
        pub version: String,
        pub generation: AtomicU64,
        pub unreached: AtomicU64,
        pub state: Mutex<State>,
        pub time: AtomicI64,
        pub length: AtomicI64,
        pub subtitle_delay: AtomicI64,
        pub seekable: AtomicBool,
        pub has_video: AtomicBool,
        pub buffering: Mutex<f32>,
        pub rate: Mutex<f32>,
        pub volume: AtomicI32,
        pub start_volume: AtomicI32,
        pub muted: AtomicBool,
        pub stream_info: Mutex<StreamInfo>,
        pub media_title: Mutex<Option<String>>,
        pub tracks: Mutex<Tracks>,
        pub chapters: Mutex<Vec<Chapter>>,
        pub titles: Mutex<Vec<Title>>,
        pub subitems: Mutex<SubitemExpansion>,
        pub open_error: Mutex<Option<String>>,
        pub settings_reload: AtomicBool,
        pub opened_uris: Mutex<Vec<String>>,
        /// The last one's.
        pub user_options: Mutex<Vec<String>>,
        pub seeks: Mutex<Vec<i64>>,
        pub stops: AtomicU64,
        pub pauses: Mutex<Vec<bool>>,
        pub added_subtitles: Mutex<Vec<(String, bool)>>,
        /// What's loaded with the video now.
        pub subtitle_files: Mutex<Vec<String>>,
        pub teletext_transparent_calls: Mutex<Vec<bool>>,
        pub thumbnail_bytes: Mutex<Option<Vec<u8>>>,
        pub thumbnail_calls: Mutex<Vec<(String, i64, u32, bool)>>,
        pub thumbnail_fail_at: Mutex<Option<i64>>,
        pub parse_calls: Mutex<Vec<String>>,
        pub tx: Mutex<Option<Sender<EngineEvent>>>,
        /// The players made with [`Engine::new_player`].
        pub players: Mutex<Vec<std::sync::Arc<MockEngine>>>,
        pub discovery_stops: AtomicU64,
        /// The last recording's folder, and what it reports to.
        pub recording: Mutex<Option<(std::path::PathBuf, std::sync::Arc<super::Recording>)>>,
        pub record_stops: AtomicU64,
        pub source: Mutex<Option<Source>>,
        pub crops: Mutex<Vec<Option<String>>>,
        /// Held for writing by a test: what's open is being closed.
        pub closing: std::sync::RwLock<()>,
    }

    impl Default for MockEngine {
        fn default() -> Self {
            Self {
                stats: Mutex::default(),
                version: "3.0.24-mock".into(),
                generation: AtomicU64::new(0),
                unreached: AtomicU64::new(0),
                state: Mutex::new(State::Idle),
                time: AtomicI64::new(0),
                length: AtomicI64::new(120_000),
                subtitle_delay: AtomicI64::new(0),
                seekable: AtomicBool::new(true),
                has_video: AtomicBool::new(true),
                buffering: Mutex::new(100.0),
                rate: Mutex::new(1.0),
                volume: AtomicI32::new(100),
                start_volume: AtomicI32::new(-1),
                muted: AtomicBool::new(false),
                stream_info: Mutex::new(StreamInfo {
                    video_codec: Some("h264".into()),
                    audio_codec: Some("mp4a".into()),
                    width: 1920,
                    height: 1080,
                    fps: 24.0,
                }),
                media_title: Mutex::new(None),
                tracks: Mutex::new(Tracks::default()),
                chapters: Mutex::new(Vec::new()),
                titles: Mutex::new(Vec::new()),
                subitems: Mutex::new(SubitemExpansion::None),
                open_error: Mutex::new(None),
                settings_reload: AtomicBool::new(false),
                opened_uris: Mutex::new(Vec::new()),
                user_options: Mutex::new(Vec::new()),
                seeks: Mutex::new(Vec::new()),
                stops: AtomicU64::new(0),
                pauses: Mutex::new(Vec::new()),
                added_subtitles: Mutex::new(Vec::new()),
                subtitle_files: Mutex::new(Vec::new()),
                teletext_transparent_calls: Mutex::new(Vec::new()),
                thumbnail_bytes: Mutex::new(None),
                thumbnail_calls: Mutex::new(Vec::new()),
                thumbnail_fail_at: Mutex::new(None),
                parse_calls: Mutex::new(Vec::new()),
                tx: Mutex::new(None),
                players: Mutex::new(Vec::new()),
                discovery_stops: AtomicU64::new(0),
                recording: Mutex::default(),
                record_stops: AtomicU64::new(0),
                source: Mutex::new(None),
                crops: Mutex::new(Vec::new()),
                closing: Default::default(),
            }
        }
    }

    impl MockEngine {
        pub fn send_event(&self, kind: EventKind, cache: f32, time: i64) {
            if let Some(tx) = self.tx.lock().unwrap().as_ref() {
                let _ = tx.send(EngineEvent {
                    kind,
                    generation: self.generation(),
                    at: Instant::now(),
                    cache,
                    time,
                    plays: kind == EventKind::EsSelected,
                });
            }
        }
    }

    impl Engine for MockEngine {
        fn name_and_version(&self) -> String {
            format!("MockEngine {}", self.version)
        }
        fn version(&self) -> &str {
            &self.version
        }
        fn rejected_args(&self) -> &[String] {
            &[]
        }
        fn generation(&self) -> u64 {
            self.generation.load(Ordering::Acquire)
        }
        fn unreached(&self) -> u64 {
            self.unreached.load(Ordering::Acquire)
        }
        fn fail(&self) {
            self.send_event(EventKind::Error, 0.0, -1);
        }
        fn subscribe(&self, tx: Sender<EngineEvent>) {
            *self.tx.lock().unwrap() = Some(tx);
        }
        fn shutdown(&self) {
            self.stop();
            *self.tx.lock().unwrap() = None;
        }
        fn new_player(&self, _settings: &crate::settings::Settings) -> Result<std::sync::Arc<dyn Engine>, LoadError> {
            let player = std::sync::Arc::new(MockEngine::default());
            self.players.lock().unwrap().push(player.clone());
            Ok(player)
        }
        #[cfg(target_os = "macos")]
        fn set_nsview(&self, _view: *mut c_void) {}
        #[cfg(windows)]
        fn set_hwnd(&self, _hwnd: *mut c_void) {}
        #[cfg(target_os = "linux")]
        fn set_gtk_surface(&self, _frames: std::sync::Arc<std::sync::Mutex<Option<PresentedFrame>>>) {}

        fn open(&self, uri: &str, _options: &[String], _trusted: bool, user_options: &[String]) -> Result<(), String> {
            self.opened_uris.lock().unwrap().push(uri.to_string());
            self.subtitle_files.lock().unwrap().clear();
            *self.user_options.lock().unwrap() = user_options.to_vec();
            if let Some(err) = self.open_error.lock().unwrap().clone() {
                return Err(err);
            }
            self.generation.fetch_add(1, Ordering::AcqRel);
            *self.state.lock().unwrap() = State::Playing;
            Ok(())
        }
        fn stop(&self) {
            self.stops.fetch_add(1, Ordering::AcqRel);
            self.generation.fetch_add(1, Ordering::AcqRel);
            *self.state.lock().unwrap() = State::Stopped;
        }
        fn hold(&self) -> Option<Hold<'_>> {
            self.closing.try_read().ok().map(|held| Hold(Some(held)))
        }
        fn set_pause(&self, pause: bool) {
            self.pauses.lock().unwrap().push(pause);
            *self.state.lock().unwrap() = if pause { State::Paused } else { State::Playing };
        }
        fn state(&self) -> State {
            *self.state.lock().unwrap()
        }
        fn time(&self) -> i64 {
            self.time.load(Ordering::Acquire)
        }
        fn set_time(&self, ms: i64) {
            self.time.store(ms.max(0), Ordering::Release);
            self.seeks.lock().unwrap().push(ms.max(0));
        }
        fn length(&self) -> i64 {
            self.length.load(Ordering::Acquire)
        }
        fn seekable(&self) -> bool {
            self.seekable.load(Ordering::Acquire)
        }
        fn has_video(&self) -> bool {
            self.has_video.load(Ordering::Acquire)
        }
        fn buffering(&self) -> f32 {
            *self.buffering.lock().unwrap()
        }
        fn rate(&self) -> f32 {
            *self.rate.lock().unwrap()
        }
        fn set_rate(&self, rate: f32) {
            *self.rate.lock().unwrap() = rate.clamp(0.25, 4.0);
        }
        fn next_frame(&self) {}
        fn volume(&self) -> i32 {
            self.volume.load(Ordering::Acquire)
        }
        fn set_volume(&self, volume: i32) {
            self.volume.store(volume.clamp(0, 200), Ordering::Release);
        }
        fn set_start_volume(&self, volume: i32) {
            self.start_volume.store(volume, Ordering::Release);
        }
        fn muted(&self) -> bool {
            self.muted.load(Ordering::Acquire)
        }
        fn set_muted(&self, muted: bool) {
            self.muted.store(muted, Ordering::Release);
        }
        fn expand_subitems(&self) -> SubitemExpansion {
            let exp = std::mem::replace(&mut *self.subitems.lock().unwrap(), SubitemExpansion::None);
            if matches!(exp, SubitemExpansion::Followed) {
                self.generation.fetch_add(1, Ordering::AcqRel);
            }
            exp
        }
        fn tracks(&self) -> Tracks {
            self.tracks.lock().unwrap().clone()
        }
        fn set_audio_track(&self, id: i32) {
            self.tracks.lock().unwrap().audio_current = id;
        }
        fn video_tracks(&self) -> Vec<Track> {
            self.tracks.lock().unwrap().video.clone()
        }
        fn video_track(&self) -> i32 {
            self.tracks.lock().unwrap().video_current
        }
        fn set_video_track(&self, id: i32) {
            self.tracks.lock().unwrap().video_current = id;
        }
        fn subtitle_track(&self) -> i32 {
            self.tracks.lock().unwrap().subtitle_current
        }
        fn set_subtitle_track(&self, id: i32) {
            self.tracks.lock().unwrap().subtitle_current = id;
        }
        fn add_subtitle(&self, uri: &str, select: bool) -> Result<(), String> {
            self.added_subtitles.lock().unwrap().push((uri.to_string(), select));
            self.subtitle_files.lock().unwrap().push(uri.to_string());
            Ok(())
        }
        fn subtitle_files(&self) -> Vec<String> {
            self.subtitle_files.lock().unwrap().clone()
        }
        fn audio_delay(&self) -> i64 {
            0
        }
        fn set_audio_delay(&self, _ms: i64) {}
        fn subtitle_delay(&self) -> i64 {
            self.subtitle_delay.load(Ordering::Acquire)
        }
        fn set_subtitle_delay(&self, ms: i64) {
            self.subtitle_delay.store(ms, Ordering::Release);
        }
        fn chapters(&self) -> Vec<Chapter> {
            self.chapters.lock().unwrap().clone()
        }
        fn titles(&self) -> Vec<Title> {
            self.titles.lock().unwrap().clone()
        }
        fn title(&self) -> i32 {
            -1
        }
        fn set_title(&self, _index: i32) {}
        fn chapter(&self) -> i32 {
            -1
        }
        fn set_chapter(&self, _index: i32) {}
        fn navigate(&self, _action: Navigate) {}
        fn set_teletext(&self, _page: i32) {}
        fn set_teletext_transparent(&self, transparent: bool) {
            self.teletext_transparent_calls.lock().unwrap().push(transparent);
        }
        fn apply_settings(&self, _settings: &Settings, _previous: Option<&Settings>, _system_languages: &[String]) -> bool {
            self.settings_reload.load(Ordering::Acquire)
        }
        fn audio_devices(&self) -> Vec<(String, String)> {
            vec![("".into(), "System default".into())]
        }
        fn set_aspect_ratio(&self, _ratio: Option<&str>) {}
        fn set_crop(&self, geometry: Option<&str>) {
            self.crops.lock().unwrap().push(geometry.map(str::to_string));
        }
        fn source(&self) -> Option<Source> {
            *self.source.lock().unwrap()
        }
        fn set_deinterlace(&self, _mode: Option<&str>) {}
        fn snapshot(&self, _path: &Path, _width: u32) -> Result<(), String> {
            Ok(())
        }
        fn set_stereo_mode(&self, _mode: StereoMode) -> bool {
            true
        }
        fn on_playing(&self, _settings: &Settings, _effects: &Effects) {}
        fn visualisations(&self) -> Vec<Visualisation> {
            Vec::new()
        }
        fn update_visualisation(&self) {}
        fn visualising(&self) -> bool {
            false
        }
        fn equalizer_info(&self) -> EqualizerInfo {
            EqualizerInfo { presets: vec!["Flat".into()], bands: vec![60.0; 10] }
        }
        fn equalizer_preset(&self, index: u32) -> Option<(f32, Vec<f32>)> {
            (index == 0).then(|| (12.0, vec![0.0; 10]))
        }
        fn apply_equalizer(&self, _effects: &Effects) {}
        fn apply_adjust(&self, _effects: &Effects) {}
        fn apply_video_filters(&self, _effects: &Effects) {}
        fn apply_audio_filters(&self, _effects: &Effects, _previous: &Effects) {}
        fn apply_logo(&self, _logo: &Logo) {}
        fn apply_marquee(&self, _marquee: &Marquee) {}
        fn set_zoom(&self, _factor: f32) {}
        fn stream_info(&self) -> StreamInfo {
            self.stream_info.lock().unwrap().clone()
        }
        fn media_title(&self) -> Option<String> {
            self.media_title.lock().unwrap().clone()
        }
        fn media_info(&self) -> Option<MediaInfo> {
            None
        }
        fn stats(&self) -> Option<Stats> {
            self.stats.lock().unwrap().clone()
        }
        fn parse(&self, path: &str, _timeout_ms: i32) -> Result<MediaMeta, String> {
            self.parse_calls.lock().unwrap().push(path.to_string());
            Ok(MediaMeta::default())
        }
        fn record_start(&self, dir: &Path) -> Result<std::sync::Arc<super::Recording>, String> {
            let recording = std::sync::Arc::<super::Recording>::default();
            *self.recording.lock().unwrap() = Some((dir.to_path_buf(), recording.clone()));
            Ok(recording)
        }
        fn record_stop(&self) {
            self.record_stops.fetch_add(1, Ordering::AcqRel);
        }
        fn thumbnail(&self, _path: &str, _out: &Path, _fraction: f64, _width: u32) -> Result<(), String> {
            Ok(())
        }
        fn thumbnail_at(&self, path: &str, out: &Path, start: i64, width: u32, precise: bool) -> Result<(), String> {
            self.thumbnail_calls.lock().unwrap().push((path.to_string(), start, width, precise));
            if let Some(bytes) = self.thumbnail_bytes.lock().unwrap().as_ref() {
                std::fs::write(out, bytes).map_err(|e| e.to_string())?;
            }
            if *self.thumbnail_fail_at.lock().unwrap() == Some(start) {
                return Err("injected thumbnail failure after partial write".into());
            }
            Ok(())
        }
        fn browse(&self, _url: &str, _timeout_ms: i32) -> Result<Vec<BrowseEntry>, String> {
            Ok(Vec::new())
        }
        fn discovery_start(&self) -> bool {
            true
        }
        fn discovery_stop(&self) {
            self.discovery_stops.fetch_add(1, Ordering::AcqRel);
        }
        fn discovered(&self) -> Vec<Found> {
            Vec::new()
        }
    }

    #[test]
    fn lazy_engine_defers_player_until_open_and_forwards_pending_state() {
        let shared = Arc::new(MockEngine::default());
        let lazy = LazyEngine::new(shared.clone(), Settings::default());
        assert_eq!(shared.players.lock().unwrap().len(), 0);
        assert_eq!(lazy.state(), State::Idle);
        assert_eq!(lazy.time(), 0);
        assert_eq!(lazy.length(), 0);
        assert!(!lazy.has_video());

        let (tx, _rx) = std::sync::mpsc::channel();
        lazy.subscribe(tx);
        lazy.set_start_volume(72);
        lazy.set_volume(72);
        lazy.set_muted(true);
        lazy.set_rate(1.5);
        lazy.apply_settings(&Settings::default(), None, &[]);
        // None of those should materialize a libVLC player.
        assert_eq!(shared.players.lock().unwrap().len(), 0);
        assert_eq!(lazy.volume(), 72);
        assert!(lazy.muted());
        assert_eq!(lazy.rate(), 1.5);

        lazy.open("/movies/sample.mp4", &[], true, &[]).unwrap();
        let players = shared.players.lock().unwrap();
        assert_eq!(players.len(), 1);
        let p = &players[0];
        assert_eq!(p.start_volume.load(Ordering::Acquire), 72);
        assert_eq!(p.volume.load(Ordering::Acquire), 72);
        assert!(p.muted.load(Ordering::Acquire));
        assert_eq!(*p.rate.lock().unwrap(), 1.5);
        assert!(p.tx.lock().unwrap().is_some());
        assert_eq!(p.opened_uris.lock().unwrap().as_slice(), &["/movies/sample.mp4"]);
    }

    #[test]
    fn lazy_engine_shutdown_before_open_never_creates_player() {
        let shared = Arc::new(MockEngine::default());
        let lazy = LazyEngine::new(shared.clone(), Settings::default());
        let (tx, rx) = std::sync::mpsc::channel();
        lazy.subscribe(tx);
        lazy.shutdown();
        assert_eq!(shared.players.lock().unwrap().len(), 0);
        // Channel closed so pump_events exits cleanly.
        assert!(rx.recv().is_err());
        // Opening after shutdown is rejected without creating a player.
        assert!(lazy.open("/movies/sample.mp4", &[], true, &[]).is_err());
        assert_eq!(shared.players.lock().unwrap().len(), 0);
    }
}
