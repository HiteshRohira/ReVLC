//! Lazy-initialized BitTorrent engine primitive for extensions (`revlc.torrent`),
//! with sequential piece prioritization and a loopback HTTP Range streaming
//! server that exposes downloaded ranges and buffering state to ReVLC's seek bar.

use std::collections::{HashMap, HashSet};
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use librqbit::api::TorrentIdOrHash;
use librqbit::file_info::FileInfo;
use librqbit::storage::StorageFactoryExt;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, Api, DhtSessionConfig, ManagedTorrent,
    Session, SessionOptions, TorrentStatsState,
};
use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, Semaphore};

use super::torrent_files::{CheckedFiles, unsafe_file, unsafe_name};

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);
const ADD_TIMEOUT: Duration = Duration::from_secs(45);
const HTTP_READ_TIMEOUT: Duration = Duration::from_secs(10);
const WAITING_THRESHOLD: Duration = Duration::from_millis(120);
const STREAM_CHUNK_SIZE: usize = 64 * 1024;
const READY_HEAD_MAX_BYTES: u64 = 4 * 1024 * 1024;
/// Cap background pre-readers so `librqbit`'s `BlockingSpawner` always keeps
/// plenty of permits free for live HTTP playback streams.
const MAX_CONCURRENT_PREREADERS: usize = 2;

const VIDEO_EXTS: &[&str] = &[
    "mp4", "mkv", "avi", "mov", "webm", "m4v", "ts", "m2ts", "mts", "mpg", "mpeg", "flv", "wmv", "ogv", "3gp",
];
const AUDIO_EXTS: &[&str] = &["mp3", "flac", "m4a", "m4b", "aac", "ogg", "oga", "wav", "opus"];
const TAIL_INDEX_EXTS: &[&str] = &["mp4", "m4v", "mov", "m4a", "m4b", "mkv", "webm", "avi"];

/// Snapshot of one file inside a torrent.
#[derive(Clone, Debug, Serialize)]
pub struct TorrentFileInfo {
    pub index: usize,
    pub name: String,
    pub path: String,
    pub size: u64,
    pub downloaded: u64,
    pub finished: bool,
    pub stream_url: Option<String>,
    pub ready_to_play: bool,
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
    pub sequential: bool,
    pub progress: f64,
    pub downloaded: u64,
    pub total: u64,
    pub download_speed: u64,
    pub upload_speed: u64,
    pub peers: u32,
    pub error: Option<String>,
    pub files: Vec<TorrentFileInfo>,
}

/// Simple cooperative cancellation signal without extra crate dependencies.
struct ShutdownSignal {
    flag: AtomicBool,
    notify: Notify,
}

impl ShutdownSignal {
    fn new() -> Self {
        Self {
            flag: AtomicBool::new(false),
            notify: Notify::new(),
        }
    }

    fn cancel(&self) {
        if !self.flag.swap(true, Ordering::SeqCst) {
            self.notify.notify_waiters();
        }
    }

    fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::Acquire)
    }

    async fn cancelled(&self) {
        loop {
            let notified = self.notify.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
            if self.is_cancelled() {
                return;
            }
        }
    }
}

struct TorrentRuntime {
    session: Arc<Session>,
    api: Api,
    port: u16,
    shutdown: Arc<ShutdownSignal>,
    waiting: Mutex<HashMap<(usize, usize), usize>>,
    active_streams: Mutex<HashMap<usize, usize>>,
    stream_started: Notify,
    sequential_enabled: Mutex<HashSet<usize>>,
    prereaders: Mutex<HashMap<usize, Arc<ShutdownSignal>>>,
    prereader_slots: Arc<Semaphore>,
}

impl TorrentRuntime {
    fn mark_waiting(self: &Arc<Self>, torrent_id: usize, file_idx: usize) -> WaitingGuard {
        {
            let mut map = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
            *map.entry((torrent_id, file_idx)).or_insert(0) += 1;
        }
        WaitingGuard {
            runtime: Arc::clone(self),
            key: (torrent_id, file_idx),
        }
    }

    fn is_waiting(&self, torrent_id: usize, file_idx: usize) -> bool {
        self.waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(torrent_id, file_idx))
            .copied()
            .unwrap_or(0)
            > 0
    }

    fn mark_active_stream(self: &Arc<Self>, torrent_id: usize) -> ActiveStreamGuard {
        {
            let mut map = self.active_streams.lock().unwrap_or_else(|e| e.into_inner());
            *map.entry(torrent_id).or_insert(0) += 1;
        }
        self.stream_started.notify_waiters();
        ActiveStreamGuard {
            runtime: Arc::clone(self),
            torrent_id,
        }
    }

    fn has_active_stream(&self, torrent_id: usize) -> bool {
        self.active_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&torrent_id)
            .copied()
            .unwrap_or(0)
            > 0
    }

    fn is_sequential(&self, torrent_id: usize) -> bool {
        self.sequential_enabled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&torrent_id)
    }

    fn set_sequential(self: &Arc<Self>, handle: Arc<ManagedTorrent>, enabled: bool) {
        let tid = handle.id();
        {
            let mut set = self.sequential_enabled.lock().unwrap_or_else(|e| e.into_inner());
            if enabled {
                set.insert(tid);
            } else {
                set.remove(&tid);
            }
        }
        if enabled {
            self.start_prereader(handle);
        } else {
            self.stop_prereader(tid);
        }
    }

    fn start_prereader(self: &Arc<Self>, handle: Arc<ManagedTorrent>) {
        let tid = handle.id();
        let cancel = Arc::new(ShutdownSignal::new());
        {
            let mut map = self.prereaders.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(old) = map.insert(tid, cancel.clone()) {
                old.cancel();
            }
        }
        let runtime = Arc::clone(self);
        tokio::spawn(async move {
            run_sequential_prereader(runtime, handle, cancel).await;
        });
    }

    fn stop_prereader(&self, torrent_id: usize) {
        if let Some(cancel) = self
            .prereaders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&torrent_id)
        {
            cancel.cancel();
        }
    }

    fn cleanup_torrent(&self, torrent_id: usize) {
        self.stop_prereader(torrent_id);
        self.sequential_enabled
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&torrent_id);
        self.waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|&(tid, _), _| tid != torrent_id);
        self.active_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&torrent_id);
    }

    fn cancel_all(&self) {
        self.shutdown.cancel();
        let prereaders: Vec<_> = self
            .prereaders
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, s)| s)
            .collect();
        for s in prereaders {
            s.cancel();
        }
    }
}

struct WaitingGuard {
    runtime: Arc<TorrentRuntime>,
    key: (usize, usize),
}

impl Drop for WaitingGuard {
    fn drop(&mut self) {
        let mut map = self.runtime.waiting.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = map.get_mut(&self.key) {
            if *count <= 1 {
                map.remove(&self.key);
            } else {
                *count -= 1;
            }
        }
    }
}

struct ActiveStreamGuard {
    runtime: Arc<TorrentRuntime>,
    torrent_id: usize,
}

impl Drop for ActiveStreamGuard {
    fn drop(&mut self) {
        let mut map = self
            .runtime
            .active_streams
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(count) = map.get_mut(&self.torrent_id) {
            if *count <= 1 {
                map.remove(&self.torrent_id);
            } else {
                *count -= 1;
            }
        }
    }
}

static ACTIVE_RUNTIME: OnceLock<Mutex<Option<Arc<TorrentRuntime>>>> = OnceLock::new();

fn global_runtime_slot() -> &'static Mutex<Option<Arc<TorrentRuntime>>> {
    ACTIVE_RUNTIME.get_or_init(|| Mutex::new(None))
}

fn active_runtime() -> Option<Arc<TorrentRuntime>> {
    global_runtime_slot()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Lazy-initialized `librqbit::Session` + loopback HTTP Range server shared
/// across extensions.
pub struct TorrentManager {
    default_dir: PathBuf,
    active: Mutex<Option<Arc<TorrentRuntime>>>,
    init: tokio::sync::Mutex<()>,
    owners: Mutex<HashSet<String>>,
    closed: AtomicBool,
}

impl TorrentManager {
    pub fn new(default_dir: PathBuf) -> Self {
        Self {
            default_dir,
            active: Mutex::new(None),
            init: tokio::sync::Mutex::new(()),
            owners: Mutex::new(HashSet::new()),
            closed: AtomicBool::new(false),
        }
    }

    fn current(&self) -> Option<Arc<TorrentRuntime>> {
        self.active.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    async fn runtime(&self) -> Result<Arc<TorrentRuntime>, String> {
        if self.closed.load(Ordering::Relaxed) {
            return Err("ReVLC is quitting".into());
        }
        if let Some(rt) = self.current() {
            return Ok(rt);
        }
        let _guard = self.init.lock().await;
        if self.closed.load(Ordering::Relaxed) {
            return Err("ReVLC is quitting".into());
        }
        if let Some(rt) = self.current() {
            return Ok(rt);
        }
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        std::fs::create_dir_all(&self.default_dir)
            .map_err(|e| format!("could not create torrent folder: {e}"))?;
        let opts = SessionOptions {
            // Tests stay off the network.
            dht: (!cfg!(test)).then(|| DhtSessionConfig {
                persistence: None,
                ..Default::default()
            }),
            default_storage_factory: Some(CheckedFiles::default().boxed()),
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

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("could not start torrent stream server: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("could not inspect torrent stream server address: {e}"))?
            .port();

        let api = Api::new(session.clone(), None);
        let shutdown = Arc::new(ShutdownSignal::new());
        let rt = Arc::new(TorrentRuntime {
            session,
            api,
            port,
            shutdown,
            waiting: Mutex::new(HashMap::new()),
            active_streams: Mutex::new(HashMap::new()),
            stream_started: Notify::new(),
            sequential_enabled: Mutex::new(HashSet::new()),
            prereaders: Mutex::new(HashMap::new()),
            prereader_slots: Arc::new(Semaphore::new(MAX_CONCURRENT_PREREADERS)),
        });

        let server_rt = Arc::clone(&rt);
        tokio::spawn(async move {
            run_http_server(listener, server_rt).await;
        });

        *self.active.lock().unwrap_or_else(|e| e.into_inner()) = Some(rt.clone());
        *global_runtime_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(rt.clone());
        Ok(rt)
    }

    pub async fn add(
        &self,
        source: String,
        folder: String,
        sequential: bool,
        owner: Option<String>,
    ) -> Result<TorrentInfo, String> {
        let source = source.trim().to_string();
        if source.is_empty() {
            return Err("torrent source is required".into());
        }
        let folder = folder.trim().to_string();
        if folder.is_empty() {
            return Err("download folder is required".into());
        }
        std::fs::create_dir_all(&folder)
            .map_err(|e| format!("could not create download folder: {e}"))?;

        let make_add = |src: &str| -> Result<AddTorrent<'static>, String> {
            if is_remote_source(src) {
                Ok(AddTorrent::from_url(src.to_string()))
            } else {
                let bytes = std::fs::read(src)
                    .map_err(|e| format!("could not read torrent file: {e}"))?;
                Ok(AddTorrent::from_bytes(bytes))
            }
        };

        let rt = self.runtime().await?;

        // Resolve metadata first (with timeout so dead magnets never hang the UI)
        // so we can place every torrent inside its own subfolder and never overwrite
        // or delete unrelated user files in the chosen download folder.
        let list_opts = AddTorrentOptions {
            list_only: true,
            ..Default::default()
        };
        let preview = tokio::time::timeout(
            ADD_TIMEOUT,
            rt.session.add_torrent(make_add(&source)?, Some(list_opts)),
        )
        .await
        .map_err(|_| "Timed out waiting for torrent metadata (no peers or unreachable tracker)".to_string())?
        .map_err(|e| e.to_string())?;

        let (info_hash_hex, target_dir) = match preview {
            AddTorrentResponse::ListOnly(list) => {
                if let Some(file) = unsafe_name(&list.info) {
                    return Err(refused(&file));
                }
                let hash = list.info_hash.as_string();
                let name = list.info.name().map(|s| s.into_owned()).unwrap_or_default();
                let expected: HashSet<PathBuf> = list
                    .info
                    .iter_file_details()
                    .map(|d| d.filename.to_pathbuf())
                    .collect();
                let dir = safe_torrent_dir(Path::new(&folder), &name, &hash, &expected)?;
                (hash, dir)
            }
            AddTorrentResponse::AlreadyManaged(_, handle) | AddTorrentResponse::Added(_, handle) => {
                if let Some(ext) = owner {
                    self.owners.lock().unwrap_or_else(|e| e.into_inner()).insert(ext);
                }
                rt.set_sequential(handle.clone(), sequential);
                return Ok(snapshot(&rt, &handle));
            }
        };

        // If already managed under this info_hash, return existing handle cleanly.
        if let Ok(key) = TorrentIdOrHash::parse(&info_hash_hex)
            && let Some(existing) = rt.session.get(key)
        {
            if let Some(ext) = owner {
                self.owners.lock().unwrap_or_else(|e| e.into_inner()).insert(ext);
            }
            rt.set_sequential(existing.clone(), sequential);
            return Ok(snapshot(&rt, &existing));
        }

        std::fs::create_dir_all(&target_dir)
            .map_err(|e| format!("could not create torrent folder: {e}"))?;

        let opts = AddTorrentOptions {
            output_folder: Some(target_dir.to_string_lossy().into_owned()),
            overwrite: true,
            ..Default::default()
        };
        let response = tokio::time::timeout(
            ADD_TIMEOUT,
            rt.session.add_torrent(make_add(&source)?, Some(opts)),
        )
        .await
        .map_err(|_| "Timed out starting torrent download".to_string())?
        .map_err(|e| e.to_string())?;
        let handle = match response {
            AddTorrentResponse::Added(_, handle)
            | AddTorrentResponse::AlreadyManaged(_, handle) => handle,
            AddTorrentResponse::ListOnly(_) => return Err("torrent was not added".into()),
        };
        if let Some(ext) = owner {
            self.owners.lock().unwrap_or_else(|e| e.into_inner()).insert(ext);
        }
        rt.set_sequential(handle.clone(), sequential);
        Ok(snapshot(&rt, &handle))
    }

    pub fn list(&self) -> Vec<TorrentInfo> {
        let Some(rt) = self.current() else {
            return Vec::new();
        };
        // Collect handles and release librqbit's session read lock BEFORE calling
        // `snapshot()` (which calls `api_dump_haves` and acquires the same read lock),
        // preventing writer-starvation deadlocks with concurrent add/remove calls.
        let handles: Vec<Arc<ManagedTorrent>> = rt
            .session
            .with_torrents(|torrents| torrents.map(|(_, handle)| handle.clone()).collect());
        let mut items: Vec<TorrentInfo> = handles.iter().map(|h| snapshot(&rt, h)).collect();
        items.sort_by_key(|t| t.id);
        items
    }

    /// Pauses all active torrents when an extension that started transfers stops
    /// or is uninstalled, so background transfers never keep running unseen.
    pub fn pause_for_owner(&self, extension: &str) {
        let had = self
            .owners
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(extension);
        if !had {
            return;
        }
        let Some(rt) = self.current() else {
            return;
        };
        let handles: Vec<Arc<ManagedTorrent>> = rt
            .session
            .with_torrents(|torrents| torrents.map(|(_, handle)| handle.clone()).collect());
        for handle in &handles {
            rt.stop_prereader(handle.id());
        }
        tauri::async_runtime::spawn(async move {
            for handle in handles {
                let _ = rt.session.pause(&handle).await;
            }
        });
    }

    pub fn get(&self, id: &str) -> Option<TorrentInfo> {
        let rt = self.current()?;
        let key = parse_id(id).ok()?;
        let handle = rt.session.get(key)?;
        Some(snapshot(&rt, &handle))
    }

    pub async fn pause(&self, id: &str) -> Result<(), String> {
        let rt = self.current().ok_or("torrent session is not running")?;
        let key = parse_id(id)?;
        let handle = rt.session.get(key).ok_or("torrent not found")?;
        rt.stop_prereader(handle.id());
        rt.session.pause(&handle).await.map_err(|e| e.to_string())
    }

    pub async fn resume(&self, id: &str) -> Result<(), String> {
        let rt = self.current().ok_or("torrent session is not running")?;
        let key = parse_id(id)?;
        let handle = rt.session.get(key).ok_or("torrent not found")?;
        check_files(&handle)?;
        rt.session.unpause(&handle).await.map_err(|e| e.to_string())?;
        if rt.is_sequential(handle.id()) {
            rt.start_prereader(handle);
        }
        Ok(())
    }

    pub async fn remove(&self, id: &str, delete_files: bool) -> Result<(), String> {
        let rt = self.current().ok_or("torrent session is not running")?;
        let key = parse_id(id)?;
        if let Some(handle) = rt.session.get(key) {
            if delete_files {
                check_files(&handle)?;
            }
            rt.cleanup_torrent(handle.id());
        }
        rt.session
            .delete(key, delete_files)
            .await
            .map_err(|e| e.to_string())
    }

    /// Stops the active session and loopback stream server cleanly on app shutdown.
    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::Relaxed);
        let runtime = self.active.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(rt) = runtime {
            rt.cancel_all();
            {
                let mut global = global_runtime_slot().lock().unwrap_or_else(|e| e.into_inner());
                if global.as_ref().is_some_and(|g| Arc::ptr_eq(g, &rt)) {
                    *global = None;
                }
            }
            tauri::async_runtime::block_on(async {
                let _ = tokio::time::timeout(SHUTDOWN_TIMEOUT, rt.session.stop()).await;
            });
        }
    }
}

/// Returns true if `uri` points to ReVLC's loopback torrent streaming server.
pub fn is_torrent_url(uri: &str) -> bool {
    parse_torrent_url(uri).is_some()
}

/// Parses `http://127.0.0.1:<port>/torrent/<torrent_id>/<file_idx>/...`.
pub(crate) fn parse_torrent_url(uri: &str) -> Option<(u16, usize, usize)> {
    let clean = uri.split(['?', '#']).next()?;
    let rest = clean.strip_prefix("http://127.0.0.1:")?;
    let (port_str, path) = rest.split_once('/')?;
    let port: u16 = port_str.parse().ok()?;
    let (torrent_id, file_idx) = parse_torrent_path(path)?;
    Some((port, torrent_id, file_idx))
}

/// Parses `torrent/<torrent_id>/<file_idx>[/<filename>]` (with or without leading `/`).
fn parse_torrent_path(path: &str) -> Option<(usize, usize)> {
    let path = path.split(['?', '#']).next()?;
    let path = path.strip_prefix('/').unwrap_or(path);
    let mut segs = path.split('/');
    if segs.next()? != "torrent" {
        return None;
    }
    let torrent_id: usize = segs.next()?.parse().ok()?;
    let file_idx: usize = segs.next()?.parse().ok()?;
    Some((torrent_id, file_idx))
}

/// Live downloaded ranges and buffering state for a torrent stream URI,
/// matching the exact format `webcache::player_kept` returns to the seek bar.
pub fn kept(uri: &str, length_ms: i64) -> Option<crate::webcache::Kept> {
    let (port, torrent_id, file_idx) = parse_torrent_url(uri)?;
    let rt = active_runtime()?;
    if rt.port != port {
        return None;
    }
    let handle = rt.session.get(TorrentIdOrHash::Id(torrent_id))?;
    let waiting = rt.is_waiting(torrent_id, file_idx);

    let file_meta = handle
        .with_metadata(|meta| {
            let fi = meta.file_infos.get(file_idx)?;
            let lengths = meta.lengths();
            Some((
                fi.offset_in_torrent,
                fi.len,
                lengths.default_piece_length() as u64,
                fi.piece_range.clone(),
            ))
        })
        .ok()
        .flatten();

    let Some((file_offset, file_len, piece_len, piece_range)) = file_meta else {
        return Some(crate::webcache::Kept {
            parts: Vec::new(),
            waiting,
        });
    };

    let Ok((have_bits, total_pieces)) = rt.api.api_dump_haves(TorrentIdOrHash::Id(torrent_id))
    else {
        return Some(crate::webcache::Kept {
            parts: Vec::new(),
            waiting,
        });
    };

    let parts = merge_piece_ranges_to_ms(
        file_offset,
        file_len,
        piece_len,
        total_pieces,
        piece_range,
        |p| have_bits.get(p).is_some_and(|b| *b),
        length_ms,
    );

    Some(crate::webcache::Kept { parts, waiting })
}

/// Converts downloaded piece indices overlapping `[file_offset, file_offset + file_len)`
/// into merged `[from_ms, to_ms]` intervals across `length_ms`.
pub(crate) fn merge_piece_ranges_to_ms<F>(
    file_offset: u64,
    file_len: u64,
    piece_len: u64,
    total_pieces: u32,
    piece_range: std::ops::Range<u32>,
    has_piece: F,
    length_ms: i64,
) -> Vec<(i64, i64)>
where
    F: Fn(usize) -> bool,
{
    if file_len == 0 || piece_len == 0 || length_ms <= 0 {
        return Vec::new();
    }
    let file_end = file_offset.saturating_add(file_len);
    let start_p = piece_range.start.min(total_pieces);
    let end_p = piece_range.end.min(total_pieces);

    let mut byte_ranges: Vec<(u64, u64)> = Vec::new();
    for p in start_p..end_p {
        if !has_piece(p as usize) {
            continue;
        }
        let p_start = (p as u64).saturating_mul(piece_len);
        let p_end = p_start.saturating_add(piece_len);
        let ov_start = p_start.max(file_offset);
        let ov_end = p_end.min(file_end);
        if ov_start >= ov_end {
            continue;
        }
        let rel_start = ov_start - file_offset;
        let rel_end = ov_end - file_offset;
        if let Some(last) = byte_ranges.last_mut()
            && rel_start <= last.1
        {
            last.1 = last.1.max(rel_end);
        } else {
            byte_ranges.push((rel_start, rel_end));
        }
    }

    let mut parts: Vec<(i64, i64)> = Vec::with_capacity(byte_ranges.len());
    for (from_byte, to_byte) in byte_ranges {
        let from_ms = ((from_byte as f64 / file_len as f64) * length_ms as f64)
            .round()
            .clamp(0.0, length_ms as f64) as i64;
        let to_ms = ((to_byte as f64 / file_len as f64) * length_ms as f64)
            .round()
            .clamp(0.0, length_ms as f64) as i64;
        if from_ms >= to_ms {
            continue;
        }
        if let Some(last) = parts.last_mut()
            && from_ms <= last.1
        {
            last.1 = last.1.max(to_ms);
        } else {
            parts.push((from_ms, to_ms));
        }
    }
    parts
}

/// Returns how many contiguous bytes from the start of a file are downloaded.
pub(crate) fn contiguous_head_bytes<F>(
    file_offset: u64,
    file_len: u64,
    piece_len: u64,
    total_pieces: u32,
    piece_range: std::ops::Range<u32>,
    has_piece: F,
) -> u64
where
    F: Fn(usize) -> bool,
{
    if file_len == 0 || piece_len == 0 {
        return file_len;
    }
    let file_end = file_offset.saturating_add(file_len);
    let start_p = piece_range.start.min(total_pieces);
    let end_p = piece_range.end.min(total_pieces);
    let mut contiguous_end = file_offset;

    for p in start_p..end_p {
        if !has_piece(p as usize) {
            break;
        }
        let p_start = (p as u64).saturating_mul(piece_len);
        let p_end = p_start.saturating_add(piece_len);
        if p_start > contiguous_end {
            break;
        }
        contiguous_end = contiguous_end.max(p_end.min(file_end));
        if contiguous_end >= file_end {
            return file_len;
        }
    }
    contiguous_end.saturating_sub(file_offset)
}

/// True when the file is finished or has downloaded a contiguous initial buffer
/// covering at least `min(4 MiB, file_len / 20)` (or at least 1 byte for tiny files).
pub(crate) fn is_ready_to_play(file_len: u64, finished: bool, head_bytes: u64) -> bool {
    if finished || file_len == 0 {
        return true;
    }
    let target = READY_HEAD_MAX_BYTES.min(file_len / 20).max(1).min(file_len);
    head_bytes >= target
}

// --- Background sequential pre-reader ----------------------------------------

async fn run_sequential_prereader(
    runtime: Arc<TorrentRuntime>,
    handle: Arc<ManagedTorrent>,
    cancel: Arc<ShutdownSignal>,
) {
    tokio::select! {
        res = handle.wait_until_initialized() => {
            if res.is_err() {
                return;
            }
        }
        _ = cancel.cancelled() => return,
        _ = runtime.shutdown.cancelled() => return,
    }

    let tid = handle.id();
    let media_order = handle
        .with_metadata(|meta| ordered_media_files(&meta.file_infos))
        .unwrap_or_default();
    if media_order.is_empty() {
        return;
    }

    let mut held_stream = None;

    loop {
        if cancel.is_cancelled() || runtime.shutdown.is_cancelled() {
            break;
        }
        if runtime.session.get(TorrentIdOrHash::Id(tid)).is_none() {
            break;
        }
        let stats = handle.stats();
        if stats.finished {
            break;
        }

        // Pause/yield immediately if paused, not live, or an active HTTP stream is reading.
        if handle.is_paused() || handle.live().is_none() || runtime.has_active_stream(tid) {
            held_stream = None;
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
                _ = cancel.cancelled() => break,
                _ = runtime.shutdown.cancelled() => break,
            }
            continue;
        }

        let next_target = pick_next_sequential_target(&runtime, &handle, &media_order);
        let Some((file_idx, seek_offset)) = next_target else {
            // All media files are complete.
            break;
        };

        // Switch stream if we moved to a new file.
        if held_stream.as_ref().is_some_and(|(idx, _, _)| *idx != file_idx) {
            held_stream = None;
        }

        if held_stream.is_none() {
            let permit = tokio::select! {
                res = runtime.prereader_slots.clone().acquire_owned() => match res {
                    Ok(p) => p,
                    Err(_) => break,
                },
                _ = cancel.cancelled() => break,
                _ = runtime.shutdown.cancelled() => break,
                _ = runtime.stream_started.notified() => continue,
            };
            if runtime.has_active_stream(tid) || handle.is_paused() {
                drop(permit);
                continue;
            }
            let stream_res = tokio::select! {
                res = handle.clone().stream(file_idx) => res,
                _ = cancel.cancelled() => break,
                _ = runtime.shutdown.cancelled() => break,
            };
            match stream_res {
                Ok(stream) => held_stream = Some((file_idx, stream, permit)),
                Err(_) => {
                    drop(permit);
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_millis(300)) => {}
                        _ = cancel.cancelled() => break,
                        _ = runtime.shutdown.cancelled() => break,
                    }
                    continue;
                }
            }
        }

        if let Some((_, stream, _)) = held_stream.as_mut() {
            let clamped = seek_offset.min(stream.len());
            if stream.position() != clamped {
                let _ = stream.seek(SeekFrom::Start(clamped)).await;
            }
        }

        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(300)) => {}
            _ = runtime.stream_started.notified() => {
                if runtime.has_active_stream(tid) {
                    held_stream = None;
                }
            }
            _ = cancel.cancelled() => break,
            _ = runtime.shutdown.cancelled() => break,
        }
    }

    drop(held_stream);
}

/// Orders media files so main videos come before small sample clips while
/// keeping multi-episode series packs in alphabetical order.
fn ordered_media_files(files: &[FileInfo]) -> Vec<usize> {
    let mut videos: Vec<(usize, u64, String)> = Vec::new();
    let mut audios: Vec<(usize, String)> = Vec::new();

    for (idx, fi) in files.iter().enumerate() {
        if fi.len == 0 || fi.attrs.padding {
            continue;
        }
        let name_lower = fi.relative_filename.to_string_lossy().to_ascii_lowercase();
        if has_ext(&fi.relative_filename, VIDEO_EXTS) {
            videos.push((idx, fi.len, name_lower));
        } else if has_ext(&fi.relative_filename, AUDIO_EXTS) {
            audios.push((idx, name_lower));
        }
    }

    let max_video = videos.iter().map(|(_, len, _)| *len).max().unwrap_or(0);
    let threshold = max_video / 10;

    let (mut primary_videos, mut secondary_videos): (Vec<_>, Vec<_>) = videos
        .into_iter()
        .partition(|(_, len, _)| *len >= threshold);
    primary_videos.sort_by(|a, b| a.2.cmp(&b.2));
    secondary_videos.sort_by(|a, b| a.2.cmp(&b.2));
    audios.sort_by(|a, b| a.1.cmp(&b.1));

    primary_videos
        .into_iter()
        .map(|(i, _, _)| i)
        .chain(secondary_videos.into_iter().map(|(i, _, _)| i))
        .chain(audios.into_iter().map(|(i, _)| i))
        .collect()
}

/// Returns `(file_idx, byte_offset_within_file)` for the next piece to prioritize.
/// Downloads the first piece first, then the tail piece for MP4/MKV metadata,
/// then advances strictly sequentially from the earliest missing piece.
fn pick_next_sequential_target(
    runtime: &TorrentRuntime,
    handle: &ManagedTorrent,
    media_order: &[usize],
) -> Option<(usize, u64)> {
    let (have_bits, total_pieces) = runtime
        .api
        .api_dump_haves(TorrentIdOrHash::Id(handle.id()))
        .ok()?;
    let has = |p: u32| have_bits.get(p as usize).is_some_and(|b| *b);

    handle
        .with_metadata(|meta| {
            let piece_len = meta.lengths().default_piece_length() as u64;
            if piece_len == 0 {
                return None;
            }
            for &file_idx in media_order {
                let Some(fi) = meta.file_infos.get(file_idx) else {
                    continue;
                };
                if fi.len == 0 {
                    continue;
                }
                let start_p = fi.piece_range.start.min(total_pieces);
                let end_p = fi.piece_range.end.min(total_pieces);
                if start_p >= end_p {
                    continue;
                }

                // 1. Always grab the very first piece first.
                if !has(start_p) {
                    return Some((file_idx, 0));
                }

                // 2. For containers with index/moov atoms at EOF, grab the last piece next.
                let last_p = end_p - 1;
                if last_p > start_p
                    && has_ext(&fi.relative_filename, TAIL_INDEX_EXTS)
                    && !has(last_p)
                {
                    let p_abs = (last_p as u64).saturating_mul(piece_len);
                    let rel = p_abs.saturating_sub(fi.offset_in_torrent).min(fi.len);
                    return Some((file_idx, rel));
                }

                // 3. Otherwise advance sequentially to the first missing piece.
                for p in start_p..end_p {
                    if !has(p) {
                        let p_abs = (p as u64).saturating_mul(piece_len);
                        let rel = p_abs.saturating_sub(fi.offset_in_torrent).min(fi.len);
                        return Some((file_idx, rel));
                    }
                }
            }
            None
        })
        .ok()
        .flatten()
}

// --- Loopback HTTP Range streaming server ------------------------------------

async fn run_http_server(listener: TcpListener, runtime: Arc<TorrentRuntime>) {
    let expected_host = format!("127.0.0.1:{}", runtime.port);
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                match accepted {
                    Ok((socket, _)) => {
                        let rt = Arc::clone(&runtime);
                        let host = expected_host.clone();
                        tokio::spawn(async move {
                            handle_http_connection(socket, rt, &host).await;
                        });
                    }
                    Err(_) => {
                        if runtime.shutdown.is_cancelled() {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                }
            }
            _ = runtime.shutdown.cancelled() => break,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RangeResult {
    /// Inclusive byte range `(start, end)`.
    Satisfiable(u64, u64),
    /// Malformed or outside `0..total_len`.
    Unsatisfiable,
}

/// Parses an HTTP `Range` header value against `total_len`.
/// Supports `bytes=start-`, `bytes=start-end`, and suffix `bytes=-suffix`.
pub(crate) fn parse_http_range(value: &str, total_len: u64) -> RangeResult {
    if total_len == 0 {
        return RangeResult::Unsatisfiable;
    }
    let trimmed = value.trim();
    let Some(spec) = trimmed
        .strip_prefix("bytes=")
        .or_else(|| {
            trimmed
                .get(..6)
                .filter(|p| p.eq_ignore_ascii_case("bytes="))
                .map(|_| &trimmed[6..])
        })
    else {
        return RangeResult::Unsatisfiable;
    };
    // Only the first range of a list; media players send a single range.
    let Some(first) = spec.split(',').next() else {
        return RangeResult::Unsatisfiable;
    };
    let Some((start_s, end_s)) = first.split_once('-') else {
        return RangeResult::Unsatisfiable;
    };
    let start_s = start_s.trim();
    let end_s = end_s.trim();

    if start_s.is_empty() {
        let Ok(suffix) = end_s.parse::<u64>() else {
            return RangeResult::Unsatisfiable;
        };
        if suffix == 0 {
            return RangeResult::Unsatisfiable;
        }
        return RangeResult::Satisfiable(total_len.saturating_sub(suffix), total_len - 1);
    }

    let Ok(start) = start_s.parse::<u64>() else {
        return RangeResult::Unsatisfiable;
    };
    if start >= total_len {
        return RangeResult::Unsatisfiable;
    }
    if end_s.is_empty() {
        return RangeResult::Satisfiable(start, total_len - 1);
    }
    let Ok(end) = end_s.parse::<u64>() else {
        return RangeResult::Unsatisfiable;
    };
    if end < start {
        return RangeResult::Unsatisfiable;
    }
    RangeResult::Satisfiable(start, end.min(total_len - 1))
}

struct HttpRequest {
    method: String,
    path: String,
    host: Option<String>,
    range: Option<String>,
}

async fn read_http_request<R: AsyncBufReadExt + Unpin>(reader: &mut R) -> Option<HttpRequest> {
    let mut request_line = String::new();
    let n = tokio::time::timeout(HTTP_READ_TIMEOUT, reader.read_line(&mut request_line))
        .await
        .ok()?
        .ok()?;
    if n == 0 || request_line.len() > 8192 {
        return None;
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();

    let mut host = None;
    let mut range = None;
    for _ in 0..64 {
        let mut line = String::new();
        let read = tokio::time::timeout(HTTP_READ_TIMEOUT, reader.read_line(&mut line))
            .await
            .ok()?
            .ok()?;
        if read == 0 || line.len() > 8192 {
            return None;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            return Some(HttpRequest {
                method,
                path,
                host,
                range,
            });
        }
        if let Some((name, val)) = trimmed.split_once(':') {
            let name = name.trim();
            if name.eq_ignore_ascii_case("host") {
                host = Some(val.trim().to_string());
            } else if name.eq_ignore_ascii_case("range") {
                range = Some(val.trim().to_string());
            }
        }
    }
    None
}

async fn write_simple_response<W: AsyncWriteExt + Unpin>(out: &mut W, status: &str, extra: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\n{extra}Content-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let _ = out.write_all(resp.as_bytes()).await;
    let _ = out.flush().await;
}

async fn handle_http_connection(
    socket: TcpStream,
    runtime: Arc<TorrentRuntime>,
    expected_host: &str,
) {
    let _ = socket.set_nodelay(true);
    let (read_half, mut write_half) = socket.into_split();
    let mut reader = BufReader::new(read_half);

    let Some(req) = read_http_request(&mut reader).await else {
        return;
    };
    if req.host.as_deref() != Some(expected_host) {
        write_simple_response(&mut write_half, "403 Forbidden", "").await;
        return;
    }
    let is_head = if req.method.eq_ignore_ascii_case("GET") {
        false
    } else if req.method.eq_ignore_ascii_case("HEAD") {
        true
    } else {
        write_simple_response(&mut write_half, "405 Method Not Allowed", "Allow: GET, HEAD\r\n")
            .await;
        return;
    };

    let Some((torrent_id, file_idx)) = parse_torrent_path(&req.path) else {
        write_simple_response(&mut write_half, "404 Not Found", "").await;
        return;
    };
    let Some(handle) = runtime.session.get(TorrentIdOrHash::Id(torrent_id)) else {
        write_simple_response(&mut write_half, "404 Not Found", "").await;
        return;
    };

    // Wait briefly if torrent is still checking/initializing metadata.
    if handle.with_metadata(|_| ()).is_err() {
        let _ = tokio::time::timeout(Duration::from_secs(10), handle.wait_until_initialized()).await;
    }
    let file_meta = handle
        .with_metadata(|meta| {
            let fi = meta.file_infos.get(file_idx).filter(|_| unsafe_file(&meta.file_infos).is_none())?;
            Some((fi.len, content_type_for_path(&fi.relative_filename)))
        })
        .ok()
        .flatten();
    let Some((file_len, content_type)) = file_meta else {
        write_simple_response(&mut write_half, "404 Not Found", "").await;
        return;
    };

    let _active_guard = if !is_head {
        Some(runtime.mark_active_stream(torrent_id))
    } else {
        None
    };

    let rt_for_wait = Arc::clone(&runtime);
    let shutdown = Arc::clone(&runtime.shutdown);
    serve_range_stream(
        reader.into_inner(),
        write_half,
        is_head,
        req.range.as_deref(),
        file_len,
        content_type,
        WAITING_THRESHOLD,
        &shutdown,
        || async {
            handle
                .clone()
                .stream(file_idx)
                .await
                .map_err(|e| std::io::Error::other(e.to_string()))
        },
        move || rt_for_wait.mark_waiting(torrent_id, file_idx),
    )
    .await;
}

/// Core HTTP Range streaming logic, factored so unit tests can exercise the
/// exact server code path with deterministic in-memory or slow async streams.
#[allow(clippy::too_many_arguments)]
async fn serve_range_stream<R, W, S, OpenFut, OpenFn, WaitFn, WaitGuard>(
    mut peer_read: R,
    mut out: W,
    is_head: bool,
    range_header: Option<&str>,
    file_len: u64,
    content_type: &str,
    wait_threshold: Duration,
    shutdown: &ShutdownSignal,
    open_stream: OpenFn,
    on_waiting: WaitFn,
) where
    R: AsyncRead + Unpin,
    W: AsyncWriteExt + Unpin,
    S: AsyncRead + AsyncSeek + Unpin,
    OpenFut: std::future::Future<Output = std::io::Result<S>>,
    OpenFn: FnOnce() -> OpenFut,
    WaitFn: Fn() -> WaitGuard,
{
    let (status, start, content_len, content_range_hdr) = match range_header {
        Some(hdr) => match parse_http_range(hdr, file_len) {
            RangeResult::Satisfiable(start, end) => (
                "206 Partial Content",
                start,
                end - start + 1,
                format!("Content-Range: bytes {start}-{end}/{file_len}\r\n"),
            ),
            RangeResult::Unsatisfiable => {
                write_simple_response(
                    &mut out,
                    "416 Range Not Satisfiable",
                    &format!("Content-Range: bytes */{file_len}\r\n"),
                )
                .await;
                return;
            }
        },
        None => ("200 OK", 0, file_len, String::new()),
    };

    if is_head || content_len == 0 {
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {content_len}\r\nAccept-Ranges: bytes\r\n{content_range_hdr}Connection: close\r\n\r\n"
        );
        let _ = out.write_all(head.as_bytes()).await;
        let _ = out.flush().await;
        return;
    }

    let mut stream = match open_stream().await {
        Ok(s) => s,
        Err(_) => {
            write_simple_response(&mut out, "503 Service Unavailable", "").await;
            return;
        }
    };
    if start > 0 && stream.seek(SeekFrom::Start(start)).await.is_err() {
        write_simple_response(&mut out, "500 Internal Server Error", "").await;
        return;
    }

    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {content_len}\r\nAccept-Ranges: bytes\r\n{content_range_hdr}Connection: close\r\n\r\n"
    );
    if out.write_all(head.as_bytes()).await.is_err() || out.flush().await.is_err() {
        return;
    }

    let mut buf = vec![0u8; STREAM_CHUNK_SIZE];
    let mut peer_buf = [0u8; 16];
    let mut remaining = content_len;

    while remaining > 0 {
        let to_read = (remaining as usize).min(buf.len());
        let read_fut = stream.read(&mut buf[..to_read]);
        tokio::pin!(read_fut);
        let delay = tokio::time::sleep(wait_threshold);
        tokio::pin!(delay);
        let mut waiting_guard: Option<WaitGuard> = None;

        let read_outcome = loop {
            tokio::select! {
                res = &mut read_fut => break Some(res),
                _ = &mut delay, if waiting_guard.is_none() => {
                    waiting_guard = Some(on_waiting());
                }
                peer = peer_read.read(&mut peer_buf) => {
                    match peer {
                        Ok(0) | Err(_) => break None,
                        Ok(_) => {}
                    }
                }
                _ = shutdown.cancelled() => break None,
            }
        };
        drop(waiting_guard);

        let n = match read_outcome {
            Some(Ok(0)) | Some(Err(_)) | None => break,
            Some(Ok(n)) => n,
        };
        if out.write_all(&buf[..n]).await.is_err() {
            break;
        }
        remaining -= n as u64;
    }
    let _ = out.flush().await;
}

// --- Helpers & snapshot building ---------------------------------------------

fn sanitize_folder_name(name: &str, hash: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').trim();
    let truncated: String = trimmed.chars().take(80).collect();
    let truncated = truncated.trim().trim_matches('.').trim();
    if truncated.is_empty() || truncated == "." || truncated == ".." {
        let short: String = hash.chars().take(12).collect();
        if short.is_empty() { "torrent".into() } else { format!("torrent-{short}") }
    } else {
        truncated.to_string()
    }
}

/// Returns true if `dir` already contains an entry whose top-level name isn't
/// part of `expected` (meaning it holds unrelated user files).
fn has_unrelated_entries(dir: &Path, expected: &HashSet<PathBuf>) -> bool {
    let expected_roots: HashSet<String> = expected
        .iter()
        .filter_map(|p| p.components().next())
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    let Ok(read) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if !expected_roots.is_empty() && !expected_roots.contains(&name) {
            return true;
        }
    }
    false
}

/// Chooses an isolated per-torrent subfolder under `base` so downloads never
/// overwrite or delete unrelated user files in the chosen download folder.
fn safe_torrent_dir(
    base: &Path,
    name: &str,
    hash: &str,
    expected: &HashSet<PathBuf>,
) -> Result<PathBuf, String> {
    let sub = sanitize_folder_name(name, hash);
    let candidate = base.join(&sub);
    if !candidate.exists() {
        return Ok(candidate);
    }
    if candidate.is_dir() && !has_unrelated_entries(&candidate, expected) {
        return Ok(candidate);
    }
    let short: String = hash.chars().take(8).collect();
    let fallback = base.join(format!("{sub}-{short}"));
    if fallback.exists() && !fallback.is_dir() {
        return Err(format!("download path collides with an existing file: {}", fallback.display()));
    }
    Ok(fallback)
}

fn refused(file: &str) -> String {
    eprintln!("revlc: refused a torrent with an unsafe file name: {file}");
    "This torrent has a file name that isn't safe to use, so nothing was downloaded.".into()
}

/// Names are checked when a torrent is added. This is for whatever way
/// around that there might be, before its files are touched again.
fn check_files(handle: &ManagedTorrent) -> Result<(), String> {
    match handle.with_metadata(|meta| unsafe_file(&meta.file_infos)) {
        Ok(Some(file)) => Err(refused(&file)),
        _ => Ok(()),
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

fn has_ext(path: &Path, exts: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| exts.iter().any(|candidate| e.eq_ignore_ascii_case(candidate)))
}

pub(crate) fn content_type_for_path(path: &Path) -> &'static str {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return "application/octet-stream";
    };
    match ext.to_ascii_lowercase().as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mkv" | "mk3d" => "video/x-matroska",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        "mov" => "video/quicktime",
        "ts" | "m2ts" | "mts" => "video/mp2t",
        "mpg" | "mpeg" => "video/mpeg",
        "flv" => "video/x-flv",
        "wmv" => "video/x-ms-wmv",
        "ogv" => "video/ogg",
        "3gp" => "video/3gpp",
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "m4a" | "m4b" => "audio/mp4",
        "aac" => "audio/aac",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "wav" => "audio/wav",
        _ => "application/octet-stream",
    }
}

pub(crate) fn percent_encode_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for byte in name.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_' | b'.' | b'~') {
            out.push(*byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    if out.is_empty() {
        "file".to_string()
    } else {
        out
    }
}

fn build_stream_url(port: u16, torrent_id: usize, file_idx: usize, rel_path: &Path) -> String {
    let basename = rel_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let encoded = percent_encode_filename(basename);
    format!("http://127.0.0.1:{port}/torrent/{torrent_id}/{file_idx}/{encoded}")
}

fn snapshot(rt: &TorrentRuntime, handle: &ManagedTorrent) -> TorrentInfo {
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
    let torrent_id = handle.id();
    let folder = handle.output_folder().to_path_buf();
    let haves = rt
        .api
        .api_dump_haves(TorrentIdOrHash::Id(torrent_id))
        .ok();

    let files = handle
        .with_metadata(|meta| {
            let piece_len = meta.lengths().default_piece_length() as u64;
            meta.file_infos
                .iter()
                .enumerate()
                .map(|(idx, fi)| {
                    let downloaded = stats.file_progress.get(idx).copied().unwrap_or(0);
                    let path = folder.join(&fi.relative_filename);
                    let finished = fi.len == 0 || downloaded >= fi.len;
                    let head_bytes = match &haves {
                        Some((bits, total_pieces)) => contiguous_head_bytes(
                            fi.offset_in_torrent,
                            fi.len,
                            piece_len,
                            *total_pieces,
                            fi.piece_range.clone(),
                            |p| bits.get(p).is_some_and(|b| *b),
                        ),
                        None => 0,
                    };
                    let ready_to_play = is_ready_to_play(fi.len, finished, head_bytes);
                    TorrentFileInfo {
                        index: idx,
                        name: fi.relative_filename.to_string_lossy().into_owned(),
                        path: path.to_string_lossy().into_owned(),
                        size: fi.len,
                        downloaded,
                        finished,
                        stream_url: Some(build_stream_url(
                            rt.port,
                            torrent_id,
                            idx,
                            &fi.relative_filename,
                        )),
                        ready_to_play,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    TorrentInfo {
        id: torrent_id,
        info_hash: handle.info_hash().as_string(),
        name: handle.name().unwrap_or_default(),
        folder: folder.to_string_lossy().into_owned(),
        state,
        finished: stats.finished,
        sequential: rt.is_sequential(torrent_id),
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

#[cfg(test)]
mod tests {
    use super::super::torrent_files::is_safe_name;
    use super::*;
    use std::io::Cursor;
    use std::pin::Pin;
    use std::sync::atomic::AtomicUsize;
    use std::task::{Context, Poll};

    #[test]
    fn torrent_url_parsing_and_detection() {
        assert!(is_torrent_url("http://127.0.0.1:41234/torrent/0/1/Movie%202026.mkv"));
        assert!(is_torrent_url("http://127.0.0.1:8080/torrent/42/0/clip.mp4?x=1"));
        assert_eq!(
            parse_torrent_url("http://127.0.0.1:41234/torrent/7/3/Episode%201.mkv"),
            Some((41234, 7, 3))
        );
        assert!(!is_torrent_url("https://example.org/movie.mkv"));
        assert!(!is_torrent_url("http://127.0.0.1:41234/other/0/1/movie.mkv"));
        assert!(!is_torrent_url("http://127.0.0.1:41234/torrent/abc/1/movie.mkv"));
        assert!(!is_torrent_url("http://127.0.0.1:41234/torrent/0/"));
    }

    #[test]
    fn parse_http_range_variants() {
        assert_eq!(parse_http_range("bytes=0-99", 1000), RangeResult::Satisfiable(0, 99));
        assert_eq!(parse_http_range("bytes=500-", 1000), RangeResult::Satisfiable(500, 999));
        assert_eq!(parse_http_range("bytes=900-5000", 1000), RangeResult::Satisfiable(900, 999));
        assert_eq!(parse_http_range("bytes=-100", 1000), RangeResult::Satisfiable(900, 999));
        assert_eq!(parse_http_range("bytes=-5000", 1000), RangeResult::Satisfiable(0, 999));
        assert_eq!(parse_http_range("BYTES=10-20, 30-40", 1000), RangeResult::Satisfiable(10, 20));

        assert_eq!(parse_http_range("bytes=1000-", 1000), RangeResult::Unsatisfiable);
        assert_eq!(parse_http_range("bytes=200-100", 1000), RangeResult::Unsatisfiable);
        assert_eq!(parse_http_range("bytes=-0", 1000), RangeResult::Unsatisfiable);
        assert_eq!(parse_http_range("bytes=0-0", 0), RangeResult::Unsatisfiable);
        assert_eq!(parse_http_range("items=0-10", 1000), RangeResult::Unsatisfiable);
    }

    #[test]
    fn merge_piece_ranges_maps_and_merges_correctly() {
        // 10 pieces of 100 bytes each; file spans bytes 0..1000; duration 10_000 ms.
        let have = [true, true, false, false, true, false, false, false, false, true];
        let parts = merge_piece_ranges_to_ms(0, 1000, 100, 10, 0..10, |p| have[p], 10_000);
        assert_eq!(parts, vec![(0, 2000), (4000, 5000), (9000, 10_000)]);

        // Multi-file boundary: file starts mid-piece at byte 150, length 300 (bytes 150..450),
        // overlapping pieces 1 (100..200), 2 (200..300), 3 (300..400), 4 (400..500).
        let have2 = [false, true, true, false, true];
        let parts2 = merge_piece_ranges_to_ms(150, 300, 100, 5, 1..5, |p| have2[p], 6000);
        // Pieces 1+2 cover file bytes 0..150 (0..3000ms); piece 4 covers file bytes 250..300 (5000..6000ms).
        assert_eq!(parts2, vec![(0, 3000), (5000, 6000)]);

        // Zero duration or empty file returns empty ranges.
        assert!(merge_piece_ranges_to_ms(0, 1000, 100, 10, 0..10, |_| true, 0).is_empty());
        assert!(merge_piece_ranges_to_ms(0, 0, 100, 10, 0..0, |_| true, 10_000).is_empty());
    }

    #[test]
    fn ready_to_play_requires_contiguous_head_buffer() {
        let piece_len = 1024 * 1024; // 1 MiB pieces
        let file_len = 200 * 1024 * 1024; // 200 MiB -> threshold is min(4 MiB, 10 MiB) = 4 MiB
        // Only pieces 0, 1, 2 (3 MiB) -> not ready yet.
        let head3 = contiguous_head_bytes(0, file_len, piece_len, 200, 0..200, |p| p < 3);
        assert_eq!(head3, 3 * piece_len);
        assert!(!is_ready_to_play(file_len, false, head3));

        // Pieces 0..4 (4 MiB contiguous) -> ready!
        let head4 = contiguous_head_bytes(0, file_len, piece_len, 200, 0..200, |p| p < 4);
        assert_eq!(head4, 4 * piece_len);
        assert!(is_ready_to_play(file_len, false, head4));

        // Gap at piece 1 even though later pieces exist -> only 1 MiB contiguous -> not ready.
        let head_gap = contiguous_head_bytes(0, file_len, piece_len, 200, 0..200, |p| p == 0 || p >= 2);
        assert_eq!(head_gap, piece_len);
        assert!(!is_ready_to_play(file_len, false, head_gap));

        // Finished file is always ready.
        assert!(is_ready_to_play(file_len, true, 0));
    }

    #[test]
    fn percent_encode_preserves_extensions_and_encodes_spaces() {
        assert_eq!(
            percent_encode_filename("My Movie [1080p].mkv"),
            "My%20Movie%20%5B1080p%5D.mkv"
        );
        assert_eq!(percent_encode_filename("plain-file_1.mp4"), "plain-file_1.mp4");
    }

    /// Test async stream that delays its first read to verify waiting tracking.
    struct DelayedCursor {
        inner: Cursor<Vec<u8>>,
        delay: Option<Pin<Box<tokio::time::Sleep>>>,
    }

    impl DelayedCursor {
        fn new(data: Vec<u8>, delay: Duration) -> Self {
            Self {
                inner: Cursor::new(data),
                delay: if delay.is_zero() {
                    None
                } else {
                    Some(Box::pin(tokio::time::sleep(delay)))
                },
            }
        }
    }

    impl AsyncRead for DelayedCursor {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            if let Some(delay) = self.delay.as_mut() {
                match delay.as_mut().poll(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(()) => self.delay = None,
                }
            }
            let pos = self.inner.position() as usize;
            let slice = self.inner.get_ref();
            if pos >= slice.len() {
                return Poll::Ready(Ok(()));
            }
            let n = buf.remaining().min(slice.len() - pos);
            buf.put_slice(&slice[pos..pos + n]);
            self.inner.set_position((pos + n) as u64);
            Poll::Ready(Ok(()))
        }
    }

    impl AsyncSeek for DelayedCursor {
        fn start_seek(mut self: Pin<&mut Self>, pos: SeekFrom) -> std::io::Result<()> {
            std::io::Seek::seek(&mut self.inner, pos)?;
            Ok(())
        }

        fn poll_complete(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
        ) -> Poll<std::io::Result<u64>> {
            Poll::Ready(Ok(self.inner.position()))
        }
    }

    /// A folder for one test, gone after it.
    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("revlc-torrent-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(dir.join("downloads")).unwrap();
            Self(dir)
        }

        fn downloads(&self) -> String {
            self.0.join("downloads").to_string_lossy().into_owned()
        }

        /// A .torrent file for `files`, each with its path's parts and its size.
        fn torrent(&self, name: &str, files: &[(&[&[u8]], usize)]) -> String {
            let text = |out: &mut Vec<u8>, bytes: &[u8]| {
                out.extend(format!("{}:", bytes.len()).bytes());
                out.extend(bytes);
            };
            let mut out = b"d4:infod5:filesl".to_vec();
            for (path, size) in files {
                out.extend(format!("d6:lengthi{size}e4:pathl").bytes());
                path.iter().for_each(|part| text(&mut out, part));
                out.extend(b"ee");
            }
            out.extend(b"e4:name");
            text(&mut out, name.as_bytes());
            let pieces = files.iter().map(|(_, size)| size).sum::<usize>().div_ceil(16384);
            out.extend(b"12:piece lengthi16384e6:pieces");
            text(&mut out, &vec![7; pieces * 20]);
            out.extend(b"ee");
            let file = self.0.join(format!("{}.torrent", uuid::Uuid::new_v4()));
            std::fs::write(&file, out).unwrap();
            file.to_string_lossy().into_owned()
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_file_name_leads_nowhere_else_on_any_system() {
        for name in ["", ".", "..", "...", "a/b", "a\\b", "/etc", "C:x", "C:", "a.mkv:stream", "a\0b", "a\nb", "a.", "a ", "CON", "con.mkv", "Aux.tar.gz", "nul .txt", "COM1", "lpt9.txt", "com¹", "CONIN$"] {
            assert!(!is_safe_name(name), "{name:?}");
        }
        for name in ["Movie (2026) [1080p].mkv", ".pad", "..a", "a..b", " a", "console.txt", "com10", "comma", "é.mkv", "映画.mkv"] {
            assert!(is_safe_name(name), "{name:?}");
        }
    }

    #[test]
    fn a_torrent_cannot_reach_out_of_its_folder() {
        let dir = Dir::new();
        std::fs::write(dir.0.join("downloads/notes.txt"), "mine").unwrap();
        std::fs::write(dir.0.join("notes.txt"), "mine").unwrap();
        let manager = TorrentManager::new(dir.0.join("data"));
        let up: &[u8] = b"\xef\xbb\xbf..";
        let add = |source: String| tauri::async_runtime::block_on(manager.add(source, dir.downloads(), false, None));
        for path in [&[up, b"notes.txt"][..], &[up, up, b"notes.txt"], &[b"a", up, up, b"notes.txt"], &[b"C:notes.txt"], &[b"aux.txt"], &[b"dir.", b"notes.txt"]] {
            let error = add(dir.torrent("Show", &[(&[b"fine.mkv"], 20_000), (path, 5)])).err().unwrap();
            assert!(error.contains("isn't safe"), "{error}");
        }
        assert!(manager.list().is_empty());
        assert_eq!(std::fs::read_dir(dir.0.join("downloads")).unwrap().count(), 1);

        // The engine itself refuses too, when a torrent gets there some other way.
        let source = dir.torrent("Show", &[(&[up, b"notes.txt"], 5)]);
        tauri::async_runtime::block_on(async {
            let rt = manager.runtime().await.unwrap();
            let opts = AddTorrentOptions { output_folder: Some(dir.downloads()), overwrite: true, ..Default::default() };
            let added = rt.session.add_torrent(AddTorrent::from_bytes(std::fs::read(source).unwrap()), Some(opts)).await;
            assert!(added.is_err());
        });
        for file in ["downloads/notes.txt", "notes.txt"] {
            assert_eq!(std::fs::read_to_string(dir.0.join(file)).unwrap(), "mine");
        }
        manager.shutdown();
    }

    struct CountGuard(Arc<AtomicUsize>);
    impl Drop for CountGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn http_range_server_handles_head_ranges_errors_and_waiting() {
        tauri::async_runtime::block_on(async {
            let payload: Vec<u8> = (0..256u32).map(|i| (i % 251) as u8).collect();
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let host = format!("127.0.0.1:{port}");
            let shutdown = Arc::new(ShutdownSignal::new());
            let waiting_now = Arc::new(AtomicUsize::new(0));
            let waiting_peak = Arc::new(AtomicUsize::new(0));

            let srv_payload = payload.clone();
            let srv_host = host.clone();
            let srv_shutdown = Arc::clone(&shutdown);
            let srv_wait_now = Arc::clone(&waiting_now);
            let srv_wait_peak = Arc::clone(&waiting_peak);

            let server_task = tokio::spawn(async move {
                loop {
                    tokio::select! {
                        Ok((socket, _)) = listener.accept() => {
                            let data = srv_payload.clone();
                            let expected = srv_host.clone();
                            let sd = Arc::clone(&srv_shutdown);
                            let w_now = Arc::clone(&srv_wait_now);
                            let w_peak = Arc::clone(&srv_wait_peak);
                            tokio::spawn(async move {
                                let (rh, mut wh) = socket.into_split();
                                let mut br = BufReader::new(rh);
                                let Some(req) = read_http_request(&mut br).await else { return };
                                if req.host.as_deref() != Some(expected.as_str()) {
                                    write_simple_response(&mut wh, "403 Forbidden", "").await;
                                    return;
                                }
                                let is_head = match req.method.as_str() {
                                    "GET" => false,
                                    "HEAD" => true,
                                    _ => {
                                        write_simple_response(&mut wh, "405 Method Not Allowed", "Allow: GET, HEAD\r\n").await;
                                        return;
                                    }
                                };
                                let delay = if req.path.contains("slow") {
                                    Duration::from_millis(200)
                                } else {
                                    Duration::ZERO
                                };
                                serve_range_stream(
                                    br.into_inner(),
                                    wh,
                                    is_head,
                                    req.range.as_deref(),
                                    data.len() as u64,
                                    "video/mp4",
                                    Duration::from_millis(60),
                                    &sd,
                                    move || async move { Ok(DelayedCursor::new(data, delay)) },
                                    move || {
                                        let prev = w_now.fetch_add(1, Ordering::SeqCst);
                                        w_peak.fetch_max(prev + 1, Ordering::SeqCst);
                                        CountGuard(Arc::clone(&w_now))
                                    },
                                )
                                .await;
                            });
                        }
                        _ = srv_shutdown.cancelled() => break,
                    }
                }
            });

            let send_raw = |raw: String| {
                let addr = host.clone();
                async move {
                    let mut conn = TcpStream::connect(&addr).await.unwrap();
                    conn.write_all(raw.as_bytes()).await.unwrap();
                    let mut resp = Vec::new();
                    conn.read_to_end(&mut resp).await.unwrap();
                    resp
                }
            };

            // 1. HEAD returns headers and no body.
            let resp = send_raw(format!("HEAD /torrent/0/0/movie.mp4 HTTP/1.1\r\nHost: {host}\r\n\r\n")).await;
            let text = String::from_utf8_lossy(&resp);
            assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "{text}");
            assert!(text.contains("Content-Type: video/mp4\r\n"), "{text}");
            assert!(text.contains("Content-Length: 256\r\n"), "{text}");
            assert!(text.contains("Accept-Ranges: bytes\r\n"), "{text}");
            assert!(text.ends_with("\r\n\r\n"), "{text}");

            // 2. Partial Range GET returns exact slice with 206 + Content-Range.
            let resp = send_raw(format!(
                "GET /torrent/0/0/movie.mp4 HTTP/1.1\r\nHost: {host}\r\nRange: bytes=10-29\r\n\r\n"
            ))
            .await;
            let split = resp.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            let hdrs = String::from_utf8_lossy(&resp[..split]);
            let body = &resp[split + 4..];
            assert!(hdrs.starts_with("HTTP/1.1 206 Partial Content\r\n"), "{hdrs}");
            assert!(hdrs.contains("Content-Range: bytes 10-29/256\r\n"), "{hdrs}");
            assert!(hdrs.contains("Content-Length: 20\r\n"), "{hdrs}");
            assert_eq!(body, &payload[10..30]);

            // 3. Suffix range bytes=-16 returns last 16 bytes.
            let resp = send_raw(format!(
                "GET /torrent/0/0/movie.mp4 HTTP/1.1\r\nHost: {host}\r\nRange: bytes=-16\r\n\r\n"
            ))
            .await;
            let split = resp.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            assert_eq!(&resp[split + 4..], &payload[240..256]);

            // 4. Out-of-bounds range returns 416.
            let resp = send_raw(format!(
                "GET /torrent/0/0/movie.mp4 HTTP/1.1\r\nHost: {host}\r\nRange: bytes=999-1000\r\n\r\n"
            ))
            .await;
            assert!(String::from_utf8_lossy(&resp).starts_with("HTTP/1.1 416 Range Not Satisfiable\r\n"));

            // 5. Wrong Host header returns 403.
            let resp = send_raw("GET /torrent/0/0/movie.mp4 HTTP/1.1\r\nHost: evil.example\r\n\r\n".to_string()).await;
            assert!(String::from_utf8_lossy(&resp).starts_with("HTTP/1.1 403 Forbidden\r\n"));

            // 6. Slow read triggers waiting guard and clears it on completion.
            let resp = send_raw(format!(
                "GET /torrent/0/0/slow.mp4 HTTP/1.1\r\nHost: {host}\r\nRange: bytes=0-31\r\n\r\n"
            ))
            .await;
            let split = resp.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            assert_eq!(&resp[split + 4..], &payload[0..32]);
            assert!(waiting_peak.load(Ordering::SeqCst) >= 1, "expected waiting flag during slow read");
            assert_eq!(waiting_now.load(Ordering::SeqCst), 0, "waiting guard should clear after read");

            shutdown.cancel();
            let _ = server_task.await;
        });
    }
}
