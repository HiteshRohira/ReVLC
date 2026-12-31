//! Media keys and the system's "now playing" display: Control Centre, the
//! Touch Bar and AirPods on macOS, the media flyout and headset buttons on
//! Windows. They keep working while ReVLC is in the background.
//!
//! [`changed`] is called wherever a window's state goes to its page. Most of
//! those calls only move the clock, which the system runs by itself, so
//! nothing is sent on unless what it shows has really changed. Tags and
//! covers are read on a thread of this module, started when something first
//! plays.
//!
//! Each platform has `load`, `show`, `clear` and `name_app` (`macos.rs`,
//! `windows.rs`), and sends what the user pressed to [`pressed`]. Linux has
//! none yet: its MPRIS would need a D-Bus service of its own.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use tauri::AppHandle;

use crate::engine::{MediaMeta, State};
use crate::{PlayerState, Session, Shared, container, library, meta, podcasts, previous_now, shared_of, toggle_pause_now};

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;
#[cfg(not(any(target_os = "macos", windows)))]
#[path = "none.rs"]
mod platform;

/// VLC's "short jump", for the skip buttons and their keys.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
const SKIP_SECONDS: i64 = 10;
/// Covers are shown small; larger ones are scaled down to this.
const COVER_SIZE: u32 = 512;
/// A cover file larger than this isn't worth reading.
const COVER_MAX_BYTES: u64 = 40 * 1024 * 1024;
/// How long a video plays before a frame is taken from it for its cover:
/// decoding one while it starts would hold it up.
const FRAME_AFTER: Duration = Duration::from_millis(2500);
/// How long nothing may be playing before the display is cleared, so going
/// from one item to the next doesn't blink.
const CLEAR_AFTER: Duration = Duration::from_millis(400);

/// What the user pressed, on the keyboard, headphones or in the system's controls.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub enum Press {
    Play,
    Pause,
    /// The one button of headphones, which Windows reports as Play or Pause.
    #[cfg_attr(windows, allow(dead_code))]
    Toggle,
    Stop,
    Next,
    Previous,
    /// Forwards, or backwards when negative, in ms.
    Skip(i64),
    /// To this point, in ms.
    Seek(i64),
}

/// One window's playback, as far as the system shows it.
#[derive(Clone, Debug)]
struct Status {
    label: String,
    uri: String,
    /// The queue's title for it.
    title: String,
    video: bool,
    playing: bool,
    /// Playback speed; 0 while the clock stands still (paused, or still opening).
    pace: f64,
    speed: f64,
    /// Where it was at `at`, in ms.
    position: i64,
    at: Instant,
    /// `None` for live streams.
    length: Option<i64>,
    seekable: bool,
    next: bool,
    previous: bool,
}

impl Status {
    /// Where it has got to by `now`, if nothing changed since.
    fn position_at(&self, now: Instant) -> i64 {
        self.position + (now.saturating_duration_since(self.at).as_millis() as f64 * self.pace) as i64
    }

    /// Whether the system has to be told that `self`, which it shows, is now `new`.
    fn differs(&self, new: &Status) -> bool {
        let same = self.label == new.label
            && self.uri == new.uri
            && self.title == new.title
            && (self.video, self.playing, self.seekable, self.next, self.previous)
                == (new.video, new.playing, new.seekable, new.next, new.previous)
            && (self.pace - new.pace).abs() < 0.001
            && (self.speed - new.speed).abs() < 0.001
            // Some files' length is an estimate that keeps shifting a little.
            && match (self.length, new.length) {
                (Some(a), Some(b)) => (a - b).abs() < 1000,
                (a, b) => a.is_none() && b.is_none(),
            };
        // libVLC's clock moves in steps, larger ones at speed; anything
        // beyond them is a seek, a loop, or a stream that stalled.
        let slack = 1000 + (new.speed * 500.0) as i64;
        !same
            // Without a length no position is shown.
            || new.length.is_some()
                && ((self.position_at(new.at) - new.position).abs() > slack
                    || platform::REFRESH.is_some_and(|every| new.pace > 0.0 && new.at.saturating_duration_since(self.at) >= every))
    }
}

/// What the platform displays.
#[derive(Clone)]
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
struct Now {
    status: Status,
    title: String,
    artist: Option<String>,
    album: Option<String>,
    /// A JPEG.
    cover: Option<Arc<Vec<u8>>>,
}

/// Which window the controls belong to: the last one that started playing.
/// Once it stops or closes they go to one still playing, else to one paused.
#[derive(Default)]
struct Turns {
    /// Windows with something open and whether it plays, in the order they
    /// last started.
    windows: Vec<(String, bool)>,
    owner: Option<String>,
}

impl Turns {
    /// Notes what `label` does now: playing, paused, or (`None`) neither.
    fn update(&mut self, label: &str, playing: Option<bool>) {
        let at = self.windows.iter().position(|(l, _)| l == label);
        match (at, playing) {
            (Some(i), Some(now)) if self.windows[i].1 == now || !now => self.windows[i].1 = now,
            (at, Some(true)) => {
                if let Some(i) = at {
                    self.windows.remove(i);
                }
                self.windows.push((label.to_string(), true));
                self.owner = Some(label.to_string());
            }
            // First seen paused: it hasn't played, so it's last in line.
            (_, Some(_)) => self.windows.insert(0, (label.to_string(), false)),
            (Some(i), None) => {
                self.windows.remove(i);
            }
            (None, None) => {}
        }
        if !self.owner.as_ref().is_some_and(|o| self.windows.iter().any(|(l, _)| l == o)) {
            let heir = self.windows.iter().rev().find(|(_, playing)| *playing).or(self.windows.last());
            self.owner = heir.map(|(l, _)| l.clone());
        }
    }
}

#[derive(Default)]
struct Desk {
    turns: Turns,
    /// What was last sent to the display.
    shown: Option<Status>,
    /// The display's thread, once something has played.
    display: Option<Sender<Option<Status>>>,
    presses: Option<Sender<Press>>,
}

struct Hub {
    app: AppHandle,
    desk: Mutex<Desk>,
}

static HUB: OnceLock<Hub> = OnceLock::new();

impl Hub {
    fn desk(&self) -> std::sync::MutexGuard<'_, Desk> {
        self.desk.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Called once the app exists. Costs nothing until something plays.
pub fn start(app: &AppHandle) {
    let _ = HUB.set(Hub { app: app.clone(), desk: Mutex::default() });
}

/// Tells the system who is playing, before any window is made.
pub fn name_app() {
    platform::name_app();
}

/// Whether the window plays (`Some(true)`), is paused, or neither.
fn activity(session: &Session, state: State) -> Option<bool> {
    use std::sync::atomic::Ordering::Acquire;
    match state {
        _ if session.closing.load(Acquire) => None,
        State::Playing | State::Buffering | State::Opening => Some(true),
        State::Paused => Some(false),
        // Just opened: libVLC reports Opening only once its input starts.
        State::Idle if session.active_playback.load(Acquire) => Some(true),
        _ => None,
    }
}

fn status(session: &Session, state: &PlayerState, playing: bool) -> Option<Status> {
    let playlist = session.playlist();
    let item = playlist.current.and_then(|i| playlist.items.get(i))?;
    let moving = state.state == State::Playing;
    let speed = f64::from(state.rate);
    Some(Status {
        label: session.label.clone(),
        uri: item.uri.clone(),
        title: item.title.clone(),
        video: state.has_video,
        playing,
        pace: if moving { speed } else { 0.0 },
        speed,
        position: state.time.max(0),
        at: Instant::now(),
        length: Some(state.length).filter(|&l| l > 0),
        seekable: state.seekable,
        // With one item, these make way for the skip buttons.
        next: playlist.items.len() > 1 && playlist.next_index(false).is_some(),
        previous: playlist.items.len() > 1,
    })
}

/// Notes a window's state, and updates the system's display if that changes it.
pub(crate) fn changed(session: &Session, state: &PlayerState) {
    let Some(hub) = HUB.get() else { return };
    let playing = activity(session, state.state);
    // Read before taking the desk, which nothing else is locked under.
    let status = playing.and_then(|p| status(session, state, p));
    let mut desk = hub.desk();
    let owner = desk.turns.owner.clone();
    desk.turns.update(&session.label, playing);
    if desk.turns.owner.as_deref() == Some(session.label.as_str()) {
        if let Some(status) = status
            && desk.shown.as_ref().is_none_or(|shown| shown.differs(&status))
        {
            desk.display(hub, Some(status));
        }
    } else if desk.turns.owner != owner {
        hand_over(hub, desk);
    }
}

/// Notes that a window has closed.
pub(crate) fn closed(label: &str) {
    let Some(hub) = HUB.get() else { return };
    let mut desk = hub.desk();
    let owner = desk.turns.owner.clone();
    desk.turns.update(label, None);
    if desk.turns.owner != owner {
        hand_over(hub, desk);
    }
}

/// The controls' window has stopped: shows the next one's playback, or nothing.
fn hand_over(hub: &Hub, mut desk: std::sync::MutexGuard<'_, Desk>) {
    match desk.turns.owner.clone() {
        None => desk.display(hub, None),
        Some(heir) => {
            // Off this thread: it can hold the session that stopped, and the
            // heir's may be busy.
            desk.shown = None;
            drop(desk);
            let app = hub.app.clone();
            thread::spawn(move || {
                if let Some(session) = shared_of(&app).and_then(|shared| shared.session(&heir)) {
                    changed(&session, &session.state());
                }
            });
        }
    }
}

impl Desk {
    fn display(&mut self, hub: &Hub, status: Option<Status>) {
        if status.is_none() && self.shown.is_none() {
            return;
        }
        self.shown = status.clone();
        let app = &hub.app;
        let display = self.display.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel();
            let app = app.clone();
            let _ = thread::Builder::new().name("now-playing".into()).spawn(move || run_display(&app, &rx));
            tx
        });
        let _ = display.send(status);
    }
}

/// Reads tags and covers for what's to be shown, and shows it.
fn run_display(app: &AppHandle, rx: &Receiver<Option<Status>>) {
    if let Err(e) = platform::load() {
        eprintln!("revlc: media keys and Now Playing aren't available: {e}");
        return;
    }
    let mut details: Option<Details> = None;
    let mut latest: Option<Status> = None;
    // When to take a frame for what plays.
    let mut frame_at: Option<Instant> = None;
    loop {
        let next = match frame_at {
            Some(at) => rx.recv_timeout(at.saturating_duration_since(Instant::now())),
            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let next = match next {
            Ok(next) => rx.try_iter().last().unwrap_or(next),
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {
                frame_at = None;
                if let (Some(status), Some(details)) = (&latest, &mut details) {
                    details.cover = video_frame(Path::new(&status.uri));
                    if details.cover.is_some() {
                        platform::show(app, details.now(status));
                    }
                }
                continue;
            }
        };
        let status = match next {
            Some(status) => status,
            None => match rx.recv_timeout(CLEAR_AFTER) {
                Ok(Some(status)) => status,
                Err(RecvTimeoutError::Disconnected) => return,
                Ok(None) | Err(RecvTimeoutError::Timeout) => {
                    (latest, details, frame_at) = (None, None, None);
                    platform::clear(app);
                    continue;
                }
            },
        };
        let known = details.as_ref().is_some_and(|d| d.uri == status.uri && (d.complete || status.pace == 0.0));
        if !known {
            let read = Details::read(app, &status);
            // A frame is only for videos on this computer with no artwork.
            let frame = read.video && read.cover.is_none() && !status.uri.contains("://");
            frame_at = frame.then(|| Instant::now() + FRAME_AFTER);
            details = Some(read);
        }
        if let Some(details) = &details {
            platform::show(app, details.now(&status));
        }
        latest = Some(status);
    }
}

/// What an item is called and looks like.
struct Details {
    uri: String,
    /// `None` keeps the queue's title.
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    cover: Option<Arc<Vec<u8>>>,
    video: bool,
    /// False when libVLC has to say, and it may not know yet.
    complete: bool,
}

impl Details {
    fn now(&self, status: &Status) -> Now {
        Now {
            title: self.title.clone().unwrap_or_else(|| status.title.clone()),
            artist: self.artist.clone(),
            album: self.album.clone(),
            cover: self.cover.clone(),
            status: status.clone(),
        }
    }

    fn read(app: &AppHandle, status: &Status) -> Details {
        let path = (!status.uri.contains("://")).then(|| Path::new(&status.uri)).filter(|p| p.is_file());
        // By its name too: a video opens before its picture does.
        let video = status.video || path.is_some_and(library::is_video);
        let Some(shared) = shared_of(app) else {
            return Details { uri: status.uri.clone(), title: None, artist: None, album: None, cover: None, video, complete: false };
        };
        if let Some(episode) = episode(&shared, &status.uri) {
            let cover = episode.artwork.and_then(|file| load_cover(&file));
            return Details { uri: status.uri.clone(), title: given(episode.title), artist: given(episode.show), album: None, cover, video, complete: true };
        }
        let tags = path.and_then(|p| file_tags(&shared, p));
        let (tags, complete) = match tags {
            Some(tags) => (tags, true),
            // Streams, and files only libVLC can read.
            None => (shared.session(&status.label).map(|s| engine_tags(&s)).unwrap_or_default(), status.pace > 0.0),
        };
        let named = names(path, video, &tags);
        let cover = path.and_then(|p| covers(&shared, p, video, &tags).iter().find_map(|c| load_cover(c)));
        Details { uri: status.uri.clone(), title: named.0, artist: named.1, album: named.2, cover, video, complete }
    }
}

/// An item's title, artist and cover, for the mini player to show.
#[derive(serde::Serialize)]
pub struct Card {
    title: String,
    artist: Option<String>,
    /// A file the page may load.
    cover: Option<PathBuf>,
}

/// What the window plays, or played last. Reads files.
pub(crate) fn card(session: &Session) -> Option<Card> {
    let item = {
        let playlist = session.playlist();
        playlist.current.and_then(|i| playlist.items.get(i)).cloned()?
    };
    if let Some(episode) = episode(session, &item.uri) {
        return Some(Card { title: episode.title, artist: given(episode.show), cover: episode.artwork });
    }
    let path = (!item.uri.contains("://")).then(|| Path::new(&item.uri)).filter(|p| p.is_file());
    let video = path.is_some_and(library::is_video);
    let tags = path.and_then(|p| file_tags(session, p)).unwrap_or_else(|| engine_tags(session));
    let (title, artist, _) = names(path, video, &tags);
    let cover = path.and_then(|p| {
        covers(session, p, video, &tags).into_iter().find_map(|source| {
            // The page can only load pictures from this folder.
            if source.starts_with(&session.thumbs_dir) {
                return source.is_file().then_some(source);
            }
            let copy = meta::art_cache_path(&session.thumbs_dir, &source);
            (copy.is_file() || (small_enough(&source) && meta::resize_art(&source, &copy, COVER_SIZE).is_ok())).then_some(copy)
        })
    });
    Some(Card { title: title.unwrap_or_default(), artist, cover })
}

/// A podcast's episode goes by what its feed says: the file's own tags often
/// have other names, or none.
fn episode(shared: &Shared, uri: &str) -> Option<podcasts::Playing> {
    container::source::is_http(uri).then(|| podcasts::episode(shared, uri)).flatten()
}

fn given(text: String) -> Option<String> {
    Some(text).filter(|t| !t.trim().is_empty())
}

fn small_enough(picture: &Path) -> bool {
    std::fs::metadata(picture).is_ok_and(|m| m.len() <= COVER_MAX_BYTES)
}

fn file_tags(shared: &Shared, path: &Path) -> Option<MediaMeta> {
    let cached = shared.meta.lock().unwrap_or_else(|e| e.into_inner()).get(&path.to_string_lossy()).cloned();
    cached.or_else(|| container::parse_metadata(path, &shared.embedded_art_dir))
}

/// The tags libVLC found in what the window plays.
fn engine_tags(session: &Session) -> MediaMeta {
    let info = session.engine.media_info().unwrap_or_default();
    let get = |field: &str| info.meta.iter().find(|(f, _)| *f == field).map(|(_, v)| v.clone());
    MediaMeta { artist: get("Artist"), album: get("Album"), album_artist: get("Album artist"), show: get("Show name"), ..Default::default() }
}

/// The title, artist and album to show. A video's show and season stand in
/// for its artist and album, as the system's own players do it.
fn names(path: Option<&Path>, video: bool, tags: &MediaMeta) -> (Option<String>, Option<String>, Option<String>) {
    let file = path.and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let title = tags.title.clone().filter(|t| *t != file && !t.trim().is_empty());
    let artist = tags.artist.clone().or_else(|| tags.album_artist.clone());
    let Some(path) = path else { return (title, artist, tags.album.clone()) };
    if !video {
        let stem = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        return (Some(title.unwrap_or_else(|| meta::parse_track_name(&stem).1)), artist, tags.album.clone());
    }
    let name = meta::parse_path(path);
    let season = tags.season.or(name.season).map(|s| format!("Season {s}"));
    let title = title.filter(|t| !meta::is_release_name(t)).unwrap_or(name.title);
    let title = Some(title).filter(|t| !t.is_empty());
    match tags.show.clone().or(name.show) {
        Some(show) => (title, Some(show), season),
        None => (title, artist, tags.album.clone()),
    }
}

/// Where a cover for `path` may be, best first.
fn covers(shared: &Shared, path: &Path, video: bool, tags: &MediaMeta) -> Vec<PathBuf> {
    let mut images = meta::Images::default();
    let inside = tags.artwork.clone().map(PathBuf::from);
    if !video {
        return [inside, images.album_cover(path)].into_iter().flatten().collect();
    }
    let uri = path.to_string_lossy();
    let thumbs = {
        let history = shared.history();
        [history.library_thumb_path(&uri), history.thumb_path(&uri)]
    };
    [images.file_poster(path), inside, images.group_poster(path)].into_iter().flatten().chain(thumbs).collect()
}

/// The covers used last, ready for the system: an album's tracks share one,
/// and a large picture takes a while to shrink.
type CoverKey = (PathBuf, u64, Option<SystemTime>);

type Covers = VecDeque<(CoverKey, Arc<Vec<u8>>)>;

fn cover_cache() -> std::sync::MutexGuard<'static, Covers> {
    static CACHE: Mutex<Covers> = Mutex::new(VecDeque::new());
    CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

/// A picture file as a JPEG small enough for the system's controls.
fn load_cover(path: &Path) -> Option<Arc<Vec<u8>>> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > COVER_MAX_BYTES {
        return None;
    }
    let key: CoverKey = (path.to_path_buf(), meta.len(), meta.modified().ok());
    {
        let mut cache = cover_cache();
        if let Some(pos) = cache.iter().position(|(k, _)| *k == key) {
            let entry = cache.remove(pos).unwrap();
            let arc = entry.1.clone();
            cache.push_back(entry);
            return Some(arc);
        }
    }
    let arc = encoded_cover(path)?;
    {
        let mut cache = cover_cache();
        if cache.len() >= 16 {
            cache.pop_front();
        }
        cache.push_back((key, arc.clone()));
    }
    Some(arc)
}

fn encoded_cover(path: &Path) -> Option<Arc<Vec<u8>>> {
    let image = image::load_from_memory(&std::fs::read(path).ok()?).ok()?;
    let image = if image.width().max(image.height()) > COVER_SIZE { image.thumbnail(COVER_SIZE, COVER_SIZE) } else { image };
    let mut jpeg = Vec::new();
    image.to_rgb8().write_to(&mut std::io::Cursor::new(&mut jpeg), image::ImageFormat::Jpeg).ok()?;
    Some(Arc::new(jpeg))
}

/// A frame from a third of the way in, like the library's thumbnails.
fn video_frame(path: &Path) -> Option<Arc<Vec<u8>>> {
    #[cfg(any(target_os = "macos", windows))]
    {
        let out = std::env::temp_dir().join(format!("revlc-now-playing-{}.jpg", std::process::id()));
        let cover = crate::preview::extract_thumbnail(path, &out, 0.3, COVER_SIZE).ok().and_then(|()| encoded_cover(&out));
        let _ = std::fs::remove_file(&out);
        cover
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = path;
        None
    }
}

/// Handles a press in the system's controls. Returns at once: the system
/// calls this on a thread that mustn't wait for libVLC.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
fn pressed(press: Press) {
    let Some(hub) = HUB.get() else { return };
    let mut desk = hub.desk();
    let presses = desk.presses.get_or_insert_with(|| {
        let (tx, rx) = mpsc::channel::<Press>();
        let app = hub.app.clone();
        // One at a time, in the order they were pressed.
        let _ = thread::Builder::new().name("media-keys".into()).spawn(move || {
            for press in rx {
                run_press(&app, press);
            }
        });
        tx
    });
    let _ = presses.send(press);
}

fn run_press(app: &AppHandle, press: Press) {
    let Some(shared) = shared_of(app) else { return };
    let owner = HUB.get().and_then(|hub| hub.desk().turns.owner.clone());
    // With nothing playing, Play starts the queue of the window used last again.
    let Some(session) = owner.and_then(|label| shared.session(&label)).or_else(|| shared.target_session()) else { return };
    if let Err(e) = apply(&session, press) {
        // The end of the queue, or a file that's gone: the window says so.
        session.notice("info", e);
    }
}

fn apply(session: &Session, press: Press) -> Result<(), String> {
    let state = session.engine.state();
    let playing = matches!(state, State::Playing | State::Buffering | State::Opening);
    match press {
        Press::Play if playing => {}
        Press::Pause if !playing => {}
        Press::Play | Press::Pause | Press::Toggle => return toggle_pause_now(session),
        Press::Stop => session.stop(),
        Press::Next => return session.advance(false),
        Press::Previous => return previous_now(session),
        Press::Skip(by) => {
            let length = session.engine.length();
            let to = session.time_or_target() + by;
            seek(session, if length > 0 { to.min(length - 500) } else { to }, "skip");
        }
        Press::Seek(to) => seek(session, to, "jump"),
    }
    Ok(())
}

fn seek(session: &Session, to: i64, kind: &'static str) {
    if session.engine.seekable() {
        session.seeking(to, kind);
        session.engine.set_time(to);
        session.emit_state();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(position: i64) -> Status {
        Status {
            label: "main".into(),
            uri: "/m/a.mkv".into(),
            title: "a".into(),
            video: true,
            playing: true,
            pace: 1.0,
            speed: 1.0,
            position,
            at: Instant::now(),
            length: Some(600_000),
            seekable: true,
            next: false,
            previous: false,
        }
    }

    #[test]
    fn only_real_changes_reach_the_system() {
        let shown = status(10_000);
        let later = |ms: i64, change: fn(&mut Status)| {
            let mut s = status(10_000 + ms);
            s.at = shown.at + Duration::from_millis(ms as u64);
            change(&mut s);
            shown.differs(&s)
        };
        assert!(!later(3_000, |_| {}), "the clock running");
        assert!(!later(3_000, |s| s.position -= 400), "libVLC's clock moves in steps");
        assert!(!later(3_000, |s| s.length = Some(600_400)), "an estimated length settling");
        assert!(later(3_000, |s| s.position += 5_000), "a seek");
        assert!(later(3_000, |s| s.position = 0), "a loop");
        assert!(later(3_000, |s| (s.speed, s.pace) = (2.0, 2.0)), "a speed change");
        assert!(later(3_000, |s| (s.playing, s.pace) = (false, 0.0)), "a pause");
        assert!(later(3_000, |s| s.uri = "/m/b.mkv".into()), "another item");
        assert!(later(3_000, |s| s.length = None), "a length lost");
        let live = Status { length: None, ..status(10_000) };
        let stalled = Status { at: live.at + Duration::from_secs(9), ..live.clone() };
        assert!(!live.differs(&stalled), "a live stream's clock isn't shown");
    }

    #[test]
    fn the_last_window_to_play_has_the_controls() {
        let mut turns = Turns::default();
        let mut owner = |label: &str, playing| {
            turns.update(label, playing);
            turns.owner.clone().unwrap_or_default()
        };
        assert_eq!(owner("a", Some(true)), "a");
        assert_eq!(owner("b", Some(true)), "b");
        assert_eq!(owner("a", Some(true)), "b", "still playing isn't starting again");
        assert_eq!(owner("b", Some(false)), "b", "paused, it can be played again");
        assert_eq!(owner("a", Some(false)), "b");
        assert_eq!(owner("a", Some(true)), "a");
        assert_eq!(owner("c", Some(true)), "c");
        assert_eq!(owner("c", None), "a", "to the one still playing, not the paused one");
        assert_eq!(owner("a", None), "b");
        assert_eq!(owner("b", None), "");
    }

    #[test]
    fn names_come_from_tags_then_the_file_name() {
        let named = |path: &str, video, tags: MediaMeta| names(Some(Path::new(path)), video, &tags);
        let some = |s: &str| Some(s.to_string());
        let tagged = MediaMeta { title: some("Angel"), artist: some("Massive Attack"), album: some("Mezzanine"), ..Default::default() };
        assert_eq!(named("/m/01 x.flac", false, tagged), (some("Angel"), some("Massive Attack"), some("Mezzanine")));
        assert_eq!(named("/m/03 - Teardrop.flac", false, MediaMeta::default()), (some("Teardrop"), None, None));
        let (title, show, season) = named("/tv/Severance/Season 1/Severance.S01E02.Half.Loop.1080p.mkv", true, MediaMeta::default());
        assert_eq!((title, show, season), (some("Half Loop"), some("Severance"), some("Season 1")));
    }
}
