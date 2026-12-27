//! Pictures for what's played from the web and has no thumbnail of its own:
//! the picture an extension gave with its link, or the podcast's artwork.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use crate::{Shared, container, pictures, podcasts};

#[derive(Clone)]
enum Art {
    Link(String),
    Podcast(String),
}

static KNOWN: OnceLock<Mutex<HashMap<String, Option<Art>>>> = OnceLock::new();

impl Art {
    /// Whose picture `uri` has. Podcasts are looked for in files, so it's
    /// remembered.
    fn of(shared: &Shared, uri: &str) -> Option<Art> {
        if !container::source::is_http(uri) {
            return None;
        }
        if let Some(url) = shared.links.art(uri) {
            return Some(Art::Link(url));
        }
        let known = KNOWN.get_or_init(Mutex::default);
        if let Some(art) = known.lock().unwrap_or_else(|e| e.into_inner()).get(uri) {
            return art.clone();
        }
        let art = podcasts::episode(shared, uri).map(|e| e.image).filter(|url| !url.is_empty()).map(Art::Podcast);
        known.lock().unwrap_or_else(|e| e.into_inner()).insert(uri.to_string(), art.clone());
        art
    }

    fn file(&self, shared: &Shared) -> PathBuf {
        match self {
            Art::Link(url) => pictures::picture_kept(&shared.thumbs_dir, url),
            Art::Podcast(url) => podcasts::artwork_file(&shared.thumbs_dir, url),
        }
    }

    async fn fetch(self, shared: &Shared) -> bool {
        let fetched = match self {
            Art::Link(url) => pictures::picture(&shared.thumbs_dir, url).await,
            Art::Podcast(url) => podcasts::artwork(&shared.thumbs_dir, url).await,
        };
        matches!(fetched, Ok(Some(_)))
    }
}

/// Resolves podcast artwork for a batch of URIs in one pass over cached feeds,
/// avoiding re-reading every feed per history entry on first load.
pub fn warm(shared: &Shared, uris: &[String]) {
    let known = KNOWN.get_or_init(Mutex::default);
    let missing: Vec<String> = {
        let map = known.lock().unwrap_or_else(|e| e.into_inner());
        uris.iter()
            .filter(|uri| container::source::is_http(uri) && shared.links.art(uri).is_none() && !map.contains_key(*uri))
            .cloned()
            .collect()
    };
    if missing.is_empty() {
        return;
    }
    let found = podcasts::images_for(shared, &missing);
    let mut map = known.lock().unwrap_or_else(|e| e.into_inner());
    for (uri, image) in found {
        map.entry(uri).or_insert_with(|| image.map(Art::Podcast));
    }
}

/// The picture for `uri`, if it's here. Reads files.
pub fn kept(shared: &Shared, uri: &str) -> Option<String> {
    let file = Art::of(shared, uri)?.file(shared);
    file.is_file().then(|| file.to_string_lossy().into_owned())
}

/// Fetches the pictures of `uris` that aren't here, once each, and has the
/// history shown again once some are.
pub fn fetch_missing(shared: Arc<Shared>, uris: Vec<String>) {
    static TRIED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let new: Vec<String> = {
        let mut tried = TRIED.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner());
        uris.into_iter().filter(|uri| container::source::is_http(uri) && tried.insert(uri.clone())).collect()
    };
    if new.is_empty() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let of = shared.clone();
        let look = move || new.iter().filter_map(|uri| Art::of(&of, uri)).filter(|art| !art.file(&of).is_file()).collect::<Vec<_>>();
        let mut any = false;
        for art in tauri::async_runtime::spawn_blocking(look).await.unwrap_or_default() {
            any |= art.fetch(&shared).await;
        }
        if any {
            shared.emit("history://changed", ());
        }
    });
}

/// Fetches the picture for `uri` if it has one that isn't here.
pub async fn ready(shared: Arc<Shared>, uri: String) {
    let of = shared.clone();
    let missing = tauri::async_runtime::spawn_blocking(move || Art::of(&of, &uri).filter(|art| !art.file(&of).is_file())).await;
    if let Ok(Some(art)) = missing {
        art.fetch(&shared).await;
    }
}
