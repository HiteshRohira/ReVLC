//! What the app uses to run extensions: which are in the extensions folder,
//! which the user allowed, and which are running.
//!
//! Nothing runs unasked. An extension's code runs only once the user has
//! allowed it, and only the version of the file they allowed: a file that
//! changes afterwards has to be allowed again. (Reading the list does run
//! each script's top level and `descriptor()`, so that the list can show
//! titles, with Lua's string, table and maths functions but no files or
//! programs.) An allowed extension runs with
//! the user's rights, as in VLC: it can read and write files and start
//! programs.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::history::Place;

use super::catalog::{self, CatalogItem};
use super::{
    describe, scan, Change, DialogEvent, DialogView, Event, Extension, HistoryEntry, Host, Level,
    Modes, NewItem, NewLink, OpenLink, Playing, PlaylistEntry, Position, Queue, Status, Switched,
    TorrentManager,
};

/// How long to wait for a busy extension's menu before showing it as busy.
const MENU_WAIT: Duration = Duration::from_secs(3);
/// How long turning an extension off waits for its `deactivate()`.
const DEACTIVATE_WAIT: Duration = Duration::from_secs(5);
/// How long quitting waits for every extension's `deactivate()`.
const QUIT_WAIT: Duration = Duration::from_secs(2);
/// How many log lines are kept, for every extension together.
const LOG_LINES: usize = 300;

/// What is remembered between launches, in `extensions.json`.
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    /// The extensions the user allowed, with the SHA-256 of the file they allowed.
    #[serde(default)]
    allowed: BTreeMap<String, String>,
    /// The extensions that were on, to start again at launch.
    #[serde(default)]
    active: Vec<String>,
}

/// One extension, for the list in Settings.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    /// The file name, which identifies it.
    pub name: String,
    pub title: String,
    pub version: Option<String>,
    pub author: Option<String>,
    pub description: Option<String>,
    pub shortdesc: Option<String>,
    pub url: Option<String>,
    /// Runs once each time it is chosen, rather than being turned on.
    pub trigger: bool,
    pub allowed: bool,
    /// Allowed once, but the file has changed since.
    pub changed: bool,
    pub active: bool,
    /// Why it last failed or was stopped.
    pub error: Option<String>,
    /// What the user still has to do before it works, while it is on.
    pub setup: Option<String>,
    /// The SHA-256 of the file as listed, which allowing it must name, so
    /// the user allows the version they were shown.
    pub hash: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Failed {
    pub file: String,
    pub error: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Listing {
    pub folder: String,
    pub extensions: Vec<Info>,
    /// The `.lua` files that could not be read as an extension.
    pub failed: Vec<Failed>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LogLine {
    pub extension: String,
    pub level: Level,
    pub text: String,
}

/// One allowed extension in the Extensions menu.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuGroup {
    pub name: String,
    pub title: String,
    /// Runs once when chosen, rather than being turned on and off.
    pub trigger: bool,
    pub active: bool,
    /// The entries of its `menu()`, while it is on: id and label.
    pub entries: Vec<(i64, String)>,
    /// Why there are no entries: it is busy, or its menu() failed.
    pub error: Option<String>,
}

#[derive(Default)]
struct Inner {
    saved: Saved,
    /// The last scan of the folder, by file name.
    found: BTreeMap<String, super::Descriptor>,
    failed: Vec<(String, String)>,
    running: HashMap<String, Arc<Extension>>,
    /// Extensions turned off whose thread hadn't ended in time (a long call
    /// into C, such as a web request): not started again until it has.
    stopping: HashMap<String, Arc<Extension>>,
    errors: HashMap<String, String>,
    /// What each running extension says is left to set up.
    setups: HashMap<String, String>,
    log: VecDeque<LogLine>,
    /// Set while quitting: extensions ending then stay on for next time.
    closing: bool,
}

pub struct Manager {
    folder: PathBuf,
    state_file: PathBuf,
    host: Arc<dyn Host>,
    /// Tells the UI the list or a menu changed.
    changed: Box<dyn Fn() + Send + Sync>,
    me: Weak<Manager>,
    /// Held while turning an extension on or off, so two changes to one
    /// can't interleave. Never taken by anything an extension's thread
    /// does, so it can be held while waiting for one.
    changes: Mutex<()>,
    inner: Mutex<Inner>,
}

/// Maximum `.lua` file size accepted by add-on install commands (2 MiB).
const MAX_INSTALL_BYTES: usize = 2 << 20;

/// Only a `.lua` file directly in the extensions folder can be named.
fn checked_name(name: &str) -> Result<&str, String> {
    let plain = Path::new(name).file_name().is_some_and(|n| n == name) && !name.contains(['/', '\\']);
    if plain && name.to_ascii_lowercase().ends_with(".lua") { Ok(name) } else { Err(format!("“{name}” is not an extension file")) }
}

/// Turns a raw filename or title into a safe `.lua` file name.
fn safe_lua_filename(raw: &str) -> Option<String> {
    let stem = raw
        .trim()
        .strip_suffix(".lua")
        .or_else(|| raw.trim().strip_suffix(".LUA"))
        .unwrap_or(raw.trim());
    let mut clean = String::with_capacity(stem.len());
    for ch in stem.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            clean.push(ch);
        } else if ch.is_whitespace() && !clean.ends_with('-') {
            clean.push('-');
        }
    }
    let clean = clean.trim_matches(['.', '-', '_']);
    if clean.is_empty() {
        return None;
    }
    let candidate = format!("{clean}.lua");
    checked_name(&candidate).ok().map(str::to_string)
}

/// Extracts a safe `.lua` file name from a web URL, if its path ends with one.
fn filename_from_url(url: &str) -> Option<String> {
    let without_query = url.split(['?', '#']).next()?;
    let last = without_query.rsplit('/').next()?;
    if last.to_ascii_lowercase().ends_with(".lua") {
        safe_lua_filename(last)
    } else {
        None
    }
}

impl Manager {
    /// Extensions are read from `folder`; what the user allowed is kept in
    /// `state_file`. `changed` is called whenever the list changes.
    pub fn new(folder: PathBuf, state_file: PathBuf, host: Arc<dyn Host>, changed: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        let saved = match crate::store::read_json::<Saved>(&state_file) {
            Ok(Some(saved)) => saved,
            // A damaged file is set aside: nothing is allowed until the user says so again.
            _ => Saved::default(),
        };
        Arc::new_cyclic(|me| Self {
            folder,
            state_file,
            host,
            changed: Box::new(changed),
            me: me.clone(),
            changes: Mutex::new(()),
            inner: Mutex::new(Inner { saved, ..Default::default() }),
        })
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save(&self, inner: &Inner) {
        if let Err(e) = crate::store::write_json(&self.state_file, &inner.saved, true) {
            eprintln!("revlc: could not save the extensions' state: {e}");
        }
    }

    /// The host scripts see: the app's, plus the bookkeeping here.
    fn relay(&self) -> Arc<dyn Host> {
        Arc::new(Relay { manager: self.me.clone(), host: self.host.clone() })
    }

    /// Reads the folder again.
    fn refresh(&self) {
        let found = scan(&self.folder);
        let mut inner = self.inner();
        inner.found = found.found.into_iter().map(|d| (d.name.clone(), d)).collect();
        inner.failed = found.failed;
    }

    /// Whether the user allowed this version of the extension's file: the
    /// bytes read into `descriptor`, which are the ones that run.
    fn is_allowed(inner: &Inner, descriptor: &super::Descriptor) -> bool {
        inner.saved.allowed.get(&descriptor.name).is_some_and(|allowed| *allowed == descriptor.hash)
    }

    /// Every extension in the folder, read again.
    pub fn list(&self) -> Listing {
        self.refresh();
        let inner = self.inner();
        let extensions = inner
            .found
            .values()
            .map(|d| Self::info_for(&inner, d))
            .collect();
        let failed = inner.failed.iter().map(|(file, error)| Failed { file: file.clone(), error: error.clone() }).collect();
        Listing { folder: self.folder.to_string_lossy().into_owned(), extensions, failed }
    }

    fn info_for(inner: &Inner, d: &super::Descriptor) -> Info {
        let allowed = Self::is_allowed(inner, d);
        let active = inner.running.get(&d.name).is_some_and(|e| e.is_alive());
        Info {
            name: d.name.clone(),
            title: d.title.clone(),
            version: d.version.clone(),
            author: d.author.clone(),
            description: d.description.clone(),
            shortdesc: d.shortdesc.clone(),
            url: d.url.clone(),
            trigger: d.capabilities.trigger,
            allowed,
            changed: !allowed && inner.saved.allowed.contains_key(&d.name),
            active,
            error: inner.errors.get(&d.name).cloned(),
            setup: inner.setups.get(&d.name).filter(|_| active).cloned(),
            hash: d.hash.clone(),
        }
    }

    /// Built-in catalog enriched with live installed/allowed/active status.
    pub fn catalog(&self) -> Vec<CatalogItem> {
        let listing = self.list();
        catalog::catalog_items(&listing)
    }

    /// Validates `bytes` as a Lua source extension and installs it as `file_name`.
    pub fn install_bytes(&self, file_name: &str, bytes: &[u8]) -> Result<Info, String> {
        let file_name = checked_name(file_name)?;
        if bytes.is_empty() {
            return Err("the add-on file is empty".into());
        }
        if bytes.len() > MAX_INSTALL_BYTES {
            return Err("the add-on file is too large (2 MB max)".into());
        }
        if bytes.first() == Some(&0x1b) {
            return Err("compiled Lua is not supported; the extension must be a .lua source file".into());
        }

        std::fs::create_dir_all(&self.folder).map_err(|e| format!("could not create extensions folder: {e}"))?;
        let tmp_name = format!(".install-{}-{}.lua.tmp", std::process::id(), uuid::Uuid::new_v4());
        let tmp_path = self.folder.join(tmp_name);
        std::fs::write(&tmp_path, bytes).map_err(|e| format!("could not write add-on file: {e}"))?;
        let desc = describe(&tmp_path);
        let desc = match desc {
            Ok(d) => d,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(format!("not a valid add-on: {e}"));
            }
        };

        let _changing = self.changes.lock().unwrap_or_else(|e| e.into_inner());
        let running = {
            let mut inner = self.inner();
            inner.running.remove(file_name)
        };
        if let Some(ext) = running {
            self.end(file_name, ext);
        }

        let target = self.folder.join(file_name);
        if let Err(e) = std::fs::rename(&tmp_path, &target) {
            // Fallback across devices / Windows overwrite edge cases.
            if let Err(w) = std::fs::write(&target, bytes) {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(format!("could not save add-on: {e} / {w}"));
            }
            let _ = std::fs::remove_file(&tmp_path);
        }

        let mut descriptor = desc;
        descriptor.path = target;
        descriptor.name = file_name.to_string();

        let info = {
            let mut inner = self.inner();
            inner.errors.remove(file_name);
            inner.failed.retain(|(f, _)| f != file_name);
            inner.found.insert(file_name.to_string(), descriptor.clone());
            Self::info_for(&inner, &descriptor)
        };
        (self.changed)();
        Ok(info)
    }

    /// Installs a bundled add-on from the built-in catalog by id or file name.
    pub fn install_bundled(&self, id: &str) -> Result<Info, String> {
        let spec = catalog::find_spec(id).ok_or_else(|| format!("unknown add-on “{id}”"))?;
        let source = catalog::bundled_source(&spec.file)
            .ok_or_else(|| format!("{} is not bundled in this build yet", spec.title))?;
        self.install_bytes(&spec.file, source.as_bytes())
    }

    /// Installs downloaded bytes fetched from `url`, deriving a safe `.lua` filename.
    pub fn install_url_bytes(&self, url: &str, bytes: &[u8]) -> Result<Info, String> {
        if bytes.is_empty() {
            return Err("downloaded file is empty".into());
        }
        if bytes.len() > MAX_INSTALL_BYTES {
            return Err("the add-on file is too large (2 MB max)".into());
        }
        if bytes.first() == Some(&0x1b) {
            return Err("compiled Lua is not supported; the extension must be a .lua source file".into());
        }
        let file_name = filename_from_url(url).or_else(|| {
            // Probe descriptor title in a temp file if the URL didn't end with .lua.
            let tmp = std::env::temp_dir().join(format!("revlc-probe-{}.lua", uuid::Uuid::new_v4()));
            std::fs::write(&tmp, bytes).ok()?;
            let title = describe(&tmp).ok().map(|d| d.title);
            let _ = std::fs::remove_file(&tmp);
            title.and_then(|t| safe_lua_filename(&t))
        }).ok_or_else(|| "could not determine a valid .lua file name for this URL".to_string())?;
        self.install_bytes(&file_name, bytes)
    }

    /// Installs a local `.lua` file by copying it into the extensions folder.
    pub fn install_file(&self, path: &Path) -> Result<Info, String> {
        if !path.is_file() {
            return Err("selected path is not a file".into());
        }
        let raw_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| "invalid file name".to_string())?;
        if !raw_name.to_ascii_lowercase().ends_with(".lua") {
            return Err("only .lua extension files can be installed".into());
        }
        let file_name = checked_name(raw_name)
            .map(str::to_string)
            .or_else(|_| safe_lua_filename(raw_name).ok_or_else(|| format!("“{raw_name}” is not a valid extension file name")))?;
        let meta = std::fs::metadata(path).map_err(|e| format!("could not read file: {e}"))?;
        if meta.len() as usize > MAX_INSTALL_BYTES {
            return Err("the add-on file is too large (2 MB max)".into());
        }
        let bytes = std::fs::read(path).map_err(|e| format!("could not read file: {e}"))?;
        self.install_bytes(&file_name, &bytes)
    }

    /// Stops, forgets permissions, and deletes an installed extension file.
    pub fn uninstall(&self, name: &str) -> Result<(), String> {
        let name = checked_name(name)?;
        let _changing = self.changes.lock().unwrap_or_else(|e| e.into_inner());
        let stopping = {
            let mut inner = self.inner();
            inner.saved.allowed.remove(name);
            inner.saved.active.retain(|n| n != name);
            inner.found.remove(name);
            inner.errors.remove(name);
            inner.failed.retain(|(f, _)| f != name);
            self.save(&inner);
            inner.running.remove(name)
        };
        if let Some(ext) = stopping {
            self.end(name, ext);
        }
        let path = self.folder.join(name);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("could not delete {name}: {e}")),
        }
        (self.changed)();
        Ok(())
    }

    /// The extension's descriptor, read from its file now.
    fn fresh(&self, name: &str) -> Result<super::Descriptor, String> {
        let descriptor = describe(&self.folder.join(checked_name(name)?))?;
        self.inner().found.insert(descriptor.name.clone(), descriptor.clone());
        Ok(descriptor)
    }

    /// Allows the extension to run, as its file is now, or takes that back
    /// (turning it off). Allowing names the file's hash as the user was
    /// shown it (`Info::hash`): a file that changed since isn't allowed.
    pub fn allow(&self, name: &str, allowed: bool, hash: Option<&str>) -> Result<(), String> {
        let _changing = self.changes.lock().unwrap_or_else(|e| e.into_inner());
        let descriptor = if allowed { Some(self.fresh(name)?) } else { None };
        let stopping = {
            let mut inner = self.inner();
            let stopping = if let Some(descriptor) = descriptor {
                if hash.is_some_and(|h| h != descriptor.hash) {
                    return Err(format!("{} has changed since it was listed. Look at it again before allowing it.", descriptor.title));
                }
                inner.saved.allowed.insert(name.to_string(), descriptor.hash);
                inner.errors.remove(name);
                None
            } else {
                inner.saved.allowed.remove(name);
                inner.saved.active.retain(|n| n != name);
                inner.running.remove(name)
            };
            self.save(&inner);
            stopping
        };
        if let Some(extension) = stopping {
            self.end(name, extension);
        }
        (self.changed)();
        Ok(())
    }

    /// Ends a running extension. One that doesn't end in time is stopped at
    /// its next instruction and kept in `stopping` until its thread ends.
    fn end(&self, name: &str, extension: Arc<Extension>) {
        if !extension.deactivate_within(DEACTIVATE_WAIT) {
            self.inner().stopping.insert(name.to_string(), extension);
        }
    }

    /// Turns an allowed extension on or off.
    pub fn set_active(&self, name: &str, active: bool) -> Result<(), String> {
        let _changing = self.changes.lock().unwrap_or_else(|e| e.into_inner());
        let result = if active { self.start(name) } else { self.stop(name) };
        (self.changed)();
        result
    }

    fn start(&self, name: &str) -> Result<(), String> {
        let descriptor = self.fresh(name)?;
        {
            let inner = self.inner();
            if !Self::is_allowed(&inner, &descriptor) {
                return Err(format!("{} needs your permission to run first, in Settings → Extensions", descriptor.title));
            }
            if descriptor.capabilities.trigger {
                return Err(format!("{} runs each time it is chosen from the Extensions menu", descriptor.title));
            }
            if inner.running.get(name).is_some_and(|e| e.is_alive()) {
                return Ok(());
            }
        }
        {
            let mut inner = self.inner();
            if inner.closing {
                return Err("ReVLC is quitting".into());
            }
            inner.stopping.retain(|_, e| e.is_alive());
            if inner.stopping.contains_key(name) {
                return Err(format!("{} is still stopping. Try again in a moment.", descriptor.title));
            }
        }
        // Not under the lock: activate() may call back into the host.
        match Extension::activate(&descriptor, self.relay()) {
            Ok(extension) => {
                let mut inner = self.inner();
                // ReVLC began quitting while it started: shutdown() has
                // ended the others already. It stays on for next time.
                if inner.closing {
                    drop(inner);
                    extension.deactivate_within(QUIT_WAIT);
                    return Ok(());
                }
                // It may have ended itself already (vlc.deactivate() in
                // activate()), before it could be found here to turn off.
                if !extension.is_alive() {
                    inner.saved.active.retain(|n| n != name);
                    self.save(&inner);
                    return Ok(());
                }
                inner.running.insert(name.to_string(), Arc::new(extension));
                inner.errors.remove(name);
                if !inner.saved.active.iter().any(|n| n == name) {
                    inner.saved.active.push(name.to_string());
                }
                self.save(&inner);
                Ok(())
            }
            Err(e) => {
                self.inner().errors.insert(name.to_string(), e.clone());
                Err(e)
            }
        }
    }

    fn stop(&self, name: &str) -> Result<(), String> {
        let extension = {
            let mut inner = self.inner();
            inner.saved.active.retain(|n| n != name);
            self.save(&inner);
            inner.running.remove(name)
        };
        if let Some(extension) = extension {
            self.end(name, extension);
        }
        Ok(())
    }

    /// Runs a trigger-only extension once. Waits for it.
    pub fn trigger(&self, name: &str) -> Result<(), String> {
        let descriptor = self.fresh(name)?;
        if !Self::is_allowed(&self.inner(), &descriptor) {
            return Err(format!("{} needs your permission to run first, in Settings → Extensions", descriptor.title));
        }
        if !descriptor.capabilities.trigger {
            return Err(format!("{} is turned on and off rather than run once", descriptor.title));
        }
        let result = super::trigger(&descriptor, self.relay());
        match &result {
            Ok(()) => self.inner().errors.remove(name),
            Err(e) => self.inner().errors.insert(name.to_string(), e.clone()),
        };
        result
    }

    /// The allowed extensions, with the menu entries of those that are on.
    pub fn menus(&self) -> Vec<MenuGroup> {
        if self.inner().found.is_empty() {
            self.refresh();
        }
        let groups: Vec<(super::Descriptor, Option<Arc<Extension>>)> = {
            let inner = self.inner();
            inner
                .found
                .values()
                .filter(|d| Self::is_allowed(&inner, d))
                .map(|d| (d.clone(), inner.running.get(&d.name).filter(|e| e.is_alive()).cloned()))
                .collect()
        };
        // Not under the lock: each menu() runs on its extension's thread.
        groups
            .into_iter()
            .map(|(d, running)| {
                let (entries, error) = match &running {
                    Some(extension) if d.capabilities.menu => match extension.menu_within(MENU_WAIT) {
                        Ok(entries) => (entries, None),
                        Err(e) => (Vec::new(), Some(e)),
                    },
                    _ => (Vec::new(), None),
                };
                MenuGroup { name: d.name, title: d.title, trigger: d.capabilities.trigger, active: running.is_some(), entries, error }
            })
            .collect()
    }

    /// What each extension calls itself, by its file's name.
    pub fn titles(&self) -> HashMap<String, String> {
        if self.inner().found.is_empty() {
            self.refresh();
        }
        self.inner().found.values().map(|d| (d.name.clone(), d.title.clone())).collect()
    }

    /// Whether any extension is on, so events need sending.
    pub fn any_running(&self) -> bool {
        !self.inner().running.is_empty()
    }

    fn running(&self, name: &str) -> Option<Arc<Extension>> {
        self.inner().running.get(name).cloned()
    }

    fn every_running(&self) -> Vec<Arc<Extension>> {
        self.inner().running.values().cloned().collect()
    }

    pub fn trigger_menu(&self, name: &str, id: i64) -> Result<(), String> {
        self.running(name).ok_or_else(|| format!("{name} is not on"))?.trigger_menu(id);
        Ok(())
    }

    pub fn dialog_event(&self, name: &str, event: DialogEvent) -> Result<(), String> {
        self.running(name).ok_or_else(|| format!("{name} is not on"))?.dialog_event(event);
        Ok(())
    }

    pub fn used(&self, name: &str, event: Event) -> Result<(), String> {
        self.running(name).ok_or_else(|| format!("{name} is not on"))?.used(event);
        Ok(())
    }

    /// Whether the extension is on and offers another link when one of its
    /// own doesn't play.
    pub fn minds_links(&self, name: &str) -> bool {
        let inner = self.inner();
        inner.running.get(name).is_some_and(|e| e.is_alive()) && inner.found.get(name).is_some_and(|d| d.capabilities.link_listener)
    }

    /// A link of extension `name` didn't play, and why once that's known.
    pub fn link_failed(&self, name: &str, why: Option<String>) {
        if let Some(extension) = self.running(name) {
            extension.link_failed(why);
        }
    }

    /// Something else is playing now.
    pub fn input_changed(&self) {
        self.every_running().iter().for_each(|e| e.input_changed());
    }

    pub fn playing_changed(&self, status: i32) {
        self.every_running().iter().for_each(|e| e.playing_changed(status));
    }

    pub fn meta_changed(&self) {
        self.every_running().iter().for_each(|e| e.meta_changed());
    }

    /// Turns on the extensions that were on when ReVLC last quit, if the
    /// user still allows them as their files are now.
    pub fn restore(&self) {
        let names = self.inner().saved.active.clone();
        if names.is_empty() {
            return;
        }
        self.refresh();
        for name in names {
            if let Err(e) = self.set_active(&name, true) {
                let mut inner = self.inner();
                // Quitting, not failing: it stays on for next time.
                if inner.closing {
                    return;
                }
                eprintln!("revlc: extension {name} did not start again: {e}");
                // Not to be tried at every launch from now on.
                inner.saved.active.retain(|n| n != &name);
                self.save(&inner);
            }
        }
    }

    /// Ends every extension, running their `deactivate()` for a moment.
    /// They stay on for the next launch.
    pub fn shutdown(&self) {
        let running: Vec<Arc<Extension>> = {
            let mut inner = self.inner();
            inner.closing = true;
            inner.running.drain().map(|(_, e)| e).collect()
        };
        if running.is_empty() {
            return;
        }
        std::thread::scope(|scope| {
            for extension in &running {
                scope.spawn(|| extension.deactivate_within(QUIT_WAIT));
            }
        });
    }

    pub fn log(&self) -> Vec<LogLine> {
        self.inner().log.iter().cloned().collect()
    }

    fn note(&self, extension: &str, level: Level, text: &str) {
        let mut inner = self.inner();
        if inner.log.len() >= LOG_LINES {
            inner.log.pop_front();
        }
        inner.log.push_back(LogLine { extension: extension.to_string(), level, text: text.to_string() });
        if level == Level::Error {
            inner.errors.insert(extension.to_string(), text.to_string());
        }
    }

    /// What's left to set up, as the extension says, or nothing.
    fn set_up(&self, name: &str, step: Option<String>) {
        {
            let mut inner = self.inner();
            let before = match &step {
                Some(step) => inner.setups.insert(name.to_string(), step.clone()),
                None => inner.setups.remove(name),
            };
            // Said while it starts: the list changes once it's on.
            if before == step || !inner.running.contains_key(name) {
                return;
            }
        }
        (self.changed)();
    }

    /// An extension's thread ended. If it ended by itself (`vlc.deactivate()`
    /// or a time limit) it is now off.
    fn stopped(&self, name: &str) {
        {
            let mut inner = self.inner();
            if inner.closing {
                return;
            }
            inner.setups.remove(name);
            inner.stopping.retain(|_, e| e.is_alive());
            if inner.running.get(name).is_some_and(|e| !e.is_alive()) {
                inner.running.remove(name);
                inner.saved.active.retain(|n| n != name);
                self.save(&inner);
            }
        }
        (self.changed)();
    }
}

/// The host each script sees: the app's, plus the manager's bookkeeping.
struct Relay {
    manager: Weak<Manager>,
    host: Arc<dyn Host>,
}

impl Host for Relay {
    fn log(&self, extension: &str, level: Level, text: &str) {
        if let Some(manager) = self.manager.upgrade() {
            manager.note(extension, level, text);
        }
        self.host.log(extension, level, text);
    }
    fn stopped(&self, extension: &str) {
        self.host.stopped(extension);
        if let Some(manager) = self.manager.upgrade() {
            manager.stopped(extension);
        }
    }
    fn playing(&self) -> Option<Playing> {
        self.host.playing()
    }
    fn status(&self) -> Status {
        self.host.status()
    }
    fn play(&self) {
        self.host.play()
    }
    fn toggle_pause(&self) {
        self.host.toggle_pause()
    }
    fn stop(&self) {
        self.host.stop()
    }
    fn next(&self) {
        self.host.next()
    }
    fn previous(&self) {
        self.host.previous()
    }
    fn volume(&self) -> i32 {
        self.host.volume()
    }
    fn set_volume(&self, volume: i32) {
        self.host.set_volume(volume)
    }
    fn message(&self, text: &str) {
        self.host.message(text)
    }
    fn position(&self) -> Position {
        self.host.position()
    }
    fn seek(&self, ms: i64) {
        self.host.seek(ms)
    }
    fn set_rate(&self, rate: f32) {
        self.host.set_rate(rate)
    }
    fn queue(&self) -> Queue {
        self.host.queue()
    }
    fn set_modes(&self, modes: Modes) {
        self.host.set_modes(modes)
    }
    fn enqueue(&self, items: Vec<NewItem>, play: bool) -> Result<(), String> {
        self.host.enqueue(items, play)
    }
    fn play_index(&self, index: usize) -> Result<(), String> {
        self.host.play_index(index)
    }
    fn clear(&self) {
        self.host.clear()
    }
    fn add_subtitle(&self, location: &str) -> Result<(), String> {
        self.host.add_subtitle(location)
    }
    fn dialog(&self, extension: &str, dialog: &DialogView) {
        self.host.dialog(extension, dialog)
    }
    fn dialog_deleted(&self, extension: &str, id: u64) {
        self.host.dialog_deleted(extension, id)
    }
    fn data_dir(&self) -> PathBuf {
        self.host.data_dir()
    }
    fn shown(&self, extension: &str, change: Change) {
        self.host.shown(extension, change)
    }
    fn shown_gone(&self, extension: &str) {
        self.host.shown_gone(extension)
    }
    fn notify(&self, text: &str, error: bool) {
        self.host.notify(text, error)
    }
    fn setup(&self, extension: &str, step: Option<String>) {
        if let Some(manager) = self.manager.upgrade() {
            manager.set_up(extension, step);
        }
    }
    fn browse(&self, url: &str) {
        self.host.browse(url)
    }
    fn play_link(&self, extension: &str, link: NewLink, play: bool) -> Result<(), String> {
        self.host.play_link(extension, link, play)
    }
    fn line_up(&self, extension: &str, after: &str, link: NewLink) -> bool {
        self.host.line_up(extension, after, link)
    }
    fn left_elsewhere(&self, extension: &str, places: HashMap<String, Place>) {
        self.host.left_elsewhere(extension, places)
    }
    fn link(&self, extension: &str) -> Option<OpenLink> {
        self.host.link(extension)
    }
    fn switch_link(&self, extension: &str, link: NewLink, done: Switched) {
        self.host.switch_link(extension, link, done)
    }
    fn history(&self) -> Vec<HistoryEntry> {
        self.host.history()
    }
    fn merge_history(&self, entries: Vec<HistoryEntry>) -> Result<usize, String> {
        self.host.merge_history(entries)
    }
    fn playlists(&self) -> Vec<PlaylistEntry> {
        self.host.playlists()
    }
    fn merge_playlists(&self, lists: Vec<PlaylistEntry>) -> Result<usize, String> {
        self.host.merge_playlists(lists)
    }
    fn open_path(&self, path: &str) -> Result<(), String> {
        self.host.open_path(path)
    }
    fn add_library_folder(&self, path: &str) -> Result<(), String> {
        self.host.add_library_folder(path)
    }
    fn torrent_manager(&self) -> Option<Arc<TorrentManager>> {
        self.host.torrent_manager()
    }
}
