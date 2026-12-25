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
    let converting = match app.state::<crate::convert::Jobs>().active() {
        0 => None,
        1 => Some("A file is still being converted. Quitting stops it and deletes what's been made so far.".to_string()),
        n => Some(format!("{n} files are still being converted or waiting. Quitting stops them.")),
    };
    let streaming = (app.state::<crate::stream::Streams>().active() > 0).then(|| "You're still streaming to the network. Quitting ends that for everyone watching.".to_string());
    let all: Vec<String> = converting.into_iter().chain(streaming).collect();
    (!all.is_empty()).then(|| all.join("\n\n"))
}

/// Stops it all as the app quits, leaving no unfinished files behind.
/// Recordings are finished and saved.
pub fn end(app: &AppHandle) {
    if let Some(shared) = crate::shared_of(app) {
        for session in shared.sessions() {
            session.engine.record_stop();
        }
    }
    app.state::<crate::stream::Streams>().end();
    app.state::<crate::convert::Jobs>().end();
    crate::record::wait_saved(std::time::Duration::from_secs(5));
}
