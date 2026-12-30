//! Which files a torrent may have. It names them itself, and anyone can make
//! one, so a name must lead to a file in the torrent's own folder, whatever
//! the system. The torrent engine checks names too, but before decoding them.

use std::path::{Component, Path};

use librqbit::file_info::FileInfo;
use librqbit::storage::filesystem::{FilesystemStorage, FilesystemStorageFactory};
use librqbit::storage::{BoxStorageFactory, StorageFactory, StorageFactoryExt};
use librqbit::{ManagedTorrentShared, TorrentMetadata, ValidatedTorrentMetaV1Info};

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
