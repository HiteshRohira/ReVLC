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
#[cfg(target_os = "macos")]
fn show(window: Option<&tauri::Window>, title: String, what: String, go: String, then: impl FnOnce(bool) + Send + 'static) {
    use std::cell::Cell;
    use std::ptr::{NonNull, null_mut};

    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSAlert, NSAlertSecondButtonReturn, NSAlertStyle, NSEvent, NSEventMask, NSModalResponse, NSWindow};
    use objc2_foundation::NSString;

    const ESCAPE: u16 = 53;

    let parent = window.and_then(|w| w.ns_window().ok()).filter(|w| !w.is_null());
    let (Some(parent), Some(mtm)) = (parent, MainThreadMarker::new()) else {
        return message_box(window, title, what, go, then);
    };
    // SAFETY: Tauri's pointer to its window, which is alive: it was just asked for.
    let parent = unsafe { &*parent.cast::<NSWindow>() };
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Warning);
    alert.setMessageText(&NSString::from_str(&title));
    alert.setInformativeText(&NSString::from_str(&what));
    // The first button is the one Return presses.
    let keep = alert.addButtonWithTitle(&NSString::from_str("Keep Going"));
    alert.addButtonWithTitle(&NSString::from_str(&go));
    // macOS gives Escape only to a button called "Cancel", and a button has
    // one key, so the other one is pressed from here.
    let sheet = alert.window();
    let handler = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit hands the monitor a live event.
        let key = unsafe { event.as_ref() };
        if key.keyCode() != ESCAPE || key.window(mtm).as_deref() != Some(&*sheet) {
            return event.as_ptr();
        }
        // SAFETY: any sender will do, and there is none.
        unsafe { keep.performClick(None) };
        null_mut()
    });
    // SAFETY: the handler returns the event it was given, or null to drop it.
    let monitor = Cell::new(unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &handler) });
    let then = Cell::new(Some(then));
    let answered = RcBlock::new(move |answer: NSModalResponse| {
        if let Some(monitor) = monitor.take() {
            // SAFETY: the monitor made above, removed once.
            unsafe { NSEvent::removeMonitor(&monitor) };
        }
        if let Some(then) = then.take() {
            // Off the main thread, as on the other systems.
            std::thread::spawn(move || then(answer == NSAlertSecondButtonReturn));
        }
    });
    alert.beginSheetModalForWindow_completionHandler(parent, Some(&answered));
}

#[cfg(windows)]
use message_box as show;

/// The system's own message box, on Windows and for macOS without a window.
#[cfg(not(target_os = "linux"))]
fn message_box(window: Option<&tauri::Window>, title: String, what: String, go: String, then: impl FnOnce(bool) + Send + 'static) {
    // The first button is the one Return presses.
    let mut dialog = rfd::AsyncMessageDialog::new()
        .set_level(rfd::MessageLevel::Warning)
        .set_title(title)
        .set_description(what)
        .set_buttons(rfd::MessageButtons::OkCancelCustom(if cfg!(target_os = "macos") { "Keep Going" } else { "Keep going" }.into(), go.clone()));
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
    dialog.add_button("Keep going", gtk::ResponseType::Cancel);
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

/// How far ReVLC is on its way out.
#[derive(Clone, Copy, PartialEq)]
pub enum Way {
    /// It was asked to quit.
    Asked,
    /// It quits now.
    Quit,
    /// It may end at any moment after this, to be updated, unless [`stay`]
    /// is called. Not for the main thread: stopping can wait for the event
    /// thread, which can be waiting for that one.
    Update,
}

/// All there is to do before ReVLC ends. Can run more than once.
pub fn clean_up(app: &AppHandle, way: Way) {
    // Without the engine too: its window can be moved all the same.
    if let Ok(dir) = app.path().app_data_dir() {
        crate::placement::save(&dir);
    }
    let shared = crate::shared_of(app);
    if let Some(shared) = &shared {
        // The window used last saves last, so where two windows have
        // the same file open, its position is the one kept.
        for session in shared.sessions() {
            session.save_progress(false);
            session.quality().close("quit");
        }
        // Now, rather than on the history thread, which quitting doesn't wait for.
        let _ = shared.write_history(true);
        shared.flush_volume();
        if way != Way::Asked {
            // While what plays is still open: they tell others where it got to.
            shared.extensions.end_add_ons();
        }
    }
    end(app);
    if let Some(shared) = &shared {
        if way == Way::Update {
            for session in shared.sessions() {
                session.stop();
            }
            let _ = shared.write_history(true);
            shared.freeze_volume();
        }
        if way != Way::Asked {
            // Last, as what plays or is recorded can come from one.
            shared.extensions.end_torrents();
        }
    }
    crate::telemetry::flush();
    crate::advanced::started_well();
}

/// ReVLC goes on after [`Way::Update`]: the volume is saved again, and the
/// add-ons that were on start again, as at launch. Doesn't wait for them.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn stay(app: &AppHandle) {
    app.state::<crate::stream::Streams>().go_on();
    if let Some(shared) = crate::shared_of(app) {
        shared.volume_frozen.store(false, Ordering::Release);
        let _ = std::thread::Builder::new().name("extensions".into()).spawn(move || shared.extensions.go_on());
    }
}

/// Stops it all as the app quits, leaving no unfinished files behind.
/// Recordings are finished and saved.
fn end(app: &AppHandle) {
    if let Some(shared) = crate::shared_of(app) {
        for session in shared.sessions() {
            crate::record::stop(&session);
        }
    }
    app.state::<crate::stream::Streams>().end();
    app.state::<crate::convert::Jobs>().end();
    crate::record::wait_saved();
}
