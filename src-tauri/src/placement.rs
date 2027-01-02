//! Where player windows are and how big: remembered from one run to the
//! next, and used to place new windows next to the one in use.
//!
//! Sizes are in logical pixels. Positions are in the units the system lays
//! its screens out in: physical pixels on Windows, where logical ones can mean
//! a place on each of two screens with different scaling, and logical ones
//! elsewhere.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// How far a new window is from the one in use, right and down, in logical pixels.
const STEP: f64 = 28.0;
/// How much of a window's top edge has to be on a screen to count as
/// reachable: enough to grab and drag it. In logical pixels.
const GRAB: (f64, f64) = (100.0, 30.0);

/// How many screen units a logical pixel is, at this scaling.
fn unit(scale: f64) -> f64 {
    if cfg!(windows) { scale } else { 1.0 }
}

/// A window's position (of its outer top left corner) and inner size.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// A screen's usable area, without the menu bar, Dock or taskbar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// How many of these units a logical pixel is.
    pub unit: f64,
}

impl Area {
    pub fn of(monitor: &tauri::Monitor) -> Self {
        let (area, unit) = (monitor.work_area(), unit(monitor.scale_factor()));
        let scale = monitor.scale_factor() / unit;
        Self {
            x: area.position.x as f64 / scale,
            y: area.position.y as f64 / scale,
            width: area.size.width as f64 / scale,
            height: area.size.height as f64 / scale,
            unit,
        }
    }

    /// Whether the top edge of a window at `p` can be grabbed on this screen.
    fn reaches(&self, p: &Placement) -> bool {
        let across = (p.x + p.width * self.unit).min(self.x + self.width) - p.x.max(self.x);
        // A hair above the area is rounding, not out of reach.
        across >= GRAB.0 * self.unit && p.y >= self.y - 1.0 && p.y + GRAB.1 * self.unit <= self.y + self.height
    }
}

/// Each open player window's last normal placement (not its mini player,
/// fullscreen, maximized or minimized one), least recently used first.
#[derive(Default)]
pub struct Tracker {
    windows: Vec<(String, Placement)>,
    /// Windows that are closing but still there while their player stops.
    closing: Vec<String>,
}

impl Tracker {
    pub const fn new() -> Self {
        Self { windows: Vec::new(), closing: Vec::new() }
    }

    pub fn note(&mut self, label: &str, placement: Placement) {
        if self.closing.iter().any(|l| l == label) {
            return;
        }
        match self.windows.iter_mut().find(|(l, _)| l == label) {
            Some((_, p)) => *p = placement,
            None => self.windows.push((label.to_string(), placement)),
        }
    }

    /// Window `label` got the focus: it's the one in use.
    pub fn focus(&mut self, label: &str) {
        if let Some(i) = self.windows.iter().position(|(l, _)| l == label) {
            let window = self.windows.remove(i);
            self.windows.push(window);
        }
    }

    /// Forgets one of several windows as it starts to close, which can take a
    /// while. What it does until it's gone isn't noted.
    pub fn leave(&mut self, label: &str) {
        self.windows.retain(|(l, _)| l != label);
        self.closing.push(label.to_string());
    }

    /// Forgets a closed window, unless it was the last one: closing that
    /// quits the app, which then saves where it was.
    pub fn close(&mut self, label: &str) {
        if self.windows.len() > 1 {
            self.windows.retain(|(l, _)| l != label);
        }
        self.closing.retain(|l| l != label);
    }

    /// The player window used last.
    pub fn last(&self) -> Option<(&str, Placement)> {
        self.windows.last().map(|(l, p)| (l.as_str(), *p))
    }
}

/// The open player windows. Not in `Shared`: the first window can exist
/// before it, and without it when libVLC fails to load.
pub static TRACKER: Mutex<Tracker> = Mutex::new(Tracker::new());

pub fn tracker() -> std::sync::MutexGuard<'static, Tracker> {
    TRACKER.lock().unwrap_or_else(|e| e.into_inner())
}

/// Notes where `window` is now, unless it's in a state to leave behind when
/// it's reopened: a mini player, fullscreen, minimized, or (off macOS, where
/// zooming is just another size) maximized.
pub fn note(window: &tauri::Window) {
    if crate::mini_player::is_on(window.label()) {
        return;
    }
    let on = |state: tauri::Result<bool>| state.unwrap_or(true);
    if on(window.is_fullscreen()) || on(window.is_minimized()) || (!cfg!(target_os = "macos") && (on(window.is_maximized()) || zoomed(window))) {
        return;
    }
    let (Ok(scale), Ok(at), Ok(size)) = (window.scale_factor(), window.outer_position(), window.inner_size()) else { return };
    let (at, size) = (at.to_logical::<f64>(scale / unit(scale)), size.to_logical::<f64>(scale));
    if size.width > 0.0 && size.height > 0.0 {
        tracker().note(window.label(), Placement { x: at.x, y: at.y, width: size.width, height: size.height });
    }
}

/// Settles a window that was just made in its spot and notes it there. Its own
/// events can come before Tauri knows the window, or only once it's maximized.
pub fn opened(window: &tauri::Window, spot: Option<&Spot>) {
    if let Some(spot) = spot {
        spot.settle(window);
        // On Linux the window itself only knows once the system has placed it.
        if let Some((x, y)) = spot.at {
            tracker().note(window.label(), Placement { x, y, width: spot.size.0, height: spot.size.1 });
        }
    }
    if !cfg!(target_os = "linux") || spot.is_none_or(|s| s.at.is_none()) {
        note(window);
    }
}

/// Whether Windows has the window maximized. When it's being maximized it
/// moves first, and `is_maximized` only knows once it's resized too.
#[cfg(windows)]
fn zoomed(window: &tauri::Window) -> bool {
    // SAFETY: only reads the state of a window of this process.
    window.hwnd().is_ok_and(|hwnd| unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsZoomed(hwnd.0) } != 0)
}

#[cfg(not(windows))]
fn zoomed(_: &tauri::Window) -> bool {
    false
}

fn file(data_dir: &Path) -> PathBuf {
    data_dir.join("window.json")
}

/// The placement the last run saved. One that's missing or makes no sense is
/// no placement: the window opens as it does the first time.
pub fn load(data_dir: &Path) -> Option<Placement> {
    let p: Placement = serde_json::from_slice(&std::fs::read(file(data_dir)).ok()?).ok()?;
    (p.width > 0.0 && p.height > 0.0).then_some(p)
}

/// Saves the placement of the window used last, for the next run.
pub fn save(data_dir: &Path) {
    let Some((_, placement)) = tracker().last() else { return };
    if load(data_dir) != Some(placement)
        && let Err(e) = crate::store::write_json(&file(data_dir), &placement, false)
    {
        eprintln!("revlc: {e}");
    }
}

/// Where a window is to open: a position in screen units, or `None` for
/// centred, and a size in logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub at: Option<(f64, f64)>,
    pub size: (f64, f64),
    /// The unit of the screen it's on.
    unit: f64,
}

impl Spot {
    /// Has a window made from `config` open here.
    pub fn set(&self, config: &mut tauri::utils::config::WindowConfig) {
        (config.width, config.height) = self.size;
        (config.x, config.y) = (self.at.map(|p| p.0 / self.unit), self.at.map(|p| p.1 / self.unit));
        config.center = self.at.is_none();
    }

    /// Puts the window made here right. It's made with a logical position,
    /// which on Windows can mean a place on each of two screens with
    /// different scaling, and the wrong one may have been taken, for its
    /// position or only for its size.
    pub fn settle(&self, window: &tauri::Window) {
        let Some((x, y)) = self.at.filter(|_| cfg!(windows)) else { return };
        let to = tauri::PhysicalPosition::new(x.round() as i32, y.round() as i32);
        let (Ok(at), Ok(size), Ok(scale)) = (window.outer_position(), window.inner_size(), window.scale_factor()) else { return };
        let size = size.to_logical::<f64>(scale);
        if at != to || (size.width - self.size.0).abs() > 1.0 || (size.height - self.size.1).abs() > 1.0 {
            let _ = window.set_position(to);
            let _ = window.set_size(tauri::LogicalSize::new(self.size.0, self.size.1));
            // Going to a screen with another scaling can move it as well.
            let _ = window.set_position(to);
        }
    }
}

/// The screen a window at `p` is on: of those its top edge can be grabbed on,
/// the one with the most of it.
pub fn screen_of(p: &Placement, screens: &[Area]) -> Option<Area> {
    // In logical pixels, so a denser screen doesn't count for more.
    let overlap = |a: &Area| {
        let w = (p.x + p.width * a.unit).min(a.x + a.width) - p.x.max(a.x);
        let h = (p.y + p.height * a.unit).min(a.y + a.height) - p.y.max(a.y);
        w.max(0.0) * h.max(0.0) / (a.unit * a.unit)
    };
    screens.iter().filter(|a| a.reaches(p)).max_by(|a, b| overlap(a).total_cmp(&overlap(b))).copied()
}

/// Fits a saved placement to the screens there are now (the main one first).
/// It's centred when the saved position is on a screen that's gone. The size
/// is at least `min`, and no larger than the screen otherwise. A window made
/// smaller for its screen is moved to be all on it: where it was only made
/// sense at its old size, and could now be off the screen.
pub fn fit(saved: Placement, screens: &[Area], min: (f64, f64)) -> Spot {
    let on = screen_of(&saved, screens);
    let Some(screen) = on.or(screens.first().copied()) else {
        return Spot { at: None, size: (saved.width.max(min.0), saved.height.max(min.1)), unit: 1.0 };
    };
    // One axis: where it starts and how long it is, on a screen's.
    let axis = |at: f64, length: f64, from: f64, room: f64, min: f64| {
        let fitted = length.min(room / screen.unit).max(min);
        let at = if fitted < length { at.min(from + room - fitted * screen.unit).max(from) } else { at };
        (at, fitted)
    };
    let (x, w) = axis(saved.x, saved.width, screen.x, screen.width, min.0);
    let (y, h) = axis(saved.y, saved.height, screen.y, screen.height, min.1);
    Spot { at: on.map(|_| (x, y)), size: (w, h), unit: screen.unit }
}

/// Where a new window goes: the size of the one in use, `front`, a step down
/// and to the right of it so it doesn't hide it exactly. With no room there
/// it starts again at the screen's top left, and a window too large for
/// either is made smaller to fit, down to `min`. `frame` is what the window's
/// border adds to its inner size, in logical pixels (a few on Windows).
pub fn cascade(front: Placement, screen: Area, frame: (f64, f64), min: (f64, f64)) -> Option<Spot> {
    let step = STEP * screen.unit;
    let next = (front.x + step, front.y + step);
    let corner = (screen.x + step, screen.y + step);
    // In logical pixels, like the sizes.
    let room = |(x, y): (f64, f64)| ((screen.x + screen.width - x) / screen.unit - frame.0, (screen.y + screen.height - y) / screen.unit - frame.1);
    let on_screen = |(x, y): (f64, f64)| x >= screen.x && y >= screen.y;
    let fits = |at| on_screen(at) && front.width <= room(at).0 && front.height <= room(at).1;
    let hides_front = (corner.0 - front.x).abs() < step / 2.0 && (corner.1 - front.y).abs() < step / 2.0;
    let place = |at: (f64, f64)| {
        let (w, h) = (front.width.min(room(at).0), front.height.min(room(at).1));
        (on_screen(at) && w >= min.0 && h >= min.1).then_some(Spot { at: Some(at), size: (w, h), unit: screen.unit })
    };
    if !fits(next) && fits(corner) && !hides_front {
        return place(corner);
    }
    place(next).or_else(|| place(corner))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: (f64, f64) = (720.0, 450.0);
    const SCREEN: Area = Area { x: 0.0, y: 25.0, width: 1920.0, height: 1175.0, unit: 1.0 };

    fn at(x: f64, y: f64, width: f64, height: f64) -> Placement {
        Placement { x, y, width, height }
    }

    fn spot(x: f64, y: f64, width: f64, height: f64) -> Option<Spot> {
        Some(Spot { at: Some((x, y)), size: (width, height), unit: 1.0 })
    }

    #[test]
    fn new_windows_match_the_front_one_a_step_away() {
        let none = (0.0, 0.0);
        assert_eq!(cascade(at(100.0, 100.0, 800.0, 500.0), SCREEN, none, MIN), spot(128.0, 128.0, 800.0, 500.0));
        // No room below or to the right: again from the top left.
        assert_eq!(cascade(at(300.0, 690.0, 800.0, 500.0), SCREEN, none, MIN), spot(28.0, 53.0, 800.0, 500.0));
        assert_eq!(cascade(at(1110.0, 100.0, 800.0, 500.0), SCREEN, none, MIN), spot(28.0, 53.0, 800.0, 500.0));
        // Partly off the left edge.
        assert_eq!(cascade(at(-200.0, 100.0, 800.0, 500.0), SCREEN, none, MIN), spot(28.0, 53.0, 800.0, 500.0));
    }

    #[test]
    fn new_windows_shrink_to_fit_small_screens() {
        // A 1280×800 screen left of the main one, filled by the front window.
        let small = Area { x: -1280.0, y: 30.0, width: 1280.0, height: 770.0, unit: 1.0 };
        let (none, full) = ((0.0, 0.0), at(-1280.0, 30.0, 1280.0, 800.0));
        let second = at(-1252.0, 58.0, 1252.0, 742.0);
        assert_eq!(cascade(full, small, none, MIN), spot(-1252.0, 58.0, 1252.0, 742.0));
        // The top left is where the front one is, so not there again.
        assert_eq!(cascade(second, small, none, MIN), spot(-1224.0, 86.0, 1224.0, 714.0));
        // A window frame (Windows' border) has to fit on screen as well.
        assert_eq!(cascade(full, small, (8.0, 8.0), MIN), spot(-1252.0, 58.0, 1244.0, 734.0));
        // Low on the screen and too large for anywhere: top left, smaller.
        assert_eq!(cascade(at(-1280.0, 400.0, 1280.0, 800.0), small, none, MIN), spot(-1252.0, 58.0, 1252.0, 742.0));
        // A screen with no room for the minimum size.
        assert_eq!(cascade(full, Area { width: 600.0, ..small }, none, MIN), None);
    }

    #[test]
    fn a_saved_placement_is_kept_while_its_screen_is_there() {
        let second = Area { x: 1920.0, y: 0.0, width: 1280.0, height: 800.0, unit: 1.0 };
        let fit = |saved, screens: &[Area]| {
            let spot = fit(saved, screens, MIN);
            (spot.at, spot.size)
        };
        let saved = at(2000.0, 50.0, 900.0, 600.0);
        assert_eq!(fit(saved, &[SCREEN, second]), (Some((2000.0, 50.0)), (900.0, 600.0)));
        // Unplugged: centred, at the same size.
        assert_eq!(fit(saved, &[SCREEN]), (None, (900.0, 600.0)));
        // Larger than the screen that's left.
        assert_eq!(fit(at(-3000.0, 0.0, 2500.0, 1400.0), &[SCREEN]), (None, (1920.0, 1175.0)));
        // Partly off screen on purpose, with enough left to grab.
        assert_eq!(fit(at(1700.0, 900.0, 900.0, 600.0), &[SCREEN]).0, Some((1700.0, 900.0)));
        // Only a sliver, or the top edge out of reach.
        assert_eq!(fit(at(1900.0, 100.0, 900.0, 600.0), &[SCREEN]).0, None);
        assert_eq!(fit(at(100.0, -300.0, 900.0, 600.0), &[SCREEN]).0, None);
        // On the screen that's left, but too large for it: moved to be all on it.
        let laptop = Area { x: 0.0, y: 33.0, width: 1512.0, height: 949.0, unit: 1.0 };
        assert_eq!(fit(at(700.0, 300.0, 1700.0, 1000.0), &[laptop]), (Some((0.0, 33.0)), (1512.0, 949.0)));
        // Mostly on a screen to the left that's gone. At its old place it would be off this one.
        assert_eq!(fit(at(-1850.0, 50.0, 2000.0, 800.0), &[laptop]), (Some((0.0, 50.0)), (1512.0, 800.0)));
        // Only too tall: it stays where it was across.
        assert_eq!(fit(at(900.0, 300.0, 900.0, 1000.0), &[laptop]), (Some((900.0, 33.0)), (900.0, 949.0)));
        // Smaller than the app allows, and no screens known.
        assert_eq!(fit(at(0.0, 0.0, 10.0, 10.0), &[]), (None, MIN));
    }

    #[test]
    fn a_position_means_one_screen_whatever_their_scaling() {
        // Windows: physical pixels, a 100% screen with a 150% one beside it.
        let plain = Area { x: 0.0, y: 0.0, width: 1920.0, height: 1040.0, unit: 1.0 };
        let dense = Area { x: 1920.0, y: 0.0, width: 2880.0, height: 1560.0, unit: 1.5 };
        // At 1400 in the second one's logical pixels, which is also a place on the first.
        let saved = at(2100.0, 300.0, 900.0, 600.0);
        assert_eq!(fit(saved, &[plain, dense], MIN), Spot { at: Some((2100.0, 300.0)), size: (900.0, 600.0), unit: 1.5 });
        // Sizes are logical, so they're held against what the screen has room for.
        assert_eq!(fit(at(2100.0, 300.0, 2500.0, 600.0), &[plain, dense], MIN).size, (1920.0, 600.0));
        // Most of this one is on the first, though it'd cover more pixels of the second.
        let straddling = at(1300.0, 100.0, 800.0, 600.0);
        assert_eq!(screen_of(&straddling, &[plain, Area { unit: 2.0, ..dense }]), Some(plain));
        // Made smaller, it's moved by as many pixels as its scaling makes of its size.
        let large = fit(at(2100.0, 300.0, 1800.0, 1200.0), &[plain, dense], MIN);
        assert_eq!((large.at, large.size), (Some((2100.0, 0.0)), (1800.0, 1040.0)));
        // The step is as long on both.
        assert_eq!(cascade(saved, dense, (0.0, 0.0), MIN), Some(Spot { at: Some((2142.0, 342.0)), size: (900.0, 600.0), unit: 1.5 }));
    }

    #[test]
    fn the_window_used_last_is_the_one_kept() {
        let (a, b, c) = (at(1.0, 1.0, 800.0, 500.0), at(2.0, 2.0, 800.0, 500.0), at(3.0, 3.0, 800.0, 500.0));
        let mut t = Tracker::new();
        assert_eq!(t.last(), None);
        for (label, p) in [("main", a), ("player-2", b), ("player-3", c)] {
            t.note(label, p);
        }
        t.focus("main");
        assert_eq!(t.last(), Some(("main", a)));
        // Moving a window that isn't in use doesn't make it the one in use.
        t.note("player-2", at(9.0, 9.0, 800.0, 500.0));
        assert_eq!(t.last(), Some(("main", a)));
        t.close("main");
        assert_eq!(t.last(), Some(("player-3", c)));
        t.close("player-3");
        // The last one is kept after it closes, for the quit to save.
        t.close("player-2");
        assert_eq!(t.last(), Some(("player-2", at(9.0, 9.0, 800.0, 500.0))));
    }

    #[test]
    fn a_window_still_closing_is_not_the_one_kept() {
        let (a, b) = (at(1.0, 1.0, 800.0, 500.0), at(2.0, 2.0, 800.0, 500.0));
        let mut t = Tracker::new();
        t.note("main", a);
        t.note("player-2", b);
        // "main" is closed, and its player takes a while to stop.
        t.focus("main");
        t.leave("main");
        assert_eq!(t.last(), Some(("player-2", b)));
        t.note("main", a);
        t.focus("main");
        assert_eq!(t.last(), Some(("player-2", b)));
        // The last one goes first, then the one that was still closing.
        t.close("player-2");
        t.close("main");
        assert_eq!(t.last(), Some(("player-2", b)));
    }

    #[test]
    fn a_damaged_file_is_no_placement() {
        let dir = std::env::temp_dir().join(format!("revlc-placement-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(load(&dir), None);
        for bad in ["{\"x\": 1", "{}", "{\"x\":0,\"y\":0,\"width\":0,\"height\":500}"] {
            std::fs::write(file(&dir), bad).unwrap();
            assert_eq!(load(&dir), None, "{bad}");
        }
        crate::store::write_json(&file(&dir), &at(-5.5, 2.0, 800.0, 500.0), false).unwrap();
        assert_eq!(load(&dir), Some(at(-5.5, 2.0, 800.0, 500.0)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
