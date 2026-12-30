//! The macOS menu bar. Item ids match the UI's action ids, so choosing a
//! menu item runs the same action as its keyboard shortcut.

use std::collections::HashMap;
use std::sync::Mutex;

use tauri::menu::{Menu, MenuItem, MenuItemKind, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Runtime};

use crate::visualisation::{Visualisation, menu_bar};

/// (id, label) per menu; "-" is a separator.
const PLAYBACK: &[(&str, &str)] = &[
    ("playPause", "Play / Pause"),
    ("stop", "Stop"),
    ("next", "Next"),
    ("previous", "Previous"),
    ("-", ""),
    ("seekForward", "Jump Forward 5 s"),
    ("seekBack", "Jump Back 5 s"),
    ("seekForwardLong", "Jump Forward 30 s"),
    ("seekBackLong", "Jump Back 30 s"),
    ("nextFrame", "Next Frame"),
    ("jumpToTime", "Jump to Time…"),
    ("abLoop", "A–B Loop"),
    ("record", "Record"),
    ("-", ""),
    ("nextChapter", "Next Chapter"),
    ("previousChapter", "Previous Chapter"),
    ("nextTitle", "Next Title"),
    ("previousTitle", "Previous Title"),
    ("discMenu", "Disc Menu"),
    ("-", ""),
    ("addBookmark", "Add Bookmark"),
    ("sleepTimer", "Sleep Timer"),
    ("-", ""),
    ("faster", "Faster"),
    ("slower", "Slower"),
    ("normalSpeed", "Normal Speed"),
];
const AUDIO: &[(&str, &str)] = &[
    ("volumeUp", "Increase Volume"),
    ("volumeDown", "Decrease Volume"),
    ("mute", "Mute"),
    ("-", ""),
    ("cycleAudio", "Next Audio Track"),
    ("cycleStereo", "Next Stereo Mode"),
    ("cycleVisualisation", "Next Visualisation"),
    ("audioDelayUp", "Increase Audio Delay"),
    ("audioDelayDown", "Decrease Audio Delay"),
];
const VIDEO: &[(&str, &str)] = &[
    ("fullscreen", "Toggle Fullscreen"),
    ("miniPlayer", "Mini Player"),
    ("snapshot", "Take Snapshot"),
    ("-", ""),
    ("cycleAspect", "Next Aspect Ratio"),
    ("cycleCrop", "Next Crop"),
    ("deinterlace", "Toggle Deinterlace"),
    ("-", ""),
    ("cycleVideo", "Next Video Track"),
    ("cycleZoom", "Zoom"),
    ("zoomIn", "Zoom In"),
    ("zoomOut", "Zoom Out"),
    ("resetZoom", "Reset Zoom"),
];
const SUBTITLES: &[(&str, &str)] = &[
    ("toggleSubtitles", "Subtitles On / Off"),
    ("addSubtitle", "Add Subtitle File…"),
    ("findSubtitles", "Find Subtitles Online…"),
    ("subSync", "Tap to Sync Subtitles"),
    ("-", ""),
    ("subtitleDelayUp", "Increase Subtitle Delay"),
    ("subtitleDelayDown", "Decrease Subtitle Delay"),
];

/// What only does something while something is playing or paused, and what
/// needs something in the queue. Greyed out without it, as the menus the UI
/// draws are: keep these in step with ui/src/lib/menus.ts.
const NEEDS_PLAYING: &[&str] = &[
    "seekForward", "seekBack", "seekForwardLong", "seekBackLong", "nextFrame", "jumpToTime", "abLoop", "record",
    "nextChapter", "previousChapter", "nextTitle", "previousTitle", "discMenu", "addBookmark", "sleepTimer", "faster", "slower", "normalSpeed",
    "cycleAudio", "cycleStereo", "audioDelayUp", "audioDelayDown",
    "miniPlayer", "snapshot", "cycleAspect", "cycleCrop", "deinterlace", "cycleVideo", "cycleZoom", "zoomIn", "zoomOut", "resetZoom",
    "toggleSubtitles", "addSubtitle", "findSubtitles", "subSync", "subtitleDelayUp", "subtitleDelayDown",
    "effects", "mediaInfo", "codecInfo",
];
/// What the player also does while it says why something didn't play.
const NEEDS_PLAYER: &[&str] = &["stop", "queue"];
const NEEDS_QUEUE: &[&str] = &["playPause", "next", "previous", "savePlaylist"];

/// What the window that menu commands go to has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Has {
    pub playing: bool,
    pub queued: bool,
    /// It's showing why something didn't play.
    pub failed: bool,
}

impl Has {
    fn enables(self, id: &str) -> bool {
        if NEEDS_PLAYING.contains(&id) {
            self.playing
        } else if NEEDS_PLAYER.contains(&id) {
            self.playing || self.failed
        } else {
            self.playing || self.queued || !NEEDS_QUEUE.contains(&id)
        }
    }
}

/// What the menu bar shows now, for when it's built again.
static HAS: Mutex<Has> = Mutex::new(Has { playing: false, queued: false, failed: false });

fn enabled(id: &str) -> bool {
    HAS.lock().unwrap_or_else(|e| e.into_inner()).enables(id)
}

/// Greys out what `has` leaves nothing to do for. Main thread only.
pub fn sync<R: Runtime>(app: &AppHandle<R>, has: Has) {
    let before = std::mem::replace(&mut *HAS.lock().unwrap_or_else(|e| e.into_inner()), has);
    if before == has {
        return;
    }
    let Some(menu) = app.menu() else { return };
    for submenu in menu.items().unwrap_or_default() {
        let MenuItemKind::Submenu(submenu) = submenu else { continue };
        for item in submenu.items().unwrap_or_default() {
            if let MenuItemKind::MenuItem(item) = item
                && has.enables(&item.id().0) != before.enables(&item.id().0)
            {
                let _ = item.set_enabled(has.enables(&item.id().0));
            }
        }
    }
}

/// Converts a binding like "Shift+Cmd+O" to a menu accelerator. Only
/// bindings with ⌘ become accelerators, so plain keys (Space, arrows)
/// keep working in text fields.
fn accelerator(binding: &str) -> Option<String> {
    let parts: Vec<&str> = binding.split('+').collect();
    if !parts.contains(&"Cmd") {
        return None;
    }
    let key = *parts.last()?;
    let key = match key {
        "ArrowUp" => "Up",
        "ArrowDown" => "Down",
        "ArrowLeft" => "Left",
        "ArrowRight" => "Right",
        k => k,
    };
    let mut out: Vec<&str> = parts[..parts.len() - 1]
        .iter()
        .map(|m| match *m {
            "Cmd" => "CmdOrCtrl",
            "Alt" => "Alt",
            m => m,
        })
        .collect();
    out.push(key);
    Some(out.join("+"))
}

fn items<R: Runtime>(
    app: &AppHandle<R>,
    title: &str,
    entries: &[(&str, &str)],
    keys: &HashMap<String, String>,
) -> tauri::Result<Submenu<R>> {
    let menu = Submenu::new(app, title, true)?;
    for (id, label) in entries {
        if *id == "-" {
            menu.append(&PredefinedMenuItem::separator(app)?)?;
        } else {
            let accel = keys.get(*id).and_then(|b| accelerator(b));
            menu.append(&MenuItem::with_id(app, *id, *label, enabled(id), accel.as_deref())?)?;
        }
    }
    Ok(menu)
}

/// Builds the menu bar. `keys` maps action ids to their current bindings;
/// `visualisation` is the one to check.
pub fn build<R: Runtime>(app: &AppHandle<R>, keys: &HashMap<String, String>, visualisation: Visualisation) -> tauri::Result<Menu<R>> {
    let sep = || PredefinedMenuItem::separator(app);
    let item = |id: &str, label: &str| {
        let accel = keys.get(id).and_then(|b| accelerator(b));
        MenuItem::with_id(app, id, label, enabled(id), accel.as_deref())
    };

    let app_menu = Submenu::with_items(
        app,
        "ReVLC",
        true,
        &[
            &PredefinedMenuItem::about(app, Some("About ReVLC"), None)?,
            &MenuItem::with_id(app, "checkUpdates", "Check for Updates…", true, None::<&str>)?,
            &sep()?,
            &MenuItem::with_id(app, "settings", "Settings…", true, Some("CmdOrCtrl+,"))?,
            &sep()?,
            &PredefinedMenuItem::services(app, None)?,
            &sep()?,
            &PredefinedMenuItem::hide(app, None)?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::show_all(app, None)?,
            &sep()?,
            // Not the system's own item, which quits without asking even
            // while something is still being converted.
            &MenuItem::with_id(app, "quit", "Quit ReVLC", true, Some("CmdOrCtrl+Q"))?,
        ],
    )?;
    let file = Submenu::with_items(
        app,
        "File",
        true,
        &[
            &item("newWindow", "New Window")?,
            &sep()?,
            &item("open", "Open…")?,
            &item("openFolder", "Add Folder…")?,
            &item("openUrl", "Open Network Stream…")?,
            &item("openDisc", "Open Disc…")?,
            &item("openCapture", "Open Capture Device…")?,
            &sep()?,
            &item("savePlaylist", "Save Playlist…")?,
            &item("convert", "Convert / Save…")?,
            &item("conversions", "Conversions")?,
            &item("stream", "Stream…")?,
            &sep()?,
            &PredefinedMenuItem::close_window(app, None)?,
        ],
    )?;
    let edit = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &sep()?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?;
    let window = Submenu::with_items(
        app,
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(app, None)?,
            &PredefinedMenuItem::maximize(app, Some("Zoom"))?,
            &sep()?,
            &item("queue", "Up Next")?,
            &item("effects", "Effects and Filters…")?,
            &item("mediaInfo", "Media Information…")?,
            &item("codecInfo", "Codec Information…")?,
            &item("messages", "Messages")?,
            &item("extensions", "Add-ons…")?,
        ],
    )?;
    let help = Submenu::with_items(
        app,
        "Help",
        true,
        &[
            &item("help", "Keyboard Shortcuts")?,
            &MenuItem::with_id(app, "github", "ReVLC on GitHub", true, None::<&str>)?,
            &MenuItem::with_id(app, "licenses", "Third-Party Licences", true, None::<&str>)?,
        ],
    )?;

    let audio = items(app, "Audio", AUDIO, keys)?;
    audio.append(&sep()?)?;
    audio.append(&menu_bar::build(app, visualisation)?)?;

    Menu::with_items(
        app,
        &[
            &app_menu,
            &file,
            &edit,
            &items(app, "Playback", PLAYBACK, keys)?,
            &audio,
            &items(app, "Video", VIDEO, keys)?,
            &items(app, "Subtitles", SUBTITLES, keys)?,
            &window,
            &help,
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::{Has, NEEDS_PLAYER, NEEDS_PLAYING, NEEDS_QUEUE, accelerator};

    #[test]
    fn menu_items_follow_what_is_playing() {
        let nothing = Has::default();
        let stopped = Has { queued: true, ..nothing };
        let (playing, failed) = (Has { playing: true, ..stopped }, Has { failed: true, ..stopped });
        assert_eq!(["open", "playPause", "stop"].map(|id| nothing.enables(id)), [true, false, false]);
        assert_eq!(["open", "playPause", "stop"].map(|id| stopped.enables(id)), [true, true, false]);
        assert_eq!(["open", "playPause", "stop"].map(|id| playing.enables(id)), [true, true, true]);
        assert_eq!(["stop", "queue", "faster"].map(|id| failed.enables(id)), [true, true, false]);
    }

    /// The menus the UI draws on Windows and Linux grey out the same ones.
    #[test]
    fn the_uis_menus_need_the_same() {
        let menus = include_str!("../../ui/src/lib/menus.ts");
        for (name, ids) in [("NEEDS_PLAYING", NEEDS_PLAYING), ("NEEDS_PLAYER", NEEDS_PLAYER), ("NEEDS_QUEUE", NEEDS_QUEUE)] {
            let list = menus.split_once(&format!("const {name} = new Set([")).and_then(|(_, rest)| rest.split_once("])")).expect(name).0;
            let theirs: Vec<&str> = list.split('"').skip(1).step_by(2).collect();
            assert_eq!(theirs, ids, "{name}");
        }
    }

    #[test]
    fn only_command_bindings_become_accelerators() {
        assert_eq!(accelerator("Cmd+O").as_deref(), Some("CmdOrCtrl+O"));
        assert_eq!(accelerator("Shift+Cmd+O").as_deref(), Some("Shift+CmdOrCtrl+O"));
        assert_eq!(accelerator("Cmd+ArrowRight").as_deref(), Some("CmdOrCtrl+Right"));
        assert_eq!(accelerator("Space"), None);
        assert_eq!(accelerator("Shift+S"), None);
    }
}
