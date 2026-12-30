//! The project's site, which offers newer versions of the official add-ons,
//! and further ones, between releases of the app: `catalog.json` says which
//! there are, with the SHA-256 of each one's file.
//!
//! What the site sends is checked before it's used: see `catalog::parse` and
//! `Site::file`. Nothing about the user is sent.

use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::blocking::Client;
use reqwest::header::{ETAG, IF_NONE_MATCH};
use serde::{Deserialize, Serialize};

use super::MAX_INSTALL_BYTES;
use super::catalog::{self, CatalogSpec};

const ADDRESS: &str = "https://revlc.vercel.app/addons/";
const CATALOG: &str = "catalog.json";
const MAX_CATALOG_BYTES: usize = 256 << 10;
/// How long a catalogue is used before the site is asked again.
const ASK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// How long to wait after it was last asked, whatever came of it.
const TRY_AGAIN: Duration = Duration::from_secs(15 * 60);
const CATALOG_TIMEOUT: Duration = Duration::from_secs(10);
const FILE_TIMEOUT: Duration = Duration::from_secs(30);

/// What the site answered.
#[derive(Debug, PartialEq)]
pub enum Answer {
    Body { bytes: Vec<u8>, etag: Option<String> },
    /// It's as it was when it had the ETag that was sent along.
    Same,
}

/// Asks the site for a file by name: with the ETag of the one there is, and
/// the most bytes to take.
pub type Ask = dyn Fn(&str, Option<&str>, usize) -> Result<Answer, String> + Send + Sync;

/// The last catalogue the site sent, as it's kept between launches.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Kept {
    /// When the site last said so, in Unix seconds.
    at: u64,
    etag: Option<String>,
    /// As it was sent: this version of ReVLC may read more of it than the last.
    body: String,
}

#[derive(Default)]
struct State {
    /// Whether the kept one was looked for.
    read: bool,
    kept: Kept,
    specs: Arc<Vec<CatalogSpec>>,
    asked: Option<Instant>,
}

pub struct Site {
    kept_in: PathBuf,
    ask: Box<Ask>,
    state: Mutex<State>,
}

/// Why a file from the site can't be used.
#[derive(Debug, PartialEq)]
pub enum NoFile {
    Failed(String),
    /// It isn't the one the catalogue is about.
    Other,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Site {
    /// The site, whose catalogue is kept in the file `kept_in`.
    pub fn new(kept_in: PathBuf) -> Self {
        Self::asking(kept_in, |file, etag, limit| ask(client()?, ADDRESS, file, etag, limit))
    }

    pub fn asking(kept_in: PathBuf, ask: impl Fn(&str, Option<&str>, usize) -> Result<Answer, String> + Send + Sync + 'static) -> Self {
        Self { kept_in, ask: Box::new(ask), state: Mutex::default() }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !state.read {
            state.read = true;
            // One that can't be read is simply asked for again.
            let kept = std::fs::read(&self.kept_in).ok().and_then(|bytes| serde_json::from_slice::<Kept>(&bytes).ok());
            if let Some((kept, (specs, _))) = kept.and_then(|k| catalog::parse(k.body.as_bytes()).ok().map(|parsed| (k, parsed))) {
                state.kept = kept;
                state.specs = Arc::new(specs);
            }
        }
        state
    }

    /// The add-ons the site offers, as far as is known.
    pub fn specs(&self) -> Arc<Vec<CatalogSpec>> {
        self.state().specs.clone()
    }

    /// Whether it's time to [`update`](Self::update): true for one caller only.
    pub fn is_due(&self) -> bool {
        let mut state = self.state();
        // One from the future is as good as none: the clock was changed.
        let fresh = now().checked_sub(state.kept.at).is_some_and(|age| age < ASK_EVERY.as_secs());
        if fresh || state.asked.is_some_and(|at| at.elapsed() < TRY_AGAIN) {
            return false;
        }
        state.asked = Some(Instant::now());
        true
    }

    /// Asks the site for its catalogue: whether it changed, and what's wrong
    /// with it. If that fails, the one there is stays.
    pub fn update(&self) -> Result<(bool, Vec<String>), String> {
        let etag = self.state().kept.etag.clone();
        let answer = (self.ask)(CATALOG, etag.as_deref(), MAX_CATALOG_BYTES)?;
        let (changed, wrong, kept) = match answer {
            Answer::Same => {
                let mut state = self.state();
                state.kept.at = now();
                (false, Vec::new(), state.kept.clone())
            }
            Answer::Body { bytes, etag } => {
                let (specs, wrong) = catalog::parse(&bytes)?;
                let body = String::from_utf8(bytes).map_err(|e| e.to_string())?;
                let mut state = self.state();
                let changed = state.kept.body != body;
                state.kept = Kept { at: now(), etag, body };
                state.specs = Arc::new(specs);
                (changed, wrong, state.kept.clone())
            }
        };
        if let Err(e) = crate::store::write_json(&self.kept_in, &kept, false) {
            eprintln!("revlc: {e}");
        }
        Ok((changed, wrong))
    }

    /// The file of `spec`, which is exactly the one the catalogue is about.
    pub fn file(&self, spec: &CatalogSpec) -> Result<Vec<u8>, NoFile> {
        match (self.ask)(&spec.file, None, MAX_INSTALL_BYTES).map_err(NoFile::Failed)? {
            Answer::Body { bytes, .. } if catalog::sha256_hex(&bytes) == spec.sha256 => Ok(bytes),
            _ => Err(NoFile::Other),
        }
    }
}

/// Only over HTTPS, and never sent on to another address.
fn client() -> Result<&'static Client, String> {
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    CLIENT.get_or_init(|| build(true)).as_ref().ok_or_else(|| "couldn't be reached".to_string())
}

fn build(https_only: bool) -> Option<Client> {
    // The TLS crate needs its cryptography chosen once per process.
    let _ = rustls::crypto::ring::default_provider().install_default();
    Client::builder()
        .https_only(https_only)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .user_agent(concat!("ReVLC/", env!("CARGO_PKG_VERSION")))
        .build()
        .ok()
}

fn ask(client: &Client, address: &str, file: &str, etag: Option<&str>, limit: usize) -> Result<Answer, String> {
    let failed = |e: reqwest::Error| if e.is_timeout() { crate::web::TOO_SLOW } else { "couldn't be reached" };
    let mut request = client.get(format!("{address}{file}")).timeout(if file == CATALOG { CATALOG_TIMEOUT } else { FILE_TIMEOUT });
    if let Some(etag) = etag {
        request = request.header(IF_NONE_MATCH, etag);
    }
    let response = request.send().map_err(failed)?;
    match response.status().as_u16() {
        200 => {}
        304 if etag.is_some() => return Ok(Answer::Same),
        status => return Err(format!("answered with {status}")),
    }
    let etag = response.headers().get(ETAG).and_then(|e| e.to_str().ok()).filter(|e| e.len() <= 200).map(str::to_string);
    let mut bytes = Vec::new();
    response.take(limit as u64 + 1).read_to_end(&mut bytes).map_err(|_| "stopped before the end")?;
    if bytes.len() > limit {
        return Err(crate::web::TOO_MUCH.into());
    }
    Ok(Answer::Body { bytes, etag })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn the_site_is_asked_plainly_and_only_a_whole_answer_of_its_own_counts() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/addons/", server.local_addr().unwrap());
        let serving = std::thread::spawn(move || {
            let mut asked = Vec::new();
            for answer in ["200 OK\r\nETag: \"a\"\r\nContent-Length: 4\r\n\r\nbody", "304 Not Modified\r\n\r\n", "302 Found\r\nLocation: https://example.org/\r\nContent-Length: 0\r\n\r\n", "200 OK\r\nContent-Length: 5\r\n\r\nlarge", "200 OK\r\nContent-Length: 9\r\n\r\ncut"] {
                let (mut socket, _) = server.accept().unwrap();
                let mut request = [0u8; 2048];
                let n = socket.read(&mut request).unwrap();
                asked.push(String::from_utf8_lossy(&request[..n]).to_lowercase());
                write!(socket, "HTTP/1.1 {}", answer.replacen("\r\n", "\r\nConnection: close\r\n", 1)).unwrap();
            }
            asked
        });
        let client = build(false).unwrap();
        let get = |etag| ask(&client, &address, CATALOG, etag, 4);
        assert_eq!(get(None), Ok(Answer::Body { bytes: b"body".to_vec(), etag: Some("\"a\"".into()) }));
        assert_eq!(get(Some("\"a\"")), Ok(Answer::Same));
        assert_eq!(get(None), Err("answered with 302".into()));
        assert_eq!(get(None), Err(crate::web::TOO_MUCH.into()));
        assert_eq!(get(None), Err("stopped before the end".into()));
        let asked = serving.join().unwrap();
        assert!(asked[1].contains("if-none-match: \"a\""));
        // Nothing but what any request has.
        let lines: Vec<&str> = asked[0].lines().filter(|l| !l.is_empty()).collect();
        assert_eq!(lines[0], "get /addons/catalog.json http/1.1");
        assert!(lines[1..].iter().all(|l| ["host:", "accept: */*", concat!("user-agent: revlc/", env!("CARGO_PKG_VERSION"))].iter().any(|h| l.starts_with(h))), "{lines:?}");

        // The real one doesn't talk to a server without HTTPS at all.
        assert!(ask(super::client().unwrap(), &address, CATALOG, None, 4).is_err());
    }
}
