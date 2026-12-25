//! Asks before quitting while something is still being made for the user.

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

/// Whether quitting has to wait for an answer. Then the question is shown
/// (once), and "Quit" quits.
pub fn hold(app: &AppHandle) -> bool {
    static ASKING: AtomicBool = AtomicBool::new(false);
    let Some(what) = busy(app) else { return false };
    if !ASKING.swap(true, Ordering::AcqRel) {
        let handle = app.clone();
        let mut dialog = app
            .dialog()
            .message(what)
            .title("Quit ReVLC?")
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::OkCancelCustom("Quit".into(), "Keep Going".into()));
        // On the window in front. Without one macOS shows it apart from the
        // app, as if the system asked.
        let windows = app.webview_windows();
        if let Some(window) = windows.values().find(|w| w.is_focused().unwrap_or(false)).or_else(|| windows.get(crate::roster::MAIN)).or_else(|| windows.values().next()) {
            dialog = dialog.parent(window);
        }
        dialog.show(move |quit| {
            ASKING.store(false, Ordering::Release);
            if quit {
                handle.exit(0);
            }
        });
    }
    true
}

/// What quitting would interrupt.
fn busy(app: &AppHandle) -> Option<String> {
    let converting = app.state::<crate::convert::Jobs>().active();
    match converting {
        0 => None,
        1 => Some("A file is still being converted. Quitting stops it and deletes what's been made so far.".into()),
        n => Some(format!("{n} files are still being converted or waiting. Quitting stops them.")),
    }
}

/// Stops it all as the app quits, leaving no unfinished files behind.
pub fn end(app: &AppHandle) {
    app.state::<crate::convert::Jobs>().end();
}
