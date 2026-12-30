//! Places a native video window underneath the (transparent) WebView2, so
//! libVLC draws the video and DWM composites the HTML UI on top.

use std::ffi::c_void;
use std::sync::Once;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, HWND_BOTTOM, RegisterClassW, SC_KEYMENU, SWP_NOACTIVATE,
    SetWindowPos, WM_NCDESTROY, WM_SIZE, WM_SYSCOMMAND, WNDCLASSW, WS_CHILD, WS_DISABLED, WS_VISIBLE,
};

/// Whether a message to a player window asks for its menu by a tap of Alt or
/// F10. The window has none, but Windows would go into its menu mode all the
/// same, unseen, and wait there for a key. The web view, which passed the key
/// on, waits along with it, so the page freezes. Alt+Space, for the window's
/// own menu, comes with the space.
fn is_menu_tap(msg: u32, wp: WPARAM, lp: LPARAM) -> bool {
    // The low four bits are the system's own.
    msg == WM_SYSCOMMAND && wp & 0xFFF0 == SC_KEYMENU as WPARAM && lp == 0
}

/// Keeps the video window the size of its player window's client area, and
/// the window out of a menu mode it has no menu for.
unsafe extern "system" fn parent_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, id: usize, video: usize) -> LRESULT {
    unsafe {
        if is_menu_tap(msg, wp, lp) {
            return 0;
        }
        if msg == WM_SIZE {
            fit(hwnd, video as HWND);
        }
        // Player windows now close while the app runs: unhook before it goes.
        if msg == WM_NCDESTROY {
            RemoveWindowSubclass(hwnd, Some(parent_proc), id);
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

unsafe fn fit(parent: HWND, video: HWND) {
    unsafe {
        let mut rect: RECT = std::mem::zeroed();
        GetClientRect(parent, &mut rect);
        SetWindowPos(video, HWND_BOTTOM, 0, 0, rect.right - rect.left, rect.bottom - rect.top, SWP_NOACTIVATE);
    }
}

/// Creates the video window below every other child of `parent` (the main
/// window, whose WebView2 sits on top) and returns it as an `HWND`. Must run
/// on the main thread. The window lives as long as its parent.
pub fn attach(parent: *mut c_void) -> Result<*mut c_void, String> {
    let parent = parent as HWND;
    let class_name: Vec<u16> = "ReVLCVideo\0".encode_utf16().collect();
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        static REGISTER: Once = Once::new();
        REGISTER.call_once(|| {
            let class = WNDCLASSW {
                lpfnWndProc: Some(DefWindowProcW),
                hInstance: instance,
                hbrBackground: GetStockObject(BLACK_BRUSH) as HBRUSH,
                lpszClassName: class_name.as_ptr(),
                ..std::mem::zeroed()
            };
            RegisterClassW(&class);
        });
        // Disabled, so clicks that reach it (none should: the web view covers
        // it) never take focus from the web view.
        let video = CreateWindowExW(
            0,
            class_name.as_ptr(),
            std::ptr::null(),
            WS_CHILD | WS_VISIBLE | WS_DISABLED,
            0,
            0,
            0,
            0,
            parent,
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        );
        if video.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        fit(parent, video);
        if SetWindowSubclass(parent, Some(parent_proc), 1, video as usize) == 0 {
            DestroyWindow(video);
            return Err("could not follow the window's size".into());
        }
        Ok(video)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::SC_CLOSE;

    #[test]
    fn only_a_tap_of_alt_or_f10_is_left_out() {
        let tap = |command: u32, key: char| is_menu_tap(WM_SYSCOMMAND, command as WPARAM, key as u32 as LPARAM);
        assert!(tap(SC_KEYMENU, '\0') && tap(SC_KEYMENU | 3, '\0'));
        assert!(!tap(SC_KEYMENU, ' '), "Alt+Space");
        assert!(!tap(SC_CLOSE, '\0'), "Alt+F4");
    }
}
