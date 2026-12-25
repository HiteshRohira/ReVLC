//! Asks before quitting or restarting while something is still being made for the user.

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

/// One question at a time, whichever way out was asked for.
static ASKING: AtomicBool = AtomicBool::new(false);

/// Whether quitting has to wait for an answer. Then the question is shown
/// (once), and "Quit" quits.
pub fn hold(app: &AppHandle) -> bool {
    let Some(what) = busy(app, "Quitting") else { return false };
    let handle = app.clone();
    ask(app, what, "Quit", move |quit| {
        if quit {
            handle.exit(0);
        }
    });
    true
}

/// The same for "Restart ReVLC": whether to go on, once that's answered.
pub async fn may_restart(app: &AppHandle) -> bool {
    let Some(what) = busy(app, "Restarting") else { return true };
    let (answer, mut answered) = tauri::async_runtime::channel(1);
    ask(app, what, "Restart", move |restart| {
        let _ = answer.try_send(restart);
    });
    // Nothing comes when another question is up already.
    answered.recv().await.unwrap_or(false)
}

fn ask(app: &AppHandle, what: String, go: &str, then: impl FnOnce(bool) + Send + 'static) {
    if ASKING.swap(true, Ordering::AcqRel) {
        return;
    }
    let mut dialog = app
        .dialog()
        .message(what)
        .title(format!("{go} ReVLC?"))
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(go.into(), "Keep Going".into()));
    // On the window in front. Without one macOS shows it apart from the
    // app, as if the system asked.
    let windows = app.webview_windows();
    if let Some(window) = windows.values().find(|w| w.is_focused().unwrap_or(false)).or_else(|| windows.get(crate::roster::MAIN)).or_else(|| windows.values().next()) {
        dialog = dialog.parent(window);
    }
    dialog.show(move |go| {
        ASKING.store(false, Ordering::Release);
        then(go);
    });
}

/// What `leaving` ("Quitting") would interrupt.
fn busy(app: &AppHandle, leaving: &str) -> Option<String> {
    let converting = app.state::<crate::convert::Jobs>().active();
    match converting {
        0 => None,
        1 => Some(format!("A file is still being converted. {leaving} stops it and deletes what's been made so far.")),
        n => Some(format!("{n} files are still being converted or waiting. {leaving} stops them.")),
    }
}

/// Stops it all as the app quits, leaving no unfinished files behind.
pub fn end(app: &AppHandle) {
    app.state::<crate::convert::Jobs>().end();
}
