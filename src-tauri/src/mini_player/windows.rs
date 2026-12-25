//! Windows: frames in physical pixels, and the shape kept by answering
//! WM_SIZING, which comes while the user drags an edge.

use tauri::Window;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GUI_INMOVESIZE, GUITHREADINFO, GetClientRect, GetGUIThreadInfo, GetWindowRect, GetWindowThreadProcessId, IsWindowArranged, IsZoomed,
    SW_RESTORE, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos, ShowWindow, WM_NCDESTROY, WM_SIZING, WMSZ_BOTTOM, WMSZ_BOTTOMLEFT,
    WMSZ_LEFT, WMSZ_TOP, WMSZ_TOPLEFT, WMSZ_TOPRIGHT,
};

use super::geometry::{MIN, Rect, Screen};

pub const PULLS: bool = true;

/// `surface_windows` is 1 on the same window.
const SUBCLASS: usize = 2;

fn hwnd(window: &Window) -> Option<HWND> {
    window.hwnd().ok().map(|h| h.0 as HWND)
}

/// Leaving fullscreen is done by the time it's asked for.
pub fn wait_for_window(_: &Window) {}

pub fn unmaximize(window: &Window) -> bool {
    let maximized = window.is_maximized().unwrap_or(false);
    if maximized {
        let _ = window.unmaximize();
    }
    maximized
}

/// Win+arrow gives a window half the screen, even one that can't be
/// maximised, and another program can still maximise it. Puts the window back
/// as it was before, if that has happened.
pub fn unsnap(window: &Window) -> bool {
    let Some(hwnd) = hwnd(window) else { return false };
    // SAFETY: a live window of this process, on its own thread.
    unsafe {
        let snapped = IsWindowArranged(hwnd) != 0 || IsZoomed(hwnd) != 0;
        if snapped {
            ShowWindow(hwnd, SW_RESTORE);
        }
        snapped
    }
}

/// The window's outside, and how much its frame adds to the picture's size.
fn measure(hwnd: HWND) -> Option<(RECT, (i32, i32))> {
    // SAFETY: plain reads into RECTs of our own.
    unsafe {
        let (mut outer, mut inner): (RECT, RECT) = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut outer) == 0 || GetClientRect(hwnd, &mut inner) == 0 {
            return None;
        }
        let edges = (outer.right - outer.left - inner.right, outer.bottom - outer.top - inner.bottom);
        Some((outer, edges))
    }
}

/// Where the window is, and the size of its inside, which has the picture's shape.
pub fn frame(window: &Window) -> Option<Rect> {
    let (outer, edges) = measure(hwnd(window)?)?;
    Some(Rect {
        x: outer.left.into(),
        y: outer.top.into(),
        w: (outer.right - outer.left - edges.0).into(),
        h: (outer.bottom - outer.top - edges.1).into(),
    })
}

pub fn set_frame(window: &Window, to: Rect) {
    let Some(hwnd) = hwnd(window) else { return };
    // Twice: moving to a screen with another scale makes Windows resize the
    // window, and its frame has another thickness there.
    for _ in 0..2 {
        let Some((_, edges)) = measure(hwnd) else { return };
        let (w, h) = (to.w.round() as i32 + edges.0, to.h.round() as i32 + edges.1);
        // SAFETY: a live window of this process, on its own thread.
        unsafe { SetWindowPos(hwnd, std::ptr::null_mut(), to.x.round() as i32, to.y.round() as i32, w, h, SWP_NOZORDER | SWP_NOACTIVATE) };
    }
}

pub fn glide(window: &Window, to: Rect) {
    set_frame(window, to);
}

pub fn screens(window: &Window) -> Vec<Screen> {
    super::monitors(window)
}

/// Whether the user is moving or resizing the window.
pub fn held(window: &Window) -> bool {
    let Some(hwnd) = hwnd(window) else { return false };
    // SAFETY: the struct says its own size, as the call wants.
    unsafe {
        let mut info: GUITHREADINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
        let thread = GetWindowThreadProcessId(hwnd, std::ptr::null_mut());
        GetGUIThreadInfo(thread, &mut info) != 0 && info.flags & GUI_INMOVESIZE != 0
    }
}

/// WebView2 follows the pointer whichever window is active, so the page
/// needs no telling about it.
pub fn enter(window: &Window, aspect: f64, _: impl Fn(bool) + 'static) {
    // Windows would still count it as snapped, wherever it's put.
    unsnap(window);
    set_aspect(window, aspect);
}

pub fn set_aspect(window: &Window, aspect: f64) {
    if let Some(hwnd) = hwnd(window) {
        // Setting it again only changes the shape it carries.
        // SAFETY: a live window, on its own thread; `sizing` unhooks itself before it goes.
        unsafe { SetWindowSubclass(hwnd, Some(sizing), SUBCLASS, aspect.to_bits() as usize) };
    }
}

pub fn leave(window: &Window) {
    if let Some(hwnd) = hwnd(window) {
        // SAFETY: as above; harmless if it isn't hooked.
        unsafe { RemoveWindowSubclass(hwnd, Some(sizing), SUBCLASS) };
    }
}

/// The window has gone; `sizing` unhooked itself.
pub fn forget(_: &str) {}

unsafe extern "system" fn sizing(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, id: usize, aspect: usize) -> LRESULT {
    // SAFETY: WM_SIZING's lParam is the rectangle being dragged, ours to change.
    unsafe {
        if msg == WM_NCDESTROY {
            RemoveWindowSubclass(hwnd, Some(sizing), id);
        }
        if msg == WM_SIZING
            && let Some((_, edges)) = measure(hwnd)
        {
            let scale = f64::from(windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd)) / 96.0;
            shape(&mut *(lp as *mut RECT), wp as u32, f64::from_bits(aspect as u64), edges, scale);
            return 1;
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

/// Gives the rectangle being dragged by `edge` the picture's shape, by moving
/// an edge the user isn't holding.
fn shape(rect: &mut RECT, edge: u32, aspect: f64, edges: (i32, i32), scale: f64) {
    let width = f64::from(rect.right - rect.left - edges.0);
    let height = f64::from(rect.bottom - rect.top - edges.1);
    // The top and bottom edges set the height; the sides and corners the width.
    let width = if matches!(edge, WMSZ_TOP | WMSZ_BOTTOM) { height * aspect } else { width };
    let width = width.max(MIN.0 * scale).max(MIN.1 * scale * aspect);
    let (w, h) = (width.round() as i32 + edges.0, (width / aspect).round() as i32 + edges.1);
    if matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT) {
        rect.left = rect.right - w;
    } else {
        rect.right = rect.left + w;
    }
    if matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT) {
        rect.top = rect.bottom - h;
    } else {
        rect.bottom = rect.top + h;
    }
}
