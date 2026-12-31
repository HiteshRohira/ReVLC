//! Streaming to the network, like VLC's Media → Stream: files, streams,
//! discs and what's playing, over HTTP, RTSP, RTP or UDP. Each stream has a
//! libVLC player of its own, with no window or sound.

use std::net::{IpAddr, Ipv4Addr, TcpListener, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State as Managed};
use tauri::ipc::Channel;

use crate::convert::profiles::Profile;
use crate::convert::sout::{self, Module};
use crate::convert::{Source, Subtitle, current_item, direct, job_options, job_settings, stem};
use crate::engine::{Engine, State};
use crate::playlist::{Item, percent_decode, title_for};
use crate::{Player, Res, Shared, failure, unix_ms};

/// How long starting may take before the dialog stops waiting for it.
const START: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    Http,
    Rtsp,
    Rtp,
    Udp,
}

impl Method {
    /// Whether others connect to this computer, rather than it sending to an address.
    fn serves(self) -> bool {
        matches!(self, Self::Http | Self::Rtsp)
    }
}

/// Where and how to stream.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Target {
    method: Method,
    /// Who it's sent to, for RTP and UDP: a computer, or a multicast group.
    address: String,
    port: u16,
    /// For HTTP and RTSP.
    path: String,
    profile: Profile,
}

/// A checked [`Target`].
#[derive(Clone, Debug)]
struct Plan {
    method: Method,
    address: String,
    port: u16,
    path: String,
    profile: Profile,
    /// A port on this computer that gets a copy, to play it here too. Only
    /// for what's sent to an address: a served one is played like anyone else.
    copy: Option<u16>,
    /// It's what's playing, already under the name the player shows.
    named: bool,
}

impl Target {
    fn check(self) -> Result<Plan, String> {
        let profile = self.profile.check()?;
        let info = profile.container.info();
        let fits = if self.method == Method::Http { info.http } else { info.network };
        if !fits {
            return Err(format!("{} can't be streamed this way. Choose another profile.", info.name));
        }
        if self.port == 0 {
            return Err("Choose a port from 1 to 65535".into());
        }
        let address = self.address.trim().trim_start_matches('[').trim_end_matches(']').to_string();
        if !self.method.serves() {
            let name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-');
            if address.is_empty() {
                return Err("Enter the address to send to".into());
            }
            if address.parse::<IpAddr>().is_err() && !address.chars().all(name) {
                return Err(format!("{address} isn't an address"));
            }
        }
        Ok(Plan { method: self.method, address, port: self.port, path: url_path(&self.path), profile, copy: None, named: false })
    }
}

/// A path as it goes in a URL, which is also how libVLC compares what's asked for.
fn url_path(path: &str) -> String {
    let mut out = String::from("/");
    for b in path.trim().trim_start_matches('/').bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// An address with its port, IPv6 in brackets.
fn with_port(address: &str, port: u16) -> String {
    if address.contains(':') { format!("[{address}]:{port}") } else { format!("{address}:{port}") }
}

impl Plan {
    fn modules(&self) -> Vec<Module> {
        let udp = |to: String| Module::new("std").word("access", "udp").word("mux", "ts").text("dst", to);
        let output = match self.method {
            // Without an address, libVLC listens on all of the computer's.
            Method::Http => self.profile.container.mux(Module::new("std").word("access", "http")).text("dst", format!(":{}{}", self.port, self.path)),
            // As MPEG-TS: sent apart, libVLC can't describe tracks it has converted.
            Method::Rtsp => Module::new("rtp").text("sdp", format!("rtsp://:{}{}", self.port, self.path)).word("mux", "ts"),
            Method::Rtp => Module::new("rtp").text("dst", &*self.address).number("port", self.port).word("mux", "ts"),
            Method::Udp => udp(with_port(&self.address, self.port)),
        };
        let output = match self.copy {
            Some(port) => Module::new("duplicate").chain("dst", &[output]).chain("dst", &[udp(format!("127.0.0.1:{port}"))]),
            None => output,
        };
        self.profile.transcode(true).into_iter().chain([output]).collect()
    }

    /// The address to open it at, from another device when `host` is this
    /// computer's address on the network.
    fn url(&self, host: &str) -> String {
        let group = self.address.parse::<IpAddr>().is_ok_and(|a| a.is_multicast());
        let at = if group { with_port(&self.address, self.port) } else { format!(":{}", self.port) };
        match self.method {
            Method::Http => format!("http://{}{}", with_port(host, self.port), self.path),
            Method::Rtsp => format!("rtsp://{}{}", with_port(host, self.port), self.path),
            Method::Rtp => format!("rtp://@{at}"),
            Method::Udp => format!("udp://@{at}"),
        }
    }

    /// Where this computer plays it.
    fn local_url(&self) -> String {
        match self.copy {
            Some(port) => format!("udp://@127.0.0.1:{port}"),
            None => self.url("127.0.0.1"),
        }
    }
}

/// This computer's address on the network, or `None` without one. Nothing
/// is sent: connecting a UDP socket only picks the way out.
pub fn lan_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // An address kept for documentation, so no one's.
    socket.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    Some(socket.local_addr().ok()?.ip()).filter(|ip| !ip.is_unspecified() && !ip.is_loopback())
}

/// Whether a window plays the stream `id`, or has it in its queue.
fn is_here(shared: &Shared, id: u64) -> bool {
    shared.sessions().iter().any(|s| !s.is_closing() && s.playlist().items.iter().any(|item| item.stream == Some(id)))
}

/// Takes the stream `id` out of every window that has it, as it's over.
/// Only needed for the copy of one sent by RTP or UDP: nothing tells its
/// player that no more will come, so it would wait for ever.
fn close_here(shared: &Shared, id: u64) {
    let its = |item: &Item| item.stream == Some(id);
    for session in shared.sessions() {
        // Without the transition lock, which a window can hold for a while.
        if session.is_closing() || !session.playlist().items.iter().any(its) {
            continue;
        }
        let _transition = session.transition();
        if session.current_item().as_ref().is_some_and(its) {
            session.stop_locked(true);
        }
        session.change_playlist(|queue| {
            while let Some(i) = queue.items.iter().position(its) {
                queue.remove(i);
            }
        });
        session.emit_playlist();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum StreamState {
    Starting,
    Running,
    Ended,
    Failed,
}

/// A stream, as the UI shows it.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamView {
    id: u64,
    title: String,
    method: Method,
    state: StreamState,
    /// Where others open it.
    url: String,
    /// Who it's sent to, for RTP and UDP.
    address: Option<String>,
    /// When it started, in Unix ms.
    since: u64,
    error: Option<String>,
}

struct Stream {
    view: StreamView,
    /// Where this computer opens it.
    local: String,
    stop: bool,
    /// Its copy was played here until it failed (see [`close_here`]).
    was_here: bool,
    /// What it takes to start it, and to try that again.
    work: Arc<Work>,
}

/// What a stream sends, and how.
struct Work {
    item: Item,
    plan: Plan,
    options: Vec<String>,
}

impl Stream {
    /// One that failed stays listed, to say why, until it's removed or
    /// tried again.
    fn live(&self) -> bool {
        self.view.state != StreamState::Failed
    }
}

/// The streams running, and those that failed. Shared by all windows.
#[derive(Clone, Default)]
pub struct Streams {
    inner: Arc<(Mutex<Vec<Stream>>, Condvar)>,
    /// The app is quitting, and closes its players itself.
    quitting: Arc<AtomicBool>,
}

impl Streams {
    fn list(&self) -> MutexGuard<'_, Vec<Stream>> {
        self.inner.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn views(&self) -> Vec<StreamView> {
        self.list().iter().map(|s| s.view.clone()).collect()
    }

    /// How many are running.
    pub fn active(&self) -> usize {
        self.list().iter().filter(|s| s.live()).count()
    }

    fn update(&self, shared: &Shared, id: u64, change: impl FnOnce(&mut StreamView)) {
        if let Some(stream) = self.list().iter_mut().find(|s| s.view.id == id) {
            change(&mut stream.view);
        }
        self.inner.1.notify_all();
        shared.ui.emit_json("stream://changed", serde_json::json!(self.views()));
    }

    /// Whether `id` was asked to stop, waiting up to `wait` for that.
    fn stopping(&self, id: u64, wait: Duration) -> bool {
        let running = |list: &Vec<Stream>| list.iter().any(|s| s.view.id == id && !s.stop);
        let (list, _) = self.inner.1.wait_timeout_while(self.list(), wait, |list| running(list)).unwrap_or_else(|e| e.into_inner());
        !running(&list)
    }

    fn stop(&self, which: impl Fn(u64) -> bool) {
        self.list().iter_mut().filter(|s| which(s.view.id)).for_each(|s| s.stop = true);
        self.inner.1.notify_all();
    }

    /// Stops them all as the app quits.
    pub fn end(&self) {
        self.quitting.store(true, Ordering::Release);
        self.stop(|_| true);
        let _ = self.inner.1.wait_timeout_while(self.list(), Duration::from_secs(3), |list| list.iter().any(Stream::live));
    }

    /// The app didn't quit after all.
    pub fn go_on(&self) {
        self.quitting.store(false, Ordering::Release);
    }

    /// Runs a stream until its source ends or it's stopped.
    fn run(&self, shared: &Shared, id: u64, work: &Work) {
        let Work { item, plan, options } = work;
        let result = shared.engine.new_player(&job_settings(shared)).map_err(|e| e.message).and_then(|engine| {
            let result = self.follow(shared, &*engine, id, item, plan, options);
            engine.shutdown();
            result
        });
        let failed = result.is_err();
        self.update(shared, id, |view| match result {
            Ok(()) => view.state = StreamState::Ended,
            Err(e) => (view.state, view.error) = (StreamState::Failed, Some(e)),
        });
        // Time for `start` to see how it ended, if it's still waiting.
        let stopped = self.stopping(id, Duration::from_millis(500));
        // Not one that failed, which may be starting again already.
        if stopped || !failed {
            self.list().retain(|s| s.view.id != id);
        }
        self.inner.1.notify_all();
        shared.ui.emit_json("stream://changed", serde_json::json!(self.views()));

        if plan.copy.is_some() {
            if !stopped {
                // What's still buffered here is the end of it.
                let buffered = shared.settings().network_caching.clamp(0, 10_000) as u64;
                std::thread::sleep(Duration::from_millis(buffered));
            }
            if !self.quitting.load(Ordering::Acquire) {
                // Before it goes, for one that's tried again meanwhile.
                let here = is_here(shared, id);
                self.list().iter_mut().filter(|s| s.view.id == id).for_each(|s| s.was_here = here);
                close_here(shared, id);
            }
        }
    }

    fn follow(&self, shared: &Shared, engine: &dyn Engine, id: u64, item: &Item, plan: &Plan, options: &[String]) -> Result<(), String> {
        let mut all = [options, &item.options].concat();
        all.push(sout::option(&plan.modules()));
        engine.open(&item.uri, &all, true, &[])?;
        let mut running = false;
        while !self.stopping(id, Duration::from_millis(200)) {
            match engine.state() {
                State::Error => return Err(why_failed(item, running)),
                // Over with nothing of it sent, such as a link that isn't there any more.
                State::Ended | State::Stopped if !running && engine.length() <= 0 => {
                    let case = failure::Case { item: item.clone(), played: false, streams: None, formats: Vec::new() };
                    return Err(tauri::async_runtime::block_on(failure::reason(&case)).text);
                }
                State::Ended | State::Stopped => return Ok(()),
                State::Playing if !running && engine.time() > 0 => {
                    running = true;
                    // Its own title, as the player shows, not the end of its address.
                    let end_of = |address: &str, title: &str| address.ends_with(title) || percent_decode(address).ends_with(title);
                    let title = engine.media_title().filter(|t| !plan.named && !end_of(&item.uri, t));
                    self.update(shared, id, |view| {
                        view.state = StreamState::Running;
                        view.title = title.unwrap_or_else(|| view.title.clone());
                    });
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// Why the stream of `item` failed: what's wrong with where it comes from,
/// or else with sending it, which libVLC doesn't say more about.
fn why_failed(item: &Item, running: bool) -> String {
    match tauri::async_runtime::block_on(failure::source(item)) {
        Some(reason) => reason.text,
        None if running => "It stopped part-way, and ReVLC couldn't find out why.".into(),
        None => "ReVLC couldn't stream it this way. Another profile may work.".into(),
    }
}

/// Checks that others can connect to `plan`'s port: libVLC only says the
/// output failed, not why.
fn check_port(plan: &Plan) -> Res {
    if !plan.method.serves() {
        return Ok(());
    }
    TcpListener::bind((Ipv4Addr::UNSPECIFIED, plan.port)).map(drop).map_err(|e| match e.kind() {
        std::io::ErrorKind::AddrInUse => format!("Port {} is already used by something else. Choose another one.", plan.port),
        std::io::ErrorKind::PermissionDenied => format!("Port {} can't be used. Choose one above 1023.", plan.port),
        _ => format!("Port {} can't be used: {e}", plan.port),
    })
}

/// What the dialog shows before starting.
#[derive(Serialize)]
pub struct Preview {
    /// libVLC's description of the stream, as VLC's own dialog shows.
    sout: String,
    url: String,
    /// Whether this computer is on a network.
    online: bool,
}

#[tauri::command]
pub async fn stream_preview(target: Target) -> Result<Preview, String> {
    let plan = target.check()?;
    let lan = lan_address();
    let host = lan.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)).to_string();
    Ok(Preview { sout: format!("#{}", sout::chain(&plan.modules())), url: plan.url(&host), online: lan.is_some() })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    source: Source,
    target: Target,
    subtitle: Option<Subtitle>,
    /// Play it here as well.
    also_play: bool,
}

/// Starts a stream, and answers once it runs (or still hasn't after a
/// while, for a source that's slow to open). `begun` gets its id before
/// that, so a start can be cancelled.
#[tauri::command]
pub async fn stream_start(player: Player, streams: Managed<'_, Streams>, request: Request, begun: Channel<u64>) -> Result<StreamView, String> {
    let shared = player.shared()?.clone();
    let current = current_item(&player);
    let streams = streams.inner().clone();
    tauri::async_runtime::spawn_blocking(move || start(&shared, &streams, request, current, &begun)).await.map_err(|e| e.to_string())?
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn start(shared: &Arc<Shared>, streams: &Streams, request: Request, current: Option<Item>, begun: &Channel<u64>) -> Result<StreamView, String> {
    let mut plan = request.target.check()?;
    plan.named = matches!(request.source, Source::Current);
    let items = request.source.items(current)?;
    let item = items.into_iter().next().ok_or("Choose something to stream first")?;
    check_port(&plan)?;
    if !plan.method.serves() && request.also_play {
        let free = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|s| s.local_addr()).map_err(|e| e.to_string())?;
        plan.copy = Some(free.port());
    }
    let mut options = job_options();
    options.extend(direct(&item.uri));
    let track = match &request.subtitle {
        Some(Subtitle::File(path)) => {
            options.push(format!(":sub-file={path}"));
            None
        }
        Some(Subtitle::Track(n)) => Some(*n),
        None => Some(0),
    };
    options.extend(plan.profile.track_options(false, track));

    let host = lan_address().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)).to_string();
    // Until its own title is known, unless that's from its file name too.
    let title = if plan.named && item.title != title_for(&item.uri) { item.title.clone() } else { stem(&item) };
    let view = StreamView {
        id: next_id(),
        title,
        method: plan.method,
        state: StreamState::Starting,
        url: plan.url(&host),
        address: (!plan.method.serves()).then(|| plan.address.clone()),
        since: unix_ms(),
        error: None,
    };
    let id = view.id;
    let mut last = view.clone();
    let work = Arc::new(Work { item, plan, options });
    streams.list().push(Stream { view, local: work.plan.local_url(), stop: false, was_here: false, work: work.clone() });
    let _ = begun.send(id);
    shared.ui.emit_json("stream://changed", serde_json::json!(streams.views()));
    {
        let (streams, shared) = (streams.clone(), shared.clone());
        std::thread::spawn(move || streams.run(&shared, id, &work));
    }
    let end = Instant::now() + START;
    let mut list = streams.list();
    loop {
        match list.iter().find(|s| s.view.id == id) {
            Some(s) => last = s.view.clone(),
            // Over already: `last` has how, unless it was missed.
            None if last.state == StreamState::Starting => return Err("The stream ended before it began".into()),
            None => {}
        }
        match last.state {
            StreamState::Running => return Ok(last),
            // The dialog says why, so it isn't listed.
            StreamState::Failed => {
                list.retain(|s| s.view.id != id);
                drop(list);
                shared.ui.emit_json("stream://changed", serde_json::json!(streams.views()));
                return Err(last.error.unwrap_or_default());
            }
            StreamState::Ended => return Err("There was nothing to stream".into()),
            StreamState::Starting => {}
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(last);
        }
        list = streams.inner.1.wait_timeout(list, left).unwrap_or_else(|e| e.into_inner()).0;
    }
}

/// Plays the stream `id` here, under its name. Where opened media plays,
/// like [`crate::open_routed`].
#[tauri::command]
pub async fn stream_play(app: AppHandle, player: Player, streams: Managed<'_, Streams>, id: u64) -> Res {
    let found = streams.list().iter().find(|s| s.view.id == id).map(|s| (s.local.clone(), s.view.title.clone()));
    // Over already, which the list of streams shows.
    let Some((uri, title)) = found else { return Ok(()) };
    let item = Item { uri, title, options: Vec::new(), trusted: false, user_options: Vec::new(), stream: Some(id) };
    let (shared, here) = (player.shared()?.clone(), player.core()?.clone());
    let open = move || match crate::route_open(&shared, Some(here), std::slice::from_ref(&item.uri)) {
        Some(session) => {
            let result = session.add_items(vec![item], true);
            session.claimed.store(false, Ordering::Release);
            result
        }
        None => crate::open_player(&app, &shared, crate::Launch::default())?.add_items(vec![item], true),
    };
    tauri::async_runtime::spawn_blocking(open).await.map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn stream_list(streams: Managed<'_, Streams>) -> Result<serde_json::Value, String> {
    Ok(serde_json::json!(streams.views()))
}

/// Stops the stream `id`, or takes one that failed off the list.
#[tauri::command]
pub async fn stream_stop(player: Player, streams: Managed<'_, Streams>, id: u64) -> Res {
    streams.stop(|s| s == id);
    streams.list().retain(|s| s.view.id != id || s.live());
    player.shared()?.ui.emit_json("stream://changed", serde_json::json!(streams.views()));
    Ok(())
}

/// Starts the stream `id` again, which failed, from its beginning. Answers
/// with its new id if it's to be played here again too, once it runs.
#[tauri::command]
pub async fn stream_retry(player: Player, streams: Managed<'_, Streams>, id: u64) -> Result<Option<u64>, String> {
    let shared = player.shared()?.clone();
    let streams = streams.inner().clone();
    tauri::async_runtime::spawn_blocking(move || retry(&shared, &streams, id)).await.map_err(|e| e.to_string())?
}

fn retry(shared: &Arc<Shared>, streams: &Streams, id: u64) -> Result<Option<u64>, String> {
    let Some(work) = streams.list().iter().find(|s| s.view.id == id && !s.live()).map(|s| s.work.clone()) else { return Ok(None) };
    // One that's served stays in the queue, to be played again there.
    let still_here = work.plan.copy.is_some() && is_here(shared, id);
    check_port(&work.plan)?;
    // Once, however often it's pressed.
    let mut again = false;
    let mut here = false;
    // As a new one: the thread of the one that failed may not be done with it.
    let new = next_id();
    if let Some(stream) = streams.list().iter_mut().find(|s| s.view.id == id && !s.live()) {
        stream.stop = false;
        here = std::mem::take(&mut stream.was_here) || still_here;
        (stream.view.id, stream.view.state, stream.view.error, stream.view.since, again) = (new, StreamState::Starting, None, unix_ms(), true);
    }
    if again {
        streams.update(shared, new, |_| {});
        let (streams, shared) = (streams.clone(), shared.clone());
        std::thread::spawn(move || streams.run(&shared, new, &work));
    }
    if !here {
        return Ok(None);
    }
    let is = |list: &[Stream], state| list.iter().any(|s| s.view.id == new && s.view.state == state);
    let (list, _) = streams.inner.1.wait_timeout_while(streams.list(), START, |list| is(list, StreamState::Starting)).unwrap_or_else(|e| e.into_inner());
    Ok((is(&list, StreamState::Running) || is(&list, StreamState::Starting)).then_some(new))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::profiles::builtin;

    fn target(method: Method, address: &str, path: &str, profile: &str) -> Target {
        let profile = builtin().into_iter().find(|p| p.id == profile).unwrap().profile;
        Target { method, address: address.into(), port: 1234, path: path.into(), profile }
    }

    fn written(plan: &Plan) -> String {
        sout::chain(&plan.modules())
    }

    #[test]
    fn trying_again_plays_the_copy_here_again() {
        let (session, mock, _, dir) = crate::tests::test_core("stream-retry");
        let shared = session.shared.clone();
        shared.settings().network_caching = 0;
        let mut plan = target(Method::Udp, "192.0.2.1", "", "keep-ts").check().unwrap();
        plan.copy = Some(5000);
        let view = StreamView {
            id: next_id(),
            title: "Film".into(),
            method: Method::Udp,
            state: StreamState::Failed,
            url: String::new(),
            address: None,
            since: 0,
            error: None,
        };
        let failed = view.id;
        let work = Arc::new(Work { item: Item::new(dir.join("gone.mp4").to_string_lossy()), plan, options: Vec::new() });
        let streams = Streams::default();
        streams.list().push(Stream { view, local: String::new(), stop: false, was_here: false, work });
        let wait_for = |done: &dyn Fn() -> bool| {
            let end = Instant::now() + Duration::from_secs(5);
            while !done() {
                assert!(Instant::now() < end, "took too long");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let player = |n: usize| mock.players.lock().unwrap().get(n).cloned();
        let play_here = |id| session.add_items(vec![Item { stream: Some(id), ..Item::new("udp://@127.0.0.1:5000") }], true).unwrap();
        // Tries again, and has it run.
        let again = |n: usize, id| {
            std::thread::scope(|scope| {
                let retried = scope.spawn(|| retry(&shared, &streams, id).unwrap());
                wait_for(&|| player(n).is_some_and(|p| p.state() == State::Playing));
                player(n).unwrap().time.store(1_000, Ordering::Release);
                retried.join().unwrap()
            })
        };

        // Its copy hasn't been closed yet, or has.
        play_here(failed);
        let first = again(0, failed).expect("to be played here");
        play_here(first);
        *player(0).unwrap().state.lock().unwrap() = State::Error;
        wait_for(&|| !is_here(&shared, first));
        let second = again(1, first).expect("to be played here again");
        // This time it isn't played here, so not the next either.
        *player(1).unwrap().state.lock().unwrap() = State::Error;
        wait_for(&|| streams.active() == 0);
        assert_eq!(again(2, second), None);
        // Over before any of it was sent: why opening it wouldn't play it either.
        *player(2).unwrap().state.lock().unwrap() = State::Error;
        wait_for(&|| streams.active() == 0);
        let third = streams.views()[0].id;
        std::thread::scope(|scope| {
            scope.spawn(|| retry(&shared, &streams, third).unwrap());
            wait_for(&|| player(3).is_some_and(|p| p.state() == State::Playing));
            player(3).unwrap().length.store(0, Ordering::Release);
            *player(3).unwrap().state.lock().unwrap() = State::Ended;
        });
        wait_for(&|| streams.active() == 0);
        assert!(streams.views()[0].error.as_deref().is_some_and(|why| why.contains("isn't there")));
        streams.end();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn describes_each_way_of_streaming() {
        let plan = |method, address, path| target(method, address, path, "keep-ts").check().unwrap();
        let http = plan(Method::Http, "", "my film");
        assert_eq!(written(&http), "std{access=http,mux=ts,dst=':1234/my%20film'}");
        assert_eq!(http.url("192.168.1.5"), "http://192.168.1.5:1234/my%20film");
        assert_eq!(http.local_url(), "http://127.0.0.1:1234/my%20film");
        let rtsp = plan(Method::Rtsp, "", "/live");
        assert_eq!(written(&rtsp), "rtp{sdp='rtsp://:1234/live',mux=ts}");
        assert_eq!(rtsp.url("192.168.1.5"), "rtsp://192.168.1.5:1234/live");
        let rtp = plan(Method::Rtp, "239.0.0.1", "");
        assert_eq!(written(&rtp), "rtp{dst='239.0.0.1',port=1234,mux=ts}");
        assert_eq!(rtp.url("192.168.1.5"), "rtp://@239.0.0.1:1234");
        let mut udp = plan(Method::Udp, "[fe80::1]", "");
        assert_eq!(written(&udp), "std{access=udp,mux=ts,dst='[fe80::1]:1234'}");
        assert_eq!(udp.url("192.168.1.5"), "udp://@:1234");
        udp.copy = Some(5000);
        assert_eq!(
            written(&udp),
            r"duplicate{dst='std{access=udp,mux=ts,dst=\'[fe80::1]:1234\'}',dst='std{access=udp,mux=ts,dst=\'127.0.0.1:5000\'}'}"
        );
        assert_eq!(udp.local_url(), "udp://@127.0.0.1:5000");
    }

    #[test]
    fn refuses_what_cannot_be_streamed() {
        let err = |t: Target| t.check().unwrap_err();
        assert!(err(target(Method::Http, "", "", "h264-mp4")).contains("MP4"));
        assert!(err(target(Method::Rtsp, "", "", "vp8-webm")).contains("WebM"));
        assert!(err(target(Method::Udp, " ", "", "keep-ts")).contains("address"));
        assert!(err(target(Method::Rtp, "a'}:std{access=file", "", "keep-ts")).contains("isn't an address"));
        assert!(err(Target { port: 0, ..target(Method::Http, "", "", "keep-ts") }).contains("port"));
        // Whatever the path holds stays a path.
        let odd = target(Method::Http, "", "'}:std{access=file,dst=x}", "keep-ts").check().unwrap();
        assert_eq!(written(&odd), "std{access=http,mux=ts,dst=':1234/%27%7D%3Astd%7Baccess%3Dfile%2Cdst%3Dx%7D'}");
    }
}
