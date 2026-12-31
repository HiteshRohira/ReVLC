//! Runs VLC-style extensions (see `extensions/`) against ReVLC's player.
//! Extensions act on the player window that menu actions go to: the one
//! that last had the focus. Their dialogs show in the window that was the
//! target when the dialog first appeared.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use serde::{Deserialize, Serialize};

use crate::extensions::{
    CatalogItem, Change, DialogEvent, DialogView, Event, Extension, HistoryEntry, Host, Info, Level, Listing,
    LogLine, Manager, MenuGroup, Modes, NewItem, NewLink, OpenLink, Owner, Playing, PlaylistEntry,
    PlaylistItem, Position, Queue, QueueItem, Site, Status, Switched, TorrentManager, View, WidgetValue,
};
use crate::history::{MergeEntry, Place};
use crate::links;
use crate::playlist::{Item, Repeat};
use crate::playlist_file::{file_uri, file_uri_path};
use crate::playlists::{Entry as SavedPlaylistItem, Saved as SavedPlaylist};
use crate::{off_shared, open_externally, playlist_clear_now, previous_now, set_volume_now, toggle_pause_now, EventKind, Player, Res, Session, Shared, State, UiEvents};

/// The extensions folder, inside the app's data folder.
pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("extensions")
}

/// The dialogs on show, by extension and id.
type Shown = Mutex<HashMap<(String, u64), ShownDialog>>;

/// A page an extension has in the sidebar, and its views, the last on show.
#[derive(Clone, Serialize)]
struct ShownPage {
    extension: String,
    page: u64,
    title: String,
    icon: String,
    views: Vec<ShownView>,
}

#[derive(Clone, Serialize)]
struct ShownView {
    id: u64,
    view: View,
}

/// A panel an extension has in one window's player.
#[derive(Clone, Serialize)]
struct ShownPanel {
    window: String,
    extension: String,
    panel: u64,
    title: String,
    icon: String,
    tip: String,
    view: View,
    /// Whether the extension opened it.
    open: bool,
}

/// Every page and panel, for a window that has just loaded. The windows
/// follow by making the same changes, in the order of `rev`.
#[derive(Clone, Default, Serialize)]
pub struct ShownState {
    rev: u64,
    pages: Vec<ShownPage>,
    panels: Vec<ShownPanel>,
}

/// A change as the windows are sent it. `window`: the one a panel is in.
#[derive(Serialize)]
struct ShownChange<'a> {
    rev: u64,
    extension: &'a str,
    window: &'a str,
    #[serde(flatten)]
    change: Change,
}

impl ShownState {
    fn page(&mut self, extension: &str, page: u64) -> Option<&mut ShownPage> {
        self.pages.iter_mut().find(|p| p.page == page && p.extension == extension)
    }

    fn view(&mut self, extension: &str, page: u64, id: u64) -> Option<&mut View> {
        self.page(extension, page)?.views.iter_mut().find(|v| v.id == id).map(|v| &mut v.view)
    }

    /// Makes `change`. Panels are those of `window`.
    fn apply(&mut self, extension: &str, window: &str, change: Change) {
        match change {
            Change::Page { page, title, icon } => {
                self.pages.push(ShownPage { extension: extension.into(), page, title, icon, views: Vec::new() });
                self.pages.sort_by(|a, b| (&a.extension, a.page).cmp(&(&b.extension, b.page)));
            }
            Change::PageGone { page } => self.pages.retain(|p| p.page != page || p.extension != extension),
            Change::Push { page, id, view } => {
                if let Some(p) = self.page(extension, page) {
                    p.views.push(ShownView { id, view });
                }
            }
            Change::Back { page, keep } => {
                if let Some(p) = self.page(extension, page) {
                    p.views.truncate(keep);
                }
            }
            Change::View { page, id, view } => {
                if let Some(v) = self.view(extension, page, id) {
                    *v = view;
                }
            }
            Change::Block { page, id, block } => {
                if let Some(v) = self.view(extension, page, id) {
                    match v.blocks.iter_mut().find(|b| b.id == block.id) {
                        Some(old) => *old = block,
                        None => v.blocks.push(block),
                    }
                }
            }
            Change::BlockGone { page, id, block } => {
                if let Some(v) = self.view(extension, page, id) {
                    v.blocks.retain(|b| b.id != block);
                }
            }
            Change::Panel { panel, title, icon, tip, view } => {
                // In one window at a time: the last it was shown in.
                let open = self.panels.iter().any(|p| p.panel == panel && p.extension == extension && p.window == window && p.open);
                self.panels.retain(|p| p.panel != panel || p.extension != extension);
                self.panels.push(ShownPanel { window: window.into(), extension: extension.into(), panel, title, icon, tip, view, open });
                self.panels.sort_by(|a, b| (&a.extension, a.panel).cmp(&(&b.extension, b.panel)));
            }
            Change::PanelGone { panel } => self.panels.retain(|p| p.panel != panel || p.extension != extension),
            Change::PanelOpen { panel, open } => {
                if let Some(p) = self.panels.iter_mut().find(|p| p.panel == panel && p.extension == extension) {
                    p.open = open;
                }
            }
        }
    }
}

/// The player window extensions act on: the one in front if something is
/// open in it, otherwise the one used last where something is, or the one in
/// front if nothing is open anywhere. An extension the user uses in the
/// window in front with nothing open in it acts there meanwhile.
#[derive(Default)]
struct ActsOn {
    windows: Mutex<ActedOn>,
}

/// Windows by their labels.
#[derive(Default)]
struct ActedOn {
    /// The one they were last told of.
    told: Option<String>,
    /// The one where the user used an extension, with nothing open in it.
    used: Option<String>,
    /// The ones that extensions stay with, by the extension's name.
    stays: HashMap<String, String>,
}

impl ActsOn {
    fn windows(&self) -> MutexGuard<'_, ActedOn> {
        self.windows.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn session(&self, shared: &Shared) -> Option<Arc<Session>> {
        let front = shared.target_session();
        let used = self.windows().used.clone();
        if front.as_ref().is_some_and(|s| Self::has_open(s) || used.as_ref() == Some(&s.label)) {
            return front;
        }
        shared.sessions().into_iter().rev().find(|s| !s.is_closing() && Self::has_open(s)).or(front)
    }

    /// The window `extension` stays with, while that's open.
    fn stays(&self, shared: &Shared, extension: &str) -> Option<Arc<Session>> {
        let label = self.windows().stays.get(extension).cloned()?;
        shared.session(&label).filter(|s| !s.is_closing())
    }

    /// The window that `extension` acts on.
    fn session_of(&self, shared: &Shared, extension: &str) -> Option<Arc<Session>> {
        self.stays(shared, extension).or_else(|| self.session(shared))
    }

    /// Whether something is open in a window, or a link of an extension's
    /// that didn't play waits there for another.
    fn has_open(session: &Session) -> bool {
        session.has_open() || session.failed_link().as_ref().is_some_and(|f| f.link)
    }

    /// Notes which window it is now. True if it was another.
    fn moved(&self, shared: &Shared) -> bool {
        // Once something is open there, it's a window like any other.
        let used = self.windows().used.clone();
        if used.and_then(|label| shared.session(&label)).is_some_and(|s| Self::has_open(&s)) {
            self.windows().used = None;
        }
        let Some(now) = self.session(shared).map(|s| s.label.clone()) else { return false };
        self.windows().told.replace(now.clone()).is_some_and(|before| before != now)
    }
}

/// The app's extensions: the manager, and what they show.
pub struct Extensions {
    acts_on: Arc<ActsOn>,
    manager: Arc<Manager>,
    dialogs: Arc<Shown>,
    shown: Arc<Mutex<ShownState>>,
    torrents: Arc<TorrentManager>,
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
        let shown = Arc::new(Mutex::new(ShownState::default()));
        let torrents = Arc::new(TorrentManager::new(folder(data_dir).join("data").join("torrents")));
        let (of, seen) = (shared.clone(), Arc::new(Mutex::new(HashMap::new())));
        torrents.on_dry(move |hash, file_idx| {
            let (of, seen, hash) = (of.clone(), seen.clone(), hash.to_string());
            // Not where the streams come from: asking a player can take a moment.
            tauri::async_runtime::spawn_blocking(move || fail_dry(&of, &seen, &hash, file_idx));
        });
        let acts_on = Arc::new(ActsOn::default());
        let host = Arc::new(AppHost {
            acts_on: acts_on.clone(),
            shared,
            ui: ui.clone(),
            data: folder(data_dir).join("data"),
            dialogs: dialogs.clone(),
            shown: shown.clone(),
            torrents: torrents.clone(),
            extension: None,
        });
        let manager = Manager::new(folder(data_dir), data_dir.join("extensions.json"), host, Site::new(data_dir.join("addons-catalog.json")), move || ui.emit_json("extensions://changed", serde_json::Value::Null));
        Self { acts_on, manager, dialogs, shown, torrents }
    }

    /// Stops every running extension, as ReVLC quits.
    pub fn end_add_ons(&self) {
        self.manager.shutdown();
    }

    /// Shuts down the lazy torrent session, if started. After [`Self::end_add_ons`].
    pub fn end_torrents(&self) {
        self.torrents.shutdown();
    }

    /// ReVLC didn't quit after all: the extensions that were on start again.
    pub fn go_on(&self) {
        self.torrents.go_on();
        self.manager.go_on();
    }

    /// The player window they act on, but for those that stay with one.
    pub fn window(&self, shared: &Shared) -> Option<Arc<Session>> {
        self.acts_on.session(shared)
    }

    /// The running extensions that act on the window of `core`, and whether
    /// each stays with it.
    fn acting_on(&self, core: &Session) -> Vec<(Arc<Extension>, bool)> {
        let here = self.window(core).is_some_and(|s| s.label == core.label);
        self.manager
            .each_running()
            .into_iter()
            .filter_map(|(name, extension)| match self.acts_on.stays(core, &name) {
                Some(window) => (window.label == core.label).then_some((extension, true)),
                None => here.then_some((extension, false)),
            })
            .collect()
    }

    /// The extensions whose window has closed stay with the one in front
    /// from now on, which they're told.
    fn leave_closed(&self, shared: &Shared) {
        let Some(front) = shared.target_session() else { return };
        for (name, extension) in self.manager.each_running() {
            if self.acts_on.windows().stays.contains_key(&name) && self.acts_on.stays(shared, &name).is_none() {
                self.acts_on.windows().stays.insert(name, front.label.clone());
                extension.input_changed();
                extension.playing_changed(input_state(front.engine.state()));
            }
        }
    }

    /// Another window is in front, or one has closed. `before`: the one that
    /// was in front, or has closed. True if they act on another one now,
    /// which they're told.
    pub fn windows_changed(&self, shared: &Shared, before: Option<String>) -> bool {
        let front = shared.target_session().map(|s| s.label.clone());
        {
            let mut windows = self.acts_on.windows();
            if windows.used != front {
                windows.used = None;
            }
            if windows.told.is_none() {
                windows.told = before;
            }
        }
        self.leave_closed(shared);
        self.follow(shared)
    }

    /// Tells the extensions if they act on another window now: something else
    /// is playing, and it may be playing or not.
    fn follow(&self, shared: &Shared) -> bool {
        let moved = self.acts_on.moved(shared);
        if moved && let Some(session) = self.window(shared) {
            for (extension, _) in self.acting_on(&session).iter().filter(|(_, stays)| !stays) {
                extension.input_changed();
                extension.playing_changed(input_state(session.engine.state()));
            }
        }
        moved
    }

    /// The user is about to use an extension in window `label`: it's meant
    /// for that one, though it may have nothing open.
    pub fn used_in(&self, shared: &Shared, label: Option<String>) {
        if label.is_some() {
            {
                let mut windows = self.acts_on.windows();
                if windows.told.is_none() {
                    windows.told = shared.target_session().map(|s| s.label.clone());
                }
                windows.used = label;
            }
            self.follow(shared);
        }
    }

    /// `extension` as it's running now, to see later if it still is.
    pub fn owner(&self, extension: &str) -> Owner {
        self.torrents.owner(extension)
    }

    pub fn is_on(&self, owner: &Owner) -> bool {
        self.torrents.is_on(owner)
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

#[derive(Clone)]
struct AppHost {
    acts_on: Arc<ActsOn>,
    shared: Weak<Shared>,
    ui: Arc<dyn UiEvents>,
    data: PathBuf,
    dialogs: Arc<Shown>,
    shown: Arc<Mutex<ShownState>>,
    torrents: Arc<TorrentManager>,
    /// The extension it's for, once there's one.
    extension: Option<String>,
}

impl AppHost {
    /// The player window the extension acts on.
    fn session(&self) -> Option<Arc<Session>> {
        let shared = self.shared.upgrade()?;
        self.acts_on.session_of(&shared, self.extension.as_deref().unwrap_or_default())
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

/// VLC's input states, for playing_changed().
fn input_state(state: State) -> i32 {
    match state {
        State::Opening => 1,
        State::Playing | State::Buffering => 2,
        State::Paused => 3,
        State::Error => 5,
        _ => 4,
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
    fn for_extension(&self, extension: &str) -> Option<Arc<dyn Host>> {
        // One that starts stays with no window yet, whatever it did before.
        self.acts_on.windows().stays.remove(extension);
        Some(Arc::new(Self { extension: Some(extension.into()), ..self.clone() }))
    }

    fn stay(&self, on: bool) {
        let Some(extension) = self.extension.clone() else { return };
        let window = self.session().filter(|_| on).map(|s| s.label.clone());
        let mut windows = self.acts_on.windows();
        match window {
            Some(label) => windows.stays.insert(extension, label),
            None => windows.stays.remove(&extension),
        };
    }

    fn log(&self, extension: &str, level: Level, text: &str) {
        if matches!(level, Level::Warning | Level::Error) {
            eprintln!("revlc: extension {extension}: {text}");
        }
    }

    fn stopped(&self, extension: &str) {
        self.torrents.stopped(extension);
    }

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
                .or_else(|| self.session().map(|s| s.label.clone()))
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

    fn shown(&self, extension: &str, change: Change) {
        let window = self.session().map(|s| s.label.clone()).unwrap_or_default();
        // Sent under the lock, so the windows get changes in order.
        let mut state = self.shown.lock().unwrap_or_else(|e| e.into_inner());
        state.rev += 1;
        if let Some(shared) = self.shared.upgrade() {
            state.panels.retain(|p| shared.session(&p.window).is_some());
        }
        if let Ok(value) = serde_json::to_value(ShownChange { rev: state.rev, extension, window: &window, change: change.clone() }) {
            self.ui.emit_json("extensions://shown", value);
        }
        state.apply(extension, &window, change);
    }

    fn shown_gone(&self, extension: &str) {
        let dialogs: Vec<u64> = self.dialogs.lock().unwrap_or_else(|e| e.into_inner()).keys().filter(|(of, _)| of == extension).map(|(_, id)| *id).collect();
        for id in dialogs {
            self.dialog_deleted(extension, id);
        }
        let mut state = self.shown.lock().unwrap_or_else(|e| e.into_inner());
        let had = state.pages.len() + state.panels.len();
        state.pages.retain(|p| p.extension != extension);
        state.panels.retain(|p| p.extension != extension);
        if state.pages.len() + state.panels.len() < had {
            state.rev += 1;
            self.ui.emit_json("extensions://shown", serde_json::json!({ "rev": state.rev, "extension": extension, "window": "", "do": "gone" }));
        }
    }

    fn notify(&self, text: &str, error: bool) {
        self.with(|s| s.notice(if error { "error" } else { "info" }, text.to_string()))
    }

    fn browse(&self, url: &str) {
        open_externally(url);
    }

    fn play_link(&self, extension: &str, link: NewLink, play: bool) -> Result<(), String> {
        links::play(&*self.session().ok_or("there is no player window")?, extension, link, play)
    }

    fn line_up(&self, extension: &str, after: &str, link: NewLink) -> bool {
        self.with(|s| links::line_up(s, extension, after, link))
    }

    fn left_elsewhere(&self, extension: &str, places: HashMap<String, Place>) {
        if let Some(shared) = self.shared.upgrade() {
            links::left_elsewhere(&shared, extension, places);
        }
    }

    fn link(&self, extension: &str) -> Option<OpenLink> {
        let session = self.session()?;
        let url = session.current_uri()?;
        let link = session.links.of(&url).filter(|l| l.extension == extension)?;
        let failed = session.failed_link().as_ref().is_some_and(|f| f.uri == url);
        Some(OpenLink { url, title: link.title, id: link.id, data: link.data, failed })
    }

    fn switch_link(&self, extension: &str, link: NewLink, done: Switched) {
        match self.session() {
            Some(session) => links::switch(session, extension, link, done),
            None => done(Err("there is no player window".into())),
        }
    }

    fn history(&self) -> Vec<HistoryEntry> {
        let Some(shared) = self.shared.upgrade() else { return Vec::new() };
        let history = shared.history.lock().unwrap_or_else(|e| e.into_inner());
        history
            .entries()
            .iter()
            .map(|e| HistoryEntry {
                uri: e.uri.clone(),
                title: e.title.clone(),
                position: e.position as f64 / 1000.0,
                length: e.length as f64 / 1000.0,
                updated: e.updated,
                finished: e.finished,
            })
            .collect()
    }

    fn merge_history(&self, entries: Vec<HistoryEntry>) -> Result<usize, String> {
        let shared = self.shared.upgrade().ok_or("app state unavailable")?;
        let incoming: Vec<MergeEntry> = entries
            .into_iter()
            .map(|e| MergeEntry {
                uri: e.uri,
                title: e.title,
                position: e.position,
                length: e.length,
                updated: e.updated,
                finished: e.finished,
            })
            .collect();
        let merged = {
            let mut history = shared.history.lock().unwrap_or_else(|e| e.into_inner());
            history.merge_entries(&incoming)
        };
        if merged > 0 {
            shared.write_history(true)?;
            shared.emit("history://changed", ());
        }
        Ok(merged)
    }

    fn playlists(&self) -> Vec<PlaylistEntry> {
        let Some(shared) = self.shared.upgrade() else { return Vec::new() };
        let lists = shared.playlists();
        lists
            .lists
            .iter()
            .map(|l| PlaylistEntry {
                id: l.id.clone(),
                name: l.name.clone(),
                updated: l.updated,
                items: l
                    .items
                    .iter()
                    .map(|it| PlaylistItem { uri: it.uri.clone(), title: it.title.clone() })
                    .collect(),
            })
            .collect()
    }

    fn merge_playlists(&self, lists: Vec<PlaylistEntry>) -> Result<usize, String> {
        let shared = self.shared.upgrade().ok_or("app state unavailable")?;
        let incoming: Vec<SavedPlaylist> = lists
            .into_iter()
            .map(|l| SavedPlaylist {
                id: l.id,
                name: l.name,
                updated: l.updated,
                items: l
                    .items
                    .into_iter()
                    .map(|it| SavedPlaylistItem { uri: it.uri, title: it.title, options: Vec::new() })
                    .collect(),
            })
            .collect();
        let merged = shared.playlists().merge_lists(&incoming)?;
        if merged > 0 {
            shared.emit("playlists://changed", ());
        }
        Ok(merged)
    }

    fn open_path(&self, path: &str) -> Result<(), String> {
        let target = Path::new(path);
        if !target.exists() {
            return Err("that path does not exist".into());
        }
        open_externally(dunce::simplified(target));
        Ok(())
    }

    fn add_library_folder(&self, path: &str) -> Result<(), String> {
        let target = Path::new(path);
        if !target.is_dir() {
            return Err("that folder does not exist".into());
        }
        let shared = self.shared.upgrade().ok_or("app state unavailable")?;
        shared.library().add(path)?;
        shared.emit("library://folders-changed", ());
        Ok(())
    }

    fn forget_links(&self, extension: &str) {
        if let Some(shared) = self.shared.upgrade() {
            shared.links.forget_all_of(extension);
        }
    }

    fn torrent_manager(&self) -> Option<Arc<TorrentManager>> {
        Some(self.torrents.clone())
    }
}

/// Has the players fail that are at the end of what's there of a download
/// that isn't going on. libVLC would wait for ever, or look for something it
/// can play anywhere else in the file. One that isn't there yet plays on:
/// `seen` is where each player was the last time.
fn fail_dry(shared: &Weak<Shared>, seen: &Mutex<HashMap<String, (u64, i64)>>, hash: &str, file_idx: usize) {
    let Some(shared) = shared.upgrade() else { return };
    for session in shared.sessions() {
        if !session.current_uri().is_some_and(|uri| crate::extensions::torrent::is_stream_of(&uri, hash, file_idx)) || session.engine.state() == State::Paused {
            continue;
        }
        let now = (session.engine.generation(), session.engine.time());
        let before = seen.lock().unwrap_or_else(|e| e.into_inner()).insert(session.label.clone(), now);
        if (now.1 <= 0 || before == Some(now)) && session.active_playback.load(Ordering::Acquire) {
            session.engine.fail();
        }
    }
}

/// Whether the link `uri` is from an extension that offers another when it
/// doesn't play.
pub fn minds(core: &Session, uri: &str) -> bool {
    core.links.of(uri).is_some_and(|link| core.extensions.minds_links(&link.extension))
}

/// The link that's open in `core` didn't play: tells its extension, now and
/// again once it's known why.
pub fn link_failed(core: &Arc<Session>) {
    let Some(item) = core.current_item() else { return };
    let Some(extension) = core.links.of(&item.uri).map(|l| l.extension) else { return };
    // An extension acts on one window, and looks at this one once it's that
    // (its input_changed() is called).
    let tell = |core: &Session, extension: &str, why| {
        if core.extensions.acts_on.session_of(core, extension).is_some_and(|s| s.label == core.label) {
            core.extensions.link_failed(extension, why);
        }
    };
    tell(core, &extension, None);
    let core = core.clone();
    tauri::async_runtime::spawn(async move {
        let Some(why) = links::failure(&item).await else { return };
        {
            let mut failed = core.failed_link();
            let Some(failed) = failed.as_mut().filter(|f| f.uri == item.uri) else { return };
            failed.why = Some(why.clone());
        }
        core.emit_state();
        tell(&core, &extension, Some(why));
    });
}

/// Tells the extensions that act on `core`'s window about another speed.
pub fn rate_changed(core: &Session) {
    let state = core.engine.state();
    if status_of(state) != Status::Stopped {
        core.extensions.acting_on(core).iter().for_each(|(e, _)| e.playing_changed(input_state(state)));
    }
}

/// Tells the extensions what happened in `core`'s player, if it is the
/// window they act on. `events` is one batch from [`crate::pump_events`].
pub fn player_events(core: &Session, events: &[EventKind], title_changed: bool) {
    let manager = &core.extensions;
    if !manager.any_running() {
        return;
    }
    // Something was opened or stopped here, so that they act on another.
    let moved = manager.follow(core);
    let acting = manager.acting_on(core);
    // Those that moved here were told what's open just now.
    let to_tell = || acting.iter().filter(|(_, stays)| *stays || !moved).map(|(e, _)| e);
    if events.contains(&EventKind::MediaChanged) {
        to_tell().for_each(|e| e.input_changed());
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
        to_tell().for_each(|e| e.playing_changed(status));
    }
    if title_changed || events.contains(&EventKind::Playing) {
        acting.iter().for_each(|(e, _)| e.meta_changed());
    }
}

/// The extension that each of `uris` is a link of, by the name it goes by.
#[tauri::command]
pub async fn link_extensions(player: Player, uris: Vec<String>) -> Result<Vec<Option<String>>, String> {
    off_shared(player, move |core| {
        let found: Vec<_> = uris.iter().map(|uri| core.links.of(uri)).collect();
        if found.iter().all(Option::is_none) {
            return vec![None; found.len()];
        }
        found.into_iter().map(|link| link.map(|link| core.extensions.manager.title_of(&link.extension))).collect()
    })
    .await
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

/// The label of the player window a command came from.
fn label(player: &Player) -> Option<String> {
    player.core().ok().map(|session| session.label.clone())
}

/// Runs a trigger-only extension once.
#[tauri::command]
pub async fn extension_trigger(player: Player, name: String) -> Res {
    let window = label(&player);
    off_shared(player, move |shared| {
        shared.extensions.used_in(shared, window);
        shared.extensions.trigger(&name)
    })
    .await?
}

#[tauri::command]
pub async fn extensions_menus(player: Player) -> Result<Vec<MenuGroup>, String> {
    off_shared(player, |shared| shared.extensions.menus()).await
}

#[tauri::command]
pub async fn extension_menu_item(player: Player, name: String, id: i64) -> Res {
    let window = label(&player);
    off_shared(player, move |shared| {
        shared.extensions.used_in(shared, window);
        shared.extensions.trigger_menu(&name, id)
    })
    .await?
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
    let window = label(&player);
    off_shared(player, move |shared| {
        shared.extensions.used_in(shared, window);
        shared.extensions.dialog_event(&extension, event)
    })
    .await?
}

/// The extensions' dialogs that the calling window shows, for a window
/// that has just loaded.
#[tauri::command]
pub fn extensions_dialogs(player: Player) -> Result<Vec<ShownDialog>, String> {
    let label = player.core()?.label.clone();
    Ok(player.shared()?.extensions.dialogs_for(&label))
}

/// The pages and panels extensions show, for a window that has just loaded.
#[tauri::command]
pub async fn extensions_shown(player: Player) -> Result<ShownState, String> {
    off_shared(player, |shared| shared.extensions.shown.lock().unwrap_or_else(|e| e.into_inner()).clone()).await
}

/// The user did something in an extension's page or panel.
#[tauri::command]
pub async fn extension_used(player: Player, extension: String, event: Event) -> Res {
    let window = label(&player);
    off_shared(player, move |shared| {
        shared.extensions.used_in(shared, window);
        shared.extensions.used(&extension, event)
    })
    .await?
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

#[tauri::command]
pub async fn extensions_catalog(player: Player) -> Result<Vec<CatalogItem>, String> {
    off_shared(player, |shared| shared.extensions.catalog()).await
}

#[tauri::command]
pub async fn extension_install_bundled(player: Player, id: String) -> Result<Info, String> {
    off_shared(player, move |shared| shared.extensions.install_bundled(&id)).await?
}

#[tauri::command]
pub async fn extension_install_url(player: Player, url: String) -> Result<Info, String> {
    let fetched = crate::web::ask(crate::web::Request { url: url.clone(), ..Default::default() }, crate::extensions::MAX_INSTALL_BYTES).await;
    off_shared(player, move |shared| match fetched {
        Ok(bytes) => shared.extensions.install_url_bytes(&url, &bytes),
        Err(failure) => Err(shared.extensions.not_fetched(&url, &failure)),
    })
    .await?
}

#[tauri::command]
pub async fn extension_install_file(player: Player, path: String) -> Result<Info, String> {
    off_shared(player, move |shared| shared.extensions.install_file(Path::new(&path))).await?
}

#[tauri::command]
pub async fn extension_uninstall(player: Player, name: String, data: bool) -> Res {
    off_shared(player, move |shared| shared.extensions.uninstall(&name, data)).await?
}

/// Opens the Add-ons page in the player window that last had the focus: for
/// Settings in a window of its own.
#[tauri::command]
pub async fn open_addons(app: tauri::AppHandle) -> Res {
    crate::show_in_player(&app, "ui://open-addons").map_err(|e| e.to_string())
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

    /// One that stays, as Watch Party does in a room, and one that doesn't.
    #[test]
    fn an_extension_stays_with_its_window_until_that_closes() {
        use crate::engine::mock::MockEngine;
        use crate::tests::{test_shared, test_window};
        let (shared, _, _, dir) = test_shared("stays");
        let play = |name: &str| {
            let session = test_window(&shared, Arc::new(MockEngine::default()));
            session.add(vec![dir.join(name).to_string_lossy().into_owned()], true).unwrap();
            session
        };
        let focus = |session: &Session| {
            shared.registry().windows.focus(&session.label);
            shared.extensions.windows_changed(&shared, None);
        };
        let a = play("a.mp4");
        focus(&a);
        for name in ["stays", "follows"] {
            let source = format!(
                r#"function descriptor() return {{ title = "{name}", capabilities = {{ "input-listener", "playing-listener" }} }} end
                function activate() if "{name}" == "stays" then revlc.stay(true) end end
                function deactivate() end
                local function say(what) vlc.msg.info(what .. " " .. (vlc.input.item():uri():match("[^/]+$"))) end
                function input_changed() say("opened") end
                function playing_changed() say("now " .. vlc.playlist.status()) end"#
            );
            let info = shared.extensions.install_bytes(&format!("{name}.lua"), source.as_bytes()).unwrap();
            shared.extensions.allow(&info.name, true, Some(&info.hash)).unwrap();
            shared.extensions.set_active(&info.name, true).unwrap();
        }
        let mut seen = 0;
        // What each was told since the last time, once there's nothing more.
        let mut told = |count: usize| {
            let lines = || -> Vec<String> { shared.extensions.log().iter().map(|l| format!("{} {}", l.extension.trim_end_matches(".lua"), l.text)).collect() };
            for _ in 0..500 {
                if lines().len() >= seen + count {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
            let mut new = lines().split_off(seen);
            seen += new.len();
            new.sort();
            new
        };
        assert!(told(0).is_empty());

        // Another window opens something and comes to the front.
        let b = play("b.mp4");
        focus(&b);
        assert_eq!(told(2), ["follows now playing b.mp4", "follows opened b.mp4"]);
        player_events(&b, &[EventKind::Paused], false);
        assert_eq!(told(1), ["follows now playing b.mp4"]);
        // What happens in its own window it's still told, a speed too.
        player_events(&a, &[EventKind::Playing], false);
        assert_eq!(told(1), ["stays now playing a.mp4"]);
        rate_changed(&a);
        assert_eq!(told(1), ["stays now playing a.mp4"]);
        // The next one there is its own as well.
        a.add(vec![dir.join("a2.mp4").to_string_lossy().into_owned()], true).unwrap();
        player_events(&a, &[EventKind::MediaChanged], false);
        assert_eq!(told(1), ["stays opened a2.mp4"]);

        // Its window closes: it goes to the one in front, and stays there.
        crate::leave_roster(&shared, &a.label);
        assert_eq!(told(2), ["stays now playing b.mp4", "stays opened b.mp4"]);
        let c = play("c.mp4");
        focus(&c);
        assert_eq!(told(2), ["follows now playing c.mp4", "follows opened c.mp4"]);
        shared.extensions.end_add_ons();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
