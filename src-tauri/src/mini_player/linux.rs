//! Linux: whatever Tauri does by itself. The window manager keeps the window
//! on top and may place it as it likes; the shape is put right after a resize.

use tauri::{PhysicalPosition, PhysicalSize, Window};

use super::geometry::{Rect, Screen};

/// Not while the window manager may still be moving it: there's no telling.
pub const PULLS: bool = false;

/// For Windows, which can snap a mini player to half the screen.
pub fn unsnap(_: &Window) -> bool {
    false
}

pub fn wait_for_window(_: &Window) {
    std::thread::sleep(std::time::Duration::from_millis(400));
}

pub fn unmaximize(window: &Window) -> bool {
    let maximized = window.is_maximized().unwrap_or(false);
    if maximized {
        let _ = window.unmaximize();
    }
    maximized
}

pub fn frame(window: &Window) -> Option<Rect> {
    let (at, size) = (window.outer_position().ok()?, window.inner_size().ok()?);
    Some(Rect { x: at.x.into(), y: at.y.into(), w: size.width.into(), h: size.height.into() })
}

pub fn set_frame(window: &Window, to: Rect) {
    let _ = window.set_size(PhysicalSize::new(to.w.round() as u32, to.h.round() as u32));
    let _ = window.set_position(PhysicalPosition::new(to.x.round() as i32, to.y.round() as i32));
}

pub fn glide(window: &Window, to: Rect) {
    set_frame(window, to);
}

pub fn screens(window: &Window) -> Vec<Screen> {
    super::monitors(window)
}

pub fn held(_: &Window) -> bool {
    false
}

pub fn enter(window: &Window, _: f64, _: impl Fn(bool) + 'static) {
    let _ = window.set_visible_on_all_workspaces(true);
}

pub fn leave(window: &Window) {
    let _ = window.set_visible_on_all_workspaces(false);
}

pub fn set_aspect(_: &Window, _: f64) {}

pub fn forget(_: &str) {}
