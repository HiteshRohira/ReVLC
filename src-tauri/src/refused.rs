//! Links to a server that's there but takes no connections. Windows needs 2 s
//! to find that out for each address a server has, and libVLC then tries all
//! over again in another way. So while a link is slow to open, this asks the
//! server too, and has libVLC give up once both were refused. It also has it
//! give up on a video whose server stopped sending it, if it doesn't itself.

use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

use crate::Session;
use crate::engine::{Engine, State};
use crate::failure::Reason;

/// How long a link gets before its server is asked. After libVLC, so that a
/// server that takes just one connection gives it that one.
const AFTER: Duration = Duration::from_millis(700);
/// How long each of a server's addresses gets. One that doesn't answer isn't
/// refusing.
const WITHIN: Duration = Duration::from_secs(6);

/// A link that's being opened.
pub struct Watch {
    pub generation: u64,
    since: Instant,
    told: oneshot::Receiver<Reason>,
}

impl Watch {
    /// What's wrong, if it's that. Waits if that's being looked into.
    pub async fn reason(self) -> Option<Reason> {
        if self.since.elapsed() < AFTER { None } else { self.told.await.ok() }
    }
}

/// Watches what `session` is opening, if it's a link to a server.
pub fn watch(session: &Arc<Session>, generation: u64) -> Option<Watch> {
    let (server, port) = address(&session.current_uri()?)?;
    let session = session.clone();
    let unreached = session.engine.unreached();
    let (tell, told) = oneshot::channel();
    let opening = move |session: &Session| session.engine.generation() == generation && session.engine.state() == State::Opening;
    let watching = move || {
        thread::sleep(AFTER);
        if !opening(&session) || !refuses(&server, port) {
            return;
        }
        let _ = tell.send(reason(&server));
        // Nothing else can be opened meanwhile.
        let _transition = session.transition();
        if opening(&session) && session.engine.unreached() > unreached {
            session.engine.give_up();
        }
    };
    thread::Builder::new().name("refused".into()).spawn(watching).ok()?;
    Some(Watch { generation, since: Instant::now(), told })
}

/// How long nothing more is shown of a video that stopped coming before it's
/// ended.
const STUCK: Duration = Duration::from_secs(3);

/// Ends what `session` plays once its server is lost and libVLC, with nothing
/// left to show, goes on looking: older ones do in an MKV file, as on Linux.
pub fn watch_the_rest(session: &Arc<Session>, generation: u64) {
    let Some(uri) = session.current_uri().filter(|uri| crate::webcache::has(uri)) else { return };
    let session = Arc::downgrade(session);
    let watching = move || {
        let mut stuck = Stuck::default();
        loop {
            thread::sleep(Duration::from_secs(1));
            let Some(session) = session.upgrade().filter(|s| s.engine.generation() == generation) else { return };
            if stuck.now(&*session.engine, &uri) {
                // Nothing else can be opened meanwhile.
                let _transition = session.transition();
                if session.engine.generation() == generation {
                    session.engine.give_up();
                }
                return;
            }
        }
    };
    let _ = thread::Builder::new().name("the-rest".into()).spawn(watching);
}

/// How much was shown when that was last more than before, and since when.
#[derive(Default)]
pub struct Stuck(Option<(i64, Instant)>);

impl Stuck {
    pub fn now(&mut self, engine: &dyn Engine, uri: &str) -> bool {
        if !crate::webcache::lost(uri) || !matches!(engine.state(), State::Playing | State::Buffering) {
            self.0 = None;
            return false;
        }
        let came = engine.stats().map_or(0, |s| s.came());
        match self.0 {
            Some((before, since)) if before == came => since.elapsed() >= STUCK,
            _ => {
                self.0 = Some((came, Instant::now()));
                false
            }
        }
    }
}

/// As [`crate::failure`] says it.
fn reason(server: &str) -> Reason {
    Reason { text: format!("{server} is there, but nothing is being served at this address."), missing: false }
}

fn address(uri: &str) -> Option<(String, u16)> {
    let url = reqwest::Url::parse(uri).ok()?;
    let port = url.port_or_known_default().or_else(|| (url.scheme() == "rtsp").then_some(554))?;
    ["http", "https", "rtsp"].contains(&url.scheme()).then_some((url.host_str()?.to_string(), port))
}

/// Whether every address of `server` refuses a connection. In turn, as
/// libVLC tries them.
fn refuses(server: &str, port: u16) -> bool {
    let bare = server.trim_start_matches('[').trim_end_matches(']');
    let Ok(addresses) = (bare, port).to_socket_addrs() else { return false };
    let addresses: Vec<_> = addresses.collect();
    !addresses.is_empty() && addresses.iter().all(|a| TcpStream::connect_timeout(a, WITHIN).is_err_and(|e| e.kind() == ErrorKind::ConnectionRefused))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn only_a_server_that_takes_no_connections_refuses() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(!refuses("127.0.0.1", port));
        drop(listener);
        assert!(refuses("127.0.0.1", port));
        // Said in the same words either way.
        let item = crate::playlist::Item::new(format!("rtsp://127.0.0.1:{port}/a"));
        assert_eq!(tauri::async_runtime::block_on(crate::failure::source(&item)), Some(reason("127.0.0.1")));
    }

    #[test]
    fn a_server_and_its_port_are_read_from_its_address() {
        assert_eq!(address("rtsp://me:pw@cam.local/live"), Some(("cam.local".into(), 554)));
        assert_eq!(address("https://a.example/b.m3u8"), Some(("a.example".into(), 443)));
        assert_eq!((address("/films/a.mkv"), address("udp://@239.0.0.1:1234")), (None, None));
    }
}
