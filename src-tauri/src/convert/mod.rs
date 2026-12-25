//! Converting files, streams and discs to other formats, like VLC's
//! Media → Convert/Save: a queue of jobs, done one after another by a libVLC
//! player of their own that has no window and makes no sound.

pub mod files;
mod mp4;
pub mod profiles;
pub mod sout;
pub mod source;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::State as Managed;

use crate::disc::{self, DiscKind};
use crate::engine::{Engine, State, TrackInfo};
use crate::playlist::{Item, title_for};
use crate::settings::Settings;
use crate::visualisation::Visualisation;
use crate::{Player, Res, Shared, store};
use profiles::{Container, ContainerInfo, Mode, Named, Profile, VideoCodec};
use sout::Module;

/// How long reading a source, or checking a result, may take.
const INSPECT_MS: i32 = 15_000;
/// Jobs stop while there's still this much space, before the system suffers.
const SPARE_SPACE: u64 = 50_000_000;

/// What to convert or stream, as the dialogs name it.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Source {
    /// A file or URL.
    Media { uri: String },
    /// What this window has open, which can be a camera or the screen too.
    Current,
    Disc {
        disc: DiscKind,
        path: String,
        /// A DVD or Blu-ray title, from 1; the main one otherwise.
        title: Option<u32>,
    },
}

impl Source {
    pub fn items(self, current: Option<Item>) -> Result<Vec<Item>, String> {
        match self {
            Self::Media { uri } => {
                let uri = uri.trim();
                if uri.is_empty() {
                    return Err("Choose something first".into());
                }
                if !uri.contains("://") && !Path::new(uri).is_file() {
                    return Err(format!("{} isn't a file that can be read", title_for(uri)));
                }
                Ok(vec![Item::new(uri)])
            }
            Self::Current => {
                let mut item = current.ok_or("Nothing is open")?;
                // Options from a playlist file aren't to be trusted with
                // what the job's own need to be.
                if !item.trusted {
                    item.options.clear();
                }
                // The user's own are for watching it, apart from what it
                // takes to read it at all.
                item.options.extend(item.user_options.drain(..).filter(|o| source::needed(o)));
                Ok(vec![item])
            }
            Self::Disc { disc, path, title } => {
                let mut items = disc::items(disc, &path, false)?;
                if let (DiscKind::Dvd | DiscKind::Bluray, Some(n)) = (disc, title.filter(|&n| n > 0)) {
                    for item in &mut items {
                        item.uri.push_str(&format!("#{n}"));
                        item.title.push_str(&format!(" {n}"));
                    }
                }
                // libVLC reads a whole CD as a list, which can't be converted.
                if disc == DiscKind::Cd && items[0].uri.starts_with("cdda://") {
                    return disc::cd_tracks(&items[0], &path);
                }
                Ok(items)
            }
        }
    }
}

/// Which subtitles to draw into the video, when the profile does that.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Subtitle {
    /// By place among the source's subtitle tracks, from 0.
    Track(u32),
    File(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum JobState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

/// A job, as the UI shows it.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct JobView {
    id: u64,
    title: String,
    profile: String,
    state: JobState,
    /// From 0 to 1; `None` while the length isn't known (a live stream).
    progress: Option<f64>,
    /// How much has been converted, in ms.
    time: i64,
    /// Milliseconds left, once there's enough to go by.
    left: Option<u64>,
    /// The finished file.
    output: Option<String>,
    /// Something to know about the result, such as subtitles left out.
    note: Option<String>,
    error: Option<String>,
}

/// Everything a job needs, apart from its player.
#[derive(Clone, Debug)]
pub struct Work {
    pub item: Item,
    pub profile: Profile,
    /// Keep every audio track, where the format allows.
    pub all_audio: bool,
    pub subtitle: Option<Subtitle>,
    pub folder: PathBuf,
    /// The file's name without its extension.
    pub name: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Asked {
    #[default]
    Nothing,
    /// Stop and delete what's made so far.
    Cancel,
    /// Stop here and keep it, for sources without an end.
    Finish,
}

/// Lets a running job be told to stop, at once.
#[derive(Default)]
pub struct Control {
    asked: Mutex<Asked>,
    changed: Condvar,
}

impl Control {
    fn ask(&self, what: Asked) {
        *self.asked.lock().unwrap_or_else(|e| e.into_inner()) = what;
        self.changed.notify_all();
    }

    /// What's been asked, waiting up to `wait` for something to be.
    fn asked(&self, wait: Duration) -> Asked {
        let asked = self.asked.lock().unwrap_or_else(|e| e.into_inner());
        let (asked, _) = self.changed.wait_timeout_while(asked, wait, |a| *a == Asked::Nothing).unwrap_or_else(|e| e.into_inner());
        *asked
    }
}

/// Where a running job is: how much is done and how much there is, in ms.
#[derive(Clone, Copy, Debug)]
pub struct Progress {
    pub time: i64,
    pub length: i64,
}

#[derive(Debug, PartialEq)]
pub enum Failure {
    Cancelled,
    Error(String),
}

impl From<String> for Failure {
    fn from(e: String) -> Self {
        Self::Error(e)
    }
}

#[derive(Debug, PartialEq)]
pub struct Finished {
    pub output: PathBuf,
    pub note: Option<String>,
}

/// Removes the temporary file however the job ends.
struct Part(PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Options every player that only feeds a chain needs, whatever the user's
/// settings are for playing.
pub fn job_options() -> Vec<String> {
    let mut options = crate::advanced::defaults_for_job(source::reaches);
    // Hardware decoders hand over pictures that encoders and filters can't
    // read. Subtitles are only what was asked for, not a file next to it.
    options.extend([":avcodec-hw=none".to_string(), ":no-sub-autodetect-file".to_string()]);
    if cfg!(target_os = "macos") {
        options.push(":no-videotoolbox".into());
    }
    options
}

/// The settings a job's player starts with. Copied here, not by the caller:
/// a lock taken in the expression that runs the job is held until it ends.
pub fn job_settings(shared: &Shared) -> Settings {
    let settings = shared.settings().clone();
    Settings { hardware_decoding: false, show_title: false, visualisation: Visualisation::Off, ..settings }
}

/// libVLC's own requests rather than the web cache, which is for seeking.
pub fn direct(uri: &str) -> Option<String> {
    let web = uri.split("://").next().is_some_and(|s| s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https"));
    (web && uri.contains("://")).then(|| ":http-reconnect".to_string())
}

fn count(tracks: &[TrackInfo], kind: &str) -> usize {
    tracks.iter().filter(|t| t.kind == kind).count()
}

/// Converts one item with `engine`, a player nothing else uses. Only a file
/// that is complete, and holds what it should, gets its name.
pub fn convert(engine: &dyn Engine, work: &Work, control: &Control, report: &mut dyn FnMut(Progress)) -> Result<Finished, Failure> {
    let Work { item, profile, folder, .. } = work;
    let container = profile.container.info().name;
    // Without a look at the source (a stream that takes a while, say) it's
    // still worth trying. A camera has nothing to look at before it's on.
    let looked = if crate::is_capture(&item.uri) {
        None
    } else {
        engine.inspect(&item.uri, &item.options, INSPECT_MS, &|| control.asked(Duration::ZERO) != Asked::Nothing).ok().filter(|(_, tracks)| !tracks.is_empty())
    };
    if control.asked(Duration::ZERO) != Asked::Nothing {
        return Err(Failure::Cancelled);
    }
    let source_length = looked.as_ref().map_or(0, |(length, _)| *length);
    let source = looked.as_ref().map(|(_, tracks)| tracks.as_slice());
    let wants_video = profile.has_video() && source.is_none_or(|t| count(t, "video") > 0);
    let wants_audio = profile.audio.mode != Mode::Off && source.is_none_or(|t| count(t, "audio") > 0);
    if !wants_video && !wants_audio {
        return Err(Failure::Error(if profile.has_video() { "It has no video".into() } else { "It has no sound to convert".into() }));
    }
    let need = expected_size(profile, item, source_length);
    if let (Some(need), Some(free)) = (need, files::free_space(folder))
        && free < need + SPARE_SPACE
    {
        return Err(Failure::Error(format!(
            "There isn't enough space: it needs about {}, and {} is free",
            files::size_text(need),
            files::size_text(free)
        )));
    }

    files::sweep(folder);
    let part = Part(files::temporary(folder)?);
    let output = profile.container.mux(Module::new("std").chain("access", &[Module::new("file").flag("no-format")])).text("dst", part.0.to_string_lossy());
    let shape = source.and_then(|tracks| tracks.iter().find(|t| t.kind == "video"));
    let fitted = shape.map_or_else(|| profile.clone(), |shape| profile.clone().fitted(shape));
    let modules: Vec<Module> = fitted.transcode(false).into_iter().chain([output]).collect();
    let mut options = job_options();
    options.extend(item.options.iter().cloned());
    options.extend(direct(&item.uri));
    let track = match &work.subtitle {
        Some(Subtitle::Track(n)) => Some(*n),
        Some(Subtitle::File(path)) => {
            options.push(format!(":sub-file={path}"));
            None
        }
        None => Some(0),
    };
    options.extend(profile.track_options(work.all_audio, track));
    options.push(sout::option(&modules));

    engine.open(&item.uri, &options, true, &[])?;
    let mut reached = 0;
    let mut full = false;
    let ended = loop {
        match control.asked(Duration::from_millis(200)) {
            Asked::Cancel => {
                engine.stop();
                return Err(Failure::Cancelled);
            }
            Asked::Finish => break false,
            Asked::Nothing => {}
        }
        match engine.state() {
            State::Ended | State::Stopped => break true,
            State::Error => {
                engine.stop();
                return Err(Failure::Error("It can't be read, or can't be converted to this format".into()));
            }
            _ => {}
        }
        reached = reached.max(engine.time());
        report(Progress { time: reached, length: engine.length().max(source_length) });
        if files::free_space(folder).is_some_and(|free| free < SPARE_SPACE / 2) {
            full = true;
            break false;
        }
    };
    // Waits until the file is finished and closed.
    engine.stop();
    if full {
        return Err(Failure::Error("The disk is full".into()));
    }
    if matches!(profile.container, Container::Mp4 | Container::Mov)
        && profile.video.mode == Mode::Encode
        && profile.video.codec == VideoCodec::H264
        && let Err(e) = mp4::mark_first_keyframe(&part.0)
    {
        // Still a good file, but for its first seconds.
        eprintln!("revlc: the converted file's keyframes can't be put right: {e}");
    }

    let cancelled = || control.asked(Duration::ZERO) == Asked::Cancel;
    let looked = engine.inspect(&part.0.to_string_lossy(), &[], INSPECT_MS, &cancelled);
    if cancelled() {
        return Err(Failure::Cancelled);
    }
    // Nothing in it before, and nothing now: it was no video or song at all.
    let unread = || (source.is_none() && ended && !crate::is_capture(&item.uri)).then(|| Failure::Error("It can't be read. It may be damaged, or not a video or audio file".into()));
    let (made_length, made) = looked.map_err(|_| {
        unread().unwrap_or_else(|| Failure::Error(if ended { "Nothing could be converted".into() } else { "It was stopped before there was anything to keep".into() }))
    })?;
    if made.is_empty()
        && profile.container != Container::Ps
        && let Some(unread) = unread()
    {
        return Err(unread);
    }
    // An encoder or muxer that can't take a track leaves it out without a word.
    let missing = |what: &str, mode| match mode {
        Mode::Keep => format!("{container} can't hold this {what} as it is. Convert the {what} instead of keeping it, or choose another format."),
        _ => format!("The {what} couldn't be converted to this format"),
    };
    // Without a look at the source, either will do.
    let (mut video, mut audio) = (count(&made, "video"), count(&made, "audio"));
    // libVLC doesn't list an MPEG-PS file's tracks until it plays.
    if profile.container == Container::Ps {
        (video, audio) = (usize::from(wants_video), usize::from(wants_audio));
    }
    if video == 0 && wants_video && (source.is_some() || audio == 0) {
        return Err(Failure::Error(missing("video", profile.video.mode)));
    }
    if audio == 0 && wants_audio && (source.is_some() || video == 0) {
        return Err(Failure::Error(missing("audio", profile.audio.mode)));
    }
    // Much shorter than what went in: writing failed partway. Bare streams
    // have no length of their own to go by, only a guess.
    let bare = matches!(profile.container, Container::Mp3 | Container::Flac | Container::Ac3);
    if ended && !bare && made_length > 0 && made_length + 5000 + reached / 20 < reached {
        return Err(Failure::Error(format!(
            "Only {} of {} could be saved",
            crate::format_time(made_length),
            crate::format_time(reached)
        )));
    }
    let output = files::place(&part.0, folder, &work.name, profile.container.extension(video > 0))?;
    Ok(Finished { output, note: source.and_then(|source| left_out(work, source, &made)) })
}

/// What a job that keeps everything had to leave out.
fn left_out(work: &Work, source: &[TrackInfo], made: &[TrackInfo]) -> Option<String> {
    if work.profile.video.mode != Mode::Keep {
        return None;
    }
    let container = work.profile.container.info().name;
    if count(source, "text") > count(made, "text") {
        return Some(format!("The subtitles couldn't be kept in {container}"));
    }
    (work.all_audio && count(source, "audio") > count(made, "audio")).then(|| format!("Not every audio track could be kept in {container}"))
}

/// About how many bytes the result takes, when that can be told.
fn expected_size(profile: &Profile, item: &Item, length: i64) -> Option<u64> {
    if profile.video.mode == Mode::Keep && profile.audio.mode != Mode::Encode {
        return std::fs::metadata(&item.uri).ok().map(|m| m.len());
    }
    Some(profile.rate()? * u64::try_from(length).ok().filter(|&l| l > 0)? / 1000)
}

/// Milliseconds left at the pace so far. Not in the first moments, when
/// opening the source counts for more than converting it.
fn time_left(elapsed: Duration, done: f64) -> Option<u64> {
    (elapsed >= Duration::from_secs(2) && done > 0.005).then_some((elapsed.as_millis() as f64 * (1.0 - done) / done) as u64)
}

struct Job {
    view: JobView,
    work: Work,
    control: Arc<Control>,
}

#[derive(Default)]
struct Queue {
    jobs: Vec<Job>,
    /// Whether the thread that works through the jobs is there.
    working: bool,
}

/// The conversions, kept until the user clears them. Shared by all windows.
#[derive(Clone, Default)]
pub struct Jobs {
    queue: Arc<Mutex<Queue>>,
}

impl Jobs {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn views(&self) -> Vec<JobView> {
        self.queue().jobs.iter().map(|j| j.view.clone()).collect()
    }

    /// How many are running or waiting.
    pub fn active(&self) -> usize {
        self.queue().jobs.iter().filter(|j| matches!(j.view.state, JobState::Queued | JobState::Running)).count()
    }

    fn changed(&self, shared: &Shared) {
        shared.ui.emit_json("convert://jobs", serde_json::json!(self.views()));
    }

    fn add(&self, shared: &Arc<Shared>, work: Vec<Work>, profile: &str) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let start = {
            let mut queue = self.queue();
            for work in work {
                let view = JobView {
                    id: NEXT.fetch_add(1, Ordering::Relaxed),
                    title: work.name.clone(),
                    profile: profile.to_string(),
                    state: JobState::Queued,
                    progress: None,
                    time: 0,
                    left: None,
                    output: None,
                    note: None,
                    error: None,
                };
                queue.jobs.push(Job { view, work, control: Arc::default() });
            }
            !std::mem::replace(&mut queue.working, true)
        };
        self.changed(shared);
        if start {
            let (jobs, shared) = (self.clone(), shared.clone());
            std::thread::spawn(move || jobs.work(&shared));
        }
    }

    /// Does the waiting jobs in turn, then ends.
    fn work(&self, shared: &Shared) {
        loop {
            let (id, work, control) = {
                let mut queue = self.queue();
                let Some(job) = queue.jobs.iter_mut().find(|j| j.view.state == JobState::Queued) else {
                    queue.working = false;
                    return;
                };
                job.view.state = JobState::Running;
                (job.view.id, job.work.clone(), job.control.clone())
            };
            self.changed(shared);
            let started = Instant::now();
            let mut sent = Instant::now();
            let result = shared.engine.new_player(&job_settings(shared)).map_err(|e| Failure::Error(e.message)).and_then(|engine| {
                let result = convert(&*engine, &work, &control, &mut |p| {
                    let done = (p.length > 0).then(|| (p.time as f64 / p.length as f64).clamp(0.0, 1.0));
                    self.update(id, |view| {
                        (view.time, view.progress) = (p.time, done);
                        view.left = done.and_then(|done| time_left(started.elapsed(), done));
                    });
                    if sent.elapsed() >= Duration::from_millis(400) {
                        sent = Instant::now();
                        self.changed(shared);
                    }
                });
                engine.shutdown();
                result
            });
            self.update(id, |view| {
                view.left = None;
                match result {
                    Ok(done) => {
                        view.state = JobState::Done;
                        view.progress = Some(1.0);
                        view.output = Some(done.output.to_string_lossy().into_owned());
                        view.note = done.note;
                    }
                    Err(Failure::Cancelled) => view.state = JobState::Cancelled,
                    Err(Failure::Error(e)) => {
                        view.state = JobState::Failed;
                        view.error = Some(e);
                    }
                }
            });
            self.changed(shared);
        }
    }

    fn update(&self, id: u64, change: impl FnOnce(&mut JobView)) {
        if let Some(job) = self.queue().jobs.iter_mut().find(|j| j.view.id == id) {
            change(&mut job.view);
        }
    }

    fn stop(&self, which: impl Fn(u64) -> bool, how: Asked) {
        for job in self.queue().jobs.iter_mut().filter(|j| which(j.view.id)) {
            match job.view.state {
                JobState::Queued => job.view.state = JobState::Cancelled,
                JobState::Running => job.control.ask(how),
                _ => {}
            }
        }
    }

    /// Cancels everything as the app quits, and waits a moment for the
    /// unfinished file to be deleted.
    pub fn end(&self) {
        self.stop(|_| true, Asked::Cancel);
        let end = Instant::now() + Duration::from_secs(3);
        while self.queue().working && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// A saved profile. One that isn't understood (a newer ReVLC's, or edited by
/// hand) stays in the file but isn't offered, rather than taking the others
/// with it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum Saved {
    Known(Box<Named>),
    Other(serde_json::Value),
}

impl Saved {
    fn known(&self) -> Option<&Named> {
        match self {
            Self::Known(named) => Some(named),
            Self::Other(_) => None,
        }
    }
}

/// What the dialog remembers, in `convert.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Remembered {
    /// The profiles the user made.
    profiles: Vec<Saved>,
    /// The profile and folder used last.
    last: Option<String>,
    folder: Option<String>,
}

/// Held while reading and writing `convert.json`.
static REMEMBERED: Mutex<()> = Mutex::new(());

/// What was remembered, and what to tell the user when it can't be read.
fn remembered(dir: &Path) -> (Remembered, Option<String>) {
    match store::read_json(&dir.join("convert.json")) {
        Ok(saved) => (saved.unwrap_or_default(), None),
        Err(damaged) => {
            let kept = damaged.aside.map(|p| format!(" The old file is kept at {}", p.display())).unwrap_or_default();
            (Remembered::default(), Some(format!("Your saved conversion profiles couldn't be read.{kept}")))
        }
    }
}

fn remember(shared: &Shared, change: impl FnOnce(&mut Remembered)) -> Result<Remembered, String> {
    let _lock = REMEMBERED.lock().unwrap_or_else(|e| e.into_inner());
    let (mut saved, damaged) = remembered(&shared.data_dir);
    if let (Some(text), Some(session)) = (damaged, shared.sessions().first()) {
        session.notice("error", text);
    }
    change(&mut saved);
    store::write_json(&shared.data_dir.join("convert.json"), &saved, true)?;
    Ok(saved)
}

#[derive(Serialize)]
pub struct Options {
    containers: Vec<ContainerInfo>,
    profiles: Vec<Named>,
    saved: Vec<Named>,
    last: Option<String>,
    folder: String,
}

#[tauri::command]
pub async fn convert_options(app: tauri::AppHandle, player: Player) -> Result<Options, String> {
    let videos = files::videos(&app)?;
    let session = player.core().ok().cloned();
    crate::off_shared(player, move |shared| {
        let _lock = REMEMBERED.lock().unwrap_or_else(|e| e.into_inner());
        let (Remembered { profiles: saved, last, folder }, damaged) = remembered(&shared.data_dir);
        if let (Some(text), Some(session)) = (damaged, session) {
            session.notice("error", text);
        }
        // Checked like when they're saved: the file can be edited.
        let saved = saved.iter().filter_map(Saved::known).filter_map(|p| Some(Named { profile: p.profile.clone().check().ok()?, ..p.clone() })).collect();
        Options {
            containers: profiles::CONTAINERS.iter().map(|c| c.info()).collect(),
            profiles: profiles::builtin(),
            saved,
            last,
            folder: folder.filter(|f| Path::new(f).is_dir()).unwrap_or_else(|| videos.to_string_lossy().into_owned()),
        }
    })
    .await
}

/// Saves a profile of the user's; one with the same name is replaced.
#[tauri::command]
pub async fn convert_profile_save(player: Player, name: String, profile: Profile) -> Result<Named, String> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("Give the profile a name".into());
    }
    let profile = profile.check()?;
    crate::off_shared(player, move |shared| {
        let mut named = Named { id: format!("my-{}", uuid::Uuid::new_v4().simple()), name, profile };
        remember(shared, |saved| {
            let same = saved.profiles.iter_mut().find(|p| p.known().is_some_and(|p| p.name.eq_ignore_ascii_case(&named.name)));
            match same {
                Some(old) => {
                    named.id = old.known().map(|p| p.id.clone()).unwrap_or_default();
                    *old = Saved::Known(Box::new(named.clone()));
                }
                None => saved.profiles.push(Saved::Known(Box::new(named.clone()))),
            }
        })?;
        Ok(named)
    })
    .await?
}

#[tauri::command]
pub async fn convert_profile_delete(player: Player, id: String) -> Res {
    crate::off_shared(player, move |shared| remember(shared, |saved| saved.profiles.retain(|p| p.known().is_none_or(|p| p.id != id))).map(|_| ())).await?
}

#[derive(Serialize)]
pub struct Inspected {
    length: i64,
    tracks: Vec<TrackInfo>,
}

pub fn current_item(player: &Player) -> Option<Item> {
    let session = player.core().ok()?;
    let mut item = session.current_item()?;
    // With those remembered for this video.
    item.user_options = session.user_options(&item);
    Some(item)
}

/// What `source` holds, for picking subtitles.
#[tauri::command]
pub async fn convert_inspect(player: Player, source: Source) -> Result<Inspected, String> {
    let current = current_item(&player);
    crate::off_shared(player, move |shared| {
        let item = source.items(current)?.swap_remove(0);
        // Looking at a camera would turn it on.
        if crate::is_capture(&item.uri) {
            return Ok(Inspected { length: 0, tracks: Vec::new() });
        }
        shared.engine.inspect(&item.uri, &item.options, INSPECT_MS, &|| false).map(|(length, tracks)| Inspected { length, tracks })
    })
    .await?
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    sources: Vec<Source>,
    /// The chosen profile's id and name, to remember and to show.
    profile_id: String,
    profile_name: String,
    profile: Profile,
    all_audio: bool,
    subtitle: Option<Subtitle>,
    folder: String,
    /// The name for a single source's file; each gets its source's otherwise.
    name: Option<String>,
}

#[tauri::command]
pub async fn convert_start(player: Player, jobs: Managed<'_, Jobs>, request: Request) -> Res {
    let shared = player.shared()?.clone();
    let current = current_item(&player);
    let jobs = jobs.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let profile = request.profile.check()?;
        let folder = PathBuf::from(&request.folder);
        files::check_folder(&folder)?;
        let mut items = Vec::new();
        for source in request.sources {
            items.extend(source.items(current.clone())?);
        }
        if items.is_empty() {
            return Err("Choose something to convert first".into());
        }
        let name = request.name.filter(|n| items.len() == 1 && !n.trim().is_empty());
        let work = items
            .into_iter()
            .map(|item| Work {
                name: files::safe_name(&name.clone().unwrap_or_else(|| stem(&item))),
                item,
                profile: profile.clone(),
                all_audio: request.all_audio,
                subtitle: request.subtitle.clone(),
                folder: folder.clone(),
            })
            .collect();
        // Not worth stopping for.
        let _ = remember(&shared, |saved| (saved.last, saved.folder) = (Some(request.profile_id), Some(request.folder)));
        jobs.add(&shared, work, &request.profile_name);
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The name of an item's file without its extension, or its title.
pub fn stem(item: &Item) -> String {
    if item.uri.contains("://") { stem_of(&item.title).to_string() } else { stem_of(&title_for(&item.uri)).to_string() }
}

/// `name` without a file extension, if it ends in one.
pub fn stem_of(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && (1..=4).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()) => stem,
        _ => name,
    }
}

#[tauri::command]
pub async fn convert_jobs(jobs: Managed<'_, Jobs>) -> Result<serde_json::Value, String> {
    Ok(serde_json::json!(jobs.views()))
}

/// Cancels a job, or with `keep` stops it there and keeps what's made.
#[tauri::command]
pub async fn convert_stop(player: Player, jobs: Managed<'_, Jobs>, id: u64, keep: bool) -> Res {
    jobs.stop(|j| j == id, if keep { Asked::Finish } else { Asked::Cancel });
    jobs.changed(player.shared()?);
    Ok(())
}

/// Takes finished jobs off the list. The files stay.
#[tauri::command]
pub async fn convert_clear(player: Player, jobs: Managed<'_, Jobs>) -> Res {
    jobs.queue().jobs.retain(|j| matches!(j.view.state, JobState::Queued | JobState::Running));
    jobs.changed(player.shared()?);
    Ok(())
}

/// Shows a finished job's file in its folder.
#[tauri::command]
pub async fn convert_reveal(jobs: Managed<'_, Jobs>, id: u64) -> Res {
    let output = jobs.queue().jobs.iter().find(|j| j.view.id == id).and_then(|j| j.view.output.clone());
    let output = PathBuf::from(output.ok_or("It isn't finished")?);
    if !output.exists() {
        return Err(format!("{} isn't there any more", output.display()));
    }
    files::reveal(&output);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_become_items() {
        assert!(Source::Media { uri: " ".into() }.items(None).is_err());
        assert!(Source::Media { uri: "/nowhere/a.mkv".into() }.items(None).unwrap_err().starts_with("a.mkv"));
        assert_eq!(Source::Media { uri: "https://example.com/a.mkv".into() }.items(None).unwrap()[0].title, "a.mkv");
        assert!(Source::Current.items(None).is_err());
        // A playlist file's options don't reach a job, a camera's do.
        let mut item = Item::new("dshow://");
        item.options = vec![":sout=#std{access=file,dst=/etc/passwd}".into()];
        assert!(Source::Current.items(Some(item.clone())).unwrap()[0].options.is_empty());
        item.trusted = true;
        assert_eq!(Source::Current.items(Some(item.clone())).unwrap(), [item]);
    }

    #[test]
    fn a_profile_that_isnt_understood_leaves_the_others() {
        let dir = std::env::temp_dir().join(format!("revlc-profiles-{}", uuid::Uuid::new_v4().simple()));
        let good = serde_json::json!(profiles::builtin()[0]);
        let mut newer = good.clone();
        newer["profile"]["video"]["codec"] = "av1".into();
        let file = serde_json::json!({ "profiles": [newer, good], "folder": "/a" });
        store::write_json(&dir.join("convert.json"), &file, true).unwrap();
        let (saved, damaged) = remembered(&dir);
        assert_eq!((damaged, saved.profiles.len(), saved.profiles.iter().filter_map(Saved::known).count()), (None, 2, 1));
        assert_eq!(serde_json::json!(saved)["profiles"][0], newer);
        std::fs::write(dir.join("convert.json"), "{").unwrap();
        assert!(remembered(&dir).1.unwrap().contains("convert-damaged-"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn names_results_after_their_source() {
        let named = |uri: &str| stem(&Item::new(uri));
        assert_eq!(named("/Movies/Mr. Robot S01E01.mkv"), "Mr. Robot S01E01");
        assert_eq!(named("/Movies/No extension"), "No extension");
        assert_eq!(named("https://example.com/live/News%20at%20ten.m3u8?token=1"), "News at ten");
    }

    #[test]
    fn tells_the_time_left() {
        assert_eq!(time_left(Duration::from_secs(1), 0.5), None);
        assert_eq!(time_left(Duration::from_secs(10), 0.0), None);
        assert_eq!(time_left(Duration::from_secs(10), 0.25), Some(30_000));
    }

    #[test]
    fn knows_what_was_left_out() {
        let track = |kind| TrackInfo { kind, ..TrackInfo::default() };
        let keep = profiles::builtin().into_iter().find(|p| p.id == "keep-mkv").unwrap().profile;
        let work = Work { item: Item::new("/a.mkv"), profile: keep, all_audio: true, subtitle: None, folder: "/".into(), name: "a".into() };
        let source = [track("video"), track("audio"), track("audio"), track("text")];
        assert!(left_out(&work, &source, &source[..3]).unwrap().contains("subtitles"));
        assert!(left_out(&work, &source[..3], &source[..2]).unwrap().contains("audio track"));
        assert_eq!(left_out(&work, &source, &source), None);
    }
}
