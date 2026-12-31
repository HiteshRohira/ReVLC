//! Lazy-initialized BitTorrent engine primitive for extensions (`revlc.torrent`),
//! with sequential piece prioritization and a loopback HTTP Range streaming
//! server that exposes downloaded ranges and buffering state to ReVLC's seek bar.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use librqbit::api::TorrentIdOrHash;
use librqbit::file_info::FileInfo;
use librqbit::storage::StorageFactoryExt;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, Api, ListOnlyResponse, DhtSessionConfig, ManagedTorrent,
    Session, SessionOptions, TorrentStatsState,
};
use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, Semaphore};

use super::torrent_files::{CheckedFiles, Folders, Unusable, link_inside, on_disk, readable};
use crate::web;

const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);
const ADD_TIMEOUT: Duration = Duration::from_secs(45);
/// The largest .torrent file that's read.
const MAX_TORRENT_FILE: usize = 32 << 20;
const HTTP_READ_TIMEOUT: Duration = Duration::from_secs(10);
const WAITING_THRESHOLD: Duration = Duration::from_millis(120);
/// How long a stream waits for a download that isn't going on: its add-on
/// may be starting, or be off only for a moment to be updated.
const GIVE_UP_AFTER: Duration = Duration::from_millis(if cfg!(test) { 600 } else { 5_000 });
/// How often it's said after that, until more comes or nobody waits.
const SAY_AGAIN_AFTER: Duration = Duration::from_secs(1);
/// How long a torrent stays that no add-on has, once nothing plays from it:
/// a jump in the film closes one stream before it opens the next.
const LET_GO_AFTER: Duration = Duration::from_millis(if cfg!(test) { 500 } else { 5_000 });
/// How often it's noted which files are all there.
const NOTE_EVERY: Duration = Duration::from_secs(5);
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

/// One file that was downloaded before.
#[derive(Clone, Debug, Serialize)]
pub struct KeptFile {
    pub name: String,
    pub path: String,
    pub size: u64,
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

/// Why something about a torrent didn't work: what to tell the user, and
/// what's worth writing down about it.
#[derive(Debug)]
pub struct Failed {
    pub say: String,
    pub detail: Option<String>,
}

impl Failed {
    fn new(say: &str, detail: impl std::fmt::Display) -> Self {
        Self { say: say.into(), detail: Some(detail.to_string()) }
    }
}

impl From<&str> for Failed {
    fn from(say: &str) -> Self {
        Self { say: say.into(), detail: None }
    }
}

/// `general`, or what's really wrong, where the system or ReVLC says that.
fn not_saved(general: &str, e: &anyhow::Error) -> Failed {
    use std::io::ErrorKind;
    let named = |e: &(dyn std::error::Error + 'static)| {
        if let Some(e) = e.downcast_ref::<Unusable>() {
            return Some(match e {
                Unusable::Unsafe(_) => "This torrent has a file name that isn't safe to use, so nothing was downloaded.",
                Unusable::TooLong(_) => "A file in this torrent would have a path that's too long for this computer. Choose a download folder with a shorter path, then try again.",
            });
        }
        Some(match e.downcast_ref::<std::io::Error>()?.kind() {
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => "There isn't enough space left on the disk. Make some, or choose a folder on another disk, then try again.",
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => "ReVLC isn't allowed to save in that folder. Allow it to, or choose another folder.",
            ErrorKind::InvalidFilename => "A file in this torrent has a name or path that's too long for this disk. Choose a folder with a shorter path, or one on another disk.",
            ErrorKind::NotFound => "The download folder isn't there any more. Choose another one, then try again.",
            _ => return None,
        })
    };
    Failed::new(e.chain().find_map(named).unwrap_or(general), format!("{e:#}"))
}

const GONE: &str = "That download isn't there any more.";
const NOT_ITS_FOLDER: &str = "This download's folder was moved, deleted or replaced, or there's a link in it. Remove the download from the list, then add it again.";
const OFF: &str = "The add-on was turned off.";
const NOT_STARTED: &str = "Downloads couldn't be started. Close ReVLC, open it again and try once more.";

/// One run of an add-on, from being turned on to being off again. What it
/// asks for is its own only for as long.
#[derive(Clone)]
pub struct Owner {
    extension: String,
    run: u64,
}

/// Whose the torrents are.
#[derive(Default)]
struct Owners {
    /// How often each add-on has been off.
    runs: HashMap<String, u64>,
    /// The add-ons each torrent is there for, by its info hash.
    of: HashMap<String, HashSet<String>>,
    /// How many are being added just now.
    adding: usize,
}

impl Owners {
    fn is_on(&self, owner: &Owner) -> bool {
        self.runs.get(&owner.extension).copied().unwrap_or(0) == owner.run
    }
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
    /// A part of each stream's address that only ReVLC knows, so web pages
    /// and other programs can't tell what's being watched, or read it.
    token: String,
    shutdown: Arc<ShutdownSignal>,
    waiting: Mutex<HashMap<(usize, usize), usize>>,
    active_streams: Mutex<HashMap<usize, usize>>,
    stream_started: Notify,
    sequential_enabled: Mutex<HashSet<usize>>,
    prereaders: Mutex<HashMap<usize, Arc<ShutdownSignal>>>,
    prereader_slots: Arc<Semaphore>,
    owners: Arc<Mutex<Owners>>,
    /// Held while a torrent is added, gone on with or taken out, and gets its
    /// folder, and while its files are deleted.
    changing: Arc<tokio::sync::Mutex<()>>,
    /// Where files are whose torrents aren't running, by what their streams
    /// go by: the torrent's info hash and the number of the file in it.
    files: Mutex<HashMap<(String, usize), PathBuf>>,
    on_dry: Arc<OnceLock<OnDry>>,
}

impl TorrentRuntime {
    fn torrent(&self, hash: &str) -> Option<Arc<ManagedTorrent>> {
        self.session.get(TorrentIdOrHash::parse(hash).ok()?)
    }

    /// Whether more of torrent `hash` may come: an add-on that's on has it
    /// downloaded, or is having one added that may be it.
    fn more_comes(&self, hash: &str) -> bool {
        let owners = self.owners.lock().unwrap_or_else(|e| e.into_inner());
        owners.adding > 0 || owners.of.contains_key(hash)
    }

    /// Waits until no more has come of torrent `hash` for as long as `patience`.
    async fn nothing_comes(&self, hash: &str, patience: Duration) {
        let mut last = Instant::now();
        while last.elapsed() < patience {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if self.more_comes(hash) {
                last = Instant::now();
            }
        }
    }

    /// Says that a stream of `file` waits for what doesn't come.
    fn dry(&self, file: &(String, usize)) {
        if let Some(say) = self.on_dry.get() {
            say(&file.0, file.1);
        }
    }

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

    /// Takes a torrent out of the session. Its files stay.
    async fn forget(&self, handle: &ManagedTorrent) {
        let hash = handle.info_hash().as_string();
        self.files.lock().unwrap_or_else(|e| e.into_inner()).extend(paths(handle).into_iter().enumerate().map(|(idx, path)| ((hash.clone(), idx), path)));
        self.cleanup_torrent(handle.id());
        if let Err(e) = self.session.delete(TorrentIdOrHash::Id(handle.id()), false).await {
            eprintln!("revlc: a torrent didn't stop: {e:#}");
        }
    }

    /// Lets go of a torrent no add-on has, once nothing has played from it for
    /// a while: its files are the user's to move and delete.
    async fn let_go(&self, torrent_id: usize) {
        tokio::select! {
            _ = tokio::time::sleep(LET_GO_AFTER) => {}
            _ = self.shutdown.cancelled() => return,
        }
        let _changing = self.changing.lock().await;
        if let Some(handle) = self.session.get(TorrentIdOrHash::Id(torrent_id)) {
            self.forget_unowned(&handle).await;
        }
    }

    /// Takes a torrent out that no add-on has and nothing plays from. Returns
    /// whether it did. `changing` is held.
    async fn forget_unowned(&self, handle: &ManagedTorrent) -> bool {
        let owned = self.owners.lock().unwrap_or_else(|e| e.into_inner()).of.contains_key(&handle.info_hash().as_string());
        let unused = !owned && !self.has_active_stream(handle.id());
        if unused {
            self.forget(handle).await;
        }
        unused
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
                let (runtime, torrent_id) = (self.runtime.clone(), self.torrent_id);
                tauri::async_runtime::spawn(async move { runtime.let_go(torrent_id).await });
            } else {
                *count -= 1;
            }
        }
    }
}

/// Those that are running: the app has one, each test its own.
static RUNNING: Mutex<Vec<Arc<TorrentRuntime>>> = Mutex::new(Vec::new());

fn running() -> std::sync::MutexGuard<'static, Vec<Arc<TorrentRuntime>>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Told of a stream that waits for what doesn't come, by its torrent's info
/// hash and the number of the file in it.
type OnDry = Box<dyn Fn(&str, usize) + Send + Sync>;

/// Lazy-initialized `librqbit::Session` + loopback HTTP Range server shared
/// across extensions.
pub struct TorrentManager {
    default_dir: PathBuf,
    active: Mutex<Option<Arc<TorrentRuntime>>>,
    init: tokio::sync::Mutex<()>,
    owners: Arc<Mutex<Owners>>,
    folders: Arc<Folders>,
    /// See [`TorrentRuntime::changing`].
    changing: Arc<tokio::sync::Mutex<()>>,
    closed: AtomicBool,
    on_dry: Arc<OnceLock<OnDry>>,
}

impl TorrentManager {
    pub fn new(default_dir: PathBuf) -> Self {
        Self {
            folders: Arc::new(Folders::new(default_dir.join("folders.json"))),
            changing: Arc::default(),
            default_dir,
            active: Mutex::new(None),
            init: tokio::sync::Mutex::new(()),
            owners: Arc::default(),
            closed: AtomicBool::new(false),
            on_dry: Arc::default(),
        }
    }

    /// Has `say` told, again and again, of a stream that waits for what
    /// doesn't come. What waits may have some left to play until then.
    pub fn on_dry(&self, say: impl Fn(&str, usize) + Send + Sync + 'static) {
        let _ = self.on_dry.set(Box::new(say));
    }

    fn current(&self) -> Option<Arc<TorrentRuntime>> {
        self.active.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    async fn runtime(&self) -> Result<Arc<TorrentRuntime>, Failed> {
        if self.closed.load(Ordering::Relaxed) {
            return Err("ReVLC is quitting.".into());
        }
        if let Some(rt) = self.current() {
            return Ok(rt);
        }
        let _guard = self.init.lock().await;
        if self.closed.load(Ordering::Relaxed) {
            return Err("ReVLC is quitting.".into());
        }
        if let Some(rt) = self.current() {
            return Ok(rt);
        }
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        std::fs::create_dir_all(&self.default_dir)
            .map_err(|e| Failed::new(NOT_STARTED, format!("could not create torrent folder: {e}")))?;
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
            .map_err(|e| Failed::new(NOT_STARTED, format!("could not start torrent session: {e}")))?;
        if self.closed.load(Ordering::Relaxed) {
            let _ = tokio::time::timeout(SHUTDOWN_TIMEOUT, session.stop()).await;
            return Err("ReVLC is quitting.".into());
        }

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| Failed::new(NOT_STARTED, format!("could not start torrent stream server: {e}")))?;
        let port = listener
            .local_addr()
            .map_err(|e| Failed::new(NOT_STARTED, format!("could not inspect torrent stream server address: {e}")))?
            .port();

        let api = Api::new(session.clone(), None);
        let shutdown = Arc::new(ShutdownSignal::new());
        let rt = Arc::new(TorrentRuntime {
            session,
            api,
            port,
            token: uuid::Uuid::new_v4().simple().to_string(),
            shutdown,
            waiting: Mutex::new(HashMap::new()),
            active_streams: Mutex::new(HashMap::new()),
            stream_started: Notify::new(),
            sequential_enabled: Mutex::new(HashSet::new()),
            prereaders: Mutex::new(HashMap::new()),
            prereader_slots: Arc::new(Semaphore::new(MAX_CONCURRENT_PREREADERS)),
            owners: self.owners.clone(),
            changing: self.changing.clone(),
            files: Mutex::default(),
            on_dry: self.on_dry.clone(),
        });

        let server_rt = Arc::clone(&rt);
        tokio::spawn(async move {
            run_http_server(listener, server_rt).await;
        });

        *self.active.lock().unwrap_or_else(|e| e.into_inner()) = Some(rt.clone());
        running().push(rt.clone());
        Ok(rt)
    }

    fn owners(&self) -> std::sync::MutexGuard<'_, Owners> {
        self.owners.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `extension` as it's running now.
    pub fn owner(&self, extension: &str) -> Owner {
        Owner { extension: extension.into(), run: self.owners().runs.get(extension).copied().unwrap_or(0) }
    }

    /// Whether it hasn't been turned off since.
    pub fn is_on(&self, owner: &Owner) -> bool {
        self.owners().is_on(owner)
    }

    /// Makes the torrent the owner's. Not if it was turned off since.
    fn claim(&self, hash: &str, owner: &Owner) -> bool {
        let mut owners = self.owners();
        let on = owners.is_on(owner);
        if on {
            owners.of.entry(hash.into()).or_default().insert(owner.extension.clone());
        }
        on
    }

    fn is_owned(&self, hash: &str) -> bool {
        self.owners().of.contains_key(hash)
    }

    /// Downloads `source` into a folder of its own in `folder`. If its owner
    /// is turned off meanwhile, nothing is downloaded.
    pub async fn add(&self, source: String, folder: String, sequential: bool, owner: Owner) -> Result<TorrentInfo, Failed> {
        let source = source.trim();
        if source.is_empty() {
            return Err("There's no magnet link or .torrent file to download.".into());
        }
        let folder = folder.trim();
        if folder.is_empty() {
            return Err("There's no folder to download to.".into());
        }
        let no_folder = |e: anyhow::Error| not_saved("Nothing can be saved in that folder. Check that it's still there and can be changed, or choose another one.", &e);
        std::fs::create_dir_all(folder).map_err(|e| no_folder(e.into()))?;
        let _adding = Adding::new(&self.owners);
        let rt = self.runtime().await?;

        // What's in it comes first: that decides on its folder.
        let list_only = AddTorrentOptions { list_only: true, ..Default::default() };
        let preview = async { rt.session.add_torrent(torrent_at(source).await?, Some(list_only)).await.map_err(|e| Failed::new("That isn't a torrent, or it's damaged.", format!("{e:#}"))) };
        let list = match tokio::time::timeout(ADD_TIMEOUT, preview).await {
            Err(_) => return Err("Nobody who has these files answered. Check that you're online, or try again later.".into()),
            Ok(Err(e)) => return Err(e),
            Ok(Ok(AddTorrentResponse::ListOnly(list))) => list,
            Ok(Ok(_)) => return Err(NOT_STARTED.into()),
        };
        let _changing = self.changing.lock().await;
        let hash = list.info_hash.as_string();
        let was_owned = self.is_owned(&hash);
        if !self.claim(&hash, &owner) {
            return Err(OFF.into());
        }
        let started = match rt.session.get(TorrentIdOrHash::Hash(list.info_hash)) {
            Some(there) => {
                // Left paused by an add-on that's off now.
                match self.check_folder(&there) {
                    _ if was_owned => Ok(there),
                    Ok(()) => {
                        let _ = rt.session.unpause(&there).await;
                        Ok(there)
                    }
                    Err(why) => Err(Failed::new(NOT_ITS_FOLDER, why)),
                }
            }
            None => {
                let name = list.info.name().map(|name| name.into_owned()).unwrap_or_default();
                match self.folders.take(Path::new(folder), &name, &hash, |folder| on_disk(&list.info, folder), &owner.extension) {
                    Ok(dir) => match link_inside(&dir, on_disk(&list.info, &dir).unwrap_or_default()) {
                        None => start(&rt, list, &dir).await.inspect(|handle| self.note(&rt, handle.clone())),
                        Some(link) => Err(Failed::new("There's a link in the folder this was downloaded to before, so nothing is saved there. Move or delete that folder, then try again.", format!("{} is a link", link.display()))),
                    },
                    Err(e) => Err(no_folder(e)),
                }
            }
        };
        let handle = match started {
            Ok(handle) => handle,
            Err(e) => {
                self.owners().of.remove(&hash);
                return Err(e);
            }
        };
        if !self.is_owned(&hash) {
            rt.forget(&handle).await;
            return Err(OFF.into());
        }
        self.folders.add_owner(handle.output_folder(), &hash, &owner.extension);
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
        let mut items: Vec<TorrentInfo> = handles.iter().filter(|h| self.is_owned(&h.info_hash().as_string())).map(|h| snapshot(&rt, h)).collect();
        items.sort_by_key(|t| t.id);
        items
    }

    /// Notes which files of a torrent are all there, until all are.
    fn note(&self, rt: &Arc<TorrentRuntime>, handle: Arc<ManagedTorrent>) {
        let (rt, folders) = (rt.clone(), self.folders.clone());
        tokio::spawn(async move {
            let mut before = None;
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(NOTE_EVERY) => {}
                    _ = rt.shutdown.cancelled() => return,
                }
                if rt.session.get(TorrentIdOrHash::Id(handle.id())).is_none() {
                    return;
                }
                let now = unfinished(&handle);
                if now.is_some() && now != before {
                    note(&folders, &handle);
                    before = now;
                }
                if before.as_ref().is_some_and(BTreeSet::is_empty) {
                    return;
                }
            }
        });
    }

    /// `extension` is off: what it alone was downloading stops, and its files
    /// stay. Turned on again, it starts them as it does after a launch.
    pub fn stopped(&self, extension: &str) {
        let mut left = Vec::new();
        {
            let mut owners = self.owners();
            *owners.runs.entry(extension.into()).or_default() += 1;
            owners.of.retain(|hash, of| {
                let last = of.remove(extension) && of.is_empty();
                if last {
                    left.push(hash.clone());
                }
                !last
            });
        }
        let Some(rt) = self.current() else { return };
        for handle in left.iter().filter_map(|hash| rt.torrent(hash)) {
            note(&self.folders, &handle);
            tauri::async_runtime::block_on(async {
                // Being watched: what's there of it can be watched to the end.
                if rt.has_active_stream(handle.id()) {
                    rt.stop_prereader(handle.id());
                    let _ = rt.session.pause(&handle).await;
                } else {
                    rt.forget(&handle).await;
                }
            });
        }
    }

    pub fn get(&self, id: &str) -> Option<TorrentInfo> {
        let rt = self.current()?;
        let key = parse_id(id).ok()?;
        // One that's left only for what plays is off, as the others are.
        let handle = rt.session.get(key).filter(|handle| self.is_owned(&handle.info_hash().as_string()))?;
        Some(snapshot(&rt, &handle))
    }

    fn managed(&self, id: &str) -> Result<(Arc<TorrentRuntime>, Arc<ManagedTorrent>), Failed> {
        let rt = self.current().ok_or(GONE)?;
        let handle = rt.session.get(parse_id(id).map_err(|e| Failed::new(GONE, e))?).ok_or(GONE)?;
        Ok((rt, handle))
    }

    pub async fn pause(&self, id: &str) -> Result<(), Failed> {
        let (rt, handle) = self.managed(id)?;
        rt.stop_prereader(handle.id());
        rt.session.pause(&handle).await.map_err(|e| Failed::new("The download couldn't be paused. Try again in a moment.", format!("{e:#}")))
    }

    /// It's the owner's too from now on.
    pub async fn resume(&self, id: &str, owner: Owner) -> Result<(), Failed> {
        let _changing = self.changing.lock().await;
        let (rt, handle) = self.managed(id)?;
        self.check_folder(&handle).map_err(|why| Failed::new(NOT_ITS_FOLDER, why))?;
        if !self.claim(&handle.info_hash().as_string(), &owner) {
            return Err(OFF.into());
        }
        self.folders.add_owner(handle.output_folder(), &handle.info_hash().as_string(), &owner.extension);
        rt.session.unpause(&handle).await.map_err(|e| Failed::new("The download couldn't go on. Check that its folder is still there and the disk isn't full, then try again.", format!("{e:#}")))?;
        if rt.is_sequential(handle.id()) {
            rt.start_prereader(handle);
        }
        Ok(())
    }

    pub async fn remove(&self, id: &str, delete_files: bool) -> Result<(), Failed> {
        let (rt, handle) = self.managed(id)?;
        let _changing = self.changing.lock().await;
        let (folder, hash) = (handle.output_folder(), handle.info_hash().as_string());
        let files = if delete_files { self.deletable(&hash, folder)? } else { Vec::new() };
        note(&self.folders, &handle);
        rt.cleanup_torrent(handle.id());
        rt.session.delete(TorrentIdOrHash::Id(handle.id()), false).await.map_err(|e| Failed::new("The download couldn't be removed. Try again in a moment.", format!("{e:#}")))?;
        self.owners().of.remove(&hash);
        self.delete(&hash, folder, &files)
    }

    /// The files that are still there of a torrent that was downloaded to
    /// `folder`, whether it's running or not. None if that isn't the folder
    /// ReVLC made for it.
    pub fn files(&self, hash: &str, folder: &str) -> Option<Vec<KeptFile>> {
        let folder = Path::new(folder);
        let there = |name: PathBuf| {
            let path = folder.join(&name);
            let about = std::fs::symlink_metadata(&path).ok().filter(|about| about.is_file())?;
            Some(KeptFile { name: name.to_string_lossy().into_owned(), path: path.to_string_lossy().into_owned(), size: about.len() })
        };
        Some(self.folders.files(folder, hash).ok()?.into_iter().filter_map(there).collect())
    }

    /// Deletes the files of a torrent that isn't running any more.
    pub async fn delete_files(&self, hash: &str, folder: &str) -> Result<(), Failed> {
        let _changing = self.changing.lock().await;
        if self.is_owned(hash) {
            return Err("This download is running, so its files weren't deleted. Remove it from the list first.".into());
        }
        if let Some(rt) = self.current()
            && let Some(left) = rt.torrent(hash)
            && !rt.forget_unowned(&left).await
        {
            return Err("One of its files is playing, so they weren't deleted. Close it, then try again.".into());
        }
        let folder = Path::new(folder);
        self.delete(hash, folder, &self.deletable(hash, folder)?)
    }

    /// The torrent's files in `folder`, if that's still its own.
    fn deletable(&self, hash: &str, folder: &Path) -> Result<Vec<PathBuf>, Failed> {
        // The user has deleted it already.
        if std::fs::symlink_metadata(folder).is_err() {
            return Ok(Vec::new());
        }
        self.folders.files(folder, hash).map_err(|why| Failed::new("This download's folder was replaced, or there's a link in it, so its files weren't deleted. Remove it from the list, then delete them yourself.", why))
    }

    fn delete(&self, hash: &str, folder: &Path, files: &[PathBuf]) -> Result<(), Failed> {
        if files.is_empty() {
            self.folders.forget_deleted(hash);
            return Ok(());
        }
        self.folders.delete(folder, files).map_err(|e| Failed::new("Some of its files couldn't be deleted. If one of them is playing, stop it and try again.", e))
    }

    /// What keeps `uri` from playing, if it's from a torrent, and the add-ons
    /// that had that downloaded.
    pub fn trouble(&self, uri: &str) -> Option<(Trouble, Vec<String>)> {
        if let Some((_, _, hash, _)) = parse_torrent_url(uri) {
            let trouble = if file_of(uri).is_none() {
                Trouble::Gone
            } else if self.is_owned(hash) {
                Trouble::Downloading
            } else {
                Trouble::Stopped
            };
            return Some((trouble, self.folders.owners(hash).into_iter().collect()));
        }
        (!uri.contains("://") && Path::new(uri).exists() && self.folders.is_download(Path::new(uri))).then(|| (Trouble::Unknown, Vec::new()))
    }

    /// What to open for `uri` instead: the stream of a file that isn't all
    /// there, which waits for what's missing, and the file of a stream that is.
    pub fn better_source(&self, uri: &str) -> Option<String> {
        if is_torrent_url(uri) {
            let file = file_of(uri)?;
            let whole = match streamed(uri) {
                Some((_, handle, file_idx)) => is_whole(&handle, file_idx),
                None => self.folders.unfinished(Path::new(&file)).is_none(),
            };
            return whole.then_some(file);
        }
        if uri.contains("://") {
            return None;
        }
        let path = Path::new(uri);
        if let Some(rt) = self.current() {
            let its: Vec<_> = rt.session.with_torrents(|all| all.filter(|(_, handle)| path.starts_with(handle.output_folder())).map(|(_, handle)| handle.clone()).collect());
            let there = its.iter().find_map(|handle| Some((handle, paths(handle).iter().position(|file| file == path)?)));
            if let Some((handle, file_idx)) = there {
                return (!is_whole(handle, file_idx)).then(|| build_stream_url(&rt, &handle.info_hash().as_string(), file_idx, path));
            }
        }
        // Its torrent isn't running: its add-on may be starting it just now.
        let (hash, file_idx) = self.folders.unfinished(path)?;
        // On a thread of its own, as this may be one that can't wait for it.
        let rt = std::thread::scope(|scope| scope.spawn(|| tauri::async_runtime::block_on(self.runtime()).ok()).join().ok().flatten())?;
        let url = build_stream_url(&rt, &hash, file_idx, path);
        rt.files.lock().unwrap_or_else(|e| e.into_inner()).insert((hash, file_idx), path.into());
        Some(url)
    }

    /// Forgets which folders were made for `extension`, which is uninstalled
    /// with what it saved. What's in them stays, and is the user's.
    pub fn forget_all_of(&self, extension: &str) {
        let _changing = tauri::async_runtime::block_on(self.changing.lock());
        self.folders.forget_all_of(extension);
    }

    /// Whether the torrent's folder is still the one that was made for it,
    /// and none of its files would go or be somewhere else. Why, if not.
    fn check_folder(&self, handle: &ManagedTorrent) -> Result<(), String> {
        self.folders.files(handle.output_folder(), &handle.info_hash().as_string()).map(drop)
    }

    /// The app didn't quit after all: a new session starts when one's needed.
    pub fn go_on(&self) {
        self.closed.store(false, Ordering::Relaxed);
    }

    /// Stops the active session and loopback stream server cleanly on app shutdown.
    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::Relaxed);
        let runtime = self.active.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(rt) = runtime {
            rt.cancel_all();
            rt.session.with_torrents(|all| all.for_each(|(_, handle)| note(&self.folders, handle)));
            running().retain(|other| !Arc::ptr_eq(other, &rt));
            tauri::async_runtime::block_on(async {
                let _ = tokio::time::timeout(SHUTDOWN_TIMEOUT, rt.session.stop()).await;
            });
        }
    }
}

/// What can keep something that was downloaded from playing.
pub enum Trouble {
    /// It's still coming.
    Downloading,
    /// It isn't all there, and no more of it comes.
    Stopped,
    /// It's a stream from before ReVLC was last started.
    Gone,
    /// It's a file that may not be all there.
    Unknown,
}

/// Counts a torrent that's being added.
struct Adding(Arc<Mutex<Owners>>);

impl Adding {
    fn new(owners: &Arc<Mutex<Owners>>) -> Self {
        owners.lock().unwrap_or_else(|e| e.into_inner()).adding += 1;
        Self(owners.clone())
    }
}

impl Drop for Adding {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).adding -= 1;
    }
}

/// Which of the torrent's files aren't all there, by their numbers. `None`
/// while what's there is still being checked.
fn unfinished(handle: &ManagedTorrent) -> Option<BTreeSet<usize>> {
    let stats = handle.stats();
    let checked = matches!(stats.state, TorrentStatsState::Live | TorrentStatsState::Paused);
    let sizes: Vec<u64> = handle.with_metadata(|meta| meta.file_infos.iter().map(|file| file.len).collect()).ok()?;
    let there = |idx: usize| stats.file_progress.get(idx).copied().unwrap_or(0);
    checked.then(|| (0..sizes.len()).filter(|idx| there(*idx) < sizes[*idx]).collect())
}

/// Remembers which of the torrent's files aren't all there.
fn note(folders: &Folders, handle: &ManagedTorrent) {
    if let Some(unfinished) = unfinished(handle) {
        folders.set_unfinished(handle.output_folder(), &handle.info_hash().as_string(), unfinished);
    }
}

/// Returns true if `uri` points to ReVLC's loopback torrent streaming server.
pub fn is_torrent_url(uri: &str) -> bool {
    parse_torrent_url(uri).is_some()
}

/// Parses `http://127.0.0.1:<port>/torrent/<token>/<info_hash>/<file_idx>/...`.
fn parse_torrent_url(uri: &str) -> Option<(u16, &str, &str, usize)> {
    let clean = uri.split(['?', '#']).next()?;
    let rest = clean.strip_prefix("http://127.0.0.1:")?;
    let (port_str, path) = rest.split_once('/')?;
    let port: u16 = port_str.parse().ok()?;
    let (token, hash, file_idx) = parse_torrent_path(path)?;
    Some((port, token, hash, file_idx))
}

/// Parses `torrent/<token>/<info_hash>/<file_idx>[/<filename>]` (with or without leading `/`).
/// Streams went by a number rather than the hash before, and may still be in the history.
fn parse_torrent_path(path: &str) -> Option<(&str, &str, usize)> {
    let path = path.split(['?', '#']).next()?;
    let path = path.strip_prefix('/').unwrap_or(path);
    let mut segs = path.split('/');
    if segs.next()? != "torrent" {
        return None;
    }
    let token = segs.next()?;
    let hash = segs.next().filter(|hash| hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()) || hash.parse::<usize>().is_ok())?;
    let file_idx: usize = segs.next()?.parse().ok()?;
    Some((token, hash, file_idx))
}

/// Where the stream `uri` comes from, and what it goes by there.
fn source(uri: &str) -> Option<(Arc<TorrentRuntime>, (String, usize))> {
    let (port, token, hash, file_idx) = parse_torrent_url(uri)?;
    let rt = running().iter().find(|rt| rt.port == port && rt.token == token).cloned()?;
    Some((rt, (hash.to_string(), file_idx)))
}

/// The running torrent that the stream `uri` is from, and which of its files.
fn streamed(uri: &str) -> Option<(Arc<TorrentRuntime>, Arc<ManagedTorrent>, usize)> {
    let (rt, (hash, file_idx)) = source(uri)?;
    let handle = rt.torrent(&hash)?;
    Some((rt, handle, file_idx))
}

/// Whether the stream `uri` is of file `file_idx` of torrent `hash`.
pub fn is_stream_of(uri: &str, hash: &str, file_idx: usize) -> bool {
    parse_torrent_url(uri).is_some_and(|(_, _, its, idx)| its == hash && idx == file_idx)
}

/// Where each of a running torrent's files is on the disk.
fn paths(handle: &ManagedTorrent) -> Vec<PathBuf> {
    let names = handle.with_metadata(|meta| on_disk(&meta.info, handle.output_folder()).unwrap_or_default()).unwrap_or_default();
    names.into_iter().map(|name| handle.output_folder().join(name)).collect()
}

fn is_whole(handle: &ManagedTorrent, file_idx: usize) -> bool {
    let size = handle.with_metadata(|meta| meta.file_infos.get(file_idx).map(|file| file.len)).ok().flatten();
    size.is_some_and(|size| handle.stats().file_progress.get(file_idx).is_some_and(|done| *done >= size))
}

/// The file on the disk that the stream `uri` is of. A stream's address is
/// only good until ReVLC quits, the file stays.
pub fn file_of(uri: &str) -> Option<String> {
    let (rt, file) = source(uri)?;
    let path = match rt.torrent(&file.0) {
        Some(handle) => paths(&handle).get(file.1).cloned(),
        None => rt.files.lock().unwrap_or_else(|e| e.into_inner()).get(&file).cloned(),
    };
    Some(path?.to_string_lossy().into_owned())
}

/// Live downloaded ranges and buffering state for a torrent stream URI,
/// matching the exact format `webcache::player_kept` returns to the seek bar.
pub fn kept(uri: &str, length_ms: i64) -> Option<crate::webcache::Kept> {
    let (rt, handle, file_idx) = streamed(uri)?;
    let torrent_id = handle.id();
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

    let Some((_, hash, file_idx)) = parse_torrent_path(&req.path).filter(|(token, _, _)| *token == runtime.token) else {
        write_simple_response(&mut write_half, "404 Not Found", "").await;
        return;
    };
    let file = (hash.to_string(), file_idx);
    let over = || async {
        let dry = async {
            runtime.nothing_comes(hash, GIVE_UP_AFTER).await;
            loop {
                runtime.dry(&file);
                runtime.nothing_comes(hash, SAY_AGAIN_AFTER).await;
            }
        };
        tokio::select! {
            _ = runtime.shutdown.cancelled() => {}
            _ = dry => {}
        }
    };
    // It may not be running yet.
    let started = async {
        loop {
            match runtime.torrent(hash) {
                Some(handle) => return handle,
                None => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        }
    };
    let mut unasked = [0; 16];
    let hung_up = async { while matches!(reader.read(&mut unasked).await, Ok(n) if n > 0) {} };
    let handle = tokio::select! {
        biased;
        handle = started => handle,
        _ = runtime.shutdown.cancelled() => return,
        _ = runtime.nothing_comes(hash, GIVE_UP_AFTER) => {
            runtime.dry(&file);
            write_simple_response(&mut write_half, "503 Service Unavailable", "").await;
            return;
        }
        _ = hung_up => return,
    };
    let torrent_id = handle.id();

    // Wait briefly if torrent is still checking/initializing metadata.
    if handle.with_metadata(|_| ()).is_err() {
        let _ = tokio::time::timeout(Duration::from_secs(10), handle.wait_until_initialized()).await;
    }
    let file_meta = handle
        .with_metadata(|meta| {
            let fi = meta.file_infos.get(file_idx)?;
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
    serve_range_stream(
        reader.into_inner(),
        write_half,
        is_head,
        req.range.as_deref(),
        file_len,
        content_type,
        WAITING_THRESHOLD,
        over,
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
async fn serve_range_stream<R, W, S, OverFut, OpenFut, OpenFn, WaitFn, WaitGuard>(
    mut peer_read: R,
    mut out: W,
    is_head: bool,
    range_header: Option<&str>,
    file_len: u64,
    content_type: &str,
    wait_threshold: Duration,
    // Ends the wait for what isn't there yet.
    over: impl Fn() -> OverFut,
    open_stream: OpenFn,
    on_waiting: WaitFn,
) where
    R: AsyncRead + Unpin,
    W: AsyncWriteExt + Unpin,
    S: AsyncRead + AsyncSeek + Unpin,
    OverFut: std::future::Future<Output = ()>,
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
        let over = over();
        tokio::pin!(over);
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
                _ = &mut over => break None,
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

/// The torrent the user gave: a magnet link, or a .torrent file on the web or
/// on this disk.
async fn torrent_at(source: &str) -> Result<AddTorrent<'static>, Failed> {
    if source.get(..7).is_some_and(|scheme| scheme.eq_ignore_ascii_case("magnet:")) {
        return Ok(AddTorrent::from_url(format!("magnet:{}", &source[7..])));
    }
    if web::is_http(source) {
        let asked = web::ask(web::Request { url: source.into(), ..Default::default() }, MAX_TORRENT_FILE).await;
        return asked.map(AddTorrent::from_bytes).map_err(|e| Failed::new("The .torrent file couldn't be downloaded. Check the address, then try again.", format!("the server with the .torrent file {}", e.why)));
    }
    let unread = |e: &dyn std::fmt::Display| Failed::new("The .torrent file couldn't be read. Check that it's still there.", e);
    let about = std::fs::metadata(source).map_err(|e| unread(&e))?;
    if !about.is_file() || about.len() > MAX_TORRENT_FILE as u64 {
        return Err(unread(&"it isn't a file, or it's too large"));
    }
    std::fs::read(source).map(AddTorrent::from_bytes).map_err(|e| unread(&e))
}

/// Starts the torrent that was looked at, as it was then, in folder `dir`.
async fn start(rt: &TorrentRuntime, list: ListOnlyResponse, dir: &Path) -> Result<Arc<ManagedTorrent>, Failed> {
    let opts = AddTorrentOptions {
        output_folder: Some(dir.to_string_lossy().into_owned()),
        storage_factory: Some(CheckedFiles::within(dir).boxed()),
        only_files: list.only_files,
        initial_peers: Some(list.seen_peers),
        // Its own files, from before.
        overwrite: true,
        ..Default::default()
    };
    match tokio::time::timeout(ADD_TIMEOUT, rt.session.add_torrent(AddTorrent::from_bytes(list.torrent_bytes), Some(opts))).await {
        Ok(Ok(AddTorrentResponse::Added(_, handle) | AddTorrentResponse::AlreadyManaged(_, handle))) => Ok(handle),
        Ok(Ok(AddTorrentResponse::ListOnly(_))) => Err(NOT_STARTED.into()),
        Ok(Err(e)) => Err(not_saved("The download couldn't be started. Check that there's space on the disk and that the download folder can be changed.", &e)),
        Err(_) => Err(Failed::new(NOT_STARTED, "it took too long")),
    }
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

fn build_stream_url(rt: &TorrentRuntime, hash: &str, file_idx: usize, rel_path: &Path) -> String {
    let basename = rel_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let encoded = percent_encode_filename(basename);
    format!("http://127.0.0.1:{}/torrent/{}/{hash}/{file_idx}/{encoded}", rt.port, rt.token)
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
    let hash = handle.info_hash().as_string();
    let folder = handle.output_folder().to_path_buf();
    let haves = rt
        .api
        .api_dump_haves(TorrentIdOrHash::Id(torrent_id))
        .ok();

    let files = handle
        .with_metadata(|meta| {
            let piece_len = meta.lengths().default_piece_length() as u64;
            // They were checked when it was added.
            let names = on_disk(&meta.info, &folder).unwrap_or_default();
            meta.file_infos
                .iter()
                .zip(names)
                .enumerate()
                .map(|(idx, (fi, name))| {
                    let downloaded = stats.file_progress.get(idx).copied().unwrap_or(0);
                    let path = folder.join(name);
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
                        name: readable(&fi.relative_filename.to_string_lossy()),
                        path: path.to_string_lossy().into_owned(),
                        size: fi.len,
                        downloaded,
                        finished,
                        stream_url: Some(build_stream_url(
                            rt,
                            &hash,
                            idx,
                            &path,
                        )),
                        ready_to_play,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    TorrentInfo {
        id: torrent_id,
        info_hash: hash,
        name: readable(&handle.name().unwrap_or_default()),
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
    use super::super::torrent_files::{LONGEST_PATH, is_safe_name, size};
    use super::*;
    use std::io::Cursor;
    use std::pin::Pin;
    use std::sync::atomic::AtomicUsize;
    use std::task::{Context, Poll};

    #[test]
    fn torrent_url_parsing_and_detection() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        assert!(is_torrent_url(&format!("http://127.0.0.1:8080/torrent/a1/{hash}/0/clip.mp4?x=1")));
        assert_eq!(
            parse_torrent_url(&format!("http://127.0.0.1:41234/torrent/a1/{hash}/3/Episode%201.mkv")),
            Some((41234, "a1", hash, 3))
        );
        assert!(!is_torrent_url("https://example.org/movie.mkv"));
        assert!(!is_torrent_url("http://127.0.0.1:41234/other/0/1/movie.mkv"));
        assert!(!is_torrent_url(&format!("http://127.0.0.1:41234/torrent/a1/{hash}/")));
        assert!(!is_torrent_url("http://127.0.0.1:41234/torrent/a1/abc/1/movie.mkv"));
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
        let add = |source: String| tauri::async_runtime::block_on(manager.add(source, dir.downloads(), false, manager.owner("t.lua")));
        for path in [&[up, b"notes.txt"][..], &[up, up, b"notes.txt"], &[b"a", up, up, b"notes.txt"], &[b"...", b"notes.txt"], &[b". ", b"notes.txt"], &[b"a", b"... "]] {
            let error = add(dir.torrent("Show", &[(&[b"fine.mkv"], 20_000), (path, 5)])).err().unwrap();
            assert!(error.say.contains("isn't safe"), "{error:?}");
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

    /// Names Windows can't keep, or can't tell apart, are changed on the disk
    /// alone, in the same way everywhere.
    #[test]
    fn a_torrents_files_have_names_every_system_can_keep() {
        let dir = Dir::new();
        let manager = TorrentManager::new(dir.0.join("data"));
        let source = dir.torrent("Who? What:\u{202e} *", &[(&[b"Extras?", b"Why?.mkv"], 20_000), (&[b"extras?", b"why*.mkv"], 30_000), (&[b"Part: 1.", b"aux.srt"], 40), (&[b"WHY.mkv"], 50), (&[b"why.mkv"], 60), (&["safe\u{202e}4pm\u{200b}.exe".as_bytes()], 70)]);
        let info = tauri::async_runtime::block_on(manager.add(source, dir.downloads(), false, manager.owner("t.lua"))).unwrap();
        assert_eq!(info.files[0].name, Path::new("Extras?").join("Why?.mkv").to_string_lossy());
        // What only makes a name look like another one is gone altogether.
        assert_eq!((info.name.as_str(), info.files[5].name.as_str()), ("Who? What: *", "safe4pm.exe"));
        let folder = Path::new(&info.folder);
        let on_disk: Vec<_> = info.files.iter().map(|file| Path::new(&file.path).strip_prefix(folder).unwrap().to_path_buf()).collect();
        assert_eq!(on_disk, ["Extras_/Why_.mkv", "extras_/why_ (2).mkv", "Part_ 1_/_aux.srt", "WHY.mkv", "why (2).mkv", "safe4pm.exe"].map(PathBuf::from));
        for file in &info.files {
            assert!((0..500).any(|_| std::fs::metadata(&file.path).is_ok_and(|m| m.len() == file.size) || {
                std::thread::sleep(Duration::from_millis(10));
                false
            }), "{}", file.path);
        }
        tauri::async_runtime::block_on(manager.remove(&info.info_hash, true)).unwrap();
        assert!(!folder.exists());
        manager.shutdown();
    }

    #[test]
    fn torrents_start_again_if_the_app_didnt_quit() {
        let dir = Dir::new();
        let manager = TorrentManager::new(dir.0.join("data"));
        let source = dir.torrent("Show", &[(&[b"one.mkv"], 20_000)]);
        let add = || tauri::async_runtime::block_on(manager.add(source.clone(), dir.downloads(), false, manager.owner("t.lua")));
        let first = add().unwrap();
        manager.stopped("t.lua");
        manager.shutdown();
        assert!(add().is_err());
        manager.go_on();
        assert_eq!(add().unwrap().folder, first.folder);
        manager.shutdown();
    }

    /// Names and paths longer than the system takes are shortened, always the
    /// same way: they keep their ending, and what differed still does.
    #[test]
    fn a_torrents_long_names_are_shortened() {
        let dir = Dir::new();
        let manager = TorrentManager::new(dir.0.join("data"));
        let add = |source: &str| tauri::async_runtime::block_on(manager.add(source.into(), dir.downloads(), false, manager.owner("t.lua")));
        let (long, other, wide, nested) = ("L".repeat(300), "L".repeat(299) + "M", "\u{5f71}".repeat(300), "n".repeat(200));
        let [mkv, srt, other, wide] = [long.clone() + ".mkv", long.clone() + ".srt", other + ".mkv", wide + ".mkv"];
        let deep: Vec<&[u8]> = std::iter::repeat_n(nested.as_bytes(), if cfg!(windows) { 4 } else { 12 }).chain([mkv.as_bytes()]).collect();
        let source = dir.torrent("Show", &[
            (&[mkv.as_bytes()], 10), (&[srt.as_bytes()], 20), (&[other.as_bytes()], 30), (&[mkv.to_lowercase().as_bytes()], 40), (&[wide.as_bytes()], 50),
            (&[long.as_bytes(), b"one.mkv"], 60), (&deep, 70),
            // A file and a folder with the same name.
            (&[b"same"], 80), (&[b"same", b"one.mkv"], 90), (&[b"Same", b"two.mkv"], 100),
        ]);
        let info = add(&source).unwrap();
        for file in &info.files {
            assert!((0..500).any(|_| std::fs::metadata(&file.path).is_ok_and(|m| m.len() == file.size) || { std::thread::sleep(Duration::from_millis(10)); false }), "{}", file.path);
            assert!(size(&file.path) <= LONGEST_PATH, "{}", file.path);
        }
        assert_eq!(info.files[0].name, mkv);
        let stem = |idx: usize| Path::new(&info.files[idx].path).with_extension("");
        let ending = |idx: usize| Path::new(&info.files[idx].path).extension().unwrap().to_owned();
        assert!(stem(0) == stem(1) && stem(0) != stem(2) && ending(0) == "mkv" && ending(1) == "srt" && ending(4) == "mkv");
        manager.stopped("t.lua");
        let again = add(&source).unwrap();
        assert!(again.files.iter().zip(&info.files).all(|(a, b)| a.path == b.path));
        tauri::async_runtime::block_on(manager.remove(&info.info_hash, true)).unwrap();
        assert!(!Path::new(&info.folder).exists());

        // What can't be made to fit, or saved, says so.
        let deepest: Vec<&[u8]> = [&b"a longer name"[..]; 400].to_vec();
        let failed = |source: &str| add(source).unwrap_err().say;
        assert!(add(&dir.torrent(&"\u{5f71}".repeat(300), &[(&[b"one.mkv"], 10)])).is_ok());
        assert!(failed(&dir.torrent("Deep", &[(&deepest, 10)])).contains("too long"));

        // A number has to fit as well, whatever room the folder leaves.
        let rt = manager.current().unwrap();
        let same = dir.torrent("Same", &[(&[b"W.SUBRIP"], 10), (&[b"w.subrip"], 20), (&[b"W.subrip"], 30)]);
        let list = tauri::async_runtime::block_on(async {
            let options = AddTorrentOptions { list_only: true, ..Default::default() };
            rt.session.add_torrent(AddTorrent::from_bytes(std::fs::read(same).unwrap()), Some(options)).await.unwrap()
        });
        let AddTorrentResponse::ListOnly(list) = list else { panic!("it was added") };
        let named = |room: usize| {
            let folder = PathBuf::from(format!("/{}", "f".repeat(LONGEST_PATH - room - 2)));
            let names = on_disk(&list.info, &folder).ok()?;
            assert!(names.iter().all(|name| size(&folder.join(name).to_string_lossy()) <= LONGEST_PATH), "{names:?}");
            Some(names.iter().map(|name| name.to_string_lossy().into_owned()).collect::<Vec<_>>())
        };
        assert_eq!(named(12).unwrap(), ["W.SUBRIP", "w (2).subrip", "W (3).subrip"]);
        assert_eq!(named(11).unwrap(), ["W.SUBRIP", "w (2)", "W (3)"]);
        assert_eq!(named(8).unwrap(), ["W.SUBRIP", "w (2)", "W (3)"]);
        assert!((0..8).all(|room| named(room).is_none_or(|names| names.iter().all(|name| is_safe_name(name) && !name.starts_with(' ')))));
        assert_eq!(named(4), None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let allow = |mode| std::fs::set_permissions(dir.downloads(), std::fs::Permissions::from_mode(mode)).unwrap();
            allow(0o555);
            let why = failed(&dir.torrent("Kept out", &[(&[b"one.mkv"], 10)]));
            allow(0o755);
            assert!(why.contains("isn't allowed"), "{why}");
        }
        manager.shutdown();
    }

    /// After a restart, what was downloaded is known without starting it, and
    /// can be deleted by the same rules: only its own files, only in the
    /// folder ReVLC made.
    #[test]
    fn the_files_of_a_torrent_that_isnt_running_can_be_deleted() {
        let dir = Dir::new();
        let manager = TorrentManager::new(dir.0.join("data"));
        let source = dir.torrent("Show", &[(&[b"one.mkv"], 20_000), (&[b"more", b"two.mkv"], 30_000), (&[b"more", b"one.mkv"], 40_000)]);
        let add = |manager: &TorrentManager, source: &str| tauri::async_runtime::block_on(manager.add(source.into(), dir.downloads(), false, manager.owner("t.lua"))).unwrap();
        let delete = |manager: &TorrentManager, info: &TorrentInfo, folder: &str| tauri::async_runtime::block_on(manager.delete_files(&info.info_hash, folder));
        let show = add(&manager, &source);
        let there = |manager: &TorrentManager| manager.files(&show.info_hash, &show.folder).map(|files| files.into_iter().map(|file| (file.name, file.size)).collect::<Vec<_>>());
        let more = |name: &str| Path::new("more").join(name).to_string_lossy().into_owned();
        let all = Some(vec![("one.mkv".to_string(), 20_000), (more("two.mkv"), 30_000), (more("one.mkv"), 40_000)]);
        assert!((0..500).any(|_| there(&manager) == all || { std::thread::sleep(Duration::from_millis(10)); false }));
        // Not while it's running.
        assert!(delete(&manager, &show, &show.folder).is_err());
        let half = |name: &str| manager.folders.unfinished(&Path::new(&show.folder).join(name)).map(|(_, idx)| idx);
        assert_eq!((half("one.mkv"), half("more/two.mkv"), half("more/one.mkv")), (Some(0), Some(1), Some(2)));
        manager.shutdown();

        let manager = TorrentManager::new(dir.0.join("data"));
        assert_eq!(there(&manager), all);
        assert!(manager.list().is_empty());
        // Another folder isn't its own, nor is this one another torrent's.
        let own = dir.0.join("downloads/Mine");
        std::fs::create_dir(&own).unwrap();
        std::fs::write(own.join("one.mkv"), "mine").unwrap();
        assert!(manager.files(&show.info_hash, &own.to_string_lossy()).is_none());
        assert!(delete(&manager, &show, &own.to_string_lossy()).is_err());
        assert!(delete(&manager, &TorrentInfo { info_hash: "ab".repeat(20), ..show.clone() }, &show.folder).is_err());
        #[cfg(unix)]
        {
            let more = Path::new(&show.folder).join("more");
            std::fs::rename(&more, own.join("more")).unwrap();
            std::os::unix::fs::symlink(own.join("more"), &more).unwrap();
            assert!(there(&manager).is_none() && delete(&manager, &show, &show.folder).is_err());
            std::fs::remove_file(&more).unwrap();
            std::fs::rename(own.join("more"), &more).unwrap();
        }
        // The user's own file in it stays.
        std::fs::write(Path::new(&show.folder).join("notes.txt"), "mine").unwrap();
        delete(&manager, &show, &show.folder).unwrap();
        let left: Vec<_> = std::fs::read_dir(&show.folder).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["notes.txt"]);
        assert_eq!(std::fs::read_to_string(own.join("one.mkv")).unwrap(), "mine");
        // It's the user's from then on, and nothing is remembered about it.
        let known = || std::fs::read_to_string(dir.0.join("data/folders.json")).unwrap();
        assert_eq!(known().trim(), "{}");

        // Nor about one the user deleted, or once the add-ons that had it
        // downloaded are uninstalled. Then its files are the user's.
        let manager = TorrentManager::new(dir.0.join("data"));
        let again = add(&manager, &source);
        assert!((0..500).any(|_| Path::new(&again.files[1].path).exists() || { std::thread::sleep(Duration::from_millis(10)); false }));
        std::fs::remove_dir_all(&again.folder).unwrap();
        tauri::async_runtime::block_on(manager.remove(&again.info_hash, true)).unwrap();
        assert_eq!(known().trim(), "{}");
        let again = add(&manager, &source);
        tauri::async_runtime::block_on(manager.add(source.clone(), dir.downloads(), false, manager.owner("other.lua"))).unwrap();
        manager.stopped("t.lua");
        manager.stopped("other.lua");
        tauri::async_runtime::block_on(manager.add(source.clone(), dir.downloads(), false, manager.owner("other.lua"))).unwrap();
        manager.stopped("other.lua");
        manager.forget_all_of("t.lua");
        assert!(manager.files(&again.info_hash, &again.folder).is_some());
        manager.forget_all_of("other.lua");
        assert_eq!(known().trim(), "{}");
        assert!(Path::new(&again.folder).exists() && delete(&manager, &again, &again.folder).is_err());
        manager.shutdown();
    }

    #[test]
    fn a_torrent_never_takes_a_folder_that_isnt_its_own() {
        let dir = Dir::new();
        let own = dir.0.join("downloads/Holiday");
        std::fs::create_dir(&own).unwrap();
        std::fs::write(own.join("video.mkv"), "mine").unwrap();
        let manager = TorrentManager::new(dir.0.join("data"));
        let add = |source: &str| tauri::async_runtime::block_on(manager.add(source.into(), dir.downloads(), false, manager.owner("t.lua"))).unwrap();
        let [one, two] = [20_000, 30_000].map(|size| dir.torrent("Holiday", &[(&[b"video.mkv"], size)]));
        let (a, b) = (add(&one), add(&two));
        assert!(a.folder != b.folder && Path::new(&a.folder) != own && Path::new(&b.folder) != own, "{} {}", a.folder, b.folder);
        // Its files get their size a moment later.
        let has = |t: &TorrentInfo, size: u64| {
            (0..500).any(|_| std::fs::metadata(&t.files[0].path).is_ok_and(|m| m.len() == size) || {
                std::thread::sleep(Duration::from_millis(10));
                false
            })
        };
        assert!(has(&a, 20_000) && has(&b, 30_000));

        // It goes on in the folder it had.
        manager.stopped("t.lua");
        assert_eq!(add(&one).folder, a.folder);
        tauri::async_runtime::block_on(manager.remove(&a.info_hash, true)).unwrap();
        assert!(!Path::new(&a.folder).exists());
        assert_eq!(std::fs::read_to_string(own.join("video.mkv")).unwrap(), "mine");
        assert!(has(&b, 30_000));
        manager.shutdown();
    }

    /// Only folders ReVLC made are written to and deleted, and no link
    /// leads its files anywhere else.
    #[test]
    fn a_torrent_leaves_the_users_folders_alone() {
        let dir = Dir::new();
        let at = |path: &str| dir.0.join("downloads").join(path);
        let manager = TorrentManager::new(dir.0.join("data"));
        let wait = |work: &dyn Fn() -> bool| assert!((0..500).any(|_| work() || { std::thread::sleep(Duration::from_millis(10)); false }));
        let add = |source: &str| tauri::async_runtime::block_on(manager.add(source.into(), dir.downloads(), false, manager.owner("t.lua")));
        let resume = |t: &TorrentInfo| tauri::async_runtime::block_on(manager.resume(&t.info_hash, manager.owner("t.lua")));
        let remove = |t: &TorrentInfo| tauri::async_runtime::block_on(manager.remove(&t.info_hash, true));

        // An empty one of the user's stays theirs.
        std::fs::create_dir(at("Holiday")).unwrap();
        let holiday = add(&dir.torrent("Holiday", &[(&[b"video.mkv"], 20_000)])).unwrap();
        assert_ne!(Path::new(&holiday.folder), at("Holiday"));
        remove(&holiday).unwrap();
        assert!(at("Holiday").exists() && !Path::new(&holiday.folder).exists());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            // A link to one elsewhere isn't followed.
            let away = dir.0.join("away");
            std::fs::create_dir_all(away.join("sub")).unwrap();
            let empty = || std::fs::read_dir(away.join("sub")).unwrap().count() == 0;
            symlink(away.join("sub"), at("Linked")).unwrap();
            let source = dir.torrent("Linked", &[(&[b"sub", b"video.mkv"], 20_000)]);
            let linked = add(&source).unwrap();
            assert_ne!(Path::new(&linked.folder), at("Linked"));
            wait(&|| Path::new(&linked.files[0].path).exists());

            // Nor is one that takes the place of a folder in the torrent's own.
            std::fs::write(away.join("sub/video.mkv"), "mine").unwrap();
            let sub = Path::new(&linked.folder).join("sub");
            std::fs::remove_dir_all(&sub).unwrap();
            symlink(away.join("sub"), &sub).unwrap();
            assert!(resume(&linked).is_err());
            assert!(remove(&linked).is_err());
            manager.stopped("t.lua");
            assert!(add(&source).is_err());
            assert_eq!(std::fs::read_to_string(away.join("sub/video.mkv")).unwrap(), "mine");
            std::fs::remove_file(away.join("sub/video.mkv")).unwrap();
            assert!(empty());
        }

        // One the user made again isn't the one ReVLC made.
        let source = dir.torrent("Show", &[(&[b"video.mkv"], 20_000)]);
        let show = add(&source).unwrap();
        wait(&|| Path::new(&show.files[0].path).exists());
        std::fs::remove_dir_all(&show.folder).unwrap();
        std::fs::create_dir(&show.folder).unwrap();
        // It was made some time after the first one.
        let list = dir.0.join("data/folders.json");
        let mut made: serde_json::Value = serde_json::from_slice(&std::fs::read(&list).unwrap()).unwrap();
        for folder in made.as_object_mut().unwrap().values_mut() {
            folder["at"] = (folder["at"].as_u64().unwrap() - 10_000).into();
        }
        std::fs::write(&list, made.to_string()).unwrap();
        std::fs::write(Path::new(&show.folder).join("video.mkv"), "mine").unwrap();
        assert!(resume(&show).is_err());
        assert!(remove(&show).is_err());
        manager.stopped("t.lua");
        assert_ne!(add(&source).unwrap().folder, show.folder);
        assert_eq!(std::fs::read_to_string(Path::new(&show.folder).join("video.mkv")).unwrap(), "mine");
        manager.shutdown();
    }

    #[test]
    fn nothing_is_downloaded_for_an_add_on_thats_off() {
        let dir = Dir::new();
        let manager = TorrentManager::new(dir.0.join("data"));
        let source = dir.torrent("Show", &[(&[b"video.mkv"], 20_000)]);
        let add = |owner| tauri::async_runtime::block_on(manager.add(source.clone(), dir.downloads(), false, owner));
        let before = manager.owner("t.lua");
        manager.stopped("t.lua");
        assert!(add(before).is_err());
        assert_eq!(std::fs::read_dir(dir.0.join("downloads")).unwrap().count(), 0);

        let running = || manager.current().unwrap().session.with_torrents(|all| all.count());
        add(manager.owner("t.lua")).unwrap();
        add(manager.owner("other.lua")).unwrap();
        manager.stopped("t.lua");
        assert_eq!(running(), 1);
        manager.stopped("other.lua");
        assert_eq!((running(), manager.list().len()), (0, 0));
        // On again, it isn't left paused.
        assert_ne!(add(manager.owner("t.lua")).unwrap().state, "paused");
        manager.shutdown();
    }

    /// Turned off while its film plays, a torrent stays until that's closed,
    /// and is gone then: its files are let go of, and can be deleted.
    #[test]
    fn a_torrent_nobody_has_is_let_go_of_once_its_film_is_closed() {
        use std::io::Write;
        let dir = Dir::new();
        let manager = TorrentManager::new(dir.0.join("data"));
        let source = dir.torrent("Show", &[(&[b"video.mkv"], 20_000)]);
        let add = |by: &str| tauri::async_runtime::block_on(manager.add(source.clone(), dir.downloads(), false, manager.owner(by))).unwrap();
        let show = add("t.lua");
        let rt = manager.current().unwrap();
        let delete = || tauri::async_runtime::block_on(manager.delete_files(&show.info_hash, &show.folder));
        let play = || {
            let (host, path) = show.files[0].stream_url.as_ref().unwrap().strip_prefix("http://").unwrap().split_once('/').unwrap();
            let mut player = std::net::TcpStream::connect(host).unwrap();
            write!(player, "GET /{path} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
            assert!((0..500).any(|_| rt.torrent(&show.info_hash).is_some_and(|t| rt.has_active_stream(t.id())) || { std::thread::sleep(Duration::from_millis(10)); false }));
            player
        };
        let player = play();
        manager.stopped("t.lua");
        assert!(rt.torrent(&show.info_hash).is_some() && manager.get(&show.info_hash).is_none());
        assert!(delete().unwrap_err().say.contains("is playing"));
        drop(player);
        assert!((0..500).any(|_| rt.torrent(&show.info_hash).is_none() || { std::thread::sleep(Duration::from_millis(10)); false }));

        // Closed only just now.
        add("t.lua");
        let player = play();
        manager.stopped("t.lua");
        drop(player);
        assert!((0..500).any(|_| delete().is_ok() || { std::thread::sleep(Duration::from_millis(10)); false }));
        assert!(!Path::new(&show.folder).exists());

        // Added by two, it's the other's still when one is uninstalled with what it saved.
        let show = add("t.lua");
        add("other.lua");
        manager.forget_all_of("t.lua");
        assert!(manager.files(&show.info_hash, &show.folder).is_some());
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
                                    || sd.cancelled(),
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
