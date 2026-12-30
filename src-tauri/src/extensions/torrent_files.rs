//! Which files a torrent may have. It names them itself, and anyone can make
//! one, so a name must lead to a file in the torrent's own folder, whatever
//! the system. The torrent engine checks names too, but before decoding them.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use librqbit::file_info::FileInfo;
use librqbit::storage::filesystem::{FilesystemStorage, FilesystemStorageFactory};
use librqbit::storage::{BoxStorageFactory, StorageFactory, StorageFactoryExt};
use librqbit::{ManagedTorrentShared, TorrentMetadata, ValidatedTorrentMetaV1Info};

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

/// Keeps torrents in files as the engine does, but only once their names are
/// checked: whatever way a torrent came in, this comes before its files are
/// made, opened again or deleted.
#[derive(Clone, Copy, Default)]
pub(super) struct CheckedFiles(FilesystemStorageFactory);

impl StorageFactory for CheckedFiles {
    type Storage = FilesystemStorage;

    fn create(&self, shared: &ManagedTorrentShared, metadata: &TorrentMetadata) -> anyhow::Result<FilesystemStorage> {
        if let Some(file) = unsafe_file(&metadata.file_infos) {
            anyhow::bail!("a file name isn't safe: {file}");
        }
        self.0.create(shared, metadata)
    }

    fn clone_box(&self) -> BoxStorageFactory {
        self.boxed()
    }
}

/// Folders remembered before those that are gone are forgotten.
const MANY: usize = 1000;

/// Which torrent each download folder was made for, kept in a file. A folder
/// that isn't here is the user's own, whatever its name, and is left alone.
pub(super) struct Folders(pub PathBuf);

impl Folders {
    fn read(&self) -> BTreeMap<String, String> {
        // A damaged file is set aside: what was downloaded before is the user's then.
        store::read_json(&self.0).ok().flatten().unwrap_or_default()
    }

    /// The folder in `base` for torrent `hash`, there for it alone: the one
    /// it had before, an empty one, or a new one.
    pub fn take(&self, base: &Path, name: &str, hash: &str) -> Result<PathBuf, String> {
        let mut folders = self.read();
        let name = folder_name(name, hash);
        let short: String = hash.chars().take(8).collect();
        let others = (1..100).map(|n| if n == 1 { format!("{name}-{short}") } else { format!("{name}-{short}-{n}") });
        for folder in std::iter::once(name.clone()).chain(others).map(|name| base.join(name)) {
            let new = match std::fs::create_dir(&folder) {
                Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(format!("{}: {e}", folder.display())),
                created => created.is_ok(),
            };
            // A file, or a folder that can't be read.
            let (Ok(key), Ok(mut inside)) = (key(&folder), std::fs::read_dir(&folder)) else { continue };
            match folders.get(&key) {
                Some(of) if of == hash => return Ok(folder),
                None if inside.next().is_none() => {}
                // The one it was made for has been deleted.
                _ if new => {}
                _ => continue,
            }
            if folders.len() >= MANY {
                folders.retain(|folder, _| Path::new(folder).exists());
            }
            folders.insert(key, hash.into());
            store::write_json_private(&self.0, &folders, false)?;
            return Ok(folder);
        }
        Err(format!("every folder for {name} is taken"))
    }

    /// The folder's torrent is gone with its files. What may still be in it
    /// is the user's.
    pub fn give_back(&self, folder: &str) {
        let mut folders = self.read();
        if folders.remove(folder).is_some()
            && let Err(e) = store::write_json_private(&self.0, &folders, false)
        {
            eprintln!("revlc: {e}");
        }
    }
}

/// What a folder is remembered by: the same however it's written.
pub(super) fn key(folder: &Path) -> std::io::Result<String> {
    Ok(std::fs::canonicalize(folder)?.to_string_lossy().into_owned())
}

fn folder_name(name: &str, hash: &str) -> String {
    let edge = |c: char| c == '.' || c.is_whitespace();
    let cleaned: String = name.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    let short: String = cleaned.trim_matches(edge).chars().take(80).collect();
    let short = short.trim_matches(edge);
    if is_safe_name(short) { short.into() } else { format!("torrent-{}", hash.chars().take(12).collect::<String>()) }
}
