//! Asks before quitting or restarting while something is still being made for the user.

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

/// One question at a time, whichever way out was asked for.
static ASKING: AtomicBool = AtomicBool::new(false);

/// Whether quitting has to wait for an answer. Then the question is shown
/// (once), and "Quit" quits.
pub fn hold(app: &AppHandle) -> bool {
    let what = busy(app, "Quitting");
    if what.is_empty() {
        return false;
    }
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
    let mut what = busy(app, "Restarting");
    // Quitting only saves a recording. Here what's recorded carries on
    // playing, so it's easy to expect the same of the recording.
    if crate::shared_of(app).is_some_and(|shared| shared.sessions().iter().any(|s| s.recorder.is_on())) {
        what.push("You're still recording. Restarting ends the recording and saves it.".into());
    }
    if what.is_empty() {
        return true;
    }
    let (answer, mut answered) = tauri::async_runtime::channel(1);
    ask(app, what, "Restart", move |restart| {
        let _ = answer.try_send(restart);
    });
    // Nothing comes when another question is up already.
    answered.recv().await.unwrap_or(false)
}

fn ask(app: &AppHandle, what: Vec<String>, go: &str, then: impl FnOnce(bool) + Send + 'static) {
    if ASKING.swap(true, Ordering::AcqRel) {
        return;
    }
    let mut dialog = app
        .dialog()
        .message(what.join("\n\n"))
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
fn busy(app: &AppHandle, leaving: &str) -> Vec<String> {
    let converting = match app.state::<crate::convert::Jobs>().active() {
        0 => None,
        1 => Some(format!("A file is still being converted. {leaving} stops it and deletes what's been made so far.")),
        n => Some(format!("{n} files are still being converted or waiting. {leaving} stops them.")),
    };
    let streaming = (app.state::<crate::stream::Streams>().active() > 0).then(|| format!("You're still streaming to the network. {leaving} ends that for everyone watching."));
    converting.into_iter().chain(streaming).collect()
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
