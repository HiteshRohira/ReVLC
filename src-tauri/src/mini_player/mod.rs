//! The mini player: the player's own window, made small, kept on top and out
//! of the way in a corner of the screen, and put back exactly as it was. The
//! video view stays where it is, so nothing is restarted.
//!
//! Each platform's file reads and sets a window's frame, keeps its shape
//! while it's resized, and does what its system needs for a window that
//! floats over the others.

mod geometry;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;
#[cfg(not(any(target_os = "macos", windows)))]
#[path = "linux.rs"]
mod platform;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{LogicalSize, Manager, Window, WindowEvent};

use crate::{Player, Session, Shared, now_playing, roster, shared_of, store, web_art};
use geometry::{Corner, Rect, Screen};

/// The shape of the window for music, and while a video's own isn't known.
const PLAIN: f64 = 16.0 / 9.0;
/// How long the window must be still before it counts as put somewhere.
const STILL: Duration = Duration::from_millis(180);

/// What's kept for the next time, in `mini-player.json`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Saved {
    /// The side of the square with the window's area, in logical pixels.
    side: f64,
    corner: Corner,
}

impl Default for Saved {
    fn default() -> Self {
        // 400 × 225 for a widescreen video.
        Self { side: 300.0, corner: Corner::default() }
    }
}

/// A window that is a mini player now.
struct Mini {
    /// The full window's frame, and what it was besides.
    frame: Rect,
    maximized: bool,
    fullscreen: bool,
    aspect: f64,
    /// Where it was put when it opened, which isn't the user's choice, until
    /// they move it.
    placed: Option<Rect>,
    /// Counts moves and resizes, to tell when they've stopped.
    moves: u64,
    /// Set while a thread waits for that.
    waiting: bool,
}

static MINIS: Mutex<Option<HashMap<String, Mini>>> = Mutex::new(None);
/// Whether there are any, so other windows' events cost nothing.
static ANY: AtomicBool = AtomicBool::new(false);

struct Minis(MutexGuard<'static, Option<HashMap<String, Mini>>>);

impl std::ops::Deref for Minis {
    type Target = HashMap<String, Mini>;
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("made by minis()")
    }
}

impl std::ops::DerefMut for Minis {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.as_mut().expect("made by minis()")
    }
}

impl Drop for Minis {
    fn drop(&mut self) {
        ANY.store(!self.is_empty(), Ordering::Release);
    }
}

fn minis() -> Minis {
    let mut minis = MINIS.lock().unwrap_or_else(|e| e.into_inner());
    minis.get_or_insert_with(HashMap::new);
    Minis(minis)
}

/// Whether window `label` is a mini player now.
pub fn is_on(label: &str) -> bool {
    ANY.load(Ordering::Acquire) && minis().contains_key(label)
}

fn file(shared: &Shared) -> PathBuf {
    shared.data_dir.join("mini-player.json")
}

fn load(shared: &Shared) -> Saved {
    let saved: Saved = store::read_json(&file(shared)).ok().flatten().unwrap_or_default();
    if saved.side.is_finite() && saved.side > 0.0 { saved } else { Saved::default() }
}

/// Runs `work` on the main thread, where windows are handled, and waits for it.
fn on_main<T: Send + 'static>(window: &Window, work: impl FnOnce(&Window) -> T + Send + 'static) -> Result<T, String> {
    let (tx, rx) = mpsc::sync_channel(1);
    let handle = window.clone();
    window
        .run_on_main_thread(move || {
            let _ = tx.send(work(&handle));
        })
        .map_err(|e| e.to_string())?;
    rx.recv().map_err(|_| "the window has gone".into())
}

/// The screens as Tauri has them, in physical pixels.
#[cfg(not(target_os = "macos"))]
fn monitors(window: &Window) -> Vec<Screen> {
    let monitors = window.available_monitors().unwrap_or_default();
    // The main one first: it's where a window goes that's on none.
    let main = window.primary_monitor().ok().flatten();
    let screen = |m: &tauri::Monitor| {
        let area = m.work_area();
        Screen {
            area: Rect { x: area.position.x.into(), y: area.position.y.into(), w: area.size.width.into(), h: area.size.height.into() },
            unit: m.scale_factor(),
        }
    };
    let others = monitors.iter().filter(|m| main.as_ref().is_none_or(|main| main.position() != m.position()));
    main.iter().chain(others).map(screen).collect()
}

/// The shape to give the window, or `None` while the picture's isn't known
/// yet. `chosen` is the user's crop or aspect ratio, which is how the
/// picture is shown whatever its own shape.
fn aspect(session: &Session, chosen: Option<f64>) -> Option<f64> {
    if !session.engine.has_video() {
        return Some(PLAIN);
    }
    let turned = session.effects().transform.sideways();
    let own = || session.engine.video_aspect().map(|a| if turned { 1.0 / a } else { a });
    chosen.or_else(own).map(geometry::clamp_aspect)
}

/// Turns the calling window into a mini player.
#[tauri::command]
pub async fn mini_enter(window: Window, player: Player, aspect: Option<f64>) -> Result<(), String> {
    blocking(player, move |session| enter(&window, session, aspect)).await
}

/// Puts the calling window back as it was, or in fullscreen if that's asked for.
#[tauri::command]
pub async fn mini_exit(window: Window, player: Player, fullscreen: bool) -> Result<(), String> {
    blocking(player, move |session| exit(&window, session, fullscreen)).await
}

/// Gives the mini player the shape of what plays now, keeping its corner.
#[tauri::command]
pub async fn mini_fit(window: Window, player: Player, aspect: Option<f64>) -> Result<(), String> {
    blocking(player, move |session| fit(&window, session, aspect)).await
}

/// What the player and the mini player show for what has no picture.
#[tauri::command]
pub async fn mini_card(player: Player) -> Result<Option<now_playing::Card>, String> {
    let session = player.core()?.clone();
    if let Some(uri) = session.current_uri() {
        web_art::ready(session.shared.clone(), uri).await;
    }
    blocking(player, |session| Ok(now_playing::card(session))).await
}

async fn blocking<T: Send + 'static>(player: Player, work: impl FnOnce(&Arc<Session>) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let session = player.core()?.clone();
    tauri::async_runtime::spawn_blocking(move || work(&session)).await.map_err(|e| e.to_string())?
}

fn enter(window: &Window, session: &Arc<Session>, chosen: Option<f64>) -> Result<(), String> {
    let label = window.label().to_string();
    if minis().contains_key(&label) {
        return Ok(());
    }
    let fullscreen = window.is_fullscreen().unwrap_or(false);
    if fullscreen {
        window.set_fullscreen(false).map_err(|e| e.to_string())?;
        platform::wait_for_window(window);
    }
    let aspect = aspect(session, chosen).unwrap_or(PLAIN);
    let saved = load(session);
    let page = session.clone();
    on_main(window, move |window| {
        let maximized = platform::unmaximize(window);
        let frame = platform::frame(window).ok_or("the window has no frame")?;
        let screens = platform::screens(window);
        let screen = geometry::screen_of(&frame, &screens).ok_or("there is no screen")?;
        let labels: Vec<String> = minis().keys().cloned().collect();
        let others: Vec<Rect> = labels.iter().filter_map(|l| visible_frame(&window.get_window(l)?)).collect();
        let spot = geometry::in_corner(saved.corner, geometry::size(saved.side, aspect, &screen), &screen);
        let placed = geometry::beside(spot, saved.corner, &others, &screen);
        minis().insert(label, Mini { frame, maximized, fullscreen, aspect, placed: Some(placed), moves: 0, waiting: false });
        let _ = window.set_always_on_top(true);
        let (min_w, min_h) = geometry::min_size(aspect);
        let _ = window.set_min_size(Some(LogicalSize::new(min_w, min_h)));
        let _ = window.set_maximizable(false);
        platform::enter(window, aspect, move |over| page.emit("mini://hover", over));
        platform::set_frame(window, placed);
        focus_page(window);
        Ok(())
    })?
}

fn exit(window: &Window, session: &Arc<Session>, fullscreen: bool) -> Result<(), String> {
    if !minis().contains_key(window.label()) {
        return Ok(());
    }
    let on_top = session.settings().always_on_top;
    let busy = session.is_busy();
    on_main(window, move |window| {
        // Out of the list before it's put back, so its moves aren't taken for
        // the mini player's. Not sooner: what moves it until then still is the
        // mini player, whose place isn't the window's own.
        let Some(mini) = minis().remove(window.label()) else { return };
        // Fullscreen was for the video: with nothing playing, not for Home.
        let fullscreen = fullscreen || (mini.fullscreen && busy);
        if window.is_minimized().unwrap_or(false) {
            let _ = window.unminimize();
        }
        // Another program can maximise it, and Windows then keeps that frame.
        platform::unmaximize(window);
        platform::leave(window);
        let screens = platform::screens(window);
        let here = platform::frame(window).and_then(|f| geometry::screen_of(&f, &screens));
        let frame = here.map_or(mini.frame, |here| geometry::returned(&mini.frame, &screens, &here));
        platform::set_frame(window, frame);
        let _ = window.set_maximizable(true);
        // After the frame: a window under its minimum size is made larger at once.
        let config = window.config().app.windows.iter().find(|w| w.label == roster::MAIN).cloned();
        let min = config.and_then(|c| c.min_width.zip(c.min_height));
        let _ = window.set_min_size(min.map(|(w, h)| LogicalSize::new(w, h)));
        let _ = window.set_always_on_top(on_top);
        if mini.maximized {
            let _ = window.maximize();
        }
        // The mini player may have been used with another app in front.
        let _ = window.set_focus();
        focus_page(window);
        if fullscreen {
            let _ = window.set_fullscreen(true);
        }
    })
}

/// Puts the window back as it was if it's a mini player, for reading its
/// place. Not in fullscreen, where it has none of its own.
pub fn leave(window: &Window, session: &Arc<Session>) {
    if let Some(mini) = minis().get_mut(window.label()) {
        mini.fullscreen = false;
    }
    if let Err(e) = exit(window, session, false) {
        eprintln!("revlc: {e}");
    }
}

/// Gives the page the keyboard back: changing what a window can do takes it
/// away, and the shortcuts with it.
fn focus_page(window: &Window) {
    // On Windows this would take the focus from another app.
    if cfg!(target_os = "macos") || window.is_focused().unwrap_or(false) {
        for webview in window.webviews() {
            let _ = webview.set_focus();
        }
    }
}

fn fit(window: &Window, session: &Arc<Session>, chosen: Option<f64>) -> Result<(), String> {
    let Some(aspect) = aspect(session, chosen) else { return Ok(()) };
    {
        let mut minis = minis();
        let Some(mini) = minis.get_mut(window.label()) else { return Ok(()) };
        if (mini.aspect / aspect - 1.0).abs() < 0.005 {
            return Ok(());
        }
        mini.aspect = aspect;
    }
    on_main(window, move |window| {
        // It may have been put back meanwhile, and the whole window isn't to be reshaped.
        if !minis().contains_key(window.label()) {
            return;
        }
        // Minimised, it gets the shape once it's back (see `settle`).
        let Some(frame) = visible_frame(window) else { return };
        if let Some(screen) = geometry::screen_of(&frame, &platform::screens(window)) {
            let to = reshape(window, &frame, aspect, &screen);
            if let Some(mini) = minis().get_mut(window.label())
                && mini.placed.is_some_and(|p| p.is_near(&frame))
            {
                mini.placed = Some(to);
            }
        }
    })
}

/// The window's frame, unless it's minimised: Windows then has it far off
/// every screen, with no size.
fn visible_frame(window: &Window) -> Option<Rect> {
    if window.is_minimized().unwrap_or(false) {
        return None;
    }
    platform::frame(window).filter(|f| f.w > 0.0 && f.h > 0.0)
}

/// Gives the window another shape, and returns its new frame.
fn reshape(window: &Window, frame: &Rect, aspect: f64, screen: &Screen) -> Rect {
    let (min_w, min_h) = geometry::min_size(aspect);
    let to = reshaped(frame, aspect, screen);
    // The old shape's minimum could be in the way of the new one's size.
    let _ = window.set_min_size(None::<LogicalSize<f64>>);
    platform::set_aspect(window, aspect);
    platform::set_frame(window, to);
    let _ = window.set_min_size(Some(LogicalSize::new(min_w, min_h)));
    to
}

/// `frame` in another shape of the same area, in the corner it's in.
fn reshaped(frame: &Rect, aspect: f64, screen: &Screen) -> Rect {
    let side = (frame.w * frame.h).sqrt() / screen.unit;
    frame.resized(geometry::size(side, aspect, screen), geometry::corner_of(frame, screen))
}

/// Follows a mini player being moved or resized: once it's let go, it's
/// drawn into a corner that's close, and its place is remembered.
pub fn on_window_event(window: &Window, event: &WindowEvent) {
    if !ANY.load(Ordering::Acquire) {
        return;
    }
    match event {
        WindowEvent::Destroyed => {
            if minis().remove(window.label()).is_some() {
                platform::forget(window.label());
            }
        }
        WindowEvent::Moved(_) | WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
            let mut minis = minis();
            let Some(mini) = minis.get_mut(window.label()) else { return };
            mini.moves += 1;
            if !std::mem::replace(&mut mini.waiting, true) {
                let window = window.clone();
                thread::spawn(move || settle(&window));
            }
        }
        _ => {}
    }
}

fn settle(window: &Window) {
    let mut seen = u64::MAX;
    loop {
        thread::sleep(STILL);
        let held = platform::held(window);
        let mut minis = minis();
        let Some(mini) = minis.get_mut(window.label()) else { return };
        if !held && mini.moves == seen {
            mini.waiting = false;
            break;
        }
        seen = mini.moves;
    }
    let placed = on_main(window, |window| {
        let (aspect, placed) = minis().get(window.label()).map(|m| (m.aspect, m.placed))?;
        // Put back, it moves, and that is followed in its turn.
        if platform::unsnap(window) {
            return None;
        }
        let screens = platform::screens(window);
        let mut frame = visible_frame(window)?;
        let screen = geometry::screen_of(&frame, &screens)?;
        let untouched = placed.is_some_and(|p| p.is_near(&frame));
        // Where the system doesn't keep the shape while it's resized, or it
        // was minimised when the picture's shape changed.
        if (frame.w / frame.h / aspect - 1.0).abs() > 0.03 {
            frame = reshape(window, &frame, aspect, &screen);
        }
        // Where it opened isn't the user's choice, even if it's near a corner.
        if untouched {
            minis().get_mut(window.label())?.placed = Some(frame);
            return None;
        }
        minis().get_mut(window.label())?.placed = None;
        if let Some(spot) = platform::PULLS.then(|| geometry::settled(&frame, &screens)).flatten()
            && ((spot.x - frame.x).abs() >= 1.0 || (spot.y - frame.y).abs() >= 1.0)
        {
            frame = spot;
            platform::glide(window, spot);
        }
        // Nor is a size another program gave it.
        geometry::chosen(&frame, &screen).then(|| Saved { side: (frame.w * frame.h).sqrt() / screen.unit, corner: geometry::corner_of(&frame, &screen) })
    });
    if let Ok(Some(saved)) = placed
        && let Some(shared) = shared_of(window.app_handle())
        && load(&shared) != saved
        && let Err(e) = store::write_json(&file(&shared), &saved, false)
    {
        eprintln!("revlc: {e}");
    }
}
