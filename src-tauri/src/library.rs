//! Library folders: a persisted list of directories whose media we show,
//! plus helpers to find media files inside folders.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use serde::Serialize;

// Media VLC registers for on macOS, for folder scans. Leaves out
// extensions other files share (".ps" PostScript, ".rec", ".mod", ".it"):
// those still open from Finder, but a scan would pick up non-media.
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mkv", "webm", "mov", "qt", "avi", "ts", "m2ts", "mts", "m2t", "mt2s", "tp", "mpg", "mpeg", "m1v",
    "m2v", "m2p", "wmv", "flv", "f4v", "ogv", "ogm", "ogx", "3gp", "3g2", "vob", "vro", "evo", "divx", "rm",
    "rmvb", "asf", "dv", "mxf", "gxf", "wtv", "nsv", "nuv", "tod", "bik", "crf", "axv", "anx", "dav", "xesc",
];
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "m4a", "m4b", "aac", "ac3", "eac3", "flac", "wav", "ogg", "oga", "opus", "spx", "wma", "alac", "aif",
    "aiff", "aifc", "ape", "mka", "wv", "tta", "mpc", "dts", "mlp", "aob", "m2a", "mp1", "mp2", "mpa", "amr", "oma",
    "voc", "vqf", "axa", "mid", "midi", "rmi", "xm", "s3m",
];
// Includes Matroska subtitles (.mks), which hold no video, as VLC's list does.
pub const SUBTITLE_EXTENSIONS: &[&str] = &[
    "srt", "ass", "ssa", "vtt", "sub", "mpsub", "idx", "sup", "smi", "ttml", "usf", "utf", "rt", "aqt", "jss", "pjs",
    "psb", "mks",
];

/// Stop scanning after this many files so a huge folder can't stall the app.
const MAX_FILES: usize = 10_000;
/// ...or after looking at this many entries, media or not.
const MAX_ENTRIES: usize = 200_000;
const MAX_DEPTH: usize = 8;

pub(crate) fn has_ext(path: &Path, exts: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| exts.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

pub fn is_video(path: &Path) -> bool {
    has_ext(path, VIDEO_EXTENSIONS)
}

pub fn is_subtitle(path: &Path) -> bool {
    has_ext(path, SUBTITLE_EXTENSIONS)
}

pub fn is_media(path: &Path) -> bool {
    is_video(path) || has_ext(path, AUDIO_EXTENSIONS)
}

/// Compares names so "Episode 2" sorts before "Episode 10".
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    let (mut ia, mut ib) = (0usize, 0usize);
    while ia < ab.len() && ib < bb.len() {
        let (ba, bb_cur) = (ab[ia], bb[ib]);
        if ba.is_ascii_digit() && bb_cur.is_ascii_digit() {
            let sa = ia;
            while ia < ab.len() && ab[ia].is_ascii_digit() {
                ia += 1;
            }
            let sb = ib;
            while ib < bb.len() && bb[ib].is_ascii_digit() {
                ib += 1;
            }
            let mut ta = sa;
            while ta < ia && ab[ta] == b'0' {
                ta += 1;
            }
            let mut tb = sb;
            while tb < ib && bb[tb] == b'0' {
                tb += 1;
            }
            let ord = (ia - ta).cmp(&(ib - tb)).then_with(|| ab[ta..ia].cmp(&bb[tb..ib]));
            if ord != Ordering::Equal {
                return ord;
            }
        } else if ba < 0x80 && bb_cur < 0x80 {
            let ord = ba.to_ascii_lowercase().cmp(&bb_cur.to_ascii_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
            ia += 1;
            ib += 1;
        } else {
            let ca = a[ia..].chars().next().unwrap();
            let cb = b[ib..].chars().next().unwrap();
            let ord = ca.to_lowercase().cmp(cb.to_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
            ia += ca.len_utf8();
            ib += cb.len_utf8();
        }
    }
    (ab.len() - ia).cmp(&(bb.len() - ib))
}

/// All files under `dir` accepted by `keep`, in natural order. Folders
/// reached more than once through links are only listed the first time.
pub fn scan(dir: &Path, keep: fn(&Path) -> bool) -> Vec<PathBuf> {
    scan_with_mtime(dir, keep).into_iter().map(|(p, _)| p).collect()
}

fn scan_with_mtime(dir: &Path, keep: fn(&Path) -> bool) -> Vec<(PathBuf, u64)> {
    struct Walk {
        ahead: Arc<Ahead>,
        out: Vec<(PathBuf, u64)>,
        seen: HashSet<PathBuf>,
        entries: usize,
    }
    /// `real`: where `dir` really is, unless a link has to be followed for that.
    fn walk(dir: &Path, place: &[usize], real: Option<PathBuf>, w: &mut Walk) {
        let budget = MAX_ENTRIES.saturating_sub(w.entries);
        if budget == 0 {
            return;
        }
        let Some(real) = real.or_else(|| dir.canonicalize().ok()).filter(|real| w.seen.insert(real.clone())) else { return };
        let mut listing = w.ahead.take(dir, place);
        if listing.entries > budget {
            listing = list(dir, w.ahead.keep, budget);
        }
        w.entries += listing.entries;
        for (i, (path, kind)) in listing.kept.into_iter().enumerate() {
            if w.out.len() >= MAX_FILES {
                return;
            }
            match kind {
                Kind::File(modified) => w.out.push((path, modified)),
                Kind::Folder { link } if place.len() < MAX_DEPTH => {
                    let real = path.file_name().filter(|_| !link).map(|name| real.join(name));
                    walk(&path, &[place, &[i]].concat(), real, w);
                }
                Kind::Folder { .. } => {}
            }
        }
    }
    let ahead = Arc::new(Ahead { keep, state: Mutex::default(), wake: Condvar::new() });
    let mut w = Walk { ahead: ahead.clone(), out: Vec::new(), seen: HashSet::new(), entries: 0 };
    walk(dir, &[], None, &mut w);
    ahead.stop();
    w.out
}

enum Kind {
    Folder { link: bool },
    /// With its modification time.
    File(u64),
}

/// What's in one folder.
#[derive(Default)]
struct Listing {
    /// How many entries were looked at.
    entries: usize,
    /// Its folders and the files to keep, in natural order.
    kept: Vec<(PathBuf, Kind)>,
}

fn list(dir: &Path, keep: fn(&Path) -> bool, most: usize) -> Listing {
    let mut looked = 0;
    let mut kept: Vec<(String, PathBuf, Kind)> = Vec::new();
    let mut look = |entry: Entry| {
        if looked == most {
            return false;
        }
        looked += 1;
        let name = entry.name.to_string_lossy().into_owned();
        if name.starts_with('.') {
            return true;
        }
        let path = dir.join(&entry.name);
        let kind = match entry.is {
            Is::Folder => Kind::Folder { link: false },
            Is::Other if path.is_dir() => Kind::Folder { link: true },
            _ if !keep(&path) => return true,
            Is::File { known: Some((_, size)) } if is_typescript(&path, size) => return true,
            Is::File { known: Some((modified, _)) } => Kind::File(modified),
            _ => match std::fs::symlink_metadata(&path) {
                // Empty files (a failed download or copy) can't play.
                Ok(meta) if meta.len() == 0 => return true,
                // A link's own time and size aren't the file's.
                Ok(meta) if is_typescript(&path, if meta.is_symlink() { 0 } else { meta.len() }) => return true,
                Ok(meta) if meta.is_symlink() => Kind::File(crate::meta::modified(&path)),
                Ok(meta) => Kind::File(crate::meta::modified_in(&meta)),
                _ => return true,
            },
        };
        kept.push((name, path, kind));
        true
    };
    entries(dir, &mut look);
    kept.sort_by(|a, b| natural_cmp(&a.0, &b.0));
    Listing { entries: looked, kept: kept.into_iter().map(|(_, path, kind)| (path, kind)).collect() }
}

/// Whether a file of `size` that's named like a video in a transport stream
/// holds TypeScript code. Only a small one is opened to see: code isn't big,
/// and recordings are, so a scan of those takes no longer. One that can't be
/// read may be a video.
fn is_typescript(path: &Path, size: u64) -> bool {
    const BIGGEST: u64 = 8 * 1024 * 1024;
    if size > BIGGEST || !has_ext(path, &["ts", "mts"]) {
        return false;
    }
    let mut start = Vec::new();
    let read = std::fs::File::open(path).and_then(|file| std::io::Read::read_to_end(&mut std::io::Read::take(file, 1024), &mut start));
    // Zeros aren't text either: a download may not have its start yet.
    read.is_ok() && !start.is_empty() && !start.contains(&0) && !has_packets(&start)
}

/// Whether the packets of a transport stream are in `start`, which may begin
/// in the middle of one: they're 188 bytes, or 192 with a time in front, and
/// each starts with 0x47.
fn has_packets(start: &[u8]) -> bool {
    [188, 192].iter().any(|&size| (0..size).any(|first| start.len() > first + 2 * size && start[first..].iter().step_by(size).all(|&b| b == 0x47)))
}

struct Entry {
    name: std::ffi::OsString,
    is: Is,
}

enum Is {
    Folder,
    /// With its modification time and size, if the listing told those and it isn't empty.
    File { known: Option<(u64, u64)> },
    /// A link, or something else that has to be looked at.
    Other,
}

/// Gives `look` what's in `dir`, until it returns false.
fn entries(dir: &Path, look: &mut dyn FnMut(Entry) -> bool) {
    #[cfg(target_os = "macos")]
    if bulk::entries(dir, look) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let is = match entry.file_type() {
            Ok(ft) if ft.is_dir() => Is::Folder,
            Ok(ft) if ft.is_file() => Is::File {
                // Windows has these from the listing itself.
                known: if cfg!(windows) {
                    entry.metadata().ok().filter(|meta| meta.len() > 0).map(|meta| (crate::meta::modified_in(&meta), meta.len()))
                } else {
                    None
                },
            },
            _ => Is::Other,
        };
        if !look(Entry { name: entry.file_name(), is }) {
            return;
        }
    }
}

/// Listing a folder along with its files' sizes and times. Asking for those
/// file by file takes a round trip each on a network drive.
#[cfg(target_os = "macos")]
mod bulk {
    use std::ffi::{CStr, OsStr};
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    use super::{Entry, Is};

    /// Not in the libc crate.
    const ATTR_CMN_ERROR: u32 = 0x2000_0000;
    const VREG: u32 = 1;
    const VDIR: u32 = 2;

    /// False if the folder can't be listed this way, before giving any entry.
    pub fn entries(dir: &Path, look: &mut dyn FnMut(Entry) -> bool) -> bool {
        let Ok(folder) = std::fs::File::open(dir) else { return false };
        // SAFETY: all zeros is a valid attrlist.
        let mut wanted: libc::attrlist = unsafe { std::mem::zeroed() };
        wanted.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
        wanted.commonattr = libc::ATTR_CMN_RETURNED_ATTRS | libc::ATTR_CMN_NAME | ATTR_CMN_ERROR | libc::ATTR_CMN_OBJTYPE | libc::ATTR_CMN_MODTIME;
        wanted.fileattr = libc::ATTR_FILE_DATALENGTH;
        let mut buf = vec![0u8; 128 * 1024];
        let mut given = false;
        loop {
            // SAFETY: both pointers are to live memory of the size given.
            let n = unsafe { libc::getattrlistbulk(folder.as_raw_fd(), (&raw mut wanted).cast(), buf.as_mut_ptr().cast(), buf.len(), 0) };
            if n <= 0 {
                return n == 0 || given;
            }
            let mut rest = &buf[..];
            for _ in 0..n {
                let Some((entry, after)) = next(rest) else { return given };
                rest = after;
                let Some(entry) = entry else { continue };
                given = true;
                if !look(entry) {
                    return true;
                }
            }
        }
    }

    /// The first entry in `buf`, and what's after it. Its attributes are in
    /// the order of their bits, those it has. One that couldn't be read may
    /// not even have a name: that's no entry.
    fn next(buf: &[u8]) -> Option<(Option<Entry>, &[u8])> {
        let size = number(buf, 0)? as usize;
        let (entry, after) = buf.split_at_checked(size)?;
        let (common, file) = (number(entry, 4)?, number(entry, 16)?);
        if common & libc::ATTR_CMN_NAME == 0 {
            return Some((None, after));
        }
        let mut at = 4 + size_of::<libc::attribute_set_t>();
        let failed = common & ATTR_CMN_ERROR != 0;
        at += if failed { 4 } else { 0 };
        let name = entry.get(at.checked_add_signed(number(entry, at)? as i32 as isize)?..)?;
        let name = OsStr::from_bytes(CStr::from_bytes_until_nul(name).ok()?.to_bytes()).to_owned();
        at += size_of::<libc::attrreference_t>();
        let has = |bit| !failed && common & bit != 0;
        let mut kind = 0;
        if has(libc::ATTR_CMN_OBJTYPE) {
            kind = number(entry, at)?;
            at += 4;
        }
        let is = match kind {
            VDIR => Is::Folder,
            VREG if has(libc::ATTR_CMN_MODTIME) && file & libc::ATTR_FILE_DATALENGTH != 0 => {
                let long = |at: usize| Some(i64::from_ne_bytes(entry.get(at..at + 8)?.try_into().ok()?));
                let (modified, size) = (long(at)?, long(at + size_of::<libc::timespec>())?);
                Is::File { known: (size > 0).then_some((modified.max(0) as u64, size as u64)) }
            }
            VREG => Is::File { known: None },
            _ => Is::Other,
        };
        Some((Some(Entry { name, is }), after))
    }

    fn number(buf: &[u8], at: usize) -> Option<u32> {
        Some(u32::from_ne_bytes(buf.get(at..at + 4)?.try_into().ok()?))
    }
}

/// Lists the folders a scan is about to reach, several at once: on a network
/// drive each takes a few round trips, which add up to most of a scan.
struct Ahead {
    keep: fn(&Path) -> bool,
    state: Mutex<AheadState>,
    wake: Condvar,
}

/// Folders go by their place in the scan (the third in the top folder's
/// second is [1, 2]), so the first in the map is the next the scan reaches.
#[derive(Default)]
struct AheadState {
    waiting: BTreeMap<Vec<usize>, PathBuf>,
    listing: HashSet<PathBuf>,
    listed: HashMap<PathBuf, Listing>,
    /// Files in `listed`.
    files: usize,
    /// Entries looked at for `listed`.
    entries: usize,
    threads: usize,
    stopped: bool,
}

impl Ahead {
    const THREADS: usize = 8;

    fn state(&self) -> MutexGuard<'_, AheadState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What's in `dir`, the folder at `place`.
    fn take(self: &Arc<Self>, dir: &Path, place: &[usize]) -> Listing {
        let mut state = self.state();
        loop {
            if let Some(listing) = state.listed.remove(dir) {
                state.files -= listing.kept.len();
                state.entries -= listing.entries;
                self.wake.notify_all();
                return listing;
            }
            if !state.listing.contains(dir) {
                break;
            }
            state = self.wake.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        state.waiting.remove(place);
        drop(state);
        let listing = list(dir, self.keep, MAX_ENTRIES);
        self.queue(&mut self.state(), place, &listing);
        listing
    }

    /// Has the folders in `listing`, at `place`, listed ahead. Not links:
    /// they may go round in circles.
    fn queue(self: &Arc<Self>, state: &mut AheadState, place: &[usize], listing: &Listing) {
        if place.len() >= MAX_DEPTH || state.stopped {
            return;
        }
        for (i, (path, kind)) in listing.kept.iter().enumerate() {
            if matches!(kind, Kind::Folder { link: false }) {
                state.waiting.insert([place, &[i]].concat(), path.clone());
            }
        }
        while state.threads < Self::THREADS.min(state.waiting.len()) {
            let ahead = self.clone();
            if std::thread::Builder::new().name("folder scan".into()).spawn(move || ahead.work()).is_err() {
                break;
            }
            state.threads += 1;
        }
        self.wake.notify_all();
    }

    fn work(self: Arc<Self>) {
        let mut state = self.state();
        loop {
            if state.stopped {
                return;
            }
            // No further ahead than the scan can use.
            let next = if state.files < MAX_FILES && state.entries < MAX_ENTRIES { state.waiting.pop_first() } else { None };
            let Some((place, dir)) = next else {
                state = self.wake.wait(state).unwrap_or_else(|e| e.into_inner());
                continue;
            };
            state.listing.insert(dir.clone());
            drop(state);
            let listing = list(&dir, self.keep, MAX_ENTRIES);
            state = self.state();
            state.listing.remove(&dir);
            self.queue(&mut state, &place, &listing);
            state.files += listing.kept.len();
            state.entries += listing.entries;
            state.listed.insert(dir, listing);
            self.wake.notify_all();
        }
    }

    fn stop(&self) {
        self.state().stopped = true;
        self.wake.notify_all();
    }
}

/// Replaces folders in `uris` with the media files inside them.
pub fn expand(uris: Vec<String>) -> Vec<String> {
    uris.into_iter()
        .flat_map(|uri| {
            let path = Path::new(&uri);
            if !uri.contains("://") && path.is_dir() {
                scan(path, is_media).into_iter().map(|p| p.to_string_lossy().into_owned()).collect()
            } else {
                vec![uri]
            }
        })
        .collect()
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryItem {
    pub uri: String,
    pub title: String,
    /// The library folder this file was found in.
    pub root: String,
    /// The file's folder, relative to `root` ("" when directly inside it).
    pub folder: String,
    /// Modification time, Unix seconds.
    pub modified: u64,
    pub thumb: Option<String>,
    /// A clean title: the movie's name, or the episode's title.
    pub name: String,
    pub year: Option<u32>,
    pub show: Option<String>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    /// Milliseconds, 0 until the file has been read.
    pub duration: i64,
    /// This video's poster or embedded cover (a cached copy).
    pub art: Option<String>,
    /// The poster of its show, season or folder (a cached copy).
    pub group_art: Option<String>,
}

pub struct Library {
    file: PathBuf,
    pub folders: Vec<String>,
    /// What happened to an unreadable library file, to tell the user.
    pub damaged: Option<crate::store::Damaged>,
}

impl Library {
    pub fn load(data_dir: &Path) -> Self {
        let file = data_dir.join("library.json");
        let (saved, damaged): (Vec<String>, _) = match crate::store::read_json(&file) {
            Ok(saved) => (saved.unwrap_or_default(), None),
            Err(damaged) => (Vec::new(), Some(damaged)),
        };
        let mut folders: Vec<String> = Vec::new();
        for folder in saved.iter().map(|f| normalize(f)) {
            if !folders.contains(&folder) {
                folders.push(folder);
            }
        }
        Self { file, folders, damaged }
    }

    fn save(&self) -> Result<(), String> {
        crate::store::write_json_durable(&self.file, &self.folders, false)
    }

    pub fn add(&mut self, folder: &str) -> Result<(), String> {
        let folder = normalize(folder);
        if self.folders.contains(&folder) {
            return Ok(());
        }
        let mut folders = self.folders.clone();
        folders.push(folder);
        folders.sort_by(|a, b| natural_cmp(a, b));
        self.replace(folders)
    }

    pub fn remove(&mut self, folder: &str) -> Result<(), String> {
        let folder = normalize(folder);
        let folders = self.folders.iter().filter(|f| **f != folder).cloned().collect();
        self.replace(folders)
    }

    /// Puts `folder` back where it was in the list.
    pub fn restore(&mut self, folder: &str, at: usize) -> Result<(), String> {
        let folder = normalize(folder);
        if self.folders.contains(&folder) {
            return Ok(());
        }
        let mut folders = self.folders.clone();
        folders.insert(at.min(folders.len()), folder);
        self.replace(folders)
    }

    /// Saves `folders` as the library, keeping the old list if that fails
    /// (so trying again saves again).
    fn replace(&mut self, folders: Vec<String>) -> Result<(), String> {
        let old = std::mem::replace(&mut self.folders, folders);
        self.save().inspect_err(|_| self.folders = old)
    }
}

/// A folder path written one way: the platform's separators, and no
/// trailing one (except for a drive's root).
pub(crate) fn normalize(folder: &str) -> String {
    let folder = crate::playlist_file::native_path(folder.trim().to_string());
    let trimmed = folder.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() || trimmed.ends_with(':') { folder } else { trimmed.to_string() }
}

/// A music file in the library.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Song {
    pub uri: String,
    /// The song's title: its tag, or its file name without a track number.
    pub name: String,
    /// The library folder this file was found in.
    pub root: String,
    /// The file's folder, relative to `root` ("" when directly inside it).
    pub folder: String,
    /// Modification time, Unix seconds.
    pub modified: u64,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub genre: Option<String>,
    pub track: Option<u32>,
    pub disc: Option<u32>,
    pub year: Option<u32>,
    /// Milliseconds, 0 until the file has been read.
    pub duration: i64,
    /// The album cover (a cached copy).
    pub art: Option<String>,
}

/// What's in the library folders.
#[derive(Clone, Default)]
pub struct Scan {
    pub videos: Vec<LibraryItem>,
    pub music: Vec<Song>,
}

/// The media files in each library folder, with their modification times.
pub type FolderFiles = std::collections::HashMap<String, Vec<(PathBuf, u64)>>;

/// The videos and music in the library `folders`. A file inside two of
/// them (one inside the other) belongs to the innermost one. Only folders
/// that aren't in `files` yet are gone through; the rest are as found before.
pub fn scan_folders(folders: &[String], files: &mut FolderFiles) -> Scan {
    files.retain(|folder, _| folders.contains(folder));
    let mut found = Scan::default();
    for root in folders {
        let root_path = Path::new(root);
        let inner: Vec<&Path> = folders.iter().map(Path::new).filter(|f| *f != root_path && f.starts_with(root_path)).collect();
        let found_here = files.entry(root.clone()).or_insert_with(|| scan_with_mtime(root_path, is_media));
        for &(ref path, modified) in found_here.iter() {
            if inner.iter().any(|f| path.starts_with(f)) {
                continue;
            }
            let uri = path.to_string_lossy().into_owned();
            let folder = path
                .parent()
                .and_then(|p| p.strip_prefix(root_path).ok())
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default();
            let title = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if is_video(path) {
                found.videos.push(LibraryItem {
                    name: title.clone(),
                    title,
                    root: root.clone(),
                    folder,
                    modified,
                    thumb: None,
                    uri,
                    year: None,
                    show: None,
                    season: None,
                    episode: None,
                    duration: 0,
                    art: None,
                    group_art: None,
                });
            } else {
                found.music.push(Song {
                    uri,
                    name: title,
                    root: root.clone(),
                    folder,
                    modified,
                    artist: None,
                    album: None,
                    album_artist: None,
                    genre: None,
                    track: None,
                    disc: None,
                    year: None,
                    duration: 0,
                    art: None,
                });
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = vec!["Episode 10.mkv", "episode 2.mkv", "Episode 1.mkv", "Extras"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["Episode 1.mkv", "episode 2.mkv", "Episode 10.mkv", "Extras"]);
        assert_eq!(natural_cmp("S01E02", "S01E02"), Ordering::Equal);
        assert_eq!(natural_cmp("a007", "a7"), Ordering::Equal);
    }

    #[test]
    fn nested_folders_list_files_once() {
        let dir = std::env::temp_dir().join(format!("revlc-library-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Show")).unwrap();
        std::fs::write(dir.join("Movie.mkv"), b"x").unwrap();
        std::fs::write(dir.join("Show").join("Episode 1.mkv"), b"x").unwrap();
        // Empty files are left out.
        std::fs::write(dir.join("Broken.mkv"), b"").unwrap();
        let root = dir.to_string_lossy().into_owned();
        let show = dir.join("Show").to_string_lossy().into_owned();
        // Music is listed apart from the videos.
        std::fs::write(dir.join("Show").join("Theme.flac"), b"x").unwrap();
        let scan = scan_folders(&[root.clone(), show.clone()], &mut FolderFiles::new());
        let found: Vec<_> = scan.videos.iter().map(|i| (i.title.as_str(), i.root.as_str())).collect();
        assert_eq!(found, [("Movie", root.as_str()), ("Episode 1", show.as_str())]);
        let music: Vec<_> = scan.music.iter().map(|t| (t.name.as_str(), t.root.as_str())).collect();
        assert_eq!(music, [("Theme", show.as_str())]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn linked_folders_are_listed_once() {
        let dir = std::env::temp_dir().join(format!("revlc-library-links-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Show")).unwrap();
        std::fs::write(dir.join("Show").join("a.mkv"), b"x").unwrap();
        // A loop back to the top, and a second way into Show.
        std::os::unix::fs::symlink(&dir, dir.join("Show").join("loop")).unwrap();
        std::os::unix::fs::symlink(dir.join("Show"), dir.join("Again")).unwrap();
        let found = scan(&dir, is_video);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn typescript_code_is_no_video() {
        let dir = std::env::temp_dir().join(format!("revlc-library-typescript-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Not a zero in them, so that the packets have to be found.
        let packets = |size: usize, skip: usize| {
            let mut packet = vec![b'x'; size];
            packet[size - 188] = 0x47;
            packet.repeat(8)[skip..].to_vec()
        };
        let code = b"export declare function play(uri: string): void;\n".repeat(40);
        let files: [(&str, &[u8]); 9] = [
            ("a.ts", &packets(188, 0)),
            ("b.mts", &packets(192, 0)),
            ("c.TS", &packets(188, 100)),
            ("d.ts", &[0; 2000]),
            ("e.mkv", &code),
            ("f.d.ts", &code),
            ("g.mts", b"G"),
            ("h.ts", "// Größe\n".as_bytes()),
            ("i.ts", &packets(188, 0)[..1500]),
        ];
        for (name, bytes) in files {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        let names = ["a.ts", "b.mts", "c.TS", "d.ts", "e.mkv", "i.ts"];
        // One that can't be read stays, and links are looked through.
        #[cfg(unix)]
        let names = [&names[..], &["j.ts", "k.ts"]].concat();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            std::fs::write(dir.join("j.ts"), &code).unwrap();
            std::fs::set_permissions(dir.join("j.ts"), std::fs::Permissions::from_mode(0o0)).unwrap();
            symlink(dir.join("a.ts"), dir.join("k.ts")).unwrap();
            symlink(dir.join("f.d.ts"), dir.join("l.ts")).unwrap();
        }
        let found: Vec<_> = scan(&dir, is_video).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found, names);
    }

    #[test]
    fn folders_listed_at_once_stay_in_order() {
        let dir = std::env::temp_dir().join(format!("revlc-library-order-{}", std::process::id()));
        let mut all = Vec::new();
        for show in 1..=12 {
            for season in 1..=3 {
                let folder = dir.join(format!("Show {show}")).join(format!("Season {season}"));
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(folder.join("Episode 0.mkv"), b"").unwrap();
                for episode in [2, 10] {
                    all.push(folder.join(format!("Episode {episode}.mkv")));
                    std::fs::write(all.last().unwrap(), b"x").unwrap();
                }
            }
        }
        let found = scan_with_mtime(&dir, is_video);
        let times: Vec<_> = all.iter().map(|p| crate::meta::modified(p)).collect();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found, all.into_iter().zip(times).collect::<Vec<_>>());
    }

    #[test]
    fn failed_saves_change_nothing() {
        let dir = std::env::temp_dir().join(format!("revlc-library-save-{}", std::process::id()));
        let mut library = Library::load(&dir);
        // A folder where library.json should go makes every save fail.
        std::fs::create_dir_all(dir.join("library.json").join("x")).unwrap();
        assert!(library.add("/Movies").is_err());
        assert!(library.folders.is_empty());
        // Once saving works again, the same add saves.
        std::fs::remove_dir_all(dir.join("library.json")).unwrap();
        library.add("/Movies").unwrap();
        assert_eq!(Library::load(&dir).folders, [normalize("/Movies")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_file_is_kept_aside() {
        let dir = std::env::temp_dir().join(format!("revlc-library-damaged-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("library.json"), b"[\"/Movies\",").unwrap();
        let mut library = Library::load(&dir);
        assert!(library.folders.is_empty());
        let aside = library.damaged.clone().and_then(|d| d.aside).expect("moved aside");
        assert_eq!(std::fs::read(&aside).unwrap(), b"[\"/Movies\",");
        library.add("/Movies").unwrap();
        let again = Library::load(&dir);
        assert_eq!(again.folders, [normalize("/Movies")]);
        assert_eq!(again.damaged, None);
        assert!(aside.exists(), "the save overwrote the damaged file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folder_paths_are_normalized() {
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(normalize("/Movies/"), format!("{sep}Movies"));
        assert_eq!(normalize("/"), sep.to_string());
        assert_eq!(normalize("C:\\"), "C:\\");
    }

    #[test]
    fn media_extensions() {
        assert!(is_video(Path::new("/x/Movie.MKV")));
        assert!(is_media(Path::new("song.flac")));
        assert!(!is_media(Path::new("notes.txt")));
        assert!(is_subtitle(Path::new("Movie.en.SRT")));
        assert!(is_subtitle(Path::new("Movie.mks")) && !is_media(Path::new("Movie.mks")), "subtitle-only Matroska");
        assert!(!is_media(Path::new("Movie.srt")));
        assert!(!is_media(Path::new("paper.ps")));
    }
}
