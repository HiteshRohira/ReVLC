//! Settings kept for one video: what the player menu's "Remember for this
//! video" switch does. A video that has them starts with its own speed,
//! delays, picture and sound; the next one gets back what was there before.
//!
//! The current values live in the window's [`Session`] and are only written
//! to video-settings.json for videos with the switch on, so nobody else has
//! the file. The audio and subtitle tracks picked are in the history instead,
//! for every video.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::effects::{AUDIO_FILTERS, Effects};
use crate::playlist::Item;
use crate::{Play, Player, Res, Session, cli, file_uri, off_main, open_routed, store, unix_ms};

/// How many videos are kept; past that, the ones changed longest ago go.
const MAX: usize = 500;

/// What the player is set to, besides its [`Effects`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Look {
    /// In ms. Every video starts without delays, so these aren't global.
    #[serde(skip_serializing_if = "is_zero")]
    pub audio_delay: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub subtitle_delay: i64,
    pub rate: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aspect: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crop: Option<String>,
    /// The method, "" for off, or `None` while it's left to Settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deinterlace: Option<String>,
    /// Zoomed in or out from the preset in [`Effects`], and the spot of the
    /// picture that's in the middle (see `picture`).
    #[serde(skip_serializing_if = "is_one")]
    pub magnify: f64,
    #[serde(skip_serializing_if = "is_middle")]
    pub centre: (f64, f64),
}

fn is_zero(ms: &i64) -> bool {
    *ms == 0
}

fn is_one(magnify: &f64) -> bool {
    *magnify == 1.0
}

fn is_middle(centre: &(f64, f64)) -> bool {
    *centre == (0.5, 0.5)
}

impl Default for Look {
    fn default() -> Self {
        Self { audio_delay: 0, subtitle_delay: 0, rate: 1.0, aspect: None, crop: None, deinterlace: None, magnify: 1.0, centre: (0.5, 0.5) }
    }
}

/// One video's settings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Kept {
    #[serde(flatten)]
    look: Look,
    effects: Effects,
    /// Only if the user asked for the volume too.
    #[serde(skip_serializing_if = "Option::is_none")]
    volume: Option<i32>,
    /// libVLC options to open it with, like ":network-caching=3000".
    #[serde(skip_serializing_if = "Vec::is_empty")]
    options: Vec<String>,
    /// When it last changed, in Unix ms.
    changed: u64,
}

/// The videos with settings of their own, by URI. Read when the first video
/// is opened.
pub struct Store {
    file: PathBuf,
    map: Mutex<Option<BTreeMap<String, Kept>>>,
}

impl Store {
    pub fn new(data_dir: &Path) -> Self {
        Self { file: data_dir.join("video-settings.json"), map: Mutex::new(None) }
    }

    /// Runs `f` on the videos. `Err` tells what became of a damaged file;
    /// the list starts empty then.
    fn with<T>(&self, f: impl FnOnce(&mut BTreeMap<String, Kept>) -> T) -> (T, Option<String>) {
        let mut map = self.map.lock().unwrap_or_else(|e| e.into_inner());
        let mut damaged = None;
        let map = map.get_or_insert_with(|| match store::read_json(&self.file) {
            Ok(map) => map.unwrap_or_default(),
            Err(e) => {
                let kept = e.aside.map(|p| format!(" The old file is kept at {}", p.display())).unwrap_or_default();
                damaged = Some(format!("The settings remembered for your videos couldn't be read, so none are.{kept}"));
                BTreeMap::new()
            }
        });
        (f(map), damaged)
    }

    /// The file of `from` is at `to` now, which keeps its own if it has some.
    pub fn moved(&self, from: &str, to: &str) -> Res {
        if from == to {
            return Ok(());
        }
        let (kept, own) = self.with(|map| (map.get(from).cloned(), map.contains_key(to))).0;
        match kept {
            Some(kept) if !own => self.set(to, Some(kept)).and_then(|()| self.set(from, None)),
            _ => self.set(from, None),
        }
    }

    /// Keeps `kept` for `uri`, or nothing. Leaves the file alone when that's
    /// what it says already.
    fn set(&self, uri: &str, kept: Option<Kept>) -> Res {
        self.with(|map| {
            match kept {
                Some(kept) => {
                    if map.get(uri).is_some_and(|old| Kept { changed: kept.changed, ..old.clone() } == kept) {
                        return Ok(());
                    }
                    map.insert(uri.to_string(), kept);
                    while map.len() > MAX
                        && let Some(oldest) = map.iter().min_by_key(|(_, k)| k.changed).map(|(uri, _)| uri.clone())
                    {
                        map.remove(&oldest);
                    }
                }
                None => {
                    if map.remove(uri).is_none() {
                        return Ok(());
                    }
                }
            }
            store::write_json_durable(&self.file, map, false)
        })
        .0
    }
}

/// What to go back to when another video plays.
#[derive(Clone, Debug, Default)]
struct Global {
    look: Look,
    effects: Effects,
    /// Only while this video has a volume of its own.
    volume: Option<i32>,
}

/// A window's part of it: what its player is set to now.
#[derive(Default)]
pub struct Now {
    uri: String,
    /// Whether its settings can be remembered.
    able: bool,
    look: Look,
    /// Set while the video open now has settings of its own.
    global: Option<Global>,
    /// How things were when it was opened: global again once it gets some.
    at_open: Global,
    options: Vec<String>,
    /// The delays are still to be set: libVLC only takes them while playing.
    delays_due: bool,
    /// The volume when it was opened, for when it gets one of its own.
    volume_at_open: i32,
    /// Changed since it was written.
    dirty: bool,
    /// Changing over to another video, so nothing here is this one's yet.
    changing: bool,
}

/// What the UI shows of it, sent as `player://kept`.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    /// Whether what's playing can have settings of its own.
    available: bool,
    on: bool,
    volume: bool,
    options: String,
    aspect: Option<String>,
    crop: Option<String>,
    /// `None` while it's left to Settings.
    deinterlace: Option<bool>,
}

impl Session {
    fn kept(&self) -> MutexGuard<'_, Now> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn kept_view(&self) -> View {
        let now = self.kept();
        View {
            available: !now.uri.is_empty() && now.able,
            on: now.global.is_some(),
            volume: now.global.as_ref().is_some_and(|g| g.volume.is_some()),
            options: now.options.join(" "),
            aspect: now.look.aspect.clone(),
            crop: now.look.crop.clone(),
            deinterlace: now.look.deinterlace.as_ref().map(|m| !m.is_empty()),
        }
    }

    /// Gets the player ready for `item`: its own settings if it has some,
    /// else the global ones. Returns the libVLC options to open it with.
    /// Transition lock held.
    pub fn kept_open(&self, item: &Item) -> Vec<String> {
        self.kept_save();
        let kept = if item.in_history() {
            let (kept, damaged) = self.kept_store.with(|map| map.get(&item.uri).cloned());
            if let Some(text) = damaged {
                self.notice("error", text);
            }
            kept
        } else {
            None
        };
        let effects = self.effects().clone();
        let (look, effects, volume) = {
            let mut now = self.kept();
            // Delays go with the video, in libVLC too.
            (now.look.audio_delay, now.look.subtitle_delay) = (0, 0);
            let mut global = now.global.take().unwrap_or_else(|| Global { look: now.look.clone(), effects, volume: None });
            (now.uri, now.able) = (item.uri.clone(), item.in_history());
            // Read from a file, but trusted like what's typed: checked again.
            now.options = kept.iter().flat_map(|k| &k.options).filter_map(|o| parse_options(o).ok()).flatten().collect();
            now.at_open = Global { volume: None, ..global.clone() };
            now.changing = true;
            let back = global.volume.take();
            now.volume_at_open = back.unwrap_or_else(|| self.chosen_volume.load(Ordering::Relaxed));
            match kept {
                Some(kept) => {
                    if kept.volume.is_some() {
                        global.volume = Some(now.volume_at_open);
                    }
                    now.global = Some(global);
                    (kept.look, kept.effects, kept.volume.or(back))
                }
                None => (global.look, global.effects, back),
            }
        };
        self.kept_apply(look, effects, volume);
        self.kept().changing = false;
        self.emit("player://kept", self.kept_view());
        self.user_options(item)
    }

    /// The options the user gave: the video's own, then those it was opened
    /// with this time, which win.
    pub fn user_options(&self, item: &Item) -> Vec<String> {
        [self.kept().options.clone(), item.user_options.clone()].concat()
    }

    /// Nothing is open any more: saves the video's settings and goes back to
    /// the global ones, so what's changed until the next one isn't taken for
    /// this one's. Transition lock held.
    pub fn kept_end(&self) {
        self.kept_save();
        let global = {
            let mut now = self.kept();
            if now.uri.is_empty() {
                return;
            }
            let global = now.global.take();
            now.uri.clear();
            now.options.clear();
            now.delays_due = false;
            (now.look.audio_delay, now.look.subtitle_delay) = (0, 0);
            global
        };
        if let Some(Global { look, effects, volume }) = global {
            self.kept_apply(look, effects, volume);
        }
        self.emit("player://kept", self.kept_view());
    }

    /// Sets the player to `look` and `effects`, touching only what differs.
    fn kept_apply(&self, look: Look, effects: Effects, volume: Option<i32>) {
        let engine = &*self.engine;
        let before = std::mem::replace(&mut self.kept().look, look.clone());
        let previous = self.effects().clone();
        // The teletext background is every window's, not the video's.
        let effects = Effects { teletext_transparent: previous.teletext_transparent, ..effects };
        let without_delays = |look: &Look| Look { audio_delay: 0, subtitle_delay: 0, ..look.clone() };
        if without_delays(&before) != without_delays(&look) || previous != effects {
            // The player has to exist to be set up.
            engine.prepare();
        }
        self.kept().delays_due = look.audio_delay != 0 || look.subtitle_delay != 0;
        if look.rate != before.rate {
            engine.set_rate(look.rate);
        }
        self.place_look(&before, &look, &effects);
        if look.deinterlace != before.deinterlace {
            match &look.deinterlace {
                Some(mode) => engine.set_deinterlace(Some(mode.as_str()).filter(|m| !m.is_empty())),
                None => {
                    let settings = self.settings().clone();
                    engine.reset_deinterlace(&settings);
                }
            }
        }
        if previous != effects {
            if previous.equalizer != effects.equalizer {
                engine.apply_equalizer(&effects);
            }
            if previous.stereo != effects.stereo {
                engine.set_stereo_mode(effects.stereo);
            }
            if previous.adjust != effects.adjust {
                engine.apply_adjust(&effects);
            }
            if previous.filters != effects.filters || previous.transform != effects.transform {
                engine.apply_video_filters(&effects);
            }
            if AUDIO_FILTERS.iter().any(|f| previous.filters.get(f.id) != effects.filters.get(f.id)) {
                engine.apply_audio_filters(&effects, &previous);
            }
            if previous.logo != effects.logo {
                engine.apply_logo(&effects.logo);
            }
            if previous.marquee != effects.marquee {
                engine.apply_marquee(&effects.marquee);
            }
            self.update_effects(|e| *e = effects);
        }
        if let Some(volume) = volume {
            // Not saved as the volume to start with, like a change by hand.
            let _setting = self.volume_lock.lock().unwrap_or_else(|e| e.into_inner());
            self.chosen_volume.store(volume, Ordering::Relaxed);
            engine.set_start_volume(volume);
            engine.set_volume(volume);
        }
    }

    /// The video reopens, or has started: libVLC forgot its delays, or can
    /// take them now.
    pub fn kept_reopened(&self) {
        let mut now = self.kept();
        now.delays_due = now.look.audio_delay != 0 || now.look.subtitle_delay != 0;
    }

    pub fn kept_playing(&self) {
        let (audio, subtitle) = {
            let mut now = self.kept();
            if !std::mem::take(&mut now.delays_due) {
                return;
            }
            (now.look.audio_delay, now.look.subtitle_delay)
        };
        if audio != 0 {
            self.engine.set_audio_delay(audio);
        }
        if subtitle != 0 {
            self.engine.set_subtitle_delay(subtitle);
        }
    }

    /// The user changed something [`Look`] holds.
    pub fn adjusted(&self, change: impl FnOnce(&mut Look)) {
        change(&mut self.kept().look);
        self.kept_changed();
    }

    /// The subtitle delay currently kept for this video (0 unless set/remembered).
    pub fn kept_subtitle_delay(&self) -> i64 {
        self.kept().look.subtitle_delay
    }

    /// The user changed the volume: whether it's this video's own, and so
    /// not the one to start with next time.
    pub fn kept_volume(&self) -> bool {
        let own = self.kept().global.as_ref().is_some_and(|g| g.volume.is_some());
        if own {
            self.kept_changed();
        }
        own
    }

    /// The video's settings, if it has any, are to be written: along with
    /// its position, every few seconds and whenever it stops.
    pub fn kept_changed(&self) {
        let mut now = self.kept();
        now.dirty |= now.global.is_some() && !now.changing;
    }

    /// Writes the video's settings now, if it has any and they've changed.
    pub fn kept_save(&self) {
        if !std::mem::take(&mut self.kept().dirty) {
            return;
        }
        if let Err(e) = self.kept_write() {
            self.notice("error", e);
        }
    }

    fn kept_write(&self) -> Res {
        let effects = self.effects().clone();
        let (uri, kept) = {
            let now = self.kept();
            let Some(global) = now.global.as_ref().filter(|_| !now.changing) else { return Ok(()) };
            let volume = global.volume.map(|_| self.chosen_volume.load(Ordering::Relaxed));
            (now.uri.clone(), Kept { look: now.look.clone(), effects, volume, options: now.options.clone(), changed: unix_ms() })
        };
        self.kept_store.set(&uri, Some(kept))
    }

    /// Turns the switch on or off, with or without the volume, and with
    /// these options. Off forgets the video's settings and goes back to the
    /// global ones. Reopens the video if its options changed.
    pub fn kept_set(&self, on: bool, volume: bool, options: Vec<String>) -> Res {
        let reopen = {
            let _transition = self.transition();
            let (reopen, back) = {
                let mut now = self.kept();
                if now.uri.is_empty() || !now.able {
                    return Err("ReVLC can't remember settings for this".into());
                }
                let options = if on { options } else { Vec::new() };
                let reopen = now.options != options;
                now.options = options;
                if on {
                    let (at_open, usual) = (now.at_open.clone(), now.volume_at_open);
                    let global = now.global.get_or_insert(at_open);
                    let back = if volume {
                        // Until now, a change was to the usual one.
                        if global.volume.is_none() {
                            global.volume = Some(usual);
                            self.shared.remember_volume(usual);
                        }
                        None
                    } else {
                        global.volume.take()
                    };
                    (reopen, back.map(|v| (now.look.clone(), self.effects().clone(), Some(v))))
                } else {
                    (reopen, now.global.take().map(|g| (g.look, g.effects, g.volume)))
                }
            };
            if on {
                self.kept_write()?;
            } else {
                let uri = self.kept().uri.clone();
                self.kept_store.set(&uri, None)?;
            }
            if let Some((look, effects, volume)) = back {
                let delays = (look.audio_delay, look.subtitle_delay);
                self.kept_apply(look, effects, volume);
                self.kept().delays_due = false;
                self.engine.set_audio_delay(delays.0);
                self.engine.set_subtitle_delay(delays.1);
            }
            reopen
        };
        self.emit("player://kept", self.kept_view());
        self.emit_state();
        if reopen {
            self.reload();
        }
        Ok(())
    }
}

/// libVLC options as VLC's Open dialog takes them, ":start-time=30
/// :network-caching=3000". A value may hold spaces: the next option starts
/// at a space and a colon (or two dashes).
pub fn parse_options(text: &str) -> Result<Vec<String>, String> {
    let mut found: Vec<String> = Vec::new();
    for word in text.split_inclusive(char::is_whitespace) {
        let body = word.strip_prefix(':').or_else(|| word.strip_prefix("--"));
        match (body, found.last_mut()) {
            (Some(body), _) => found.push(body.to_string()),
            (None, Some(last)) => last.push_str(word),
            (None, None) if word.trim().is_empty() => {}
            (None, None) => return Err(format!("“{}” isn't an option: they start with a colon, like :network-caching=3000", word.trim())),
        }
    }
    let mut options = Vec::new();
    for option in found {
        let option = option.trim();
        let (name, value) = option.split_once('=').map_or((option, None), |(n, v)| (n, Some(v)));
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            return Err(format!("“:{option}” isn't an option"));
        }
        // libVLC takes both --no-name and --noname.
        if [Some(name), name.strip_prefix("no-"), name.strip_prefix("no")].iter().flatten().any(|n| cli::BLOCKED.contains(n)) {
            return Err(format!("“:{name}” can't be used in ReVLC"));
        }
        options.push(match value {
            Some(file) if name == "input-slave" => input_slave(file),
            Some(value) => format!(":{name}={value}"),
            None => format!(":{name}"),
        });
    }
    Ok(options)
}

/// The option to play `file`, a path or an address, along.
fn input_slave(file: &str) -> String {
    // libVLC wants the address of a file, not its path.
    format!(":input-slave={}", if file.contains("://") { file.to_string() } else { file_uri(file) })
}

/// Opens `uris` with libVLC options for just this time, and perhaps another
/// file to play along.
#[tauri::command]
pub async fn open_with_options(app: tauri::AppHandle, player: Player, uris: Vec<String>, options: String, slave: Option<String>) -> Res {
    let mut options = parse_options(&options)?;
    if let Some(slave) = slave {
        options.push(input_slave(&slave));
    }
    let (shared, here) = (player.shared()?.clone(), player.core()?.clone());
    tauri::async_runtime::spawn_blocking(move || open_routed(&app, &shared, Some(here), uris, Play::Any, options).map(|_| ()))
        .await
        .map_err(|e| e.to_string())?
}

/// The "Remember for this video" switch, and what else it keeps.
#[tauri::command]
pub async fn keep_video_settings(player: Player, on: bool, volume: bool, options: String) -> Res {
    let options = parse_options(&options)?;
    off_main(player, move |core| core.kept_set(on, volume, options)).await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_are_read_the_way_vlc_writes_them() {
        assert_eq!(parse_options(" :start-time=30  :no-audio --network-caching=3000 ").unwrap(), [":start-time=30", ":no-audio", ":network-caching=3000"]);
        assert_eq!(parse_options(":meta-title=My film: part 2 :avi-index=1").unwrap(), [":meta-title=My film: part 2", ":avi-index=1"]);
        assert_eq!(parse_options(":input-slave=http://a.example/b.mp3").unwrap(), [":input-slave=http://a.example/b.mp3"]);
        assert!(parse_options("").unwrap().is_empty());
        for bad in ["start-time=30", ":", ":=3", ":sout=#file{dst=x}", ":no-embedded-video", ":noembedded-video"] {
            assert!(parse_options(bad).is_err(), "{bad}");
        }
        #[cfg(unix)]
        assert_eq!(parse_options(":input-slave=/Music/a b.mp3").unwrap(), [":input-slave=file:///Music/a%20b.mp3"]);
    }

    #[test]
    fn the_store_keeps_the_latest_and_reads_partial_entries() {
        let dir = std::env::temp_dir().join(format!("revlc-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::new(&dir);
        store.set("a", None).unwrap();
        assert!(!dir.join("video-settings.json").exists(), "nothing is written until it's used");
        for i in 0..MAX as u64 + 3 {
            store.map.lock().unwrap().get_or_insert_default().insert(format!("{i}"), Kept { changed: i, ..Default::default() });
        }
        store.set("last", Some(Kept { changed: 10_000, volume: Some(40), ..Default::default() })).unwrap();
        let again = Store::new(&dir);
        assert_eq!(again.with(|m| m.len()).0, MAX);
        assert_eq!(again.with(|m| (m.contains_key("0"), m["last"].volume)).0, (false, Some(40)));
        std::fs::write(dir.join("video-settings.json"), r#"{"b":{"crop":"4:3"}}"#).unwrap();
        let b = Store::new(&dir).with(|m| m["b"].clone()).0;
        assert_eq!((b.look.crop.as_deref(), b.look.rate, b.effects), (Some("4:3"), 1.0, Effects::default()));
        // Found again under another name: with its settings, unless that has some.
        let store = Store::new(&dir);
        store.moved("b", "c").unwrap();
        store.set("old", Some(Kept { volume: Some(10), ..Default::default() })).unwrap();
        store.moved("old", "c").unwrap();
        assert_eq!(store.with(|m| (m.len(), m["c"].look.crop.clone(), m["c"].volume)).0, (1, Some("4:3".into()), None));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
