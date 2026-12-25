//! Asks before quitting or restarting while something is still being made for the user.

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{AppHandle, Manager};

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
    // On the window in front. Without one macOS shows it apart from the
    // app, as if the system asked. (`webview_windows` leaves out the ones
    // that open with a file, whose web view comes later.)
    let windows = app.windows();
    let window = windows.values().find(|w| w.is_focused().unwrap_or(false)).or_else(|| windows.get(crate::roster::MAIN)).or_else(|| windows.values().next()).cloned();
    let title = format!("{go} ReVLC?");
    let go = go.to_string();
    let shown = app.run_on_main_thread(move || {
        // The first button is the one Return presses.
        let mut dialog = rfd::AsyncMessageDialog::new()
            .set_level(rfd::MessageLevel::Warning)
            .set_title(title)
            .set_description(what)
            .set_buttons(rfd::MessageButtons::OkCancelCustom("Keep Going".into(), go.clone()));
        if let Some(window) = &window {
            dialog = dialog.set_parent(window);
        }
        let answer = dialog.show();
        std::thread::spawn(move || {
            let answer = tauri::async_runtime::block_on(answer);
            ASKING.store(false, Ordering::Release);
            // Not when the box is only closed: that's another answer.
            then(answer == rfd::MessageDialogResult::Custom(go));
        });
    });
    if shown.is_err() {
        ASKING.store(false, Ordering::Release);
    }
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
