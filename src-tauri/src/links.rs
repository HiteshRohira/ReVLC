//! Links that extensions play: what each is called, its picture and what it's
//! a link to, so it goes by that in the player and the history, and whether
//! one plays.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::extensions::{NewLink, Switched};
use crate::history::{self, Place};
use crate::playlist::Item;
use crate::{Res, Session, Shared, store, web};

/// Links remembered.
const MAX_LINKS: usize = 200;
/// How long another link gets to answer before it counts as not working.
const ANSWER_IN: Duration = Duration::from_secs(30);
/// Redirects followed to find out whether a link answers.
const REDIRECTS: usize = 10;

/// What a link was played as.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Link {
    /// A hash of the address, which can hold keys.
    link: String,
    /// The extension it came from.
    pub extension: String,
    pub title: String,
    /// The address of a picture of it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub art: String,
    /// What it's a link to, as the extension names it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// What it's one of, such as a series: Home shows only the last one played.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub group: String,
    /// The extension's own.
    #[serde(skip_serializing_if = "Value::is_null")]
    pub data: Value,
}

impl Link {
    pub fn to(url: &str, extension: &str) -> Self {
        Self { link: hashed(url), extension: extension.into(), ..Self::default() }
    }

    /// Whether another link is to the same thing.
    fn is(&self, other: &Self) -> bool {
        !self.id.is_empty() && self.id == other.id && self.extension == other.extension
    }

    fn goes_with(&self, other: &Self) -> bool {
        !self.group.is_empty() && self.group == other.group && self.extension == other.extension
    }
}

/// The links played lately, read when first needed.
pub struct Links {
    file: PathBuf,
    kept: Mutex<Option<Vec<Link>>>,
    /// Where things were left elsewhere, by the extension that says so and the
    /// id of its links to them.
    places: Mutex<HashMap<String, HashMap<String, Place>>>,
}

pub fn hashed(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().take(10).map(|b| format!("{b:02x}")).collect()
}

impl Links {
    pub fn new(data_dir: &Path) -> Self {
        Self { file: data_dir.join("extension-links.json"), kept: Mutex::new(None), places: Mutex::default() }
    }

    fn kept(&self) -> MutexGuard<'_, Option<Vec<Link>>> {
        let mut kept = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        kept.get_or_insert_with(|| store::read_list(&self.file));
        kept
    }

    /// What the link `url` was played as, if an extension played it.
    pub fn of(&self, url: &str) -> Option<Link> {
        let link = hashed(url);
        self.kept().iter().flatten().find(|l| l.link == link).cloned()
    }

    pub fn title(&self, url: &str) -> Option<String> {
        self.of(url).map(|l| l.title)
    }

    /// The address of a picture for the link `url`.
    pub fn art(&self, url: &str) -> Option<String> {
        self.of(url).map(|l| l.art).filter(|art| web::is_http(art))
    }

    fn places(&self) -> MutexGuard<'_, HashMap<String, HashMap<String, Place>>> {
        self.places.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Where what `url` is a link to was left elsewhere.
    pub fn place(&self, url: &str) -> Option<Place> {
        if self.places().is_empty() {
            return None;
        }
        let link = self.of(url)?;
        self.places().get(&link.extension)?.get(&link.id).cloned()
    }

    /// Which of `others` are links to what `url` is a link to.
    pub fn same(&self, url: &str, others: &[String]) -> Vec<String> {
        self.like(url, others, Link::is)
    }

    /// Which of `others` are links to others of what `url` is one of.
    pub fn group(&self, url: &str, others: &[String]) -> Vec<String> {
        self.like(url, others, Link::goes_with)
    }

    fn like(&self, url: &str, others: &[String], is_like: fn(&Link, &Link) -> bool) -> Vec<String> {
        let Some(this) = self.of(url).filter(|l| is_like(l, l)) else { return Vec::new() };
        let kept = self.kept();
        let found = |other: &&String| {
            let link = hashed(other);
            *other != url && kept.iter().flatten().any(|l| l.link == link && is_like(l, &this))
        };
        others.iter().filter(found).cloned().collect()
    }

    /// The ones of `urls` with an earlier one that has the same `key` from the
    /// same extension.
    pub fn repeats(&self, urls: &[String], key: fn(&Link) -> &String) -> HashSet<String> {
        if !urls.iter().any(|url| url.contains("://")) {
            return HashSet::new();
        }
        let kept = self.kept();
        let keys: HashMap<_, _> = kept.iter().flatten().filter(|l| !key(l).is_empty()).map(|l| (l.link.as_str(), (&l.extension, key(l)))).collect();
        let mut seen = HashSet::new();
        urls.iter().filter(|url| url.contains("://") && keys.get(hashed(url).as_str()).is_some_and(|k| !seen.insert(*k))).cloned().collect()
    }

    pub fn remember(&self, link: Link) {
        let mut kept = self.kept();
        let all = kept.get_or_insert_default();
        all.retain(|l| l.link != link.link);
        all.insert(0, link);
        all.truncate(MAX_LINKS);
        // Without it, the link goes by its own title next time.
        let _ = store::write_json_private(&self.file, all, false);
    }

    /// Forgets the links of `extension`, which is uninstalled with what it saved.
    pub fn forget_all_of(&self, extension: &str) {
        self.places().remove(extension);
        let mut kept = self.kept();
        let all = kept.get_or_insert_default();
        let before = all.len();
        all.retain(|l| l.extension != extension);
        if all.len() < before
            && let Err(e) = store::write_json_private(&self.file, all, false)
        {
            eprintln!("revlc: {e}");
        }
    }
}

/// Whether `url` is one to play, whatever an extension or a service sends:
/// from the web, and never a file here.
fn plays(url: &str) -> Res {
    let url = url.to_ascii_lowercase();
    let good = ["http://", "https://", "rtmp://", "rtmps://", "rtsp://"].iter().any(|p| url.starts_with(p));
    if good { Ok(()) } else { Err("That link can't be played".into()) }
}

/// The queue's item for `link`, and what's remembered of it.
fn item(extension: &str, link: NewLink) -> (Item, Link) {
    let kept = Link { title: link.title.clone(), art: link.art, id: link.id, group: link.group, data: link.data, ..Link::to(&link.url, extension) };
    let mut item = Item { options: options(&link.headers), ..Item::new(link.url) };
    if !link.title.is_empty() {
        item.title = link.title;
    }
    (item, kept)
}

/// Plays a link, or adds it to the queue.
pub fn play(session: &Session, extension: &str, link: NewLink, play: bool) -> Res {
    plays(&link.url)?;
    let (item, kept) = item(extension, link);
    session.links.remember(kept);
    session.drop_lined_up();
    session.add_items(vec![item], play)
}

/// Takes in where `extension`'s links were left elsewhere, for those in the
/// history and those played later. `places` go by the links' ids, and replace
/// what it said before.
pub fn left_elsewhere(core: &Shared, extension: &str, mut places: HashMap<String, Place>) {
    let now = history::now();
    // No clock is a day ahead: that's no time in seconds.
    places.retain(|id, place| !id.is_empty() && place.at < now + 24 * 60 * 60);
    let mut said = core.links.places();
    let before = said.remove(extension).unwrap_or_default();
    for (id, place) in &mut places {
        // By a clock that's ahead: it's from when it was first heard of, or it
        // would undo what's played here until then.
        if place.at > now {
            place.at = before.get(id).filter(|b| (b.time, b.length) == (place.time, place.length)).map_or(now, |b| b.at);
        }
    }
    said.insert(extension.to_string(), places);
    drop(said);
    let mut history = core.history();
    let mut moved = false;
    for uri in history.uris().iter().filter(|uri| uri.contains("://")) {
        if let Some(place) = core.links.place(uri) {
            moved |= history.played_elsewhere(uri, &place);
        }
    }
    drop(history);
    if moved {
        core.save_history();
        core.emit("history://changed", ());
    }
}

/// Has `link` follow the link `after`, if that's open and the queue ends
/// with it. Then it plays by itself, and with the Next button.
pub fn line_up(session: &Session, extension: &str, after: &str, link: NewLink) -> bool {
    if plays(&link.url).is_err() || !session.ends_with(after) {
        return false;
    }
    let (item, kept) = item(extension, link);
    session.links.remember(kept);
    session.line_up(after, item)
}

/// Plays `link` in the place of the extension's one that's open, and from
/// where that is. What's playing plays on until the new link has answered,
/// and after that if it doesn't: `done` hears why. It hears false when
/// something else was picked or played meanwhile.
pub fn switch(session: Arc<Session>, extension: &str, link: NewLink, done: Switched) {
    let open = session.current_uri().and_then(|uri| Some((session.links.of(&uri)?, uri))).filter(|(l, _)| l.extension == extension);
    let Some((was, from)) = open else { return done(Err("Nothing of this add-on's is open".into())) };
    if let Err(why) = plays(&link.url) {
        return done(Err(why));
    }
    let pick = session.link_pick.fetch_add(1, Ordering::AcqRel) + 1;
    session.link_trying.store(pick, Ordering::Release);
    session.emit_state();
    let owner = session.extensions.owner(extension);
    let extension = extension.to_string();
    tauri::async_runtime::spawn(async move {
        let checked = check(&link.url, &link.headers).await;
        let switching = session.clone();
        let result = match checked {
            Err(_) if session.link_pick.load(Ordering::Acquire) != pick => Ok(false),
            Err(why) => Err(why),
            Ok(()) if !session.extensions.is_on(&owner) => Ok(false),
            Ok(()) => tauri::async_runtime::spawn_blocking(move || {
                let same = NewLink {
                    title: if link.title.is_empty() { was.title } else { link.title },
                    art: if link.art.is_empty() { was.art } else { link.art },
                    id: if link.id.is_empty() { was.id } else { link.id },
                    group: if link.group.is_empty() { was.group } else { link.group },
                    data: if link.data.is_null() { was.data } else { link.data },
                    ..link
                };
                let (item, kept) = item(&extension, same);
                switching.switch_link(pick, &from, item, || switching.links.remember(kept))
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string())),
        };
        if session.link_trying.compare_exchange(pick, 0, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            session.emit_state();
        }
        done(result);
    });
}

/// Whether the link `url` plays, as far as its server says.
async fn check(url: &str, headers: &[(String, String)]) -> Res {
    if options(headers).is_empty() {
        let link = url.to_string();
        let asked = tauri::async_runtime::spawn_blocking(move || crate::webcache::answers(&link));
        let cached = tokio::time::timeout(ANSWER_IN, asked).await.map_err(|_| late(&host(url)))?.ok().flatten();
        if cached == Some(true) {
            return Ok(());
        }
    }
    // Asked directly when it isn't cached, and to hear why when it doesn't answer.
    answers(url, headers).await.map_err(|t| t.to_string())
}

/// Why the link that's open doesn't play, when its server is why.
pub async fn failure(item: &Item) -> Option<String> {
    trouble(item).await.map(|t| t.to_string())
}

/// What's wrong with the web address `item`, asked as libVLC asks for it.
/// `None` if its server has something to send.
pub async fn trouble(item: &Item) -> Option<Trouble> {
    let sent = |option: &str| item.options.iter().find_map(|o| o.strip_prefix(option)).map(String::from);
    let headers = [("User-Agent", sent(":http-user-agent=")), ("Referer", sent(":http-referrer="))];
    let headers: Vec<_> = headers.into_iter().filter_map(|(name, value)| Some((name.to_string(), value?))).collect();
    answers(&item.uri, &headers).await.err()
}

pub fn host(url: &str) -> String {
    Url::parse(url).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default()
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

/// Why a link doesn't play. It names the server that failed, where redirects
/// led, but never the address, which can hold keys.
#[derive(Debug, PartialEq)]
pub enum Trouble {
    NotAnAddress,
    Late(String),
    /// No connection to this server, at this port.
    Unreachable(String, u16),
    Status(String, u16),
    Nowhere(String),
    Page(String),
    Loops,
}

impl std::fmt::Display for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAnAddress => write!(f, "That link can't be played"),
            Self::Late(server) => write!(f, "{}", late(server)),
            Self::Unreachable(server, _) => write!(f, "Couldn't connect to {server}"),
            Self::Status(server, status) => write!(f, "{server} answered with an error ({status})"),
            Self::Nowhere(server) => write!(f, "{server} sent the link nowhere"),
            Self::Page(server) => write!(f, "{server} sent a page, not a video"),
            Self::Loops => write!(f, "The link goes round in circles"),
        }
    }
}

/// Asks for the start of the link `url`, to know whether there's something to play.
async fn answers(url: &str, headers: &[(String, String)]) -> Result<(), Trouble> {
    if !web::is_http(url) {
        return Ok(());
    }
    let mut at = Url::parse(url).map_err(|_| Trouble::NotAnAddress)?;
    let asked = async {
        for _ in 0..REDIRECTS {
            let server = at.host_str().unwrap_or_default().to_string();
            // As a player asks, with the headers libVLC sends.
            let mut request = asker().ok_or_else(|| Trouble::Unreachable(server.clone(), 0))?.get(at.clone()).header(reqwest::header::RANGE, "bytes=0-1");
            for (name, value) in headers {
                match name.to_ascii_lowercase().as_str() {
                    "user-agent" => request = request.header(reqwest::header::USER_AGENT, value),
                    "referer" | "referrer" => request = request.header(reqwest::header::REFERER, value),
                    _ => {}
                }
            }
            let response = request.send().await.map_err(|e| if e.is_timeout() { Trouble::Late(server.clone()) } else { Trouble::Unreachable(server.clone(), at.port_or_known_default().unwrap_or(0)) })?;
            let header = |name| response.headers().get(name).and_then(|v| v.to_str().ok()).unwrap_or_default();
            let status = response.status();
            if status.is_redirection() {
                at = at.join(header(reqwest::header::LOCATION)).ok().filter(|u| web::is_http(u.as_str())).ok_or(Trouble::Nowhere(server))?;
                continue;
            }
            let kind = header(reqwest::header::CONTENT_TYPE);
            return match () {
                () if !status.is_success() => Err(Trouble::Status(server, status.as_u16())),
                () if kind.starts_with("text/html") || kind.starts_with("application/json") => Err(Trouble::Page(server)),
                () => Ok(()),
            };
        }
        Err(Trouble::Loops)
    };
    tokio::time::timeout(ANSWER_IN, asked).await.unwrap_or_else(|_| Err(Trouble::Late(host(url))))
}

/// Leaves redirects to [`answers`], which then knows which server failed.
fn asker() -> Option<&'static reqwest::Client> {
    static ASKER: OnceLock<Option<reqwest::Client>> = OnceLock::new();
    ASKER
        .get_or_init(|| {
            if rustls::crypto::CryptoProvider::get_default().is_none() {
                let _ = rustls::crypto::ring::default_provider().install_default();
            }
            reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::none())
                .cookie_store(true)
                .user_agent(crate::container::source::PLAYER_AGENT)
                .build()
                .ok()
        })
        .as_ref()
}

fn late(server: &str) -> String {
    format!("{server} took too long to answer")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_that_fails_waits_for_another_which_goes_on_from_there() {
        use crate::engine::{Engine, EventKind};
        let (core, mock, ui, dir) = crate::tests::test_core("links");
        let (tx, rx) = std::sync::mpsc::channel();
        mock.subscribe(tx);
        let pumped = core.clone();
        let pump = std::thread::spawn(move || crate::pump_events(pumped, rx));
        let wait = |what: &str, done: &dyn Fn() -> bool| {
            let until = std::time::Instant::now() + Duration::from_secs(3);
            while !done() {
                assert!(std::time::Instant::now() < until, "{what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let link = |n: u8| format!("https://example.org/{n}");
        let remember = |n: u8, id: &str| core.links.remember(Link { title: "Show S01E01".into(), id: id.into(), ..Link::to(&link(n), "finder.lua") });
        let queue = || core.playlist().items.iter().map(|i| i.uri.clone()).collect::<Vec<_>>();
        // The extension the links came from offers others.
        let finder = r#"
            function descriptor() return { title = "Finder", capabilities = { "link-listener" } } end
            function activate() end
            function deactivate() end
            function link_failed(why) vlc.msg.info("failed: " .. revlc.link().title .. " " .. tostring(revlc.link().failed)) end
        "#;
        std::fs::create_dir_all(core.extensions.folder()).unwrap();
        std::fs::write(core.extensions.folder().join("finder.lua"), finder).unwrap();
        core.extensions.allow("finder.lua", true, None).unwrap();
        core.extensions.set_active("finder.lua", true).unwrap();
        remember(1, "one");
        core.add_items(vec![Item::new(link(1)), Item::new(link(9))], true).unwrap();

        // Never played: the player stays on it, rather than going on to the next.
        mock.send_event(EventKind::Error, 0.0, -1);
        wait("it failed", &|| core.state().link_failed.is_some());
        assert_eq!((core.playlist().current, mock.opened_uris.lock().unwrap().len()), (Some(0), 1));
        assert!(!ui.events().iter().any(|(e, _)| e == "player://notice"));

        // Another takes its place in the queue, and its name.
        let pick = |n: u8| {
            let pick = core.link_pick.fetch_add(1, Ordering::AcqRel) + 1;
            (pick, Item { title: "Show S01E01".into(), ..Item::new(link(n)) })
        };
        let (first, late) = pick(2);
        let (second, item) = pick(3);
        assert_eq!(core.switch_link(first, &link(1), late, || {}), Ok(false), "another was picked since");
        assert_eq!(core.switch_link(second, &link(1), item, || remember(3, "one")), Ok(true));
        assert_eq!((queue(), core.playlist().current, core.state().link_failed), (vec![link(3), link(9)], Some(0), None));

        // Switched while it plays, the next goes on from the same place.
        mock.send_event(EventKind::Playing, 100.0, -1);
        mock.time.store(61_000, Ordering::Release);
        let (third, item) = pick(4);
        assert_eq!(core.switch_link(third, &link(3), item, || remember(4, "one")), Ok(true));
        assert_eq!((queue(), core.playlist().current), (vec![link(4), link(9)], Some(0)));
        assert!(matches!(*core.resume.lock().unwrap(), Some(crate::PendingSeek { ms: 61_000, .. })));
        assert_eq!(core.history().uris(), [link(4)], "one entry for one episode");

        // Stopped while a link is still being checked: it doesn't start by itself.
        let (fourth, item) = pick(5);
        core.stop();
        assert_eq!(core.switch_link(fourth, &link(4), item, || {}), Ok(false));

        // Uninstalled with what it saved, nothing is kept of them.
        core.links.remember(Link::to("https://example.org/other", "other.lua"));
        core.extensions.uninstall("finder.lua", true).unwrap();
        let kept: Vec<Link> = store::read_list(&dir.join("extension-links.json"));
        assert_eq!(kept.iter().map(|l| l.extension.as_str()).collect::<Vec<_>>(), ["other.lua"]);

        *mock.tx.lock().unwrap() = None;
        let _ = pump.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn home_shows_one_episode_of_a_series_and_the_others_keep_their_place() {
        let (core, _mock, _ui, dir) = crate::tests::test_core("groups");
        let link = |n: u8| format!("https://example.org/{n}");
        // Oldest first: a film, then episodes left half-way, in the credits, at the end, and just opened.
        for (n, group, at) in [(1, "", 60_000), (2, "show", 600_000), (3, "show", 1_150_000), (4, "show", 0), (5, "show", 0)] {
            core.links.remember(Link { id: n.to_string(), group: group.into(), ..Link::to(&link(n), "x.lua") });
            let mut history = core.history();
            history.touch(&link(n), "");
            history.update(&link(n), at, 1_200_000);
            if n == 4 {
                history.finish(&link(n), 0);
            }
        }
        let shown = || crate::history_entries(&core).into_iter().map(|e| e.entry.uri).collect::<Vec<_>>();
        assert_eq!(shown(), [link(5), link(1)]);
        assert_eq!(core.history().uris().len(), 5, "showing Home forgets nothing");
        assert_eq!(core.history().resume_point(&link(2)), Some(600_000));
        // Played one after the other, they don't push out what's older.
        for n in 6..100 {
            let film = format!("https://example.org/film/{n}");
            crate::make_room(&core);
            core.history().touch(&film, "");
            if core.history().is_full() {
                break;
            }
        }
        crate::make_room(&core);
        assert!(core.history().uris().ends_with(&[link(5), link(2), link(1)]));
        crate::forget(&core, &link(5));
        assert!(!shown().contains(&link(2)), "no other episode takes its place");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_link_goes_on_from_where_it_was_left_last_here_or_elsewhere() {
        let (core, _mock, ui, dir) = crate::tests::test_core("places");
        let link = |n: u8| format!("https://example.org/{n}");
        for n in 1..=4 {
            core.links.remember(Link { id: n.to_string(), ..Link::to(&link(n), "x.lua") });
        }
        let now = history::now();
        let place = |time, at| Place { time, length: 1_200_000, at };
        let say = |extension: &str, list: &[(&str, Place)]| left_elsewhere(&core, extension, list.iter().map(|(id, p)| (id.to_string(), p.clone())).collect());
        for n in 1..=3 {
            core.history().touch(&link(n), "");
        }
        say("x.lua", &["1", "2", "3"].map(|id| (id, place(60_000, now - 100))));
        // Later elsewhere, to its end elsewhere, earlier elsewhere, and only elsewhere.
        let places = [("1", place(600_000, now - 50)), ("2", place(1_190_000, now - 60)), ("3", place(600_000, now - 200)), ("4", place(300_000, now - 60))];
        say("other.lua", &places);
        assert_eq!(core.history().resume_point(&link(1)), Some(60_000), "another extension's say nothing of it");
        say("x.lua", &places);
        assert!(ui.events().iter().any(|(e, _)| e == "history://changed"));
        let resume = |n| core.history().resume_point(&link(n));
        assert_eq!([resume(1), resume(2), resume(3)], [Some(600_000), None, Some(60_000)]);
        assert_eq!(core.history().uris().len(), 3, "what was never opened here isn't in the history");
        assert_eq!(core.history().uris(), [link(1), link(2), link(3)], "the last played first");
        assert_eq!(core.links.place(&link(4)).unwrap().resume_point(), Some(300_000));
        // By a clock that's ahead, it doesn't undo what's played here after.
        let ahead = [("1", place(700_000, now + 60))];
        say("x.lua", &ahead);
        assert_eq!(core.history().resume_point(&link(1)), Some(700_000));
        core.history().update(&link(1), 900_000, 1_200_000);
        say("x.lua", &ahead);
        assert_eq!(core.history().resume_point(&link(1)), Some(900_000));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_link_without_a_server_says_which_one_is_gone() {
        use std::io::{Read, Write};
        // As a debrid service does when one of its servers is down: the
        // link itself answers, and sends us to one that doesn't.
        let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let front = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = front.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for mut stream in front.incoming().flatten() {
                let mut asked = [0; 2048];
                let n = stream.read(&mut asked).unwrap_or(0);
                let answer = match String::from_utf8_lossy(&asked[..n]).split(' ').nth(1) {
                    Some("/dead") => format!("307 Temporary Redirect\r\nLocation: http://localhost:{gone}/secret"),
                    Some("/page") => "200 OK\r\nContent-Type: text/html".into(),
                    Some("/video") => "206 Partial Content\r\nContent-Type: video/x-matroska".into(),
                    _ => "404 Not Found".into(),
                };
                let _ = write!(stream, "HTTP/1.1 {answer}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        let ask = |path: &str| tauri::async_runtime::block_on(answers(&format!("http://127.0.0.1:{port}/{path}"), &[])).map_err(|t| t.to_string());
        assert_eq!(ask("video"), Ok(()));
        assert_eq!(ask("dead"), Err("Couldn't connect to localhost".into()));
        assert_eq!(ask("page"), Err("127.0.0.1 sent a page, not a video".into()));
        assert_eq!(ask("gone"), Err("127.0.0.1 answered with an error (404)".into()));
    }

    #[test]
    fn links_are_remembered_without_their_address() {
        let dir = std::env::temp_dir().join(format!("revlc-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let url = |name: &str| format!("https://example.org/key/{name}");
        let links = Links::new(&dir);
        assert_eq!(links.title(&url("a")), None);
        for (name, extension, id) in [("a", "x.lua", "one"), ("b", "x.lua", "one"), ("c", "x.lua", "two"), ("d", "y.lua", "one"), ("e", "x.lua", ""), ("f", "x.lua", "")] {
            links.remember(Link { title: name.into(), id: id.into(), ..Link::to(&url(name), extension) });
        }
        assert!(!std::fs::read_to_string(dir.join("extension-links.json")).unwrap().contains("example.org"));
        let again = Links::new(&dir);
        assert_eq!(again.title(&url("a")).as_deref(), Some("a"));
        // Another extension's names for things are its own, and none is no name.
        let all = ["a", "b", "c", "d", "e", "f"].map(url);
        assert_eq!((again.same(&url("a"), &all), again.same(&url("e"), &all)), (vec![url("b")], vec![]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_web_links_play_with_the_headers_libvlc_can_send() {
        assert!(plays("HTTPS://example.org/a").is_ok() && plays("file:///etc/passwd").is_err() && plays("/etc/passwd").is_err());
        let sent = [("User-Agent", "A\nB"), ("Referer", "https://r"), ("X-Other", "1")].map(|(k, v)| (k.to_string(), v.to_string()));
        assert_eq!(options(&sent), [":http-user-agent=AB", ":http-referrer=https://r"]);
    }
}
