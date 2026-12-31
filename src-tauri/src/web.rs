//! Fetching from the web for extensions and pictures. An address can hold
//! the user's keys, so an error says why, and never the address.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use reqwest::Url;

/// Why [`ask`] failed, when the reason matters to who asked.
pub const TOO_SLOW: &str = "took too long to answer";
pub const TOO_MUCH: &str = "sent too much";

pub fn is_http(url: &str) -> bool {
    crate::container::source::is_http(url)
}

fn client() -> Option<&'static reqwest::Client> {
    static CLIENT: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            // The updater and analytics install the same provider; whichever runs first wins.
            if rustls::crypto::CryptoProvider::get_default().is_none() {
                let _ = rustls::crypto::ring::default_provider().install_default();
            }
            reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                // Some services ask many others before they answer.
                .timeout(Duration::from_secs(60))
                .user_agent(concat!("ReVLC/", env!("CARGO_PKG_VERSION")))
                .build()
                .ok()
        })
        .as_ref()
}

/// What to ask a server.
#[derive(Default)]
pub struct Request {
    pub url: String,
    pub method: reqwest::Method,
    pub headers: reqwest::header::HeaderMap,
    pub body: Option<Vec<u8>>,
}

/// Why there's no answer, and the status of one that's an error. The reason
/// reads on from a name: "took too long to answer".
#[derive(Debug, PartialEq)]
pub struct Failure {
    pub why: String,
    pub status: Option<u16>,
}

impl From<&str> for Failure {
    fn from(why: &str) -> Self {
        Self { why: why.into(), status: None }
    }
}

/// Fetches `url`, up to `limit` bytes. Errors are as a [`Failure`]'s.
pub async fn fetch(url: &str, limit: usize) -> Result<Vec<u8>, String> {
    ask(Request { url: url.into(), ..Request::default() }, limit).await.map_err(|e| e.why)
}

/// What the server answers to `request`, up to `limit` bytes.
pub async fn ask(request: Request, limit: usize) -> Result<Vec<u8>, Failure> {
    let offline = "couldn't be reached";
    if !is_http(&request.url) {
        return Err("isn't a web address".into());
    }
    let failed = |e: reqwest::Error| if e.is_timeout() { TOO_SLOW } else { offline };
    let mut asking = client().ok_or(offline)?.request(request.method, &request.url).headers(request.headers);
    if let Some(body) = request.body {
        asking = asking.body(body);
    }
    let mut response = asking.send().await.map_err(failed)?;
    let status = response.status();
    if !status.is_success() {
        return Err(Failure { why: format!("answered with an error ({})", status.as_u16()), status: Some(status.as_u16()) });
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        if body.len() + chunk.len() > limit {
            return Err(TOO_MUCH.into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Requests for parts of files one server gets from here in a minute at
/// most. Some count them: after 300 in a minute they refuse everything from
/// this address for an hour, other programs' requests included.
const A_MINUTE: usize = 240;

/// What a part of a file is for. The less it's needed, the sooner it waits,
/// so playback always finds room for what it can't go on without.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    /// Playback, or someone, waits for it.
    Now,
    /// Much in one request, for later.
    Far,
    /// Playback may get to it soon.
    Soon,
    /// The seek bar picture being pointed at.
    Picture,
    /// The other seek bar pictures.
    Idle,
}

impl Need {
    /// How many requests the last minute may have had for one more.
    fn most(self) -> usize {
        match self {
            Self::Now => A_MINUTE,
            Self::Far => 200,
            Self::Soon => 140,
            Self::Picture => 120,
            Self::Idle => 60,
        }
    }
}

/// Waits until the server of `url` may be asked for a part of a file, and
/// counts it. `need` is asked again while waiting, since it can change;
/// false once it says `None`: the part is no longer wanted.
pub fn turn(url: &str, need: &dyn Fn() -> Option<Need>) -> bool {
    static ASKED: Mutex<BTreeMap<String, VecDeque<Instant>>> = Mutex::new(BTreeMap::new());
    let server = Url::parse(url).ok().map(|u| format!("{:?}:{:?}", u.host_str(), u.port_or_known_default())).unwrap_or_default();
    loop {
        let Some(need) = need() else { return false };
        {
            let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
            asked.retain(|_, times| {
                while times.front().is_some_and(|at| at.elapsed() >= Duration::from_secs(60)) {
                    times.pop_front();
                }
                !times.is_empty()
            });
            let times = asked.entry(server.clone()).or_default();
            if times.len() < need.most() {
                times.push_back(Instant::now());
                return true;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_asked_only_so_often() {
        let once = |url: &str, need| {
            let first = std::cell::Cell::new(true);
            turn(url, &|| first.replace(false).then_some(need))
        };
        // Each in turn uses up what it may, which leaves room for the next.
        let mut asked = 0;
        for need in [Need::Idle, Need::Picture, Need::Soon, Need::Far, Need::Now] {
            assert!((asked..need.most()).all(|_| once("https://a.example/1", need)), "{need:?}");
            assert!(!once("https://a.example/2", need), "{need:?}");
            asked = need.most();
        }
        assert_eq!(asked, A_MINUTE);
        assert!(once("https://b.example/1", Need::Idle));
    }

    #[test]
    fn what_is_needed_after_all_no_longer_waits() {
        for _ in 0..Need::Soon.most() {
            assert!(turn("https://c.example/1", &|| Some(Need::Now)));
        }
        let asked = std::cell::Cell::new(0);
        assert!(turn("https://c.example/1", &|| {
            asked.set(asked.get() + 1);
            Some(if asked.get() < 3 { Need::Soon } else { Need::Now })
        }));
        assert_eq!(asked.get(), 3);
    }
}
