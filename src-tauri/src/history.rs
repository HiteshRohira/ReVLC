//! Recently played media with resume positions and thumbnails, stored as
//! JSON in the app's data directory.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const MAX_ENTRIES: usize = 60;
const SAVE_INTERVAL: Duration = Duration::from_secs(10);
/// Don't offer to resume within this many ms of the start or the end.
const RESUME_MARGIN: i64 = 15_000;
/// Subtitle files remembered for one entry.
const MAX_SUBTITLE_FILES: usize = 8;

/// Whether there's enough left to go on from `at`, in something this long.
pub fn worth_resuming(at: i64, length: i64) -> bool {
    at > RESUME_MARGIN && length > 0 && at < length - RESUME_MARGIN
}

/// Whether media that ended had played to `reached` ms (its last time update
/// before the end) close enough to its `length` to count as watched: within a
/// tenth of it, at least 3 s for time updates and at most what resuming
/// leaves out. One with no known length counts once it ends.
pub fn reached_the_end(reached: i64, length: i64) -> bool {
    length <= 0 || reached >= length - (length / 10).clamp(3_000, RESUME_MARGIN)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub uri: String,
    pub title: String,
    /// Last position in ms.
    pub position: i64,
    /// Duration in ms (0 when unknown).
    pub length: i64,
    /// Unix time of the last update, in seconds.
    pub updated: u64,
    pub finished: bool,
    /// The audio and subtitle tracks last picked, to pick again next time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<TrackPick>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<TrackPick>,
    /// Subtitle files added to it, oldest first, to add again next time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subtitle_files: Vec<String>,
}

/// Where something was left on another device.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// In ms, as `length`.
    pub time: i64,
    pub length: i64,
    /// Unix time of when, in seconds.
    pub at: u64,
}

impl Place {
    /// In the credits it's as good as watched.
    fn is_over(&self) -> bool {
        self.time >= self.length / 10 * 9
    }

    /// Where to go on from.
    pub fn resume_point(&self) -> Option<i64> {
        (self.time > RESUME_MARGIN && !self.is_over()).then_some(self.time)
    }
}

/// A track the user picked: by the engine's id and name, since the same
/// media lists its tracks the same way each time it's opened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TrackPick {
    /// None at all (subtitles off).
    Off,
    Track { id: i32, name: String },
    /// A subtitle file added to it, by its URI.
    File(String),
}

impl TrackPick {
    /// The id to select in `tracks` for this pick, if it's there.
    pub fn find(&self, tracks: &[crate::engine::Track]) -> Option<i32> {
        match self {
            TrackPick::Off => Some(-1),
            TrackPick::Track { id, name } => tracks
                .iter()
                .find(|t| t.id == *id && t.name == *name)
                .or_else(|| tracks.iter().find(|t| t.name == *name))
                .map(|t| t.id),
            TrackPick::File(_) => None,
        }
    }
}

/// Which kind of track a [`TrackPick`] is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackKind {
    Audio,
    Subtitle,
}

/// An entry as sent to the UI, with the path of its thumbnail if there is one.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiEntry {
    #[serde(flatten)]
    pub entry: Entry,
    pub thumb: Option<String>,
}

pub struct History {
    file: PathBuf,
    thumbs: PathBuf,
    /// Most recent first.
    entries: Vec<Entry>,
    dirty: bool,
    last_save: Instant,
    /// Where an unreadable history file was moved, to tell the user.
    pub damaged: Option<PathBuf>,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl History {
    pub fn load(data_dir: PathBuf, cache_dir: PathBuf) -> Self {
        let file = data_dir.join("history.json");
        let mut damaged = None;
        let mut entries: Vec<Entry> = match std::fs::read(&file).map(|bytes| serde_json::from_slice(&bytes)) {
            Ok(Ok(entries)) => entries,
            // Unreadable: keep it aside rather than overwrite it with an empty history.
            Ok(Err(e)) => {
                eprintln!("revlc: history.json is damaged: {e}");
                let aside = data_dir.join(format!("history-damaged-{}.json", now()));
                damaged = std::fs::rename(&file, &aside).is_ok().then_some(aside);
                Vec::new()
            }
            Err(_) => Vec::new(),
        };
        // Up to 0.2.16 a disc was listed under its address.
        for entry in &mut entries {
            if let Some(name) = crate::disc::name_of(&entry.title) {
                entry.title = name;
            }
        }
        let thumbs = cache_dir.join("thumbs");
        let _ = std::fs::create_dir_all(&thumbs);
        let _ = std::fs::create_dir_all(&data_dir);
        Self { file, thumbs, entries, dirty: false, last_save: Instant::now(), damaged }
    }

    pub fn thumb_path(&self, uri: &str) -> PathBuf {
        self.thumbs.join(thumb_name(uri))
    }

    /// Thumbnail for the library grid (a fixed frame, not the resume point).
    pub fn library_thumb_path(&self, uri: &str) -> PathBuf {
        library_thumb_path_in(&self.thumbs, uri)
    }

    fn find(&mut self, uri: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.uri == uri)
    }

    /// Marks `uri` as just opened, moving it to the front.
    pub fn touch(&mut self, uri: &str, title: &str) {
        let entry = match self.entries.iter().position(|e| e.uri == uri) {
            Some(i) => {
                let mut entry = self.entries.remove(i);
                // First opened by its bare address, and now under a name.
                if crate::playlist::named_by_address(uri, &entry.title) {
                    entry.title = title.to_string();
                }
                entry
            }
            None => Entry {
                uri: uri.to_string(),
                title: title.to_string(),
                position: 0,
                length: 0,
                updated: 0,
                finished: false,
                audio: None,
                subtitle: None,
                subtitle_files: Vec::new(),
            },
        };
        self.entries.insert(0, Entry { updated: now(), ..entry });
        for old in self.entries.drain(MAX_ENTRIES.min(self.entries.len())..) {
            let _ = std::fs::remove_file(self.thumbs.join(thumb_name(&old.uri)));
        }
        self.dirty = true;
    }

    /// Whether something new pushes out the oldest.
    pub fn is_full(&self) -> bool {
        self.entries.len() >= MAX_ENTRIES
    }

    /// What's in it, most recent first.
    pub fn uris(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.uri.clone()).collect()
    }

    /// Has `uri` replace `others`, links to the same thing, and go on from
    /// where the latest of them all was.
    pub fn take_over(&mut self, uri: &str, others: &[String]) {
        let is_other = |e: &Entry| others.contains(&e.uri);
        let Some(latest) = self.entries.iter().find(|e| e.uri == uri || is_other(e)).cloned() else { return };
        if !self.entries.iter().any(is_other) {
            return;
        }
        if latest.uri != uri {
            // The tracks are the other file's own.
            let (audio, subtitle, files) = self.tracks(uri);
            let entry = Entry { uri: uri.to_string(), audio, subtitle, subtitle_files: files, ..latest };
            self.entries.retain(|e| e.uri != uri);
            self.entries.insert(0, entry);
        }
        others.iter().for_each(|other| self.remove(other));
        self.dirty = true;
    }

    /// `uri` was opened but didn't play, so it was last played when it was
    /// `before` that.
    pub fn did_not_play(&mut self, uri: &str, before: u64) {
        if let Some(e) = self.find(uri) {
            e.updated = before;
            self.dirty = true;
        }
    }

    /// The file of `from` is at `to` now: the entry goes on as that one's,
    /// unless `to` was played later. Returns whether it was.
    pub fn moved(&mut self, from: &str, to: &str) -> bool {
        let played = |uri: &str| self.entries.iter().find(|e| e.uri == uri).map(|e| e.updated);
        let Some(left) = played(from).filter(|_| from != to) else { return false };
        if played(to).is_some_and(|later| later > left) {
            self.remove(from);
            return true;
        }
        self.entries.retain(|e| e.uri != to);
        if let Some(entry) = self.find(from) {
            entry.uri = to.to_string();
            if entry.title == crate::playlist::title_for(from) {
                entry.title = crate::playlist::title_for(to);
            }
        }
        self.dirty = true;
        false
    }

    pub fn title(&self, uri: &str) -> Option<String> {
        self.entries.iter().find(|e| e.uri == uri).map(|e| e.title.clone())
    }

    pub fn set_title(&mut self, uri: &str, title: &str) {
        if let Some(e) = self.find(uri) {
            e.title = title.to_string();
            self.dirty = true;
        }
    }

    /// Remembers `pick` as `uri`'s audio or subtitle track.
    pub fn set_track(&mut self, uri: &str, kind: TrackKind, pick: TrackPick) {
        if let Some(e) = self.find(uri) {
            let slot = match kind {
                TrackKind::Audio => &mut e.audio,
                TrackKind::Subtitle => &mut e.subtitle,
            };
            if slot.as_ref() != Some(&pick) {
                *slot = Some(pick);
                self.dirty = true;
            }
        }
    }

    /// Remembers a subtitle file added to `uri`, as the subtitles it shows.
    pub fn add_subtitle_file(&mut self, uri: &str, file: &str) {
        if let Some(e) = self.find(uri) {
            e.subtitle_files.retain(|f| f != file);
            e.subtitle_files.push(file.to_string());
            let extra = e.subtitle_files.len().saturating_sub(MAX_SUBTITLE_FILES);
            e.subtitle_files.drain(..extra);
            e.subtitle = Some(TrackPick::File(file.to_string()));
            self.dirty = true;
        }
    }

    /// The tracks and subtitle files remembered for `uri`.
    pub fn tracks(&self, uri: &str) -> (Option<TrackPick>, Option<TrackPick>, Vec<String>) {
        match self.entries.iter().find(|e| e.uri == uri) {
            Some(e) => (e.audio.clone(), e.subtitle.clone(), e.subtitle_files.clone()),
            None => (None, None, Vec::new()),
        }
    }

    pub fn update(&mut self, uri: &str, position: i64, length: i64) {
        if let Some(e) = self.find(uri) {
            e.position = position;
            if length > 0 {
                e.length = length;
            }
            e.finished = false;
            e.updated = now();
            self.dirty = true;
        }
    }

    /// `uri` was played elsewhere: goes on from there, unless it has been
    /// played here since. Only for one that's in the history, and returns
    /// whether it did.
    pub fn played_elsewhere(&mut self, uri: &str, place: &Place) -> bool {
        let played = self.has_played(uri);
        let Some(e) = self.find(uri) else { return false };
        if place.length <= 0 || played && e.updated >= place.at {
            return false;
        }
        e.finished = place.is_over();
        e.position = if e.finished { 0 } else { place.time.max(0) };
        e.length = place.length;
        e.updated = place.at;
        // The last played first.
        self.entries.sort_by_key(|e| std::cmp::Reverse(e.updated));
        self.dirty = true;
        true
    }

    /// Whether anything of `uri` was played, as far as the history knows.
    pub fn has_played(&self, uri: &str) -> bool {
        self.entries.iter().any(|e| e.uri == uri && (e.length > 0 || e.position > 0 || e.finished))
    }

    /// Marks `uri` as watched to its end, and records its `length` when
    /// known: a short clip can end before any progress update carried it.
    pub fn finish(&mut self, uri: &str, length: i64) {
        if let Some(e) = self.find(uri) {
            if length > 0 {
                e.length = length;
            }
            e.position = 0;
            e.finished = true;
            e.updated = now();
            self.dirty = true;
        }
    }

    pub fn remove(&mut self, uri: &str) {
        self.entries.retain(|e| e.uri != uri);
        let _ = std::fs::remove_file(self.thumb_path(uri));
        self.dirty = true;
    }

    /// Forgets `uri` if it has never played (no length or time on record):
    /// a file or stream that failed to open isn't anything to go back to.
    /// Returns whether it did.
    pub fn forget_unplayed(&mut self, uri: &str) -> bool {
        let unplayed = self.entries.iter().any(|e| e.uri == uri) && !self.has_played(uri);
        if unplayed {
            self.remove(uri);
        }
        unplayed
    }

    /// Where to resume `uri`, if it was left part-way through. Never for
    /// something with no known length (live radio or TV): its position is
    /// only how long it played, and there's nothing there to go back to.
    pub fn resume_point(&self, uri: &str) -> Option<i64> {
        let e = self.entries.iter().find(|e| e.uri == uri)?;
        (!e.finished && worth_resuming(e.position, e.length)).then_some(e.position)
    }

    /// Whether `uri` was left part-way through, and not in the credits.
    pub fn unfinished(&self, uri: &str) -> bool {
        self.resume_point(uri).is_some_and(|at| self.entries.iter().any(|e| e.uri == uri && at < e.length / 10 * 9))
    }

    /// What to write if the history changed (and, unless `force`, the last
    /// write was a while ago), for writing without holding the history.
    /// Report a failed write with [`History::save_failed`] so it's retried.
    pub fn unsaved(&mut self, force: bool) -> Option<(PathBuf, Vec<Entry>)> {
        if !self.dirty || (!force && self.last_save.elapsed() < SAVE_INTERVAL) {
            return None;
        }
        self.last_save = Instant::now();
        self.dirty = false;
        Some((self.file.clone(), self.entries.clone()))
    }

    pub fn save_failed(&mut self) {
        self.dirty = true;
    }

    pub fn list(&self) -> Vec<UiEntry> {
        self.entries
            .iter()
            .map(|e| UiEntry {
                entry: e.clone(),
                thumb: Some(self.thumb_path(&e.uri))
                    .filter(|p| p.exists())
                    .map(|p| p.to_string_lossy().into_owned()),
            })
            .collect()
    }

    /// Raw history entries, most recent first.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Merges remote history entries (last-write-wins by `updated`).
    /// Returns how many entries were updated or inserted.
    pub fn merge_entries(&mut self, incoming: &[MergeEntry]) -> usize {
        let max_updated = now().saturating_add(86_400);
        let mut merged = 0usize;

        for remote in incoming {
            if remote.uri.is_empty() || remote.updated > max_updated {
                continue;
            }
            let pos_ms = if remote.position.is_finite() {
                (remote.position * 1000.0).round().max(0.0) as i64
            } else {
                0
            };
            let len_ms = if remote.length.is_finite() {
                (remote.length * 1000.0).round().max(0.0) as i64
            } else {
                0
            };

            let matched_idx = self
                .entries
                .iter()
                .position(|e| e.uri == remote.uri)
                .or_else(|| {
                    // By name only from another computer: here it's another file.
                    // Many files share a name, so its length has to agree too.
                    if remote.uri.contains("://") || Path::new(&remote.uri).exists() {
                        return None;
                    }
                    let base = file_basename(&remote.uri)?;
                    let mut found = None;
                    for (idx, existing) in self.entries.iter().enumerate() {
                        if existing.uri.contains("://") {
                            continue;
                        }
                        let same_length = existing.length > 0 && len_ms > 0 && (existing.length - len_ms).abs() <= (len_ms / 50).max(5_000);
                        if same_length && file_basename(&existing.uri).is_some_and(|b| same_basename(b, base)) {
                            if found.is_some() {
                                // Ambiguous basename match: skip.
                                return None;
                            }
                            found = Some(idx);
                        }
                    }
                    found
                });

            if let Some(idx) = matched_idx {
                let existing = &mut self.entries[idx];
                if remote.updated > existing.updated {
                    existing.finished = remote.finished;
                    existing.position = if remote.finished { 0 } else { pos_ms };
                    if len_ms > 0 {
                        existing.length = len_ms;
                    }
                    existing.updated = remote.updated;
                    if existing.title.is_empty() && !remote.title.is_empty() {
                        existing.title = remote.title.clone();
                    }
                    merged += 1;
                }
            } else if is_syncable_stream(&remote.uri) || (!remote.uri.contains("://") && Path::new(&remote.uri).exists()) {
                let title = if remote.title.is_empty() {
                    file_basename(&remote.uri).unwrap_or(&remote.uri).to_string()
                } else {
                    remote.title.clone()
                };
                self.entries.push(Entry {
                    uri: remote.uri.clone(),
                    title,
                    position: if remote.finished { 0 } else { pos_ms },
                    length: len_ms,
                    updated: remote.updated,
                    finished: remote.finished,
                    audio: None,
                    subtitle: None,
                    subtitle_files: Vec::new(),
                });
                merged += 1;
            }
        }

        if merged > 0 {
            self.entries.sort_by_key(|e| std::cmp::Reverse(e.updated));
            for old in self.entries.drain(MAX_ENTRIES.min(self.entries.len())..) {
                let _ = std::fs::remove_file(self.thumbs.join(thumb_name(&old.uri)));
            }
            self.dirty = true;
        }
        merged
    }
}

/// One remote history entry to merge into [`History`], with times in seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct MergeEntry {
    pub uri: String,
    pub title: String,
    pub position: f64,
    pub length: f64,
    pub updated: u64,
    pub finished: bool,
}

fn file_basename(path: &str) -> Option<&str> {
    path.rsplit(['/', '\\']).find(|part| !part.is_empty())
}

fn same_basename(a: &str, b: &str) -> bool {
    if cfg!(any(target_os = "windows", target_os = "macos")) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

fn is_syncable_stream(uri: &str) -> bool {
    let lower = uri.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("rtsp://")
        || lower.starts_with("rtmp://")
}

pub fn library_thumb_path_in(thumbs: &Path, uri: &str) -> PathBuf {
    thumbs.join(format!("lib-{}", thumb_name(uri)))
}

fn thumb_name(uri: &str) -> String {
    let mut h = DefaultHasher::new();
    uri.hash(&mut h);
    format!("{:016x}.jpg", h.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Track;

    #[test]
    fn a_name_replaces_an_address_but_not_another_name() {
        let dir = std::env::temp_dir().join(format!("revlc-history-names-{}", std::process::id()));
        let mut h = History::load(dir.clone(), dir.clone());
        let uri = "https://example.com/ep1.mp3?from=feed";
        for (title, kept) in [("ep1.mp3", "ep1.mp3"), ("Episode one", "Episode one"), ("ep1.mp3", "Episode one"), ("Another", "Episode one")] {
            h.touch(uri, title);
            assert_eq!(h.title(uri).as_deref(), Some(kept));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn another_link_to_the_same_thing_goes_on_from_where_it_was() {
        let dir = std::env::temp_dir().join(format!("revlc-history-same-{}", std::process::id()));
        let mut h = History::load(dir.clone(), dir.clone());
        for uri in ["https://a/1", "https://other", "https://b/1"] {
            h.touch(uri, "Show S01E01");
            h.update(uri, 60_000, 1_200_000);
        }
        h.update("https://b/1", 300_000, 1_200_000);
        h.set_track("https://b/1", TrackKind::Audio, TrackPick::Off);
        h.take_over("https://c/1", &["https://a/1".into(), "https://b/1".into()]);
        h.touch("https://c/1", "Show S01E01");
        assert_eq!(h.uris(), ["https://c/1", "https://other"]);
        assert_eq!(h.resume_point("https://c/1"), Some(300_000));
        assert_eq!(h.tracks("https://c/1").0, None);
        h.take_over("https://c/1", &[]);
        assert_eq!(h.uris().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn picked_tracks_are_remembered_and_found_again() {
        let dir = std::env::temp_dir().join(format!("revlc-history-tracks-{}", std::process::id()));
        let mut h = History::load(dir.clone(), dir.clone());
        h.touch("https://example.com/film.mkv", "Film");
        let pick = TrackPick::Track { id: 4, name: "English - SDH - [English]".into() };
        h.set_track("https://example.com/film.mkv", TrackKind::Subtitle, pick.clone());
        h.set_track("https://example.com/film.mkv", TrackKind::Audio, TrackPick::Track { id: 1, name: "Main".into() });
        let (audio, subtitle, files) = h.tracks("https://example.com/film.mkv");
        assert_eq!(subtitle, Some(pick.clone()));
        assert!(audio.is_some() && files.is_empty());
        // Unknown media remembers nothing.
        h.set_track("https://example.com/other.mkv", TrackKind::Audio, TrackPick::Off);
        assert_eq!(h.tracks("https://example.com/other.mkv"), (None, None, vec![]));

        let track = |id, name: &str| Track { id, name: name.into() };
        // Same id and name; then the name alone; never a different track.
        assert_eq!(pick.find(&[track(3, "English - [English]"), track(4, "English - SDH - [English]")]), Some(4));
        assert_eq!(pick.find(&[track(-1, "Disable"), track(7, "English - SDH - [English]")]), Some(7));
        assert_eq!(pick.find(&[track(4, "French - [French]")]), None);
        assert_eq!(TrackPick::Off.find(&[]), Some(-1));

        // An added file becomes the pick, once each, the newest last.
        for f in ["a.srt", "b.srt", "a.srt"] {
            h.add_subtitle_file("https://example.com/film.mkv", f);
        }
        let (_, subtitle, files) = h.tracks("https://example.com/film.mkv");
        assert_eq!(subtitle, Some(TrackPick::File("a.srt".into())));
        assert_eq!(files, ["b.srt", "a.srt"]);
        for i in 0..20 {
            h.add_subtitle_file("https://example.com/film.mkv", &format!("{i}.srt"));
        }
        assert_eq!(h.tracks("https://example.com/film.mkv").2.len(), MAX_SUBTITLE_FILES);

        // Old history files without them still load.
        let old: Vec<Entry> =
            serde_json::from_str(r#"[{"uri":"x","title":"x","position":0,"length":0,"updated":0,"finished":false}]"#).unwrap();
        assert!(old[0].subtitle.is_none() && old[0].subtitle_files.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_media_that_never_played_is_forgotten_after_failing() {
        let dir = std::env::temp_dir().join(format!("revlc-history-unplayed-{}", std::process::id()));
        let mut h = History::load(dir.clone(), dir.clone());
        h.touch("/missing.mp4", "missing");
        h.touch("/film.mp4", "film");
        h.update("/film.mp4", 30_000, 120_000);
        // Live radio has no length, only how long it played.
        h.touch("http://radio.example/stream", "radio");
        h.update("http://radio.example/stream", 60_000, 0);
        assert!(h.forget_unplayed("/missing.mp4"));
        assert!(!h.forget_unplayed("/film.mp4"));
        assert!(!h.forget_unplayed("http://radio.example/stream"));
        assert!(!h.forget_unplayed("/never-opened.mp4"));
        let uris: Vec<_> = h.list().into_iter().map(|e| e.entry.uri).collect();
        assert_eq!(uris, ["http://radio.example/stream", "/film.mp4"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_media_played_to_its_end_counts_as_watched() {
        assert!(reached_the_end(119_750, 120_000));
        assert!(reached_the_end(108_000, 120_000), "within a tenth of the end");
        // A truncated file that stops at 0:58 after a seek to 1:33 of 2:00.
        assert!(!reached_the_end(58_000, 120_000));
        assert!(!reached_the_end(93_000, 120_000));
        assert!(reached_the_end(0, 0), "no known length: ending is the end");
        assert!(reached_the_end(7_800, 8_000));
        assert!(reached_the_end(0, 900), "a clip shorter than its first time update");
        // A 12 s clip whose data stops at 2 s.
        assert!(!reached_the_end(2_000, 12_000));
        assert!(reached_the_end(7_190_000, 7_200_000) && !reached_the_end(7_180_000, 7_200_000), "at most 15 s short");
    }

    fn history() -> History {
        let dir = std::env::temp_dir().join(format!("revlc-history-test-{}", std::process::id()));
        History::load(dir.join("data"), dir.join("cache"))
    }

    #[test]
    fn resume_only_mid_way() {
        let mut h = history();
        h.touch("a", "A");
        h.update("a", 5_000, 600_000);
        assert_eq!(h.resume_point("a"), None);
        h.update("a", 120_000, 600_000);
        assert_eq!(h.resume_point("a"), Some(120_000));
        h.update("a", 595_000, 600_000);
        assert_eq!(h.resume_point("a"), None);
        h.update("a", 120_000, 600_000);
        h.finish("a", 0);
        assert_eq!(h.resume_point("a"), None);
    }

    #[test]
    fn live_streams_never_resume() {
        let mut h = history();
        h.touch("http://radio.example/live", "Radio");
        h.update("http://radio.example/live", 32_000, 0);
        assert_eq!(h.resume_point("http://radio.example/live"), None);
    }

    #[test]
    fn damaged_file_is_kept_aside() {
        let dir = std::env::temp_dir().join(format!("revlc-history-damaged-{}", std::process::id()));
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("history.json"), b"[{\"uri\": tru").unwrap();
        let h = History::load(data.clone(), dir.join("cache"));
        assert!(h.entries.is_empty());
        let aside = h.damaged.clone().unwrap();
        assert_eq!(std::fs::read(&aside).unwrap(), b"[{\"uri\": tru");
        assert!(!data.join("history.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn touch_moves_to_front() {
        let mut h = history();
        h.touch("a", "A");
        h.touch("b", "B");
        h.touch("a", "A");
        assert_eq!(h.entries.iter().map(|e| e.uri.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    }

    #[test]
    fn merge_entries_matches_exact_unique_basename_and_streams() {
        let dir = std::env::temp_dir().join(format!("revlc-history-merge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let existing_file = dir.join("Movie.mkv");
        std::fs::write(&existing_file, b"ok").unwrap();

        let mut h = History::load(dir.join("data"), dir.join("cache"));
        h.touch("/local/Series/Episode01.mkv", "Episode 1");
        h.update("/local/Series/Episode01.mkv", 10_000, 1_800_000);
        // Set deterministic old timestamp on local entry.
        h.entries[0].updated = 1_000;

        let future = now() + 200_000;
        let merged = h.merge_entries(&[
            // Ignored: empty uri and far-future timestamp.
            MergeEntry { uri: "".into(), title: "Empty".into(), position: 10.0, length: 100.0, updated: 2_000, finished: false },
            MergeEntry { uri: "https://example.org/future.mp4".into(), title: "Future".into(), position: 10.0, length: 100.0, updated: future, finished: false },
            // Basename match from another OS path, newer updated wins.
            MergeEntry { uri: r"C:\Shows\Episode01.mkv".into(), title: "Ep 1".into(), position: 300.0, length: 1800.0, updated: 2_000, finished: false },
            // New stream inserted.
            MergeEntry { uri: "https://example.org/stream.m3u8".into(), title: "Stream".into(), position: 50.0, length: 500.0, updated: 3_000, finished: false },
            // Existing local file on disk inserted.
            MergeEntry { uri: existing_file.to_string_lossy().into_owned(), title: "Movie".into(), position: 0.0, length: 7200.0, updated: 4_000, finished: true },
            // Non-existent local file not inserted.
            MergeEntry { uri: "/nonexistent/other.mkv".into(), title: "Gone".into(), position: 5.0, length: 60.0, updated: 5_000, finished: false },
        ]);
        assert_eq!(merged, 3);
        assert_eq!(h.entries.len(), 3);
        assert_eq!(h.entries[0].uri, existing_file.to_string_lossy());
        assert!(h.entries[0].finished);
        assert_eq!(h.entries[1].uri, "https://example.org/stream.m3u8");
        assert_eq!(h.entries[2].uri, "/local/Series/Episode01.mkv");
        assert_eq!(h.entries[2].position, 300_000);

        let entry = |uri: String, length| MergeEntry { uri, title: String::new(), position: 9.0, length, updated: 6_000, finished: false };
        // Without a length on either side, nothing says it's the same one.
        let without = |h: &mut History, remote| h.merge_entries(&[entry(r"D:\Other\Episode01.mkv".into(), remote)]);
        assert_eq!(without(&mut h, 0.0), 0);
        h.entries[2].length = 0;
        assert_eq!(without(&mut h, 1800.0), 0);
        h.entries[2].length = 1_800_000;

        // The same name elsewhere on this disk, or with another length, is another file.
        let other = dir.join("Episode01.mkv");
        std::fs::write(&other, b"ok").unwrap();
        assert_eq!(h.merge_entries(&[entry(r"D:\Other\Episode01.mkv".into(), 2400.0), entry(other.to_string_lossy().into_owned(), 1800.0)]), 1);
        assert_eq!(h.entries.iter().find(|e| e.uri.starts_with("/local/")).unwrap().position, 300_000);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
