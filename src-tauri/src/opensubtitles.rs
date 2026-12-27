//! A client for the OpenSubtitles.com REST API: searching, signing in and
//! downloading. (VLC's VLSub uses the older opensubtitles.org XML-RPC
//! service, which is closed to third-party apps.)
//!
//! Nothing here runs on its own: a request is only made when the user opens
//! the subtitle search, searches or downloads. Everything that comes back is
//! treated as untrusted: answers are capped and read leniently, and a
//! download must turn out to be a text subtitle file.
//!
//! The API wants every app to have its own key and to name itself in the
//! user agent. The key is meant to ship in the app; it only counts requests.

use std::io::{Read, Seek, SeekFrom};
use std::sync::OnceLock;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};

use crate::container::Source;

/// ReVLC's API key, given at build time (the release workflow passes the
/// repository secret of the same name). Empty in a build made without it:
/// users then enter their own in the search window or Settings.
pub const BUILT_IN_KEY: &str = match option_env!("REVLC_OPENSUBTITLES_KEY") {
    Some(key) => key,
    None => "",
};
const BASE: &str = "https://api.opensubtitles.com/api/v1";
/// The format OpenSubtitles asks for: the app's name, then its version.
const AGENT: &str = concat!("ReVLC v", env!("CARGO_PKG_VERSION"));

/// The most read of an answer, and of a subtitle file (also once unpacked).
const MAX_ANSWER: u64 = 4 * 1024 * 1024;
const MAX_SUBTITLE: u64 = 5 * 1024 * 1024;
/// Bytes the movie hash takes from each end of the file.
const HASH_CHUNK: u64 = 64 * 1024;

/// What went wrong, so the UI can offer the right next step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Offline,
    /// The day's downloads are used up.
    Limit,
    /// The user name, password or saved login was refused, or one is needed.
    Login,
    /// There's no API key, or it was refused.
    Key,
    Other,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Problem {
    pub kind: Kind,
    pub text: String,
}

impl Problem {
    pub fn new(kind: Kind, text: impl Into<String>) -> Self {
        Self { kind, text: text.into() }
    }
}

impl From<String> for Problem {
    fn from(text: String) -> Self {
        Self::new(Kind::Other, text)
    }
}

/// One subtitle file found.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub file_id: u64,
    /// OpenSubtitles' language code ("en", "pt-br").
    pub language: String,
    /// The release the subtitles were made for.
    pub release: String,
    /// The film or episode: "Sintel (2010)", "Vikings S02E01 · Brother's War".
    pub title: String,
    pub downloads: u64,
    /// Out of 10; 0 without votes.
    pub rating: f64,
    /// Made for exactly this video file.
    pub hash_match: bool,
    pub hearing_impaired: bool,
    pub trusted: bool,
    /// Translated by a machine.
    pub machine: bool,
    /// Only the parts in another language.
    pub foreign_parts: bool,
}

#[derive(Debug, Default, PartialEq)]
pub struct Page {
    pub items: Vec<Found>,
    pub pages: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Search {
    /// Lower-case OpenSubtitles codes; none means every language.
    pub languages: Vec<String>,
    pub title: String,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub page: u32,
}

#[derive(Debug, PartialEq)]
pub struct Login {
    pub token: String,
    /// The server to use while signed in, if not the usual one.
    pub host: Option<String>,
}

/// Leave to download one file.
#[derive(Debug, PartialEq)]
pub struct Grant {
    pub link: String,
    pub remaining: Option<i64>,
}

/// A failed download request.
#[derive(Debug, PartialEq)]
pub enum Refused {
    /// The login token has run out or was ended elsewhere.
    Token,
    Other(Problem),
}

pub struct Api {
    base: String,
    key: String,
}

type Client = reqwest::blocking::Client;

fn build(redirects: reqwest::redirect::Policy) -> Option<Client> {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(25))
        .redirect(redirects)
        .user_agent(AGENT)
        .build()
        .ok()
}

/// For API requests. The API redirects addresses it would write another
/// way; the key goes along, so only within the same server.
fn api_client() -> Result<&'static Client, Problem> {
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    let policy = || {
        reqwest::redirect::Policy::custom(|attempt| {
            let same = attempt.previous().last().is_some_and(|from| from.origin() == attempt.url().origin());
            if same && attempt.previous().len() < 5 { attempt.follow() } else { attempt.stop() }
        })
    };
    CLIENT.get_or_init(|| build(policy())).as_ref().ok_or_else(no_client)
}

/// For the subtitle files, which are asked for without the key or login.
fn file_client() -> Result<&'static Client, Problem> {
    static CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    let policy = || {
        reqwest::redirect::Policy::custom(|attempt| {
            if attempt.url().scheme() == "https" && attempt.previous().len() < 5 { attempt.follow() } else { attempt.stop() }
        })
    };
    CLIENT.get_or_init(|| build(policy())).as_ref().ok_or_else(no_client)
}

/// Sends a request, trying again when the connection is cut while it's being
/// made: some networks do that to about half of those to OpenSubtitles.
/// Nothing was sent by then, so a download can't count twice.
fn connected(make: impl Fn() -> reqwest::blocking::RequestBuilder) -> Result<reqwest::blocking::Response, Problem> {
    let mut tries = 0;
    loop {
        tries += 1;
        match make().send() {
            Err(e) if e.is_connect() && !e.is_timeout() && tries < 6 => std::thread::sleep(Duration::from_millis(150)),
            result => return result.map_err(offline),
        }
    }
}

fn no_client() -> Problem {
    Problem::new(Kind::Other, "Couldn't start the connection to OpenSubtitles")
}

fn offline(_: impl std::fmt::Display) -> Problem {
    Problem::new(Kind::Offline, "Couldn't reach OpenSubtitles. Check your internet connection")
}

fn unexpected() -> Problem {
    Problem::new(Kind::Other, "OpenSubtitles sent something unexpected. Try again later")
}

/// Reads at most `max` bytes; `None` if there's more.
fn read_capped(from: impl Read, max: u64) -> std::io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    from.take(max + 1).read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= max).then_some(bytes))
}

/// Text from the service on one line, without control characters and not too long.
fn tidy(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    line.chars().filter(|c| !c.is_control()).take(200).collect()
}

/// What the service said was wrong ("message", or the first of "errors").
fn message(body: &Value) -> String {
    let text = body["message"].as_str().or_else(|| body["errors"][0].as_str());
    tidy(text.unwrap_or_default())
}

/// "07 hours and 05 minutes" → "7 hours and 5 minutes".
fn reset_time(body: &Value) -> Option<String> {
    let text = tidy(body["reset_time"].as_str()?);
    let words: Vec<&str> = text.split(' ').map(|w| if w.len() > 1 && w.bytes().all(|b| b.is_ascii_digit()) { w.trim_start_matches('0') } else { w }).collect();
    let text = words.iter().map(|w| if w.is_empty() { "0" } else { w }).collect::<Vec<_>>().join(" ");
    (text.starts_with(|c: char| c.is_ascii_digit()) && text.len() < 60).then_some(text)
}

/// The problem behind an answer that isn't a success.
fn problem(status: u16, body: &Value) -> Problem {
    match status {
        403 => Problem::new(Kind::Key, "OpenSubtitles didn't accept the API key"),
        406 => {
            let again = reset_time(body).map_or_else(|| "Try again tomorrow".into(), |t| format!("Try again in {t}"));
            Problem::new(Kind::Limit, format!("You've used all of today's downloads from OpenSubtitles. {again}"))
        }
        429 => Problem::new(Kind::Other, "OpenSubtitles is getting too many requests. Wait a few seconds and try again"),
        500.. => Problem::new(Kind::Other, "OpenSubtitles is having problems right now. Try again later"),
        _ => match message(body) {
            m if m.is_empty() => unexpected(),
            m => Problem::new(Kind::Other, format!("OpenSubtitles couldn't do that: {m}")),
        },
    }
}

impl Api {
    pub fn new(key: &str) -> Self {
        // Debug builds can be pointed at a stand-in server.
        let base = std::env::var("REVLC_OPENSUBTITLES_API").ok().filter(|_| cfg!(debug_assertions));
        Self { base: base.unwrap_or_else(|| BASE.into()), key: key.into() }
    }

    #[cfg(test)]
    pub fn at(base: &str) -> Self {
        Self { base: base.into(), key: "test-key".into() }
    }

    /// Sends a request, once more if the service asks to slow down.
    fn send(&self, make: impl Fn(&Client) -> reqwest::blocking::RequestBuilder) -> Result<(u16, Value), Problem> {
        let client = api_client()?;
        let mut tries = 0;
        loop {
            let response = connected(|| make(client).header("Api-Key", &self.key).header("Accept", "application/json"))?;
            let status = response.status().as_u16();
            tries += 1;
            if status == 429 && tries == 1 {
                let wait = response.headers().get("retry-after").and_then(|v| v.to_str().ok()?.parse::<u64>().ok()).unwrap_or(1);
                if wait <= 3 {
                    std::thread::sleep(Duration::from_secs(wait.max(1)));
                    continue;
                }
            }
            let body = read_capped(response, MAX_ANSWER).map_err(offline)?.unwrap_or_default();
            return Ok((status, serde_json::from_slice(&body).unwrap_or(Value::Null)));
        }
    }

    fn found(&self, params: Vec<(&str, String)>) -> Result<Page, Problem> {
        let url = format!("{}/subtitles?{}", self.base, query_string(params));
        match self.send(|c| c.get(&url))? {
            (200, body) => parse_page(&body).ok_or_else(unexpected),
            (401, _) => Err(Problem::new(Kind::Key, "OpenSubtitles didn't accept the API key")),
            (status, body) => Err(problem(status, &body)),
        }
    }

    /// Subtitles made for exactly the file with this size and hash.
    pub fn search_hash(&self, search: &Search, size: u64, hash: &str) -> Result<Page, Problem> {
        let mut params = vec![("moviehash", hash.to_string()), ("moviebytesize", size.to_string())];
        params.extend(common(search));
        self.found(params)
    }

    pub fn search_name(&self, search: &Search) -> Result<Page, Problem> {
        let mut params = vec![("query", search.title.trim().to_lowercase())];
        params.extend(search.season.map(|n| ("season_number", n.to_string())));
        params.extend(search.episode.map(|n| ("episode_number", n.to_string())));
        params.extend(common(search));
        self.found(params)
    }

    pub fn login(&self, user: &str, password: &str) -> Result<Login, Problem> {
        let url = format!("{}/login", self.base);
        let body = json!({ "username": user, "password": password });
        match self.send(|c| c.post(&url).json(&body))? {
            (200, answer) => {
                let token = answer["token"].as_str().filter(|t| !t.is_empty()).ok_or_else(unexpected)?;
                // Only OpenSubtitles' own servers get the token.
                let host = answer["base_url"].as_str().filter(|h| {
                    h.strip_suffix(".opensubtitles.com").is_some_and(|name| !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
                });
                Ok(Login { token: token.into(), host: host.map(String::from) })
            }
            (400 | 401, _) => Err(Problem::new(Kind::Login, "Wrong user name or password. OpenSubtitles wants your user name, not your email address")),
            (status, answer) => Err(problem(status, &answer)),
        }
    }

    /// Ends a login on the server too.
    pub fn logout(&self, login: &Login) {
        let url = format!("{}/logout", self.base_for(login));
        let _ = self.send(|c| c.delete(&url).bearer_auth(&login.token));
    }

    fn base_for(&self, login: &Login) -> String {
        match &login.host {
            Some(host) if self.base == BASE => format!("https://{host}/api/v1"),
            _ => self.base.clone(),
        }
    }

    /// Asks to download a file, which counts towards the day's limit.
    pub fn grant(&self, file_id: u64, login: Option<&Login>) -> Result<Grant, Refused> {
        let url = format!("{}/download", login.map_or_else(|| self.base.clone(), |l| self.base_for(l)));
        let body = json!({ "file_id": file_id, "sub_format": "srt" });
        let (status, answer) = self
            .send(|c| {
                let request = c.post(&url).json(&body);
                match login {
                    Some(l) => request.bearer_auth(&l.token),
                    None => request,
                }
            })
            .map_err(Refused::Other)?;
        match (status, login) {
            (200, _) => match answer["link"].as_str() {
                Some(link) => Ok(Grant { link: link.into(), remaining: answer["remaining"].as_i64().filter(|n| *n >= 0) }),
                None => Err(Refused::Other(problem(status, &answer))),
            },
            (401, Some(_)) => Err(Refused::Token),
            // The key doesn't allow downloads without an account.
            (401, None) => Err(Refused::Other(Problem::new(Kind::Login, "Sign in to OpenSubtitles to download subtitles"))),
            _ => Err(Refused::Other(problem(status, &answer))),
        }
    }

    /// Downloads the file at a [`Grant`]'s link: its text, and the extension it should have.
    pub fn fetch(&self, link: &str) -> Result<(Vec<u8>, &'static str), Problem> {
        // Anything but a secure address is refused (a stand-in server's own is fine).
        if !link.starts_with("https://") && !(self.base != BASE && link.starts_with(&self.base)) {
            return Err(unexpected());
        }
        let client = file_client()?;
        let response = connected(|| client.get(link))?;
        if !response.status().is_success() {
            return Err(problem(response.status().as_u16(), &Value::Null));
        }
        let bytes = read_capped(response, MAX_SUBTITLE).map_err(offline)?.ok_or_else(not_subtitles)?;
        subtitle_text(bytes)
    }
}

fn common(search: &Search) -> Vec<(&'static str, String)> {
    let mut params = Vec::new();
    if !search.languages.is_empty() {
        let mut languages = search.languages.clone();
        languages.sort();
        languages.dedup();
        params.push(("languages", languages.join(",")));
    }
    if search.page > 1 {
        params.push(("page", search.page.to_string()));
    }
    params
}

/// A query string written the way the API wants it (it redirects others):
/// sorted by name, spaces as "+".
fn query_string(mut params: Vec<(&str, String)>) -> String {
    params.sort();
    let encode = |s: &str| -> String {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b',' => (b as char).to_string(),
                b' ' => "+".into(),
                _ => format!("%{b:02X}"),
            })
            .collect()
    };
    params.iter().map(|(k, v)| format!("{k}={}", encode(v))).collect::<Vec<_>>().join("&")
}

/// Reads a page of results. One that can't be read is left out; `None` if
/// the answer isn't a list of results at all.
fn parse_page(body: &Value) -> Option<Page> {
    let mut items = Vec::new();
    for entry in body["data"].as_array()? {
        let a = &entry["attributes"];
        let flag = |name: &str| a[name].as_bool().unwrap_or(false);
        let text = |v: &Value| tidy(v.as_str().unwrap_or_default());
        let rank = a["uploader"]["rank"].as_str().unwrap_or_default();
        let files = a["files"].as_array().map(Vec::as_slice).unwrap_or_default();
        for file in files {
            let Some(file_id) = file["file_id"].as_u64() else { continue };
            let mut release = [&a["release"], &file["file_name"], &a["slug"]].into_iter().map(text).find(|t| !t.is_empty()).unwrap_or_default();
            // A film split over several discs has a file for each.
            if files.len() > 1 {
                release.push_str(&format!(" (CD {})", file["cd_number"].as_u64().unwrap_or(1)));
            }
            items.push(Found {
                file_id,
                language: text(&a["language"]).to_lowercase(),
                release,
                title: feature_title(&a["feature_details"]),
                downloads: a["download_count"].as_u64().unwrap_or(0),
                rating: a["ratings"].as_f64().unwrap_or(0.0).clamp(0.0, 10.0),
                hash_match: flag("moviehash_match"),
                hearing_impaired: flag("hearing_impaired"),
                trusted: flag("from_trusted") || rank.eq_ignore_ascii_case("trusted member"),
                machine: flag("ai_translated") || flag("machine_translated"),
                foreign_parts: flag("foreign_parts_only"),
            });
        }
    }
    Some(Page { items, pages: body["total_pages"].as_u64().unwrap_or(1).min(1000) as u32 })
}

fn feature_title(feature: &Value) -> String {
    let title = tidy(feature["title"].as_str().unwrap_or_default());
    match (feature["parent_title"].as_str(), feature["season_number"].as_u64(), feature["episode_number"].as_u64()) {
        (Some(show), Some(season), Some(episode)) => {
            let own = if title.is_empty() { String::new() } else { format!(" · {title}") };
            format!("{} S{season:02}E{episode:02}{own}", tidy(show))
        }
        _ => match feature["year"].as_u64().filter(|y| *y > 0) {
            Some(year) if !title.is_empty() => format!("{title} ({year})"),
            _ => title,
        },
    }
}

fn not_subtitles() -> Problem {
    Problem::new(Kind::Other, "That download isn't a text subtitle file. Try another one")
}

/// Checks that a download is text subtitles, unpacking gzip, and says which
/// format. Archives, pictures and web pages are refused.
fn subtitle_text(mut bytes: Vec<u8>) -> Result<(Vec<u8>, &'static str), Problem> {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        bytes = read_capped(flate2::read::GzDecoder::new(&bytes[..]), MAX_SUBTITLE).ok().flatten().ok_or_else(not_subtitles)?;
    }
    let wide: Option<fn([u8; 2]) -> u16> = match bytes.get(..2) {
        Some([0xff, 0xfe]) => Some(u16::from_le_bytes),
        Some([0xfe, 0xff]) => Some(u16::from_be_bytes),
        _ => None,
    };
    if let Some(unit) = wide {
        let units: Vec<u16> = bytes[2..].as_chunks::<2>().0.iter().map(|c| unit(*c)).collect();
        bytes = String::from_utf16_lossy(&units).into_bytes();
    }
    if bytes.contains(&0) {
        return Err(not_subtitles());
    }
    // Only the format is read from this; the bytes are kept as they came.
    let text = String::from_utf8_lossy(&bytes);
    let text = text.trim_start_matches(['\u{feff}', '\r', '\n', ' ', '\t']);
    let timed = |line: &str| line.split_once("-->").is_some_and(|(start, _)| start.trim().starts_with(|c: char| c.is_ascii_digit()));
    let frames = |line: &str| line.strip_prefix('{').and_then(|l| l.split_once('}')).is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let format = if text.starts_with("WEBVTT") {
        "vtt"
    } else if text.get(..13).is_some_and(|s| s.eq_ignore_ascii_case("[Script Info]")) {
        "ass"
    } else if text.lines().take(200).any(timed) {
        "srt"
    } else if text.lines().take(5).any(frames) {
        "sub"
    } else {
        return Err(not_subtitles());
    };
    Ok((bytes, format))
}

/// OpenSubtitles' hash of a video: its size plus the first and last 64 KB,
/// added up as 64-bit numbers. Returns (size, hash); `None` for a file too
/// small to have one or that can't be read.
pub fn movie_hash(video: &mut Source) -> Option<(u64, String)> {
    let size = video.len();
    let mut ends = [vec![0u8; HASH_CHUNK as usize], vec![0u8; HASH_CHUNK as usize]];
    for (start, chunk) in [0, size.checked_sub(HASH_CHUNK)?].into_iter().zip(&mut ends) {
        video.seek(SeekFrom::Start(start)).ok()?;
        video.read_exact(chunk).ok()?;
    }
    Some((size, hash_ends(size, &ends)))
}

fn hash_ends(size: u64, ends: &[Vec<u8>; 2]) -> String {
    let words = ends.iter().flat_map(|chunk| chunk.as_chunks::<8>().0);
    let hash = words.fold(size, |hash, word| hash.wrapping_add(u64::from_le_bytes(*word)));
    format!("{hash:016x}")
}

/// [`movie_hash`] of a web video that's being played, from what's been
/// downloaded of it where possible.
pub fn playing_hash(uri: &str) -> Option<(u64, String)> {
    let (size, ends) = crate::webcache::ends(uri, HASH_CHUNK)?;
    Some((size, hash_ends(size, &ends)))
}

#[cfg(test)]
pub mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    use super::*;

    /// Stands in for OpenSubtitles: gives the answers in turn, and keeps
    /// what it was asked. "BASE" in an answer becomes its own address.
    pub struct Stub {
        pub base: String,
        requests: Arc<Mutex<Vec<String>>>,
    }

    pub fn answer(status: u16, body: &str) -> (u16, Vec<u8>) {
        (status, body.into())
    }

    impl Stub {
        pub fn start(answers: Vec<(u16, Vec<u8>)>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let requests = Arc::new(Mutex::new(Vec::new()));
            let (own, kept) = (base.clone(), Arc::clone(&requests));
            std::thread::spawn(move || {
                for (status, body) in answers {
                    let Ok((stream, _)) = listener.accept() else { return };
                    let mut reader = BufReader::new(stream);
                    let (mut head, mut length) = (String::new(), 0);
                    loop {
                        let mut line = String::new();
                        reader.read_line(&mut line).unwrap();
                        if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            length = n.trim().parse().unwrap();
                        }
                        if line.trim().is_empty() {
                            break;
                        }
                        head.push_str(&line);
                    }
                    let mut sent = vec![0; length];
                    reader.read_exact(&mut sent).unwrap();
                    kept.lock().unwrap().push(format!("{head}\n{}", String::from_utf8_lossy(&sent)));
                    let body = match String::from_utf8(body) {
                        Ok(text) => text.replace("BASE", &own).into_bytes(),
                        Err(e) => e.into_bytes(),
                    };
                    let head = format!("HTTP/1.1 {status} X\r\nRetry-After: 1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let mut stream = reader.into_inner();
                    let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(&body));
                }
            });
            Self { base, requests }
        }

        pub fn requests(&self) -> Vec<String> {
            self.requests.lock().unwrap().clone()
        }
    }

    const SRT: &str = "1\r\n00:00:01,000 --> 00:00:02,000\r\nHello\r\n";

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        out.write_all(bytes).unwrap();
        out.finish().unwrap()
    }

    #[test]
    fn results_are_read_leniently() {
        // The shape the service answers with, plus entries that are off.
        let body = json!({ "total_pages": 3, "data": [
            { "attributes": { "language": "en", "download_count": 321046, "hearing_impaired": true, "ratings": 8.3, "from_trusted": false,
                "ai_translated": false, "machine_translated": false, "release": "Vikings.S02E01.HDTV\n.x264", "uploader": { "rank": "Trusted member" },
                "feature_details": { "feature_type": "Episode", "year": 2014, "title": "Brother's War", "parent_title": "Vikings", "season_number": 2, "episode_number": 1 },
                "files": [{ "file_id": 3166793, "cd_number": 1, "file_name": "x" }], "moviehash_match": true } },
            { "attributes": { "language": "pt-BR", "release": "", "ratings": "n/a", "machine_translated": true, "feature_details": { "title": "Sintel", "year": 2010 },
                "files": [{ "file_id": 1, "cd_number": 1, "file_name": "a" }, { "file_id": 2, "cd_number": 2, "file_name": "b" }, { "file_id": "three" }] } },
            { "attributes": null }, 7
        ]});
        let page = parse_page(&body).unwrap();
        assert_eq!(page.pages, 3);
        assert_eq!(page.items[0], Found {
            file_id: 3166793, language: "en".into(), release: "Vikings.S02E01.HDTV .x264".into(), title: "Vikings S02E01 · Brother's War".into(),
            downloads: 321046, rating: 8.3, hash_match: true, hearing_impaired: true, trusted: true, machine: false, foreign_parts: false,
        });
        assert_eq!(page.items[2].release, "b (CD 2)");
        assert_eq!((page.items.len(), page.items[1].title.as_str(), page.items[1].language.as_str(), page.items[1].machine), (3, "Sintel (2010)", "pt-br", true));
        assert_eq!(parse_page(&json!({ "message": "no" })), None);
    }

    #[test]
    fn requests_name_the_app_and_are_written_the_apis_way() {
        let stub = Stub::start(vec![answer(200, r#"{"data":[]}"#)]);
        let search = Search { languages: vec!["fr".into(), "en".into()], title: " Amélie & Co ".into(), season: Some(1), episode: Some(2), page: 2 };
        Api::at(&stub.base).search_name(&search).unwrap();
        let request = &stub.requests()[0];
        assert!(request.starts_with("GET /subtitles?episode_number=2&languages=en,fr&page=2&query=am%C3%A9lie+%26+co&season_number=1 HTTP/1.1"), "{request}");
        assert!(request.contains(&format!("user-agent: ReVLC v{}", env!("CARGO_PKG_VERSION"))) && request.contains("api-key: test-key"), "{request}");
    }

    #[test]
    fn problems_say_what_to_do() {
        let ask = |answers: Vec<(u16, Vec<u8>)>| Api::at(&Stub::start(answers).base).grant(1, None).unwrap_err();
        let said = |refused| match refused {
            Refused::Other(p) => (p.kind, p.text),
            Refused::Token => panic!("no token was sent"),
        };
        let (kind, text) = said(ask(vec![answer(406, r#"{"requests":6,"remaining":-1,"message":"…","reset_time":"07 hours and 05 minutes"}"#)]));
        assert_eq!((kind, text.as_str()), (Kind::Limit, "You've used all of today's downloads from OpenSubtitles. Try again in 7 hours and 5 minutes"));
        assert_eq!(said(ask(vec![answer(401, "{}")])).0, Kind::Login);
        assert_eq!(said(ask(vec![answer(403, "<html>")])).0, Kind::Key);
        assert!(said(ask(vec![answer(503, "<html>")])).1.contains("having problems"));
        assert!(said(ask(vec![answer(200, r#"{"message":"Invalid file_id"}"#)])).1.ends_with("Invalid file_id"));
        // Asked to slow down: tried once more, then said.
        assert!(said(ask(vec![answer(429, "{}"), answer(429, "{}")])).1.contains("too many requests"));
        let wrong = Api::at(&Stub::start(vec![answer(401, "{}")]).base).login("me", "pw").unwrap_err();
        assert_eq!(wrong.kind, Kind::Login);
        // Nobody listening there.
        assert_eq!(said(Api::at("http://127.0.0.1:9").grant(1, None).unwrap_err()).0, Kind::Offline);
    }

    #[test]
    fn only_text_subtitles_are_taken() {
        let format = |bytes: &[u8]| subtitle_text(bytes.to_vec()).ok().map(|(_, format)| format);
        assert_eq!(format(SRT.as_bytes()), Some("srt"));
        assert_eq!(format(format!("\u{feff}{SRT}").as_bytes()), Some("srt"));
        // Old encodings are kept as they are.
        assert_eq!(format(&[SRT.as_bytes(), b"caf\xe9"].concat()), Some("srt"));
        assert_eq!(format(b"WEBVTT\n\n00:01.000 --> 00:02.000\nHi"), Some("vtt"));
        assert_eq!(format(b"[Script Info]\nTitle: x"), Some("ass"));
        assert_eq!(format(b"{25}{50}Hello"), Some("sub"));
        let wide: Vec<u8> = [0xff, 0xfe].into_iter().chain(SRT.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        assert_eq!(subtitle_text(wide).unwrap().0, SRT.as_bytes());
        assert_eq!(subtitle_text(gzip(SRT.as_bytes())).unwrap().0, SRT.as_bytes());

        assert_eq!(format(b"<!doctype html><!-- a --><p>1 --> 2"), None);
        assert_eq!(format(b"PK\x03\x04film.srt"), None);
        assert_eq!(format(b"\x7fELF\0\0"), None);
        assert_eq!(format(b""), None);
        // A small file that unpacks into a huge one is cut off.
        let bomb = [SRT.as_bytes(), &vec![b' '; 2 * MAX_SUBTITLE as usize]].concat();
        assert_eq!(format(&gzip(&bomb)), None);
    }

    #[test]
    fn files_only_come_from_secure_addresses() {
        let api = Api::new("k");
        assert!(api.fetch("http://example.org/a.srt").is_err());
        assert!(api.fetch("file:///etc/passwd").is_err());
    }

    #[test]
    fn hashes_a_video_like_opensubtitles() {
        let path = std::env::temp_dir().join(format!("revlc-moviehash-{}", std::process::id()));
        // Worked out separately with the published algorithm.
        let bytes: Vec<u8> = (0..200_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(movie_hash(&mut Source::file(&path).unwrap()), Some((200_000, "89adc5f30f3445b5".into())));
        std::fs::write(&path, &bytes[..60_000]).unwrap();
        assert_eq!(movie_hash(&mut Source::file(&path).unwrap()), None);
        let _ = std::fs::remove_file(&path);
    }
}
