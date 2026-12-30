//! Self-updates. Checks revlc.vercel.app/latest.json (set in tauri.conf.json)
//! shortly after launch and then every few hours. With automatic updates on,
//! a new version is downloaded and installed in the background; either way
//! the button in the sidebar says so, and the user decides when to restart.
//!
//! On Windows, installing means running the installer, which closes the
//! app; so there the update is only downloaded in the background and
//! installed when the user restarts.
//!
//! Runs here rather than in the web view, whose timers macOS throttles
//! while the window is hidden.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Error, Update, UpdaterExt};

const FIRST_CHECK: Duration = Duration::from_secs(10);
const CHECK_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// How long the server may take to connect, and then to send anything (more).
const CONNECT: Duration = Duration::from_secs(20);
const SILENCE: Duration = Duration::from_secs(30);
/// How often a download whose connection fails or stalls is begun.
const TRIES: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Idle,
    Checking,
    Available,
    Downloading,
    Ready,
    Error,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateState {
    status: Status,
    version: String,
    /// Whether any of the download has come in: until then it's connecting.
    receiving: bool,
    /// Download progress, 0–1, when the size is known.
    progress: Option<f64>,
    /// Whether the user started the download (background ones stay quiet).
    by_user: bool,
}

pub struct Updater {
    state: Mutex<UpdateState>,
    update: Mutex<Option<Update>>,
    /// The user asked for a check that hasn't been answered yet.
    asked: AtomicBool,
    /// The downloaded installer, waiting for a restart (Windows).
    #[cfg(windows)]
    installer: Mutex<Option<Vec<u8>>>,
}

impl Default for Updater {
    fn default() -> Self {
        Self {
            state: Mutex::new(UpdateState { status: Status::Idle, version: String::new(), receiving: false, progress: None, by_user: false }),
            update: Mutex::default(),
            asked: AtomicBool::new(false),
            #[cfg(windows)]
            installer: Mutex::default(),
        }
    }
}

impl Updater {
    fn set(&self, app: &AppHandle, change: impl FnOnce(&mut UpdateState)) {
        let state = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            change(&mut state);
            state.clone()
        };
        let _ = app.emit("update://state", state);
    }

    /// Makes `change` if `allowed` says so, in one step, so two callers
    /// can't both start the same work. Otherwise returns the state as it is.
    fn claim(&self, app: &AppHandle, allowed: impl FnOnce(&UpdateState) -> bool, change: impl FnOnce(&mut UpdateState)) -> Result<(), UpdateState> {
        let state = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if !allowed(&state) {
                return Err(state.clone());
            }
            change(&mut state);
            state.clone()
        };
        let _ = app.emit("update://state", state);
        Ok(())
    }
}

fn auto_update(app: &AppHandle) -> bool {
    crate::shared_of(app).is_none_or(|shared| shared.settings().auto_update)
}

/// Starts the periodic background check.
pub fn start(app: &AppHandle) {
    app.manage(Updater::default());
    // Development builds aren't installed apps.
    if cfg!(debug_assertions) || cfg!(target_os = "linux") {
        return;
    }
    let app = app.clone();
    let _ = std::thread::Builder::new().name("updater".into()).spawn(move || {
        std::thread::sleep(FIRST_CHECK);
        loop {
            tauri::async_runtime::block_on(check(&app, false));
            std::thread::sleep(CHECK_EVERY);
        }
    });
}

/// `manual` is a check the user asked for: whatever comes of it is answered.
pub async fn check(app: &AppHandle, manual: bool) {
    // Experimental .deb builds are updated through packages. The published
    // updater manifest has no Linux entry and must never replace this build.
    if cfg!(target_os = "linux") {
        if manual {
            notice(app, "info", "Linux builds are updated by installing a newer .deb package.".into());
        }
        return;
    }
    let updater = app.state::<Updater>();
    if manual {
        updater.asked.store(true, Ordering::Release);
    }
    // Not while checking (which then answers this one too), or downloading,
    // or installed and waiting for a restart.
    let busy = |s: &UpdateState| matches!(s.status, Status::Checking | Status::Downloading | Status::Ready);
    if let Err(state) = updater.claim(app, |s| !busy(s), |s| s.status = Status::Checking) {
        if state.status != Status::Checking && updater.asked.swap(false, Ordering::AcqRel) {
            let progress = state.progress.map(|p| format!(" ({}%)", (p * 100.0).floor())).unwrap_or_default();
            answer(app, false, match state.status {
                Status::Ready => format!("ReVLC {} is ready. Restart to update", state.version),
                _ if !state.receiving => format!("Connecting to download ReVLC {}", state.version),
                _ => format!("Downloading ReVLC {}{progress}", state.version),
            });
        }
        return;
    }
    // For the check and the download alike: neither has a limit of its own.
    let updates = app.updater_builder().configure_client(|c| c.connect_timeout(CONNECT).read_timeout(SILENCE)).build();
    let result = match updates {
        Ok(u) => u.check().await.map_err(|e| e.to_string()),
        Err(e) => Err(e.to_string()),
    };
    let asked = || updater.asked.swap(false, Ordering::AcqRel);
    match result {
        Ok(Some(update)) => {
            let version = update.version.clone();
            *updater.update.lock().unwrap_or_else(|e| e.into_inner()) = Some(update);
            updater.set(app, |s| {
                s.status = Status::Available;
                s.version = version.clone();
            });
            let (asked, auto) = (asked(), auto_update(app));
            // Before the answer, which offers to download it otherwise.
            let begun = if auto { begin_install(app, asked) } else { None };
            if asked {
                answer(app, false, if auto { format!("Downloading ReVLC {version}") } else { format!("ReVLC {version} is available") });
            }
            if let Some(update) = begun {
                finish_install(app, update, asked).await;
            }
        }
        Ok(None) => {
            updater.set(app, |s| s.status = Status::Idle);
            if asked() {
                answer(app, false, "ReVLC is up to date".into());
            }
        }
        Err(e) => {
            eprintln!("revlc: update check failed: {e}");
            updater.set(app, |s| s.status = Status::Error);
            if asked() {
                answer(app, true, format!("Could not check for updates: {e}"));
            }
        }
    }
}

/// Downloads and installs the pending update; it takes effect on restart.
/// On Windows it's only downloaded; [`update_restart`] installs it.
pub async fn install(app: &AppHandle, by_user: bool) {
    if let Some(update) = begin_install(app, by_user) {
        finish_install(app, update, by_user).await;
    }
}

/// The pending update, now said to be downloading. `None` if it already was.
fn begin_install(app: &AppHandle, by_user: bool) -> Option<Update> {
    let updater = app.state::<Updater>();
    let update = updater.update.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
    let started = updater.claim(
        app,
        |s| s.status != Status::Downloading,
        |s| {
            s.status = Status::Downloading;
            s.receiving = false;
            s.progress = None;
            s.by_user = by_user;
        },
    );
    started.is_ok().then_some(update)
}

async fn finish_install(app: &AppHandle, update: Update, by_user: bool) {
    let updater = app.state::<Updater>();
    let mut tries = 1;
    let result = loop {
        match fetch(app, &updater, &update).await {
            Err(Error::Reqwest(e)) if tries < TRIES => {
                eprintln!("revlc: update download failed, trying again: {e}");
                tries += 1;
                updater.set(app, |s| {
                    s.receiving = false;
                    s.progress = None;
                });
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            result => break result,
        }
    };
    match result {
        Ok(()) => updater.set(app, |s| s.status = Status::Ready),
        Err(e) => {
            eprintln!("revlc: update install failed: {e}");
            updater.set(app, |s| s.status = Status::Available);
            if by_user {
                let text = match e {
                    Error::Reqwest(_) => "Could not download the update. Check your internet connection and try again.".into(),
                    e => format!("Could not install the update: {e}"),
                };
                answer(app, true, text);
            }
        }
    }
}

/// Downloads `update` once, and installs it except on Windows.
async fn fetch(app: &AppHandle, updater: &Updater, update: &Update) -> Result<(), Error> {
    let mut received = 0u64;
    let mut last_emit = Instant::now();
    let on_chunk = |chunk: usize, total: Option<u64>| {
        let first = received == 0;
        received += chunk as u64;
        if first || last_emit.elapsed() >= Duration::from_millis(200) {
            last_emit = Instant::now();
            updater.set(app, |s| {
                s.receiving = true;
                s.progress = total.filter(|&t| t > 0).map(|t| received as f64 / t as f64);
            });
        }
    };
    #[cfg(windows)]
    let result = update
        .download(on_chunk, || {})
        .await
        .map(|bytes| *updater.installer.lock().unwrap_or_else(|e| e.into_inner()) = Some(bytes));
    #[cfg(not(windows))]
    let result = update.download_and_install(on_chunk, || {}).await;
    result
}

/// How a check or an update the user asked for turned out.
#[derive(Clone, Serialize)]
struct Answer {
    error: bool,
    text: String,
}

/// Answers the user in the window they're using: beside its update button, or
/// with a notice while that isn't on show.
fn answer(app: &AppHandle, error: bool, text: String) {
    if let Some(label) = crate::target_label(app) {
        let _ = app.emit_to(label.as_str(), "update://answer", Answer { error, text });
    }
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn notice(app: &AppHandle, kind: &'static str, text: String) {
    crate::notify(app, crate::Notice { kind, text, title: None });
}

#[tauri::command]
pub fn update_state(updater: tauri::State<Updater>) -> UpdateState {
    updater.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[tauri::command]
pub async fn update_check(app: AppHandle) {
    check(&app, true).await;
}

#[tauri::command]
pub async fn update_install(app: AppHandle) {
    install(&app, true).await;
}

/// Restarts into the installed update, saving the resume point first.
#[tauri::command]
pub async fn update_restart(app: AppHandle) {
    if !crate::quit::may_restart(&app).await {
        return;
    }
    // Off the main thread, like the player's own Stop: stopping can wait
    // for the event thread, which can be waiting for the main thread.
    let player = app.clone();
    let _ = tauri::async_runtime::spawn_blocking(move || {
        // The Windows installer ends the app without the usual exit, so
        // everything that does on the way out happens here.
        crate::quit::end(&player);
        if let Some(shared) = crate::shared_of(&player) {
            for session in shared.sessions() {
                session.stop();
            }
            let _ = shared.write_history(true);
            shared.freeze_volume();
        }
    })
    .await;
    // Runs the installer, which closes the app and opens the new version.
    #[cfg(windows)]
    {
        let updater = app.state::<Updater>();
        let installer = updater.installer.lock().unwrap_or_else(|e| e.into_inner()).take();
        let update = updater.update.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let (Some(update), Some(installer)) = (update, installer)
            && let Err(e) = update.install(installer)
        {
            eprintln!("revlc: update install failed: {e}");
            // Still running: volume changes are saved again.
            if let Some(shared) = crate::shared_of(&app) {
                shared.volume_frozen.store(false, std::sync::atomic::Ordering::Release);
            }
            updater.set(&app, |s| s.status = Status::Available);
            answer(&app, true, format!("Could not install the update: {e}"));
            return;
        }
    }
    app.request_restart();
}
