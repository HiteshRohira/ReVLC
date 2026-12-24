//! Recording what's playing, like VLC's Record button: libVLC writes the
//! media's own data to a file, without converting it. It goes to a hidden
//! folder next to where it's saved, and gets its name when it's complete.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use tauri::Manager;

use crate::convert::files;
use crate::engine::{Recording, State};
use crate::{Player, Res, Session, off_main, unix_ms};

const FOLDER: &str = ".revlc-recording-";
/// Recording ends while there's still this much space.
const SPARE_SPACE: u64 = 100_000_000;
/// libVLC holds back the start of a recording, to know all its tracks, for
/// up to 30 s or 20 MB. No file after this long means it can't be recorded.
const FILE_WITHIN: Duration = Duration::from_secs(45);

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
}

/// How many recordings aren't saved yet, in any window.
static UNSAVED: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

/// Waits for recordings to be saved, as the app quits.
pub fn wait_saved(at_most: Duration) {
    let unsaved = UNSAVED.0.lock().unwrap_or_else(|e| e.into_inner());
    let _ = UNSAVED.1.wait_timeout_while(unsaved, at_most, |n| *n > 0);
}

/// Starts recording, or ends the recording there is.
#[tauri::command]
pub async fn record_toggle(app: tauri::AppHandle, player: Player) -> Res {
    let videos = app.path().video_dir().or_else(|_| app.path().home_dir()).map_err(|e| e.to_string())?;
    let session = player.core()?.clone();
    off_main(player, move |core| {
        if core.recorder.is_on() {
            core.engine.record_stop();
            return Ok(());
        }
        let folder = Some(core.settings().record_path.clone()).filter(|p| !p.is_empty()).map_or(videos, PathBuf::from);
        start(&session, folder)
    })
    .await?
}

impl Recorder {
    fn is_on(&self) -> bool {
        self.now.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|n| n.on)
    }
}

fn start(session: &Arc<Session>, folder: PathBuf) -> Res {
    if !matches!(session.engine.state(), State::Playing | State::Paused | State::Buffering) {
        return Err("Play something to record it".into());
    }
    files::check_folder(&folder)?;
    if files::free_space(&folder).is_some_and(|free| free < SPARE_SPACE) {
        return Err(format!("There isn't enough space to record in {}", folder.display()));
    }
    recover(&folder);
    let title = files::safe_name(crate::convert::stem_of(&session.current_title()));
    let mut now = session.recorder.now.lock().unwrap_or_else(|e| e.into_inner());
    if now.as_ref().is_some_and(|n| n.on) {
        return Ok(());
    }
    let generation = session.engine.generation();
    let dir = now
        .take()
        .filter(|n| n.generation == generation)
        .map_or_else(|| folder.join(format!("{FOLDER}{}", uuid::Uuid::new_v4().simple())), |n| n.dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("Can't record in {}: {e}", folder.display()))?;
    let recording = session.engine.record_start(&dir).inspect_err(|_| {
        let _ = std::fs::remove_dir(&dir);
    })?;
    *now = Some(Now { generation, dir: dir.clone(), on: true });
    drop(now);
    *UNSAVED.0.lock().unwrap_or_else(|e| e.into_inner()) += 1;
    session.emit("record://state", serde_json::json!({ "since": unix_ms() }));
    let session = session.clone();
    std::thread::spawn(move || {
        follow(&session, &recording, &dir, &title);
        *UNSAVED.0.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        UNSAVED.1.notify_all();
    });
    Ok(())
}

/// Waits for the recording to end, however it does, then saves it.
fn follow(session: &Session, recording: &Recording, dir: &Path, title: &str) {
    let started = Instant::now();
    let name = format!("revlc-record-{}-{title}", stamp(&local_time()));
    let mut problem = None;
    while !recording.over(Duration::from_secs(1)) {
        if problem.is_some() {
            continue;
        }
        problem = if files::free_space(dir).is_some_and(|free| free < SPARE_SPACE / 2) {
            Some("The disk is full, so the recording stopped")
        } else if started.elapsed() > FILE_WITHIN && session.engine.state() == State::Playing && biggest(dir).is_none() {
            Some("This can't be recorded")
        } else {
            None
        };
        if problem.is_some() {
            session.engine.record_stop();
        }
    }
    // Next to the hidden folder, wherever the setting points by now.
    let folder = dir.parent().unwrap_or(dir);
    let saved = biggest(dir).map(|file| {
        let ext = file.extension().map_or_else(|| "ts".into(), |e| e.to_string_lossy().into_owned());
        files::place(&file, folder, &name, &ext)
    });
    // Kept if the file couldn't be moved, so nothing is lost.
    if !matches!(saved, Some(Err(_))) {
        let _ = std::fs::remove_dir_all(dir);
    }
    if let Some(now) = session.recorder.now.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        now.on = false;
    }
    session.emit("record://state", serde_json::json!({ "since": null }));
    if let Some(problem) = problem {
        session.notice("error", problem);
    }
    match saved {
        Some(Ok(path)) => session.notice(
            "info",
            format!("Recording saved: {} in {}", name_of(&path), name_of(folder)),
        ),
        Some(Err(e)) => session.notice("error", format!("The recording is in {}: {e}", dir.display())),
        None if problem.is_some() => {}
        None if started.elapsed() < Duration::from_secs(5) => session.notice("error", "Nothing was recorded: it was too short"),
        None => session.notice("error", "This can't be recorded"),
    }
}

fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

/// The recording in libVLC's folder: the biggest file, since a container
/// it tried first can leave an empty one.
fn biggest(dir: &Path) -> Option<PathBuf> {
    let files = std::fs::read_dir(dir).ok()?.flatten();
    files.filter_map(|e| Some((e.metadata().ok().filter(|m| m.is_file() && m.len() > 0)?.len(), e.path()))).max().map(|(_, path)| path)
}

/// Brings back recordings that a crash or a power cut left hidden. Only old
/// ones: another copy of ReVLC may be recording.
fn recover(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for dir in entries.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(FOLDER)).map(|e| e.path()) {
        let newest = biggest(&dir).unwrap_or_else(|| dir.clone());
        let old = newest.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > Duration::from_secs(600)));
        if !old {
            continue;
        }
        if let Some(file) = biggest(&dir) {
            let ext = file.extension().map_or_else(|| "ts".into(), |e| e.to_string_lossy().into_owned());
            let stem = file.file_stem().unwrap_or_default().to_string_lossy().replacen("vlc-record", "revlc-record", 1);
            if files::place(&file, folder, &files::safe_name(stem.trim_end_matches('-')), &ext).is_err() {
                continue;
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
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
            let file = std::fs::File::create(dir.join("vlc-record-2026-01-02-03h04m05s-News-.ts")).unwrap();
            std::io::Write::write_all(&mut &file, b"data").unwrap();
            file.set_modified(std::time::SystemTime::now() - Duration::from_secs(age)).unwrap();
        }
        recover(&folder);
        let mut left: Vec<_> = std::fs::read_dir(&folder).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, [".revlc-recording-new", "revlc-record-2026-01-02-03h04m05s-News.ts"]);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
