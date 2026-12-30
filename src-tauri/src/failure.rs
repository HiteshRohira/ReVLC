//! Why something didn't play, in plain words. Only what can be known: the
//! file is looked at, or its server asked, and libVLC says which formats it
//! found and couldn't decode. What stays unknown is said to be.

use std::io::{ErrorKind, Read};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use serde::Serialize;

use crate::links::{self, Trouble};
use crate::playlist::Item;
use crate::{is_capture, playlist_file, stream, web};

/// How long a drive gets to say whether it has the file: a network share
/// whose server is gone can keep the system waiting for minutes.
const DRIVE_WITHIN: Duration = Duration::from_secs(10);
/// How long it gets to say which folders it has, with someone waiting to choose a file.
const FOLDER_WITHIN: Duration = Duration::from_secs(2);
/// How long a server gets to take a connection.
const CONNECT_WITHIN: Duration = Duration::from_secs(6);
/// How long a web server gets to answer. libVLC has waited for it already.
const ANSWER_WITHIN: Duration = Duration::from_secs(12);

/// Something that's open and didn't play, or stopped part-way.
pub struct Case {
    pub item: Item,
    /// Some of it played.
    pub played: bool,
    /// Whether libVLC could play any of the streams it found. `None` if it
    /// found none.
    pub streams: Option<bool>,
    /// The names of their formats.
    pub formats: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reason {
    pub text: String,
    /// The file isn't where it was, so it may be somewhere else.
    pub missing: bool,
}

impl Reason {
    fn new(text: impl Into<String>) -> Self {
        Self { text: text.into(), missing: false }
    }

    fn missing(text: impl Into<String>) -> Self {
        Self { text: text.into(), missing: true }
    }
}

/// What the player shows in place of what didn't play.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub uri: String,
    pub title: String,
    /// "file", "link", "disc" or "device".
    pub kind: &'static str,
    /// Nothing while that's being looked into.
    pub why: Option<String>,
    /// It stopped part-way.
    pub played: bool,
    /// Whether to offer looking for the file.
    pub missing: bool,
    pub in_history: bool,
}

/// What kind of thing `uri` is, for the UI's words.
pub fn kind(uri: &str) -> &'static str {
    if local(uri).is_some() {
        "file"
    } else if ["dvd", "dvdsimple", "bluray", "cdda"].iter().any(|s| uri.split_once("://").is_some_and(|(scheme, _)| scheme == *s)) {
        "disc"
    } else if is_capture(uri) {
        "device"
    } else {
        "link"
    }
}

/// The path of a file on this computer or a mounted share.
fn local(uri: &str) -> Option<String> {
    playlist_file::file_uri_path(uri).or_else(|| (!uri.contains("://")).then(|| uri.to_string()))
}

/// The folder the file `uri` was in, or the closest one above it that's
/// still there, to look for the file from. `None` when a drive doesn't say.
pub async fn closest_folder(uri: &str) -> Option<PathBuf> {
    let path = PathBuf::from(local(uri)?);
    let looking = tauri::async_runtime::spawn_blocking(move || path.ancestors().skip(1).find(|folder| folder.is_dir()).map(Path::to_path_buf));
    tokio::time::timeout(FOLDER_WITHIN, looking).await.ok()?.ok()?
}

/// Why `case` didn't play.
pub async fn reason(case: &Case) -> Reason {
    if let Some(reason) = source(&case.item).await {
        return reason;
    }
    let kind = kind(&case.item.uri);
    // There was a server to ask, and it answered: not so with udp://, say.
    let asked = web::is_http(&case.item.uri) || server_of(&case.item.uri).is_some();
    Reason::new(match (kind, case.streams) {
        ("disc", _) if !case.played => "ReVLC couldn't read this disc. It may be scratched, copy-protected or no longer in the drive.".into(),
        ("device", _) => "ReVLC couldn't get anything from this device. It may be unplugged or in use by another app.".into(),
        _ if case.played => "It stopped part-way, and ReVLC couldn't find out why. Trying again goes on from there.".into(),
        (_, Some(false)) => match case.formats.join(" and ") {
            names if names.is_empty() => "It's in a format ReVLC can't play.".into(),
            names => format!("It's in a format ReVLC can't play: {names}."),
        },
        ("file", None) => "ReVLC found no video or sound in this file. It may be damaged, or not be a media file.".into(),
        ("file", _) => "ReVLC knows this file's format, but couldn't get any picture or sound out of it. It may be damaged or incomplete.".to_string(),
        (_, None) if !known(&case.item.uri) => "ReVLC doesn't know this kind of address.".into(),
        (_, None) if asked => "The server answered, but ReVLC found no video or sound at this address.".into(),
        (_, None) => "ReVLC found no video or sound at this address.".into(),
        _ if asked => "The server answered, but no picture or sound came from it.".into(),
        _ => "No picture or sound came from this address.".into(),
    })
}

/// What's wrong with where `item` comes from: its file or its server. `None`
/// if there's nothing wrong with that, or nothing to be found out.
pub async fn source(item: &Item) -> Option<Reason> {
    if let Some(path) = local(&item.uri) {
        let looking = tauri::async_runtime::spawn_blocking(move || file(Path::new(&path)));
        return match tokio::time::timeout(DRIVE_WITHIN, looking).await {
            Ok(found) => found.ok().flatten(),
            Err(_) => Some(Reason::new("The drive or network folder it's on isn't answering.")),
        };
    }
    if kind(&item.uri) != "link" {
        return None;
    }
    if !web::is_http(&item.uri) {
        let (server, port) = server_of(&item.uri)?;
        return connection(server, port).await;
    }
    // At the same time, as each can take a while and both may be needed.
    let asked = (links::host(&item.uri), port_of(&item.uri));
    let connecting = tauri::async_runtime::spawn(connection(asked.0.clone(), asked.1));
    let connection = async |server: String, port: u16| match (server, port) {
        same if same == asked => connecting.await.ok().flatten(),
        // Where it was sent on to.
        (server, port) => connection(server, port).await,
    };
    let trouble = tokio::time::timeout(ANSWER_WITHIN, links::trouble(item)).await;
    Some(match trouble.unwrap_or_else(|_| Some(Trouble::Late(links::host(&item.uri))))? {
        // Without a port there was nothing to connect with.
        Trouble::Unreachable(server, port) if port != 0 => match connection(server.clone(), port).await {
            Some(why) => why,
            None if port == 443 => Reason::new(format!("ReVLC couldn't make a secure connection to {server}.")),
            None => Reason::new(format!("{server} closed the connection without answering.")),
        },
        Trouble::Late(server) => connection(server.clone(), port_of(&item.uri)).await.unwrap_or_else(|| silent(&server)),
        Trouble::Status(server, status) => Reason::new(match status {
            404 | 410 => format!("There's nothing at this address on {server} any more ({status})."),
            401 | 403 => format!("{server} doesn't allow this to be played ({status}). It may need you to sign in, or the link may have expired."),
            429 => format!("{server} is getting too many requests from you ({status}). Try again in a while."),
            500..=599 => format!("{server} has a problem of its own ({status}). Try again later."),
            _ => format!("{server} answered with an error ({status})."),
        }),
        Trouble::Page(server) => Reason::new(format!("This address on {server} is a web page, not a video.")),
        Trouble::Nowhere(server) => Reason::new(format!("{server} sent ReVLC on to an address that doesn't work.")),
        Trouble::Loops => Reason::new("This address only leads back to itself."),
        other => Reason::new(format!("{other}.")),
    })
}

fn silent(server: &str) -> Reason {
    Reason::new(format!("There's no answer from {server}. It may be turned off or busy."))
}

/// What's wrong with the file at `path`.
fn file(path: &Path) -> Option<Reason> {
    let not_allowed = || Reason::new("You don't have permission to open this file.");
    let unreadable = || Reason::new("The file is there, but it can't be read from its drive.");
    let found = match path.metadata() {
        Ok(found) => found,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => return Some(not_allowed()),
        Err(_) => {
            return Some(Reason::missing(match away(path) {
                Some(drive) => drive,
                None if path.symlink_metadata().is_ok() => "This is a link to a file that isn't there any more.".into(),
                None if path.try_exists().is_ok() => "The file isn't there. It may have been moved, renamed or deleted.".into(),
                None => return Some(unreadable()),
            }));
        }
    };
    if !found.is_file() {
        return None;
    }
    if found.len() == 0 {
        return Some(Reason::new("The file is empty. It may not have finished downloading or copying."));
    }
    match std::fs::File::open(path).and_then(|mut file| file.read(&mut [0])) {
        Ok(_) => None,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => Some(not_allowed()),
        Err(_) => Some(unreadable()),
    }
}

/// Says that the drive or share `path` is on isn't connected, if it isn't.
fn away(path: &Path) -> Option<String> {
    let mut parts = path.components();
    #[cfg(windows)]
    {
        use std::path::Prefix;
        let Some(Component::Prefix(prefix)) = parts.next() else { return None };
        let root: PathBuf = [Component::Prefix(prefix), Component::RootDir].iter().collect();
        if root.metadata().is_ok() {
            return None;
        }
        match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => Some(format!("Drive {}: isn't connected.", letter as char)),
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                Some(format!("The network folder {} on {} can't be reached.", share.to_string_lossy(), server.to_string_lossy()))
            }
            _ => None,
        }
    }
    #[cfg(not(windows))]
    {
        // Where the system puts drives: /Volumes/name, /media/user/name.
        let places: &[(&str, usize)] = if cfg!(target_os = "macos") { &[("/Volumes", 1)] } else { &[("/run/media", 2), ("/media", 2), ("/mnt", 1)] };
        let (place, deep) = places.iter().find(|(place, _)| path.starts_with(place))?;
        let depth = Path::new(place).components().count() + deep;
        let root: PathBuf = parts.by_ref().take(depth).collect();
        // The file itself is in the place, not on a drive in it.
        if root == path || root.exists() {
            return None;
        }
        let Some(Component::Normal(name)) = root.components().next_back() else { return None };
        Some(format!("The drive “{}” isn't connected.", name.to_string_lossy()))
    }
}

/// Whether libVLC knows `uri`'s kind of address: its own names for them,
/// some only on one system, beside those of the web and [`server_of`].
fn known(uri: &str) -> bool {
    let scheme = uri.split_once("://").map_or(uri, |(scheme, _)| scheme).to_ascii_lowercase();
    // One that names a format too: "http/ts".
    let scheme = scheme.split('/').next().unwrap_or_default();
    web::is_http(uri)
        || server_of(&format!("{scheme}://server")).is_some()
        || scheme.starts_with("dvb")
        || [
            "udp", "udp4", "udp6", "udpstream", "udplite", "rtp", "rtptcp", "tcp", "srt", "rist", "sdp", "satip", "live", "livedotcom", "mmsu", "rtmps", "rtmpe", "rtmpt",
            "rtmpte", "rtmpts", "unsv", "itpc", "icyx", "cifs", "upnp", "mtp", "vnc", "rdp", "atsc", "cable", "satellite", "terrestrial", "vcd", "svcd", "dvdnav", "dvdread",
            "file", "directory", "dir", "stream", "fd", "concat", "concast", "list", "attachment", "timecode", "imem", "shm", "vdr", "avio", "vlc",
        ]
        .contains(&scheme)
}

/// The server and port in an address that isn't the web's. `None` for what
/// has no server to connect to, such as udp://.
fn server_of(uri: &str) -> Option<(String, u16)> {
    let (scheme, rest) = uri.split_once("://")?;
    let default = match scheme.to_ascii_lowercase().as_str() {
        "rtsp" | "rtspu" => 554,
        "rtmp" => 1935,
        "ftp" => 21,
        "ftps" => 990,
        "ftpes" => 21,
        "sftp" => 22,
        "smb" => 445,
        "nfs" => 2049,
        "mms" | "mmst" => 1755,
        "mmsh" => 80,
        _ => return None,
    };
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let (host, port) = match host.strip_prefix('[').and_then(|h| h.split_once(']')) {
        Some((host, port)) => (host, port.strip_prefix(':')),
        None => host.split_once(':').map_or((host, None), |(host, port)| (host, Some(port))),
    };
    (!host.is_empty()).then(|| (host.to_string(), port.and_then(|p| p.parse().ok()).unwrap_or(default)))
}

fn port_of(url: &str) -> u16 {
    reqwest::Url::parse(url).ok().and_then(|u| u.port_or_known_default()).unwrap_or(80)
}

/// What keeps this computer from connecting to `server`, if anything does.
async fn connection(server: String, port: u16) -> Option<Reason> {
    let (name, asked) = (server.clone(), server);
    let connecting = tauri::async_runtime::spawn_blocking(move || connect(&asked, port));
    // Looking up a name has no limit of its own.
    tokio::time::timeout(CONNECT_WITHIN * 3, connecting).await.map_or_else(|_| Some(silent(&name)), |found| found.ok().flatten())
}

fn connect(server: &str, port: u16) -> Option<Reason> {
    let bare = server.trim_start_matches('[').trim_end_matches(']');
    let found: Vec<_> = (bare, port).to_socket_addrs().map(Iterator::collect).unwrap_or_default();
    // Without a network even this computer's own servers can be reached.
    if stream::lan_address().is_none() && !found.iter().any(|a| a.ip().is_loopback()) {
        return Some(Reason::new("You're offline. Connect to a network and try again."));
    }
    if found.is_empty() {
        return Some(Reason::new(format!("The address {server} wasn't found. Check its spelling and your internet connection.")));
    }
    let mut refused = false;
    // The first few: an answer from any will do.
    for address in found.iter().take(3) {
        match TcpStream::connect_timeout(address, CONNECT_WITHIN) {
            Ok(_) => return None,
            Err(e) => refused |= e.kind() == ErrorKind::ConnectionRefused,
        }
    }
    Some(if refused { Reason::new(format!("{server} is there, but nothing is being served at this address.")) } else { silent(server) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn why(uri: &str, streams: Option<bool>, formats: &[&str]) -> Reason {
        let case = Case { item: Item::new(uri), played: false, streams, formats: formats.iter().map(|f| f.to_string()).collect() };
        tauri::async_runtime::block_on(reason(&case))
    }

    #[test]
    fn files_say_what_is_wrong_with_them() {
        let dir = std::env::temp_dir().join(format!("revlc-failure-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name).to_string_lossy().into_owned();
        std::fs::write(path("empty.mkv"), b"").unwrap();
        std::fs::write(path("odd.mkv"), b"not a video").unwrap();

        let gone = why(&path("gone.mkv"), None, &[]);
        assert!(gone.missing && gone.text.contains("moved, renamed or deleted"), "{gone:?}");
        assert!(why(&path("empty.mkv"), None, &[]).text.contains("is empty"));
        let odd = why(&path("odd.mkv"), None, &[]);
        assert!(!odd.missing && odd.text.contains("no video or sound"), "{odd:?}");
        assert!(why(&path("odd.mkv"), Some(false), &["Some Codec"]).text.ends_with("can't play: Some Codec."));
        assert!(why(&path("odd.mkv"), Some(true), &[]).text.contains("damaged or incomplete"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(path("gone.mkv"), path("link.mkv")).unwrap();
            assert!(why(&path("link.mkv"), None, &[]).text.contains("link to a file"));
        }
        let from = |uri: &str| tauri::async_runtime::block_on(closest_folder(uri));
        assert_eq!(from(&path("gone.mkv")).as_deref(), Some(dir.as_path()));
        assert_eq!(from(&path("Moved/Films/gone.mkv")).as_deref(), Some(dir.as_path()));
        assert_eq!(from("https://example.com/a.mkv"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_drive_that_is_away_is_named() {
        assert_eq!(why("/Volumes/No such drive/Films/a.mkv", None, &[]), Reason::missing("The drive “No such drive” isn't connected."));
        assert!(why("/Volumes/a.mkv", None, &[]).text.contains("isn't there"));
    }

    #[test]
    fn servers_say_what_is_wrong_with_them() {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut asked = [0; 1024];
                let read = stream.read(&mut asked).unwrap_or(0);
                let status = if asked[..read].starts_with(b"GET /gone") { "404 Not Found" } else { "403 Forbidden" };
                let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        assert!(why(&format!("http://127.0.0.1:{port}/gone.mp4"), None, &[]).text.contains("any more (404)"));
        assert!(why(&format!("http://127.0.0.1:{port}/a.mp4"), None, &[]).text.contains("doesn't allow"));
        // Reached, and so nothing wrong with the connection.
        assert!(why(&format!("rtsp://127.0.0.1:{port}/a"), None, &[]).text.contains("no video or sound"));
        assert_eq!(why("udp://@239.0.0.1:1234", None, &[]), Reason::new("ReVLC found no video or sound at this address."));
        assert_eq!(why("foo://bar", None, &[]), Reason::new("ReVLC doesn't know this kind of address."));
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert!(why(&format!("http://127.0.0.1:{free}/a.mp4"), None, &[]).text.contains("nothing is being served"));
    }

    #[test]
    fn servers_are_read_from_addresses() {
        assert_eq!(server_of("rtsp://me:pw@cam.local/live"), Some(("cam.local".into(), 554)));
        assert_eq!(server_of("rtmp://[::1]:1936/app"), Some(("::1".into(), 1936)));
        assert_eq!(server_of("udp://@239.0.0.1:1234"), None);
        assert_eq!((kind("/a.mkv"), kind("dvd:///dev/sr0"), kind("https://a.example/b")), ("file", "disc", "link"));
    }
}
