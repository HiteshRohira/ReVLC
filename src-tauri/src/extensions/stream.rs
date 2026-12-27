//! `vlc.stream()`: reads a web page or a file for a script, whole, with a
//! time limit and a size limit. A script waits for it, so the limits are
//! what keep a slow server from holding the extension for ever.

use std::io::Read;
use std::time::Duration;

/// The most a stream reads.
pub const MAX_BYTES: u64 = 16 << 20;
/// How long a web request may take, from start to the last byte.
const TIMEOUT: Duration = Duration::from_secs(20);

/// The contents at `location`: an `http(s)://` URL, a `file://` URL or a path.
pub fn open(location: &str) -> Result<Vec<u8>, String> {
    let lower = location.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return fetch(location);
    }
    let path = if lower.starts_with("file://") {
        super::strings::make_path(location).ok_or("not a file URL")?
    } else if location.contains("://") {
        return Err(format!("{} URLs are not supported", location.split("://").next().unwrap_or_default()));
    } else {
        location.to_string()
    };
    let file = std::fs::File::open(&path).map_err(|e| e.to_string())?;
    read_capped(file)
}

fn read_capped(reader: impl Read) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    reader.take(MAX_BYTES + 1).read_to_end(&mut body).map_err(|e| e.to_string())?;
    if body.len() as u64 > MAX_BYTES {
        return Err(format!("more than {} MB", MAX_BYTES >> 20));
    }
    Ok(body)
}

fn fetch(url: &str) -> Result<Vec<u8>, String> {
    // The TLS crate needs its cryptography chosen once per process.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::blocking::Client::builder()
        .timeout(TIMEOUT)
        .connect_timeout(Duration::from_secs(10))
        .user_agent(concat!("ReVLC/", env!("CARGO_PKG_VERSION"), " (VLC extension)"))
        .build()
        .map_err(|e| e.to_string())?;
    let response = client.get(url).send().map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("the server answered {}", response.status()));
    }
    read_capped(response)
}

/// What a script reads a stream from: the bytes, and how far it has read.
pub struct Reader {
    body: Vec<u8>,
    at: usize,
}

impl Reader {
    pub fn new(body: Vec<u8>) -> Self {
        Self { body, at: 0 }
    }

    /// Up to `n` bytes; `None` at the end.
    pub fn read(&mut self, n: usize) -> Option<&[u8]> {
        if self.at >= self.body.len() {
            return None;
        }
        let end = self.body.len().min(self.at.saturating_add(n));
        let piece = &self.body[self.at..end];
        self.at = end;
        Some(piece)
    }

    /// The next line without its line break; `None` at the end.
    pub fn readline(&mut self) -> Option<&[u8]> {
        if self.at >= self.body.len() {
            return None;
        }
        let rest = &self.body[self.at..];
        let (line, used) = match rest.iter().position(|&b| b == b'\n') {
            Some(end) => (&rest[..end], end + 1),
            None => (rest, rest.len()),
        };
        self.at += used;
        Some(line.strip_suffix(b"\r").unwrap_or(line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    #[test]
    fn lines_and_pieces_are_read_to_the_end() {
        let mut reader = Reader::new(b"one\r\ntwo\nthree".to_vec());
        assert_eq!(reader.readline(), Some(&b"one"[..]));
        assert_eq!(reader.read(2), Some(&b"tw"[..]));
        assert_eq!(reader.readline(), Some(&b"o"[..]));
        assert_eq!(reader.readline(), Some(&b"three"[..]));
        assert_eq!(reader.readline(), None);
        assert_eq!(reader.read(10), None);
    }

    #[test]
    fn files_and_web_pages_are_read() {
        let path = std::env::temp_dir().join(format!("revlc-stream-{}.txt", std::process::id()));
        std::fs::write(&path, "local text").unwrap();
        assert_eq!(open(&path.to_string_lossy()).unwrap(), b"local text");
        let uri = super::super::strings::make_uri(&path.to_string_lossy().replace('\\', "/")).unwrap();
        assert_eq!(open(&uri).unwrap(), b"local text");
        let _ = std::fs::remove_file(&path);
        assert!(open("ftp://example.org/x").unwrap_err().contains("ftp"));

        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let serving = std::thread::spawn(move || {
            for status in ["200 OK", "404 Not Found"] {
                let (mut socket, _) = server.accept().unwrap();
                let mut request = [0u8; 1024];
                let _ = socket.read(&mut request);
                let body = "from the web";
                let _ = write!(socket, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        assert_eq!(open(&format!("http://127.0.0.1:{port}/page")).unwrap(), b"from the web");
        assert!(open(&format!("http://127.0.0.1:{port}/missing")).unwrap_err().contains("404"));
        serving.join().unwrap();
    }
}
