//! Recording what's playing, like VLC's Record button: libVLC writes the
//! media's own data to a file, without converting it. It goes to a hidden
//! folder next to where it's saved, and gets its name when it's complete.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{TryRecvError, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::container;
use crate::convert::files;
use crate::engine::{Engine, Recording, State};
use crate::{Player, Res, Session, failure, off_main, unix_ms};

const FOLDER: &str = ".revlc-recording-";
/// Recording ends while there's still this much space.
const SPARE_SPACE: u64 = 100_000_000;
/// libVLC holds back the start of a recording, to know all its tracks, for
/// up to 30 s or 20 MB. No file after this long means it can't be recorded.
const FILE_WITHIN: Duration = Duration::from_secs(45);
// The waits when a recording ends, each longer than the one before, as it
// waits for that. libVLC says when it's over, unless it never got to it or
// what was playing ended just before; after SAID_WITHIN the file is saved
// anyway. A closing window waits for that before its player is taken down,
// which can need the main thread. The quit, on the main thread, waits last.
const SAID_WITHIN: Duration = if cfg!(test) { Duration::from_millis(300) } else { Duration::from_secs(3) };
const WINDOW_WAITS: Duration = Duration::from_secs(4);
const QUIT_WAITS: Duration = Duration::from_secs(5);
/// How far libVLC reads ahead of what's on screen, on top of its caching:
/// what it records is that.
const READ_AHEAD_MS: i64 = 400;
/// That isn't exact, so a keyframe this close to it may have been read already.
const UNSURE_MS: i64 = 600;
/// A recording may be empty if it's this small, or stopped while it was
/// still waiting for a keyframe. Others are kept without looking.
const EMPTY_BELOW: u64 = 64 * 1024;

/// A window's recording.
#[derive(Default)]
pub struct Recorder {
    now: Mutex<Option<Now>>,
}

struct Now {
    /// The media it's of, and libVLC's folder for it.
    generation: u64,
    dir: PathBuf,
    /// Whether it's still going; kept afterwards for `dir`, which has to
    /// stay the same for as long as the media is open.
    on: bool,
    /// When it was asked to end.
    stopping: Option<Instant>,
}

/// The folders of recordings that aren't saved yet, in any window.
static UNSAVED: (Mutex<Vec<PathBuf>>, Condvar) = (Mutex::new(Vec::new()), Condvar::new());

/// Waits for recordings to be saved, as the app quits.
pub fn wait_saved() {
    let unsaved = UNSAVED.0.lock().unwrap_or_else(|e| e.into_inner());
    let _ = UNSAVED.1.wait_timeout_while(unsaved, QUIT_WAITS, |dirs| !dirs.is_empty());
}

/// Asks for a window's recording to end, if there is one. Doesn't wait.
pub fn stop(session: &Session) {
    if let Some(now) = session.recorder.now().as_mut() {
        now.stopping.get_or_insert_with(Instant::now);
    }
    session.engine.record_stop();
}

/// Ends the recording of a window that's closing, and waits for it to be saved.
pub fn finish(session: &Session) {
    stop(session);
    let Some(dir) = session.recorder.now().as_ref().map(|n| n.dir.clone()) else { return };
    let unsaved = UNSAVED.0.lock().unwrap_or_else(|e| e.into_inner());
    let _ = UNSAVED.1.wait_timeout_while(unsaved, WINDOW_WAITS, |dirs| dirs.contains(&dir));
}

/// Starts recording, or ends the recording there is.
#[tauri::command]
pub async fn record_toggle(app: tauri::AppHandle, player: Player) -> Res {
    let videos = files::videos(&app)?;
    let session = player.core()?.clone();
    off_main(player, move |core| {
        if core.recorder.is_on() {
            stop(core);
            return Ok(());
        }
        let folder = Some(core.settings().record_path.clone()).filter(|p| !p.is_empty()).map_or(videos, PathBuf::from);
        start(&session, folder)
    })
    .await?
}

impl Recorder {
    fn now(&self) -> MutexGuard<'_, Option<Now>> {
        self.now.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn is_on(&self) -> bool {
        self.now().as_ref().is_some_and(|n| n.on)
    }
}

/// Tells the window whether it's recording, and since when: not yet while
/// `since` is `None`.
fn show(session: &Session, on: bool, since: Option<u64>) {
    session.emit("record://state", serde_json::json!({ "on": on, "since": since }));
}

pub fn start(session: &Arc<Session>, folder: PathBuf) -> Res {
    if !matches!(session.engine.state(), State::Playing | State::Paused | State::Buffering) {
        return Err("Play something to record it".into());
    }
    files::check_folder(&folder)?;
    if files::free_space(&folder).is_some_and(|free| free < SPARE_SPACE) {
        return Err(format!("There isn't enough space to record in {}", folder.display()));
    }
    recover(&folder);
    let title = files::safe_name(crate::convert::stem_of(&session.current_title()));
    let mut now = session.recorder.now();
    if now.as_ref().is_some_and(|n| n.on) {
        return Ok(());
    }
    let generation = session.engine.generation();
    let dir = now
        .take()
        .filter(|n| n.generation == generation)
        .map_or_else(|| folder.join(format!("{FOLDER}{}", uuid::Uuid::new_v4().simple())), |n| n.dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Can't record in {}: {e}", dir.parent().unwrap_or(&dir).display()))?;
    let kept = made(&dir, &[]).into_iter().map(|(_, path)| path).collect();
    let work = Work { generation, uri: session.current_uri(), from: session.engine.time(), dir, kept, folder, title };
    UNSAVED.0.lock().unwrap_or_else(|e| e.into_inner()).push(work.dir.clone());
    let recording = session.engine.record_start(&work.dir).inspect_err(|_| {
        let _ = std::fs::remove_dir(&work.dir);
        saved(&work.dir);
    })?;
    *now = Some(Now { generation, dir: work.dir.clone(), on: true, stopping: None });
    drop(now);
    show(session, true, None);
    let session = session.clone();
    std::thread::spawn(move || {
        follow(&session, &recording, &work);
        saved(&work.dir);
    });
    Ok(())
}

/// Takes `dir` off the ones to wait for: once, as the same media's next
/// recording may already be there.
fn saved(dir: &Path) {
    let mut unsaved = UNSAVED.0.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = unsaved.iter().position(|d| d == dir) {
        unsaved.remove(n);
    }
    drop(unsaved);
    UNSAVED.1.notify_all();
}

/// One recording.
struct Work {
    generation: u64,
    uri: Option<String>,
    /// Where the video was, in ms.
    from: i64,
    /// libVLC's hidden folder, and what's in it from before: recordings that
    /// couldn't be moved.
    dir: PathBuf,
    kept: Vec<PathBuf>,
    /// Where it's to be saved.
    folder: PathBuf,
    title: String,
}

/// Where in the video the recording begins, on screen: libVLC leaves out
/// what comes before the first keyframe it reads. `None` when that's at
/// once, or can't be told. Rather too late than too early: a file that's
/// there sooner says so itself.
fn begins(uri: &str, from: i64, caching: i64) -> Option<i64> {
    let media = container::index_video_uri(uri).ok()?;
    first_unread(media.video_tracks.first()?.keyframes.iter().map(|k| k.pts_ms), from, caching)
}

fn first_unread(mut keyframes: impl Iterator<Item = i64>, from: i64, caching: i64) -> Option<i64> {
    let ahead = caching + READ_AHEAD_MS;
    keyframes.find(|&at| at >= from + ahead + UNSURE_MS).map(|at| at - ahead)
}

/// Waits for the recording to end, however it does, then saves it.
fn follow(session: &Session, recording: &Recording, work: &Work) {
    let Work { dir, folder, .. } = work;
    let started = Instant::now();
    let name = format!("revlc-record-{}-{}", stamp(&local_time()), work.title);
    let mut problem = None;
    // Not known yet, or where the video has to be for it to have begun.
    let (tell, told) = channel();
    let mut begins_at = None;
    let mut begun = false;
    let mut ending: Option<Instant> = None;
    let (uri, from) = (work.uri.clone(), work.from);
    let settings = session.settings();
    let caching = if uri.as_deref().is_some_and(|uri| failure::kind(uri) == "link") { settings.network_caching } else { settings.file_caching };
    drop(settings);
    std::thread::spawn(move || {
        let _ = tell.send(begins(&uri?, from, caching));
        Some(())
    });
    let left = |ending: Option<Instant>| ending.map_or(SAID_WITHIN, |at| SAID_WITHIN.saturating_sub(at.elapsed()));
    while !recording.over(left(ending).min(Duration::from_millis(250))) {
        let state = session.engine.state();
        let file = !made(dir, &work.kept).is_empty();
        if !begun {
            match told.try_recv() {
                Ok(at) => begins_at = Some(at.unwrap_or(i64::MIN)),
                Err(TryRecvError::Disconnected) if begins_at.is_none() => begins_at = Some(i64::MIN),
                Err(_) => {}
            }
            begun = file || begins_at.is_some_and(|at| session.engine.time() >= at);
            if begun {
                show(session, true, Some(unix_ms()));
            }
        }
        // What was recorded is gone, or it was asked to end: if libVLC
        // doesn't say it's over, it won't any more.
        let playing = matches!(state, State::Opening | State::Buffering | State::Playing | State::Paused);
        let stopping = session.recorder.now().as_ref().and_then(|n| n.stopping);
        if stopping.is_some() || !playing || session.engine.generation() != work.generation {
            ending = ending.or(stopping).or_else(|| Some(Instant::now()));
            if left(ending).is_zero() {
                session.engine.record_stop();
                break;
            }
            continue;
        }
        ending = None;
        problem = if files::free_space(dir).is_some_and(|free| free < SPARE_SPACE / 2) {
            Some("The disk is full, so the recording stopped")
        } else if started.elapsed() > FILE_WITHIN && state == State::Playing && !file {
            Some("This can't be recorded")
        } else {
            None
        };
        if problem.is_some() {
            stop(session);
        }
    }
    // Stopped before the first keyframe. One stopped at once can be over
    // before it's known where that is.
    let waiting = !begun && begins_at.or_else(|| told.recv_timeout(Duration::from_millis(500)).ok().flatten()).is_some();
    let result = save(work, &name);
    let stopped = session.recorder.now().as_ref().is_some_and(|n| n.stopping.is_some());
    let plays_on = session.engine.generation() == work.generation && !matches!(session.engine.state(), State::Ended | State::Stopped | State::Error);
    if let Some(now) = session.recorder.now().as_mut() {
        now.on = false;
    }
    show(session, false, None);
    if let Some(problem) = problem {
        session.notice("error", problem);
    }
    match result {
        Some(Ok(path)) if is_empty(&*session.engine, &path, waiting) => {
            let _ = std::fs::remove_file(&path);
            session.notice("error", "Nothing was recorded: it was stopped before the recording could begin. This video can only be recorded from certain points.");
        }
        Some(Ok(path)) => session.notice("info", format!("Recording saved: {} in {}", name_of(&path), name_of(path.parent().unwrap_or(folder)))),
        Some(Err(e)) => {
            eprintln!("revlc: moving a recording failed: {e}");
            session.notice("error", format!("The recording couldn't be moved to its folder, so it's in {}.", dir.display()));
        }
        None if problem.is_some() => {}
        None if stopped && started.elapsed() < Duration::from_secs(5) => session.notice("error", "Nothing was recorded: it was stopped too soon"),
        None if !stopped && !plays_on => session.notice("error", "Nothing was recorded: what was playing ended before the recording could begin"),
        None => session.notice("error", "This can't be recorded"),
    }
}

/// Gives the recording its name, in the folder it's for or, if it can't go
/// there, next to the hidden one. It's left where it is if neither works.
fn save(work: &Work, name: &str) -> Option<Result<PathBuf, String>> {
    let Work { dir, kept, folder, .. } = work;
    let result = made(dir, kept).pop().map(|(_, file)| {
        let place = |folder: &Path| files::place(&file, folder, name, &extension(&file));
        place(folder).or_else(|e| dir.parent().filter(|p| p != folder).map_or(Err(e), place))
    });
    if !matches!(result, Some(Err(_))) {
        for (_, file) in list(dir).into_iter().filter(|(_, file)| !kept.contains(file)) {
            let _ = std::fs::remove_file(file);
        }
        // Stays if something from before is in it.
        let _ = std::fs::remove_dir(dir);
    }
    result
}

/// Whether a recording of a video has no picture: it was stopped before the
/// first keyframe, while it was still `waiting` or just about to begin. The
/// sound begins at once, so there's some of that, with an empty video track or
/// with none at all. Not every format of sound says how long it is.
fn is_empty(engine: &dyn Engine, path: &Path, waiting: bool) -> bool {
    if !waiting && path.metadata().is_ok_and(|m| m.len() >= EMPTY_BELOW) {
        return false;
    }
    if let Ok(media) = container::index_video(path)
        && !media.video_tracks.is_empty()
    {
        return media.video_tracks.iter().all(|t| t.keyframes.is_empty());
    }
    engine.inspect(&path.to_string_lossy(), &[], 1000, &|| false).is_ok_and(|(length, tracks)| {
        let video = tracks.iter().any(|t| t.kind == "video");
        if video { length == 0 } else { waiting }
    })
}

fn extension(file: &Path) -> String {
    file.extension().map_or_else(|| "ts".into(), |e| e.to_string_lossy().into_owned())
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

/// The files in `dir` and their sizes, the biggest last.
fn list(dir: &Path) -> Vec<(u64, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    // The path's own size: Windows' folder lists don't have that of a file
    // that's still being written.
    let mut files: Vec<_> = entries.flatten().filter_map(|e| Some((e.path().metadata().ok().filter(|m| m.is_file())?.len(), e.path()))).collect();
    files.sort();
    files
}

/// The recordings in libVLC's folder apart from those `kept` in it, the
/// biggest last. A container it tried first can leave an empty file.
fn made(dir: &Path, kept: &[PathBuf]) -> Vec<(u64, PathBuf)> {
    list(dir).into_iter().filter(|(size, file)| *size > 0 && !kept.contains(file)).collect()
}

/// Brings back recordings that a crash or a power cut left hidden, or that
/// couldn't be moved. Only old ones: another copy of ReVLC may be recording.
fn recover(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for dir in entries.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(FOLDER)).map(|e| e.path()) {
        // One of this copy's, which can be paused for as long as it likes.
        if UNSAVED.0.lock().unwrap_or_else(|e| e.into_inner()).contains(&dir) {
            continue;
        }
        let files = made(&dir, &[]);
        let old = |path: &Path| path.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > Duration::from_secs(600)));
        if !old(&dir) && files.is_empty() || !files.iter().all(|(_, file)| old(file)) {
            continue;
        }
        let back = files.iter().all(|(_, file)| {
            files::place(file, folder, &recovered_name(file), &extension(file)).is_ok()
        });
        if back {
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

/// The name for a recovered recording: libVLC's own without the title, which
/// can be an address with a password in it.
fn recovered_name(file: &Path) -> String {
    let stem = file.file_stem().unwrap_or_default().to_string_lossy();
    let time = stem.strip_prefix("vlc-record-").and_then(|s| s.get(..stamp(&[0; 6]).len()));
    match time.filter(|t| t.bytes().all(|b| b.is_ascii_digit() || b"-hms".contains(&b))) {
        Some(time) => format!("revlc-record-{time}"),
        None => "revlc-record".into(),
    }
}

/// Year, month, day, hour, minute and second where the user is.
type Clock = [i32; 6];

/// The way VLC writes it in its recordings' names.
fn stamp([year, month, day, hour, minute, second]: &Clock) -> String {
    format!("{year:04}-{month:02}-{day:02}-{hour:02}h{minute:02}m{second:02}s")
}

#[cfg(unix)]
fn local_time() -> Clock {
    let now = (unix_ms() / 1000) as libc::time_t;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: localtime_r only writes to `tm`, for which zeros are valid.
    let tm = unsafe {
        libc::localtime_r(&now, tm.as_mut_ptr());
        tm.assume_init()
    };
    [tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec]
}

#[cfg(windows)]
fn local_time() -> Clock {
    // SAFETY: GetLocalTime only writes to the struct, for which zeros are valid.
    let t = unsafe {
        let mut t = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        t
    };
    [t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond].map(i32::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recordings_are_named_by_time() {
        assert_eq!(stamp(&[2026, 1, 2, 3, 4, 5]), "2026-01-02-03h04m05s");
        assert!(local_time()[0] >= 2026);
    }

    #[test]
    fn a_recording_begins_at_a_keyframe_that_cannot_have_been_read() {
        let begins = |from, caching| first_unread([0, 10_400, 20_800].into_iter(), from, caching);
        assert_eq!(begins(1_000, 1_000), Some(9_000));
        // Just about to be read, or already: the one after it is certain.
        assert_eq!(begins(8_950, 1_000), Some(19_400));
        assert_eq!(begins(6_000, 5_000), Some(15_400));
        assert_eq!(begins(20_000, 1_000), None);
    }

    #[test]
    fn a_recording_is_over_once() {
        let r = Recording::default();
        assert!(!r.over(Duration::ZERO));
        r.report(true);
        assert!(!r.over(Duration::ZERO));
        r.report(false);
        r.report(true);
        assert!(r.over(Duration::ZERO));
    }

    #[test]
    fn brings_back_what_a_crash_left() {
        let folder = std::env::temp_dir().join(format!("revlc-recover-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        for (dir, age) in [("old", 3600), ("new", 1)] {
            let dir = folder.join(format!("{FOLDER}{dir}"));
            std::fs::create_dir_all(&dir).unwrap();
            let file = std::fs::File::create(dir.join("vlc-record-2026-01-02-03h04m05s-rtsp___me_secret@cam-.ts")).unwrap();
            std::io::Write::write_all(&mut &file, b"data").unwrap();
            file.set_modified(std::time::SystemTime::now() - Duration::from_secs(age)).unwrap();
        }
        recover(&folder);
        let mut left: Vec<_> = std::fs::read_dir(&folder).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, [".revlc-recording-new", "revlc-record-2026-01-02-03h04m05s.ts"]);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
