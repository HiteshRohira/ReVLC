//! Runs VLC-style extensions (see `extensions/`) against ReVLC's player.
//! Extensions act on the player window that menu actions go to: the one
//! that last had the focus. Their dialogs show in the window that was the
//! target when the dialog first appeared.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use serde::{Deserialize, Serialize};

use crate::extensions::{
    DialogEvent, DialogView, Host, Level, Listing, LogLine, Manager, MenuGroup, Modes, NewItem, Playing, Position, Queue, QueueItem,
    Status, WidgetValue,
};
use crate::playlist::{Item, Repeat};
use crate::playlist_file::{file_uri, file_uri_path};
use crate::{off_shared, open_externally, playlist_clear_now, previous_now, set_volume_now, toggle_pause_now, EventKind, Player, Res, Session, Shared, State, UiEvents};

/// The extensions folder, inside the app's data folder.
pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("extensions")
}

/// The dialogs on show, by extension and id.
type Shown = Mutex<HashMap<(String, u64), ShownDialog>>;

/// The app's extensions: the manager, and the dialogs they show.
pub struct Extensions {
    manager: Arc<Manager>,
    dialogs: Arc<Shown>,
}

impl std::ops::Deref for Extensions {
    type Target = Manager;
    fn deref(&self) -> &Manager {
        &self.manager
    }
}

impl Extensions {
    /// The extensions of the app whose shared state `shared` will be.
    pub fn new(shared: Weak<Shared>, ui: Arc<dyn UiEvents>, data_dir: &Path) -> Self {
        let dialogs = Arc::new(Shown::default());
        let host = Arc::new(AppHost { shared, ui: ui.clone(), data: folder(data_dir).join("data"), dialogs: dialogs.clone() });
        let manager = Manager::new(folder(data_dir), data_dir.join("extensions.json"), host, move || ui.emit_json("extensions://changed", serde_json::Value::Null));
        Self { manager, dialogs }
    }

    /// The dialogs window `label` shows.
    fn dialogs_for(&self, label: &str) -> Vec<ShownDialog> {
        self.dialogs.lock().unwrap_or_else(|e| e.into_inner()).values().filter(|d| d.window == label).cloned().collect()
    }
}

/// A dialog as the UI is sent it.
#[derive(Clone, Serialize)]
pub struct ShownDialog {
    /// The player window that shows it.
    window: String,
    extension: String,
    dialog: DialogView,
}

#[derive(Clone, Serialize)]
struct DeletedDialog {
    extension: String,
    id: u64,
}

struct AppHost {
    shared: Weak<Shared>,
    ui: Arc<dyn UiEvents>,
    data: PathBuf,
    dialogs: Arc<Shown>,
}

impl AppHost {
    /// The player window extensions act on.
    fn session(&self) -> Option<Arc<Session>> {
        self.shared.upgrade()?.target_session()
    }

    fn with<T: Default>(&self, work: impl FnOnce(&Session) -> T) -> T {
        self.session().map(|s| work(&s)).unwrap_or_default()
    }
}

/// VLC's meta names for what ReVLC knows about a file.
fn metas(shared: &Shared, item: &Item) -> Vec<(String, String)> {
    let mut metas = vec![("title".to_string(), item.title.clone())];
    if item.uri.contains("://") {
        metas.push(("url".into(), item.uri.clone()));
        return metas;
    }
    let path = Path::new(&item.uri);
    if let Some(name) = path.file_name() {
        metas.push(("filename".into(), name.to_string_lossy().into_owned()));
    }
    let cache = shared.meta.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(meta) = cache.get(&item.uri) {
        let mut add = |key: &str, value: Option<String>| {
            if let Some(value) = value.filter(|v| !v.is_empty()) {
                metas.retain(|(k, _)| k != key);
                metas.push((key.to_string(), value));
            }
        };
        add("title", meta.title.clone());
        add("artist", meta.artist.clone());
        add("album", meta.album.clone());
        add("album_artist", meta.album_artist.clone());
        add("genre", meta.genre.clone());
        add("date", meta.date.clone());
        add("track_number", meta.track.map(|n| n.to_string()));
        add("disc_number", meta.disc.map(|n| n.to_string()));
        add("show_name", meta.show.clone());
        add("season", meta.season.map(|n| n.to_string()));
        add("episode", meta.episode.map(|n| n.to_string()));
        add("artwork_url", meta.artwork.as_deref().map(file_uri));
    }
    metas
}

fn status_of(state: State) -> Status {
    match state {
        State::Playing | State::Opening | State::Buffering => Status::Playing,
        State::Paused => Status::Paused,
        _ => Status::Stopped,
    }
}

/// VLC's volume units: 256 is 100%.
fn to_vlc_volume(percent: i32) -> i32 {
    (percent as f64 * 2.56).round() as i32
}

fn from_vlc_volume(volume: i32) -> i32 {
    (volume as f64 / 2.56).round() as i32
}

impl Host for AppHost {
    fn log(&self, extension: &str, level: Level, text: &str) {
        if matches!(level, Level::Warning | Level::Error) {
            eprintln!("revlc: extension {extension}: {text}");
        }
    }

    fn stopped(&self, _extension: &str) {}

    fn playing(&self) -> Option<Playing> {
        let session = self.session()?;
        let item = session.current_item()?;
        if status_of(session.engine.state()) == Status::Stopped {
            return None;
        }
        let length = session.engine.length();
        Some(Playing {
            uri: if item.uri.contains("://") { item.uri.clone() } else { file_uri(&item.uri) },
            name: item.title.clone(),
            duration: if length > 0 { length as f64 / 1000.0 } else { -1.0 },
            metas: metas(&session, &item),
        })
    }

    fn status(&self) -> Status {
        self.session().map_or(Status::Stopped, |s| status_of(s.engine.state()))
    }

    fn play(&self) {
        self.with(|s| {
            if status_of(s.engine.state()) != Status::Playing {
                let _ = toggle_pause_now(s);
            }
        })
    }

    fn toggle_pause(&self) {
        self.with(|s| {
            let _ = toggle_pause_now(s);
        })
    }

    fn stop(&self) {
        self.with(|s| s.stop())
    }

    fn next(&self) {
        self.with(|s| {
            let _ = s.advance(false);
        })
    }

    fn previous(&self) {
        self.with(|s| {
            let _ = previous_now(s);
        })
    }

    fn volume(&self) -> i32 {
        self.with(|s| to_vlc_volume(s.chosen_volume.load(std::sync::atomic::Ordering::Relaxed)))
    }

    fn set_volume(&self, volume: i32) {
        if let Some(session) = self.session() {
            set_volume_now(&session, from_vlc_volume(volume));
        }
    }

    fn message(&self, text: &str) {
        self.with(|s| s.notice("osd", text.to_string()))
    }

    fn position(&self) -> Position {
        self.with(|s| Position { time: s.engine.time(), length: s.engine.length(), rate: s.engine.rate() })
    }

    fn seek(&self, ms: i64) {
        self.with(|s| {
            s.seeking(ms, "jump");
            s.engine.set_time(ms.max(0));
            s.emit_state();
        })
    }

    fn set_rate(&self, rate: f32) {
        self.with(|s| {
            s.engine.set_rate(rate);
            s.emit_state();
        })
    }

    fn queue(&self) -> Queue {
        self.with(|s| {
            let playlist = s.playlist();
            Queue {
                // As VLC: a local file by its file:// URL, as in playing().
                items: playlist
                    .items
                    .iter()
                    .map(|i| QueueItem { uri: if i.uri.contains("://") { i.uri.clone() } else { file_uri(&i.uri) }, name: i.title.clone() })
                    .collect(),
                current: playlist.current,
                modes: Modes { random: playlist.shuffle, loop_all: playlist.repeat == Repeat::All, repeat_one: playlist.repeat == Repeat::One },
            }
        })
    }

    fn set_modes(&self, modes: Modes) {
        self.with(|s| {
            s.change_playlist(|playlist| {
                if playlist.shuffle != modes.random {
                    playlist.set_shuffle(modes.random);
                }
                playlist.repeat = if modes.repeat_one { Repeat::One } else if modes.loop_all { Repeat::All } else { Repeat::Off };
            });
            s.emit_playlist();
        })
    }

    fn enqueue(&self, items: Vec<NewItem>, play: bool) -> Result<(), String> {
        let session = self.session().ok_or("there is no player window")?;
        let items = items
            .into_iter()
            .map(|new| {
                // A local file goes in the queue by its path, as when it is opened.
                let uri = file_uri_path(&new.uri).unwrap_or(new.uri);
                let mut item = Item::new(uri);
                if let Some(name) = new.name.filter(|n| !n.is_empty()) {
                    item.title = name;
                }
                item.options = new.options;
                item
            })
            .collect();
        session.add_items(items, play)
    }

    fn play_index(&self, index: usize) -> Result<(), String> {
        self.session().ok_or("there is no player window")?.play_index(index)
    }

    fn clear(&self) {
        self.with(playlist_clear_now)
    }

    fn add_subtitle(&self, location: &str) -> Result<(), String> {
        let session = self.session().ok_or("there is no player window")?;
        let uri = if location.contains("://") { location.to_string() } else { file_uri(location) };
        session.add_subtitle(uri)
    }

    fn dialog(&self, extension: &str, dialog: &DialogView) {
        let Some(shared) = self.shared.upgrade() else { return };
        let key = (extension.to_string(), dialog.id);
        let shown = {
            let mut dialogs = self.dialogs.lock().unwrap_or_else(|e| e.into_inner());
            // It stays in its window while that is open.
            let window = dialogs
                .get(&key)
                .map(|d| d.window.clone())
                .filter(|w| shared.session(w).is_some())
                .or_else(|| shared.target_session().map(|s| s.label.clone()))
                .unwrap_or_default();
            let shown = ShownDialog { window, extension: extension.to_string(), dialog: dialog.clone() };
            dialogs.insert(key, shown.clone());
            shown
        };
        if let Ok(value) = serde_json::to_value(shown) {
            self.ui.emit_json("extensions://dialog", value);
        }
    }

    fn dialog_deleted(&self, extension: &str, id: u64) {
        self.dialogs.lock().unwrap_or_else(|e| e.into_inner()).remove(&(extension.to_string(), id));
        if let Ok(value) = serde_json::to_value(DeletedDialog { extension: extension.to_string(), id }) {
            self.ui.emit_json("extensions://dialog-deleted", value);
        }
    }

    fn data_dir(&self) -> PathBuf {
        self.data.clone()
    }
}

/// Tells the extensions what happened in `core`'s player, if it is the
/// window they act on. `events` is one batch from [`crate::pump_events`].
pub fn player_events(core: &Session, events: &[EventKind], title_changed: bool) {
    let manager = &core.extensions;
    if !manager.any_running() || core.target_session().is_none_or(|s| s.label != core.label) {
        return;
    }
    if events.contains(&EventKind::MediaChanged) {
        manager.input_changed();
    }
    // VLC's input states, for playing_changed().
    let status = events.iter().rev().find_map(|e| match e {
        EventKind::Opening => Some(1),
        EventKind::Playing => Some(2),
        EventKind::Paused => Some(3),
        EventKind::Stopped | EventKind::EndReached => Some(4),
        EventKind::Error => Some(5),
        _ => None,
    });
    if let Some(status) = status {
        manager.playing_changed(status);
    }
    if title_changed || events.contains(&EventKind::Playing) {
        manager.meta_changed();
    }
}

#[tauri::command]
pub async fn extensions_list(player: Player) -> Result<Listing, String> {
    off_shared(player, |shared| shared.extensions.list()).await
}

/// Allows an extension to run, as the user was shown it (`hash`, from the
/// list), or takes that back.
#[tauri::command]
pub async fn extension_allow(player: Player, name: String, allowed: bool, hash: Option<String>) -> Res {
    off_shared(player, move |shared| shared.extensions.allow(&name, allowed, hash.as_deref())).await?
}

#[tauri::command]
pub async fn extension_set_active(player: Player, name: String, active: bool) -> Res {
    off_shared(player, move |shared| shared.extensions.set_active(&name, active)).await?
}

/// Runs a trigger-only extension once.
#[tauri::command]
pub async fn extension_trigger(player: Player, name: String) -> Res {
    off_shared(player, move |shared| shared.extensions.trigger(&name)).await?
}

#[tauri::command]
pub async fn extensions_menus(player: Player) -> Result<Vec<MenuGroup>, String> {
    off_shared(player, |shared| shared.extensions.menus()).await
}

#[tauri::command]
pub async fn extension_menu_item(player: Player, name: String, id: i64) -> Res {
    off_shared(player, move |shared| shared.extensions.trigger_menu(&name, id)).await?
}

/// What the user did in an extension's dialog.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum DialogInput {
    /// A button was pressed, with what each field holds.
    Pressed { button: u64, values: Vec<(u64, WidgetValue)> },
    Closed,
}

#[tauri::command]
pub async fn extension_dialog_event(player: Player, extension: String, dialog: u64, input: DialogInput) -> Res {
    let event = match input {
        DialogInput::Pressed { button, values } => DialogEvent::Pressed { dialog, button, values },
        DialogInput::Closed => DialogEvent::Closed { dialog },
    };
    off_shared(player, move |shared| shared.extensions.dialog_event(&extension, event)).await?
}

/// The extensions' dialogs that the calling window shows, for a window
/// that has just loaded.
#[tauri::command]
pub fn extensions_dialogs(player: Player) -> Result<Vec<ShownDialog>, String> {
    let label = player.core()?.label.clone();
    Ok(player.shared()?.extensions.dialogs_for(&label))
}

#[tauri::command]
pub async fn extensions_log(player: Player) -> Result<Vec<LogLine>, String> {
    off_shared(player, |shared| shared.extensions.log()).await
}

#[tauri::command]
pub async fn extensions_open_folder(player: Player) -> Res {
    off_shared(player, |shared| {
        let folder = shared.extensions.folder().to_path_buf();
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        // Explorer can't open a \\?\ path.
        open_externally(dunce::simplified(&folder));
        Ok(())
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_converts_between_percent_and_vlc_units() {
        assert_eq!((to_vlc_volume(100), to_vlc_volume(50), to_vlc_volume(200)), (256, 128, 512));
        assert_eq!((from_vlc_volume(256), from_vlc_volume(128), from_vlc_volume(512)), (100, 50, 200));
        assert_eq!(from_vlc_volume(to_vlc_volume(37)), 37);
    }

    #[test]
    fn extension_states_follow_the_player() {
        assert_eq!(status_of(State::Playing), Status::Playing);
        assert_eq!(status_of(State::Buffering), Status::Playing);
        assert_eq!(status_of(State::Paused), Status::Paused);
        assert_eq!(status_of(State::Idle), Status::Stopped);
    }
}
