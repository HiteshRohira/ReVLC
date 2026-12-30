//! Which files a torrent may have, and which folder. It names them itself, and
//! anyone can make one, so a name must lead to a file in the torrent's own folder, whatever
//! the system. The torrent engine checks names too, but before decoding them.

use std::collections::{BTreeMap, HashSet};
use std::fs::Metadata;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use librqbit::file_info::FileInfo;
use librqbit::storage::filesystem::{FilesystemStorage, FilesystemStorageFactory};
use librqbit::storage::{BoxStorageFactory, StorageFactory, StorageFactoryExt};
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

/// The first file of a torrent that's being added whose name isn't safe.
/// Each part is looked at by itself, before they are put together.
pub(super) fn unsafe_name<B: AsRef<[u8]>>(info: &ValidatedTorrentMetaV1Info<B>) -> Option<String> {
    info.iter_file_details().map(|file| file.filename).find(|name| !name.iter_components().all(|part| is_safe_name(&part)) || !is_safe_path(&name.to_pathbuf())).map(|name| format!("{:?}", name.to_vec()))
}

/// The same for the files of a torrent the engine has.
pub(super) fn unsafe_file(files: &[FileInfo]) -> Option<String> {
    files.iter().map(|file| &file.relative_filename).find(|path| !is_safe_path(path)).map(|path| format!("{path:?}"))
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

/// Keeps torrents in files as the engine does, but only once their names and
/// the folder they go in are checked: whatever way a torrent came in, this
/// comes before its files are made, opened again or deleted.
#[derive(Clone, Default)]
pub(super) struct CheckedFiles {
    /// The torrent's folder, if it was given one.
    pub folder: Option<PathBuf>,
    files: FilesystemStorageFactory,
}

impl CheckedFiles {
    pub fn within(folder: &Path) -> Self {
        Self { folder: Some(folder.into()), ..Default::default() }
    }
}

impl StorageFactory for CheckedFiles {
    type Storage = FilesystemStorage;

    fn create(&self, shared: &ManagedTorrentShared, metadata: &TorrentMetadata) -> anyhow::Result<FilesystemStorage> {
        if let Some(file) = unsafe_file(&metadata.file_infos) {
            anyhow::bail!("a file name isn't safe: {file}");
        }
        if let Some(link) = self.folder.as_ref().and_then(|folder| if is_link(folder) { Some(folder.clone()) } else { link_inside(folder, metadata.file_infos.iter().map(|file| &file.relative_filename)) }) {
            anyhow::bail!("there's a link in its folder: {}", link.display());
        }
        self.files.create(shared, metadata)
    }

    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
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
        Some(Self { torrent: torrent.into(), at, number })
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
pub(super) struct Folders(pub PathBuf);

impl Folders {
    fn read(&self) -> BTreeMap<String, Made> {
        // A damaged file is set aside: what was downloaded before is the user's then.
        store::read_json(&self.0).ok().flatten().unwrap_or_default()
    }

    /// The folder in `base` for torrent `hash`, there for it alone: the one
    /// it had before, or a new one.
    pub fn take(&self, base: &Path, name: &str, hash: &str) -> Result<PathBuf, String> {
        let name = folder_name(name, hash);
        let short: String = hash.chars().take(8).collect();
        let others = (1..100).map(|n| if n == 1 { format!("{name}-{short}") } else { format!("{name}-{short}-{n}") });
        for folder in std::iter::once(name.clone()).chain(others).map(|name| base.join(name)) {
            match std::fs::create_dir(&folder) {
                Ok(()) => return self.add(&folder, hash).map(|()| folder.clone()).inspect_err(|_| drop(std::fs::remove_dir(&folder))),
                Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(format!("{}: {e}", folder.display())),
                Err(_) if self.has(&folder, hash) => return Ok(folder),
                Err(_) => {}
            }
        }
        Err(format!("every folder for {name} is taken"))
    }

    /// Whether `folder` is still the one that was made for torrent `hash`.
    pub fn has(&self, folder: &Path, hash: &str) -> bool {
        let made = key(folder).ok().and_then(|key| self.read().remove(&key));
        made.zip(Made::now(folder, hash)).is_some_and(|(made, now)| made.is(&now))
    }

    fn add(&self, folder: &Path, hash: &str) -> Result<(), String> {
        let made = Made::now(folder, hash).ok_or("it went away again")?;
        let mut folders = self.read();
        if folders.len() >= MANY {
            folders.retain(|folder, _| Path::new(folder).exists());
        }
        folders.insert(key(folder).map_err(|e| e.to_string())?, made);
        store::write_json_private(&self.0, &folders, false)
    }

    /// The folder's torrent is gone with its files. What may still be in it
    /// is the user's.
    pub fn give_back(&self, folder: &Path) {
        let mut folders = self.read();
        if key(folder).is_ok_and(|key| folders.remove(&key).is_some())
            && let Err(e) = store::write_json_private(&self.0, &folders, false)
        {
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
    let cleaned: String = name.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    let short: String = cleaned.trim_matches(edge).chars().take(80).collect();
    let short = short.trim_matches(edge);
    if is_safe_name(short) { short.into() } else { format!("torrent-{}", hash.chars().take(12).collect::<String>()) }
}
