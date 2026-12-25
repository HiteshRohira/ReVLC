//! Asks before quitting or restarting while something is still being made for the user.

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{AppHandle, Manager};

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
    // On the window in front. Without one macOS shows it apart from the
    // app, as if the system asked. (`webview_windows` leaves out the ones
    // that open with a file, whose web view comes later.)
    let windows = app.windows();
    let window = windows.values().find(|w| w.is_focused().unwrap_or(false)).or_else(|| windows.get(crate::roster::MAIN)).or_else(|| windows.values().next()).cloned();
    let title = format!("{go} ReVLC?");
    let go = go.to_string();
    let shown = app.run_on_main_thread(move || {
        show(window.as_ref(), title, what.join("\n\n"), go, move |yes| {
            ASKING.store(false, Ordering::Release);
            then(yes);
        });
    });
    if shown.is_err() {
        ASKING.store(false, Ordering::Release);
    }
}

/// Shows the question on `window`, on the main thread, without waiting for
/// the answer. Only the button `go` says yes; Return, Escape and closing the
/// box keep going.
#[cfg(not(target_os = "linux"))]
fn show(window: Option<&tauri::Window>, title: String, what: String, go: String, then: impl FnOnce(bool) + Send + 'static) {
    // The first button is the one Return presses.
    let mut dialog = rfd::AsyncMessageDialog::new()
        .set_level(rfd::MessageLevel::Warning)
        .set_title(title)
        .set_description(what)
        .set_buttons(rfd::MessageButtons::OkCancelCustom("Keep Going".into(), go.clone()));
    if let Some(window) = window {
        dialog = dialog.set_parent(window);
    }
    let answer = dialog.show();
    std::thread::spawn(move || {
        let answer = tauri::async_runtime::block_on(answer);
        // Not when the box is only closed: that's another answer.
        then(answer == rfd::MessageDialogResult::Custom(go));
    });
}

/// GTK's own: rfd's doesn't say there which of its named buttons was pressed,
/// nor belong to a window.
#[cfg(target_os = "linux")]
fn show(window: Option<&tauri::Window>, title: String, what: String, go: String, then: impl FnOnce(bool) + Send + 'static) {
    use gtk::prelude::*;
    let parent = window.and_then(|w| w.gtk_window().ok());
    let dialog = gtk::MessageDialog::new(parent.as_ref(), gtk::DialogFlags::MODAL, gtk::MessageType::Warning, gtk::ButtonsType::None, &title);
    dialog.set_title(&title);
    dialog.set_secondary_text(Some(&what));
    dialog.add_button(&go, gtk::ResponseType::Accept);
    dialog.add_button("Keep Going", gtk::ResponseType::Cancel);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    let then = std::cell::Cell::new(Some(then));
    dialog.connect_response(move |dialog, response| {
        if let Some(then) = then.take() {
            // Off the main thread, as on the other systems.
            std::thread::spawn(move || then(response == gtk::ResponseType::Accept));
        }
        // SAFETY: nothing else has the dialog, and this is its last event.
        unsafe { dialog.destroy() };
    });
    dialog.show_all();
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
            crate::record::stop(&session);
        }
    }
    app.state::<crate::stream::Streams>().end();
    app.state::<crate::convert::Jobs>().end();
    crate::record::wait_saved(std::time::Duration::from_secs(5));
}
