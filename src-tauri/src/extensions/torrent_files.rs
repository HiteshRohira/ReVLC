//! Which files a torrent may have, and which folder. It names them itself, and
//! anyone can make one, so a name must lead to a file in the torrent's own folder, whatever
//! the system. The torrent engine checks names too, but before decoding them.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::Metadata;
use std::io::{ErrorKind, IoSlice};
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::UNIX_EPOCH;

use anyhow::Context;
use librqbit::file_info::FileInfo;
use librqbit::storage::filesystem::FilesystemStorageFactory;
use librqbit::storage::{BoxStorageFactory, StorageFactory, StorageFactoryExt, TorrentStorage};
use librqbit::{ManagedTorrentShared, TorrentMetadata, ValidatedTorrentMetaV1Info};
use serde::{Deserialize, Serialize};

use crate::store;

/// Whether `name` can be one file's or folder's name on every system, and
/// nothing else: no way up, no drive, no device, no other name on Windows,
/// which drops dots and spaces at the end.
pub(super) fn is_safe_name(name: &str) -> bool {
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.contains(|c: char| c.is_control() || matches!(c, '/' | '\\' | ':'))
        && !is_device(name)
}

/// Windows opens a device for these names, in any folder and with any extension.
fn is_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end().to_ascii_lowercase();
    let numbered = |rest: &str| {
        let mut chars = rest.chars();
        matches!((chars.next(), chars.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
    };
    matches!(stem.as_str(), "con" | "prn" | "aux" | "nul" | "conin$" | "conout$") || ["com", "lpt"].iter().any(|port| stem.strip_prefix(port).is_some_and(numbered))
}

/// Whether `path` stays in the folder it's put in.
fn is_safe_path(path: &Path) -> bool {
    let mut parts = path.components().peekable();
    parts.peek().is_some() && parts.all(|part| matches!(part, Component::Normal(name) if name.to_str().is_some_and(is_safe_name)))
}

/// What can't be seen in a name but changes how it reads, such as the
/// characters that turn the text around: "4pm.exe" then looks like "exe.mp4".
/// The joiners some languages are written with stay.
fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

/// A name a torrent gives, as it's shown.
pub(super) fn readable(name: &str) -> String {
    name.replace(is_hidden, "")
}

/// What Windows can't have in a name, besides what splits a path.
fn is_unusual(c: char) -> bool {
    r#":*?"<>|"#.contains(c)
}

/// What a file or folder a torrent names `part` is called on the disk: the
/// same on every system. None if the name could lead somewhere else.
fn name_on_disk(part: &str) -> Option<String> {
    let part = readable(part);
    if part.trim_end_matches(['.', ' ']).is_empty() || part.contains(['/', '\\']) {
        return None;
    }
    let mut name: String = part.chars().map(|c| if is_unusual(c) { '_' } else { c }).collect();
    if name.ends_with(['.', ' ']) {
        name.pop();
        name.push('_');
    }
    if is_device(&name) {
        name.insert(0, '_');
    }
    is_safe_name(&name).then_some(name)
}

/// The longest name of a file or folder, as the system counts it.
const LONGEST_NAME: usize = 255;
/// The longest path, with some to spare where another way to write it is
/// longer. Windows takes more only where that's been turned on.
pub(super) const LONGEST_PATH: usize = if cfg!(windows) {
    259
} else if cfg!(target_os = "macos") {
    1000
} else {
    4000
};
/// The longest ending of a name that's kept, with its dot.
const LONGEST_ENDING: usize = 16;
/// What of a path is kept for the file's own name when its folders' are shortened.
const FOR_FILE: usize = 60;

/// How long a name or path is, as the system counts it.
pub(super) fn size(text: &str) -> usize {
    if cfg!(windows) { text.encode_utf16().count() } else { text.len() }
}

/// As much of the start of `text` as fits in `most`.
fn start_of(text: &str, most: usize) -> &str {
    let mut left = most;
    let end = text.char_indices().find(|(_, c)| {
        let one = if cfg!(windows) { c.len_utf16() } else { c.len_utf8() };
        left.checked_sub(one).map(|rest| left = rest).is_none()
    });
    &text[..end.map_or(text.len(), |(at, _)| at)]
}

/// A name without its ending, and the ending with its dot, if that's no
/// longer than `most`.
fn split_ending(name: &str, most: usize) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 && size(&name[dot..]) <= most => name.split_at(dot),
        _ => (name, ""),
    }
}

/// `name` in no more than `most`. One that's shortened keeps its ending, and
/// has part of the hash of the rest, so two that start alike stay apart. A
/// video and its subtitles still go by the same name. None if there's no room.
fn shortened(name: &str, most: usize) -> Option<String> {
    if size(name) <= most {
        return Some(name.into());
    }
    let for_ending = (most / 3).min(LONGEST_ENDING);
    let (stem, ending) = split_ending(name, for_ending);
    let start = start_of(stem, most.checked_sub(9 + for_ending)?).trim_end_matches(['.', ' ']);
    (!start.is_empty()).then(|| format!("{start}-{}{ending}", &crate::links::hashed(stem)[..8]))
}

/// Why a torrent's files can't be kept.
#[derive(Debug)]
pub(super) enum Unusable {
    /// This name could lead somewhere else.
    Unsafe(String),
    /// This path is longer than the system takes, however short its names.
    TooLong(String),
}

impl std::fmt::Display for Unusable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsafe(name) => write!(f, "the file name {name} isn't safe"),
            Self::TooLong(path) => write!(f, "the path is too long: {path}"),
        }
    }
}

impl std::error::Error for Unusable {}

fn too_long(folder: &Path, parts: &[String]) -> Unusable {
    Unusable::TooLong(folder.join(parts.join("/")).display().to_string())
}

/// `name` with a number, in no more than `most`. The number and something of
/// the name have to be there; the ending goes if it leaves no room for them.
fn numbered(name: &str, number: usize, most: usize) -> Option<String> {
    let (stem, ending) = split_ending(name, LONGEST_ENDING);
    [ending, ""].iter().find_map(|ending| {
        let extra = format!(" ({number}){ending}");
        let start = start_of(stem, most.checked_sub(size(&extra))?);
        (!start.trim().is_empty()).then(|| format!("{start}{extra}"))
    })
}

/// Shortens the names that are too long for a file in `folder`. Returns how
/// long each file's own name can be.
fn fit(files: &mut [Vec<String>], folder: &Path) -> Result<Vec<usize>, Unusable> {
    let room = LONGEST_PATH.saturating_sub(size(&folder.to_string_lossy()) + 1);
    let length = |parts: &[String]| parts.iter().map(|part| size(part) + 1).sum::<usize>();
    // One limit for all folders, as files share them.
    let shorten_folders = |files: &mut [Vec<String>], most: usize| {
        files.iter_mut().try_for_each(|parts| {
            let count = parts.len() - 1;
            let short: Option<Vec<_>> = parts[..count].iter().map(|part| shortened(part, most)).collect();
            parts.splice(..count, short.ok_or_else(|| too_long(folder, parts))?);
            Ok(())
        })
    };
    shorten_folders(files, LONGEST_NAME)?;
    if files.iter().any(|parts| length(&parts[..parts.len() - 1]) + size(&parts[parts.len() - 1]).min(FOR_FILE) > room) {
        let deepest = files.iter().map(|parts| parts.len() - 1).max().unwrap_or(0).max(1);
        shorten_folders(files, (room.saturating_sub(FOR_FILE) / deepest).saturating_sub(1).min(LONGEST_NAME))?;
    }
    let own = |parts: &mut Vec<String>| {
        let left = room.saturating_sub(length(&parts[..parts.len() - 1])).min(LONGEST_NAME);
        let name = parts.last().and_then(|name| shortened(name, left)).ok_or_else(|| too_long(folder, parts))?;
        parts.pop();
        parts.push(name);
        Ok(left)
    };
    files.iter_mut().map(own).collect()
}

/// Where each of a torrent's files goes in its `folder`, always the same for
/// the same torrent there. Files whose names differ only in capitals would be
/// one file on many disks, so the later ones get a number.
pub(super) fn on_disk<B: AsRef<[u8]>>(info: &ValidatedTorrentMetaV1Info<B>, folder: &Path) -> Result<Vec<PathBuf>, Unusable> {
    // Each part is looked at by itself, before they are put together.
    let named = |file: &librqbit::FileDetails<'_, B>| {
        let parts: Option<Vec<String>> = file.filename.iter_components().map(|part| name_on_disk(&part)).collect();
        parts.filter(|parts| !parts.is_empty()).ok_or_else(|| Unusable::Unsafe(format!("{:?}", file.filename.to_vec())))
    };
    let mut files = info.iter_file_details().map(|file| named(&file)).collect::<Result<Vec<_>, _>>()?;
    let room = fit(&mut files, folder)?;
    let key = |parts: &[String]| parts.join("/").to_lowercase();
    // How often each path was wanted. A folder's can't be a file's.
    let mut wanted: HashMap<String, usize> = files.iter().flat_map(|parts| (1..parts.len()).map(|n| (key(&parts[..n]), 1))).collect();
    let place = |(mut parts, most): (Vec<String>, usize)| {
        let first = key(&parts);
        let name = parts.last().cloned().unwrap_or_default();
        let mut number = wanted.get(&first).copied().unwrap_or(0);
        let path = loop {
            number += 1;
            if number > 1 {
                let name = numbered(&name, number, most).ok_or_else(|| too_long(folder, &parts))?;
                parts.pop();
                parts.push(name);
            }
            let path = key(&parts);
            if number == 1 || !wanted.contains_key(&path) {
                break path;
            }
        };
        wanted.insert(path, 1);
        wanted.insert(first, number);
        Ok(parts.iter().collect())
    };
    files.into_iter().zip(room).map(place).collect()
}

/// The first link (a junction too, on Windows) on the way to one of the
/// files in `folder`, which would have them written somewhere else.
pub(super) fn link_inside(folder: &Path, files: impl IntoIterator<Item = impl AsRef<Path>>) -> Option<PathBuf> {
    let mut seen = HashSet::new();
    files.into_iter().find_map(|file| {
        let mut path = folder.to_path_buf();
        file.as_ref().components().find_map(|part| {
            path.push(part);
            (seen.insert(path.clone()) && is_link(&path)).then(|| path.clone())
        })
    })
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|about| about.file_type().is_symlink())
}

/// Keeps torrents in files as the engine does, but under names every system
/// can keep, and only once those and the folder they go in are checked:
/// whatever way a torrent came in, this comes before its files are made or
/// opened again. The engine deletes none of them: [`Folders`] does.
#[derive(Clone, Default)]
pub(super) struct CheckedFiles {
    /// The torrent's folder, if it was given one.
    folder: Option<PathBuf>,
}

impl CheckedFiles {
    pub fn within(folder: &Path) -> Self {
        Self { folder: Some(folder.into()) }
    }
}

impl StorageFactory for CheckedFiles {
    type Storage = OnDisk;

    fn create(&self, shared: &ManagedTorrentShared, metadata: &TorrentMetadata) -> anyhow::Result<OnDisk> {
        let names = on_disk(&metadata.info, self.folder.as_deref().unwrap_or(Path::new("")))?;
        if let Some(link) = self.folder.as_ref().and_then(|folder| if is_link(folder) { Some(folder.clone()) } else { link_inside(folder, &names) }) {
            anyhow::bail!("there's a link in its folder: {}", link.display());
        }
        Ok(OnDisk { files: Box::new(FilesystemStorageFactory::default().create(shared, metadata)?), names })
    }

    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}

/// A torrent's files under their names on the disk.
pub(super) struct OnDisk {
    files: Box<dyn TorrentStorage>,
    names: Vec<PathBuf>,
}

impl TorrentStorage for OnDisk {
    fn init(&mut self, shared: &ManagedTorrentShared, metadata: &TorrentMetadata) -> anyhow::Result<()> {
        let file_infos = metadata.file_infos.iter().zip(&self.names).map(|(file, name)| FileInfo { relative_filename: name.clone(), ..file.clone() }).collect();
        let renamed = TorrentMetadata { info: metadata.info.clone(), torrent_bytes: metadata.torrent_bytes.clone(), info_bytes: metadata.info_bytes.clone(), file_infos };
        self.files.init(shared, &renamed)
    }

    fn pread_exact(&self, file_id: usize, offset: u64, buf: &mut [u8]) -> anyhow::Result<()> {
        self.files.pread_exact(file_id, offset, buf)
    }

    fn pwrite_all(&self, file_id: usize, offset: u64, buf: &[u8]) -> anyhow::Result<()> {
        self.files.pwrite_all(file_id, offset, buf)
    }

    fn pwrite_all_vectored(&self, file_id: usize, offset: u64, bufs: [IoSlice<'_>; 2]) -> anyhow::Result<usize> {
        self.files.pwrite_all_vectored(file_id, offset, bufs)
    }

    fn remove_file(&self, _: usize, _: &Path) -> anyhow::Result<()> {
        anyhow::bail!("the torrent engine doesn't delete files")
    }

    fn remove_directory_if_empty(&self, _: &Path) -> anyhow::Result<()> {
        anyhow::bail!("the torrent engine doesn't delete folders")
    }

    fn ensure_file_length(&self, file_id: usize, length: u64) -> anyhow::Result<()> {
        self.files.ensure_file_length(file_id, length)
    }

    fn take(&self) -> anyhow::Result<Box<dyn TorrentStorage>> {
        Ok(Box::new(Self { files: self.files.take()?, names: self.names.clone() }))
    }
}

/// Folders remembered before those that are gone are forgotten.
const MANY: usize = 1000;

/// How exactly every kind of disk keeps when a folder was made.
const SAME_TIME: u64 = 2_000;

/// A folder ReVLC made.
#[derive(Deserialize, Serialize)]
struct Made {
    /// The torrent it was made for.
    torrent: String,
    /// When, or its number on disks that don't keep that: a folder that
    /// took its place since is the user's.
    at: Option<u64>,
    number: Option<u64>,
    /// Where the torrent's files go in it. Anything else there is the user's.
    #[serde(default)]
    files: Vec<PathBuf>,
    /// The add-ons that had it downloaded.
    #[serde(default)]
    of: BTreeSet<String>,
    /// Which of the files aren't all there yet, by their place in `files`.
    #[serde(default)]
    unfinished: BTreeSet<usize>,
}

impl Made {
    /// What's at `folder` now, if it's a folder itself and no link to one.
    fn now(folder: &Path, torrent: &str) -> Option<Self> {
        let about = std::fs::symlink_metadata(folder).ok().filter(Metadata::is_dir)?;
        let at = about.created().ok().and_then(|at| at.duration_since(UNIX_EPOCH).ok()).map(|at| at.as_millis() as u64);
        #[cfg(unix)]
        let number = Some(std::os::unix::fs::MetadataExt::ino(&about));
        #[cfg(not(unix))]
        let number = None;
        Some(Self { torrent: torrent.into(), at, number, files: Vec::new(), of: BTreeSet::new(), unfinished: BTreeSet::new() })
    }

    fn is(&self, now: &Self) -> bool {
        self.torrent == now.torrent
            && match (self.at, now.at) {
                (Some(then), Some(now)) => then.abs_diff(now) <= SAME_TIME,
                (None, None) => self.number.is_some() && self.number == now.number,
                _ => false,
            }
    }
}

/// The download folders ReVLC made, kept in a file. One that isn't here is
/// the user's own, whatever its name and also when it's empty: nothing is
/// written to it or deleted from it.
pub(super) struct Folders {
    file: PathBuf,
    /// Held while the file is changed.
    changing: Mutex<()>,
}

impl Folders {
    pub fn new(file: PathBuf) -> Self {
        Self { file, changing: Mutex::default() }
    }

    fn changing(&self) -> MutexGuard<'_, ()> {
        self.changing.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn read(&self) -> BTreeMap<String, Made> {
        // A damaged file is set aside: what was downloaded before is the user's then.
        store::read_json(&self.file).ok().flatten().unwrap_or_default()
    }

    /// The folder in `base` for torrent `hash`, there for it alone: the one
    /// it had before, or a new one. `files` says which go in it, and
    /// `extension` wants it.
    pub fn take(&self, base: &Path, name: &str, hash: &str, files: impl Fn(&Path) -> Result<Vec<PathBuf>, Unusable>, extension: &str) -> anyhow::Result<PathBuf> {
        let name = folder_name(name, hash);
        let short: String = hash.chars().take(8).collect();
        let others = (1..100).map(|n| if n == 1 { format!("{name}-{short}") } else { format!("{name}-{short}-{n}") });
        for folder in std::iter::once(name.clone()).chain(others).map(|name| base.join(name)) {
            let files = files(&folder)?;
            match std::fs::create_dir(&folder) {
                Ok(()) => return self.add(&folder, hash, &files, extension).map(|()| folder.clone()).inspect_err(|_| drop(std::fs::remove_dir(&folder))),
                Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(anyhow::Error::new(e).context(folder.display().to_string())),
                Err(_) if self.made(&folder, hash).is_some() => return self.add(&folder, hash, &files, extension).map(|()| folder),
                Err(_) => {}
            }
        }
        anyhow::bail!("every folder for {name} is taken")
    }

    /// What's known of `folder`, if it's still the one that was made for
    /// torrent `hash`.
    fn made(&self, folder: &Path, hash: &str) -> Option<Made> {
        let made = self.read().remove(&key(folder).ok()?)?;
        made.is(&Made::now(folder, hash)?).then_some(made)
    }

    /// The torrent's files, by where they go in `folder`. Why not, if that
    /// isn't its folder any more or a link in it leads somewhere else.
    pub fn files(&self, folder: &Path, hash: &str) -> Result<Vec<PathBuf>, String> {
        let files = self.made(folder, hash).ok_or_else(|| format!("{} isn't the folder ReVLC made for it", folder.display()))?.files;
        if let Some(file) = files.iter().find(|file| !is_safe_path(file)) {
            return Err(format!("the file name {} isn't safe", file.display()));
        }
        match link_inside(folder, &files) {
            Some(link) => Err(format!("{} is a link", link.display())),
            None => Ok(files),
        }
    }

    /// The folder of the torrent that has a file that goes to `path`, and
    /// which of its files that is.
    fn with(&self, path: &Path) -> Option<(PathBuf, Made, usize)> {
        self.read().into_iter().find_map(|(at, made)| {
            // Several can end alike: `01.mkv` and `Disc 2/01.mkv`.
            let (index, folder) = made.files.iter().enumerate().filter(|(_, file)| path.ends_with(file)).find_map(|(index, file)| {
                let folder = path.ancestors().nth(file.components().count())?;
                (key(folder).ok()? == at).then_some((index, folder))
            })?;
            Some((folder.to_path_buf(), made, index))
        })
    }

    /// Whether `path` is where one of a torrent's files goes.
    pub fn is_download(&self, path: &Path) -> bool {
        self.with(path).is_some()
    }

    /// The torrent and which of its files is at `path`, if that isn't all
    /// there yet.
    pub fn unfinished(&self, path: &Path) -> Option<(String, usize)> {
        let (folder, made, index) = self.with(path)?;
        (made.unfinished.contains(&index) && made.is(&Made::now(&folder, &made.torrent)?)).then_some((made.torrent, index))
    }

    /// Remembers which files in `folder` aren't all there yet.
    pub fn set_unfinished(&self, folder: &Path, hash: &str, unfinished: BTreeSet<usize>) {
        let _changing = self.changing();
        let mut folders = self.read();
        let Some(made) = key(folder).ok().and_then(|key| folders.get_mut(&key)).filter(|made| made.torrent == hash && made.unfinished != unfinished) else { return };
        made.unfinished = unfinished;
        self.write(&folders);
    }

    /// Remembers that `extension` had what's in `folder` downloaded too.
    pub fn add_owner(&self, folder: &Path, hash: &str, extension: &str) {
        let _changing = self.changing();
        let mut folders = self.read();
        let made = key(folder).ok().and_then(|key| folders.get_mut(&key)).filter(|made| made.torrent == hash);
        if made.is_some_and(|made| made.of.insert(extension.into())) {
            self.write(&folders);
        }
    }

    /// The add-ons that had torrent `hash` downloaded.
    pub fn owners(&self, hash: &str) -> BTreeSet<String> {
        self.read().into_values().filter(|made| made.torrent == hash).flat_map(|made| made.of).collect()
    }

    /// Deletes these of its files, then the folders that are empty without
    /// them. What else is in there is the user's, and so is the folder then.
    pub fn delete(&self, folder: &Path, files: &[PathBuf]) -> Result<(), String> {
        let mut kept = None;
        for file in files {
            if let Err(e) = std::fs::remove_file(folder.join(file))
                && !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
            {
                kept.get_or_insert_with(|| format!("{}: {e}", file.display()));
            }
        }
        if let Some(why) = kept {
            return Err(why);
        }
        // A folder sorts before what's in it.
        let inside: BTreeSet<&Path> = files.iter().flat_map(|file| file.ancestors().skip(1)).filter(|path| path.parent().is_some()).collect();
        for path in inside.into_iter().rev() {
            let _ = std::fs::remove_dir(folder.join(path));
        }
        let _ = std::fs::remove_dir(folder);
        self.give_back(folder);
        Ok(())
    }

    fn add(&self, folder: &Path, hash: &str, files: &[PathBuf], extension: &str) -> anyhow::Result<()> {
        let _changing = self.changing();
        let (mut of, unfinished) = match self.made(folder, hash) {
            Some(made) => (made.of, made.unfinished),
            None => (BTreeSet::new(), (0..files.len()).collect()),
        };
        of.insert(extension.into());
        let made = Made { files: files.to_vec(), of, unfinished, ..Made::now(folder, hash).context("it went away again")? };
        let mut folders = self.read();
        if folders.len() >= MANY {
            folders.retain(|folder, _| Path::new(folder).exists());
        }
        folders.insert(key(folder)?, made);
        store::write_json_private(&self.file, &folders, false).map_err(anyhow::Error::msg)
    }

    /// The folder's torrent is gone with its files. What may still be in it
    /// is the user's.
    fn give_back(&self, folder: &Path) {
        if let Ok(key) = key(folder) {
            self.keep(|path, _| path != key);
        }
    }

    /// Forgets the folders of torrent `hash` that the user has deleted.
    pub fn forget_deleted(&self, hash: &str) {
        self.keep(|path, made| made.torrent != hash || Path::new(path).exists());
    }

    /// Forgets what was downloaded for `extension` alone. It's all the user's then.
    pub fn forget_all_of(&self, extension: &str) {
        self.keep(|_, made| {
            made.of.remove(extension);
            !made.of.is_empty()
        });
    }

    fn keep(&self, wanted: impl Fn(&str, &mut Made) -> bool) {
        let _changing = self.changing();
        let mut folders = self.read();
        if folders.is_empty() {
            return;
        }
        folders.retain(|path, made| wanted(path, made));
        self.write(&folders);
    }

    fn write(&self, folders: &BTreeMap<String, Made>) {
        if let Err(e) = store::write_json_private(&self.file, folders, false) {
            eprintln!("revlc: {e}");
        }
    }
}

/// What a folder is remembered by: the same however the way to it is written.
fn key(folder: &Path) -> std::io::Result<String> {
    let base = std::fs::canonicalize(folder.parent().unwrap_or(folder))?;
    Ok(base.join(folder.file_name().unwrap_or_default()).to_string_lossy().into_owned())
}

fn folder_name(name: &str, hash: &str) -> String {
    let edge = |c: char| c == '.' || c.is_whitespace();
    let cleaned: String = readable(name).chars().map(|c| if is_unusual(c) || matches!(c, '/' | '\\') { '_' } else { c }).collect();
    let short: String = cleaned.trim_matches(edge).chars().take(80).collect();
    // With room for what tells it apart from others.
    let short = start_of(&short, LONGEST_NAME - 20);
    let short = short.trim_matches(edge);
    if is_safe_name(short) { short.into() } else { format!("torrent-{}", hash.chars().take(12).collect::<String>()) }
}
