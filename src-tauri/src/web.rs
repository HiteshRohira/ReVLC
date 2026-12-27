//! Fetching from the web for extensions and pictures. An address can hold
//! the user's keys, so an error says why, and never the address.

use std::sync::OnceLock;
use std::time::Duration;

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
