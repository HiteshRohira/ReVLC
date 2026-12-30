//! Podcasts: the feeds the user subscribes to, Apple's directory for
//! finding more, and the shows' artwork.
//!
//! Nothing here runs unless the Podcasts page asks: subscriptions load the
//! first time it opens, and feeds are only fetched while it's on show. What
//! was fetched is kept in the cache folder, so a show opens at once, and
//! offline. What's sent is the search itself, or a request to the feed's own
//! server; no account or id. While something from the web plays, the kept
//! feeds are also looked through for what it's called.

mod feed;
mod opml;

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};

use crate::playlist::Item;
use crate::{Player, Res, Shared, off_main, off_shared, radio, store};
use feed::Feed;

/// The biggest feed to read, before and after unpacking it. Daily shows with
/// years of notes get past 20 MB.
const MAX_FEED: usize = 64 * 1024 * 1024;
const MAX_ARTWORK: usize = 20 * 1024 * 1024;
const MAX_ANSWER: usize = 8 * 1024 * 1024;
/// How long a feed counts as up to date, so going back and forth between
/// pages doesn't fetch it each time.
const FRESH: Duration = Duration::from_secs(10 * 60);
/// How long feeds and artwork that were only looked at are kept.
const KEEP_UNUSED: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// Artwork is saved at most this wide and high: twice the size it's shown at.
const ARTWORK_SIZE: u32 = 400;

const OFFLINE: &str = "Couldn't reach that address. Check it and your internet connection";

/// A podcast the user subscribes to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Subscription {
    /// The feed's address.
    pub url: String,
    pub title: String,
    pub author: String,
    pub image: String,
    /// When its newest episode came out, in Unix ms, if known.
    pub latest: Option<i64>,
    pub episodes: usize,
}

impl Subscription {
    fn of(url: &str, feed: &Feed) -> Self {
        Self {
            url: url.into(),
            title: if feed.title.is_empty() { url.into() } else { feed.title.clone() },
            author: feed.author.clone(),
            image: feed.image.clone(),
            latest: feed.episodes.iter().filter_map(|e| e.published).max(),
            episodes: feed.episodes.len(),
        }
    }
}

/// Whether two addresses are the same feed: http or https, with or without
/// the last slash.
fn same_feed(a: &str, b: &str) -> bool {
    fn key(url: &str) -> &str {
        url.split_once("://").map_or(url, |(_, rest)| rest).trim_end_matches('/')
    }
    key(a) == key(b)
}

pub struct Subscriptions {
    file: PathBuf,
    /// By name.
    pub list: Vec<Subscription>,
}

impl Subscriptions {
    pub fn load(data_dir: &Path) -> Self {
        let file = data_dir.join("podcasts.json");
        let list = store::read_list(&file);
        Self { file, list }
    }

    fn save(&mut self, mut list: Vec<Subscription>) -> Res {
        list.sort_by(|a, b| crate::library::natural_cmp(&a.title, &b.title));
        let old = std::mem::replace(&mut self.list, list);
        store::write_json_durable(&self.file, &self.list, false).inspect_err(|_| self.list = old)
    }

    fn add(&mut self, new: Vec<Subscription>) -> Res {
        let mut list = self.list.clone();
        for show in new {
            if !list.iter().any(|s| same_feed(&s.url, &show.url)) {
                list.push(show);
            }
        }
        self.save(list)
    }

    fn remove(&mut self, url: &str) -> Res {
        self.save(self.list.iter().filter(|s| !same_feed(&s.url, url)).cloned().collect())
    }

    /// Keeps up with what the feed says about itself now.
    fn update(&mut self, now: &Subscription) -> Res {
        match self.list.iter().position(|s| s.url == now.url) {
            Some(at) if self.list[at] != *now => {
                let mut list = self.list.clone();
                list[at] = now.clone();
                self.save(list)
            }
            _ => Ok(()),
        }
    }
}

/// The subscriptions, read from disk the first time they're needed: the app
/// starts without them.
fn subscriptions(core: &Shared) -> MutexGuard<'static, Subscriptions> {
    static LIST: OnceLock<Mutex<Subscriptions>> = OnceLock::new();
    LIST.get_or_init(|| Mutex::new(Subscriptions::load(&core.data_dir))).lock().unwrap_or_else(|e| e.into_inner())
}

/// A feed as it was last fetched.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Cached {
    url: String,
    /// What the server said to send back, to be told only about changes.
    etag: Option<String>,
    modified: Option<String>,
    feed: Feed,
}

fn hashed(text: &str) -> String {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    format!("{:016x}", h.finish())
}

fn feed_file(cache_dir: &Path, url: &str) -> PathBuf {
    cache_dir.join("podcasts").join(format!("{}.json", hashed(url)))
}

/// Next to the thumbnails, which is the folder pages may show pictures from.
pub(crate) fn artwork_file(thumbs_dir: &Path, image: &str) -> PathBuf {
    thumbs_dir.join(format!("pod-{}.jpg", hashed(image)))
}

fn cache_dir(core: &Shared) -> &Path {
    core.thumbs_dir.parent().unwrap_or(&core.thumbs_dir)
}

/// A feed from the cache. One that can't be read is as good as none: it's
/// fetched again.
fn read_cached(cache_dir: &Path, url: &str) -> Option<Cached> {
    let cached: Cached = serde_json::from_slice(&std::fs::read(feed_file(cache_dir, url)).ok()?).ok()?;
    (cached.url == url).then_some(cached)
}

fn write_cached(cache_dir: &Path, cached: &Cached) -> Res {
    // Two windows can fetch the same feed; their writes take turns.
    static WRITING: Mutex<()> = Mutex::new(());
    let _turn = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    store::write_json(&feed_file(cache_dir, &cached.url), cached, false)
}

/// What's known of an episode that plays.
pub(crate) struct Playing {
    pub title: String,
    pub show: String,
    /// The show's artwork, if the page has fetched it.
    pub artwork: Option<PathBuf>,
    /// The artwork's address, or empty.
    pub image: String,
}

/// The episode at the address `url`, if one of the kept feeds has it. Reads files.
pub(crate) fn episode(core: &Shared, url: &str) -> Option<Playing> {
    episode_in(cache_dir(core), &core.thumbs_dir, url)
}

/// Podcast artwork URLs for a batch of episode URLs, reading each cached feed
/// file at most once.
pub(crate) fn images_for(core: &Shared, urls: &[String]) -> HashMap<String, Option<String>> {
    let mut found: HashMap<String, Option<String>> = HashMap::with_capacity(urls.len());
    let mut remaining: Vec<(&str, String)> = urls
        .iter()
        .filter_map(|u| serde_json::to_string(u).ok().map(|written| (u.as_str(), written)))
        .collect();
    if let Ok(entries) = std::fs::read_dir(cache_dir(core).join("podcasts")) {
        for file in entries.flatten() {
            if remaining.is_empty() {
                break;
            }
            let Ok(text) = std::fs::read_to_string(file.path()) else { continue };
            if !remaining.iter().any(|(_, written)| text.contains(written)) {
                continue;
            }
            let Ok(cached) = serde_json::from_str::<Cached>(&text) else { continue };
            let feed = cached.feed;
            let image = (!feed.image.is_empty()).then_some(feed.image);
            remaining.retain(|(url, _)| {
                if feed.episodes.iter().any(|e| e.url == *url) {
                    found.insert((*url).to_string(), image.clone());
                    false
                } else {
                    true
                }
            });
        }
    }
    for (url, _) in remaining {
        found.insert(url.to_string(), None);
    }
    found
}

fn episode_in(cache_dir: &Path, thumbs_dir: &Path, url: &str) -> Option<Playing> {
    // Feeds can be large: only one that has the address in it is read properly.
    let written = serde_json::to_string(url).ok()?;
    let feeds = std::fs::read_dir(cache_dir.join("podcasts")).ok()?.flatten();
    feeds.filter_map(|file| std::fs::read_to_string(file.path()).ok()).filter(|text| text.contains(&written)).find_map(|text| {
        let feed = serde_json::from_str::<Cached>(&text).ok()?.feed;
        let episode = feed.episodes.into_iter().find(|e| e.url == url)?;
        let artwork = Some(artwork_file(thumbs_dir, &feed.image)).filter(|file| file.is_file());
        Some(Playing { title: episode.title, show: feed.title, artwork, image: feed.image })
    })
}

/// Deletes feeds and artwork that aren't subscribed to and haven't been
/// looked at for a while.
fn prune(cache_dir: &Path, thumbs_dir: &Path, list: &[Subscription]) {
    let keep: HashSet<PathBuf> = list.iter().flat_map(|s| [feed_file(cache_dir, &s.url), artwork_file(thumbs_dir, &s.image)]).collect();
    let feeds = std::fs::read_dir(cache_dir.join("podcasts")).into_iter().flatten().flatten().map(|e| e.path());
    let artwork = std::fs::read_dir(thumbs_dir).into_iter().flatten().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("pod-")).map(|e| e.path());
    for path in feeds.chain(artwork) {
        if !keep.contains(&path) && age(&path).is_some_and(|age| age > KEEP_UNUSED) {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn age(path: &Path) -> Option<Duration> {
    path.metadata().ok()?.modified().ok()?.elapsed().ok()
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
                .read_timeout(Duration::from_secs(15))
                .timeout(Duration::from_secs(90))
                .user_agent(concat!("ReVLC/", env!("CARGO_PKG_VERSION")))
                .build()
                .ok()
        })
        .as_ref()
}

struct Reply {
    status: StatusCode,
    headers: reqwest::header::HeaderMap,
    /// Where it came from in the end, after any redirects.
    from: Url,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<String> {
        self.headers.get(name)?.to_str().ok().map(String::from)
    }
}

/// Fetches `url`, giving up once there's more than `limit` bytes of it.
async fn fetch(url: &str, limit: usize, headers: &[(&str, &str)]) -> Result<Reply, String> {
    let mut request = client().ok_or(OFFLINE)?.get(url);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let mut response = request.send().await.map_err(|e| if e.is_redirect() { "That address keeps redirecting and never gets anywhere" } else { OFFLINE })?;
    let (status, from) = (response.status(), response.url().clone());
    let headers = response.headers().clone();
    let mut body = Vec::new();
    if status.is_success() {
        while let Some(chunk) = response.chunk().await.map_err(|_| "The connection dropped part-way. Try again")? {
            if body.len() + chunk.len() > limit {
                return Err("That's too big to be a podcast feed".into());
            }
            body.extend_from_slice(&chunk);
        }
    }
    Ok(Reply { status, headers, from, body })
}

fn refusal(status: StatusCode) -> String {
    match status {
        StatusCode::NOT_FOUND | StatusCode::GONE => "There's no podcast at that address any more".into(),
        StatusCode::UNAUTHORIZED => "That feed needs a sign-in, which ReVLC doesn't support".into(),
        status => format!("The podcast's server answered with an error ({})", status.as_u16()),
    }
}

/// Unpacks a feed sent compressed. Some servers do that without saying so.
fn unpack(body: Vec<u8>) -> Result<Vec<u8>, String> {
    if !body.starts_with(&[0x1f, 0x8b]) {
        return Ok(body);
    }
    let mut out = Vec::new();
    let read = flate2::read::MultiGzDecoder::new(&body[..]).take(MAX_FEED as u64 + 1).read_to_end(&mut out);
    if out.len() > MAX_FEED {
        return Err("That's too big to be a podcast feed".into());
    }
    // Cut short: the reader makes do with what there is.
    if read.is_err() && out.is_empty() { Err("That address isn't a podcast feed".into()) } else { Ok(out) }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(|e| e.to_string())
}

/// When each feed was last fetched, by its address.
fn checked() -> MutexGuard<'static, HashMap<String, Instant>> {
    static CHECKED: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    CHECKED.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// Brings the cached copy of a feed up to date. Returns whether it changed,
/// and what the feed says about itself now.
async fn refresh(cache_dir: PathBuf, url: String) -> Result<(bool, Subscription), String> {
    let old = {
        let (dir, url) = (cache_dir.clone(), url.clone());
        blocking(move || read_cached(&dir, &url)).await?
    };
    let mut headers = vec![("accept", "application/rss+xml, application/atom+xml, application/xml;q=0.9, text/xml;q=0.8, */*;q=0.5"), ("accept-encoding", "gzip")];
    if let Some(old) = &old {
        headers.extend(old.etag.as_deref().map(|e| ("if-none-match", e)));
        headers.extend(old.modified.as_deref().map(|m| ("if-modified-since", m)));
    }
    let reply = fetch(&url, MAX_FEED, &headers).await?;
    if let (StatusCode::NOT_MODIFIED, Some(old)) = (reply.status, &old) {
        return Ok((false, Subscription::of(&url, &old.feed)));
    }
    if !reply.status.is_success() {
        return Err(refusal(reply.status));
    }
    let (etag, modified) = (reply.header("etag"), reply.header("last-modified"));
    let charset = reply.header("content-type").and_then(|t| Some(t.to_ascii_lowercase().split_once("charset=")?.1.split(';').next()?.trim_matches(['"', '\'', ' ']).to_string()));
    blocking(move || {
        let feed = feed::parse(&unpack(reply.body)?, charset.as_deref(), &reply.from)?;
        if let Some(old) = &old
            && (old.feed == feed || (feed.episodes.is_empty() && !old.feed.episodes.is_empty()))
        {
            // A feed that's suddenly empty is a server having a bad day.
            return Ok((false, Subscription::of(&url, &old.feed)));
        }
        if feed.episodes.is_empty() {
            return Err("That feed has no episodes to play".to_string());
        }
        let show = Subscription::of(&url, &feed);
        write_cached(&cache_dir, &Cached { url, etag, modified, feed })?;
        Ok((true, show))
    })
    .await?
}

/// Makes a feed's address of what was typed or pasted: one without its
/// scheme, or with one that podcast apps are opened by.
fn feed_address(typed: &str) -> Result<Url, String> {
    let bad = "That doesn't look like a feed's address";
    let typed = typed.trim();
    let lower = typed.to_ascii_lowercase();
    let address = match ["feed:", "podcast:", "pcast:", "itpc:", "rss:"].iter().find(|s| lower.starts_with(**s)) {
        Some(scheme) => {
            let rest = &typed[scheme.len()..];
            if rest.starts_with("//") { format!("http:{rest}") } else { rest.to_string() }
        }
        None if !typed.contains("://") => format!("https://{typed}"),
        None => typed.to_string(),
    };
    let mut url = Url::parse(&address).map_err(|_| bad)?;
    let host = url.host_str().unwrap_or_default();
    if !matches!(url.scheme(), "http" | "https") || !(host.contains(['.', ':']) || host == "localhost") {
        return Err(bad.into());
    }
    if url.password().is_some() {
        return Err("ReVLC doesn't save passwords, so it can't subscribe to an address with one in it".into());
    }
    url.set_fragment(None);
    Ok(url)
}

/// The show a link to Apple Podcasts is for.
fn apple_id(url: &Url) -> Option<&str> {
    let apple = matches!(url.host_str(), Some("podcasts.apple.com" | "itunes.apple.com"));
    let id = url.path_segments()?.rev().find_map(|part| part.strip_prefix("id"))?;
    (apple && !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then_some(id)
}

/// A podcast in Apple's directory.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    url: String,
    title: String,
    author: String,
    image: String,
    genre: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Listed {
    feed_url: String,
    collection_name: String,
    artist_name: String,
    #[serde(rename = "artworkUrl600")]
    artwork: String,
    #[serde(rename = "artworkUrl100")]
    small_artwork: String,
    primary_genre_name: String,
}

/// Reads the directory's answer. Shows whose feed it doesn't give (Apple's
/// own, mostly) are left out.
fn read_directory(json: &[u8]) -> Result<Vec<Found>, String> {
    #[derive(Deserialize)]
    struct Answer {
        results: Vec<serde_json::Value>,
    }
    let answer: Answer = serde_json::from_slice(json).map_err(|_| "Apple's podcast directory sent something unexpected")?;
    let mut found: Vec<Found> = Vec::new();
    for listed in answer.results.into_iter().filter_map(|r| serde_json::from_value::<Listed>(r).ok()) {
        let Ok(url) = feed_address(&listed.feed_url).map(|u| u.to_string()) else { continue };
        let title = feed::one_line(&listed.collection_name, 200);
        if title.is_empty() || found.iter().any(|f| same_feed(&f.url, &url)) {
            continue;
        }
        let artwork = if listed.artwork.is_empty() { listed.small_artwork } else { listed.artwork };
        found.push(Found {
            url,
            title,
            author: feed::one_line(&listed.artist_name, 200),
            // Apple makes the picture in the size its address ends with.
            image: artwork.replace("/600x600bb", "/400x400bb"),
            genre: listed.primary_genre_name,
        });
    }
    Ok(found)
}

async fn ask_directory(path: &str, query: &[(&str, &str)]) -> Result<Vec<Found>, String> {
    let url = Url::parse_with_params(&format!("https://itunes.apple.com/{path}"), query).map_err(|e| e.to_string())?;
    let offline = "Couldn't reach Apple's podcast directory. Check your internet connection";
    let reply = fetch(url.as_str(), MAX_ANSWER, &[]).await.map_err(|_| offline)?;
    match reply.status {
        s if s.is_success() => read_directory(&reply.body),
        // It allows about 20 searches a minute.
        StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS => Err("Apple's podcast directory is busy. Try again in a minute".into()),
        _ => Err(offline.into()),
    }
}

/// Saves a smaller copy of a show's artwork as a JPEG.
fn save_artwork(bytes: &[u8], out: &Path) -> Res {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().map_err(|e| e.to_string())?;
    // A small file can claim to be an enormous picture.
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(8_000), Some(8_000), Some(256 * 1024 * 1024));
    reader.limits(limits);
    let picture = reader.decode().map_err(|e| e.to_string())?;
    let picture = if picture.width().max(picture.height()) > ARTWORK_SIZE { picture.thumbnail(ARTWORK_SIZE, ARTWORK_SIZE) } else { picture };
    std::fs::create_dir_all(out.parent().unwrap_or(out)).map_err(|e| e.to_string())?;
    // Under another name first, so half a picture is never shown.
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let tmp = out.with_extension(format!("tmp.{nanos}"));
    let saved = picture.to_rgb8().save_with_format(&tmp, image::ImageFormat::Jpeg).map_err(|e| e.to_string());
    saved.and_then(|()| std::fs::rename(&tmp, out).map_err(|e| e.to_string())).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// The podcasts subscribed to.
#[tauri::command]
pub(crate) async fn podcasts_list(player: Player) -> Result<Vec<Subscription>, String> {
    off_shared(player, |core| {
        let list = subscriptions(core).list.clone();
        // Once a launch, and out of the page's way.
        static PRUNED: OnceLock<()> = OnceLock::new();
        PRUNED.get_or_init(|| {
            let (cache_dir, thumbs_dir, list) = (cache_dir(core).to_path_buf(), core.thumbs_dir.clone(), list.clone());
            let _ = std::thread::Builder::new().name("podcasts-prune".into()).spawn(move || prune(&cache_dir, &thumbs_dir, &list));
        });
        list
    })
    .await
}

/// Searches Apple's directory.
#[tauri::command]
pub(crate) async fn podcasts_search(query: String) -> Result<Vec<Found>, String> {
    ask_directory("search", &[("media", "podcast"), ("entity", "podcast"), ("limit", "60"), ("term", query.trim())]).await
}

/// A show as it was last fetched, or nothing if it hasn't been.
#[tauri::command]
pub(crate) async fn podcast_open(player: Player, url: String) -> Result<Option<Feed>, String> {
    off_shared(player, move |core| read_cached(cache_dir(core), &url).map(|c| c.feed)).await
}

/// Fetches a show's feed, unless that was done a moment ago (`force` does it
/// anyway). Returns whether there's anything new in it.
#[tauri::command]
pub(crate) async fn podcast_refresh(player: Player, url: String, force: bool) -> Result<bool, String> {
    let url = feed_address(&url)?.to_string();
    if !force && checked().get(&url).is_some_and(|at| at.elapsed() < FRESH) {
        return Ok(false);
    }
    let core = player.shared()?.clone();
    // The user picked a show here, rather than typing its address.
    let offline = |e| if e == OFFLINE { "Couldn't reach the podcast's server. Check your internet connection".into() } else { e };
    let (changed, show) = refresh(cache_dir(&core).to_path_buf(), url.clone()).await.map_err(offline)?;
    checked().insert(url, Instant::now());
    blocking(move || subscriptions(&core).update(&show)).await??;
    Ok(changed)
}

/// Subscribes to a show whose feed has been fetched, or stops subscribing.
#[tauri::command]
pub(crate) async fn podcast_subscribe(player: Player, url: String, on: bool) -> Result<Vec<Subscription>, String> {
    off_shared(player, move |core| {
        if on {
            let cached = read_cached(cache_dir(core), &url).ok_or("That podcast hasn't loaded yet")?;
            subscriptions(core).add(vec![Subscription::of(&url, &cached.feed)])?;
        } else {
            subscriptions(core).remove(&url)?;
        }
        Ok(subscriptions(core).list.clone())
    })
    .await?
}

/// Subscribes to the feed at an address the user gives, which can also be
/// the show's page on Apple Podcasts. Returns the feed's address.
#[tauri::command]
pub(crate) async fn podcast_add(player: Player, address: String) -> Result<String, String> {
    let mut url = feed_address(&address)?.to_string();
    if let Some(id) = apple_id(&feed_address(&address)?) {
        let found = ask_directory("lookup", &[("id", id)]).await?;
        url = found.into_iter().next().ok_or("Apple doesn't give that show's feed, so it only plays in Apple Podcasts")?.url;
    }
    let core = player.shared()?.clone();
    let known = {
        let (core, url) = (core.clone(), url.clone());
        blocking(move || subscriptions(&core).list.iter().find(|s| same_feed(&s.url, &url)).map(|s| s.url.clone())).await?
    };
    if let Some(known) = known {
        return Ok(known);
    }
    let (_, show) = refresh(cache_dir(&core).to_path_buf(), url.clone()).await?;
    // Its page opens next, and needn't fetch it again.
    checked().insert(url.clone(), Instant::now());
    blocking(move || subscriptions(&core).add(vec![show])).await??;
    Ok(url)
}

/// An episode to play.
#[derive(Deserialize)]
pub(crate) struct Pick {
    url: String,
    title: String,
}

impl Pick {
    fn item(self) -> Item {
        Item { uri: self.url, title: feed::one_line(&self.title, 300), options: Vec::new(), trusted: false, user_options: Vec::new(), stream: None }
    }
}

/// Plays episodes one after another, under their names rather than their
/// addresses, or adds them to the end of the queue.
#[tauri::command]
pub(crate) async fn podcast_play(player: Player, episodes: Vec<Pick>, queue: Option<bool>) -> Res {
    let items: Vec<Item> = episodes.into_iter().filter(|e| radio::playable(&e.url)).map(Pick::item).collect();
    if items.is_empty() {
        return Err("That episode has no address to play".into());
    }
    off_main(player, move |core| core.add_items(items, queue != Some(true))).await?
}

/// Where a copy of a show's artwork is, fetching it the first time. The page
/// itself can't load pictures from the web.
#[tauri::command]
pub(crate) async fn podcast_artwork(player: Player, url: String) -> Result<Option<String>, String> {
    artwork(&player.shared()?.thumbs_dir, url).await
}

pub(crate) async fn artwork(thumbs_dir: &Path, url: String) -> Result<Option<String>, String> {
    if !radio::playable(&url) {
        return Ok(None);
    }
    let out = artwork_file(thumbs_dir, &url);
    let path = out.to_string_lossy().into_owned();
    if blocking({
        let out = out.clone();
        move || out.exists()
    })
    .await?
    {
        return Ok(Some(path));
    }
    let reply = fetch(&url, MAX_ARTWORK, &[]).await?;
    if reply.status.is_server_error() || matches!(reply.status, StatusCode::TOO_MANY_REQUESTS | StatusCode::REQUEST_TIMEOUT) {
        // It may well answer next time: the page asks again after an error.
        return Err(refusal(reply.status));
    }
    if !reply.status.is_success() {
        return Ok(None);
    }
    // Another window may have saved it first, and be showing it: Windows
    // doesn't replace a file that's open.
    let saved = blocking(move || save_artwork(&reply.body, &out).is_ok() || out.exists()).await?;
    Ok(saved.then_some(path))
}

/// Subscribes to everything in an OPML file from another podcast app. Their
/// feeds are fetched when the page next refreshes.
#[tauri::command]
pub(crate) async fn podcasts_import(player: Player, path: String) -> Result<Vec<Subscription>, String> {
    off_shared(player, move |core| {
        let mut bytes = Vec::new();
        std::fs::File::open(&path).and_then(|f| f.take(MAX_ANSWER as u64).read_to_end(&mut bytes)).map_err(|e| format!("Couldn't read that file: {e}"))?;
        let shows: Vec<_> = opml::read(&feed::decode(&bytes, None))
            .into_iter()
            .filter_map(|(url, title)| {
                let url = feed_address(&url).ok()?.to_string();
                // One looked at lately says more about itself than the file does.
                if let Some(cached) = read_cached(cache_dir(core), &url) {
                    return Some(Subscription::of(&url, &cached.feed));
                }
                let title = Some(feed::one_line(&title, 200)).filter(|t| !t.is_empty()).unwrap_or_else(|| url.clone());
                Some(Subscription { url, title, ..Default::default() })
            })
            .collect();
        if shows.is_empty() {
            return Err("That file lists no podcasts".to_string());
        }
        let mut subscriptions = subscriptions(core);
        subscriptions.add(shows)?;
        Ok(subscriptions.list.clone())
    })
    .await?
}

/// Saves the subscriptions as an OPML file for another podcast app.
#[tauri::command]
pub(crate) async fn podcasts_export(player: Player, path: String) -> Res {
    off_shared(player, move |core| {
        let text = opml::write(subscriptions(core).list.iter().map(|s| (s.url.as_str(), s.title.as_str())));
        std::fs::write(&path, text).map_err(|e| format!("Could not save {path}: {e}"))
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_made_of_what_people_paste() {
        let address = |s: &str| feed_address(s).map(|u| u.to_string());
        assert_eq!(address(" example.org/feed.xml#top ").unwrap(), "https://example.org/feed.xml");
        assert_eq!(address("feed://example.org/rss").unwrap(), "http://example.org/rss");
        assert_eq!(address("feed:https://example.org/rss").unwrap(), "https://example.org/rss");
        assert_eq!(address("itpc://example.org/rss").unwrap(), "http://example.org/rss");
        for bad in ["", "darknet diaries", "darknet", "file:///etc/passwd", "ftp://example.org/x", "javascript:alert(1)", "https://me:secret@example.org/feed"] {
            assert!(address(bad).is_err(), "{bad}");
        }
        assert_eq!(apple_id(&feed_address("https://podcasts.apple.com/us/podcast/radiolab/id152249110?i=1").unwrap()), Some("152249110"));
        assert_eq!(apple_id(&feed_address("https://example.org/id152249110").unwrap()), None);
    }

    #[test]
    fn the_directory_answer_becomes_shows() {
        let answer = r#"{"resultCount":5,"results":[
            {"collectionName":" Radio  Lab ","artistName":"WNYC","feedUrl":"https://example.org/lab","artworkUrl600":"https://a.example/x.jpg/600x600bb.jpg","primaryGenreName":"Science","new":1},
            {"collectionName":"Same feed","feedUrl":"http://example.org/lab/"},
            {"collectionName":"No feed"},{"collectionName":"Not the web","feedUrl":"file:///x"},{"collectionName":7}]}"#;
        assert_eq!(read_directory(answer.as_bytes()).unwrap(), [Found {
            url: "https://example.org/lab".into(),
            title: "Radio Lab".into(),
            author: "WNYC".into(),
            image: "https://a.example/x.jpg/400x400bb.jpg".into(),
            genre: "Science".into(),
        }]);
        assert!(read_directory(b"<html>down</html>").is_err());
    }

    #[test]
    fn subscriptions_and_feeds_are_kept_between_launches() {
        let dir = std::env::temp_dir().join(format!("revlc-podcasts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let show = |url: &str, title: &str| Subscription { url: url.into(), title: title.into(), ..Default::default() };
        let mut list = Subscriptions::load(&dir);
        list.add(vec![show("https://example.org/b", "Show B"), show("https://example.org/a", "Show A"), show("http://example.org/b/", "B again")]).unwrap();
        list.update(&Subscription { episodes: 3, ..show("https://example.org/b", "Show B") }).unwrap();
        // Refreshed after being removed: it stays removed.
        list.update(&show("https://example.org/c", "Show C")).unwrap();
        let kept = Subscriptions::load(&dir).list;
        assert_eq!(kept.iter().map(|s| (s.title.as_str(), s.episodes)).collect::<Vec<_>>(), [("Show A", 0), ("Show B", 3)]);
        list.remove("https://example.org/a").unwrap();
        assert_eq!(Subscriptions::load(&dir).list.len(), 1);

        let url = "https://example.org/b";
        assert!(read_cached(&dir, url).is_none());
        write_cached(&dir, &Cached { url: url.into(), feed: Feed { title: "Show B".into(), ..Default::default() }, ..Default::default() }).unwrap();
        assert_eq!(read_cached(&dir, url).unwrap().feed.title, "Show B");

        // What plays is found in it by its address.
        let episode = |n: u32| feed::Episode { url: format!("https://example.org/{n}.mp3?a=\"b\""), title: format!("Part {n}"), ..Default::default() };
        let feed = Feed { title: "Show A".into(), image: "https://example.org/a.png".into(), episodes: vec![episode(1), episode(2)], ..Default::default() };
        write_cached(&dir, &Cached { url: "https://example.org/a".into(), feed, ..Default::default() }).unwrap();
        let found = episode_in(&dir, &dir, &episode(2).url).unwrap();
        assert_eq!((found.title.as_str(), found.show.as_str(), found.artwork), ("Part 2", "Show A", None));
        let artwork = artwork_file(&dir, "https://example.org/a.png");
        std::fs::write(&artwork, b"").unwrap();
        assert_eq!(episode_in(&dir, &dir, &episode(1).url).unwrap().artwork, Some(artwork));
        assert!(episode_in(&dir, &dir, "https://example.org/").is_none());

        std::fs::write(feed_file(&dir, url), b"{\"url\": tru").unwrap();
        assert!(read_cached(&dir, url).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn artwork_is_scaled_down_whichever_side_is_long() {
        let out = std::env::temp_dir().join(format!("revlc-podcast-art-{}.jpg", std::process::id()));
        for (from, to) in [((300, 2000), (60, 400)), ((2000, 300), (400, 60)), ((200, 100), (200, 100))] {
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbImage::new(from.0, from.1).write_to(&mut png, image::ImageFormat::Png).unwrap();
            save_artwork(png.get_ref(), &out).unwrap();
            assert_eq!(image::image_dimensions(&out).unwrap(), to);
        }
        let _ = std::fs::remove_file(&out);
    }

    #[test]
    fn a_feed_that_unpacks_to_too_much_is_refused() {
        let pack = |bytes: &[u8]| {
            let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            std::io::Write::write_all(&mut out, bytes).unwrap();
            out.finish().unwrap()
        };
        assert_eq!(unpack(pack(b"<rss/>")).unwrap(), b"<rss/>");
        assert_eq!(unpack(b"<rss/>".to_vec()).unwrap(), b"<rss/>");
        assert!(unpack(pack(&vec![b' '; MAX_FEED + 1])).is_err());
    }
}
