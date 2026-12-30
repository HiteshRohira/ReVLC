//! What the Messages panel shows: libVLC's log (VLC's "Messages" window) and
//! ReVLC's own errors. The last few errors and warnings are always kept, so
//! there's something to look at after a problem; everything else libVLC says,
//! thousands of lines a minute, is only collected while a panel asks for it.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Mutex, MutexGuard};

use serde::Serialize;

use crate::{Res, unix_ms};

/// Kept while nobody is looking, and while someone is.
const KEPT: usize = 200;
const KEPT_OPEN: usize = 10_000;
/// How long after a panel last asked it still counts as open: a window can
/// close without a word.
const LEASE_MS: u64 = 30_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Level {
    Error,
    Info,
    Warning,
    Debug,
}

impl Level {
    /// The panel's choice the message starts to show at: 0 errors, 1 errors
    /// and warnings, 2 everything.
    fn shown_at(self) -> i32 {
        match self {
            Self::Error => 0,
            Self::Warning => 1,
            Self::Info | Self::Debug => 2,
        }
    }

    /// VLC's verbosity it goes to stderr at, where notices come with errors.
    fn verbosity(self) -> i32 {
        match self {
            Self::Error | Self::Info => 0,
            Self::Warning => 1,
            Self::Debug => 2,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Message {
    id: u64,
    /// Goes up with every message, and when one repeats.
    seq: u64,
    /// Unix ms.
    time: u64,
    level: Level,
    /// libVLC's module and object ("avcodec decoder"), or "ReVLC".
    source: String,
    text: String,
    /// How many times in a row it came.
    count: u32,
}

struct Log {
    messages: VecDeque<Message>,
    next: u64,
    /// The windows whose panel shows everything, and until when (Unix ms)
    /// they still count as open.
    leases: Vec<(String, u64)>,
    /// Why libVLC's own messages aren't here, if they aren't.
    note: Option<&'static str>,
}

static LOG: Mutex<Log> = Mutex::new(Log { messages: VecDeque::new(), next: 1, leases: Vec::new(), note: None });
/// Whether every message is wanted: whether there are leases.
static DEBUG: AtomicBool = AtomicBool::new(false);
/// The verbosity libVLC's messages also go to stderr at, as they do by
/// themselves without the panel (see [`echo`]); -1 for none.
static ECHO: AtomicI32 = AtomicI32::new(0);

fn log() -> MutexGuard<'static, Log> {
    LOG.lock().unwrap_or_else(|e| e.into_inner())
}

/// Sets the stderr verbosity from libVLC's options: its own console logger
/// goes once its messages come here. False when they say to log to a file or
/// the system instead, which taking the messages over would end.
pub fn echo<'a>(args: impl Iterator<Item = &'a String>) -> bool {
    let mut verbosity = 0;
    for arg in args {
        match arg.trim_start_matches('-').split_once('=') {
            Some(("verbose", v)) => verbosity = v.parse().unwrap_or(0),
            None if arg == "--quiet" => verbosity = -1,
            _ if ["--file-logging", "--syslog"].contains(&arg.as_str()) => {
                log().note = Some("libVLC writes its messages elsewhere (--file-logging or --syslog), so only ReVLC's own are here.");
                return false;
            }
            _ => {}
        }
    }
    if let Some(v) = std::env::var("VLC_VERBOSE").ok().and_then(|v| v.parse().ok()) {
        verbosity = v;
    }
    ECHO.store(verbosity, Ordering::Relaxed);
    true
}

/// Whether anything wants a message of this level. Called for each one
/// libVLC has, so it has to be quick: usually no.
pub fn wanted(level: Level) -> bool {
    level != Level::Debug || DEBUG.load(Ordering::Relaxed) || ECHO.load(Ordering::Relaxed) >= 2
}

/// Adds one of libVLC's messages.
pub fn push(level: Level, source: String, text: String) {
    if ECHO.load(Ordering::Relaxed) >= level.verbosity() {
        // Not `eprintln!`, which comes back here.
        let _ = writeln!(std::io::stderr(), "{source} {}: {text}", if level == Level::Info { "info" } else { word(level) });
    }
    add(level, source, text);
}

/// Adds one of ReVLC's own.
pub fn own(level: Level, text: &str) {
    add(level, "ReVLC".into(), text.trim_start_matches("revlc: ").to_string());
}

fn add(level: Level, source: String, text: String) {
    let time = unix_ms();
    let mut log = log();
    if log.leases.iter().any(|(_, until)| *until < time) {
        log.leases.retain(|(_, until)| *until >= time);
        log.leases_changed();
    }
    let open = !log.leases.is_empty();
    if level == Level::Debug && !open {
        return;
    }
    let seq = log.next;
    log.next += 1;
    if let Some(last) = log.messages.back_mut().filter(|m| m.level == level && m.source == source && m.text == text) {
        (last.seq, last.time) = (seq, time);
        last.count += 1;
        return;
    }
    log.messages.push_back(Message { id: seq, seq, time, level, source, text, count: 1 });
    let most = if open { KEPT_OPEN } else { KEPT };
    while log.messages.len() > most {
        log.messages.pop_front();
    }
}

impl Log {
    /// Collects everything, or, when the last lease went, goes back to the
    /// last errors and warnings.
    fn leases_changed(&mut self) {
        DEBUG.store(!self.leases.is_empty(), Ordering::Relaxed);
        if self.leases.is_empty() {
            self.messages.retain(|m| m.level != Level::Debug);
            let extra = self.messages.len().saturating_sub(KEPT);
            self.messages.drain(..extra);
            self.messages.shrink_to_fit();
        }
    }

    /// `window`'s panel shows everything until `until`, or not any more.
    fn lease(&mut self, window: &str, until: Option<u64>) {
        self.leases.retain(|(w, _)| w != window);
        self.leases.extend(until.map(|until| (window.to_string(), until)));
        self.leases_changed();
    }
}

fn word(level: Level) -> &'static str {
    match level {
        Level::Error => "error",
        Level::Info => "info",
        Level::Warning => "warning",
        Level::Debug => "debug",
    }
}

const HIDDEN: &str = "•••";
/// Names whose values are secret: "ftp-pwd=…", "token: …".
const SECRETS: &[&str] = &["password", "passwd", "pwd", "passphrase", "secret", "token", "apikey", "api-key", "api_key", "signature"];
const HEADERS: &[&str] = &["authorization:", "cookie:"];

/// `text` without the passwords and access tokens in it: messages get
/// copied into bug reports. Addresses lose their password and the values in
/// their query, which is where sites put tokens.
pub fn mask(text: &str) -> String {
    text.split_inclusive('\n').map(mask_line).collect()
}

fn mask_line(line: &str) -> String {
    // Fast path: plain log lines with no URL/key-value/login delimiters cannot contain secrets.
    if !line.as_bytes().iter().any(|&b| matches!(b, b':' | b'=' | b'@' | b'?' | b'#')) {
        return line.to_string();
    }
    let lower = line.to_ascii_lowercase();
    if let Some(end) = HEADERS.iter().filter_map(|h| lower.find(h).map(|at| at + h.len())).min() {
        return format!("{} {HIDDEN}{}", mask_words(&line[..end]), if line.ends_with('\n') { "\n" } else { "" });
    }
    mask_words(&mask_values(line))
}

/// Masks the values after secret names, however they're written: `pwd=x`,
/// `pwd = 'a b'`, `token: x`, `{"token":"x"}`.
fn mask_values(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find([':', '=']) {
        let (before, after) = (&rest[..at], &rest[at + 1..]);
        out.push_str(&rest[..=at]);
        rest = after;
        // "secret://" is an address.
        if after.starts_with("//") || !is_secret(before.trim_end()) {
            continue;
        }
        let value = after.trim_start();
        out.push_str(&after[..after.len() - value.len()]);
        let quote = value.chars().next().filter(|c| ['"', '\'', '`'].contains(c));
        let end = match quote {
            Some(quote) => {
                out.push(quote);
                rest = &value[1..];
                closing(rest, if quote == '`' { '\'' } else { quote })
            }
            None => {
                rest = value;
                value.find(|c: char| c.is_whitespace() || ['&', '"', '\'', '`'].contains(&c)).unwrap_or(value.len())
            }
        };
        if end > 0 {
            out.push_str(HIDDEN);
        }
        rest = &rest[end..];
    }
    out + rest
}

/// Where the text in quotes ends: at `quote`, unless it's escaped.
fn closing(text: &str, quote: char) -> usize {
    let mut escaped = false;
    for (i, c) in text.char_indices() {
        if c == quote && !escaped {
            return i;
        }
        escaped = c == '\\' && !escaped;
    }
    text.trim_end().len()
}

fn mask_words(line: &str) -> String {
    line.split_inclusive(char::is_whitespace).map(|word| {
        let bare = word.trim_end();
        mask_word(bare) + &word[bare.len()..]
    }).collect()
}

fn is_secret(name: &str) -> bool {
    let name = name.trim_end_matches(['"', '\'']).to_ascii_lowercase();
    SECRETS.iter().any(|s| name.ends_with(s))
}

fn mask_word(word: &str) -> String {
    let mut word = word.to_string();
    // user:password@ in an address, and in any address inside its query.
    let mut from = 0;
    while let Some(at) = word[from..].find("://").map(|i| from + i + 3) {
        let end = word[at..].find(['/', '?', '#', '\'', '"', '`']).map_or(word.len(), |i| at + i);
        if let Some(login) = word[at..end].rfind('@')
            && let Some(colon) = word[at..at + login].find(':')
        {
            word.replace_range(at + colon + 1..at + login, HIDDEN);
        }
        from = at;
    }
    // libVLC also says addresses without their scheme: "path `me:pw@host/…'".
    from = 0;
    while let Some(at) = word[from..].find('@').map(|i| from + i) {
        let login = word[..at].rfind(['/', '\'', '"', '`', '=', '(', '<', ',']).map_or(0, |i| i + 1);
        from = at + 1;
        if let Some(colon) = word[login..at].find(':').map(|i| login + i + 1) {
            word.replace_range(colon..at, HIDDEN);
            from = colon + HIDDEN.len() + 1;
        }
    }
    // The values in a query, whatever their names.
    let mut out = String::with_capacity(word.len());
    let mut query = false;
    let mut rest = word.as_str();
    while let Some(i) = rest.find(['?', '#', '&', '=', ';', ',', '\'', '"', '`']) {
        let (name, mark) = (&rest[..i], rest[i..].chars().next().unwrap_or_default());
        out.push_str(name);
        out.push(mark);
        rest = &rest[i + 1..];
        match mark {
            '?' | '#' => query = true,
            '\'' | '"' | '`' => query = false,
            '=' if query => {
                let end = rest.find(['&', '#', '\'', '"', '`']).unwrap_or(rest.len());
                if end > 0 {
                    out.push_str(HIDDEN);
                }
                rest = &rest[end..];
            }
            _ => {}
        }
    }
    out + rest
}

#[derive(Serialize)]
pub struct Messages {
    messages: Vec<Message>,
    /// The `since` to ask with next.
    last: u64,
    note: Option<&'static str>,
}

/// The messages after `since`, up to `verbosity` (2 also starts
/// collecting everything libVLC says). A panel asks again and again.
#[tauri::command]
pub async fn messages_read(webview: tauri::Webview, since: u64, verbosity: i32) -> Messages {
    read(webview.label(), since, verbosity)
}

pub fn read(window: &str, since: u64, verbosity: i32) -> Messages {
    let (mut messages, last, note): (Vec<_>, _, _) = {
        let mut log = log();
        if verbosity >= 2 {
            log.lease(window, Some(unix_ms() + LEASE_MS));
        } else if log.leases.iter().any(|(w, _)| w == window) {
            log.lease(window, None);
        }
        let new = log.messages.iter().rev().take_while(|m| m.seq > since).filter(|m| m.level.shown_at() <= verbosity).cloned().collect();
        (new, log.next - 1, log.note)
    };
    messages.reverse();
    for message in &mut messages {
        message.text = mask(&message.text);
    }
    Messages { messages, last, note }
}

/// The panel closed.
#[tauri::command]
pub async fn messages_close(webview: tauri::Webview) {
    close(webview.label());
}

pub fn close(window: &str) {
    log().lease(window, None);
}

#[tauri::command]
pub async fn messages_clear() {
    log().messages.clear();
}

/// Writes the lines the panel shows to a file, for a bug report.
#[tauri::command]
pub async fn messages_save(path: String, text: String) -> Res {
    let head = format!("ReVLC {} on {} {}\n\n", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH);
    tauri::async_runtime::spawn_blocking(move || std::fs::write(&path, head + &mask(&text)).map_err(|e| format!("Could not save the messages: {e}")))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_masked() {
        for (text, masked) in [
            ("opening 'https://me:hunter2@example.com/a.mp4?sig=abc&n=1' now", "opening 'https://me:•••@example.com/a.mp4?sig=•••&n=•••' now"),
            ("GET /live/a.m3u8?token=abc HTTP/1.1", "GET /live/a.m3u8?token=••• HTTP/1.1"),
            ("Authorization: Basic bWU6cHc=\n", "Authorization: •••\n"),
            ("set option: ftp-pwd=x,y", "set option: ftp-pwd=•••"),
            ("password: hunter2 ok", "password: ••• ok"),
            ("http-pwd='hunter2' x", "http-pwd='•••' x"),
            ("token=\"a b\", next", "token=\"•••\", next"),
            ("password = hunter2 ok", "password = ••• ok"),
            ("password:hunter2", "password:•••"),
            ("{\"token\":\"a\\\"c\",\"n\":1}", "{\"token\":\"•••\",\"n\":1}"),
            ("token://a.example/b password=", "token://a.example/b password="),
            ("rtsp://user@cam.local/1", "rtsp://user@cam.local/1"),
            ("using decoder module \"avcodec\", width=1920", "using decoder module \"avcodec\", width=1920"),
            ("access `http' path `me:hunter2@host:9/a?token=x'", "access `http' path `me:•••@host:9/a?token=•••'"),
            ("location='me:hunter2@host/a' file='(null)'", "location='me:•••@host/a' file='(null)'"),
            ("ftp://a:b@c:d@host/x é", "ftp://a:•••@host/x é"),
            ("sout chain=`std{access=http,dst=me:hunter2@host:80/a}'", "sout chain=`std{access=http,dst=me:•••@host:80/a}'"),
        ] {
            assert_eq!(mask(text), masked);
            assert_eq!(mask(masked), masked, "masking twice changes nothing");
        }
    }

    #[test]
    fn debug_messages_are_only_kept_while_open() {
        let read = |since, verbosity| read("a", since, verbosity);
        let mine = |m: &Messages| m.messages.iter().filter(|m| m.source == "test").map(|m| (m.text.clone(), m.count)).collect::<Vec<_>>();
        let say = |level, text: &str| add(level, "test".into(), text.into());
        say(Level::Debug, "unheard");
        say(Level::Warning, "late");
        say(Level::Warning, "late");
        let first = read(0, 2);
        assert_eq!(mine(&first), [("late".to_string(), 2)]);
        say(Level::Debug, "heard");
        let next = read(first.last, 2);
        assert_eq!(mine(&next), [("heard".to_string(), 1)]);
        assert!(mine(&read(next.last, 2)).is_empty());
        // Closing drops the debug messages and keeps the rest.
        super::read("b", 0, 2);
        close("a");
        say(Level::Debug, "for b");
        assert!(mine(&super::read("b", next.last, 2)).contains(&("for b".to_string(), 1)), "another window still shows everything");
        close("b");
        assert_eq!(mine(&read(0, 1)), [("late".to_string(), 2)]);
        assert!(mine(&read(0, 0)).is_empty());
        // Plain information isn't an error or a warning.
        say(Level::Info, "saved");
        assert_eq!(mine(&read(0, 1)), [("late".to_string(), 2)]);
        assert!(mine(&read(0, 2)).contains(&("saved".to_string(), 1)));
        close("a");
        for i in 0..KEPT + 50 {
            say(Level::Error, &format!("{i}"));
        }
        assert!(log().messages.len() <= KEPT);
    }
}
