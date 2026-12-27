//! Add-ons: web services that speak Stremio's add-on protocol, which list
//! films and series (catalogs), describe them, and say where they can be
//! played from. The user adds each by its manifest's address; none come with
//! ReVLC, and nothing is asked of one until Discover or its settings are
//! opened.
//!
//! An address often holds the user's settings and keys for the service, so
//! the list is kept in a file only the user can read, and the page and error
//! messages only ever get the add-on's name and host.

use std::collections::HashSet;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::playlist::Item;
use crate::{Player, Res, Session, Shared, off_main, off_shared, open_externally, store};

const MAX_ANSWER: usize = 32 * 1024 * 1024;
const MAX_PICTURE: usize = 20 * 1024 * 1024;
/// Pictures over this are saved smaller.
const BIG_PICTURE: usize = 700 * 1024;
const PICTURE_SIZE: u32 = 1600;
/// How long pictures are kept.
const KEEP_PICTURES: Duration = Duration::from_secs(14 * 24 * 60 * 60);
/// How long a manifest counts as up to date.
const FRESH: u64 = 6 * 60 * 60;
/// Titles remembered for links played.
const MAX_TITLES: usize = 200;
/// When the next episode is looked for, after one starts: again if that failed.
const LOOK_AFTER: [Duration; 3] = [Duration::from_secs(2), Duration::from_secs(20), Duration::from_secs(120)];

/// An add-on the user added.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    /// The manifest's address.
    url: String,
    #[serde(default = "yes")]
    enabled: bool,
    /// The manifest as last fetched, and when (Unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manifest: Option<Value>,
    #[serde(default)]
    fetched: u64,
}

fn yes() -> bool {
    true
}

impl Saved {
    fn id(&self) -> String {
        hashed(&self.url)
    }
}

/// How the user arranged one of Discover's rows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    /// `<manifest id>:<type>:<catalog id>`
    pub key: String,
    #[serde(default)]
    pub hidden: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saves {
    /// In the user's order: details come from the first that has them.
    addons: Vec<Saved>,
    /// The rows the user arranged, in order. Others come after.
    rows: Vec<Row>,
}

/// What a link was played as.
#[derive(Clone, Serialize, Deserialize)]
struct Title {
    /// A hash of the link, which can hold keys.
    link: String,
    title: String,
    /// The address of a picture of it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    art: String,
    /// What film or episode it is (`kind`, `id`), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    media: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    episode: Option<Episode>,
}

impl Title {
    fn identity(&self) -> Option<(&str, &str)> {
        if let Some(e) = &self.episode {
            Some((&e.kind, &e.video))
        } else if let Some((kind, id)) = &self.media {
            Some((kind, id))
        } else {
            None
        }
    }

    /// Whether another link is of the same episode or film.
    fn is(&self, other: &Title) -> bool {
        match (self.identity(), other.identity()) {
            (Some(a), Some(b)) => a == b,
            // Only fall back to title for older records stored without an id.
            _ => self.title == other.title,
        }
    }
}

/// Which episode a link is, and what it was picked as, to find the next one like it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Episode {
    kind: String,
    series: String,
    video: String,
    /// The add-on the link came from.
    #[serde(default)]
    addon: String,
    /// The add-on's own mark for links that go together (the same release, say).
    #[serde(default)]
    group: String,
    /// What the add-on called the link, often its quality.
    #[serde(default)]
    name: String,
}

struct State {
    saves: Saves,
    titles: Vec<Title>,
    /// Why an add-on's manifest couldn't be fetched, by the add-on's id.
    problems: std::collections::HashMap<String, String>,
}

/// The user's add-ons, read when first needed.
pub struct Addons {
    file: PathBuf,
    titles: PathBuf,
    state: Mutex<Option<State>>,
}

struct Loaded<'a>(MutexGuard<'a, Option<State>>);

impl std::ops::Deref for Loaded<'_> {
    type Target = State;
    fn deref(&self) -> &State {
        self.0.as_ref().expect("loaded")
    }
}

impl std::ops::DerefMut for Loaded<'_> {
    fn deref_mut(&mut self) -> &mut State {
        self.0.as_mut().expect("loaded")
    }
}

impl Addons {
    pub fn new(data_dir: &Path) -> Self {
        Self { file: data_dir.join("addons.json"), titles: data_dir.join("addon-titles.json"), state: Mutex::new(None) }
    }

    fn state(&self) -> Loaded<'_> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.is_none() {
            let saves = store::read_json(&self.file).ok().flatten().unwrap_or_default();
            *state = Some(State { saves, titles: store::read_list(&self.titles), problems: Default::default() });
        }
        Loaded(state)
    }

    /// Changes what's saved, keeping the old if saving fails.
    fn change(&self, work: impl FnOnce(&mut Saves) -> Res) -> Res {
        let mut state = self.state();
        let mut new = state.saves.clone();
        work(&mut new)?;
        store::write_json_private(&self.file, &new, false)?;
        state.saves = new;
        Ok(())
    }

    fn views(&self) -> Vec<View> {
        let state = self.state();
        state.saves.addons.iter().map(|a| view(a, &state)).collect()
    }

    fn get(&self, id: &str) -> Result<Saved, String> {
        self.state().saves.addons.iter().find(|a| a.id() == id).cloned().ok_or_else(|| "That add-on was removed".into())
    }

    /// The add-ons that are on and offer `resource` for this title.
    fn offering(&self, resource: &str, kind: &str, id: &str) -> Vec<Saved> {
        let state = self.state();
        state.saves.addons.iter().filter(|a| a.enabled && a.manifest.as_ref().is_some_and(|m| supports(m, resource, kind, id))).cloned().collect()
    }

    /// What the link `url` was played as, if it came from an add-on.
    pub fn title(&self, url: &str) -> Option<String> {
        self.played(url).map(|t| t.title)
    }

    /// The address of a picture for the link `url`, if it came from an add-on.
    pub fn art(&self, url: &str) -> Option<String> {
        self.played(url).map(|t| t.art).filter(|art| on_the_web(art))
    }

    fn played(&self, url: &str) -> Option<Title> {
        // Links played before the first add-on was added aren't from one.
        if self.state.lock().unwrap_or_else(|e| e.into_inner()).is_none() && !self.titles.exists() {
            return None;
        }
        let link = hashed(url);
        self.state().titles.iter().find(|t| t.link == link).cloned()
    }

    /// Which of `others` are links to what `url` is a link to.
    pub fn same(&self, url: &str, others: &[String]) -> Vec<String> {
        let Some(this) = self.played(url) else { return Vec::new() };
        let state = self.state();
        let is_same = |other: &&String| {
            let link = hashed(other);
            *other != url && state.titles.iter().any(|t| t.link == link && t.is(&this))
        };
        others.iter().filter(is_same).cloned().collect()
    }

    fn remember(&self, url: &str, title: &str, art: &str, media: Option<(String, String)>, episode: Option<Episode>) {
        let mut state = self.state();
        let link = hashed(url);
        state.titles.retain(|t| t.link != link);
        state.titles.insert(0, Title { link, title: title.into(), art: art.into(), media, episode });
        state.titles.truncate(MAX_TITLES);
        // Without it, the link goes by its own title next time.
        let _ = store::write_json_private(&self.titles, &state.titles, false);
    }
}

fn hashed(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().take(10).map(|b| format!("{b:02x}")).collect()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

// Reading what add-ons send ---------------------------------------------------
//
// Their answers vary a lot (a year is a number or a string, a list is one
// value), so fields are picked out one by one and odd ones left out.

/// A text field, whether sent as text or a number.
fn text(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn first_text(v: &Value, keys: &[&str]) -> String {
    keys.iter().map(|k| text(v, k)).find(|s| !s.is_empty()).unwrap_or_default()
}

/// A list of texts, whether sent as one, as a single text, or as objects with a name.
fn texts(v: &Value, key: &str) -> Vec<String> {
    match v.get(key) {
        Some(Value::Array(list)) => list
            .iter()
            .filter_map(|x| x.as_str().map(String::from).or_else(|| x.get("name")?.as_str().map(String::from)))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        Some(Value::String(s)) if !s.trim().is_empty() => vec![s.trim().to_string()],
        _ => Vec::new(),
    }
}

fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// Whether a web address is one to fetch or play.
fn on_the_web(url: &str) -> bool {
    crate::container::source::is_http(url)
}

/// Whether the manifest offers `resource` for a title of this type and id.
fn supports(manifest: &Value, resource: &str, kind: &str, id: &str) -> bool {
    let Some(entry) = list(manifest, "resources").iter().find(|r| r.as_str() == Some(resource) || r.get("name").and_then(Value::as_str) == Some(resource)) else {
        return false;
    };
    let of = |key: &str| if entry.is_object() && entry.get(key).is_some() { texts(entry, key) } else { texts(manifest, key) };
    let (types, prefixes) = (of("types"), of("idPrefixes"));
    (types.is_empty() || types.iter().any(|t| t == kind)) && (prefixes.is_empty() || prefixes.iter().any(|p| id.starts_with(p.as_str())))
}

/// One of an add-on's lists of titles.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    key: String,
    /// The add-on's id here.
    addon: String,
    kind: String,
    id: String,
    name: String,
    /// The genres (or years, languages…) it can be narrowed to.
    genres: Vec<String>,
    /// It only answers for one of them.
    needs_genre: bool,
    search: bool,
    /// It lists titles without being asked for anything in particular.
    browse: bool,
    /// It has more than one page.
    pages: bool,
    hidden: bool,
}

fn catalogs(manifest: &Value, addon: &str, rows: &[Row]) -> Vec<Catalog> {
    let from = text(manifest, "id");
    list(manifest, "catalogs")
        .iter()
        .filter_map(|c| {
            let (kind, id) = (text(c, "type"), text(c, "id"));
            if kind.is_empty() || id.is_empty() {
                return None;
            }
            // The current way to say what it takes, and the one before.
            let mut takes = texts(c, "extraSupported");
            let mut needs = texts(c, "extraRequired");
            let mut genres = texts(c, "genres");
            for e in list(c, "extra") {
                let name = text(e, "name");
                if name == "genre" && genres.is_empty() {
                    genres = texts(e, "options");
                }
                if e.get("isRequired").and_then(Value::as_bool) == Some(true) {
                    needs.push(name.clone());
                }
                takes.push(name);
            }
            let has = |list: &[String], name: &str| list.iter().any(|x| x == name);
            let key = format!("{from}:{kind}:{id}");
            Some(Catalog {
                addon: addon.into(),
                name: Some(text(c, "name")).filter(|n| !n.is_empty()).unwrap_or_else(|| id.clone()),
                needs_genre: has(&needs, "genre"),
                search: has(&takes, "search") && needs.iter().all(|n| n == "search"),
                browse: needs.iter().all(|n| n == "genre" && !genres.is_empty()),
                pages: has(&takes, "skip"),
                hidden: rows.iter().any(|r| r.key == key && r.hidden),
                genres,
                key,
                kind,
                id,
            })
        })
        .collect()
}

/// An add-on, as the page is told of it.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    id: String,
    name: String,
    host: String,
    description: String,
    version: String,
    logo: String,
    enabled: bool,
    /// Its settings can be changed on its own page.
    configurable: bool,
    /// Which of "catalogs", "details", "streams" and "subtitles" it has.
    offers: Vec<&'static str>,
    catalogs: Vec<Catalog>,
    /// Why it couldn't be reached last.
    problem: Option<String>,
    /// Its manifest hasn't been fetched for a while.
    stale: bool,
}

fn host(url: &str) -> String {
    Url::parse(url).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default()
}

fn name(addon: &Saved) -> String {
    addon.manifest.as_ref().map(|m| text(m, "name")).filter(|n| !n.is_empty()).unwrap_or_else(|| host(&addon.url))
}

fn view(addon: &Saved, state: &State) -> View {
    let none = Value::Null;
    let m = addon.manifest.as_ref().unwrap_or(&none);
    let id = addon.id();
    let catalogs = catalogs(m, &id, &state.saves.rows);
    let has = |resource: &str| list(m, "resources").iter().any(|r| r.as_str() == Some(resource) || r.get("name").and_then(Value::as_str) == Some(resource));
    let mut offers = Vec::new();
    for (offer, on) in [("catalogs", !catalogs.is_empty()), ("details", has("meta")), ("streams", has("stream")), ("subtitles", has("subtitles"))] {
        if on {
            offers.push(offer);
        }
    }
    View {
        name: name(addon),
        host: host(&addon.url),
        description: text(m, "description"),
        version: text(m, "version"),
        logo: text(m, "logo"),
        enabled: addon.enabled,
        configurable: m.pointer("/behaviorHints/configurable").and_then(Value::as_bool) == Some(true),
        offers,
        catalogs,
        problem: state.problems.get(&id).cloned(),
        stale: addon.manifest.is_none() || now().saturating_sub(addon.fetched) > FRESH,
        id,
    }
}

/// A film or series in a list.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    id: String,
    kind: String,
    name: String,
    poster: String,
    background: String,
    logo: String,
    description: String,
    /// "2008", or "2008-2013" for a series.
    year: String,
    rating: String,
    genres: Vec<String>,
}

fn preview(m: &Value, kind: &str) -> Option<Preview> {
    let (id, name) = (text(m, "id"), text(m, "name"));
    if id.is_empty() || name.is_empty() {
        return None;
    }
    let art = |key: &str| Some(text(m, key)).filter(|u| on_the_web(u)).unwrap_or_default();
    let genres = texts(m, "genres");
    Some(Preview {
        id,
        kind: Some(text(m, "type")).filter(|t| !t.is_empty()).unwrap_or_else(|| kind.into()),
        name,
        poster: art("poster"),
        background: art("background"),
        logo: art("logo"),
        description: text(m, "description"),
        year: first_text(m, &["releaseInfo", "year"]).trim_end_matches('-').replace('-', "–"),
        rating: text(m, "imdbRating"),
        genres: if genres.is_empty() { texts(m, "genre") } else { genres },
    })
}

/// An episode, or another video of a title.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Video {
    id: String,
    title: String,
    season: Option<i64>,
    episode: Option<i64>,
    /// When it comes or came out, as the add-on wrote it (ISO 8601).
    released: String,
    overview: String,
    thumbnail: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Details {
    #[serde(flatten)]
    preview: Preview,
    runtime: String,
    cast: Vec<String>,
    directors: Vec<String>,
    /// What to ask streams for, when it's the title itself that plays.
    video: String,
    videos: Vec<Video>,
}

fn details(m: &Value, kind: &str) -> Option<Details> {
    let preview = preview(m, kind)?;
    let number = |v: &Value, key: &str| v.get(key).and_then(|n| n.as_i64().or_else(|| n.as_str()?.trim().parse().ok()));
    let mut videos: Vec<Video> = list(m, "videos")
        .iter()
        .filter_map(|v| {
            let id = text(v, "id");
            (!id.is_empty()).then(|| Video {
                id,
                title: first_text(v, &["title", "name"]),
                season: number(v, "season"),
                episode: number(v, "episode").or_else(|| number(v, "number")),
                released: first_text(v, &["released", "firstAired"]),
                overview: first_text(v, &["overview", "description"]),
                thumbnail: Some(text(v, "thumbnail")).filter(|u| on_the_web(u)).unwrap_or_default(),
            })
        })
        .collect();
    videos.sort_by_key(|v| (v.season, v.episode));
    let people = |keys: &[&str], extra: &str| {
        let named = keys.iter().map(|k| texts(m, k)).find(|l| !l.is_empty());
        named.unwrap_or_else(|| m.pointer("/app_extras").map(|e| texts(e, extra)).unwrap_or_default())
    };
    let hinted = m.pointer("/behaviorHints/defaultVideoId").and_then(Value::as_str).filter(|id| !id.is_empty());
    Some(Details {
        video: hinted.unwrap_or(&preview.id).to_string(),
        runtime: text(m, "runtime"),
        cast: people(&["cast"], "cast").into_iter().take(8).collect(),
        directors: people(&["director", "directors"], "directors").into_iter().take(3).collect(),
        videos,
        preview,
    })
}

/// Somewhere a title can be played from.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stream {
    /// What the add-on calls it (often its quality), a line or more.
    name: String,
    /// The rest it says, over several lines.
    detail: String,
    file: String,
    /// In bytes, 0 when unknown.
    size: u64,
    /// The link to play. Empty for one ReVLC can't: see `why`.
    url: String,
    /// HTTP headers its server wants.
    headers: Vec<(String, String)>,
    /// "torrent" or "page" when there's no link to play.
    why: Option<&'static str>,
    /// The add-on's own mark for links that go together.
    group: String,
}

/// Trims lines, and drops empty ones and the invisible characters add-ons pad them with.
fn tidy(text: &str) -> String {
    let visible: String = text.chars().filter(|c| !matches!(c, '\u{200b}'..='\u{200f}' | '\u{2060}' | '\u{feff}')).collect();
    let lines = visible.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|l| !l.is_empty());
    lines.collect::<Vec<_>>().join("\n")
}

fn stream(s: &Value) -> Option<Stream> {
    let url = text(s, "url");
    let playable = ["http://", "https://", "rtmp://", "rtmps://", "rtsp://"].iter().any(|p| url.to_ascii_lowercase().starts_with(p));
    let why = match () {
        () if playable => None,
        () if s.get("infoHash").is_some() || url.starts_with("magnet:") => Some("torrent"),
        () => Some("page"),
    };
    let hints = s.get("behaviorHints").unwrap_or(&Value::Null);
    let headers = hints.pointer("/proxyHeaders/request").and_then(Value::as_object);
    let (name, detail) = (tidy(&text(s, "name")), tidy(&first_text(s, &["description", "title"])));
    let file = text(hints, "filename");
    if name.is_empty() && detail.is_empty() && file.is_empty() && !playable {
        return None;
    }
    Some(Stream {
        name,
        detail,
        file,
        size: hints.get("videoSize").and_then(Value::as_u64).unwrap_or(0),
        url: if playable { url } else { String::new() },
        headers: headers.into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect(),
        why,
        group: text(hints, "bingeGroup"),
    })
}

/// The episode after `video` that's out by `today` (an ISO date). A special
/// is only followed by specials: they come before the first season.
fn following<'a>(videos: &'a [Video], video: &str, today: &str) -> Option<&'a Video> {
    let at = videos.iter().position(|v| v.id == video)?;
    let next = videos.get(at + 1)?;
    let same = videos[at].season == next.season || !matches!(videos[at].season, None | Some(0));
    let out = next.released.get(..10).is_none_or(|day| day <= today);
    (same && out).then_some(next)
}

/// The link most like the one `last` was played from: from the same release,
/// else of the same name, else the add-on's first.
fn alike(streams: Vec<Stream>, last: &Episode) -> Option<Stream> {
    let mut links: Vec<Stream> = streams.into_iter().filter(|s| s.why.is_none()).collect();
    let at = links
        .iter()
        .position(|s| !s.group.is_empty() && s.group == last.group)
        .or_else(|| links.iter().position(|s| s.name == last.name))
        .unwrap_or(0);
    (at < links.len()).then(|| links.swap_remove(at))
}

/// Today's date (UTC) as ISO 8601 writes it.
fn today() -> String {
    // Days since 1 March of year 0, in 400-year eras (Howard Hinnant's algorithm).
    let days = (now() / 86_400) as i64 + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1_460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let (month, turned) = if month < 10 { (month + 3, 0) } else { (month - 9, 1) };
    format!("{:04}-{month:02}-{date:02}", era * 400 + year + turned)
}

/// libVLC's options for the headers a link's server wants. It can send these
/// two; a link that needs others may not play.
fn options(headers: &[(String, String)]) -> Vec<String> {
    let option = |(name, value): &(String, String)| {
        let value: String = value.chars().filter(|c| !c.is_control()).collect();
        match name.to_ascii_lowercase().as_str() {
            "user-agent" => Some(format!(":http-user-agent={value}")),
            "referer" | "referrer" => Some(format!(":http-referrer={value}")),
            _ => None,
        }
    };
    headers.iter().filter_map(option).collect()
}

// Asking --------------------------------------------------------------------

/// Percent-encodes one part of an address.
fn encode(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// The address to ask the add-on at `manifest` for `parts`, and `extra`
/// (a search, a page). A query after the manifest's address goes on each.
fn address(manifest: &str, parts: &[&str], extra: &[(&str, String)]) -> String {
    let (base, query) = manifest.find('?').map_or((manifest, ""), |i| manifest.split_at(i));
    let mut address = base.trim_end_matches('/').trim_end_matches("/manifest.json").trim_end_matches('/').to_string();
    for part in parts {
        address.push('/');
        address.push_str(&encode(part));
    }
    if !extra.is_empty() {
        let extra: Vec<_> = extra.iter().map(|(k, v)| format!("{k}={}", encode(v))).collect();
        address.push('/');
        address.push_str(&extra.join("&"));
    }
    format!("{address}.json{query}")
}

/// The manifest's address from what the user pasted.
fn manifest_address(pasted: &str) -> Result<String, String> {
    let wrong = || "Paste the add-on's manifest address. It ends in /manifest.json".to_string();
    let pasted = pasted.trim();
    let url = pasted.strip_prefix("stremio://").map_or_else(|| pasted.to_string(), |rest| format!("https://{rest}"));
    let mut url = Url::parse(&url).map_err(|_| wrong())?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(wrong());
    }
    url.set_fragment(None);
    let path = url.path().trim_end_matches('/').to_string();
    // The configuration page's address is what's in the browser.
    let path = path.strip_suffix("/configure").unwrap_or(&path);
    if !path.ends_with("/manifest.json") {
        url.set_path(&format!("{path}/manifest.json"));
    }
    Ok(url.into())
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
                // Stream add-ons ask many places before they answer.
                .timeout(Duration::from_secs(60))
                .user_agent(concat!("ReVLC/", env!("CARGO_PKG_VERSION")))
                .build()
                .ok()
        })
        .as_ref()
}

/// Fetches `url`. Errors say why, never the address, which can hold keys.
async fn fetch(url: &str, limit: usize) -> Result<Vec<u8>, String> {
    let offline = "couldn't be reached";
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

async fn ask(addon: &Saved, parts: &[&str], extra: &[(&str, String)]) -> Result<Value, String> {
    let body = fetch(&address(&addon.url, parts, extra), MAX_ANSWER).await.map_err(|why| format!("{} {why}", name(addon)))?;
    serde_json::from_slice(&body).map_err(|_| format!("{} sent something unexpected", name(addon)))
}

async fn fetch_manifest(url: &str) -> Result<Value, String> {
    let body = fetch(url, MAX_ANSWER).await?;
    let manifest: Value = serde_json::from_slice(&body).map_err(|_| "isn't an add-on")?;
    let whole = !text(&manifest, "id").is_empty() && !text(&manifest, "name").is_empty() && manifest.get("resources").is_some_and(Value::is_array);
    if whole { Ok(manifest) } else { Err("isn't an add-on".into()) }
}

// Commands --------------------------------------------------------------------

#[tauri::command]
pub async fn addons_list(player: Player) -> Result<Vec<View>, String> {
    off_shared(player, |core| {
        static PRUNED: OnceLock<()> = OnceLock::new();
        PRUNED.get_or_init(|| {
            let dir = core.thumbs_dir.clone();
            let _ = std::thread::Builder::new().name("addons-prune".into()).spawn(move || prune(&dir));
        });
        core.addons.views()
    })
    .await
}

/// Adds an add-on, once its manifest answers.
#[tauri::command]
pub async fn addon_add(player: Player, url: String) -> Result<Vec<View>, String> {
    let shared = player.shared()?.clone();
    let url = manifest_address(&url)?;
    if shared.addons.state().saves.addons.iter().any(|a| a.url == url) {
        return Err("You already have that add-on".into());
    }
    let manifest = fetch_manifest(&url).await.map_err(|why| format!("{} {why}", host(&url)))?;
    if manifest.pointer("/behaviorHints/configurationRequired").and_then(Value::as_bool) == Some(true) {
        return Err(format!("{} has to be set up first. Do that on its page, then paste the address it gives you", text(&manifest, "name")));
    }
    off_shared(player, move |core| {
        core.addons.change(|s| {
            // Asked for twice at once.
            if !s.addons.iter().any(|a| a.url == url) {
                s.addons.push(Saved { url, enabled: true, manifest: Some(manifest), fetched: now() });
            }
            Ok(())
        })?;
        Ok(core.addons.views())
    })
    .await?
}

/// Fetches the manifests of the add-ons that are on again.
#[tauri::command]
pub async fn addons_refresh(player: Player) -> Result<Vec<View>, String> {
    let shared = player.shared()?.clone();
    let on: Vec<Saved> = shared.addons.state().saves.addons.iter().filter(|a| a.enabled).cloned().collect();
    let asked = on.into_iter().map(|a| {
        tauri::async_runtime::spawn(async move {
            let answer = fetch_manifest(&a.url).await;
            (a, answer)
        })
    });
    let mut answers = Vec::new();
    for task in asked.collect::<Vec<_>>() {
        answers.extend(task.await);
    }
    off_shared(player, move |core| {
        let mut problems = Vec::new();
        core.addons.change(|s| {
            for (addon, answer) in answers {
                match answer {
                    Ok(manifest) => {
                        problems.push((addon.id(), None));
                        if let Some(saved) = s.addons.iter_mut().find(|a| a.url == addon.url) {
                            (saved.manifest, saved.fetched) = (Some(manifest), now());
                        }
                    }
                    Err(why) => problems.push((addon.id(), Some(format!("It {why}")))),
                }
            }
            Ok(())
        })?;
        let mut state = core.addons.state();
        for (id, problem) in problems {
            match problem {
                Some(why) => state.problems.insert(id, why),
                None => state.problems.remove(&id),
            };
        }
        drop(state);
        Ok(core.addons.views())
    })
    .await?
}

/// Runs `work` on the add-on's place in the list, and gives the new list.
async fn arrange(player: Player, id: String, work: impl FnOnce(&mut Vec<Saved>, usize) + Send + 'static) -> Result<Vec<View>, String> {
    off_shared(player, move |core| {
        core.addons.change(|s| {
            let at = s.addons.iter().position(|a| a.id() == id).ok_or("That add-on was removed")?;
            work(&mut s.addons, at);
            Ok(())
        })?;
        Ok(core.addons.views())
    })
    .await?
}

#[tauri::command]
pub async fn addon_remove(player: Player, id: String) -> Result<Vec<View>, String> {
    arrange(player, id, |list, at| drop(list.remove(at))).await
}

#[tauri::command]
pub async fn addon_enable(player: Player, id: String, on: bool) -> Result<Vec<View>, String> {
    arrange(player, id, move |list, at| list[at].enabled = on).await
}

/// Moves an add-on one place up or down.
#[tauri::command]
pub async fn addon_move(player: Player, id: String, up: bool) -> Result<Vec<View>, String> {
    arrange(player, id, move |list, at| {
        let to = if up { at.saturating_sub(1) } else { (at + 1).min(list.len() - 1) };
        list.swap(at, to);
    })
    .await
}

/// How Discover's rows are arranged.
#[tauri::command]
pub async fn addon_rows(player: Player) -> Result<Vec<Row>, String> {
    off_shared(player, |core| core.addons.state().saves.rows.clone()).await
}

#[tauri::command]
pub async fn addon_set_rows(player: Player, rows: Vec<Row>) -> Result<Vec<View>, String> {
    off_shared(player, move |core| {
        core.addons.change(|s| {
            s.rows = rows;
            Ok(())
        })?;
        Ok(core.addons.views())
    })
    .await?
}

/// Opens the add-on's own settings page in the browser.
#[tauri::command]
pub async fn addon_configure(player: Player, id: String) -> Res {
    off_shared(player, move |core| {
        let addon = core.addons.get(&id)?;
        let mut url = Url::parse(&addon.url).map_err(|e| e.to_string())?;
        let path = url.path().trim_end_matches("/manifest.json").to_string();
        url.set_path(&format!("{path}/configure"));
        open_externally(url.as_str());
        Ok(())
    })
    .await?
}

/// Titles from one of an add-on's catalogs: `skip` of them left out, only
/// those of `genre`, or those that match `search`.
#[tauri::command]
pub async fn addon_catalog(player: Player, addon: String, kind: String, id: String, genre: Option<String>, search: Option<String>, skip: Option<u32>) -> Result<Vec<Preview>, String> {
    let shared = player.shared()?.clone();
    let addon = off_shared(player, move |_| shared.addons.get(&addon)).await??;
    let mut extra = Vec::new();
    for (name, value) in [("search", search), ("genre", genre), ("skip", skip.filter(|n| *n > 0).map(|n| n.to_string()))] {
        extra.extend(value.filter(|v| !v.is_empty()).map(|v| (name, v)));
    }
    let answer = ask(&addon, &["catalog", &kind, &id], &extra).await?;
    let mut seen = HashSet::new();
    Ok(list(&answer, "metas").iter().filter_map(|m| preview(m, &kind)).filter(|m| seen.insert(m.id.clone())).collect())
}

/// What the first add-on that knows a title says of it.
#[tauri::command]
pub async fn addon_details(player: Player, kind: String, id: String) -> Result<Details, String> {
    let shared = player.shared()?.clone();
    let (of_kind, of_id) = (kind.clone(), id.clone());
    let addons = off_shared(player, move |_| shared.addons.offering("meta", &of_kind, &of_id)).await?;
    details_from(addons, &kind, &id).await
}

async fn details_from(addons: Vec<Saved>, kind: &str, id: &str) -> Result<Details, String> {
    let mut problem = "None of your add-ons has details for this".to_string();
    for addon in addons {
        match ask(&addon, &["meta", kind, id], &[]).await {
            Ok(answer) => {
                if let Some(found) = answer.get("meta").and_then(|m| details(m, kind)) {
                    return Ok(found);
                }
            }
            Err(why) => problem = why,
        }
    }
    Err(problem)
}

#[derive(Serialize)]
pub struct Source {
    id: String,
    name: String,
}

/// The add-ons that may have streams for a video, to ask each on its own.
#[tauri::command]
pub async fn addon_sources(player: Player, kind: String, id: String) -> Result<Vec<Source>, String> {
    off_shared(player, move |core| core.addons.offering("stream", &kind, &id).iter().map(|a| Source { id: a.id(), name: name(a) }).collect()).await
}

#[tauri::command]
pub async fn addon_streams(player: Player, addon: String, kind: String, id: String) -> Result<Vec<Stream>, String> {
    let shared = player.shared()?.clone();
    let addon = off_shared(player, move |_| shared.addons.get(&addon)).await??;
    let answer = ask(&addon, &["stream", &kind, &id], &[]).await?;
    Ok(list(&answer, "streams").iter().filter_map(stream).collect())
}

/// Lines up the episode after the one that has just started, if an add-on's
/// is playing and nothing else comes after it. Then it follows by itself, and
/// with the Next button, like anything in the queue.
pub(crate) fn line_up_next(session: &Session, url: &str) {
    let Some(last) = session.addons.played(url).and_then(|t| t.episode) else { return };
    let (label, shared, url) = (session.label.clone(), session.shared.clone(), url.to_string());
    tauri::async_runtime::spawn(async move {
        for wait in LOOK_AFTER {
            tokio::time::sleep(wait).await;
            let Some(session) = shared.session(&label).filter(|s| s.ends_with(&url)) else { return };
            // Tried again only after a failure: there may be no next one.
            match next_of(&shared, &last).await {
                Ok(None) => return,
                Ok(Some((link, title, art, episode))) => {
                    let _ = tauri::async_runtime::spawn_blocking(move || {
                        let media = Some((episode.kind.clone(), episode.video.clone()));
                        session.addons.remember(&link.url, &title, &art, media, Some(episode));
                        session.line_up(&url, Item { title, options: options(&link.headers), ..Item::new(link.url) });
                    })
                    .await;
                    return;
                }
                Err(_) => {}
            }
        }
    });
}

/// The episode after `last`: its link, title, picture and which it is.
async fn next_of(shared: &Shared, last: &Episode) -> Result<Option<(Stream, String, String, Episode)>, String> {
    let details = details_from(shared.addons.offering("meta", &last.kind, &last.series), &last.kind, &last.series).await?;
    let Some(video) = following(&details.videos, &last.video, &today()) else { return Ok(None) };
    let mut sources = shared.addons.offering("stream", &last.kind, &video.id);
    sources.sort_by_key(|a| a.id() != last.addon);
    let mut problem = None;
    for addon in sources {
        let answer = match ask(&addon, &["stream", &last.kind, &video.id], &[]).await {
            Ok(answer) => answer,
            Err(why) => {
                problem = Some(why);
                continue;
            }
        };
        let Some(link) = alike(list(&answer, "streams").iter().filter_map(stream).collect(), last) else { continue };
        // As Discover names them.
        let code = video.season.zip(video.episode).map(|(s, e)| format!(" S{s:02}E{e:02}")).unwrap_or_default();
        let name = if video.title.is_empty() { String::new() } else { format!(" · {}", video.title) };
        let title = format!("{}{code}{name}", details.preview.name);
        let art = [&video.thumbnail, &details.preview.background, &details.preview.poster].into_iter().find(|a| !a.is_empty()).cloned().unwrap_or_default();
        let episode = Episode { video: video.id.clone(), addon: addon.id(), group: link.group.clone(), name: link.name.clone(), ..last.clone() };
        return Ok(Some((link, title, art, episode)));
    }
    problem.map_or(Ok(None), Err)
}

/// Plays a stream's link, or adds it to the queue, under the title's name.
#[tauri::command]
#[allow(clippy::too_many_arguments, reason = "tauri command parameters")]
pub async fn addon_play(
    player: Player,
    url: String,
    title: String,
    headers: Vec<(String, String)>,
    play: bool,
    art: String,
    media: Option<(String, String)>,
    episode: Option<Episode>,
) -> Res {
    // Only links from the web, whatever an add-on sends.
    if stream(&serde_json::json!({ "url": url })).is_none_or(|s| s.url.is_empty()) {
        return Err("That stream has no link to play".into());
    }
    off_main(player, move |core| {
        core.addons.remember(&url, &title, &art, media, episode);
        core.drop_lined_up();
        core.add_items(vec![Item { title, options: options(&headers), ..Item::new(url) }], play)
    })
    .await?
}

/// Where a copy of an add-on's picture is, fetching it the first time. The
/// page itself can't load pictures from the web.
#[tauri::command]
pub async fn addon_picture(player: Player, url: String) -> Result<Option<String>, String> {
    picture(&player.shared()?.thumbs_dir, url).await
}

/// Where [`picture`] keeps its copy of `url`.
pub(crate) fn picture_kept(thumbs_dir: &Path, url: &str) -> PathBuf {
    picture_file(thumbs_dir, &sized(url))
}

/// TMDB's originals are many times the size they're shown at.
fn sized(url: &str) -> String {
    if url.contains("//image.tmdb.org/") { url.replace("/t/p/original/", "/t/p/w1280/") } else { url.into() }
}

pub(crate) async fn picture(thumbs_dir: &Path, url: String) -> Result<Option<String>, String> {
    // Scalable pictures aren't drawn: they can hold more than a picture.
    if !on_the_web(&url) || url.split(['?', '#']).next().is_some_and(|u| u.to_ascii_lowercase().ends_with(".svg")) {
        return Ok(None);
    }
    let url = sized(&url);
    let out = picture_file(thumbs_dir, &url);
    let there = out.clone();
    let path = out.to_string_lossy().into_owned();
    let exists = tauri::async_runtime::spawn_blocking(move || there.exists()).await.map_err(|e| e.to_string())?;
    if exists {
        return Ok(Some(path));
    }
    let bytes = fetch(&url, MAX_PICTURE).await?;
    let saved = tauri::async_runtime::spawn_blocking(move || save_picture(&bytes, &out).is_ok() || out.exists()).await.map_err(|e| e.to_string())?;
    Ok(saved.then_some(path))
}

fn picture_file(thumbs_dir: &Path, url: &str) -> PathBuf {
    thumbs_dir.join(format!("addon-{}", hashed(url)))
}

/// Saves a picture as it came, or smaller if it's big.
fn save_picture(bytes: &[u8], out: &Path) -> Res {
    let webp = bytes.len() > 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP";
    let (jpeg, png) = (bytes.starts_with(&[0xff, 0xd8, 0xff]), bytes.starts_with(b"\x89PNG"));
    if !(jpeg || png || webp) {
        return Err("not a picture".into());
    }
    let smaller = if bytes.len() > BIG_PICTURE && !webp { Some(shrink(bytes, png)?) } else { None };
    std::fs::create_dir_all(out.parent().unwrap_or(out)).map_err(|e| e.to_string())?;
    // Under another name first, so half a picture is never shown.
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let tmp = out.with_extension(format!("tmp{nanos}"));
    std::fs::write(&tmp, smaller.as_deref().unwrap_or(bytes)).and_then(|()| std::fs::rename(&tmp, out)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

fn shrink(bytes: &[u8], png: bool) -> Result<Vec<u8>, String> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|e| e.to_string())?;
    // A small file can claim to be an enormous picture.
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height, limits.max_alloc) = (Some(8_000), Some(8_000), Some(256 * 1024 * 1024));
    reader.limits(limits);
    let picture = reader.decode().map_err(|e| e.to_string())?;
    let picture = if picture.width().max(picture.height()) > PICTURE_SIZE { picture.thumbnail(PICTURE_SIZE, PICTURE_SIZE) } else { picture };
    let mut out = Cursor::new(Vec::new());
    // Logos are see-through, which JPEG can't be.
    let written = if png { picture.write_to(&mut out, image::ImageFormat::Png) } else { picture.to_rgb8().write_to(&mut out, image::ImageFormat::Jpeg) };
    written.map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

/// Removes pictures that haven't been fetched for a while.
fn prune(thumbs_dir: &Path) {
    for file in std::fs::read_dir(thumbs_dir).into_iter().flatten().flatten() {
        let old = || file.metadata().ok()?.modified().ok()?.elapsed().ok();
        if file.file_name().to_string_lossy().starts_with("addon-") && old().is_some_and(|age| age > KEEP_PICTURES) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn addresses_keep_the_settings_and_encode_the_rest() {
        let plain = "https://example.org/abc/manifest.json";
        assert_eq!(address(plain, &["stream", "series", "tt1:1:2"], &[]), "https://example.org/abc/stream/series/tt1%3A1%3A2.json");
        assert_eq!(address("https://example.org/manifest.json?key=1", &["catalog", "movie", "top"], &[("search", "a b&c".into()), ("skip", "20".into())]),
            "https://example.org/catalog/movie/top/search=a%20b%26c&skip=20.json?key=1");
        for pasted in ["stremio://example.org/abc/manifest.json", " https://example.org/abc/configure ", "https://example.org/abc/"] {
            assert_eq!(manifest_address(pasted).as_deref(), Ok(plain));
        }
        assert!(manifest_address("file:///etc/passwd").is_err());
        assert!(manifest_address("abc").is_err());
    }

    #[test]
    fn a_manifest_says_what_it_offers() {
        let m = json!({ "id": "org.x", "types": ["movie"], "idPrefixes": ["tt"],
            "resources": ["meta", { "name": "stream", "types": ["movie", "series"], "idPrefixes": ["tmdb:"] }],
            "catalogs": [
                { "type": "movie", "id": "top", "name": "Top", "extra": [{ "name": "search" }, { "name": "skip" }, { "name": "genre", "options": ["Drama"] }] },
                { "type": "movie", "id": "find", "extra": [{ "name": "search", "isRequired": true }] },
                { "type": "movie", "id": "year", "extra": [{ "name": "genre", "isRequired": true, "options": ["2026"] }] },
                { "type": "movie", "id": "odd", "extra": [{ "name": "calendar", "isRequired": true }] },
            ] });
        assert!(supports(&m, "meta", "movie", "tt1") && !supports(&m, "meta", "series", "tt1") && !supports(&m, "meta", "movie", "tmdb:1"));
        assert!(supports(&m, "stream", "series", "tmdb:1") && !supports(&m, "stream", "movie", "tt1"));
        assert!(!supports(&m, "subtitles", "movie", "tt1"));
        let found = catalogs(&m, "a", &[Row { key: "org.x:movie:top".into(), hidden: true }]);
        let has: Vec<_> = found.iter().map(|c| (c.id.as_str(), c.browse, c.search, c.needs_genre, c.pages, c.hidden)).collect();
        assert_eq!(has, [("top", true, true, false, true, true), ("find", false, true, false, false, false), ("year", true, false, true, false, false), ("odd", false, false, false, false, false)]);
    }

    #[test]
    fn answers_are_read_whatever_their_shape() {
        let m = json!({ "id": "tt1", "type": "series", "name": "Show", "year": 2008, "releaseInfo": "2008-2013", "imdbRating": 9.5, "genre": "Drama",
            "poster": "javascript:alert(1)", "app_extras": { "cast": [{ "name": "Ann" }] },
            "videos": [{ "id": "tt1:1:2", "season": 1, "number": "2", "name": "Two" }, { "id": "tt1:1:1", "season": 1, "episode": 1, "title": "One" }, { "title": "no id" }] });
        let d = details(&m, "series").unwrap();
        assert_eq!((d.preview.year.as_str(), d.preview.rating.as_str(), d.preview.poster.as_str()), ("2008–2013", "9.5", ""));
        assert_eq!((d.preview.genres, d.cast, d.video.as_str()), (vec!["Drama".to_string()], vec!["Ann".to_string()], "tt1"));
        assert_eq!(d.videos.iter().map(|v| (v.episode, v.title.as_str())).collect::<Vec<_>>(), [(Some(1), "One"), (Some(2), "Two")]);
        assert_eq!(preview(&json!({ "id": "tt1" }), "movie"), None);
    }

    #[test]
    fn only_web_links_play() {
        let read = |v: Value| stream(&v).unwrap();
        let s = read(json!({ "name": "1080p\u{200d}  \n\u{a0}\u{200b}\n Web ", "title": "x", "url": "https://example.org/a.mkv",
            "behaviorHints": { "filename": "a.mkv", "videoSize": 5, "proxyHeaders": { "request": { "User-Agent": "A\nB", "Referer": "https://r", "X-Other": "1" } } } }));
        assert_eq!((s.name.as_str(), s.detail.as_str(), s.size, s.why), ("1080p\nWeb", "x", 5, None));
        assert_eq!(options(&s.headers), [":http-referrer=https://r", ":http-user-agent=AB"]);
        assert_eq!((read(json!({ "name": "T", "infoHash": "abc" })).why, read(json!({ "name": "P", "externalUrl": "https://x" })).why), (Some("torrent"), Some("page")));
        let local = read(json!({ "name": "F", "url": "file:///etc/passwd" }));
        assert_eq!((local.url.as_str(), local.why), ("", Some("page")));
    }

    #[test]
    fn the_next_episode_follows_from_a_link_like_the_last() {
        let episode = |season, n, released: &str| json!({ "id": format!("tt1:{season}:{n}"), "season": season, "episode": n, "released": released });
        let show = json!({ "id": "tt1", "type": "series", "name": "Show", "videos": [
            episode(0, 1, ""), episode(1, 1, "2020-01-01T00:00:00Z"), episode(1, 2, "2020-01-08T00:00:00Z"), episode(2, 1, "2021-01-01T00:00:00Z"), episode(2, 2, "2030-01-01T00:00:00Z")] });
        let videos = details(&show, "series").unwrap().videos;
        let next = |id: &str| following(&videos, id, "2026-12-26").map(|v| v.id.as_str());
        assert_eq!((next("tt1:1:1"), next("tt1:1:2")), (Some("tt1:1:2"), Some("tt1:2:1")));
        // Not out yet, after a special, and not one of its episodes.
        assert_eq!((next("tt1:2:1"), next("tt1:0:1"), next("tt9:1:1")), (None, None, None));
        assert!(today().as_str() > "2026-01-01" && today().len() == 10);

        let links = || -> Vec<Stream> {
            [("4K", "a", "https://x/1"), ("1080p", "b", "https://x/2"), ("1080p", "c", "https://x/3"), ("720p", "d", "")]
                .iter()
                .filter_map(|(name, group, url)| stream(&json!({ "name": name, "url": url, "behaviorHints": { "bingeGroup": group } })))
                .collect()
        };
        let like = |name: &str, group: &str| {
            let last = Episode { kind: "series".into(), series: "tt1".into(), video: "tt1:1:1".into(), addon: String::new(), group: group.into(), name: name.into() };
            alike(links(), &last).map(|s| s.url)
        };
        assert_eq!((like("1080p", "c").as_deref(), like("1080p", "z").as_deref(), like("720p", "d").as_deref()), (Some("https://x/3"), Some("https://x/2"), Some("https://x/1")));
    }

    #[test]
    fn the_list_and_titles_are_kept() {
        let dir = std::env::temp_dir().join(format!("revlc-addons-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let addons = Addons::new(&dir);
        assert_eq!(addons.title("https://example.org/a"), None);
        // As written by hand: only the address.
        std::fs::write(dir.join("addons.json"), r#"{"addons":[{"url":"https://secret.example.org/key/manifest.json"}]}"#).unwrap();
        let shown = serde_json::to_string(&addons.views()).unwrap();
        assert!(shown.contains("secret.example.org") && !shown.contains("key/"), "{shown}");
        addons.remember("https://example.org/a", "Show S01E01", "", None, None);
        assert!(!std::fs::read_to_string(dir.join("addon-titles.json")).unwrap().contains("example.org"));
        let again = Addons::new(&dir);
        assert_eq!(again.title("https://example.org/a").as_deref(), Some("Show S01E01"));
        assert!(again.views()[0].enabled && again.views()[0].stale);

        // Links to the same episode are one, whatever they're called.
        let episode = |series: &str, video: &str| Some(Episode { kind: "series".into(), series: series.into(), video: video.into(), addon: String::new(), group: String::new(), name: String::new() });
        for (link, title, series, video) in [
            ("b", "Show S01E01", "tt1", "tt1:1:1"),
            ("c", "Show S01E01 · Pilot", "tt1", "tt1:1:1"),
            ("d", "Show S01E02", "tt1", "tt1:1:2"),
            ("e", "Show S01E01 · Pilot", "tt2", "tt2:1:1"),
        ] {
            again.remember(&format!("https://example.org/{link}"), title, "", Some(("series".into(), video.into())), episode(series, video));
        }
        // Two films with the same name but different ids are distinct.
        again.remember("https://example.org/f1", "Crash", "", Some(("movie".into(), "tt0115964".into())), None);
        again.remember("https://example.org/f2", "Crash", "", Some(("movie".into(), "tt0375679".into())), None);
        again.remember("https://example.org/f3", "Crash", "", Some(("movie".into(), "tt0115964".into())), None);
        let others = ["a", "b", "c", "d", "e", "f1", "f2", "f3", "unknown"].map(|x| format!("https://example.org/{x}"));
        let same = |x: &str| again.same(&format!("https://example.org/{x}"), &others).iter().map(|u| u[20..].to_string()).collect::<Vec<_>>();
        assert_eq!(
            (same("b"), same("c"), same("d"), same("e"), same("f1"), same("f2"), same("unknown")),
            (vec!["a".into(), "c".into()], vec!["b".into()], vec![], vec![], vec!["f3".into()], vec![], vec![])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
