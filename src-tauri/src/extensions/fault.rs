//! Why a file can't be used as an add-on, in words for the user. What Lua
//! says about it goes to Messages.

use crate::web::{self, Failure};

/// What's wrong with a file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// The file can't be read from the disk.
    Unreadable,
    Empty,
    TooLarge,
    /// A web page, such as GitHub's page about a file.
    WebPage,
    /// Not text, so no Lua source.
    NotLua,
    /// Lua made into bytecode, which isn't safe to run.
    Compiled,
    /// It has a mistake, or does something it can't while it's only looked at.
    Broken,
    /// Lua, but it doesn't say what it is.
    NotAddon,
    /// It asks for a later `revlc.version`.
    TooNew,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    pub kind: Kind,
    /// The technical reason.
    pub detail: String,
}

impl Fault {
    pub fn new(kind: Kind, detail: impl Into<String>) -> Self {
        Self { kind, detail: super::clip(detail.into()) }
    }

    pub fn broken(detail: impl Into<String>) -> Self {
        Self::new(Kind::Broken, detail)
    }

    /// What's wrong with file `name`, and what to do about it.
    pub fn say(&self, name: &str) -> String {
        match self.kind {
            Kind::Unreadable => format!("“{name}” couldn't be read. Check that it's still there and that you're allowed to open it."),
            Kind::Empty => format!("“{name}” is empty. Download it again."),
            Kind::TooLarge => format!("“{name}” is larger than 2 MB, which is too large for an add-on. Check that it's the right file."),
            Kind::WebPage => format!("“{name}” is a web page, not an add-on. Download the .lua file itself (on GitHub, with its Raw button)."),
            Kind::NotLua => format!("“{name}” isn't a Lua file. An add-on is one text file that ends in .lua."),
            Kind::Compiled => format!("“{name}” is compiled Lua, which ReVLC can't use. Ask its author for the original .lua file."),
            Kind::Broken => format!("“{name}” has a mistake in its code, so ReVLC can't use it. Download it again, or ask its author for a working version. The details are under Messages."),
            Kind::NotAddon => format!("“{name}” is a Lua file, but not an add-on for ReVLC. Check that it's the right file."),
            Kind::TooNew => format!("“{name}” needs a newer version of ReVLC. Update ReVLC to use it."),
        }
    }
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.detail)
    }
}

/// What to tell the user when an add-on didn't start, or `ran` but failed.
/// `detail` is what Lua says about it, which is for Messages.
pub fn stumbled(title: &str, detail: &str, ran: bool) -> String {
    if detail.contains("took too long") {
        let long = if ran { "took too long" } else { "took too long to start" };
        format!("“{title}” {long}, so it was stopped.")
    } else if detail.contains("not enough memory") {
        format!("“{title}” used too much memory, so it was stopped.")
    } else {
        let end = if ran { "it stopped" } else { "it couldn't start" };
        format!("“{title}” has a mistake in its code, so {end}. Look for a newer version, or tell its author. The details are under Messages.")
    }
}

/// Whether `source` starts as a web page does.
pub fn is_web_page(source: &[u8]) -> bool {
    source.strip_prefix(b"\xef\xbb\xbf").unwrap_or(source).trim_ascii_start().starts_with(b"<")
}

/// The file an address names, if it ends with one, and its server. Never
/// more of the address, which can hold the user's keys.
pub fn named(url: &str) -> (Option<String>, String) {
    let url = reqwest::Url::parse(url).ok();
    let server = url.as_ref().and_then(|u| u.host_str()).unwrap_or("the server").to_string();
    let file = url.as_ref().and_then(|u| u.path_segments()?.next_back()).filter(|f| f.to_ascii_lowercase().ends_with(".lua"));
    (file.map(|f| String::from_utf8_lossy(&super::strings::decode_uri(f.as_bytes())).into_owned()), server)
}

/// Why the add-on at `url` couldn't be fetched, and what to do about it.
pub fn not_fetched(url: &str, failure: &Failure) -> String {
    if !web::is_http(url) {
        return "That isn't a web address. It should start with https:// and end in .lua.".into();
    }
    let (file, server) = named(url);
    let file = file.map_or_else(|| "The file".to_string(), |f| format!("“{f}”"));
    match failure.status {
        Some(404 | 410) => format!("{file} wasn't found on {server}. Check the address, or look for a newer link."),
        Some(401 | 403) => format!("{server} doesn't let ReVLC download this file. Download it in your browser, then use Choose file…"),
        Some(status) => format!("{server} answered with an error ({status}) instead of the file. Try again later."),
        None if failure.why == web::TOO_MUCH => format!("{file} from {server} is larger than 2 MB, which is too large for an add-on. Check that it's the right address."),
        None if failure.why == web::TOO_SLOW => format!("{server} took too long to answer. Check your internet connection, then try again."),
        None => format!("{server} couldn't be reached. Check the address and your internet connection, then try again."),
    }
}
