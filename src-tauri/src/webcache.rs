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
/// Videos with a cache at once (one per window playing one, and a few recent).
/// More in tests, which share the one server and run side by side.
const SOURCES: usize = if cfg!(test) { 64 } else { 3 };

static ENABLED: AtomicBool = AtomicBool::new(true);

/// Turns the cache on or off for videos opened from now on (a setting).
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// File types played from a single seekable file, worth caching. Others (an
/// HLS or DASH playlist, a radio stream, a page Lua resolves) go direct.
const VIDEO_EXTS: &[&str] = &[
    "mkv", "mk3d", "webm", "mp4", "m4v", "mov", "avi", "wmv", "asf", "flv", "ts", "m2ts", "mts", "mpg", "mpeg", "ogv", "3gp",
];

/// The address libVLC should play `uri` from: the cache's, for a video file
/// on the web; `None` to play it directly.
pub fn wrap(uri: &str) -> Option<String> {
    if !ENABLED.load(Ordering::Relaxed) || !crate::container::source::is_http(uri) {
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
    if !VIDEO_EXTS.contains(&ext.as_str()) {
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
            if sources.len() >= SOURCES
                && let Some(oldest) = sources.iter().min_by_key(|(_, s)| s.used.load(Ordering::Relaxed)).map(|(k, _)| *k)
            {
                sources.remove(&oldest);
            }
            let id = server.next_id.fetch_add(1, Ordering::Relaxed);
            sources.insert(id, Arc::new(Remote::new(uri)));
            id
        }
    };
    // The file name stays last, so libVLC picks the demuxer and title from it.
    Some(format!("{}{id}/{name}", server.prefix()))
}

/// The web address behind one of [`wrap`]'s, for showing to the user.
pub fn original(location: &str) -> Option<String> {
    let server = SERVER.get()?.as_ref()?;
    let id: u64 = location.strip_prefix(&server.prefix())?.split('/').next()?.parse().ok()?;
    server.sources.lock().unwrap_or_else(|e| e.into_inner()).get(&id).map(|s| s.url.clone())
}

struct Server {
    port: u16,
    next_id: AtomicU64,
    sources: Mutex<HashMap<u64, Arc<Remote>>>,
}

impl Server {
    fn prefix(&self) -> String {
        format!("http://127.0.0.1:{}/", self.port)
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
            Some(Server { port, next_id: AtomicU64::new(1), sources: Mutex::default() })
        })
        .as_ref()
}

/// A clock for least-recently-used: higher is more recent.
fn tick() -> u64 {
    static TICK: AtomicU64 = AtomicU64::new(0);
    TICK.fetch_add(1, Ordering::Relaxed)
}

type Fetch = Arc<(Mutex<Option<Result<Arc<Vec<u8>>, String>>>, Condvar)>;
/// Block index → its bytes, and when it was last used.
type Blocks = HashMap<u64, (Arc<Vec<u8>>, u64)>;

/// One video on the web and the blocks of it kept so far.
struct Remote {
    url: String,
    /// Where `url` redirects to, once known: later requests skip the redirect.
    resolved: Mutex<Option<String>>,
    /// `None` until the first block arrives; then the file's size, or
    /// `Err` when the server doesn't answer range requests.
    info: Mutex<Option<Result<Info, String>>>,
    blocks: Mutex<Blocks>,
    fetching: Mutex<HashMap<u64, Fetch>>,
    used: AtomicU64,
}

#[derive(Clone)]
struct Info {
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
            resolved: Mutex::default(),
            info: Mutex::default(),
            blocks: Mutex::default(),
            fetching: Mutex::default(),
            used: AtomicU64::new(tick()),
        }
    }

    /// The file's size and type, fetching the first block to learn them.
    fn info(self: &Arc<Self>) -> Result<Info, String> {
        if let Some(known) = self.info.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            return known;
        }
        match self.block(0) {
            Ok(_) => {}
            Err(e) => {
                let mut info = self.info.lock().unwrap_or_else(|e| e.into_inner());
                // Not answered with a range: the server can't do them.
                if info.is_none() {
                    *info = Some(Err(e));
                }
            }
        }
        self.info.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_else(|| Err("no answer".into()))
    }

    /// Block `index`, from memory or the server; one request per block at a time.
    fn block(self: &Arc<Self>, index: u64) -> Result<Arc<Vec<u8>>, String> {
        self.used.store(tick(), Ordering::Relaxed);
        if let Some((bytes, used)) = self.blocks.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&index) {
            *used = tick();
            return Ok(Arc::clone(bytes));
        }
        let (fetch, mine) = {
            let mut fetching = self.fetching.lock().unwrap_or_else(|e| e.into_inner());
            match fetching.get(&index) {
                Some(f) => (Arc::clone(f), false),
                None => {
                    let f: Fetch = Arc::default();
                    fetching.insert(index, Arc::clone(&f));
                    (f, true)
                }
            }
        };
        if mine {
            let result = self.download(index).map(Arc::new);
            if let Ok(bytes) = &result {
                self.keep(index, Arc::clone(bytes));
            }
            self.fetching.lock().unwrap_or_else(|e| e.into_inner()).remove(&index);
            *fetch.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(result.clone());
            fetch.1.notify_all();
            return result;
        }
        let mut done = fetch.0.lock().unwrap_or_else(|e| e.into_inner());
        while done.is_none() {
            done = fetch.1.wait(done).unwrap_or_else(|e| e.into_inner());
        }
        done.clone().unwrap_or_else(|| Err("no answer".into()))
    }

    fn keep(&self, index: u64, bytes: Arc<Vec<u8>>) {
        let keep = match &*self.info.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(Ok(info)) => info.keep_blocks(),
            _ => (KEEP_MIN / BLOCK) as usize,
        };
        let mut blocks = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
        while blocks.len() >= keep.max(AHEAD as usize + 2) {
            let Some(oldest) = blocks.iter().min_by_key(|(_, (_, used))| *used).map(|(k, _)| *k) else { break };
            blocks.remove(&oldest);
        }
        blocks.insert(index, (bytes, tick()));
    }

    /// Starts fetching the blocks after `index` that aren't here yet.
    fn read_ahead(self: &Arc<Self>, index: u64, len: u64) {
        let last = (len - 1) / BLOCK;
        for next in index + 1..=(index + AHEAD).min(last) {
            let have = self.blocks.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&next)
                || self.fetching.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&next);
            if !have {
                let me = Arc::clone(self);
                let _ = thread::Builder::new().name("webcache-ahead".into()).spawn(move || {
                    let _ = me.block(next);
                });
            }
        }
    }

    fn download(&self, index: u64) -> Result<Vec<u8>, String> {
        let start = index * BLOCK;
        let known_len = match &*self.info.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(Ok(info)) => Some(info.len),
            _ => None,
        };
        let end = known_len.map_or(start + BLOCK, |len| (start + BLOCK).min(len)) - 1;
        let resolved = self.resolved.lock().unwrap_or_else(|e| e.into_inner()).clone();
        // Once more on failure, from the original address: a redirect's
        // target can expire, and a connection can drop.
        self.request(resolved.as_deref().unwrap_or(&self.url), start, end).or_else(|_| self.request(&self.url, start, end))
    }

    fn request(&self, url: &str, start: u64, end: u64) -> Result<Vec<u8>, String> {
        let response = client()?
            .get(url)
            .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .send()
            .map_err(|e| e.to_string())?;
        if response.status() != reqwest::StatusCode::PARTIAL_CONTENT {
            return Err(format!("no range support ({})", response.status()));
        }
        let total = response
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit_once('/'))
            .and_then(|(span, total)| {
                let from: u64 = span.trim().strip_prefix("bytes")?.trim().split_once('-')?.0.trim().parse().ok()?;
                (from == start).then(|| total.trim().parse::<u64>().ok())?
            })
            .ok_or("unusable Content-Range")?;
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("application/octet-stream")
            .to_string();
        if response.url().as_str() != url {
            *self.resolved.lock().unwrap_or_else(|e| e.into_inner()) = Some(response.url().to_string());
        }
        let want = end.min(total.saturating_sub(1)) - start + 1;
        let mut body = Vec::with_capacity(want as usize);
        response.take(want).read_to_end(&mut body).map_err(|e| e.to_string())?;
        if (body.len() as u64) < want {
            return Err(format!("got {} of {want} bytes", body.len()));
        }
        let mut info = self.info.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(&*info, Some(Ok(_))) {
            *info = Some(Ok(Info { len: total, content_type }));
        }
        Ok(body)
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
                // Servers that check it expect a player's.
                .user_agent("VLC/3.0.24 LibVLC/3.0.24")
                .build()
                .ok()
        })
        .as_ref()
        .ok_or_else(|| "could not start the HTTP client".to_string())
}

/// What libVLC asked for.
struct Request {
    head: bool,
    id: u64,
    range: Option<(u64, Option<u64>)>,
}

fn read_request(reader: &mut impl BufRead) -> Option<Request> {
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?;
    let path = parts.next()?;
    let id = path.trim_start_matches('/').split('/').next()?.parse().ok()?;
    let mut range = None;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).ok()? == 0 {
            return None;
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.trim().eq_ignore_ascii_case("range")
        {
            range = parse_range(value);
        }
    }
    Some(Request { head: method.eq_ignore_ascii_case("HEAD"), id, range })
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
    let Ok(read_half) = stream.try_clone() else { return };
    let mut reader = BufReader::new(read_half);
    let mut out = stream;
    // One request per connection: libVLC opens a new one for each seek anyway.
    let Some(req) = read_request(&mut reader) else { return };
    let remote = server().and_then(|s| s.sources.lock().unwrap_or_else(|e| e.into_inner()).get(&req.id).cloned());
    let Some(remote) = remote else {
        let _ = out.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    };
    match remote.info() {
        Ok(info) => serve_cached(&mut out, &remote, &info, &req),
        Err(_) => pass_through(&mut out, &remote.url, &req),
    }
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
        remote.read_ahead(index, len);
        let Ok(block) = remote.block(index) else { return };
        let from = (pos - index * BLOCK) as usize;
        let to = (block.len() as u64).min(end - index * BLOCK + 1) as usize;
        if from >= to || out.write_all(&block[from..to]).is_err() {
            // libVLC moved on (a seek) and closed the connection.
            return;
        }
        pos = index * BLOCK + to as u64;
    }
}

/// For a server without range requests: hands its answer over unchanged.
fn pass_through(out: &mut TcpStream, url: &str, req: &Request) {
    let Ok(client) = client() else { return };
    let mut request = if req.head { client.head(url) } else { client.get(url) };
    if let Some((a, b)) = req.range {
        request = request.header(reqwest::header::RANGE, format!("bytes={a}-{}", b.map(|b| b.to_string()).unwrap_or_default()));
    }
    let Ok(mut response) = request.send() else {
        let _ = out.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    };
    let mut head = format!("HTTP/1.1 {}\r\n", response.status());
    for name in [reqwest::header::CONTENT_TYPE, reqwest::header::CONTENT_LENGTH, reqwest::header::CONTENT_RANGE, reqwest::header::ACCEPT_RANGES] {
        if let Some(v) = response.headers().get(&name).and_then(|v| v.to_str().ok()) {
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
