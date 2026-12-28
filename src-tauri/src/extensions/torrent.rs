//! Minimal lazy-initialized BitTorrent engine primitive for extensions
//! (`revlc.torrent`). Nothing starts until an extension adds a torrent, and
//! app shutdown stops the session cleanly.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use librqbit::api::TorrentIdOrHash;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ManagedTorrent,
    Session, SessionOptions, TorrentStatsState,
};
use serde::Serialize;

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

/// Snapshot of one file inside a torrent.
#[derive(Clone, Debug, Serialize)]
pub struct TorrentFileInfo {
    pub name: String,
    pub path: String,
    pub size: u64,
    pub downloaded: u64,
    pub finished: bool,
}

/// Snapshot of one managed torrent, returned to Lua as a table.
#[derive(Clone, Debug, Serialize)]
pub struct TorrentInfo {
    pub id: usize,
    pub info_hash: String,
    pub name: String,
    pub folder: String,
    pub state: &'static str,
    pub finished: bool,
    pub progress: f64,
    pub downloaded: u64,
    pub total: u64,
    pub download_speed: u64,
    pub upload_speed: u64,
    pub peers: u32,
    pub error: Option<String>,
    pub files: Vec<TorrentFileInfo>,
}

/// Lazy-initialized `librqbit::Session` shared across extensions.
pub struct TorrentManager {
    default_dir: PathBuf,
    active: Mutex<Option<Arc<Session>>>,
    init: tokio::sync::Mutex<()>,
    closed: AtomicBool,
}

impl TorrentManager {
    pub fn new(default_dir: PathBuf) -> Self {
        Self {
            default_dir,
            active: Mutex::new(None),
            init: tokio::sync::Mutex::new(()),
            closed: AtomicBool::new(false),
        }
    }

    fn current(&self) -> Option<Arc<Session>> {
        self.active.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    async fn session(&self) -> Result<Arc<Session>, String> {
        if self.closed.load(Ordering::Relaxed) {
            return Err("ReVLC is quitting".into());
        }
        if let Some(session) = self.current() {
            return Ok(session);
        }
        let _guard = self.init.lock().await;
        if self.closed.load(Ordering::Relaxed) {
            return Err("ReVLC is quitting".into());
        }
        if let Some(session) = self.current() {
            return Ok(session);
        }
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        std::fs::create_dir_all(&self.default_dir).map_err(|e| format!("could not create torrent folder: {e}"))?;
        let opts = SessionOptions {
            dht: Some(DhtSessionConfig { persistence: None, ..Default::default() }),
            persistence: None,
            fastresume: false,
            ..Default::default()
        };
        let session = Session::new_with_opts(self.default_dir.clone(), opts)
            .await
            .map_err(|e| format!("could not start torrent session: {e}"))?;
        if self.closed.load(Ordering::Relaxed) {
            let _ = tokio::time::timeout(SHUTDOWN_TIMEOUT, session.stop()).await;
            return Err("ReVLC is quitting".into());
        }
        *self.active.lock().unwrap_or_else(|e| e.into_inner()) = Some(session.clone());
        Ok(session)
    }

    pub async fn add(&self, source: String, folder: String) -> Result<TorrentInfo, String> {
        let source = source.trim().to_string();
        if source.is_empty() {
            return Err("torrent source is required".into());
        }
        let folder = folder.trim().to_string();
        if folder.is_empty() {
            return Err("download folder is required".into());
        }
        std::fs::create_dir_all(&folder).map_err(|e| format!("could not create download folder: {e}"))?;

        let add = if is_remote_source(&source) {
            AddTorrent::from_url(source)
        } else {
            let bytes = std::fs::read(&source).map_err(|e| format!("could not read torrent file: {e}"))?;
            AddTorrent::from_bytes(bytes)
        };

        let session = self.session().await?;
        let opts = AddTorrentOptions {
            output_folder: Some(folder),
            overwrite: true,
            ..Default::default()
        };
        let response = session
            .add_torrent(add, Some(opts))
            .await
            .map_err(|e| e.to_string())?;
        let handle = match response {
            AddTorrentResponse::Added(_, handle) | AddTorrentResponse::AlreadyManaged(_, handle) => handle,
            AddTorrentResponse::ListOnly(_) => return Err("torrent was not added".into()),
        };
        Ok(snapshot(&handle))
    }

    pub fn list(&self) -> Vec<TorrentInfo> {
        let Some(session) = self.current() else {
            return Vec::new();
        };
        let mut items = session.with_torrents(|torrents| {
            torrents.map(|(_, handle)| snapshot(handle)).collect::<Vec<_>>()
        });
        items.sort_by_key(|t| t.id);
        items
    }

    pub fn get(&self, id: &str) -> Option<TorrentInfo> {
        let session = self.current()?;
        let key = parse_id(id).ok()?;
        let handle = session.get(key)?;
        Some(snapshot(&handle))
    }

    pub async fn pause(&self, id: &str) -> Result<(), String> {
        let session = self.current().ok_or("torrent session is not running")?;
        let key = parse_id(id)?;
        let handle = session.get(key).ok_or("torrent not found")?;
        session.pause(&handle).await.map_err(|e| e.to_string())
    }

    pub async fn resume(&self, id: &str) -> Result<(), String> {
        let session = self.current().ok_or("torrent session is not running")?;
        let key = parse_id(id)?;
        let handle = session.get(key).ok_or("torrent not found")?;
        session.unpause(&handle).await.map_err(|e| e.to_string())
    }

    pub async fn remove(&self, id: &str, delete_files: bool) -> Result<(), String> {
        let session = self.current().ok_or("torrent session is not running")?;
        let key = parse_id(id)?;
        session.delete(key, delete_files).await.map_err(|e| e.to_string())
    }

    /// Stops the active session cleanly on app shutdown.
    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::Relaxed);
        let session = self.active.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(session) = session {
            tauri::async_runtime::block_on(async {
                let _ = tokio::time::timeout(SHUTDOWN_TIMEOUT, session.stop()).await;
            });
        }
    }
}

fn is_remote_source(source: &str) -> bool {
    let lower = source.to_ascii_lowercase();
    lower.starts_with("magnet:") || lower.starts_with("http://") || lower.starts_with("https://")
}

fn parse_id(id: &str) -> Result<TorrentIdOrHash, String> {
    if let Ok(num) = id.parse::<usize>() {
        return Ok(TorrentIdOrHash::Id(num));
    }
    TorrentIdOrHash::parse(id).map_err(|_| format!("invalid torrent id: {id}"))
}

fn snapshot(handle: &ManagedTorrent) -> TorrentInfo {
    let stats = handle.stats();
    let state = match stats.state {
        TorrentStatsState::Initializing { .. } => "initializing",
        TorrentStatsState::Live => "live",
        TorrentStatsState::Paused => "paused",
        TorrentStatsState::Error => "error",
    };
    let progress = if stats.total_bytes > 0 {
        (stats.progress_bytes as f64 / stats.total_bytes as f64).clamp(0.0, 1.0)
    } else if stats.finished {
        1.0
    } else {
        0.0
    };
    let (download_speed, upload_speed, peers) = match &stats.live {
        Some(live) => (
            live.download_speed.as_bytes(),
            live.upload_speed.as_bytes(),
            live.snapshot.peer_stats.live,
        ),
        None => (0, 0, 0),
    };
    let folder = handle.output_folder().to_path_buf();
    let files = handle
        .with_metadata(|meta| {
            meta.file_infos
                .iter()
                .enumerate()
                .map(|(idx, fi)| {
                    let downloaded = stats.file_progress.get(idx).copied().unwrap_or(0);
                    let path = folder.join(&fi.relative_filename);
                    TorrentFileInfo {
                        name: fi.relative_filename.to_string_lossy().into_owned(),
                        path: path.to_string_lossy().into_owned(),
                        size: fi.len,
                        downloaded,
                        finished: fi.len == 0 || downloaded >= fi.len,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    TorrentInfo {
        id: handle.id(),
        info_hash: handle.info_hash().as_string(),
        name: handle.name().unwrap_or_default(),
        folder: folder.to_string_lossy().into_owned(),
        state,
        finished: stats.finished,
        progress,
        downloaded: stats.progress_bytes,
        total: stats.total_bytes,
        download_speed,
        upload_speed,
        peers,
        error: stats.error,
        files,
    }
}
