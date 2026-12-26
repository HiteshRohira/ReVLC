//! Advanced settings: any option of libVLC and its plugins, like VLC's
//! Preferences with "Show settings: All". The changed ones are kept in
//! advanced.json and given to libVLC as command-line options when it starts,
//! before the real command line's, so what's typed there wins; both win over
//! ReVLC's own settings, which go into libVLC's configuration instead.
//!
//! A bad value can keep libVLC from starting, or crash or hang it. While it
//! starts with advanced settings, a marker file says so. A marker still there
//! at the next start means the last one went wrong, so ReVLC starts without
//! them, says so, and leaves it to the user to turn them back on.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, LogicalPosition, Manager, PhysicalPosition, PhysicalSize};

use crate::engine::{LoadError, State as Playback};
use crate::playlist::{Item, Repeat};
use crate::settings::Settings;
use crate::vlc::options::{Value, VlcOption, set_base_chain};
use crate::vlc::{Instance, VlcEngine, vlc_config};
use crate::{PendingSeek, Player, Res, Session, cli, effects, mini_player, quit, roster, store, unix_ms, webcache};

const FILE: &str = "advanced.json";
const MARKER: &str = "advanced-starting.json";
const REOPEN: &str = "advanced-reopen.json";
/// How long ReVLC has to keep running for a start to count as a good one.
const SETTLED: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Saved {
    options: BTreeMap<String, Value>,
    /// ReVLC has started well with exactly these options.
    proven: bool,
    /// Left out since a start with them went wrong.
    suspended: bool,
}

struct State {
    dir: PathBuf,
    saved: Saved,
    instance: Option<Arc<Instance>>,
    /// The command line's options for libVLC, which win over these.
    command_line: Vec<String>,
    /// What libVLC started with, for telling whether a restart changes anything.
    started_with: BTreeMap<String, Value>,
    /// What the video open in each window started with, by window label.
    opened_with: BTreeMap<String, BTreeMap<String, Value>>,
    /// What to go back to, after "Restart ReVLC".
    reopen: Option<Reopen>,
    /// Something to tell the user about the start, until it's been told.
    notice: Option<String>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn state() -> MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

impl Saved {
    fn load(dir: &Path) -> (Self, Option<String>) {
        match store::read_json(&dir.join(FILE)) {
            Ok(saved) => (saved.unwrap_or_default(), None),
            Err(damaged) => {
                let kept = damaged.aside.map(|p| format!(" The old file is kept at {}", p.display())).unwrap_or_default();
                (Self::default(), Some(format!("Your advanced settings couldn't be read, so they're back to the defaults.{kept}")))
            }
        }
    }

    fn save(&self, dir: &Path) -> Res {
        let file = dir.join(FILE);
        // Nothing changed from the defaults: nothing to keep.
        if self.options.is_empty() {
            return match std::fs::remove_file(&file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Could not save {FILE}: {e}")),
                _ => Ok(()),
            };
        }
        // Some options are passwords, which are kept as they are, like VLC does.
        store::write_json_private(&file, self, true)
    }

    /// The options to use: none while they're suspended, and never one that
    /// isn't editable (which a file edited by hand could hold).
    fn active(&self) -> BTreeMap<String, Value> {
        if self.suspended {
            return BTreeMap::new();
        }
        self.options.iter().filter(|(name, _)| usable(name)).map(|(n, v)| (n.clone(), v.clone())).collect()
    }
}

/// `name` and `value` the way libVLC's command line takes them.
fn arg(name: &str, value: &Value) -> String {
    match value {
        Value::Bool(true) => format!("--{name}"),
        Value::Bool(false) => format!("--no-{name}"),
        Value::Int(i) => format!("--{name}={i}"),
        Value::Float(f) => format!("--{name}={f}"),
        Value::Str(s) => format!("--{name}={s}"),
    }
}

/// The options `name` can stand for on libVLC's command line, where both
/// "no-" and "no" in front turn one off.
fn meanings(name: &str) -> impl Iterator<Item = &str> {
    [Some(name), name.strip_prefix("no-"), name.strip_prefix("no")].into_iter().flatten()
}

/// Whether a command-line argument sets the option `name`.
fn sets(arg: &str, name: &str) -> bool {
    meanings(arg.trim_start_matches('-').split('=').next().unwrap_or_default()).any(|n| n == name)
}

/// Whether a saved option may go on libVLC's command line. The file could
/// have been edited by hand, and libVLC also takes the start of a name for
/// the whole of it: "extraint" is "extraintf".
fn usable(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && meanings(name).all(|n| matches!(rule(n), Rule::Editable) && !cli::BLOCKED.iter().any(|b| b.starts_with(n)))
}

/// How a start with advanced settings may go, from the marker of earlier ones.
#[derive(Debug, PartialEq)]
enum Start {
    Try,
    /// It went wrong before: start without them.
    Skip,
    /// The marker couldn't be written, so a failure would go unnoticed.
    Unguarded,
}

/// Options that have worked before get a second try: a crash soon after
/// starting, or a computer turned off, needn't be their fault.
fn begin(dir: &Path, proven: bool) -> Start {
    let marker = dir.join(MARKER);
    let tries: u32 = store::read_json(&marker).ok().flatten().unwrap_or(0);
    if tries >= if proven { 2 } else { 1 } {
        let _ = std::fs::remove_file(&marker);
        return Start::Skip;
    }
    match store::write_json_durable(&marker, &(tries + 1), false) {
        Ok(()) => Start::Try,
        Err(e) => {
            eprintln!("revlc: {e}");
            Start::Unguarded
        }
    }
}

/// An option that can be changed, but wouldn't be used from the file.
#[cfg(test)]
pub fn refused(name: &str) -> bool {
    matches!(rule(name), Rule::Editable) && !usable(name)
}

/// Loads libVLC with the saved advanced settings, and without them if that
/// fails. The rest is [`VlcEngine::load_with_settings`]'s.
pub fn load_engine(
    dir: &Path,
    resource_dir: Option<&Path>,
    args: &[String],
    user_args: &[String],
    settings: &Settings,
    languages: &[String],
) -> Result<VlcEngine, LoadError> {
    let (mut saved, mut notice) = Saved::load(dir);
    let mut active = saved.active();
    let mut guarded = false;
    if !active.is_empty() {
        let start = begin(dir, saved.proven);
        guarded = start == Start::Try;
        if start == Start::Skip {
            saved.suspended = true;
            if let Err(e) = saved.save(dir) {
                eprintln!("revlc: {e}");
            }
            notice = Some("ReVLC didn't start properly with your advanced settings, so they're turned off for now. See Settings › Advanced".into());
        }
        // Without a marker, only what's known to work.
        if start == Start::Skip || (start == Start::Unguarded && !saved.proven) {
            active.clear();
        }
    }
    let load = |options: &BTreeMap<String, Value>| {
        for chain in ["video-filter", "audio-filter"] {
            // The command line's wins, here too.
            let given = args.iter().chain(user_args).rev().find_map(|a| a.strip_prefix("--")?.strip_prefix(chain)?.strip_prefix('='));
            let own = options.get(chain).and_then(|v| if let Value::Str(s) = v { Some(s.as_str()) } else { None });
            set_base_chain(chain, given.or(own).unwrap_or_default());
        }
        let all: Vec<String> = options.iter().map(|(n, v)| arg(n, v)).chain(args.iter().cloned()).collect();
        VlcEngine::load_with_settings(resource_dir, &all, user_args, settings, languages)
    };
    let mut engine = load(&active);
    // One it doesn't have, or of another type (the file can be edited, or
    // from another version), stops libVLC from starting or means something
    // else to it. So does a bad value, though which one it doesn't say.
    let failed = engine.as_ref().is_err_and(|e| ["init", "player"].contains(&e.stage));
    let misfits = |engine: &Result<VlcEngine, LoadError>| engine.as_ref().ok().and_then(|vlc| vlc.instance().misfits(&active));
    if !active.is_empty() && (failed || misfits(&engine).is_some_and(|m| !m.is_empty())) {
        if failed {
            engine = load(&BTreeMap::new());
        }
        let misfits = misfits(&engine).unwrap_or_default();
        if !misfits.is_empty() {
            for options in [&mut active, &mut saved.options] {
                options.retain(|n, _| !misfits.contains(n));
            }
            notice = Some(format!("This libVLC doesn't take the advanced settings {}, so they've been removed", misfits.join(", ")));
            engine = load(&active);
        }
        // Nothing to blame, or the others fail too: they all wait.
        if engine.is_ok() && misfits.is_empty() || engine.is_err() && !misfits.is_empty() {
            if engine.is_err() {
                engine = load(&BTreeMap::new());
            }
            active.clear();
            saved.suspended = !saved.options.is_empty();
            notice = Some("libVLC didn't start with your advanced settings, so they're turned off for now. See Settings › Advanced".into());
        }
        if let Err(e) = saved.save(dir) {
            eprintln!("revlc: {e}");
        }
    }
    if engine.is_err() {
        active.clear();
    }
    // It started without them, or failed by itself: nothing to guard.
    if guarded && active.is_empty() {
        let _ = std::fs::remove_file(dir.join(MARKER));
        guarded = false;
    }
    let command_line: Vec<String> = args.iter().chain(user_args).cloned().collect();
    let state_now = State {
        dir: dir.to_path_buf(),
        saved,
        instance: engine.as_ref().ok().map(|vlc| vlc.instance()),
        command_line,
        started_with: active,
        opened_with: BTreeMap::new(),
        reopen: Reopen::read(dir),
        notice,
    };
    *state() = Some(state_now);
    if guarded {
        let _ = std::thread::Builder::new().name("advanced-settle".into()).spawn(|| {
            std::thread::sleep(SETTLED);
            started_well();
        });
    }
    if let Ok(vlc) = &engine {
        vlc.instance().warm_up(dir);
    }
    engine
}

/// What "Restart ReVLC" goes back to: what the window that asked was playing,
/// and where the window was.
#[derive(Serialize, Deserialize)]
pub struct Reopen {
    /// When, in Unix ms: only for the start that follows at once.
    at: u64,
    items: Vec<Entry>,
    current: usize,
    position: i64,
    paused: bool,
    /// As they are now: the command line, which is given again, may say otherwise.
    shuffle: bool,
    repeat: Repeat,
    frame: Option<Frame>,
}

/// An [`Item`] with all it's opened with, some of which the UI never gets.
#[derive(Serialize, Deserialize)]
struct Entry {
    uri: String,
    title: String,
    options: Vec<String>,
    trusted: bool,
    user_options: Vec<String>,
}

impl From<Item> for Entry {
    fn from(Item { uri, title, options, trusted, user_options, stream: _ }: Item) -> Self {
        Self { uri, title, options, trusted, user_options }
    }
}

impl From<Entry> for Item {
    fn from(Entry { uri, title, options, trusted, user_options }: Entry) -> Self {
        Self { uri, title, options, trusted, user_options, stream: None }
    }
}

/// In pixels, with the scale they were read at.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Frame {
    position: (i32, i32),
    size: (u32, u32),
    scale: f64,
    maximized: bool,
}

impl Reopen {
    fn read(dir: &Path) -> Option<Self> {
        let file = dir.join(REOPEN);
        let was: Option<Self> = store::read_json(&file).ok().flatten();
        let _ = std::fs::remove_file(file);
        was.filter(|w| unix_ms().abs_diff(w.at) < 60_000)
    }

    pub fn of(session: &Session, frame: Option<Frame>) -> Self {
        let state = session.engine.state();
        let playing = matches!(state, Playback::Opening | Playback::Buffering | Playback::Playing | Playback::Paused);
        let playlist = session.playlist();
        let current = playlist.current.unwrap_or(0);
        // ReVLC's own streams end with this start.
        let lasts = |item: &&Item| item.stream.is_none();
        let playing = playing && playlist.items.get(current).as_ref().is_some_and(lasts);
        let items = playlist.items.iter().filter(|_| playing).filter(lasts).cloned().map(Entry::from).collect();
        let current = playlist.items.iter().take(current).filter(lasts).count();
        Self { at: unix_ms(), items, current, position: session.engine.time(), paused: state == Playback::Paused, shuffle: playlist.shuffle, repeat: playlist.repeat, frame }
    }
}

impl Frame {
    fn of(window: &tauri::Window) -> tauri::Result<Option<Self>> {
        if window.is_fullscreen()? {
            return Ok(None);
        }
        let (position, size) = (window.outer_position()?, window.inner_size()?);
        Ok(Some(Self { position: position.into(), size: size.into(), scale: window.scale_factor()?, maximized: window.is_maximized()? }))
    }

    fn apply(self, window: &tauri::Window) -> tauri::Result<()> {
        // macOS places windows in points, whatever the scale of the screen.
        if cfg!(target_os = "macos") {
            let place = PhysicalPosition::<i32>::from(self.position).to_logical::<f64>(self.scale);
            window.set_position(LogicalPosition::new(place.x, place.y))?;
            window.set_size(PhysicalSize::<u32>::from(self.size).to_logical::<f64>(self.scale))?;
        } else {
            window.set_position(PhysicalPosition::<i32>::from(self.position))?;
            window.set_size(PhysicalSize::<u32>::from(self.size))?;
        }
        if self.maximized { window.maximize() } else { Ok(()) }
    }
}

/// Puts the first window back where it was before "Restart ReVLC".
pub fn restore_window(app: &AppHandle) {
    let frame = state().as_ref().and_then(|s| s.reopen.as_ref()?.frame);
    if let (Some(frame), Some(window)) = (frame, app.get_window(roster::MAIN))
        && let Err(e) = frame.apply(&window)
    {
        eprintln!("revlc: the window can't be put back: {e}");
    }
}

/// What was playing before "Restart ReVLC", once.
pub fn take_reopen() -> Option<Reopen> {
    state().as_mut()?.reopen.take()
}

impl Session {
    pub fn reopen(&self, was: Reopen) -> Res {
        self.change_playlist(|p| {
            p.repeat = was.repeat;
            p.set_shuffle(was.shuffle);
        });
        if was.items.is_empty() {
            self.emit_playlist();
            return Ok(());
        }
        let items: Vec<Item> = was.items.into_iter().map(Item::from).collect();
        let beside = items.get(was.current).and_then(|item| self.look_beside(item));
        let _transition = self.transition();
        let current = self.change_playlist(|p| p.add(items)) + was.current;
        self.emit_playlist();
        let options = |change: fn(&mut Vec<String>)| {
            if let Some(item) = self.playlist().items.get_mut(current).filter(|_| was.paused) {
                change(&mut item.user_options);
            }
        };
        // libVLC pauses it itself, before any sound; only this once.
        options(|o| o.push(":start-paused".into()));
        let result = self.play_index_locked(current, beside);
        options(|o| drop(o.pop()));
        result?;
        // Whatever Settings says about resuming: it never really stopped.
        *self.resume.lock().unwrap_or_else(|e| e.into_inner()) = (was.position > 0).then_some(PendingSeek::Seek { ms: was.position, announce: false, opened_there: false });
        Ok(())
    }
}

/// Media options that put what's changed here back to libVLC's defaults, for
/// a job whose result mustn't depend on them (a time to start at, a speed,
/// an encoder's own settings). All but those `keep` picks by name.
pub fn defaults_for_job(keep: fn(&str) -> bool) -> Vec<String> {
    let mut state = state();
    let Some(state) = state.as_mut() else { return Vec::new() };
    let mut changed = state.saved.active();
    // Those put back since the start may not all have taken.
    changed.extend(state.started_with.clone());
    changed.retain(|name, _| !keep(name));
    if changed.is_empty() {
        return Vec::new();
    }
    let known = known(state.instance.clone()).unwrap_or_default();
    known.iter().filter(|o| changed.contains_key(&o.name)).map(|o| arg(&o.name, &o.default).replacen("--", ":", 1)).collect()
}

/// The window `label` opens a video, with the options as they are now.
pub fn opened(label: &str) {
    if let Some(state) = state().as_mut() {
        state.opened_with.insert(label.to_string(), state.saved.active());
    }
}

/// Nothing is open in the window `label` any more.
pub fn closed(label: &str) {
    if let Some(state) = state().as_mut() {
        state.opened_with.remove(label);
    }
}

/// Something about the start to tell the user, once.
pub fn take_notice() -> Option<String> {
    state().as_mut()?.notice.take()
}

/// ReVLC has run for a while, or is closing in good order: whatever happens
/// from here on isn't a failed start.
pub fn started_well() {
    let mut state = state();
    let Some(state) = state.as_mut() else { return };
    let marker = state.dir.join(MARKER);
    if state.instance.is_none() || state.started_with.is_empty() || !marker.exists() {
        return;
    }
    let _ = std::fs::remove_file(marker);
    if !state.saved.proven && !state.saved.suspended && state.saved.active() == state.started_with {
        state.saved.proven = true;
        if let Err(e) = state.saved.save(&state.dir) {
            eprintln!("revlc: {e}");
        }
    }
}

impl State {
    fn on_command_line(&self, name: &str) -> bool {
        self.command_line.iter().any(|a| sets(a, name))
    }

    /// Gives the running libVLC the value, for whatever is opened next.
    fn apply(&self, name: &str, value: &Value) {
        let Some(instance) = &self.instance else { return };
        if self.on_command_line(name) {
            return;
        }
        if !instance.set_option(name, value) {
            eprintln!("revlc: libVLC didn't take {name}");
        }
        if let (true, Value::Str(chain)) = (matches!(name, "video-filter" | "audio-filter"), value) {
            set_base_chain(name, chain);
        }
    }

    /// Saves `next`, then gives libVLC what changed: the new values, and
    /// the defaults of those that went.
    fn change(&mut self, next: Saved, known: &[VlcOption]) -> Res {
        // Saved first: if that fails, nothing has changed.
        next.save(&self.dir)?;
        let (before, after) = (self.saved.active(), next.active());
        self.saved = next;
        for (name, value) in &after {
            if before.get(name) != Some(value) {
                self.apply(name, value);
            }
        }
        for name in before.keys().filter(|n| !after.contains_key(*n)) {
            if let Some(option) = known.iter().find(|o| o.name == *name) {
                self.apply(name, &option.default);
            }
        }
        // The web cache steps aside for options about web connections.
        let args: Vec<String> = after.iter().map(|(n, v)| arg(n, v)).chain(self.command_line.iter().cloned()).collect();
        webcache::set_vlc_args(&args);
        Ok(())
    }

    fn values(&self) -> Values {
        Values {
            values: self.saved.options.clone(),
            suspended: self.saved.suspended,
            restart: self.saved.active() != self.started_with,
            reopen: self.opened_with.values().any(|with| *with != self.saved.active()),
        }
    }
}

/// Whether an option can be changed under Advanced.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(tag = "is", content = "why", rename_all = "camelCase")]
enum Rule {
    Editable,
    /// ReVLC has its own setting for it, in this place.
    Elsewhere(Place),
    /// Can't be changed, and why.
    Fixed(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Place {
    General,
    Video,
    Audio,
    Subtitles,
    Input,
    Shortcuts,
    /// The Effects panel of a player window.
    Effects,
    /// The player's own controls.
    Player,
}

const WINDOW: &str = "It would take the picture out of ReVLC's window";
const INTERFACE: &str = "It's about VLC's own interface, which ReVLC doesn't have";
const PLUGINS: &str = "ReVLC decides where libVLC finds its plugins";
const STREAMING: &str = "It would send everything somewhere else instead of playing it";
const PLAYLIST: &str = "It's about VLC's own playlist; ReVLC has its own";

/// What ReVLC's own settings change in libVLC, from the one list of them.
static OWN: LazyLock<Vec<&'static str>> = LazyLock::new(|| vlc_config(&Settings::default(), &[]).into_iter().map(|(name, _)| name).collect());

fn rule(name: &str) -> Rule {
    use Rule::*;
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| name.starts_with(p));
    if name.starts_with("hotkeys-") {
        return Elsewhere(Place::General);
    }
    if starts(&["key-", "global-key-"]) {
        return Elsewhere(Place::Shortcuts);
    }
    if OWN.contains(&name) {
        return Elsewhere(if name == "play-and-stop" {
            Place::General
        } else if starts(&["sub-", "subsdec-", "freetype-", "video-title-"]) {
            Place::Subtitles
        } else if starts(&["audio", "spdif"]) {
            Place::Audio
        } else if name.ends_with("-caching") || starts(&["avcodec-", "videotoolbox"]) {
            Place::Input
        } else {
            Place::Video
        });
    }
    match name {
        "snapshot-path" | "video-on-top" | "fullscreen" => return Elsewhere(Place::Video),
        "vbi-opaque" | "audio-visual" | "effect-list" => return Elsewhere(Place::Player),
        "brightness" | "contrast" | "hue" | "saturation" | "gamma" | "blur-factor" | "transform-type" | "rotate-angle" | "equalizer-preset" | "equalizer-bands" | "equalizer-preamp"
        | "marq-marquee" | "marq-position" | "marq-opacity" | "marq-color" | "marq-size" | "marq-timeout" | "logo-file" | "logo-opacity" | "logo-position" => {
            return Elsewhere(Place::Effects);
        }
        // Each player window has its own volume.
        "auhal-volume" | "directx-volume" | "waveout-volume" | "mmdevice-volume" | "alsa-volume" | "oss-volume" => return Elsewhere(Place::Player),
        "snapshot-preview" | "snapshot-width" | "snapshot-height" => return Fixed("ReVLC takes snapshots itself, at the video's own size"),
        "osd" => return Fixed("ReVLC shows its own messages on the video"),
        "sout" | "sout-all" | "sout-keep" | "vlm-conf" => return Fixed(STREAMING),
        "vout" | "video-wallpaper" | "embedded-video" => return Fixed(WINDOW),
        "plugins-cache" | "plugins-scan" => return Fixed(PLUGINS),
        "keyboard-events" | "mouse-events" | "mouse-hide-timeout" => return Fixed("ReVLC handles the keyboard and mouse itself"),
        "services-discovery" => return Fixed("ReVLC looks for network places itself, on the Network page"),
        "vod-server" => return Fixed("ReVLC doesn't serve video to other computers"),
        "advanced" | "interact" | "volume-step" | "volume-save" | "open" | "lua-intf" | "lua-config" | "http-password" | "http-src" | "http-index" | "rc-host" | "cli-host" | "telnet-host"
        | "telnet-port" | "telnet-password" | "extrashort-jump-size" | "short-jump-size" | "medium-jump-size" | "long-jump-size" | "video-deco" => return Fixed(INTERFACE),
        "random" | "loop" | "repeat" | "play-and-exit" | "playlist-autostart" | "playlist-cork" | "media-library" | "playlist-tree" | "auto-preparse" => return Fixed(PLAYLIST),
        _ => {}
    }
    if name.strip_prefix("bookmark").is_some_and(|n| n.parse::<u8>().is_ok()) {
        return Fixed(PLAYLIST);
    }
    if name.ends_with("-audio-device") {
        return Elsewhere(Place::Audio);
    }
    // The Effects panel gives the filters it lists their values itself.
    let audio = effects::AUDIO_FILTERS.iter().flat_map(|f| f.params).any(|p| p.key == name);
    let video = || effects::VIDEO_FILTERS.iter().any(|f| name.strip_prefix(f.module).and_then(|rest| rest.strip_prefix('-')).is_some_and(|key| f.params.iter().any(|p| p.key == key)));
    if audio || video() {
        return Elsewhere(Place::Effects);
    }
    if cli::BLOCKED.contains(&name) {
        return Fixed(INTERFACE);
    }
    Editable
}

/// One option for the page, with whether it can be changed.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listed {
    #[serde(flatten)]
    option: VlcOption,
    rule: Rule,
    /// Given on the command line this time, which wins.
    command_line: bool,
}

/// What's changed from libVLC's defaults.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Values {
    values: BTreeMap<String, Value>,
    suspended: bool,
    /// libVLC started with something else, so some may need a restart.
    restart: bool,
    /// A video that's open started with something else.
    reopen: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    options: Vec<Listed>,
    #[serde(flatten)]
    values: Values,
}

/// libVLC's options, read once they're first needed: they can't change.
fn known(instance: Option<Arc<Instance>>) -> Result<&'static [VlcOption], String> {
    static KNOWN: Mutex<Option<&'static [VlcOption]>> = Mutex::new(None);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if known.is_none() {
        *known = Some(Vec::leak(instance.ok_or("the playback engine isn't running")?.options()?));
    }
    Ok(known.unwrap_or_default())
}

/// Runs `work` with the state and libVLC's options, off the main thread.
async fn with_state<T: Send + 'static>(work: impl FnOnce(&mut State, &'static [VlcOption]) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut state = state();
        let state = state.as_mut().ok_or("ReVLC is still starting")?;
        let known = known(state.instance.clone())?;
        work(state, known)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn advanced_options() -> Result<Page, String> {
    with_state(|state, known| {
        let options = known.iter().map(|o| Listed { rule: rule(&o.name), command_line: state.on_command_line(&o.name), option: o.clone() }).collect();
        Ok(Page { options, values: state.values() })
    })
    .await
}

/// Changes one option, or puts it back to its default (`None`).
#[tauri::command]
pub async fn advanced_set(name: String, value: Option<Value>) -> Result<Values, String> {
    with_state(move |state, known| {
        let option = known.iter().find(|o| o.name == name).ok_or("libVLC doesn't have that option")?;
        if !matches!(rule(&name), Rule::Editable) {
            return Err("that option can't be changed here".into());
        }
        let mut next = state.saved.clone();
        match value {
            Some(value) => {
                let value = option.accept(&value).ok_or("that isn't a value this option takes")?;
                if value == option.default { next.options.remove(&name) } else { next.options.insert(name, value) };
            }
            None => {
                next.options.remove(&name);
            }
        }
        if next.options != state.saved.options {
            next.proven = false;
            // Nothing left that could have been the problem.
            next.suspended &= !next.options.is_empty();
            state.change(next, known)?;
        }
        Ok(state.values())
    })
    .await
}

/// Puts every option back to its default.
#[tauri::command]
pub async fn advanced_reset() -> Result<Values, String> {
    with_state(|state, known| {
        state.change(Saved::default(), known)?;
        Ok(state.values())
    })
    .await
}

/// Turns options suspended after a failed start back on.
#[tauri::command]
pub async fn advanced_resume() -> Result<Values, String> {
    with_state(|state, known| {
        state.change(Saved { suspended: false, proven: false, ..state.saved.clone() }, known)?;
        Ok(state.values())
    })
    .await
}

/// Reopens what's playing where it is, so it picks up the changes.
#[tauri::command]
pub async fn advanced_reopen(player: Player) -> Result<Values, String> {
    let sessions = player.shared()?.sessions();
    let _ = tauri::async_runtime::spawn_blocking(move || {
        std::thread::scope(|s| sessions.iter().for_each(|session| drop(s.spawn(|| session.reload()))));
    })
    .await;
    with_state(|state, _| Ok(state.values())).await
}

/// Closes ReVLC as usual and opens it again, with what this window was playing.
#[tauri::command]
pub async fn advanced_restart(app: AppHandle, player: Player) {
    if !quit::may_restart(&app).await {
        return;
    }
    // Off the main thread, like the player's own Stop: stopping can wait
    // for the event thread, which can be waiting for the main thread.
    let stopping = app.clone();
    let _ = tauri::async_runtime::spawn_blocking(move || {
        if let Some(shared) = crate::shared_of(&stopping) {
            if let Some(session) = player.session.or_else(|| shared.sessions().pop()) {
                let frame = stopping.get_window(&session.label).and_then(|w| {
                    mini_player::leave(&w, &session);
                    Frame::of(&w).ok().flatten()
                });
                let dir = state().as_ref().map(|s| s.dir.clone());
                // Addresses can hold passwords.
                if let Some(Err(e)) = dir.map(|dir| store::write_json_private(&dir.join(REOPEN), &Reopen::of(&session, frame), false)) {
                    eprintln!("revlc: {e}");
                }
            }
            for session in shared.sessions() {
                session.save_progress(false);
                session.stop();
            }
        }
    })
    .await;
    app.request_restart();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vlc::options::Kind;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("revlc-advanced-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn arguments_are_written_as_libvlc_reads_them() {
        assert_eq!(arg("lua", &Value::Bool(false)), "--no-lua");
        assert_eq!(arg("gain", &Value::Float(1.5)), "--gain=1.5");
        assert_eq!(arg("socks", &Value::Str("a b=c".into())), "--socks=a b=c");
        for (arg, name) in [("--no-lua", "lua"), ("--nolua", "lua"), ("--socks=a=b", "socks"), ("--normvol=1", "normvol")] {
            assert!(sets(arg, name), "{arg}");
        }
        assert!(!sets("--socks=lua", "lua"));
    }

    #[test]
    fn values_fit_their_option() {
        assert_eq!(Kind::Float.accept(&Value::Int(2)), Some(Value::Float(2.0)));
        assert_eq!(Kind::Int.accept(&Value::Str("2".into())), None);
        assert_eq!(Kind::Text.accept(&Value::Str("a\nb\0".into())), Some(Value::Str("ab".into())));
        // Read back from the file as what they were.
        let all = [Value::Bool(true), Value::Int(-3), Value::Float(0.5), Value::Str("7".into())];
        assert_eq!(serde_json::from_str::<Vec<Value>>(&serde_json::to_string(&all).unwrap()).unwrap(), all);
    }

    #[test]
    fn every_option_revlc_sets_points_at_its_own_setting() {
        for name in OWN.iter() {
            assert!(matches!(rule(name), Rule::Elsewhere(_)), "{name}");
        }
        for name in cli::BLOCKED {
            assert!(!matches!(rule(name), Rule::Editable), "{name}");
        }
        assert_eq!(rule("pitch-shift"), Rule::Elsewhere(Place::Effects));
        assert_eq!(rule("sepia-intensity"), Rule::Elsewhere(Place::Effects));
        assert_eq!(rule("bookmark3"), Rule::Fixed(PLAYLIST));
        for name in ["bookmarks", "gain", "avcodec-threads", "http-reconnect", "video-filter", "clock-jitter"] {
            assert_eq!(rule(name), Rule::Editable, "{name}");
        }
    }

    #[test]
    fn names_that_reach_blocked_options_are_not_used() {
        for name in ["gain", "video-filter", "no-such-option", "http-reconnect"] {
            assert!(usable(name), "{name}");
        }
        for name in ["sout=#std{dst=x}", "sout", "no-embedded-video", "noembedded-video", "vlm-con", "extraint", "noembedded-vid", "", "-gain", "gain x"] {
            assert!(!usable(name), "{name}");
        }
    }

    #[test]
    fn a_start_that_never_settled_is_not_repeated() {
        let dir = dir("guard");
        // New options get one try; ones that have worked get two.
        assert_eq!(begin(&dir, false), Start::Try);
        assert_eq!(begin(&dir, false), Start::Skip);
        assert_eq!(begin(&dir, true), Start::Try);
        assert_eq!(begin(&dir, true), Start::Try);
        assert_eq!(begin(&dir, true), Start::Skip);
        // Skipping starts the count again, for when they're turned back on.
        assert_eq!(begin(&dir, false), Start::Try);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn suspended_and_uneditable_options_are_left_out() {
        let options = BTreeMap::from([("gain".to_string(), Value::Float(2.0)), ("vout".to_string(), Value::Str("dummy".into()))]);
        let saved = Saved { options, ..Default::default() };
        assert_eq!(saved.active().keys().collect::<Vec<_>>(), ["gain"]);
        assert!(Saved { suspended: true, ..saved.clone() }.active().is_empty());

        let dir = dir("save");
        saved.save(&dir).unwrap();
        assert_eq!(Saved::load(&dir), (saved, None));
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(dir.join(FILE)).unwrap().permissions()) & 0o777, 0o600);
        // No file at all for people who don't use it.
        Saved::default().save(&dir).unwrap();
        assert!(!dir.join(FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
