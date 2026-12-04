//! VLC-style Lua extensions: scripts with `descriptor()`, `activate()` and
//! the other hooks VLC calls, written against VLC's `vlc.*` API. Each runs
//! in its own Lua 5.1 interpreter (the Lua that VLC 3 ships) on its own
//! thread, and reaches the player only through [`Host`].
//!
//! [`Manager`] is what the app uses: it finds the extensions in a folder,
//! remembers which ones the user allowed, and starts and stops them.

mod api;
mod dialog;
mod manager;
mod stream;
mod strings;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use mlua::chunk::ChunkMode;
use mlua::{HookTriggers, Lua, LuaOptions, StdLib, Table, Value, VmState};
use sha2::{Digest, Sha256};

pub use dialog::{DialogView, WidgetValue};
pub use manager::{Listing, LogLine, Manager, MenuGroup};

/// How often a running script is checked against its limits, in Lua instructions.
const CHECK_EVERY: u32 = 10_000;

/// What a script may use before it is stopped.
#[derive(Clone, Copy)]
struct Limits {
    /// For `descriptor()`, which runs for every file on each scan.
    scan: Duration,
    /// For any other hook. VLC asks the user after 10 seconds.
    call: Duration,
    /// Bytes of Lua memory.
    memory: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { scan: Duration::from_secs(2), call: Duration::from_secs(10), memory: 64 << 20 }
    }
}

/// The hooks an extension says it has, from `capabilities` in its descriptor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Capabilities {
    pub menu: bool,
    pub trigger: bool,
    pub input_listener: bool,
    pub meta_listener: bool,
    pub playing_listener: bool,
}

/// What an extension's `descriptor()` returned.
#[derive(Clone, Debug, PartialEq)]
pub struct Descriptor {
    pub path: PathBuf,
    /// The file name, which identifies the extension.
    pub name: String,
    pub title: String,
    pub version: Option<String>,
    pub author: Option<String>,
    pub description: Option<String>,
    pub shortdesc: Option<String>,
    pub url: Option<String>,
    pub capabilities: Capabilities,
    /// The file as it was read, which is what runs: never read again after
    /// its hash is checked against what the user allowed.
    pub source: Arc<[u8]>,
    /// The SHA-256 of `source`, in hex.
    pub hash: String,
}

/// The extensions in a folder, and the files that could not be read as one.
#[derive(Debug, Default)]
pub struct Scan {
    pub found: Vec<Descriptor>,
    /// File name and what was wrong with it.
    pub failed: Vec<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Debug,
    Info,
    Warning,
    Error,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    Stopped,
    Playing,
    Paused,
}

/// What is playing, as `vlc.input.item()` shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Playing {
    pub uri: String,
    pub name: String,
    /// In seconds; negative when unknown.
    pub duration: f64,
    /// VLC's meta names (`title`, `artist`, `album`, ...) and their values.
    pub metas: Vec<(String, String)>,
}

/// Where playback is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Position {
    /// In milliseconds.
    pub time: i64,
    /// In milliseconds; 0 when unknown.
    pub length: i64,
    pub rate: f32,
}

/// The queue's play modes, as VLC's `random`, `loop` and `repeat`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Modes {
    pub random: bool,
    /// Repeat the whole queue.
    pub loop_all: bool,
    /// Repeat the current item.
    pub repeat_one: bool,
}

/// One item in the queue.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QueueItem {
    pub uri: String,
    pub name: String,
}

/// The queue, as `vlc.playlist.get()` shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Queue {
    pub items: Vec<QueueItem>,
    pub current: Option<usize>,
    pub modes: Modes,
}

/// Something an extension adds to the queue.
#[derive(Clone, Debug, PartialEq)]
pub struct NewItem {
    pub uri: String,
    pub name: Option<String>,
    /// libVLC options such as ":start-time=30". They come from a script, so
    /// they are not trusted: libVLC ignores the unsafe ones.
    pub options: Vec<String>,
}

/// What extensions can ask of the player. The app implements it; tests use
/// a recording stand-in.
pub trait Host: Send + Sync + 'static {
    fn log(&self, extension: &str, level: Level, text: &str);
    /// The extension is no longer running, whatever ended it.
    fn stopped(&self, extension: &str);
    fn playing(&self) -> Option<Playing>;
    fn status(&self) -> Status;
    fn play(&self);
    /// Pauses or resumes, as VLC's `playlist.pause()` does.
    fn toggle_pause(&self);
    fn stop(&self);
    fn next(&self);
    fn previous(&self);
    /// In VLC's units: 256 is 100%.
    fn volume(&self) -> i32;
    fn set_volume(&self, volume: i32);
    /// A short message over the video.
    fn message(&self, text: &str);
    fn position(&self) -> Position;
    fn seek(&self, ms: i64);
    fn set_rate(&self, rate: f32);
    fn queue(&self) -> Queue;
    fn set_modes(&self, modes: Modes);
    /// Adds to the end of the queue, and plays the first new item if `play`.
    fn enqueue(&self, items: Vec<NewItem>, play: bool) -> Result<(), String>;
    /// Plays the queue's item at `index`.
    fn play_index(&self, index: usize) -> Result<(), String>;
    fn clear(&self);
    /// Adds a subtitle file (a path or a URL) to what is playing.
    fn add_subtitle(&self, location: &str) -> Result<(), String>;
    /// Shows or updates one of the extension's dialogs.
    fn dialog(&self, extension: &str, dialog: &DialogView);
    /// The dialog is gone: deleted by the script, or the extension ended.
    fn dialog_deleted(&self, extension: &str, id: u64);
    /// A folder extensions may keep files in: VLC's user data folder.
    fn data_dir(&self) -> PathBuf;
}

/// Ends a script that runs too long or is no longer wanted.
struct Watch {
    deadline: Mutex<Instant>,
    cancelled: AtomicBool,
}

impl Watch {
    fn new(allowed: Duration) -> Arc<Self> {
        Arc::new(Self { deadline: Mutex::new(Instant::now() + allowed), cancelled: AtomicBool::new(false) })
    }

    fn allow(&self, allowed: Duration) {
        *self.deadline.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now() + allowed;
    }

    fn over(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed) || Instant::now() > *self.deadline.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Runs before every script: no bytecode (Lua 5.1 does not check it, so a
/// crafted chunk can corrupt memory), no way to end the whole app, and no
/// modules.
const PRELUDE: &str = r#"
-- Everything these wrappers use is kept in locals, so a script that replaces
-- error, string.sub and the like can't change what they check.
local error_, type_, tostring_, concat_ = error, type, tostring, table and table.concat
-- Once a script is to stop, the error that stops it can't be caught: a
-- pcall, xpcall or coroutine that caught it raises it again.
do
  local stopping, pcall_, xpcall_ = __revlc_stopping, pcall, xpcall
  __revlc_stopping = nil
  local function check(...)
    if stopping() then error_("the script took too long and was stopped", 0) end
    return ...
  end
  pcall = function(...) return check(pcall_(...)) end
  xpcall = function(...) return check(xpcall_(...)) end
  if coroutine then
    local resume = coroutine.resume
    coroutine.resume = function(...) return check(resume(...)) end
  end
end
require = function(name)
  error_("module '" .. tostring_(name) .. "' is not available: ReVLC extensions cannot load modules", 2)
end
if os then os.exit = nil end
if not string then
  -- Reading a descriptor: no libraries, so nothing to load code with.
  loadstring, load, loadfile, dofile = nil, nil, nil, nil
  return
end
local loadstring_, byte_, io_open = loadstring, string.byte, io and io.open
string.dump = nil
local function text_only(chunk, name)
  if type_(chunk) ~= "string" then return nil, "a string is expected" end
  if byte_(chunk, 1) == 27 then return nil, "binary chunks are not allowed" end
  return loadstring_(chunk, name)
end
local function from_file(path)
  if not io_open then return nil, "files are not available here" end
  local file, err = io_open(path, "rb")
  if not file then return nil, err end
  local chunk = file:read("*a")
  file:close()
  return text_only(chunk, "@" .. tostring_(path))
end
loadstring = text_only
load = function(pieces, name)
  local parts = {}
  while true do
    local piece = pieces()
    if piece == nil or piece == "" then break end
    if type_(piece) ~= "string" then return nil, "a string is expected" end
    parts[#parts + 1] = piece
  end
  return text_only(concat_(parts), name)
end
loadfile = from_file
dofile = function(path)
  local chunk, err = from_file(path)
  if not chunk then error_(err, 2) end
  return chunk()
end
"#;

/// The script's text. Compiled Lua is refused: see [`PRELUDE`].
fn source(path: &Path) -> Result<Vec<u8>, String> {
    let source = std::fs::read(path).map_err(|e| e.to_string())?;
    if source.first() == Some(&0x1b) {
        return Err("compiled Lua is not supported; the extension must be a .lua source file".into());
    }
    Ok(source)
}

/// A Lua state with the given libraries, whose scripts are stopped at
/// `watch`'s limits.
fn state(libs: StdLib, memory: usize, watch: &Arc<Watch>) -> Result<Lua, String> {
    let lua = Lua::new_with(libs, LuaOptions::default()).map_err(|e| e.to_string())?;
    lua.set_memory_limit(memory).map_err(|e| e.to_string())?;
    let watching = watch.clone();
    // Global, so that coroutines the script makes are watched too.
    lua.set_global_hook(HookTriggers::new().every_nth_instruction(CHECK_EVERY), move |_, _| {
        if watching.over() { Err(mlua::Error::runtime("the script took too long and was stopped")) } else { Ok(VmState::Continue) }
    })
    .map_err(|e| e.to_string())?;
    let watching = watch.clone();
    let stopping = lua.create_function(move |_, ()| Ok(watching.over())).map_err(|e| e.to_string())?;
    lua.globals().set("__revlc_stopping", stopping).map_err(|e| e.to_string())?;
    lua.load(PRELUDE).set_name("=prelude").exec().map_err(|e| e.to_string())?;
    Ok(lua)
}

/// Runs the script's top level, which defines its hooks.
fn load(lua: &Lua, path: &Path, source: &[u8]) -> Result<(), String> {
    lua.load(source).set_name(format!("@{}", file_name(path))).set_mode(ChunkMode::Text).exec().map_err(|e| e.to_string())
}

/// Calls the script's global function `name`.
fn call<R: mlua::FromLuaMulti>(lua: &Lua, name: &str, args: impl mlua::IntoLuaMulti) -> Result<R, String> {
    let hook: Value = lua.globals().get(name).map_err(|e| e.to_string())?;
    let Value::Function(hook) = hook else {
        return Err(format!("function {name}() not found"));
    };
    hook.call::<R>(args).map_err(|e| format!("function {name}(): {e}"))
}

/// Calls the script's global function `name` if it has one.
fn call_if_defined(lua: &Lua, name: &str, args: impl mlua::IntoLuaMulti) -> Result<(), String> {
    match lua.globals().get::<Value>(name) {
        Ok(Value::Function(hook)) => hook.call::<()>(args).map_err(|e| format!("function {name}(): {e}")),
        _ => Ok(()),
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Reads one extension's descriptor, running the script with no libraries
/// beyond Lua's basic functions, as VLC does.
pub fn describe(path: &Path) -> Result<Descriptor, String> {
    describe_within(path, Limits::default())
}

fn describe_within(path: &Path, limits: Limits) -> Result<Descriptor, String> {
    let watch = Watch::new(limits.scan);
    let source: Arc<[u8]> = source(path)?.into();
    let hash = Sha256::digest(&source).iter().map(|b| format!("{b:02x}")).collect();
    let lua = state(StdLib::NONE, limits.memory, &watch)?;
    load(&lua, path, &source)?;
    let table: Value = call(&lua, "descriptor", ())?;
    let Value::Table(table) = table else {
        return Err("function descriptor() did not return a table".into());
    };
    let text = |key: &str| -> Option<String> { table.get::<Option<String>>(key).ok().flatten() };
    let name = file_name(path);
    let mut capabilities = Capabilities::default();
    if let Ok(Some(list)) = table.get::<Option<Table>>("capabilities") {
        for capability in list.sequence_values::<String>().flatten() {
            match capability.as_str() {
                "menu" => capabilities.menu = true,
                "trigger" => capabilities.trigger = true,
                "input-listener" => capabilities.input_listener = true,
                "meta-listener" => capabilities.meta_listener = true,
                "playing-listener" => capabilities.playing_listener = true,
                _ => {}
            }
        }
    }
    Ok(Descriptor {
        path: path.to_path_buf(),
        // VLC falls back to the script's name when there is no title.
        title: text("title").unwrap_or_else(|| name.clone()),
        name,
        version: text("version"),
        author: text("author"),
        description: text("description"),
        shortdesc: text("shortdesc"),
        url: text("url"),
        capabilities,
        source,
        hash,
    })
}

/// Every `.lua` file directly in `dir`, in name order. A missing folder is
/// an empty one.
pub fn scan(dir: &Path) -> Scan {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|entries| entries.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    paths.retain(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lua")));
    paths.sort();
    let mut scan = Scan::default();
    for path in paths {
        match describe(&path) {
            Ok(descriptor) => scan.found.push(descriptor),
            Err(e) => scan.failed.push((file_name(&path), e)),
        }
    }
    scan
}

/// What the user did in one of the extension's dialogs.
#[derive(Clone, Debug, PartialEq)]
pub enum DialogEvent {
    /// A button was pressed. `values` is what the dialog's fields hold now.
    Pressed { dialog: u64, button: u64, values: Vec<(u64, WidgetValue)> },
    /// The user closed the dialog.
    Closed { dialog: u64 },
}

enum Command {
    Menu(Sender<Result<Vec<(i64, String)>, String>>),
    TriggerMenu(i64),
    InputChanged,
    PlayingChanged(i32),
    MetaChanged,
    Dialog(DialogEvent),
    Deactivate,
}

/// Set once the extension's thread has ended.
#[derive(Default)]
struct Ended {
    ended: Mutex<bool>,
    wake: Condvar,
}

impl Ended {
    fn set(&self) {
        *self.ended.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.wake.notify_all();
    }

    /// Waits up to `limit` for the thread to end; true if it has.
    fn wait(&self, limit: Duration) -> bool {
        let ended = self.ended.lock().unwrap_or_else(|e| e.into_inner());
        let (ended, _) = self.wake.wait_timeout_while(ended, limit, |ended| !*ended).unwrap_or_else(|e| e.into_inner());
        *ended
    }
}

/// An activated extension. Dropping it ends the script without calling its
/// `deactivate()`.
pub struct Extension {
    commands: Sender<Command>,
    watch: Arc<Watch>,
    alive: Arc<AtomicBool>,
    ended: Arc<Ended>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Extension {
    /// Starts the extension on its own thread and waits for its
    /// `activate()` to return.
    pub fn activate(descriptor: &Descriptor, host: Arc<dyn Host>) -> Result<Self, String> {
        Self::activate_within(descriptor, host, Limits::default())
    }

    fn activate_within(descriptor: &Descriptor, host: Arc<dyn Host>, limits: Limits) -> Result<Self, String> {
        let (commands, inbox) = mpsc::channel();
        let (started, start) = mpsc::channel();
        let watch = Watch::new(limits.call);
        let alive = Arc::new(AtomicBool::new(true));
        let ended = Arc::new(Ended::default());
        let (descriptor, watching, living, ending) = (descriptor.clone(), watch.clone(), alive.clone(), ended.clone());
        let thread = thread::Builder::new()
            .name(format!("extension {}", descriptor.name))
            .spawn(move || {
                run(&descriptor, host, &watching, limits, &inbox, &started, &living);
                ending.set();
            })
            .map_err(|e| e.to_string())?;
        match start.recv() {
            Ok(Ok(())) => Ok(Self { commands, watch, alive, ended, thread: Mutex::new(Some(thread)) }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err("the extension stopped while starting".into()),
        }
    }

    /// False once the script has ended, by itself or because it was stopped.
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    /// The entries of the extension's menu, each with the id to pass to
    /// [`Extension::trigger_menu`]. Waits up to `limit` for the hook running
    /// now, if any, and for menu().
    pub fn menu_within(&self, limit: Duration) -> Result<Vec<(i64, String)>, String> {
        let (reply, answer) = mpsc::channel();
        self.commands.send(Command::Menu(reply)).map_err(|_| "the extension is not running".to_string())?;
        match answer.recv_timeout(limit) {
            Ok(entries) => entries,
            Err(mpsc::RecvTimeoutError::Timeout) => Err("busy".into()),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("the extension is not running".into()),
        }
    }

    pub fn trigger_menu(&self, id: i64) {
        let _ = self.commands.send(Command::TriggerMenu(id));
    }

    /// Something else is playing now.
    pub fn input_changed(&self) {
        let _ = self.commands.send(Command::InputChanged);
    }

    /// `status` is VLC's input state: 1 opening, 2 playing, 3 paused, 4 stopped or ended, 5 error.
    pub fn playing_changed(&self, status: i32) {
        let _ = self.commands.send(Command::PlayingChanged(status));
    }

    pub fn meta_changed(&self) {
        let _ = self.commands.send(Command::MetaChanged);
    }

    pub fn dialog_event(&self, event: DialogEvent) {
        let _ = self.commands.send(Command::Dialog(event));
    }

    /// Runs the script's `deactivate()` after what is already queued, and
    /// waits for it to end.
    pub fn deactivate(&self) {
        let _ = self.commands.send(Command::Deactivate);
        let thread = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }

    /// [`Extension::deactivate`], waiting at most `limit`. A script still
    /// running then is stopped at its next instruction. True if it ended
    /// in time.
    pub fn deactivate_within(&self, limit: Duration) -> bool {
        let _ = self.commands.send(Command::Deactivate);
        if self.ended.wait(limit) {
            self.deactivate();
            true
        } else {
            self.watch.cancelled.store(true, Ordering::Relaxed);
            false
        }
    }
}

impl Drop for Extension {
    fn drop(&mut self) {
        self.watch.cancelled.store(true, Ordering::Relaxed);
    }
}

/// Runs a trigger-only extension's `trigger()` once, on this thread.
pub fn trigger(descriptor: &Descriptor, host: Arc<dyn Host>) -> Result<(), String> {
    trigger_within(descriptor, host, Limits::default())
}

fn trigger_within(descriptor: &Descriptor, host: Arc<dyn Host>, limits: Limits) -> Result<(), String> {
    let watch = Watch::new(limits.call);
    let dialogs = Rc::new(RefCell::new(dialog::Dialogs::default()));
    let result = prepared(descriptor, &host, &watch, limits, &Arc::new(AtomicBool::new(false)), &dialogs).and_then(|lua| {
        let result = call::<()>(&lua, "trigger", ());
        // Nothing can answer a dialog once trigger() has returned.
        dialogs.borrow_mut().delete_all(&descriptor.name, host.as_ref());
        drop(lua);
        result
    });
    host.stopped(&descriptor.name);
    result
}

/// A state with the standard libraries VLC gives extensions (all but
/// `debug` and `package`), the `vlc` table, and the script loaded.
fn prepared(
    descriptor: &Descriptor,
    host: &Arc<dyn Host>,
    watch: &Arc<Watch>,
    limits: Limits,
    leaving: &Arc<AtomicBool>,
    dialogs: &Rc<RefCell<dialog::Dialogs>>,
) -> Result<Lua, String> {
    let libs = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::OS | StdLib::IO;
    let lua = state(libs, limits.memory, watch)?;
    let context = api::Context {
        name: descriptor.name.clone(),
        host: host.clone(),
        watch: watch.clone(),
        limits,
        leaving: leaving.clone(),
        dialogs: dialogs.clone(),
    };
    api::install(&lua, &context).map_err(|e| e.to_string())?;
    load(&lua, &descriptor.path, &descriptor.source)?;
    Ok(lua)
}

/// The extension's thread: `activate()`, then one hook per command until it
/// is told to stop, stops itself, or runs past its limits.
fn run(descriptor: &Descriptor, host: Arc<dyn Host>, watch: &Arc<Watch>, limits: Limits, inbox: &Receiver<Command>, started: &Sender<Result<(), String>>, alive: &AtomicBool) {
    let name = descriptor.name.as_str();
    let leaving = Arc::new(AtomicBool::new(false));
    let dialogs = Rc::new(RefCell::new(dialog::Dialogs::default()));
    let lua = prepared(descriptor, &host, watch, limits, &leaving, &dialogs).and_then(|lua| {
        watch.allow(limits.call);
        call::<()>(&lua, "activate", ()).map(|()| lua)
    });
    let lua = match lua {
        Ok(lua) => lua,
        Err(e) => {
            dialogs.borrow_mut().delete_all(name, host.as_ref());
            alive.store(false, Ordering::Relaxed);
            host.stopped(name);
            let _ = started.send(Err(e));
            return;
        }
    };
    dialogs.borrow_mut().flush(name, host.as_ref());
    let _ = started.send(Ok(()));

    let capabilities = &descriptor.capabilities;
    // Whether the script should get its `deactivate()` on the way out.
    let mut orderly = false;
    loop {
        if leaving.load(Ordering::Relaxed) {
            orderly = true;
            break;
        }
        let Ok(command) = inbox.recv() else { break };
        if watch.cancelled.load(Ordering::Relaxed) {
            break;
        }
        watch.allow(limits.call);
        let result = match command {
            Command::Menu(reply) => {
                let entries = menu(&lua);
                let _ = reply.send(entries);
                Ok(())
            }
            Command::TriggerMenu(id) => call::<()>(&lua, "trigger_menu", id),
            Command::InputChanged if capabilities.input_listener => call::<()>(&lua, "input_changed", ()),
            Command::PlayingChanged(status) if capabilities.playing_listener => call::<()>(&lua, "playing_changed", status),
            Command::MetaChanged if capabilities.meta_listener => call::<()>(&lua, "meta_changed", ()),
            Command::InputChanged | Command::PlayingChanged(_) | Command::MetaChanged => Ok(()),
            Command::Dialog(DialogEvent::Pressed { dialog, button, values }) => {
                let callback = {
                    let mut dialogs = dialogs.borrow_mut();
                    dialogs.apply(dialog, &values);
                    dialogs.callback(&lua, button)
                };
                match callback {
                    Some(callback) => callback.call::<()>(()).map_err(|e| format!("a button's function: {e}")),
                    None => Ok(()),
                }
            }
            Command::Dialog(DialogEvent::Closed { dialog }) => {
                let known = dialogs.borrow_mut().closed(dialog);
                // VLC calls the script's close() when the user closes a dialog.
                if known { call_if_defined(&lua, "close", ()) } else { Ok(()) }
            }
            Command::Deactivate => {
                orderly = true;
                break;
            }
        };
        if watch.cancelled.load(Ordering::Relaxed) {
            break;
        }
        if watch.over() {
            host.log(name, Level::Error, "The extension took too long and was stopped.");
            break;
        }
        // A hook that fails is reported; the extension stays active, as in VLC.
        if let Err(e) = result {
            host.log(name, Level::Warning, &e);
        }
        dialogs.borrow_mut().flush(name, host.as_ref());
    }
    if orderly {
        watch.allow(limits.call);
        if let Err(e) = call::<()>(&lua, "deactivate", ()) {
            host.log(name, Level::Warning, &e);
        }
    }
    dialogs.borrow_mut().delete_all(name, host.as_ref());
    drop(lua);
    alive.store(false, Ordering::Relaxed);
    host.stopped(name);
}

/// The script's `menu()`: a table of entries, whose keys are the ids.
fn menu(lua: &Lua) -> Result<Vec<(i64, String)>, String> {
    let table: Value = call(lua, "menu", ())?;
    let Value::Table(table) = table else {
        return Err("function menu() did not return a table".into());
    };
    let mut entries = Vec::new();
    for pair in table.pairs::<i64, String>() {
        entries.push(pair.map_err(|_| "an entry in the menu table is invalid".to_string())?);
    }
    entries.sort();
    Ok(entries)
}

#[cfg(test)]
mod tests;
