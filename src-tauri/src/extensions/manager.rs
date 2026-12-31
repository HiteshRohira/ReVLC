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

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::history::Place;

use super::catalog::{self, CatalogItem, CatalogSpec, Official};
use super::fault::{self, Fault, Kind, stumbled};
use super::revlc::saved_file;
use super::site::{NoFile, Site};
use super::torrent::Trouble;
use super::{
    describe, describe_source, scan, Change, Described, DialogEvent, DialogView, Event, Extension, HistoryEntry, Host,
    Level, Limits, Modes, NewItem, NewLink, NotStarted, OpenLink, Playing, PlaylistEntry, Position, Queue, Status, Switched,
    TorrentManager,
};

/// How long to wait for a busy extension's menu before showing it as busy.
const MENU_WAIT: Duration = Duration::from_secs(3);
/// How long turning an extension off waits for its `deactivate()`.
const DEACTIVATE_WAIT: Duration = Duration::from_secs(5);
/// How long quitting waits for every extension's `deactivate()`.
const QUIT_WAIT: Duration = Duration::from_secs(2);
/// How long of that is for what they send as they end.
const QUIT_SEND: Duration = Duration::from_secs(1);
/// How many log lines are kept, for every extension together.
const LOG_LINES: usize = 300;
/// Whom Messages names when it's about the site's list of add-ons.
const LIST: &str = "Add-ons";

/// What is remembered between launches, in `extensions.json`.
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    /// The extensions the user allowed, with the SHA-256 of the file they allowed.
    #[serde(default)]
    allowed: BTreeMap<String, String>,
    /// The extensions that were on, to start again at launch.
    #[serde(default)]
    active: Vec<String>,
    /// The extensions that are starting just now. Any that are here at launch
    /// were starting when ReVLC ended without quitting.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    starting: Vec<String>,
    /// What was said of the official add-ons when they were installed: a
    /// later catalogue is about later files.
    #[serde(default)]
    official: BTreeMap<String, Official>,
}

/// One extension, for the list of add-ons.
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
    /// It saved something, which uninstalling it can delete too.
    pub has_data: bool,
    /// What it does, if this is the file of an official add-on.
    pub official: Option<Official>,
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
    failed: Vec<(String, Fault)>,
    running: HashMap<String, Arc<Extension>>,
    /// Extensions turned off whose thread hadn't ended in time (a long call
    /// into C, such as a web request): not started again until it has.
    stopping: HashMap<String, Arc<Extension>>,
    /// Extensions whose saved data goes once their thread has ended.
    erasing: HashSet<String>,
    errors: HashMap<String, String>,
    /// What each running extension says is left to set up.
    setups: HashMap<String, String>,
    log: VecDeque<LogLine>,
    /// The extensions that were starting when ReVLC last ended without quitting.
    cut_short: Vec<String>,
    /// Set while quitting: extensions ending then stay on for next time.
    closing: bool,
}

pub struct Manager {
    folder: PathBuf,
    state_file: PathBuf,
    host: Arc<dyn Host>,
    site: Site,
    /// Tells the UI the list or a menu changed.
    changed: Box<dyn Fn() + Send + Sync>,
    me: Weak<Manager>,
    /// One for each extension, by its name in small letters: held while it's
    /// installed, turned on or off or uninstalled, so two changes to one
    /// can't interleave. Never taken by anything an extension's thread
    /// does, so it can be held while waiting for one.
    changes: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    /// File names picked for add-ons that are being installed.
    picked: Mutex<HashSet<String>>,
    /// What the files in the folder were found to be.
    known: Mutex<Described>,
    inner: Mutex<Inner>,
}

/// Maximum `.lua` file size accepted by add-on install commands (2 MiB).
pub const MAX_INSTALL_BYTES: usize = 2 << 20;

/// Only a `.lua` file directly in the extensions folder can be named.
fn checked_name(name: &str) -> Result<&str, String> {
    let plain = Path::new(name).file_name().is_some_and(|n| n == name) && !name.contains(['/', '\\']);
    if plain && name.to_ascii_lowercase().ends_with(".lua") { Ok(name) } else { Err(format!("“{name}” isn't an add-on file. It should end in .lua.")) }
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
    pub fn new(folder: PathBuf, state_file: PathBuf, host: Arc<dyn Host>, site: Site, changed: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        let mut saved = match crate::store::read_json::<Saved>(&state_file) {
            Ok(Some(saved)) => saved,
            // A damaged file is set aside: nothing is allowed until the user says so again.
            _ => Saved::default(),
        };
        let cut_short = std::mem::take(&mut saved.starting);
        Arc::new_cyclic(|me| Self {
            folder,
            state_file,
            host,
            site,
            changed: Box::new(changed),
            me: me.clone(),
            changes: Mutex::default(),
            picked: Mutex::default(),
            known: Mutex::default(),
            inner: Mutex::new(Inner { saved, cut_short, ..Default::default() }),
        })
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The lock for changes to extension `name`.
    fn change(&self, name: &str) -> Arc<Mutex<()>> {
        self.changes.lock().unwrap_or_else(|e| e.into_inner()).entry(name.to_lowercase()).or_default().clone()
    }

    /// The name of the file that's meant by `name`, as it's in the folder:
    /// on most disks another case is the same file.
    fn in_folder(&self, name: &str) -> Result<String, String> {
        let name = checked_name(name)?;
        let mut same = None;
        for entry in std::fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            let Ok(there) = entry.file_name().into_string() else { continue };
            if there == name {
                return Ok(there);
            }
            if there.to_lowercase() == name.to_lowercase() {
                same = Some(there);
            }
        }
        Ok(same.unwrap_or_else(|| name.to_string()))
    }

    fn save(&self, inner: &Inner) {
        if let Err(e) = crate::store::write_json(&self.state_file, &inner.saved, true) {
            eprintln!("revlc: could not save the extensions' state: {e}");
        }
    }

    /// The host scripts see: the app's, plus the bookkeeping here.
    fn relay(&self, name: &str) -> Arc<dyn Host> {
        let host = self.host.for_extension(name).unwrap_or_else(|| self.host.clone());
        Arc::new(Relay { manager: self.me.clone(), host })
    }

    /// Reads the folder again.
    fn refresh(&self) {
        let found = scan(&self.folder, &mut self.known.lock().unwrap_or_else(|e| e.into_inner()));
        let mut inner = self.inner();
        inner.found = found.found.into_iter().map(|d| (d.name.clone(), d)).collect();
        // Once each: the folder is read again and again.
        for (file, fault) in found.failed.iter().filter(|f| !inner.failed.contains(f)).cloned().collect::<Vec<_>>() {
            Self::write_down(&mut inner, &file, Level::Error, &fault.detail);
        }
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
            .map(|d| self.info_for(&inner, d))
            .collect();
        let failed = inner.failed.iter().map(|(file, error)| Failed { file: file.clone(), error: error.say(file) }).collect();
        Listing { folder: self.folder.to_string_lossy().into_owned(), extensions, failed }
    }

    fn info_for(&self, inner: &Inner, d: &super::Descriptor) -> Info {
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
            has_data: !self.saved_data(inner, &d.name).is_empty(),
            official: self.official(inner, d),
        }
    }

    /// What the catalogue that extension `d` came from says about it, if it's
    /// one of the official files and not another by its name.
    fn official(&self, inner: &Inner, d: &super::Descriptor) -> Option<Official> {
        let of = |specs: &[CatalogSpec]| specs.iter().find(|s| s.file.eq_ignore_ascii_case(&d.name) && s.sha256 == d.hash).map(CatalogSpec::about);
        let installed_as = || inner.saved.official.get(&d.name).filter(|o| o.hash == d.hash).cloned();
        of(catalog::built_in()).or_else(installed_as).or_else(|| of(&self.site.specs()))
    }

    /// The files that hold what extension `name` saved with `revlc.save()`,
    /// and the copies set aside when one was damaged. None that another
    /// extension could have saved.
    fn saved_data(&self, inner: &Inner, name: &str) -> Vec<PathBuf> {
        let dir = self.host.data_dir();
        let own = saved_file(&dir, name);
        let Some(stem) = own.file_stem().and_then(|s| s.to_str()) else { return Vec::new() };
        let others: HashSet<String> = inner
            .found
            .keys()
            .chain(inner.failed.iter().map(|(file, _)| file))
            .filter(|other| *other != name)
            .filter_map(|other| Some(saved_file(&dir, other).file_name()?.to_string_lossy().to_lowercase()))
            .collect();
        let its = |file: &str| {
            let rest = file.strip_suffix(".json").and_then(|f| f.strip_prefix(stem));
            let aside = |r: &str| r.strip_prefix("-damaged-").is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit()) && n.chars().all(|c| c.is_ascii_digit() || c == '-'));
            rest.is_some_and(|r| r.is_empty() || aside(r)) && !others.contains(&file.to_lowercase())
        };
        let entries = std::fs::read_dir(&dir).into_iter().flatten().flatten();
        entries.filter(|e| e.file_name().to_str().is_some_and(its) && e.file_type().is_ok_and(|t| !t.is_dir())).map(|e| e.path()).collect()
    }

    fn erase(files: &[PathBuf]) -> std::io::Result<()> {
        let removed = files.iter().map(std::fs::remove_file).filter(|r| !matches!(r, Err(e) if e.kind() == std::io::ErrorKind::NotFound));
        removed.fold(Ok(()), std::io::Result::and)
    }

    /// Puts the technical reason in Messages, and gives back what to tell the user.
    fn failed(&self, name: &str, detail: &str, say: String) -> String {
        Self::write_down(&mut self.inner(), name, Level::Error, detail);
        say
    }

    fn unusable(&self, name: &str, fault: &Fault) -> String {
        self.failed(name, &fault.detail, fault.say(name))
    }

    /// The official add-ons, with live installed/allowed/active status: as far
    /// as is known now. If it's time to ask the site again, that's done in the
    /// background, and `changed` is called if there's something new.
    pub fn catalog(&self) -> Vec<CatalogItem> {
        if self.site.is_due()
            && let Some(me) = self.me.upgrade()
        {
            let _ = std::thread::Builder::new().name("add-ons list".into()).spawn(move || me.update_catalog());
        }
        catalog::catalog_items(&self.list(), &self.site.specs())
    }

    /// Asks the site for its catalogue. Whether that brought another one.
    fn update_catalog(&self) -> bool {
        let (new, said) = match self.site.update() {
            Ok((new, wrong)) => (new, wrong.into_iter().map(|w| format!("The list of add-ons on the site has a mistake: {w}")).collect()),
            Err(e) => (false, vec![format!("Couldn't check the site for new add-ons: it {e}")]),
        };
        for line in &said {
            Self::write_down(&mut self.inner(), LIST, Level::Warning, line);
        }
        if new || !said.is_empty() {
            (self.changed)();
        }
        new
    }

    /// Validates `bytes` as a Lua source extension and installs it as `file_name`.
    pub fn install_bytes(&self, file_name: &str, bytes: &[u8]) -> Result<Info, String> {
        let file_name = self.in_folder(file_name)?;
        let descriptor = self.checked(&file_name, bytes)?;
        self.put(descriptor)
    }

    /// Reads `bytes` as extension `file_name`, which it isn't yet.
    fn checked(&self, file_name: &str, bytes: &[u8]) -> Result<super::Descriptor, String> {
        if bytes.len() > MAX_INSTALL_BYTES {
            return Err(self.unusable(file_name, &Fault::new(Kind::TooLarge, format!("{} bytes", bytes.len()))));
        }
        describe_source(&self.folder.join(file_name), bytes.to_vec(), Limits::default()).map_err(|fault| self.unusable(file_name, &fault))
    }

    /// Installs a file the user chose, unless they have it.
    fn install_chosen(&self, file_name: &str, bytes: &[u8]) -> Result<Info, String> {
        let mut descriptor = self.checked(checked_name(file_name)?, bytes)?;
        self.refresh();
        if let Some(there) = self.inner().found.values().find(|d| d.hash == descriptor.hash) {
            return Err(format!("“{}” is already installed. It's in the list under Yours.", there.title));
        }
        let name = self.pick_name(&descriptor);
        descriptor.path = self.folder.join(&name);
        descriptor.name = name.clone();
        let installed = self.put(descriptor);
        self.picked.lock().unwrap_or_else(|e| e.into_inner()).remove(&name.to_lowercase());
        installed
    }

    /// The file name for an add-on the user chose. An earlier version of it,
    /// which has the same title, is replaced, and so is a file that's no use.
    /// Another add-on under its name stays: it gets a free one then.
    fn pick_name(&self, new: &super::Descriptor) -> String {
        let mut picked = self.picked.lock().unwrap_or_else(|e| e.into_inner());
        let there: HashSet<String> = std::fs::read_dir(&self.folder).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().to_lowercase()).collect();
        let inner = self.inner();
        let (stem, _) = new.name.rsplit_once('.').unwrap_or((&new.name, ""));
        let names = || std::iter::once(new.name.clone()).chain((2..).map(|n| format!("{stem}-{n}.lua")));
        let title = |t: &str| t.trim().to_lowercase();
        let earlier = |name: &String| inner.found.values().find(|d| d.name.to_lowercase() == name.to_lowercase() && title(&d.title) == title(&new.title)).map(|d| d.name.clone());
        let no_use = |name: &String| {
            let useless = |fault: &Fault| matches!(fault.kind, Kind::Broken | Kind::Empty | Kind::WebPage | Kind::NotLua | Kind::Compiled);
            inner.failed.iter().find(|(file, fault)| file.to_lowercase() == name.to_lowercase() && useless(fault)).map(|(file, _)| file.clone())
        };
        let free = |name: &String| (!there.contains(&name.to_lowercase())).then(|| name.clone());
        let name = names()
            .take(there.len() + 1)
            .find_map(|name| earlier(&name))
            .or_else(|| names().filter(|name| !picked.contains(&name.to_lowercase())).find_map(|name| free(&name).or_else(|| no_use(&name))))
            .unwrap_or_else(|| new.name.clone());
        picked.insert(name.to_lowercase());
        name
    }

    /// Writes a checked file into the extensions folder.
    fn put(&self, descriptor: super::Descriptor) -> Result<Info, String> {
        let (file_name, bytes) = (descriptor.name.as_str(), &descriptor.source);
        let failed = |e: &dyn std::fmt::Display| self.failed(file_name, &format!("could not save it: {e}"), format!("“{file_name}” couldn't be saved in the add-ons folder. Check that there's space on the disk and that the folder can be changed."));
        std::fs::create_dir_all(&self.folder).map_err(|e| failed(&e))?;
        let tmp_name = format!(".install-{}-{}.lua.tmp", std::process::id(), uuid::Uuid::new_v4());
        let tmp_path = self.folder.join(tmp_name);
        std::fs::write(&tmp_path, bytes).map_err(|e| failed(&e))?;

        let change = self.change(file_name);
        let _changing = change.lock().unwrap_or_else(|e| e.into_inner());
        let running = {
            let mut inner = self.inner();
            inner.running.remove(file_name)
        };
        if let Some(ext) = running {
            self.end(file_name, ext);
        }

        if let Err(e) = std::fs::rename(&tmp_path, &descriptor.path) {
            // Fallback across devices / Windows overwrite edge cases.
            let written = std::fs::write(&descriptor.path, bytes);
            let _ = std::fs::remove_file(&tmp_path);
            written.map_err(|w| failed(&format!("{e} / {w}")))?;
        }

        self.know(&descriptor);
        let info = {
            let mut inner = self.inner();
            inner.errors.remove(file_name);
            // What it saves from now on is this one's, not the one uninstalled.
            inner.erasing.remove(file_name);
            inner.failed.retain(|(f, _)| f != file_name);
            inner.found.insert(file_name.to_string(), descriptor.clone());
            self.info_for(&inner, &descriptor)
        };
        (self.changed)();
        Ok(info)
    }

    /// Installs an official add-on, by id or file name: the one built into the
    /// app, or the site's if that's newer. If the site's can't be had and none
    /// is installed, the built-in one does. Which one it is shows in its hash.
    pub fn install_bundled(&self, id: &str) -> Result<Info, String> {
        let site = self.site.specs();
        let spec = catalog::offers(&site).into_iter().find(|s| s.id == id || s.file == id).ok_or("That add-on isn't available any more.")?;
        if !spec.fits() {
            return Err(format!("{} needs a newer version of ReVLC. Update ReVLC to get it.", spec.title));
        }
        if spec.built_in {
            return self.install_built_in(spec);
        }
        let title = &spec.title;
        let (detail, say) = match self.site.file(spec) {
            Ok(bytes) => return self.install_official(spec, &bytes),
            // The site may have a newer one than the catalogue read some time ago.
            Err(NoFile::Other) if self.update_catalog() => {
                return Err(self.failed(&spec.file, "the site has another version by now", format!("There's a newer version of {title} by now. Try again to get it.")));
            }
            Err(NoFile::Other) => ("the site's file isn't the one its list is about, so it wasn't used".to_string(), format!("{title} didn't arrive as it should, so it wasn't installed. Try again later.")),
            Err(NoFile::Failed(e)) => (format!("the site {e}"), format!("{title} couldn't be downloaded. Check your internet connection, then try again.")),
        };
        let say = self.failed(&spec.file, &detail, say);
        match catalog::built_in().iter().find(|own| own.id == spec.id) {
            Some(own) if !self.folder.join(&own.file).exists() => self.install_built_in(own),
            _ => Err(say),
        }
    }

    fn install_built_in(&self, spec: &CatalogSpec) -> Result<Info, String> {
        self.install_official(spec, catalog::bundled_source(&spec.file).unwrap_or_default().as_bytes())
    }

    /// Installs the file `spec` is about, and remembers what it says of it.
    fn install_official(&self, spec: &CatalogSpec, bytes: &[u8]) -> Result<Info, String> {
        let file = self.in_folder(&spec.file)?;
        self.refresh();
        {
            let inner = self.inner();
            if let Some(other) = inner.found.get(&file).filter(|d| !inner.saved.official.contains_key(&file) && !d.title.trim().eq_ignore_ascii_case(spec.title.trim()) && self.official(&inner, d).is_none()) {
                return Err(format!("Your add-on “{}” has the file name {} needs. Uninstall it first, then try again.", other.title, spec.title));
            }
        }
        let mut info = self.install_bytes(&file, bytes)?;
        let mut inner = self.inner();
        inner.saved.official.insert(file, spec.about());
        self.save(&inner);
        info.official = Some(spec.about());
        Ok(info)
    }

    /// Installs downloaded bytes fetched from `url`, deriving a safe `.lua` filename.
    pub fn install_url_bytes(&self, url: &str, bytes: &[u8]) -> Result<Info, String> {
        let file_name = match filename_from_url(url) {
            Some(name) => name,
            // An address that doesn't end with a file name: the add-on's own title names it.
            None => {
                let server = fault::named(url).1;
                let title = describe_source(Path::new(&server), bytes.to_vec(), Limits::default()).map_err(|fault| match fault.kind {
                    Kind::WebPage => self.failed(&server, &fault.detail, format!("That address opens a web page on {server}, not an add-on. Use the address of the .lua file itself (on GitHub, the one behind its Raw button).")),
                    _ => self.failed(&server, &fault.detail, fault.say(&format!("The file from {server}"))),
                })?.title;
                safe_lua_filename(&title).unwrap_or_else(|| "add-on.lua".into())
            }
        };
        self.install_chosen(&file_name, bytes)
    }

    /// The add-on at `url` couldn't be fetched: what to tell the user.
    pub fn not_fetched(&self, url: &str, failure: &crate::web::Failure) -> String {
        let (file, server) = fault::named(url);
        self.failed(file.as_deref().unwrap_or("Install"), &format!("{server} {}", failure.why), fault::not_fetched(url, failure))
    }

    /// Installs a local `.lua` file by copying it into the extensions folder.
    pub fn install_file(&self, path: &Path) -> Result<Info, String> {
        let raw_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if !raw_name.to_ascii_lowercase().ends_with(".lua") {
            return Err(Fault::new(Kind::NotLua, "").say(&raw_name));
        }
        let file_name = checked_name(&raw_name).map(str::to_string).or_else(|e| safe_lua_filename(&raw_name).ok_or(e))?;
        let file_name = file_name.as_str();
        let unreadable = |e: std::io::Error| self.unusable(file_name, &Fault::new(Kind::Unreadable, e.to_string()));
        let meta = std::fs::metadata(path).map_err(unreadable)?;
        if meta.len() > MAX_INSTALL_BYTES as u64 {
            return Err(self.unusable(file_name, &Fault::new(Kind::TooLarge, format!("{} bytes", meta.len()))));
        }
        let bytes = std::fs::read(path).map_err(unreadable)?;
        self.install_chosen(file_name, &bytes)
    }

    /// Stops, forgets permissions, and deletes an installed extension file,
    /// and with `data` what it saved. That goes last, once nothing can save
    /// it again.
    pub fn uninstall(&self, name: &str, data: bool) -> Result<(), String> {
        let change = self.change(name);
        let _changing = change.lock().unwrap_or_else(|e| e.into_inner());
        let name = &*self.in_folder(name)?;
        let stopping = {
            let mut inner = self.inner();
            inner.saved.allowed.remove(name);
            inner.saved.official.remove(name);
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
            Err(e) => return Err(self.failed(name, &e.to_string(), format!("“{name}” couldn't be deleted. Check that the add-ons folder can be changed, then try again."))),
        }
        let erased = if data { self.erase_data(name) } else { Ok(()) };
        (self.changed)();
        erased.map_err(|e| self.failed(name, &e.to_string(), format!("“{name}” is uninstalled, but what it saved couldn't be deleted. It's in the data folder inside the add-ons folder.")))
    }

    fn erase_data(&self, name: &str) -> std::io::Result<()> {
        if let Some(torrents) = self.torrents() {
            torrents.forget_all_of(name);
        }
        self.host.forget_links(name);
        let mut inner = self.inner();
        // Still in a long call: it could save once more, so again when it ends.
        if inner.stopping.get(name).is_some_and(|e| e.is_alive()) {
            inner.erasing.insert(name.to_string());
        }
        Self::erase(&self.saved_data(&inner, name))
    }

    /// Has the list go by what the file was found to be just now.
    fn know(&self, descriptor: &super::Descriptor) {
        self.known.lock().unwrap_or_else(|e| e.into_inner()).insert((descriptor.name.clone(), descriptor.hash.clone()), (Instant::now(), Ok(descriptor.clone())));
    }

    /// The extension's descriptor, read from its file now.
    fn fresh(&self, name: &str) -> Result<super::Descriptor, String> {
        let descriptor = describe(&self.folder.join(checked_name(name)?)).map_err(|fault| self.unusable(name, &fault))?;
        self.know(&descriptor);
        self.inner().found.insert(descriptor.name.clone(), descriptor.clone());
        Ok(descriptor)
    }

    /// Allows the extension to run, as its file is now, or takes that back
    /// (turning it off). Allowing names the file's hash as the user was
    /// shown it (`Info::hash`): a file that changed since isn't allowed.
    pub fn allow(&self, name: &str, allowed: bool, hash: Option<&str>) -> Result<(), String> {
        let change = self.change(name);
        let _changing = change.lock().unwrap_or_else(|e| e.into_inner());
        let name = &*self.in_folder(name)?;
        let descriptor = if allowed { Some(self.fresh(name)?) } else { None };
        let stopping = {
            let mut inner = self.inner();
            let stopping = if let Some(descriptor) = descriptor {
                if hash.is_some_and(|h| h != descriptor.hash) {
                    return Err(format!("The file of {} changed while you were deciding, so it wasn't turned on. Turn it on again if you trust the new version.", descriptor.title));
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
            self.gone(name);
        }
    }

    /// Extension `name` is off, though its thread hasn't ended: what it
    /// shows and downloads doesn't wait for that.
    fn gone(&self, name: &str) {
        self.host.shown_gone(name);
        self.host.stopped(name);
    }

    /// Turns an allowed extension on or off.
    pub fn set_active(&self, name: &str, active: bool) -> Result<(), String> {
        let change = self.change(name);
        let _changing = change.lock().unwrap_or_else(|e| e.into_inner());
        let name = &*self.in_folder(name)?;
        let result = if active { self.start(name) } else { self.stop(name) };
        (self.changed)();
        result
    }

    fn start(&self, name: &str) -> Result<(), String> {
        let descriptor = self.fresh(name)?;
        {
            let inner = self.inner();
            if !Self::is_allowed(&inner, &descriptor) {
                return Err(format!("{} needs your permission first. Turn it on in Add-ons.", descriptor.title));
            }
            if descriptor.capabilities.trigger {
                return Err(format!("{} runs once each time you choose Run.", descriptor.title));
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
            // What it does last would end the new one's downloads.
            inner.stopping.retain(|_, e| !e.has_ended());
            if inner.stopping.contains_key(name) {
                return Err(format!("{} is still stopping. Try again in a moment.", descriptor.title));
            }
            inner.saved.starting.push(name.to_string());
            self.save(&inner);
        }
        // Not under the lock: activate() may call back into the host.
        let started = Extension::activate(&descriptor, self.relay(name));
        let mut inner = self.inner();
        inner.saved.starting.retain(|n| n != name);
        match started {
            Ok(extension) => {
                // ReVLC began quitting while it started: shutdown() has
                // ended the others already. It stays on for next time.
                if inner.closing {
                    drop(inner);
                    if !extension.deactivate_within(QUIT_WAIT) {
                        self.inner().stopping.insert(name.to_string(), Arc::new(extension));
                    }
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
                let detail = e.to_string();
                let why = stumbled(&descriptor.title, &detail, false);
                self.save(&inner);
                Self::write_down(&mut inner, name, Level::Error, &detail);
                inner.errors.insert(name.to_string(), why.clone());
                // Not started again until it has ended.
                if let NotStarted::Stuck(extension) = e {
                    inner.stopping.insert(name.to_string(), Arc::new(extension));
                    drop(inner);
                    self.gone(name);
                }
                Err(why)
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
        let name = &*self.in_folder(name)?;
        let descriptor = self.fresh(name)?;
        if !Self::is_allowed(&self.inner(), &descriptor) {
            return Err(format!("{} needs your permission first. Turn it on in Add-ons.", descriptor.title));
        }
        if !descriptor.capabilities.trigger {
            return Err(format!("{} is turned on and off rather than run once.", descriptor.title));
        }
        let result = super::trigger(&descriptor, self.relay(name));
        let mut inner = self.inner();
        let Err(detail) = result else {
            inner.errors.remove(name);
            return Ok(());
        };
        let why = stumbled(&descriptor.title, &detail, true);
        Self::write_down(&mut inner, name, Level::Error, &detail);
        inner.errors.insert(name.to_string(), why.clone());
        Err(why)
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

    /// What extension `name` is called. One that isn't there any more goes by
    /// its file's name.
    pub fn title_of(&self, name: &str) -> String {
        self.titles().remove(name).unwrap_or_else(|| {
            let words = name.trim_end_matches(".lua").split(['-', '_', ' ']).filter(|word| !word.is_empty());
            let titled = words.map(|word| word.chars().take(1).flat_map(char::to_uppercase).chain(word.chars().skip(1)).collect::<String>());
            titled.collect::<Vec<_>>().join(" ")
        })
    }

    /// Whether any extension is on, so events need sending.
    pub fn any_running(&self) -> bool {
        !self.inner().running.is_empty()
    }

    fn running(&self, name: &str) -> Option<Arc<Extension>> {
        self.inner().running.get(name).cloned()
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

    /// The running extensions, by name, to tell of what happens in a window.
    pub fn each_running(&self) -> Vec<(String, Arc<Extension>)> {
        self.inner().running.iter().map(|(name, e)| (name.clone(), e.clone())).collect()
    }

    /// Turns on the extensions that were on when ReVLC last quit, if the
    /// user still allows them as their files are now. All at once: one can
    /// take long to start.
    ///
    /// One that was starting when ReVLC last ended without quitting stays
    /// off: it may be what ended it, and would again at every launch. If
    /// several were, they start one after the other, so if it happens again
    /// it's known which one it was.
    pub fn restore(&self) {
        let cut_short = std::mem::take(&mut self.inner().cut_short);
        if self.inner().saved.active.is_empty() && cut_short.is_empty() {
            return;
        }
        self.refresh();
        // Those that were only just turned on stay off anyway.
        let was_on = |name: &String| self.inner().saved.active.contains(name);
        for name in cut_short.iter().filter(|name| cut_short.len() == 1 || !was_on(name)) {
            self.keep_off(name);
        }
        let (alone, together): (Vec<_>, Vec<_>) = self.inner().saved.active.iter().cloned().partition(|n| cut_short.contains(n));
        alone.iter().for_each(|name| self.restart(name));
        std::thread::scope(|scope| {
            for name in &together {
                scope.spawn(|| self.restart(name));
            }
        });
    }

    /// Leaves off the extension that was starting when ReVLC last ended
    /// without quitting, until the user turns it on.
    fn keep_off(&self, name: &str) {
        {
            let mut inner = self.inner();
            inner.saved.active.retain(|n| n != name);
            self.save(&inner);
            let Some(title) = inner.found.get(name).map(|d| d.title.clone()) else { return };
            let why = format!("“{title}” was starting when ReVLC closed unexpectedly, so it was turned off. Turn it on to try again.");
            Self::write_down(&mut inner, name, Level::Error, &why);
            inner.errors.insert(name.to_string(), why);
        }
        (self.changed)();
    }

    fn restart(&self, name: &str) {
        // Only after go_on(). It too stays on for next time.
        if self.inner().stopping.get(name).is_some_and(|e| !e.has_ended()) {
            let why = format!("“{}” is still stopping. Turn it on again in a moment.", self.title_of(name));
            self.inner().errors.insert(name.to_string(), why);
            return (self.changed)();
        }
        if let Err(e) = self.set_active(name, true) {
            let mut inner = self.inner();
            // Quitting, not failing: it stays on for next time.
            if inner.closing {
                return;
            }
            eprintln!("revlc: extension {name} did not start again: {e}");
            // Not to be tried at every launch from now on.
            inner.saved.active.retain(|n| n != name);
            self.save(&inner);
        }
    }

    /// Ends every extension, running their `deactivate()` for a moment.
    /// They stay on for the next launch.
    pub fn shutdown(&self) {
        let running: Vec<(String, Arc<Extension>)> = {
            let mut inner = self.inner();
            inner.closing = true;
            if !inner.saved.starting.is_empty() {
                inner.saved.starting.clear();
                self.save(&inner);
            }
            // One that ended itself a moment ago stays off, though nothing noted it yet.
            let ended: Vec<String> = inner.running.iter().filter(|(_, e)| !e.is_alive()).map(|(name, _)| name.clone()).collect();
            if !ended.is_empty() {
                inner.saved.active.retain(|n| !ended.contains(n));
                self.save(&inner);
            }
            inner.running.drain().collect()
        };
        if running.is_empty() {
            return;
        }
        std::thread::scope(|scope| {
            for (_, extension) in &running {
                scope.spawn(|| extension.quit_within(QUIT_WAIT, QUIT_SEND));
            }
        });
        // For go_on(): nothing else is noted of what ends while quitting.
        let mut inner = self.inner();
        for (name, extension) in running {
            inner.setups.remove(&name);
            if !extension.has_ended() {
                inner.stopping.insert(name, extension);
            }
        }
    }

    /// ReVLC goes on after [`Manager::shutdown`]: starts the extensions that
    /// were on again, once those that didn't end in time have.
    pub fn go_on(&self) {
        let late: Vec<_> = self.inner().stopping.values().cloned().collect();
        let by = Instant::now() + DEACTIVATE_WAIT;
        for extension in late {
            extension.ended.wait(by.saturating_duration_since(Instant::now()));
        }
        self.inner().closing = false;
        self.restore();
    }

    /// Why `uri` didn't play, if it's from an add-on's download. `from` is
    /// the add-on it was a link of.
    pub fn download_trouble(&self, uri: &str, from: Option<String>) -> Option<String> {
        let (trouble, of) = self.torrents()?.trouble(uri)?;
        match trouble {
            Trouble::Downloading => return Some("It's still downloading, and this part of it isn't there yet. Try again in a moment.".into()),
            Trouble::Unknown => return Some("It may not be downloaded to the end. Look at it in your downloads, and go on with it there if it isn't finished.".into()),
            _ => {}
        }
        let half = matches!(trouble, Trouble::Stopped);
        let on = |name: &&String| self.running(name).is_some_and(|e| e.is_alive());
        let (titles, mut of) = (self.titles(), of.into_iter().chain(from).collect::<Vec<_>>());
        if of.iter().any(|name| on(&name)) {
            return Some(if half {
                "It isn't downloaded to the end yet, and its download isn't running. Go on with it in your downloads, then try again.".into()
            } else {
                "It was played while it was still downloading. Play it from your downloads again.".into()
            });
        }
        of.sort_by_key(|name| !titles.contains_key(name));
        let Some(name) = of.first() else { return Some("It came from an add-on's download that isn't there any more.".into()) };
        let title = self.title_of(name);
        Some(match (titles.contains_key(name), half) {
            (true, true) => format!("It came from “{title}”, which is off, and it isn't downloaded to the end yet. Turn it on, then try again."),
            (true, false) => format!("It came from “{title}”, which is off. Turn it on, then play it from your downloads again."),
            (false, true) => format!("It came from “{title}”, which isn't installed, and it isn't downloaded to the end yet. Install it to go on with the download."),
            (false, false) => format!("It came from “{title}”, which isn't installed. Install it to download this again."),
        })
    }

    /// The downloads of add-ons.
    pub fn torrents(&self) -> Option<Arc<TorrentManager>> {
        self.host.torrent_manager()
    }

    pub fn log(&self) -> Vec<LogLine> {
        self.inner().log.iter().cloned().collect()
    }

    fn write_down(inner: &mut Inner, extension: &str, level: Level, text: &str) {
        if inner.log.len() >= LOG_LINES {
            inner.log.pop_front();
        }
        inner.log.push_back(LogLine { extension: extension.to_string(), level, text: super::clip(text.to_string()) });
    }

    fn note(&self, extension: &str, level: Level, text: &str) {
        let mut inner = self.inner();
        Self::write_down(&mut inner, extension, level, text);
        if level == Level::Error {
            inner.errors.insert(extension.to_string(), super::clip(text.to_string()));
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
            if inner.erasing.remove(name) {
                let _ = Self::erase(&self.saved_data(&inner, name));
            }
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
    fn stay(&self, on: bool) {
        self.host.stay(on)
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
    fn forget_links(&self, extension: &str) {
        self.host.forget_links(extension)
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
