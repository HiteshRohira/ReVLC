//! A cache in front of videos played over HTTP(S), so skipping around in
//! them doesn't download the same parts again.
//!
//! libVLC reads web videos through its `prefetch` filter, which only keeps
//! what's ahead of the read point. After a seek, its MKV demuxer steps back
//! cluster by cluster to the keyframe before the target, often 10 seconds
//! or more of video back with long-GOP encodes, and each step behind the
//! read point became a new HTTPS request with its own TLS handshake: a
//! 5 second skip could take half a minute.
//!
//! Instead, libVLC plays `http://127.0.0.1:<port>/<id>/<name>` and this
//! module answers from blocks of the file kept in memory, fetching the ones
//! it lacks with range requests over kept-alive connections and reading
//! ahead of the playhead: the next few at once, and then on for minutes
//! while it plays or is paused. What's further ahead comes in long requests,
//! since some servers count them ([`crate::web::turn`]). Bytes are passed on
//! as they arrive, and fetches nobody needs any more are ended. The seek bar shows what's kept
//! ([`kept`]). A server that doesn't answer range requests is passed through
//! as is.
//!
//! Audio files aren't cached, but [`follow`] looks up where their address
//! leads: libVLC gives up after five redirects, and podcasts often go
//! through more (one per company counting the downloads).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use crate::web::Need;

/// Bytes per cached block, and per request for what's needed soon.
const BLOCK: u64 = 2 * 1024 * 1024;
/// Blocks fetched at once ahead of the one being served.
const AHEAD: u64 = 4;
/// Blocks of a video kept (256 MB).
const KEEP: u64 = 128;
/// How many of those are for what's still to come. The rest is what was
/// watched last, for skipping back.
const FAR: u64 = KEEP * 3 / 4;
/// Fetches running at once for blocks further off than [`AHEAD`]: few, so a
/// skip isn't kept waiting by them.
const FAR_FETCHES: usize = 2;
/// Blocks further off that one request brings in.
const RUN: u64 = 16;
/// How long the reading must have gone on from one place before blocks far
/// ahead are fetched: libVLC looks around a file as it opens, and a run of
/// skips passes places by.
const SETTLED: Duration = Duration::from_secs(2);
/// Videos whose blocks stay in memory (one per window playing one, and a few
/// recent). An older video keeps its address, so a window still playing it
/// carries on; it just fetches again what it needs.
const SOURCES: usize = 3;
/// Addresses remembered at most; the oldest beyond this are forgotten.
const ADDRESSES: usize = 64;
/// Block fetches running at once for one video, read-ahead included.
const FETCHES: usize = AHEAD as usize + 1;
/// Where in a block a fetch for a seek may start, so what's before isn't waited for.
const STEP: usize = 64 * 1024;
/// Bytes sent on a new connection before it no longer counts as waiting:
/// libVLC already has enough to decode and play while the rest streams in.
const ENOUGH_SENT: u64 = 256 * 1024;
/// How often a wait for the server checks that libVLC still wants the answer.
const CHECK: Duration = Duration::from_millis(100);
/// How long a server that didn't answer isn't asked again.
const SILENT: Duration = Duration::from_secs(3);
/// How long a playing video waits for its server without getting anything:
/// one that takes no connections or ends them, and any other, which may only
/// be slow or away for a moment.
const GONE: Duration = Duration::from_secs(10);
const PATIENCE: Duration = Duration::from_secs(60);
/// How often it asks a server that says no (a link that has expired), with a
/// pause in between: some say that once, to too many requests at a time.
const NOES: u32 = 3;
/// How long nothing is fetched ahead after a no. What playback needs now is
/// still asked for, and says whether the link works.
const HOLD_OFF: Duration = Duration::from_secs(30);

static ENABLED: AtomicBool = AtomicBool::new(true);
/// libVLC was started with HTTP options (a referrer, a user agent, a proxy)
/// that only its own requests would carry.
static VLC_HTTP_ARGS: AtomicBool = AtomicBool::new(false);

/// Turns the cache on or off for videos opened from now on (a setting).
/// Off also lets go of what's kept.
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
    if !on && let Some(server) = SERVER.get().and_then(|s| s.as_ref()) {
        for remote in server.sources.lock().unwrap_or_else(|e| e.into_inner()).values() {
            remote.forget();
        }
    }
}

/// Whether a libVLC option (`:http-referrer=…`, `--no-http-reconnect`, …)
/// is about HTTP: then libVLC should make the requests itself.
pub fn is_http_option(option: &str) -> bool {
    let o = option.trim_start_matches([':', '-']).to_ascii_lowercase();
    o.strip_prefix("no-").unwrap_or(&o).starts_with("http-")
}

/// Records the options libVLC itself was started with (see [`is_http_option`]).
pub fn set_vlc_args<'a>(args: impl IntoIterator<Item = &'a String>) {
    VLC_HTTP_ARGS.store(args.into_iter().any(|a| is_http_option(a)), Ordering::Relaxed);
}

/// File types played from a single seekable file, worth caching. Others (an
/// HLS or DASH playlist, a radio stream, a page Lua resolves) go direct.
const VIDEO_EXTS: &[&str] = &[
    "mkv", "mk3d", "webm", "mp4", "m4v", "mov", "avi", "wmv", "asf", "flv", "ts", "m2ts", "mts", "mpg", "mpeg", "ogv", "3gp",
];

/// File types podcasts come in. A radio station's address can end the same
/// way, so these are only ever redirected, never read here.
const AUDIO_EXTS: &[&str] = &["mp3", "m4a", "m4b", "aac", "ogg", "oga", "opus", "flac", "wav"];

/// The address libVLC should play `uri` from: the cache's, for a video file
/// on the web; `None` to play it directly.
pub fn wrap(uri: &str) -> Option<String> {
    if !ENABLED.load(Ordering::Relaxed) {
        return None;
    }
    local_address(uri, VIDEO_EXTS, false)
}

/// Fetches the start of a video on the web that may be opened soon, and its
/// end, where many files keep their index: all libVLC reads to begin.
pub fn prepare(uri: &str) {
    let Some(server) = wrap(uri).and_then(|_| server()) else { return };
    let remote = server.sources.lock().unwrap_or_else(|e| e.into_inner()).values().find(|s| s.url == uri).cloned();
    let Some(remote) = remote else { return };
    let _ = thread::Builder::new().name("webcache-next".into()).spawn(move || {
        if let Ok(info) = remote.info() {
            let last = (info.len - 1) / BLOCK;
            for index in [last, 1.min(last)] {
                remote.piece(index, 0);
            }
        }
    });
}

/// Whether the server of a video that would play through the cache answers;
/// `None` if it wouldn't. What came of the video is kept, and what else
/// opening it takes is fetched, so it starts at once if it's played next.
pub fn answers(uri: &str) -> Option<bool> {
    let server = wrap(uri).and_then(|_| server())?;
    let remote = server.sources.lock().unwrap_or_else(|e| e.into_inner()).values().find(|s| s.url == uri).cloned()?;
    let video = remote.info().is_ok_and(|info| !info.content_type.starts_with("text/"));
    if video {
        prepare(uri);
    }
    Some(video)
}

/// For an audio file on the web, a local address that sends libVLC straight
/// to where `uri`'s redirects end. Nothing is fetched until libVLC asks.
pub fn follow(uri: &str) -> Option<String> {
    local_address(uri, AUDIO_EXTS, true)
}

fn local_address(uri: &str, exts: &[&str], follow: bool) -> Option<String> {
    if VLC_HTTP_ARGS.load(Ordering::Relaxed)
        || !crate::container::source::is_http(uri)
        || crate::extensions::torrent::is_torrent_url(uri)
    {
        return None;
    }
    let path = uri.split(['?', '#']).next()?;
    let (host, after_host) = path.split_once("://")?.1.split_once('/')?;
    // A user name and password in the address: libVLC's own login handling.
    if host.contains('@') {
        return None;
    }
    let name = after_host.rsplit('/').next().filter(|n| !n.is_empty())?;
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    if !exts.contains(&ext.as_str()) {
        return None;
    }
    let server = server()?;
    let mut sources = server.sources.lock().unwrap_or_else(|e| e.into_inner());
    // Opened again (resumed, played again from the queue): what's kept still counts.
    let id = match sources.iter().find(|(_, s)| s.url == uri) {
        Some((id, remote)) => {
            remote.used.store(tick(), Ordering::Relaxed);
            *remote.lost() = None;
            *id
        }
        None => {
            if sources.len() >= ADDRESSES
                && let Some(oldest) = sources.iter().min_by_key(|(_, s)| s.used.load(Ordering::Relaxed)).map(|(k, _)| *k)
            {
                sources.remove(&oldest);
            }
            let id = server.next_id.fetch_add(1, Ordering::Relaxed);
            sources.insert(id, Arc::new(Remote { follow, ..Remote::new(uri) }));
            id
        }
    };
    // Only the most recent few keep their blocks; don't wipe one that's still being read.
    let mut by_use: Vec<_> = sources.values().collect();
    by_use.sort_by_key(|s| std::cmp::Reverse(s.used.load(Ordering::Relaxed)));
    for old in by_use.into_iter().skip(SOURCES) {
        if old.store().readers.is_empty() {
            old.forget();
        }
    }
    // The file name stays last, so libVLC picks the demuxer and title from it.
    Some(format!("{}{id}/{name}", server.prefix()))
}

/// The web address behind one of [`wrap`]'s or [`follow`]'s, for showing to the user.
pub fn original(location: &str) -> Option<String> {
    let server = SERVER.get()?.as_ref()?;
    let id: u64 = location.strip_prefix(&server.prefix())?.split('/').next()?.parse().ok()?;
    server.sources.lock().unwrap_or_else(|e| e.into_inner()).get(&id).map(|s| s.url.clone())
}

/// Whether the video at `uri` plays, or played, through the cache.
pub fn has(uri: &str) -> bool {
    let Some(server) = SERVER.get().and_then(|s| s.as_ref()) else { return false };
    server.sources.lock().unwrap_or_else(|e| e.into_inner()).values().any(|s| s.url == uri && !s.follow)
}

/// Whether the video at `uri` ended because its server stopped sending it.
pub fn lost(uri: &str) -> bool {
    let Some(server) = SERVER.get().and_then(|s| s.as_ref()) else { return false };
    let sources = server.sources.lock().unwrap_or_else(|e| e.into_inner());
    sources.values().any(|s| s.url == uri && s.lost().is_some())
}

/// The size of a video opened through the cache, and its first and last `n`
/// bytes: from what's kept, or over the connections it already has. `None` if
/// it isn't cached (or is smaller).
pub fn ends(uri: &str, n: u64) -> Option<(u64, [Vec<u8>; 2])> {
    let server = SERVER.get()?.as_ref()?;
    let remote = server.sources.lock().unwrap_or_else(|e| e.into_inner()).values().find(|s| s.url == uri && !s.follow).cloned()?;
    let len = remote.info.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.as_ref().ok()?.len;
    let last = len.checked_sub(n)?;
    let (first, last) = thread::scope(|s| {
        let first = s.spawn(|| remote.bytes(0, n));
        let last = remote.bytes(last, n);
        (first.join().ok().flatten(), last)
    });
    Some((len, [first?, last?]))
}

/// What's here of a video opened through the cache, read without getting in
/// the way of what's being played: it isn't another of libVLC's connections,
/// which would end the reading ahead.
pub struct Here {
    remote: Arc<Remote>,
    len: u64,
    pos: u64,
    /// See [`crate::container::cut::Input::only_here`].
    only: bool,
    /// What was fetched for it (the file's index, mostly), for the next time.
    fetched: Vec<(u64, Vec<u8>)>,
}

impl Here {
    /// Small reads fetch this much.
    const PIECE: u64 = 64 * 1024;
    /// Most fetched at once, and kept.
    const MOST: usize = 64 * 1024 * 1024;

    /// `None` if the video at `uri` isn't cached, or not known yet.
    pub fn open(uri: &str) -> Option<Self> {
        let server = SERVER.get()?.as_ref()?;
        let remote = server.sources.lock().unwrap_or_else(|e| e.into_inner()).values().find(|s| s.url == uri && !s.follow).cloned()?;
        let len = remote.info.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.as_ref().ok()?.len;
        Some(Self { remote, len, pos: 0, only: false, fetched: Vec::new() })
    }

    fn part(&self, n: usize) -> Option<Vec<u8>> {
        let (index, from) = (self.pos / BLOCK, (self.pos % BLOCK) as usize);
        let block = self.remote.store().blocks.get(&index).map(|(block, _)| block.clone());
        if let Some(rest) = block.as_ref().and_then(|b| b.bytes.get(from.checked_sub(b.from)?..)).filter(|rest| !rest.is_empty()) {
            return Some(rest[..n.min(rest.len())].to_vec());
        }
        let (start, bytes) = self.fetched.iter().find(|(start, bytes)| (*start..start + bytes.len() as u64).contains(&self.pos))?;
        let rest = &bytes[(self.pos - start) as usize..];
        Some(rest[..n.min(rest.len())].to_vec())
    }
}

impl std::io::Read for Here {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.len.saturating_sub(self.pos);
        if left == 0 || buf.is_empty() {
            return Ok(0);
        }
        if self.part(1).is_none() {
            let n = (buf.len() as u64).clamp(Self::PIECE, Self::MOST as u64).min(left);
            let bytes = (!self.only).then(|| self.remote.bytes(self.pos, n)).flatten().ok_or(std::io::ErrorKind::NotFound)?;
            while self.fetched.iter().map(|(_, b)| b.len()).sum::<usize>() + bytes.len() > Self::MOST && !self.fetched.is_empty() {
                self.fetched.remove(0);
            }
            self.fetched.push((self.pos, bytes));
        }
        let bytes = self.part(buf.len()).ok_or(std::io::ErrorKind::NotFound)?;
        buf[..bytes.len()].copy_from_slice(&bytes);
        self.pos += bytes.len() as u64;
        Ok(bytes.len())
    }
}

impl std::io::Seek for Here {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        let to = match pos {
            std::io::SeekFrom::Start(to) => Some(to),
            std::io::SeekFrom::Current(by) => self.pos.checked_add_signed(by),
            std::io::SeekFrom::End(by) => self.len.checked_add_signed(by),
        };
        self.pos = to.ok_or(std::io::ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}

impl crate::container::cut::Input for Here {
    fn size(&self) -> u64 {
        self.len
    }

    fn only_here(&mut self, only: bool) {
        self.only = only;
    }
}

struct Server {
    port: u16,
    /// A random first part for every address, so they can't be guessed.
    token: String,
    next_id: AtomicU64,
    sources: Mutex<HashMap<u64, Arc<Remote>>>,
}

impl Server {
    fn prefix(&self) -> String {
        format!("http://127.0.0.1:{}/{}/", self.port, self.token)
    }
}

static SERVER: OnceLock<Option<Server>> = OnceLock::new();

fn server() -> Option<&'static Server> {
    SERVER
        .get_or_init(|| {
            let listener = TcpListener::bind("127.0.0.1:0").ok()?;
            let port = listener.local_addr().ok()?.port();
            thread::Builder::new()
                .name("webcache".into())
                .spawn(move || {
                    for stream in listener.incoming().flatten() {
                        let _ = thread::Builder::new().name("webcache-conn".into()).spawn(move || serve(stream));
                    }
                })
                .ok()?;
            let token = uuid::Uuid::new_v4().simple().to_string();
            Some(Server { port, token, next_id: AtomicU64::new(1), sources: Mutex::default() })
        })
        .as_ref()
}

/// A clock for least-recently-used: higher is more recent.
fn tick() -> u64 {
    static TICK: AtomicU64 = AtomicU64::new(0);
    TICK.fetch_add(1, Ordering::Relaxed)
}

/// Why a block couldn't be had.
#[derive(Clone, Debug)]
enum Failure {
    /// The server answers without ranges (`200 OK`, a 4xx): pass it through.
    NoRanges(String),
    /// No answer at all in the time a request gets.
    Silent,
    /// Nobody takes connections there.
    Refused,
    /// It ends connections without an answer.
    Reset,
    /// It says to come back later (a 429, a 503).
    Busy,
    /// Anything else (a dropped connection): try again later.
    #[allow(dead_code, reason = "says why when debugging")]
    Other(String),
}

/// A block, or the end of one: a seek fetches from where it landed.
#[derive(Clone)]
struct Block {
    /// Where in the block `bytes` start.
    from: usize,
    bytes: Arc<Vec<u8>>,
}

/// A block on its way. Its bytes can be read as they come.
struct Fetch {
    /// Where in the block it starts.
    from: usize,
    /// The block's end, if that was here already.
    rest: Option<Block>,
    /// [`Store::generation`] when this fetch started; if [`Remote::forget`]
    /// ran since, the finished bytes aren't kept.
    generation: u64,
    state: Mutex<Coming>,
    /// More bytes came, or it ended.
    changed: Condvar,
    /// Nobody needs it any more. It's no longer in [`Store::fetching`] then.
    dropped: AtomicBool,
    /// Its request brings other blocks first.
    queued: AtomicBool,
}

#[derive(Default)]
struct Coming {
    bytes: Vec<u8>,
    end: Option<Result<Block, Failure>>,
}

/// What a server answered to a request for some bytes.
struct Answer {
    response: reqwest::blocking::Response,
    /// How many it gives of those asked for.
    size: usize,
    /// The file's size.
    total: u64,
    /// How long it took to answer.
    latency: Duration,
}

/// Where to get a block's bytes from.
enum Piece {
    Here(Block),
    Coming(Arc<Fetch>),
}

/// The blocks kept, those being fetched, and where libVLC is reading, under
/// one lock so a block is never fetched twice at once.
struct Store {
    /// Block index → its bytes, and when it was last used.
    blocks: HashMap<u64, (Block, u64)>,
    fetching: HashMap<u64, Arc<Fetch>>,
    /// The block each of libVLC's connections is at.
    readers: HashMap<u64, u64>,
    /// The block last given to libVLC.
    at: u64,
    /// When reading started from another place.
    since: Instant,
    /// When the last connection closed, to tell a seek apart from a fresh open.
    last_closed: Option<Instant>,
    /// How many connections are waiting for the first of what they asked for.
    /// libVLC then has nothing to play.
    waiting: usize,
    /// Threads fetching far ahead.
    fetchers: usize,
    /// Incremented by [`Remote::forget`] so in-flight fetches don't repopulate it.
    generation: u64,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            blocks: HashMap::new(),
            fetching: HashMap::new(),
            readers: HashMap::new(),
            at: 0,
            since: Instant::now(),
            last_closed: None,
            waiting: 0,
            fetchers: 0,
            generation: 0,
        }
    }
}

impl Store {
    /// One steady connection that is no longer waiting on its first bytes and
    /// has been reading from the same area long enough to fetch far ahead
    /// without getting in the way of seeks.
    fn settled(&self) -> bool {
        self.readers.len() == 1 && self.waiting == 0 && self.since.elapsed() >= SETTLED
    }

    /// Ends the fetches that are neither for a connection nor ahead of one:
    /// after a seek, they'd share the bandwidth with what's needed now.
    fn drop_unneeded(&mut self) {
        let span = if self.settled() { FAR } else { AHEAD };
        let readers = &self.readers;
        self.fetching.retain(|index, fetch| {
            let needed = readers.values().any(|at| (*at..=at + span).contains(index));
            if !needed {
                fetch.dropped.store(true, Ordering::Relaxed);
            }
            needed
        });
    }
}

/// One of libVLC's connections, while it's being answered.
struct Reader {
    remote: Arc<Remote>,
    id: u64,
    since: Instant,
}

impl Reader {
    fn new(remote: &Arc<Remote>) -> Self {
        Self { remote: Arc::clone(remote), id: tick(), since: Instant::now() }
    }

    /// Starts serving from block `index`, resetting the settle timer on a
    /// fresh open or when a skip lands outside what's already kept.
    fn begin(&self, index: u64) {
        let mut store = self.remote.store();
        let here = store.blocks.contains_key(&index);
        let reopened = store.last_closed.is_none_or(|t| t.elapsed() > SETTLED);
        // A skip within what's kept is still the same place; a fresh open always settles first.
        if reopened || !here || store.at.abs_diff(index) > FAR {
            store.since = Instant::now();
        }
        store.at = index;
        store.readers.insert(self.id, index);
        store.drop_unneeded();
    }

    /// Says that block `index` is needed now.
    fn at(&self, index: u64) {
        let mut store = self.remote.store();
        store.readers.insert(self.id, index);
        store.drop_unneeded();
    }

    /// How many blocks to fetch ahead of one that `waited` for the server.
    /// Few at first: they share the bandwidth with what playback waits for.
    fn ahead(&self, waited: bool) -> u64 {
        let depth = self.remote.depth.load(Ordering::Relaxed);
        // Later more anyway: some servers limit each connection's speed.
        match self.since.elapsed().as_secs() {
            0..5 => depth,
            5..15 if waited => depth.max(2),
            15..30 if waited => depth.max(3),
            _ => AHEAD,
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        let mut store = self.remote.store();
        store.readers.remove(&self.id);
        if store.readers.is_empty() {
            store.last_closed = Some(Instant::now());
        }
        store.drop_unneeded();
    }
}

/// Marks a connection as waiting for its first block until dropped.
struct Waiting<'a>(&'a Remote);

impl<'a> Waiting<'a> {
    fn new(remote: &'a Remote) -> Self {
        remote.store().waiting += 1;
        Self(remote)
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.store().waiting -= 1;
    }
}

/// One video on the web and the blocks of it kept so far.
struct Remote {
    url: String,
    /// Only its redirects are followed here (see [`follow`]).
    follow: bool,
    /// Where `url` redirects to, once known: later requests skip the redirect.
    resolved: Mutex<Option<String>>,
    /// `None` until the first block arrives; then the file's size, or
    /// `Err` when the server doesn't answer range requests.
    info: Mutex<Option<Result<Info, String>>>,
    store: Mutex<Store>,
    /// When the server was last given up on for not answering.
    silent: Mutex<Option<Instant>>,
    /// When a playing video gave up on the server, if nothing came since.
    lost: Mutex<Option<Instant>>,
    /// When the server last said no, or to come back later, if nothing came since.
    denied: Mutex<Option<Instant>>,
    /// Blocks to ask for ahead so the connection is never idle: one, or more
    /// when waiting for the server's answer takes longer than the block.
    depth: AtomicU64,
    used: AtomicU64,
    /// When each keyframe is shown (ms) and where it is, once asked for by [`kept`].
    keyframes: OnceLock<Vec<(i64, u64)>>,
    keyframes_asked: AtomicBool,
}

#[derive(Clone)]
struct Info {
    /// Never 0.
    len: u64,
    content_type: String,
}

impl Remote {
    fn new(url: &str) -> Self {
        Self {
            url: url.to_string(),
            follow: false,
            resolved: Mutex::default(),
            info: Mutex::default(),
            store: Mutex::default(),
            silent: Mutex::default(),
            lost: Mutex::default(),
            denied: Mutex::default(),
            depth: AtomicU64::new(1),
            used: AtomicU64::new(tick()),
            keyframes: OnceLock::new(),
            keyframes_asked: AtomicBool::new(false),
        }
    }

    fn lost(&self) -> MutexGuard<'_, Option<Instant>> {
        self.lost.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn denied(&self) -> MutexGuard<'_, Option<Instant>> {
        self.denied.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether to leave the server alone but for what's needed now.
    fn holds_off(&self) -> bool {
        self.denied().is_some_and(|at| at.elapsed() < HOLD_OFF)
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether libVLC waits for block `index`: it's at it, or only opening
    /// the video.
    fn reading(&self, index: u64) -> bool {
        let store = self.store();
        store.readers.is_empty() || store.readers.values().any(|at| *at == index)
    }

    fn forget(&self) {
        let mut store = self.store();
        store.generation += 1;
        store.blocks.clear();
        // What's still on its way for nobody would be kept once it's here.
        store.drop_unneeded();
    }

    /// The file's size and type, which come with the start of its first block.
    fn info(self: &Arc<Self>) -> Result<Info, Failure> {
        let known = || self.info.lock().unwrap_or_else(|e| e.into_inner()).clone().map(|info| info.map_err(Failure::NoRanges));
        if let Some(known) = known() {
            return known;
        }
        // libVLC asks again right after a failure, in another way: that would
        // only make the wait for the error twice as long.
        if self.silent.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|at| at.elapsed() < SILENT) {
            return Err(Failure::Silent);
        }
        if let Piece::Coming(fetch) = self.piece(0, 0) {
            let mut state = fetch.state.lock().unwrap_or_else(|e| e.into_inner());
            while state.bytes.is_empty() {
                match &state.end {
                    // Only a server that can't do ranges is passed through for good;
                    // after a passing failure the next request tries again.
                    Some(Err(Failure::NoRanges(e))) => {
                        let mut info = self.info.lock().unwrap_or_else(|e| e.into_inner());
                        if info.is_none() {
                            *info = Some(Err(e.clone()));
                        }
                        break;
                    }
                    Some(Err(e)) => {
                        if matches!(e, Failure::Silent | Failure::Refused) {
                            *self.silent.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                        }
                        return Err(e.clone());
                    }
                    Some(Ok(_)) => break,
                    None => state = fetch.changed.wait(state).unwrap_or_else(|e| e.into_inner()),
                }
            }
        }
        known().unwrap_or_else(|| Err(Failure::Other("no answer".into())))
    }

    /// Block `index` from `from` on: from memory, or being fetched, by one
    /// request at a time.
    fn piece(self: &Arc<Self>, index: u64, from: usize) -> Piece {
        self.used.store(tick(), Ordering::Relaxed);
        let mut store = self.store();
        let mut rest = None;
        if let Some((block, used)) = store.blocks.get_mut(&index) {
            *used = tick();
            if block.from <= from {
                return Piece::Here(block.clone());
            }
            rest = Some(block.clone());
        }
        if let Some(fetch) = store.fetching.get(&index).filter(|f| f.from <= from && !f.queued.load(Ordering::Relaxed)) {
            return Piece::Coming(Arc::clone(fetch));
        }
        let from = from / STEP * STEP;
        let fetch = Arc::new(Fetch {
            from,
            rest,
            generation: store.generation,
            state: Mutex::default(),
            changed: Condvar::new(),
            dropped: AtomicBool::new(false),
            queued: AtomicBool::new(false),
        });
        // One for only the end of this block makes way for this, as does one
        // that would bring others first.
        if let Some(old) = store.fetching.insert(index, Arc::clone(&fetch)) {
            old.dropped.store(true, Ordering::Relaxed);
        }
        drop(store);
        let (me, mine) = (Arc::clone(self), Arc::clone(&fetch));
        let started = thread::Builder::new().name("webcache-fetch".into()).spawn(move || me.fetch(index, &mine));
        if let Err(e) = started {
            self.ended(index, &fetch, Err(Failure::Other(e.to_string())));
        }
        Piece::Coming(fetch)
    }

    /// `n` bytes from `start`, without keeping them or getting in the way of
    /// what's being played.
    fn bytes(&self, start: u64, n: u64) -> Option<Vec<u8>> {
        let (index, from) = (start / BLOCK, (start % BLOCK) as usize);
        let kept = self.store().blocks.get(&index).map(|(block, _)| block.clone());
        if let Some(bytes) = kept.and_then(|b| b.bytes.get(from.checked_sub(b.from)?..from - b.from + n as usize).map(<[u8]>::to_vec)) {
            return Some(bytes);
        }
        let fetch = Fetch { from: 0, rest: None, generation: 0, state: Mutex::default(), changed: Condvar::new(), dropped: AtomicBool::new(false), queued: AtomicBool::new(false) };
        let resolved = self.resolved.lock().unwrap_or_else(|e| e.into_inner()).clone();
        self.request(resolved.as_deref().unwrap_or(&self.url), start, start + n - 1, &fetch).ok()?;
        let bytes = std::mem::take(&mut fetch.state.lock().unwrap_or_else(|e| e.into_inner()).bytes);
        (bytes.len() as u64 == n).then_some(bytes)
    }

    fn fetch(&self, index: u64, fetch: &Arc<Fetch>) {
        let result = self.download(index, fetch);
        self.ended(index, fetch, result);
    }

    fn ended(&self, index: u64, fetch: &Arc<Fetch>, result: Result<(), Failure>) {
        let end = result.map(|()| {
            let mut bytes = std::mem::take(&mut fetch.state.lock().unwrap_or_else(|e| e.into_inner()).bytes);
            if let Some(rest) = &fetch.rest {
                bytes.extend_from_slice(&rest.bytes);
            }
            Block { from: fetch.from, bytes: Arc::new(bytes) }
        });
        if matches!(end, Err(Failure::NoRanges(_) | Failure::Busy)) {
            *self.denied() = Some(Instant::now());
        }
        let mut store = self.store();
        if store.fetching.get(&index).is_some_and(|f| Arc::ptr_eq(f, fetch)) {
            store.fetching.remove(&index);
        }
        // Keep a block that finished downloading even if the reader already
        // moved on to the next block before `ended` ran, unless `forget` ran.
        if let Ok(block) = &end
            && store.generation == fetch.generation
            && store.blocks.get(&index).is_none_or(|(old, _)| old.from > block.from)
        {
            self.keep(&mut store, index, block.clone());
        }
        drop(store);
        fetch.state.lock().unwrap_or_else(|e| e.into_inner()).end = Some(end);
        fetch.changed.notify_all();
    }

    fn keep(&self, store: &mut Store, index: u64, block: Block) {
        let at = store.at;
        while store.blocks.len() >= KEEP as usize {
            // What's still to come goes last, however long ago it was fetched.
            let to_come = |k: u64| (at..=at + FAR).contains(&k);
            let Some(oldest) = store.blocks.iter().min_by_key(|(k, (_, used))| (to_come(**k), *used)).map(|(k, _)| *k) else { break };
            store.blocks.remove(&oldest);
        }
        store.blocks.insert(index, (block, tick()));
    }

    /// Starts fetching the blocks after `index` that aren't here yet, a few
    /// at a time: after a run of seeks, the newest position gets the bandwidth.
    fn read_ahead(self: &Arc<Self>, index: u64, len: u64, ahead: u64) {
        let last = (len - 1) / BLOCK;
        for next in index + 1..=(index + ahead).min(last) {
            if self.holds_off() {
                return;
            }
            {
                let store = self.store();
                if store.fetching.values().filter(|f| !f.queued.load(Ordering::Relaxed)).count() >= FETCHES {
                    return;
                }
                if store.blocks.get(&next).is_some_and(|(b, _)| b.from == 0) || store.fetching.contains_key(&next) {
                    continue;
                }
            }
            self.piece(next, 0);
        }
    }

    /// Notes that libVLC is reading block `index`, and has what comes after
    /// it fetched: the next few at once, then the rest of [`FAR`].
    fn read_on(self: &Arc<Self>, index: u64, len: u64, ahead: u64) {
        self.read_ahead(index, len, ahead);
        let mut store = self.store();
        store.at = index;
        while store.fetchers < FAR_FETCHES && !self.holds_off() {
            store.fetchers += 1;
            let me = Arc::clone(self);
            if thread::Builder::new().name("webcache-far".into()).spawn(move || me.fetch_far(len)).is_err() {
                store.fetchers -= 1;
                break;
            }
        }
    }

    /// Fetches what's missing of the blocks to come, nearest first, until
    /// they're all here or libVLC has closed the video. Starts once there's
    /// enough for a long request, not again for each block that's played.
    fn fetch_far(self: &Arc<Self>, len: u64) {
        let last = (len - 1) / BLOCK;
        let (mut failures, mut filling) = (0, false);
        while failures < 3 {
            let (at, connections, settled) = {
                let s = self.store();
                (s.at, s.readers.len(), s.settled())
            };
            if connections == 0 {
                break;
            }
            if self.holds_off() {
                break;
            }
            // Two at once is a skip under way, or two windows playing this:
            // fetching far ahead of both would push out what either needs.
            if !settled {
                thread::sleep(Duration::from_millis(100));
                continue;
            }
            let to = (at + FAR).min(last);
            let run = {
                let mut store = self.store();
                let missing = |k: &u64| !store.blocks.get(k).is_some_and(|(b, _)| b.from == 0) && !store.fetching.contains_key(k);
                let Some(first) = (at + 1..=to).find(missing) else { break };
                if !filling && to < last && first + RUN > to {
                    break;
                }
                let run: Vec<_> = (first..=to).take(RUN as usize).take_while(missing).map(|index| (index, self.queue(&store, index > first + 1))).collect();
                store.fetching.extend(run.iter().map(|(index, fetch)| (*index, Arc::clone(fetch))));
                run
            };
            filling = true;
            if self.fetch_run(&run, len).is_err() && !run.iter().any(|(_, f)| f.dropped.load(Ordering::Relaxed)) {
                failures += 1;
                thread::sleep(Duration::from_secs(2));
            }
        }
        self.store().fetchers -= 1;
    }

    /// A fetch of a whole block that's part of a run. `queued`: others come first.
    fn queue(&self, store: &Store, queued: bool) -> Arc<Fetch> {
        Arc::new(Fetch {
            from: 0,
            rest: None,
            generation: store.generation,
            state: Mutex::default(),
            changed: Condvar::new(),
            dropped: AtomicBool::new(false),
            queued: AtomicBool::new(queued),
        })
    }

    /// Fetches blocks that follow each other with one request. It ends at the
    /// first that isn't needed any more, or that got a request of its own.
    fn fetch_run(&self, run: &[(u64, Arc<Fetch>)], len: u64) -> Result<(), Failure> {
        let mut done = 0;
        let result = self.download_run(run, len, &mut done);
        if let Err(e) = &result {
            for (index, fetch) in &run[done..] {
                self.ended(*index, fetch, Err(e.clone()));
            }
        }
        result
    }

    fn download_run(&self, run: &[(u64, Arc<Fetch>)], len: u64, done: &mut usize) -> Result<(), Failure> {
        let (Some((first, fetch)), Some((last, _))) = (run.first(), run.last()) else { return Ok(()) };
        let (start, end) = (first * BLOCK, ((last + 1) * BLOCK).min(len) - 1);
        let resolved = self.resolved.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let wanted = || !fetch.dropped.load(Ordering::Relaxed);
        // Playback can get to the first two while this waits (see `queue`).
        let need = || wanted().then(|| if self.reading(*first) || self.reading(first + 1) { Need::Now } else { Need::Far });
        let mut answer = match self.ask(resolved.as_deref().unwrap_or(&self.url), start, end, &need) {
            // As in `download`.
            Err(_) if resolved.is_some() && wanted() => {
                *self.resolved.lock().unwrap_or_else(|e| e.into_inner()) = None;
                self.ask(&self.url, start, end, &need)?
            }
            other => other?,
        };
        let mut buffer = vec![0u8; STEP];
        for (i, (index, fetch)) in run.iter().enumerate() {
            // This one and the next: libVLC may be about to read on into it.
            for (_, near) in run.iter().skip(i).take(2) {
                near.queued.store(false, Ordering::Relaxed);
            }
            let size = (((index + 1) * BLOCK).min(len) - index * BLOCK) as usize;
            self.receive(&mut answer, size, size, &mut buffer, fetch)?;
            self.ended(*index, fetch, Ok(()));
            *done = i + 1;
        }
        Ok(())
    }

    /// When each keyframe is shown and where it is, sorted by both; empty if
    /// that can't be read. Looked up in the background the first time.
    fn keyframes(self: &Arc<Self>) -> &[(i64, u64)] {
        if self.store().since.elapsed() > SETTLED && !self.keyframes_asked.swap(true, Ordering::Relaxed) {
            let me = Arc::clone(self);
            let _ = thread::Builder::new().name("webcache-index".into()).spawn(move || {
                let index = crate::container::index_video_uri_for(&me.url, Arc::new(|| Some(Need::Soon))).unwrap_or_default();
                let mut frames: Vec<(i64, u64)> = Vec::new();
                for k in index.video_tracks.first().map_or(&[][..], |t| &t.keyframes) {
                    if frames.last().is_none_or(|(ms, offset)| k.pts_ms > *ms && k.offset > *offset) {
                        frames.push((k.pts_ms, k.offset));
                    }
                }
                let _ = me.keyframes.set(frames);
            });
        }
        self.keyframes.get().map_or(&[], |f| f)
    }

    fn download(&self, index: u64, fetch: &Fetch) -> Result<(), Failure> {
        let start = index * BLOCK;
        let known_len = match &*self.info.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(Ok(info)) => Some(info.len),
            _ => None,
        };
        if known_len.is_some_and(|len| start + fetch.from as u64 >= len) {
            return Err(Failure::Other("past the end".into()));
        }
        let end = match &fetch.rest {
            Some(rest) => start + rest.from as u64,
            None => known_len.map_or(start + BLOCK, |len| (start + BLOCK).min(len)),
        } - 1;
        let start = start + fetch.from as u64;
        let resolved = self.resolved.lock().unwrap_or_else(|e| e.into_inner()).clone();
        match self.request(resolved.as_deref().unwrap_or(&self.url), start, end, fetch) {
            // Once more, from the original address: a connection can drop,
            // and a redirect's target can expire (often as a 403 or 410).
            Err(e) if !fetch.dropped.load(Ordering::Relaxed) && (resolved.is_some() || !matches!(e, Failure::NoRanges(_) | Failure::Refused | Failure::Busy)) => {
                *self.resolved.lock().unwrap_or_else(|e| e.into_inner()) = None;
                self.request(&self.url, start, end, fetch)
            }
            other => other,
        }
    }

    /// Adds bytes `start..=end` (fewer at the end of the file) to `fetch`,
    /// after those it has, in as many requests as the server needs: some
    /// answer a range only in part.
    fn request(&self, url: &str, start: u64, end: u64, fetch: &Fetch) -> Result<(), Failure> {
        let got = || fetch.state.lock().unwrap_or_else(|e| e.into_inner()).bytes.len() as u64;
        let mut url = url.to_string();
        while start + got() <= end {
            let from = start + got();
            let total = self.request_part(&url, from, end, fetch)?;
            if start + got() == from {
                return Err(Failure::Other("empty answer".into()));
            }
            if let Some(landed) = self.resolved.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                url = landed;
            }
            if start + got() >= total {
                break;
            }
        }
        Ok(())
    }

    /// One range request, adding the bytes it gives (from `from`) to `fetch`
    /// as they come. Returns the file's size.
    fn request_part(&self, url: &str, from: u64, end: u64, fetch: &Fetch) -> Result<u64, Failure> {
        let mut answer = self.ask(url, from, end, &|| {
            let wanted = !fetch.dropped.load(Ordering::Relaxed);
            wanted.then(|| if self.reading(from / BLOCK) { Need::Now } else { Need::Soon })
        })?;
        let answered = Instant::now();
        let size = answer.size;
        self.receive(&mut answer, size, (end - from + 1) as usize, &mut vec![0u8; STEP], fetch)?;
        if size as u64 == BLOCK {
            let depth = 1 + answer.latency.as_micros() / answered.elapsed().as_micros().max(1);
            self.depth.store(depth.min(AHEAD.into()) as u64, Ordering::Relaxed);
        }
        Ok(answer.total)
    }

    /// Asks the server for bytes `from..=end`: its answer, and how many of
    /// those and of the whole file there are. `need`: see [`crate::web::turn`].
    fn ask(&self, url: &str, from: u64, end: u64, need: &dyn Fn() -> Option<Need>) -> Result<Answer, Failure> {
        if !crate::web::turn(url, need) {
            return Err(Failure::Other("no longer needed".into()));
        }
        let asked = Instant::now();
        let response = client()
            .map_err(Failure::Other)?
            .get(url)
            .header(reqwest::header::RANGE, format!("bytes={from}-{end}"))
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .send()
            .map_err(|e| match () {
                () if e.is_timeout() => Failure::Silent,
                () if failed_with(&e, std::io::ErrorKind::ConnectionRefused) => Failure::Refused,
                () if failed_with(&e, std::io::ErrorKind::ConnectionReset) => Failure::Reset,
                () => Failure::Other(e.to_string()),
            })?;
        let status = response.status();
        if status != reqwest::StatusCode::PARTIAL_CONTENT {
            // `200 OK` (no ranges) or a 4xx is the server's answer, not a
            // passing hiccup: libVLC gets it as is. Except "too many
            // requests" and a timeout, which pass.
            let passing = [reqwest::StatusCode::TOO_MANY_REQUESTS, reqwest::StatusCode::REQUEST_TIMEOUT].contains(&status);
            return Err(if !passing && (status.is_success() || status.is_client_error()) {
                Failure::NoRanges(format!("no range answer ({status})"))
            } else {
                Failure::Busy
            });
        }
        let (got_from, got_to, total) = response
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(crate::container::source::parse_content_range)
            .ok_or_else(|| Failure::NoRanges("unusable Content-Range".into()))?;
        let total = total.ok_or_else(|| Failure::NoRanges("unknown size".into()))?;
        if got_from != from || total == 0 || from >= total || got_to < got_from {
            return Err(Failure::NoRanges(format!("asked for {from}-{end}, got {got_from}-{got_to}/{total}")));
        }
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream")
            .to_string();
        if response.url().as_str() != url {
            *self.resolved.lock().unwrap_or_else(|e| e.into_inner()) = Some(response.url().to_string());
        }
        {
            let mut info = self.info.lock().unwrap_or_else(|e| e.into_inner());
            if !matches!(&*info, Some(Ok(_))) {
                *info = Some(Ok(Info { len: total, content_type }));
            }
        }
        let size = (got_to.min(end).min(total - 1) - from + 1) as usize;
        Ok(Answer { response, size, total, latency: asked.elapsed() })
    }

    /// Adds the next `n` bytes of an answer to `fetch` as they come. `room`:
    /// how many it may still get.
    fn receive(&self, answer: &mut Answer, n: usize, room: usize, buffer: &mut [u8], fetch: &Fetch) -> Result<(), Failure> {
        let mut got = 0;
        while got < n {
            let most = buffer.len().min(n - got);
            let read = answer.response.read(&mut buffer[..most]).map_err(|e| Failure::Other(e.to_string()))?;
            // Leaving here closes the connection, so the rest isn't sent.
            if fetch.dropped.load(Ordering::Relaxed) {
                return Err(Failure::Other("no longer needed".into()));
            }
            if read == 0 {
                return Err(Failure::Other(format!("got {got} of {n} bytes")));
            }
            got += read;
            *self.lost() = None;
            *self.denied() = None;
            let mut state = fetch.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.bytes.capacity() == 0 {
                state.bytes.reserve_exact(room);
            }
            state.bytes.extend_from_slice(&buffer[..read]);
            fetch.changed.notify_all();
        }
        Ok(())
    }
}

fn failed_with(error: &reqwest::Error, kind: std::io::ErrorKind) -> bool {
    let causes = std::iter::successors(std::error::Error::source(error), |e| e.source());
    causes.filter_map(|e| e.downcast_ref::<std::io::Error>()).any(|e| e.kind() == kind)
}

fn client() -> Result<&'static reqwest::blocking::Client, String> {
    static CLIENT: OnceLock<Option<reqwest::blocking::Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            if rustls::crypto::CryptoProvider::get_default().is_none() {
                let _ = rustls::crypto::ring::default_provider().install_default();
            }
            reqwest::blocking::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(30))
                .pool_idle_timeout(Duration::from_secs(90))
                // Cookies a redirect sets, as libVLC keeps them.
                .cookie_store(true)
                // Servers that check it expect a player's.
                .user_agent(crate::container::source::PLAYER_AGENT)
                .build()
                .ok()
        })
        .as_ref()
        .ok_or_else(|| "could not start the HTTP client".to_string())
}

/// What libVLC asked for.
struct Request {
    head: bool,
    /// The address's first part, which must be the server's.
    token: String,
    id: u64,
    host: Option<String>,
    range: Option<(u64, Option<u64>)>,
    /// Credentials libVLC sends after asking for them, for a server that
    /// wanted a login (see [`pass_through`]).
    authorization: Option<String>,
}

fn read_request(reader: &mut impl BufRead) -> Option<Request> {
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?;
    let path = parts.next()?;
    let mut parts = path.strip_prefix('/')?.split('/');
    let token = parts.next()?.to_string();
    let id = parts.next()?.parse().ok()?;
    let (mut range, mut host, mut authorization) = (None, None, None);
    // Headers are short; a request with too many is not libVLC's.
    for _ in 0..64 {
        let mut header = String::new();
        if reader.read_line(&mut header).ok()? == 0 {
            return None;
        }
        let header = header.trim_end();
        if header.is_empty() {
            return Some(Request { head: method.eq_ignore_ascii_case("HEAD"), token, id, host, range, authorization });
        }
        if let Some((name, value)) = header.split_once(':') {
            let name = name.trim();
            if name.eq_ignore_ascii_case("range") {
                range = parse_range(value);
            } else if name.eq_ignore_ascii_case("host") {
                host = Some(value.trim().to_string());
            } else if name.eq_ignore_ascii_case("authorization") {
                authorization = Some(value.trim().to_string());
            }
        }
    }
    None
}

/// `bytes=10-` as `(10, None)`, `bytes=10-20` as `(10, Some(20))`.
fn parse_range(value: &str) -> Option<(u64, Option<u64>)> {
    let spec = value.trim().strip_prefix("bytes=")?;
    // Only the first range of a list; libVLC asks for one.
    let (a, b) = spec.split(',').next()?.split_once('-')?;
    let b = b.trim();
    Some((a.trim().parse().ok()?, if b.is_empty() { None } else { Some(b.parse().ok()?) }))
}

fn serve(stream: TcpStream) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let Ok(read_half) = stream.try_clone() else { return };
    let mut reader = BufReader::new(read_half);
    let mut out = stream;
    // One request per connection: libVLC opens a new one for each seek anyway.
    let Some(req) = read_request(&mut reader) else { return };
    let Some(server) = server() else { return };
    // Only for libVLC, not a web page that got 127.0.0.1 under another name.
    let local = format!("127.0.0.1:{}", server.port);
    if req.host.as_deref() != Some(local.as_str()) {
        let _ = out.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    }
    // And only at the addresses it was given: another program (or user) on
    // this machine can't guess them.
    let remote = (req.token == server.token)
        .then(|| server.sources.lock().unwrap_or_else(|e| e.into_inner()).get(&req.id).cloned())
        .flatten();
    let Some(remote) = remote else {
        let _ = out.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    };
    if remote.follow {
        return send_on(&mut out, &remote.url);
    }
    let place = Reader::new(&remote);
    place.at(0);
    match remote.info() {
        Ok(info) => serve_cached(&mut out, &place, &info, &req),
        // There's no answer to pass on.
        Err(Failure::Silent | Failure::Refused) => {
            let _ = out.write_all(b"HTTP/1.1 504 Gateway Timeout\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
        Err(_) => pass_through(&mut out, &remote, &req),
    }
}

/// What the seek bar shows of a web video.
#[derive(serde::Serialize, Debug, PartialEq)]
pub struct Kept {
    /// The parts in memory, from and to in ms: a skip into them needs no download.
    pub(crate) parts: Vec<(i64, i64)>,
    /// Whether playback is held up by a download.
    pub(crate) waiting: bool,
}

/// What's kept of the video at `uri`, `length` ms long; `None` if it isn't
/// played through the cache.
pub fn kept(uri: &str, length: i64) -> Option<Kept> {
    let server = SERVER.get()?.as_ref()?;
    let remote = server.sources.lock().unwrap_or_else(|e| e.into_inner()).values().find(|s| s.url == uri && !s.follow).cloned()?;
    let len = match &*remote.info.lock().unwrap_or_else(|e| e.into_inner()) {
        Some(Ok(info)) => info.len,
        // Not known yet, so nothing of it is here; or not cached.
        None if !remote.store().readers.is_empty() => 0,
        _ => return None,
    };
    let mut ranges: Vec<(u64, u64)> = {
        let store = remote.store();
        store
            .blocks
            .iter()
            .map(|(&index, (block, _))| {
                let from = index * BLOCK + block.from as u64;
                let to = (from + block.bytes.len() as u64).min(len);
                (from, to)
            })
            .filter(|(from, to)| from < to)
            .collect()
    };
    ranges.sort_unstable_by_key(|&(from, _)| from);
    let mut merged: Vec<(u64, u64)> = Vec::new();
    for (from, to) in ranges {
        if let Some(last) = merged.last_mut()
            && from <= last.1
        {
            last.1 = last.1.max(to);
        } else {
            merged.push((from, to));
        }
    }
    let frames = remote.keyframes();
    let parts = merged.into_iter().filter_map(|(from, to)| shown(from, to, len, length, frames)).collect();
    let waiting = remote.store().waiting > 0;
    Some(Kept { parts, waiting })
}

/// The part of a video, in ms, that bytes `from..to` of its `len` hold
/// whole. Without its keyframes, taken as evenly spread over the file.
fn shown(from: u64, to: u64, len: u64, length: i64, keyframes: &[(i64, u64)]) -> Option<(i64, i64)> {
    if len == 0 || length <= 0 {
        return None;
    }
    let even = |at: u64, (ms, offset): (i64, u64), (next_ms, next): (i64, u64)| ms + ((next_ms - ms) as f64 * (at - offset) as f64 / (next - offset).max(1) as f64) as i64;
    let (start, end) = ((0, 0), (length, len));
    if keyframes.is_empty() {
        return Some((even(from, start, end), even(to, start, end)));
    }
    // It can only be shown from a keyframe on.
    let a = if from == 0 { 0 } else { keyframes.get(keyframes.partition_point(|k| k.1 < from)).map_or(length, |k| k.0) };
    let next = keyframes.partition_point(|k| k.1 <= to);
    let before = if next == 0 { start } else { keyframes[next - 1] };
    let b = if to >= len { length } else { even(to, before, keyframes.get(next).copied().unwrap_or(end)) };
    (a < b).then_some((a, b))
}

/// What's kept of the video playing, for the seek bar; `null` for others.
#[tauri::command]
pub(crate) async fn player_kept(player: super::Player) -> Result<Option<Kept>, String> {
    super::off_main(player, |core| {
        let uri = core.current_uri()?;
        let length = core.engine.length();
        kept(&uri, length).or_else(|| crate::extensions::torrent::kept(&uri, length))
    })
    .await
}

/// Whether libVLC closed its connection (a seek, or it stopped). That's an
/// error if it hadn't read all it was sent.
fn gone(out: &TcpStream) -> bool {
    use std::io::ErrorKind::{Interrupted, TimedOut, WouldBlock};
    let _ = out.set_read_timeout(Some(Duration::from_millis(1)));
    out.peek(&mut [0]).map_or_else(|e| ![Interrupted, TimedOut, WouldBlock].contains(&e.kind()), |n| n == 0)
}

/// Sends the bytes from `pos` up to `end` (inclusive) of a block as they come
/// in, moving `pos` along. `Ok(false)` if the server's answer ended early, an
/// error only if libVLC closed the connection.
fn send_coming(
    out: &mut TcpStream,
    fetch: &Fetch,
    block_start: u64,
    request_start: u64,
    pos: &mut u64,
    end: u64,
    waiting: &mut Option<Waiting<'_>>,
) -> std::io::Result<bool> {
    let base = block_start + fetch.from as u64;
    let mut state = fetch.state.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let at = (*pos - base) as usize;
        let bytes = match &state.end {
            Some(Err(_)) if state.bytes.len() <= at => return Ok(false),
            Some(Ok(block)) => &block.bytes[..],
            _ => &state.bytes[..],
        };
        let to = (bytes.len() as u64).min(end - base + 1) as usize;
        if at < to {
            let chunk = bytes[at..to.min(at + 4 * STEP)].to_vec();
            drop(state);
            out.write_all(&chunk)?;
            *pos += chunk.len() as u64;
            if *pos - request_start >= ENOUGH_SENT {
                waiting.take();
            }
            state = fetch.state.lock().unwrap_or_else(|e| e.into_inner());
        } else if *pos > end || state.end.is_some() {
            return Ok(true);
        } else {
            let (back, waited) = fetch.changed.wait_timeout(state, CHECK).unwrap_or_else(|e| e.into_inner());
            state = back;
            if waited.timed_out() && gone(out) {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
        }
    }
}

fn serve_cached(out: &mut TcpStream, place: &Reader, info: &Info, req: &Request) {
    let len = info.len;
    let (start, end, status) = match req.range {
        Some((a, _)) if a >= len => {
            let _ = write!(out, "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{len}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            return;
        }
        Some((a, b)) => (a, b.unwrap_or(len - 1).min(len - 1), "206 Partial Content"),
        None => (0, len - 1, "200 OK"),
    };
    if end < start {
        let _ = write!(out, "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{len}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    }
    let range = if req.range.is_some() { format!("Content-Range: bytes {start}-{end}/{len}\r\n") } else { String::new() };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\n{range}Connection: close\r\n\r\n",
        info.content_type,
        end - start + 1
    );
    if out.write_all(head.as_bytes()).is_err() || req.head {
        return;
    }
    let remote = &place.remote;
    place.begin(start / BLOCK);
    let mut pos = start;
    // Tried again for a while: the connection to libVLC already promised the
    // bytes, and closing it early reads as the end.
    const FIRST_WAIT: Duration = Duration::from_millis(500);
    let (mut wait, mut last, mut noes) = (FIRST_WAIT, Instant::now(), 0);
    while pos <= end {
        let index = pos / BLOCK;
        let block_start = index * BLOCK;
        let block_end = end.min(block_start + BLOCK - 1);
        place.at(index);
        let before = pos;
        let from = (pos - block_start) as usize;
        // libVLC connects again when it's told of the end this way.
        let here = || remote.store().blocks.get(&index).is_some_and(|(block, _)| block.from <= from);
        if remote.lost().is_some_and(|at| at.elapsed() < GONE) && !here() {
            return;
        }
        let mut failure = None;
        let sent = match remote.piece(index, from) {
            Piece::Here(block) => {
                let from = (pos - block_start) as usize - block.from;
                let to = block.bytes.len().min((block_end - block_start + 1) as usize - block.from);
                // Ahead of what's needed now, once it's here, so it doesn't
                // share the bandwidth with them.
                remote.read_on(index, len, place.ahead(false));
                pos += (to.max(from) - from) as u64;
                if from >= to { Ok(false) } else { out.write_all(&block.bytes[from..to]).map(|()| true) }
            }
            Piece::Coming(fetch) => {
                // Waiting until enough bytes have reached libVLC to resume playback.
                let mut waiting = (pos - start < ENOUGH_SENT).then(|| Waiting::new(remote));
                let sent = send_coming(out, &fetch, block_start, start, &mut pos, block_end, &mut waiting);
                failure = fetch.state.lock().unwrap_or_else(|e| e.into_inner()).end.as_ref().and_then(|end| end.as_ref().err().cloned());
                sent
            }
        };
        match sent {
            // libVLC moved on (a seek) and closed the connection.
            Err(_) => return,
            Ok(true) if pos > block_end => {
                remote.read_on(index, len, place.ahead(true));
                (wait, last, noes) = (FIRST_WAIT, Instant::now(), 0);
            }
            Ok(_) => {
                if pos > before {
                    (wait, last, noes) = (FIRST_WAIT, Instant::now(), 0);
                }
                let lost = match failure {
                    Some(Failure::NoRanges(_)) => {
                        noes += 1;
                        noes >= NOES
                    }
                    Some(Failure::Refused | Failure::Reset) => last.elapsed() >= GONE,
                    _ => last.elapsed() >= PATIENCE,
                };
                if !lost {
                    thread::sleep(wait);
                    wait = (wait * 2).min(Duration::from_secs(4));
                }
                // It may have moved on meanwhile, which says nothing of the server.
                if gone(out) {
                    return;
                }
                if lost {
                    *remote.lost() = Some(Instant::now());
                    return;
                }
            }
        }
    }
}

/// Sends libVLC on to where `url` ends up. Asked anew each time, since such
/// addresses expire; and on a failure libVLC gets `url` itself, to report it.
fn send_on(out: &mut TcpStream, url: &str) {
    // Not a HEAD request: some of the counting services refuse those. The
    // answer is dropped once its headers are here.
    let landed = client().ok().and_then(|c| c.get(url).timeout(Duration::from_secs(15)).send().ok()).filter(|r| r.status().is_success()).map(|r| r.url().to_string());
    let to = landed.as_deref().unwrap_or(url);
    let _ = write!(out, "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
}

/// For a server without range requests: hands its answer over unchanged.
fn pass_through(out: &mut TcpStream, remote: &Remote, req: &Request) {
    let Ok(client) = client() else { return };
    let url = &remote.url;
    let mut request = if req.head { client.head(url) } else { client.get(url) };
    if let Some((a, b)) = req.range {
        request = request.header(reqwest::header::RANGE, format!("bytes={a}-{}", b.map(|b| b.to_string()).unwrap_or_default()));
    }
    if let Some(auth) = &req.authorization {
        request = request.header(reqwest::header::AUTHORIZATION, auth);
    }
    let Ok(mut response) = request.send() else {
        let _ = out.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    };
    let mut head = format!("HTTP/1.1 {}\r\n", response.status());
    for name in [
        reqwest::header::CONTENT_TYPE,
        reqwest::header::CONTENT_LENGTH,
        reqwest::header::CONTENT_RANGE,
        reqwest::header::ACCEPT_RANGES,
        // So libVLC can ask for a login.
        reqwest::header::WWW_AUTHENTICATE,
    ] {
        for v in response.headers().get_all(&name).iter().filter_map(|v| v.to_str().ok()) {
            head.push_str(&format!("{name}: {v}\r\n"));
        }
    }
    head.push_str("Connection: close\r\n\r\n");
    if out.write_all(head.as_bytes()).is_err() || req.head {
        return;
    }
    let mut buffer = vec![0u8; STEP];
    loop {
        match response.read(&mut buffer) {
            Ok(0) => return,
            Ok(n) if out.write_all(&buffer[..n]).is_err() => return,
            Ok(_) => {}
            Err(_) => {
                *remote.lost() = Some(Instant::now());
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::container::source::tests::serve as serve_upstream;

    fn get(url: &str, range: Option<&str>) -> (String, Vec<u8>) {
        let rest = url.strip_prefix("http://").unwrap();
        let (host, path) = rest.split_once('/').unwrap();
        let mut s = TcpStream::connect(host).unwrap();
        let range = range.map(|r| format!("Range: {r}\r\n")).unwrap_or_default();
        write!(s, "GET /{path} HTTP/1.1\r\nHost: {host}\r\n{range}\r\n").unwrap();
        let mut all = Vec::new();
        s.read_to_end(&mut all).unwrap();
        let split = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (String::from_utf8_lossy(&all[..split]).into_owned(), all[split + 4..].to_vec())
    }

    #[test]
    fn only_video_files_on_the_web_are_cached() {
        assert!(wrap("https://example.com/a/Movie%20(2024).mkv?token=1").unwrap().ends_with("/Movie%20(2024).mkv"));
        assert!(wrap("https://example.com/live/index.m3u8").is_none());
        assert!(wrap("https://example.com/stream").is_none());
        assert!(wrap("https://example.com/").is_none());
        assert!(wrap("https://me:secret@example.com/a.mkv").is_none());
        assert!(wrap("rtsp://example.com/a.mp4").is_none());
        assert!(wrap(r"C:\videos\a.mkv").is_none());
    }

    #[test]
    fn serves_ranges_from_blocks_and_reads_back_without_refetching() {
        let data: Vec<u8> = (0..(BLOCK as usize * 2 + 4321)).map(|i| (i * 13 % 251) as u8).collect();
        let upstream = serve_upstream(data.clone(), true).replace("video.mp4", "film.mkv");
        let local = wrap(&upstream).unwrap();
        assert!(local.starts_with("http://127.0.0.1:"));

        let (head, body) = get(&local, Some("bytes=0-"));
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        assert!(head.contains(&format!("Content-Range: bytes 0-{}/{}", data.len() - 1, data.len())), "{head}");
        assert_eq!(body, data);

        // Across a block boundary, then from a point to the end.
        let a = BLOCK as usize - 10;
        let (_, body) = get(&local, Some(&format!("bytes={a}-{}", a + 99)));
        assert_eq!(body, &data[a..a + 100]);
        let (_, body) = get(&local, Some("bytes=5000-"));
        assert_eq!(body, &data[5000..]);

        let (head, _) = get(&local, Some(&format!("bytes={}-", data.len())));
        assert!(head.starts_with("HTTP/1.1 416"), "{head}");
        let (head, body) = get(&local, None);
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert_eq!(body.len(), data.len());
    }

    /// Each request's first and last byte, and how many bytes were sent.
    type Asked = Arc<Mutex<Vec<(u64, u64, u64)>>>;

    /// Serves `data` slowly (64 KB every 20 ms). Returns its address, and
    /// what was asked of it.
    fn serve_slowly(data: Vec<u8>) -> (String, Asked) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/slow.mkv", listener.local_addr().unwrap());
        let (data, asked) = (Arc::new(data), Asked::default());
        let log = Arc::clone(&asked);
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let (data, log) = (Arc::clone(&data), Arc::clone(&log));
                thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    loop {
                        let mut range = None;
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                return;
                            }
                            if line == "\r\n" {
                                break;
                            }
                            if let Some((name, value)) = line.split_once(':')
                                && name.eq_ignore_ascii_case("range")
                            {
                                range = parse_range(value);
                            }
                        }
                        let (from, to) = range.unwrap();
                        let to = to.unwrap().min(data.len() as u64 - 1);
                        let nth = {
                            let mut log = log.lock().unwrap();
                            log.push((from, to, 0));
                            log.len() - 1
                        };
                        let head = format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {from}-{to}/{}\r\n\r\n", to - from + 1, data.len());
                        if stream.write_all(head.as_bytes()).is_err() {
                            return;
                        }
                        for part in data[from as usize..=to as usize].chunks(64 * 1024) {
                            thread::sleep(Duration::from_millis(20));
                            if stream.write_all(part).is_err() {
                                return;
                            }
                            log.lock().unwrap()[nth].2 += part.len() as u64;
                        }
                    }
                });
            }
        });
        (url, asked)
    }

    #[test]
    fn a_film_and_its_skips_take_few_requests() {
        // Servers were seen to refuse an address for an hour after 300 in a minute.
        let blocks = 4 * FAR;
        let (url, asked) = serve_counting(blocks * BLOCK);
        let local = wrap(&url).unwrap();
        let (host, path) = local.strip_prefix("http://").unwrap().split_once('/').unwrap();
        for skip in 0..3 {
            let from = skip * (FAR + 10);
            let mut s = TcpStream::connect(host).unwrap();
            write!(s, "GET /{path} HTTP/1.1\r\nHost: {host}\r\nRange: bytes={}-\r\n\r\n", from * BLOCK).unwrap();
            std::io::copy(&mut (&mut s).take(BLOCK), &mut std::io::sink()).unwrap();
            let end = Instant::now() + Duration::from_secs(20);
            while kept(&url, blocks as i64 * 1000).is_none_or(|k| k.parts.iter().all(|p| p.1 < (from + FAR) as i64 * 1000)) {
                assert!(Instant::now() < end, "{:?}", kept(&url, blocks as i64 * 1000));
                thread::sleep(Duration::from_millis(20));
            }
        }
        let asked = asked.load(Ordering::Relaxed);
        assert!(asked < 60, "{asked} requests");
    }

    /// A server of a file of `len` zeros, and how often it was asked.
    fn serve_counting(len: u64) -> (String, Arc<AtomicU64>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/a/1/counted.mkv", listener.local_addr().unwrap());
        let asked = Arc::new(AtomicU64::new(0));
        let count = Arc::clone(&asked);
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let count = Arc::clone(&count);
                thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    while let Some(req) = read_request(&mut reader) {
                        count.fetch_add(1, Ordering::Relaxed);
                        let (from, to) = req.range.unwrap();
                        let to = to.unwrap_or(len - 1).min(len - 1);
                        let head = format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {from}-{to}/{len}\r\n\r\n", to - from + 1);
                        let sent = stream.write_all(head.as_bytes()).and_then(|()| std::io::copy(&mut std::io::repeat(0).take(to - from + 1), &mut stream).map(drop));
                        if sent.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        (url, asked)
    }

    fn some_bytes(blocks: u64) -> Vec<u8> {
        (0..blocks * BLOCK).map(|i| (i * 17 % 251) as u8).collect()
    }

    #[test]
    fn bytes_are_passed_on_as_they_come() {
        let data = some_bytes(1);
        let (url, asked) = serve_slowly(data.clone());
        let (_, body) = get(&wrap(&url).unwrap(), Some("bytes=0-999"));
        assert_eq!(body, &data[..1000]);
        let sent: u64 = asked.lock().unwrap().iter().map(|a| a.2).sum();
        assert!(sent < BLOCK / 2, "waited for {sent} bytes");
    }

    #[test]
    fn a_seek_starts_where_it_lands_and_the_rest_is_fetched_once() {
        let data = some_bytes(1);
        let (url, asked) = serve_slowly(data.clone());
        let remote = Arc::new(Remote::new(&url));
        *remote.info.lock().unwrap() = Some(Ok(Info { len: BLOCK, content_type: String::new() }));
        let read = |from: usize| match remote.piece(0, from) {
            Piece::Here(block) => block,
            Piece::Coming(fetch) => {
                let mut state = fetch.state.lock().unwrap();
                while state.end.is_none() {
                    state = fetch.changed.wait(state).unwrap();
                }
                state.end.clone().unwrap().unwrap()
            }
        };
        let end = read(BLOCK as usize / 2 + 10);
        assert_eq!((end.from, &end.bytes[..]), (BLOCK as usize / 2, &data[BLOCK as usize / 2..]));
        let whole = read(5);
        assert_eq!((whole.from, &whole.bytes[..]), (0, &data[..]));
        assert!(matches!(remote.piece(0, 0), Piece::Here(_)));
        let ranges: Vec<_> = asked.lock().unwrap().iter().map(|a| (a.0, a.1)).collect();
        assert_eq!(ranges, [(BLOCK / 2, BLOCK - 1), (0, BLOCK / 2 - 1)]);
    }

    #[test]
    fn a_playing_videos_ends_are_read_without_the_rest() {
        let data = some_bytes(3);
        let (url, asked) = serve_slowly(data.clone());
        assert_eq!(ends(&url, 1000), None);
        get(&wrap(&url).unwrap(), Some(&format!("bytes=0-{}", BLOCK - 1)));
        let (len, [first, last]) = ends(&url, 1000).unwrap();
        assert_eq!((len, &first[..], &last[..]), (data.len() as u64, &data[..1000], &data[data.len() - 1000..]));
        let asked = asked.lock().unwrap().clone();
        assert_eq!(asked.iter().filter(|a| a.0 == 0).count(), 1, "{asked:?}");
        assert_eq!(ends(&url, len + 1), None);
    }

    #[test]
    fn whats_here_is_read_without_asking_for_more() {
        use crate::container::cut::Input;
        use std::io::{Seek, SeekFrom};
        let data = some_bytes(3);
        let (url, asked) = serve_slowly(data.clone());
        assert!(Here::open(&url).is_none());
        get(&wrap(&url).unwrap(), Some(&format!("bytes=0-{}", BLOCK - 1)));
        let mut here = Here::open(&url).unwrap();
        let before = asked.lock().unwrap().len();
        here.only_here(true);
        let mut bytes = [0; 500];
        here.read_exact(&mut bytes).unwrap();
        assert_eq!(bytes, data[..500]);
        // Past what's here: not fetched, until it may be. Then just once.
        let far = 2 * BLOCK + 10;
        here.seek(SeekFrom::Start(far)).unwrap();
        here.remote.forget();
        assert!(here.read_exact(&mut bytes).is_err());
        assert!(asked.lock().unwrap().len() <= before + 2, "{:?}", asked.lock().unwrap());
        here.only_here(false);
        here.read_exact(&mut bytes).unwrap();
        assert_eq!(bytes, data[far as usize..far as usize + 500]);
        here.only_here(true);
        here.seek(SeekFrom::Start(far)).unwrap();
        here.read_exact(&mut bytes).unwrap();
        assert!(here.remote.store().readers.is_empty());
    }

    #[test]
    fn a_seek_ends_the_reading_ahead_at_the_old_place() {
        let data = some_bytes(20);
        let (url, asked) = serve_slowly(data.clone());
        let local = wrap(&url).unwrap();
        let (host, path) = local.strip_prefix("http://").unwrap().split_once('/').unwrap();
        let mut old = TcpStream::connect(host).unwrap();
        write!(old, "GET /{path} HTTP/1.1\r\nHost: {host}\r\nRange: bytes=0-\r\n\r\n").unwrap();
        old.read_exact(&mut vec![0; BLOCK as usize + 100_000]).unwrap();
        drop(old);
        let at = BLOCK as usize * 12;
        let (_, body) = get(&local, Some(&format!("bytes={at}-{}", at + BLOCK as usize - 1)));
        assert_eq!(body, &data[at..at + BLOCK as usize]);
        thread::sleep(Duration::from_millis(300));
        let asked = asked.lock().unwrap().clone();
        let ahead: Vec<_> = asked.iter().filter(|a| (BLOCK..9 * BLOCK).contains(&a.0)).collect();
        assert!(!ahead.is_empty() && ahead.iter().all(|a| a.2 < BLOCK), "{asked:?}");
        // Going back still gets the right bytes.
        let at = BLOCK as usize * 3 + 77;
        let (_, body) = get(&local, Some(&format!("bytes={at}-{}", at + 200_000)));
        assert_eq!(body, &data[at..=at + 200_000]);
    }

    #[test]
    fn a_server_without_ranges_is_passed_through() {
        let data = vec![7u8; 10_000];
        let upstream = serve_upstream(data.clone(), false).replace("video.mp4", "clip.mp4");
        let local = wrap(&upstream).unwrap();
        let (head, body) = get(&local, Some("bytes=0-"));
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert_eq!(body, data);
    }

    #[test]
    fn the_same_video_keeps_its_cache_and_shows_its_own_address() {
        let a = wrap("https://example.com/same.mkv").unwrap();
        assert_eq!(wrap("https://example.com/same.mkv").unwrap(), a);
        assert_ne!(wrap("https://example.com/other.mkv").unwrap(), a);
        assert_eq!(original(&a).as_deref(), Some("https://example.com/same.mkv"));
        assert_eq!(original("https://example.com/same.mkv"), None);
    }

    #[test]
    fn a_server_that_answers_ranges_in_parts_is_cached_whole() {
        let data: Vec<u8> = (0..(BLOCK as usize + 999)).map(|i| (i * 7 % 253) as u8).collect();
        let upstream = crate::container::source::tests::serve_capped(data.clone(), true, 300_000).replace("video.mp4", "capped.mkv");
        let (head, body) = get(&wrap(&upstream).unwrap(), Some("bytes=0-"));
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        assert_eq!(body, data);
    }

    #[test]
    fn an_expired_redirect_target_is_found_again_from_the_original_address() {
        use std::io::{BufRead, BufReader};
        // `/orig.mkv` redirects to `/s<n>`; once `n` moves on, the old target answers 403.
        let data: Vec<u8> = (0..(BLOCK as usize * 8)).map(|i| (i * 11 % 241) as u8).collect();
        let data = Arc::new(data);
        let target = Arc::new(AtomicU64::new(1));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        {
            let (data, target) = (Arc::clone(&data), Arc::clone(&target));
            thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let (data, target) = (Arc::clone(&data), Arc::clone(&target));
                    thread::spawn(move || {
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                return;
                            }
                            let path = line.split(' ').nth(1).unwrap_or("").to_string();
                            let mut range = (0, data.len() as u64 - 1);
                            loop {
                                let mut h = String::new();
                                if reader.read_line(&mut h).unwrap_or(0) == 0 {
                                    return;
                                }
                                let h = h.trim_end().to_ascii_lowercase();
                                if h.is_empty() {
                                    break;
                                }
                                if let Some((a, b)) = h.strip_prefix("range: bytes=").and_then(|v| v.split_once('-')) {
                                    range = (a.parse().unwrap(), b.parse::<u64>().unwrap_or(u64::MAX).min(data.len() as u64 - 1));
                                }
                            }
                            let now = target.load(Ordering::SeqCst);
                            let head = if path == "/orig.mkv" {
                                format!("HTTP/1.1 302 Found\r\nLocation: /s{now}\r\nContent-Length: 0\r\n\r\n")
                            } else if path != format!("/s{now}") {
                                "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n".to_string()
                            } else {
                                let (a, b) = range;
                                let head = format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {a}-{b}/{}\r\n\r\n",
                                    b - a + 1,
                                    data.len()
                                );
                                if stream.write_all(head.as_bytes()).is_err() || stream.write_all(&data[a as usize..=b as usize]).is_err() {
                                    return;
                                }
                                continue;
                            };
                            if stream.write_all(head.as_bytes()).is_err() {
                                return;
                            }
                        }
                    });
                }
            });
        }
        let local = wrap(&format!("http://{addr}/orig.mkv")).unwrap();
        let (_, body) = get(&local, Some("bytes=0-99"));
        assert_eq!(body, &data[..100]);

        // The target expires; a block not fetched yet is still had.
        target.store(2, Ordering::SeqCst);
        let at = BLOCK as usize * 7 + 5;
        let (head, body) = get(&local, Some(&format!("bytes={at}-{}", at + 99)));
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        assert_eq!(body, &data[at..at + 100]);
    }

    #[test]
    fn audio_is_sent_on_to_where_its_redirects_end() {
        // `/7/a.mp3` redirects to `/6/a.mp3` and so on; `/0/a.mp3` is the file.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                let mut header = String::new();
                while reader.read_line(&mut header).unwrap_or(0) > 2 {
                    header.clear();
                }
                let left: u32 = first.split('/').nth(1).unwrap().parse().unwrap();
                let head = match left {
                    0 => "200 OK\r\n".to_string(),
                    9 => "404 Not Found\r\n".to_string(),
                    n => format!("302 Found\r\nLocation: /{}/a.mp3\r\n", n - 1),
                };
                let _ = write!(stream, "HTTP/1.1 {head}Content-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        let url = format!("http://{addr}/7/a.mp3?from=feed");
        assert_eq!(wrap(&url), None);
        let local = follow(&url).unwrap();
        assert_eq!(original(&local), Some(url));
        let (head, _) = get(&local, Some("bytes=0-"));
        assert!(head.starts_with("HTTP/1.1 302") && head.contains(&format!("Location: http://{addr}/0/a.mp3\r\n")), "{head}");

        // One that can't be had goes to libVLC as it is.
        let gone = format!("http://{addr}/9/a.mp3");
        let (head, _) = get(&follow(&gone).unwrap(), None);
        assert!(head.contains(&format!("Location: {gone}\r\n")), "{head}");

        assert!(follow("https://example.com/a.mkv").is_none());
        assert!(follow("https://me:secret@example.com/a.mp3").is_none());
        assert!(follow(r"C:\music\a.mp3").is_none());
    }

    #[test]
    fn only_libvlc_on_this_machine_is_served() {
        let local = wrap(&serve_upstream(vec![1; 5000], true).replace("video.mp4", "host.mkv")).unwrap();
        let rest = local.strip_prefix("http://").unwrap();
        let (host, path) = rest.split_once('/').unwrap();
        let mut s = TcpStream::connect(host).unwrap();
        write!(
            s,
            "GET /{path} HTTP/1.1\r\nHost: attacker.example:{}\r\n\r\n",
            host.rsplit(':').next().unwrap()
        )
        .unwrap();
        let mut answer = String::new();
        s.read_to_string(&mut answer).unwrap();
        assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");

        // Nor at an address it wasn't given: the first part is random.
        let (token, rest) = path.split_once('/').unwrap();
        assert_eq!(token.len(), 32);
        let (head, _) = get(&format!("http://{host}/{}/{rest}", "0".repeat(32)), Some("bytes=0-"));
        assert!(head.starts_with("HTTP/1.1 404"), "{head}");
        let (head, _) = get(&local, Some("bytes=0-"));
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
    }

    #[test]
    fn what_comes_next_is_fetched_before_it_opens() {
        let url = serve_upstream(vec![5; BLOCK as usize * 4], true).replace("video.mp4", "next.mkv");
        prepare(&url);
        let kept = || {
            let sources = server().unwrap().sources.lock().unwrap();
            let store = sources.values().find(|s| s.url == url).unwrap().store.lock().unwrap();
            [0, 1, 2, 3].map(|i| store.blocks.contains_key(&i))
        };
        for _ in 0..500 {
            if kept() == [true, true, false, true] {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("{:?}", kept());
    }

    #[test]
    fn what_comes_next_is_fetched_and_kept_and_what_was_watched_goes_first() {
        let blocks = KEEP + 40;
        let upstream = serve_upstream(vec![5; (blocks * BLOCK) as usize], true).replace("video.mp4", "long.mkv");
        let local = wrap(&upstream).unwrap();
        let length = blocks as i64 * 1000;
        let parts = |what: &str, want: fn(&[(i64, i64)]) -> bool| {
            let end = Instant::now() + Duration::from_secs(20);
            loop {
                let kept = kept(&upstream, length).unwrap();
                if want(&kept.parts) {
                    return kept;
                }
                assert!(Instant::now() < end, "{what}: {kept:?}");
                thread::sleep(Duration::from_millis(20));
            }
        };
        // Like libVLC: a connection that stays open, read as it's needed.
        let rest = local.strip_prefix("http://").unwrap();
        let (host, path) = rest.split_once('/').unwrap();
        let mut s = TcpStream::connect(host).unwrap();
        write!(s, "GET /{path} HTTP/1.1\r\nHost: {host}\r\nRange: bytes=0-\r\n\r\n").unwrap();
        let mut read = |blocks: u64| std::io::copy(&mut (&mut s).take(blocks * BLOCK), &mut std::io::sink()).unwrap();
        read(1);
        let kept = parts("far ahead", |p| p.len() == 1 && p[0].0 == 0 && p[0].1 >= FAR as i64 * 1000);
        assert!(!kept.waiting);
        read(60);
        let kept = parts("further on", |p| {
            // Two requests at once bring it, so there's a gap at times.
            p.len() == 1 && p[0].1 >= (61 + (FAR - RUN) as i64) * 1000
        });
        // All of what's to come, and only the last of what was read.
        let (from, to) = kept.parts[0];
        assert_eq!(to - from, KEEP as i64 * 1000, "{kept:?}");
    }

    #[test]
    fn parts_kept_are_shown_where_their_keyframes_are() {
        // A quiet first half in a quarter of the file.
        let keyframes = [(0, 100), (10_000, 1_000), (20_000, 2_000), (30_000, 5_000)];
        let at = |from, to| shown(from, to, 8_000, 40_000, &keyframes);
        assert_eq!(at(0, 1_500), Some((0, 15_000)));
        assert_eq!(at(1_500, 3_500), Some((20_000, 25_000)));
        assert_eq!(at(2_100, 2_200), None, "starts after the only keyframe");
        assert_eq!(at(5_000, 8_000), Some((30_000, 40_000)));
        assert_eq!(shown(2_000, 4_000, 8_000, 40_000, &[]), Some((10_000, 20_000)));
        assert_eq!(shown(0, 10, 0, 40_000, &[]), None);
    }

    #[test]
    fn a_video_past_the_memory_limit_keeps_its_address() {
        let first = wrap(&serve_upstream(vec![3; 9000], true).replace("video.mp4", "first.mkv")).unwrap();
        for n in 0..SOURCES + 1 {
            wrap(&format!("https://example.com/later-{n}.mkv")).unwrap();
        }
        let (head, body) = get(&first, Some("bytes=10-"));
        assert!(head.starts_with("HTTP/1.1 206"), "{head}");
        assert_eq!(body, vec![3; 8990]);
    }

    #[test]
    fn a_link_that_expires_ends_the_film_once_what_is_kept_runs_out() {
        let data = some_bytes(12);
        let (expired, asked) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicU64::new(0)));
        let (over, count) = (Arc::clone(&expired), Arc::clone(&asked));
        let refuse = move || {
            over.load(Ordering::Relaxed).then(|| {
                count.fetch_add(1, Ordering::Relaxed);
                "403 Forbidden"
            })
        };
        let url = crate::container::source::tests::serve_unless(data.clone(), true, usize::MAX, refuse).replace("video.mp4", "expires.mkv");
        let local = wrap(&url).unwrap();
        let block = |n: u64| get(&local, Some(&format!("bytes={}-{}", n * BLOCK, (n + 1) * BLOCK - 1))).1;
        let same = |n: u64, got: Vec<u8>| got == data[(n * BLOCK) as usize..((n + 1) * BLOCK) as usize];
        // One that's being read isn't forgotten for the videos of other tests.
        let remote = server().unwrap().sources.lock().unwrap().values().find(|s| s.url == url).cloned().unwrap();
        let reader = Reader::new(&remote);
        reader.at(0);
        assert!(same(0, block(0)));
        expired.store(true, Ordering::Relaxed);

        // Fetching ahead fails, which neither ends it nor goes on and on.
        for _ in 0..30 {
            assert!(same(0, block(0)));
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!lost(&url));
        let ahead = asked.load(Ordering::Relaxed);
        assert!(ahead <= AHEAD, "{ahead} requests ahead");

        // libVLC leaving while the server is asked again is only a seek.
        let (host, path) = local.strip_prefix("http://").unwrap().split_once('/').unwrap();
        let mut seek = TcpStream::connect(host).unwrap();
        write!(seek, "GET /{path} HTTP/1.1\r\nHost: {host}\r\nRange: bytes={}-\r\n\r\n", 9 * BLOCK).unwrap();
        thread::sleep(Duration::from_millis(100));
        drop(seek);
        thread::sleep(Duration::from_secs(2));
        assert!(!lost(&url));

        let before = asked.load(Ordering::Relaxed);
        assert!(block(9).is_empty());
        assert!(lost(&url));
        // libVLC connects again at once, and is told the same.
        assert!(block(9).is_empty());
        assert_eq!(asked.load(Ordering::Relaxed) - before, NOES as u64);

        // Trying again asks the server, which may have changed its mind.
        expired.store(false, Ordering::Relaxed);
        wrap(&url).unwrap();
        assert!(!lost(&url) && same(9, block(9)));
    }

    #[test]
    fn a_silent_server_is_not_asked_again_at_once() {
        let url = "http://127.0.0.1:9/silent.mkv";
        let remote = Arc::new(Remote::new(url));
        *remote.silent.lock().unwrap() = Some(Instant::now());
        assert!(matches!(remote.info(), Err(Failure::Silent)));
        // Later it is: nothing listens there, which is another failure, and
        // that isn't asked again at once either.
        *remote.silent.lock().unwrap() = Instant::now().checked_sub(SILENT);
        assert!(matches!(remote.info(), Err(Failure::Refused)));
        assert!(matches!(remote.info(), Err(Failure::Silent)));
    }

    #[test]
    fn http_options_are_recognised() {
        for o in [":http-referrer=https://a.example", "--http-user-agent=x", ":no-http-reconnect", ":HTTP-Cookie=a"] {
            assert!(is_http_option(o), "{o}");
        }
        for o in [":network-caching=1000", ":start-time=5", "--fullscreen"] {
            assert!(!is_http_option(o), "{o}");
        }
    }

    #[test]
    fn ranges_parse() {
        assert_eq!(parse_range("bytes=10-"), Some((10, None)));
        assert_eq!(parse_range(" bytes=10-20"), Some((10, Some(20))));
        assert_eq!(parse_range("bytes=1-2,5-6"), Some((1, Some(2))));
        assert_eq!(parse_range("items=1-2"), None);
    }

    #[test]
    fn begin_updates_position_and_waits_to_settle_on_fresh_open_or_while_waiting() {
        let remote = Arc::new(Remote::new("https://example.com/fresh.mkv"));
        // Simulate a prepared video whose block 0 is already kept before any reader opened.
        {
            let mut store = remote.store();
            store.blocks.insert(0, (Block { from: 0, bytes: Arc::new(vec![0; 16]) }, tick()));
            store.since = Instant::now().checked_sub(Duration::from_secs(10)).unwrap();
        }
        let first = Reader::new(&remote);
        first.begin(0);
        // Fresh open must reset `since` even though block 0 was already kept.
        assert!(!remote.store().settled());
        drop(first);

        // A seek to an uncached block updates `at` immediately and stays unsettled while waiting.
        let second = Reader::new(&remote);
        second.begin(100);
        assert_eq!(remote.store().at, 100);
        remote.store().since = Instant::now().checked_sub(Duration::from_secs(10)).unwrap();
        assert!(remote.store().settled());
        let waiting = Waiting::new(&remote);
        assert!(!remote.store().settled());
        drop(waiting);
        assert!(remote.store().settled());
    }
}
