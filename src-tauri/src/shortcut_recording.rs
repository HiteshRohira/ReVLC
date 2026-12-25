//! While Settings waits for the keys of a new shortcut, the macOS menu bar
//! gives up its own: it sees ⌘ keys before the page does, so ⌘O would open
//! the file panel rather than be recorded, and ⌘Q would quit. They come back
//! when the recording ends, however it ends. Windows and Linux have no menu
//! bar: there the page gets every key itself.

#[cfg(target_os = "macos")]
use std::cell::RefCell;

#[cfg(target_os = "macos")]
use objc2::{MainThreadMarker, rc::Retained};
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSApplication, NSMenu, NSMenuItem};
#[cfg(target_os = "macos")]
use objc2_foundation::NSString;
use tauri::{Window, WindowEvent};

#[cfg(target_os = "macos")]
struct Held {
    /// The window the shortcut is recorded in.
    window: String,
    keys: Vec<(Retained<NSMenuItem>, Retained<NSString>)>,
}

#[cfg(target_os = "macos")]
thread_local! {
    /// Only the main thread's is used, as menus are its own.
    static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
}

/// Recording starts or ends in this window. Commands that aren't async run
/// on the main thread.
#[tauri::command]
pub fn shortcut_recording(window: Window, on: bool) {
    #[cfg(target_os = "macos")]
    {
        if !on {
            return give_back(window.label());
        }
        // It can arrive after the window lost focus or closed, which has
        // ended the recording: nothing more would give the keys back.
        if !window.is_focused().unwrap_or(false) {
            return;
        }
        HELD.with_borrow_mut(|held| {
            // Another window's, if its end is still on the way: its keys are these.
            if let Some(held) = held {
                held.window = window.label().to_string();
                return;
            }
            *held = Some(Held { window: window.label().to_string(), keys: menu_bar_keys() });
        });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (window, on);
}

/// The page says when recording ends, but can't if its window closes, and
/// another window's menu commands mustn't wait for it to.
pub fn on_window_event(window: &Window, event: &WindowEvent) {
    #[cfg(target_os = "macos")]
    if matches!(event, WindowEvent::Focused(false) | WindowEvent::Destroyed) {
        give_back(window.label());
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (window, event);
}

/// The menu bar was built again. During a recording the new one gives up its
/// keys too, and it's these that come back. Main thread only.
#[cfg(target_os = "macos")]
pub fn menu_replaced() {
    HELD.with_borrow_mut(|held| {
        if let Some(held) = held {
            held.keys = menu_bar_keys();
        }
    });
}

/// Takes the menu bar's keys.
#[cfg(target_os = "macos")]
fn menu_bar_keys() -> Vec<(Retained<NSMenuItem>, Retained<NSString>)> {
    let mut keys = Vec::new();
    if let Some(menu) = MainThreadMarker::new().and_then(|mtm| NSApplication::sharedApplication(mtm).mainMenu()) {
        take_keys(&menu, &mut keys);
    }
    keys
}

#[cfg(target_os = "macos")]
fn give_back(window: &str) {
    HELD.with_borrow_mut(|held| {
        if let Some(held) = held.take_if(|h| h.window == window) {
            for (item, key) in held.keys {
                item.setKeyEquivalent(&key);
            }
        }
    });
}

#[cfg(target_os = "macos")]
fn take_keys(menu: &NSMenu, keys: &mut Vec<(Retained<NSMenuItem>, Retained<NSString>)>) {
    for item in menu.itemArray() {
        if let Some(submenu) = item.submenu() {
            take_keys(&submenu, keys);
        }
        let key = item.keyEquivalent();
        if !key.is_empty() {
            item.setKeyEquivalent(&NSString::new());
            keys.push((item, key));
        }
    }
}
