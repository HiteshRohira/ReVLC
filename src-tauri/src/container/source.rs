//! Seekable byte sources for the container parsers: a local file, or an
//! HTTP(S) URL read with range requests, so seek bar previews work for
//! videos played from the web as well as from disk.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::web::Need;

/// Bytes fetched per range request for small reads (box headers, MKV element
/// headers); bigger reads (an `moov`, a keyframe) are fetched whole.
const BLOCK: u64 = 256 * 1024;
/// Blocks kept per source: enough for the headers near both ends of a file
/// and the cluster a keyframe sits in.
const CACHED_BLOCKS: usize = 16;

/// Whether `uri` is a web address [`Source::open`] reads with range requests.
pub fn is_http(uri: &str) -> bool {
    let lower = uri.get(..8).unwrap_or(uri).to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// How much what's read is needed, or `None` once it isn't (see
/// [`crate::web::turn`]).
pub type Needed = Arc<dyn Fn() -> Option<Need> + Send + Sync>;

/// A local file or an HTTP(S) URL, readable and seekable like a file.
pub struct Source {
    inner: Inner,
    len: u64,
}

enum Inner {
    File(File),
    Http(HttpReader),
}

impl Source {
    /// Opens a local path, or an `http://`/`https://` URL whose server answers
    /// range requests (without them, seeking would mean downloading it all).
    pub fn open(uri: &str) -> Result<Self, String> {
        Self::open_for(uri, Arc::new(|| Some(Need::Now)))
    }

    /// Like [`Source::open`], for what may have to wait while the server is
    /// asked for much else.
    pub fn open_for(uri: &str, need: Needed) -> Result<Self, String> {
        if is_http(uri) {
            let reader = HttpReader::open(uri, need)?;
            let len = reader.len;
            return Ok(Self { inner: Inner::Http(reader), len });
        }
        Self::file(Path::new(uri))
    }

    pub fn file(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let len = file.metadata().map_err(|e| e.to_string())?.len();
        Ok(Self { inner: Inner::File(file), len })
    }

    pub fn is_file(&self) -> bool {
        matches!(self.inner, Inner::File(_))
    }

    pub fn len(&self) -> u64 {
        self.len
    }
}

impl Read for Source {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match &mut self.inner {
            Inner::File(f) => f.read(buf),
            Inner::Http(h) => h.read(buf),
        }
    }
}

impl Seek for Source {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match &mut self.inner {
            Inner::File(f) => f.seek(pos),
            Inner::Http(h) => h.seek(pos),
        }
    }
}

/// The user agent for web requests, VLC's: servers that check it expect a
/// player's, and libVLC sends this one when it plays the same file.
pub const PLAYER_AGENT: &str = "VLC/3.0.24 LibVLC/3.0.24";

pub(crate) fn client() -> Result<&'static reqwest::blocking::Client, String> {
    static CLIENT: OnceLock<Option<reqwest::blocking::Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            if rustls::crypto::CryptoProvider::get_default().is_none() {
                let _ = rustls::crypto::ring::default_provider().install_default();
            }
            reqwest::blocking::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(20))
                // Cookies a redirect sets, as libVLC keeps them.
                .cookie_store(true)
                .user_agent(PLAYER_AGENT)
                .build()
                .ok()
        })
        .as_ref()
        .ok_or_else(|| "could not start the HTTP client".to_string())
}

/// Reads a URL in ranges, keeping the last few blocks it fetched.
struct HttpReader {
    /// The address as given, and where it redirected to.
    origin: String,
    url: String,
    len: u64,
    pos: u64,
    /// Most recently used last: `(block index, bytes)`.
    blocks: Vec<(u64, Arc<Vec<u8>>)>,
    need: Needed,
}

impl HttpReader {
    fn open(url: &str, need: Needed) -> Result<Self, String> {
        let (body, total, landed) = fetch(url, 0, BLOCK - 1, &*need)?;
        let total = total.ok_or("the server didn't give the file's size")?;
        if total == 0 {
            return Err("empty response".into());
        }
        // Where a redirect landed, so each later range skips it.
        let mut reader = Self { origin: url.to_string(), url: landed, len: total, pos: 0, blocks: Vec::new(), need };
        // Kept only if whole: a server may answer a range in part.
        if body.len() as u64 == BLOCK.min(total) {
            reader.remember(0, Arc::new(body));
        }
        Ok(reader)
    }

    /// Bytes `start..=end` (fewer at the end of the file), in as many
    /// requests as the server needs; on a failure, once more from the
    /// original address, since a redirect's target can expire.
    fn get(&mut self, start: u64, end: u64) -> io::Result<Vec<u8>> {
        let mut body = Vec::with_capacity((end - start + 1).min(64 * 1024 * 1024) as usize);
        while start + (body.len() as u64) <= end.min(self.len.saturating_sub(1)) {
            let from = start + body.len() as u64;
            let part = match fetch(&self.url, from, end, &*self.need) {
                Ok(part) => part,
                Err(_) if self.url != self.origin => {
                    let part = fetch(&self.origin, from, end, &*self.need).map_err(io::Error::other)?;
                    self.url = part.2.clone();
                    part
                }
                Err(e) => return Err(io::Error::other(e)),
            };
            if part.0.is_empty() {
                break;
            }
            body.extend_from_slice(&part.0);
        }
        Ok(body)
    }

    fn remember(&mut self, index: u64, bytes: Arc<Vec<u8>>) {
        self.blocks.retain(|(i, _)| *i != index);
        if self.blocks.len() >= CACHED_BLOCKS {
            self.blocks.remove(0);
        }
        self.blocks.push((index, bytes));
    }

    fn block(&mut self, index: u64) -> io::Result<Arc<Vec<u8>>> {
        if let Some(at) = self.blocks.iter().position(|(i, _)| *i == index) {
            let hit = self.blocks.remove(at);
            let bytes = Arc::clone(&hit.1);
            self.blocks.push(hit);
            return Ok(bytes);
        }
        let start = index * BLOCK;
        let end = (start + BLOCK).min(self.len) - 1;
        let body = self.get(start, end)?;
        let bytes = Arc::new(body);
        self.remember(index, Arc::clone(&bytes));
        Ok(bytes)
    }
}

impl Read for HttpReader {
    /// Fills `buf` as far as the data goes, so a short read means the end.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.pos >= self.len {
            return Ok(0);
        }
        let want = (buf.len() as u64).min(self.len - self.pos) as usize;
        // A big read in one request, not block by block.
        if want as u64 >= BLOCK {
            let body = self.get(self.pos, self.pos + want as u64 - 1)?;
            // Short if the file got shorter since it was opened.
            let n = body.len().min(want);
            buf[..n].copy_from_slice(&body[..n]);
            self.pos += n as u64;
            return Ok(n);
        }
        let mut done = 0;
        while done < want {
            let index = self.pos / BLOCK;
            let block = self.block(index)?;
            let offset = (self.pos - index * BLOCK) as usize;
            let n = (block.len().saturating_sub(offset)).min(want - done);
            if n == 0 {
                break;
            }
            buf[done..done + n].copy_from_slice(&block[offset..offset + n]);
            done += n;
            self.pos += n as u64;
        }
        Ok(done)
    }
}

impl Seek for HttpReader {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let next = match pos {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::End(d) => self.len.checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        };
        let next = next.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        self.pos = next;
        Ok(next)
    }
}


/// Bytes from `start` up to `end` of `url` (a server may answer with fewer),
/// the whole file's size if the server says, and the address they came from
/// after any redirects.
fn fetch(url: &str, start: u64, end: u64, need: &dyn Fn() -> Option<Need>) -> Result<(Vec<u8>, Option<u64>, String), String> {
    if !crate::web::turn(url, need) {
        return Err("no longer needed".into());
    }
    let response = client()?
        .get(url)
        .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
        // Ranges of the file as stored, not of a compressed copy.
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .send()
        .map_err(|e| e.to_string())?;
    if response.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        return Err(format!("the server doesn't serve ranges ({})", response.status()));
    }
    let range = response
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_range)
        .ok_or("the server's reply has no usable Content-Range")?;
    if range.0 != start {
        return Err(format!("asked for bytes from {start}, got them from {}", range.0));
    }
    let landed = response.url().to_string();
    if range.1 < start {
        return Err("the server's reply has an empty range".into());
    }
    let want = range.1.min(end) - start + 1;
    let mut body = Vec::with_capacity(want.min(64 * 1024 * 1024) as usize);
    response.take(want).read_to_end(&mut body).map_err(|e| e.to_string())?;
    let expected = range.2.map_or(want, |total| want.min(total.saturating_sub(start)));
    if (body.len() as u64) < expected {
        return Err(format!("got {} of {expected} bytes", body.len()));
    }
    Ok((body, range.2, landed))
}

/// `bytes 0-499/1234` as `(0, 499, Some(1234))`; the size is `None` for `*`.
pub(crate) fn parse_content_range(value: &str) -> Option<(u64, u64, Option<u64>)> {
    let rest = value.trim().strip_prefix("bytes")?.trim_start();
    let (span, total) = rest.split_once('/')?;
    let (a, b) = span.split_once('-')?;
    let total = match total.trim() {
        "*" => None,
        t => Some(t.parse().ok()?),
    };
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?, total))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    /// Serves `data` over HTTP with range support on a local port; returns its URL.
    pub(crate) fn serve(data: Vec<u8>, ranges: bool) -> String {
        serve_capped(data, ranges, usize::MAX)
    }

    /// Like [`serve`], answering each range with at most `cap` bytes, as some CDNs do.
    pub(crate) fn serve_capped(data: Vec<u8>, ranges: bool, cap: usize) -> String {
        serve_unless(data, ranges, cap, || None)
    }

    /// Like [`serve_capped`], but a request for which `refuse` gives a status
    /// ("403 Forbidden") gets only that.
    pub(crate) fn serve_unless(data: Vec<u8>, ranges: bool, cap: usize, refuse: impl Fn() -> Option<&'static str> + Send + Sync + 'static) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (data, refuse) = (Arc::new(data), Arc::new(refuse));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let (data, refuse) = (Arc::clone(&data), Arc::clone(&refuse));
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    loop {
                        let mut range = None;
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        loop {
                            let mut h = String::new();
                            if reader.read_line(&mut h).unwrap_or(0) == 0 {
                                return;
                            }
                            let h = h.trim_end();
                            if h.is_empty() {
                                break;
                            }
                            if let Some(v) = h.to_ascii_lowercase().strip_prefix("range: bytes=") {
                                let (a, b) = v.split_once('-').unwrap();
                                let a: u64 = a.parse().unwrap();
                                let b: u64 = b.parse::<u64>().unwrap_or(u64::MAX).min(data.len() as u64 - 1).min(a.saturating_add(cap as u64 - 1));
                                range = Some((a, b));
                            }
                        }
                        let (status, body, extra) = match (refuse(), range.filter(|_| ranges)) {
                            (Some(status), _) => (status, &[][..], String::new()),
                            (None, Some((a, b))) => (
                                "206 Partial Content",
                                &data[a as usize..=b as usize],
                                format!("Content-Range: bytes {a}-{b}/{}\r\n", data.len()),
                            ),
                            (None, None) => ("200 OK", &data[..], String::new()),
                        };
                        let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n{extra}\r\n", body.len());
                        if stream.write_all(head.as_bytes()).is_err() || stream.write_all(body).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        format!("http://{addr}/video.mp4")
    }

    #[test]
    fn content_range_parses() {
        assert_eq!(parse_content_range("bytes 0-499/1234"), Some((0, 499, Some(1234))));
        assert_eq!(parse_content_range("bytes 10-20/*"), Some((10, 20, None)));
        assert_eq!(parse_content_range("items 0-1/2"), None);
    }

    #[test]
    fn http_reads_and_seeks_like_a_file() {
        let data: Vec<u8> = (0..(BLOCK as usize * 3 + 1234)).map(|i| (i * 7 % 251) as u8).collect();
        let mut src = Source::open(&serve(data.clone(), true)).unwrap();
        assert_eq!(src.len(), data.len() as u64);
        // Small reads across a block boundary.
        src.seek(SeekFrom::Start(BLOCK - 3)).unwrap();
        let mut small = [0u8; 10];
        src.read_exact(&mut small).unwrap();
        assert_eq!(&small[..], &data[BLOCK as usize - 3..BLOCK as usize + 7]);
        // A big read in one go.
        src.seek(SeekFrom::Start(100)).unwrap();
        let mut big = vec![0u8; BLOCK as usize + 50];
        src.read_exact(&mut big).unwrap();
        assert_eq!(&big[..], &data[100..100 + BLOCK as usize + 50]);
        // The end.
        src.seek(SeekFrom::End(-4)).unwrap();
        let mut tail = Vec::new();
        src.read_to_end(&mut tail).unwrap();
        assert_eq!(&tail[..], &data[data.len() - 4..]);
    }

    #[test]
    fn http_reads_whole_ranges_from_a_server_that_answers_in_parts() {
        let data: Vec<u8> = (0..(BLOCK as usize * 2 + 77)).map(|i| (i * 11 % 251) as u8).collect();
        let mut src = Source::open(&serve_capped(data.clone(), true, 100_000)).unwrap();
        let mut all = Vec::new();
        src.read_to_end(&mut all).unwrap();
        assert_eq!(all, data);
        src.seek(SeekFrom::Start(5)).unwrap();
        let mut big = vec![0u8; BLOCK as usize + 3];
        src.read_exact(&mut big).unwrap();
        assert_eq!(&big[..], &data[5..5 + BLOCK as usize + 3]);
    }

    #[test]
    fn http_without_ranges_is_refused() {
        assert!(Source::open(&serve(vec![1; 4096], false)).is_err());
    }

    #[test]
    fn only_web_urls_are_http() {
        assert!(is_http("https://example.com/a.mp4"));
        assert!(is_http("HTTP://example.com/a.mp4"));
        assert!(!is_http("ftp://example.com/a.mp4"));
        assert!(!is_http("C:\\videos\\a.mp4"));
    }
}
