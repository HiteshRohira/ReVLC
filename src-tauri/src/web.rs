//! Fetching from the web for extensions and pictures. An address can hold
//! the user's keys, so an error says why, and never the address.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use reqwest::Url;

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

/// Fetches `url`, up to `limit` bytes. Errors read on from a name: "took too
/// long to answer".
pub async fn fetch(url: &str, limit: usize) -> Result<Vec<u8>, String> {
    let offline = "couldn't be reached";
    if !is_http(url) {
        return Err("isn't a web address".into());
    }
    let failed = |e: reqwest::Error| if e.is_timeout() { "took too long to answer" } else { offline };
    let mut response = client().ok_or(offline)?.get(url).send().await.map_err(failed)?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("answered with an error ({})", status.as_u16()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        if body.len() + chunk.len() > limit {
            return Err("sent too much".into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Requests for parts of files one server gets from here in a minute at
/// most. TorBox's count them: after 300 in a minute they refuse everything
/// from this address for an hour, other programs' requests included.
const A_MINUTE: usize = 240;
/// The same for what isn't needed yet, which leaves room for what is.
const A_MINUTE_AHEAD: usize = 120;

/// Waits until the server of `url` may be asked for a part of a file, and
/// counts it. False if it's no longer `wanted` by then.
pub fn turn(url: &str, ahead: bool, wanted: &dyn Fn() -> bool) -> bool {
    static ASKED: Mutex<BTreeMap<String, VecDeque<Instant>>> = Mutex::new(BTreeMap::new());
    let server = Url::parse(url).ok().map(|u| format!("{:?}:{:?}", u.host_str(), u.port_or_known_default())).unwrap_or_default();
    let most = if ahead { A_MINUTE_AHEAD } else { A_MINUTE };
    loop {
        if !wanted() {
            return false;
        }
        {
            let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
            asked.retain(|_, times| {
                while times.front().is_some_and(|at| at.elapsed() >= Duration::from_secs(60)) {
                    times.pop_front();
                }
                !times.is_empty()
            });
            let times = asked.entry(server.clone()).or_default();
            if times.len() < most {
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
        let once = |url: &str, ahead| {
            let first = std::cell::Cell::new(true);
            turn(url, ahead, &|| first.replace(false))
        };
        assert!((0..A_MINUTE_AHEAD).all(|_| once("https://a.example/1", true)));
        assert!(!once("https://a.example/1", true));
        assert!((A_MINUTE_AHEAD..A_MINUTE).all(|_| once("https://a.example/2", false)));
        assert!(!once("https://a.example/2", false));
        assert!(once("https://b.example/1", true));
    }
}
