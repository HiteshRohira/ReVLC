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
//! ahead of the playhead. How much it keeps grows with the file's size.
//! A server that doesn't answer range requests is passed through as is.
//!
//! Audio files aren't cached, but [`follow`] looks up where their address
//! leads: libVLC gives up after five redirects, and podcasts often go
//! through more (one per company counting the downloads).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

/// Bytes per cached block, and per request to the server.
const BLOCK: u64 = 2 * 1024 * 1024;
/// Blocks fetched ahead of the one being served.
const AHEAD: u64 = 4;
/// How much of a file is kept: a share of its size, within these bounds.
const KEEP_SHARE: u64 = 32;
const KEEP_MIN: u64 = 64 * 1024 * 1024;
const KEEP_MAX: u64 = 256 * 1024 * 1024;
/// Videos whose blocks stay in memory (one per window playing one, and a few
/// recent). An older video keeps its address, so a window still playing it
/// carries on; it just fetches again what it needs.
const SOURCES: usize = 3;
/// Addresses remembered at most; the oldest beyond this are forgotten.
const ADDRESSES: usize = 64;
/// Block fetches running at once for one video, read-ahead included.
const FETCHES: usize = AHEAD as usize + 1;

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

/// For an audio file on the web, a local address that sends libVLC straight
/// to where `uri`'s redirects end. Nothing is fetched until libVLC asks.
pub fn follow(uri: &str) -> Option<String> {
    local_address(uri, AUDIO_EXTS, true)
}

fn local_address(uri: &str, exts: &[&str], follow: bool) -> Option<String> {
    if VLC_HTTP_ARGS.load(Ordering::Relaxed) || !crate::container::source::is_http(uri) {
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
    // Only the most recent few keep their blocks.
    let mut by_use: Vec<_> = sources.values().collect();
    by_use.sort_by_key(|s| std::cmp::Reverse(s.used.load(Ordering::Relaxed)));
    for old in by_use.into_iter().skip(SOURCES) {
        old.forget();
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
    /// Anything else (a timeout, a dropped connection, a 503): try again later.
    Other(String),
}

type Fetched = Result<Arc<Vec<u8>>, Failure>;
type Fetch = Arc<(Mutex<Option<Fetched>>, Condvar)>;

/// The blocks kept, and those being fetched, under one lock so a block is
/// never fetched twice at once.
#[derive(Default)]
struct Store {
    /// Block index → its bytes, and when it was last used.
    blocks: HashMap<u64, (Arc<Vec<u8>>, u64)>,
    fetching: HashMap<u64, Fetch>,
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
    used: AtomicU64,
}

#[derive(Clone)]
struct Info {
    /// Never 0.
    len: u64,
    content_type: String,
}

impl Info {
    fn keep_blocks(&self) -> usize {
        ((self.len / KEEP_SHARE).clamp(KEEP_MIN, KEEP_MAX) / BLOCK) as usize
    }
}

impl Remote {
    fn new(url: &str) -> Self {
        Self {
            url: url.to_string(),
            follow: false,
            resolved: Mutex::default(),
            info: Mutex::default(),
            store: Mutex::default(),
            used: AtomicU64::new(tick()),
        }
    }

    fn forget(&self) {
        self.store.lock().unwrap_or_else(|e| e.into_inner()).blocks.clear();
    }

    /// The file's size and type, fetching the first block to learn them.
    fn info(self: &Arc<Self>) -> Result<Info, String> {
        if let Some(known) = self.info.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            return known;
        }
        match self.block(0) {
            Ok(_) => {}
            // Only a server that can't do ranges is passed through for good;
            // after a passing failure the next request tries again.
            Err(Failure::NoRanges(e)) => {
                let mut info = self.info.lock().unwrap_or_else(|e| e.into_inner());
                if info.is_none() {
                    *info = Some(Err(e));
                }
            }
            Err(Failure::Other(e)) => return Err(e),
        }
        self.info.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_else(|| Err("no answer".into()))
    }

    /// Block `index`, from memory or the server; one request per block at a time.
    fn block(self: &Arc<Self>, index: u64) -> Fetched {
        self.used.store(tick(), Ordering::Relaxed);
        let (fetch, mine) = {
            let mut store = self.store.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((bytes, used)) = store.blocks.get_mut(&index) {
                *used = tick();
                return Ok(Arc::clone(bytes));
            }
            match store.fetching.get(&index) {
                Some(f) => (Arc::clone(f), false),
                None => {
                    let f: Fetch = Arc::default();
                    store.fetching.insert(index, Arc::clone(&f));
                    (f, true)
                }
            }
        };
        if mine {
            let result = self.download(index).map(Arc::new);
            {
                let mut store = self.store.lock().unwrap_or_else(|e| e.into_inner());
                if let Ok(bytes) = &result {
                    self.keep(&mut store, index, Arc::clone(bytes));
                }
                store.fetching.remove(&index);
            }
            *fetch.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(result.clone());
            fetch.1.notify_all();
            return result;
        }
        let mut done = fetch.0.lock().unwrap_or_else(|e| e.into_inner());
        while done.is_none() {
            done = fetch.1.wait(done).unwrap_or_else(|e| e.into_inner());
        }
        done.clone().unwrap_or_else(|| Err(Failure::Other("no answer".into())))
    }

    fn keep(&self, store: &mut Store, index: u64, bytes: Arc<Vec<u8>>) {
        let keep = match &*self.info.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(Ok(info)) => info.keep_blocks(),
            _ => (KEEP_MIN / BLOCK) as usize,
        };
        while store.blocks.len() >= keep.max(AHEAD as usize + 2) {
            let Some(oldest) = store.blocks.iter().min_by_key(|(_, (_, used))| *used).map(|(k, _)| *k) else { break };
            store.blocks.remove(&oldest);
        }
        store.blocks.insert(index, (bytes, tick()));
    }

    /// Starts fetching the blocks after `index` that aren't here yet, a few
    /// at a time: after a run of seeks, the newest position gets the bandwidth.
    fn read_ahead(self: &Arc<Self>, index: u64, len: u64) {
        let last = (len - 1) / BLOCK;
        for next in index + 1..=(index + AHEAD).min(last) {
            {
                let store = self.store.lock().unwrap_or_else(|e| e.into_inner());
                if store.fetching.len() >= FETCHES {
                    return;
                }
                if store.blocks.contains_key(&next) || store.fetching.contains_key(&next) {
                    continue;
                }
            }
            let me = Arc::clone(self);
            let _ = thread::Builder::new().name("webcache-ahead".into()).spawn(move || {
                let _ = me.block(next);
            });
        }
    }

    fn download(&self, index: u64) -> Result<Vec<u8>, Failure> {
        let start = index * BLOCK;
        let known_len = match &*self.info.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(Ok(info)) => Some(info.len),
            _ => None,
        };
        if known_len.is_some_and(|len| start >= len) {
            return Err(Failure::Other("past the end".into()));
        }
        let end = known_len.map_or(start + BLOCK, |len| (start + BLOCK).min(len)) - 1;
        let resolved = self.resolved.lock().unwrap_or_else(|e| e.into_inner()).clone();
        match self.request(resolved.as_deref().unwrap_or(&self.url), start, end) {
            // Once more, from the original address: a connection can drop,
            // and a redirect's target can expire (often as a 403 or 410).
            Err(e) if resolved.is_some() || matches!(e, Failure::Other(_)) => {
                *self.resolved.lock().unwrap_or_else(|e| e.into_inner()) = None;
                self.request(&self.url, start, end)
            }
            other => other,
        }
    }

    /// Bytes `start..=end` (fewer at the end of the file), in as many
    /// requests as the server needs: some answer a range only in part.
    fn request(&self, url: &str, start: u64, end: u64) -> Result<Vec<u8>, Failure> {
        let mut body: Vec<u8> = Vec::with_capacity((end - start + 1) as usize);
        let mut url = url.to_string();
        while start + (body.len() as u64) <= end {
            let from = start + body.len() as u64;
            let (part, total) = self.request_part(&url, from, end)?;
            if part.is_empty() {
                return Err(Failure::Other("empty answer".into()));
            }
            body.extend_from_slice(&part);
            if let Some(landed) = self.resolved.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                url = landed;
            }
            if start + body.len() as u64 >= total {
                break;
            }
        }
        Ok(body)
    }

    /// One range request: the bytes it gave (from `from`), and the file's size.
    fn request_part(&self, url: &str, from: u64, end: u64) -> Result<(Vec<u8>, u64), Failure> {
        let response = client()
            .map_err(Failure::Other)?
            .get(url)
            .header(reqwest::header::RANGE, format!("bytes={from}-{end}"))
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .send()
            .map_err(|e| Failure::Other(e.to_string()))?;
        let status = response.status();
        if status != reqwest::StatusCode::PARTIAL_CONTENT {
            // `200 OK` (no ranges) or a 4xx is the server's answer, not a
            // passing hiccup: libVLC gets it as is. Except "too many
            // requests" and a timeout, which pass.
            let passing = [reqwest::StatusCode::TOO_MANY_REQUESTS, reqwest::StatusCode::REQUEST_TIMEOUT].contains(&status);
            return Err(if !passing && (status.is_success() || status.is_client_error()) {
                Failure::NoRanges(format!("no range answer ({status})"))
            } else {
                Failure::Other(status.to_string())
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
        let want = got_to.min(end).min(total - 1) - from + 1;
        let mut body = Vec::with_capacity(want as usize);
        response.take(want).read_to_end(&mut body).map_err(|e| Failure::Other(e.to_string()))?;
        if (body.len() as u64) < want {
            return Err(Failure::Other(format!("got {} of {want} bytes", body.len())));
        }
        let mut info = self.info.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(&*info, Some(Ok(_))) {
            *info = Some(Ok(Info { len: total, content_type }));
        }
        Ok((body, total))
    }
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
    match remote.info() {
        Ok(info) => serve_cached(&mut out, &remote, &info, &req),
        Err(_) => pass_through(&mut out, &remote.url, &req),
    }
}

/// Block `index`, tried a few times over several seconds: the connection to
/// libVLC already promised the bytes, and closing it early reads as the end.
fn block_patiently(remote: &Arc<Remote>, index: u64) -> Option<Arc<Vec<u8>>> {
    for wait in [0, 500, 1500, 3000, 6000] {
        thread::sleep(Duration::from_millis(wait));
        match remote.block(index) {
            Ok(block) => return Some(block),
            Err(Failure::NoRanges(_)) => return None,
            Err(Failure::Other(_)) => {}
        }
    }
    None
}

fn serve_cached(out: &mut TcpStream, remote: &Arc<Remote>, info: &Info, req: &Request) {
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
    let mut pos = start;
    while pos <= end {
        let index = pos / BLOCK;
        let Some(block) = block_patiently(remote, index) else { return };
        // Ahead of what's needed now, once it's here, so it doesn't share
        // the bandwidth with them.
        remote.read_ahead(index, len);
        let from = (pos - index * BLOCK) as usize;
        let to = (block.len() as u64).min(end - index * BLOCK + 1) as usize;
        if from >= to || out.write_all(&block[from..to]).is_err() {
            // libVLC moved on (a seek) and closed the connection.
            return;
        }
        pos = index * BLOCK + to as u64;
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
fn pass_through(out: &mut TcpStream, url: &str, req: &Request) {
    let Ok(client) = client() else { return };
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
    let _ = std::io::copy(&mut response, out);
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
        write!(s, "GET /{path} HTTP/1.1
Host: attacker.example:{}

", host.rsplit(':').next().unwrap()).unwrap();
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
    fn keeps_more_of_bigger_files_within_bounds() {
        let blocks = |len| Info { len, content_type: String::new() }.keep_blocks() as u64 * BLOCK;
        assert_eq!(blocks(100 * 1024 * 1024), KEEP_MIN);
        assert_eq!(blocks(4 * 1024 * 1024 * 1024), 128 * 1024 * 1024);
        assert_eq!(blocks(50 * 1024 * 1024 * 1024), KEEP_MAX);
    }
}
