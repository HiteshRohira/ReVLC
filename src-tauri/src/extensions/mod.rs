//! VLC-style Lua extensions: scripts with `descriptor()`, `activate()` and
//! the other hooks VLC calls, written against VLC's `vlc.*` API. Each runs
//! in its own Lua 5.1 interpreter (the Lua that VLC 3 ships) on its own
//! thread, and reaches the player only through [`Host`].
//!
//! [`Manager`] is what the app uses: it finds the extensions in a folder,
//! remembers which ones the user allowed, and starts and stops them.

// Lua leaves a failed call with longjmp, which on Windows unwinds the stack.
#[cfg(panic = "abort")]
compile_error!("With panic = \"abort\", any error in an add-on ends the app on Windows. Build with panic = \"unwind\".");

mod api;
pub mod catalog;
mod dialog;
mod fault;
mod ipc;
mod manager;
mod patterns;
mod revlc;
mod site;
mod stream;
mod strings;
pub mod torrent;
mod torrent_files;
mod ui;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use mlua::chunk::ChunkMode;
use mlua::{Function, HookTriggers, Lua, LuaOptions, RegistryKey, StdLib, Table, Value, VmState};
use sha2::{Digest, Sha256};

use crate::history::Place;

pub use catalog::CatalogItem;
pub use dialog::{DialogView, WidgetValue};
use fault::{Fault, Kind};
pub use manager::{Info, Listing, LogLine, MAX_INSTALL_BYTES, Manager, MenuGroup};
pub use site::Site;
pub use torrent::{Owner, TorrentManager};
pub use ui::{Change, Event, View};

/// How often a running script is checked against its limits, in Lua instructions.
const CHECK_EVERY: u32 = 1_000;
/// The same for a file that's only looked at, which may be anyone's: with
/// long texts, one instruction can take a tenth of a second.
const SCAN_CHECK_EVERY: u32 = 100;
/// The stack a script's thread has. Lua's own limits on how deep calls may
/// go hold for each coroutine, so with the most there can be inside each
/// other (see [`PRELUDE`]) it needs more than a thread usually has.
const STACK: usize = 64 << 20;

/// The longest text of a script's that's kept, in bytes: what it says of
/// itself, and each line under Messages.
const LONGEST: usize = 10_000;

/// `text`, or as much of it as is kept.
fn clip(mut text: String) -> String {
    if text.len() > LONGEST {
        text.truncate(text.floor_char_boundary(LONGEST));
        text.push('…');
        text.shrink_to_fit();
    }
    text
}

/// What a script may use before it is stopped.
#[derive(Clone, Copy)]
struct Limits {
    /// For `descriptor()`, which runs for every file on each scan.
    scan: Duration,
    /// For any other hook. VLC asks the user after 10 seconds.
    call: Duration,
    /// How much longer than `call` it may take to start before nothing waits
    /// for it: a web request, or a call that doesn't return.
    grace: Duration,
    /// The longest it may take to start in all, however often it asks for
    /// more time (`vlc.keep_alive()` and the like).
    start: Duration,
    /// Bytes of Lua memory.
    memory: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self { scan: Duration::from_secs(2), call: Duration::from_secs(10), grace: Duration::from_secs(12), start: Duration::from_secs(30), memory: 64 << 20 }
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
    /// Its links that don't play wait in the player for it to offer another.
    pub link_listener: bool,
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
    pub failed: Vec<(String, Fault)>,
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

/// A link to play under a name of its own.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NewLink {
    pub url: String,
    pub title: String,
    /// The address of a picture of it.
    pub art: String,
    /// What it's a link to. Links with one id share a place in the history.
    pub id: String,
    /// What it's one of, such as a series: Home shows only the last one played.
    pub group: String,
    /// What its server wants to be sent.
    pub headers: Vec<(String, String)>,
    /// Given back with the link later, for the extension's own use.
    pub data: serde_json::Value,
}

/// One of the extension's links, open in the player.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OpenLink {
    pub url: String,
    pub title: String,
    pub id: String,
    pub data: serde_json::Value,
    /// It didn't play.
    pub failed: bool,
}

/// A live history entry exposed to extensions (`revlc.history` / `revlc.merge_history`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HistoryEntry {
    pub uri: String,
    pub title: String,
    /// In seconds.
    pub position: f64,
    /// In seconds.
    pub length: f64,
    /// Unix seconds.
    pub updated: u64,
    pub finished: bool,
}

/// One item in a saved playlist exposed to extensions.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlaylistItem {
    pub uri: String,
    pub title: String,
}

/// A saved playlist exposed to extensions (`revlc.playlists` / `revlc.merge_playlists`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlaylistEntry {
    pub id: String,
    pub name: String,
    pub updated: u64,
    pub items: Vec<PlaylistItem>,
}

/// Called with whether the link took over, or why it doesn't play.
pub type Switched = Box<dyn FnOnce(Result<bool, String>) + Send>;

/// What extensions can ask of the player. The app implements it; tests use
/// a recording stand-in.
pub trait Host: Send + Sync + 'static {
    fn log(&self, extension: &str, level: Level, text: &str);
    /// The extension is no longer running, whatever ended it.
    fn stopped(&self, extension: &str);
    fn playing(&self) -> Option<Playing>;
    fn status(&self) -> Status;
    /// The host for one extension, which is about to start, if each has its own.
    fn for_extension(&self, _extension: &str) -> Option<Arc<dyn Host>> {
        None
    }
    /// Has the extension stay with the window it acts on now, whatever is in
    /// front, or go with the others again.
    fn stay(&self, _on: bool) {}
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
    /// Something the extension shows in the window changed.
    fn shown(&self, extension: &str, change: Change);
    /// The extension ended: nothing it showed is left.
    fn shown_gone(&self, extension: &str);
    /// Says something in the window for a moment.
    fn notify(&self, text: &str, error: bool);
    /// What the user still has to do before the extension works, such as
    /// signing in, or `None` once that's done.
    fn setup(&self, _extension: &str, _step: Option<String>) {}
    /// Opens a web address in the browser.
    fn browse(&self, url: &str);
    /// Plays a link now, or adds it to the queue.
    fn play_link(&self, extension: &str, link: NewLink, play: bool) -> Result<(), String>;
    /// Has a link follow `after`, if that's playing and nothing else follows it.
    fn line_up(&self, extension: &str, after: &str, link: NewLink) -> bool;
    /// Where the extension's links were left elsewhere, by their ids.
    fn left_elsewhere(&self, extension: &str, places: HashMap<String, Place>);
    /// What's open, if it's one of the extension's links.
    fn link(&self, extension: &str) -> Option<OpenLink>;
    /// The extension is uninstalled with what it saved: what's remembered of
    /// its links goes too.
    fn forget_links(&self, _extension: &str) {}
    /// Plays a link in the place of the extension's one that's open, and
    /// from where it was, once the new one's server has answered.
    fn switch_link(&self, extension: &str, link: NewLink, done: Switched);
    /// Live history entries, most recent first.
    fn history(&self) -> Vec<HistoryEntry> {
        Vec::new()
    }
    /// Merges remote history entries into the live history. Returns merged count.
    fn merge_history(&self, _entries: Vec<HistoryEntry>) -> Result<usize, String> {
        Ok(0)
    }
    /// Live saved playlists.
    fn playlists(&self) -> Vec<PlaylistEntry> {
        Vec::new()
    }
    /// Merges remote saved playlists. Returns merged count.
    fn merge_playlists(&self, _lists: Vec<PlaylistEntry>) -> Result<usize, String> {
        Ok(0)
    }
    /// Opens a local file or folder in the OS file manager / default app.
    fn open_path(&self, _path: &str) -> Result<(), String> {
        Err("not available".into())
    }
    /// Adds a local folder to ReVLC's media library.
    fn add_library_folder(&self, _path: &str) -> Result<(), String> {
        Err("not available".into())
    }
    /// Shared lazy BitTorrent manager, if available.
    fn torrent_manager(&self) -> Option<Arc<TorrentManager>> {
        None
    }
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

    /// How long ago its time was over, if it is.
    fn late(&self) -> Option<Duration> {
        Instant::now().checked_duration_since(*self.deadline.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// An error once the extension is off.
    fn on(&self) -> mlua::Result<()> {
        if self.cancelled.load(Ordering::Relaxed) { Err(mlua::Error::runtime("the add-on is off")) } else { Ok(()) }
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
local stopping, off, pcall_, xpcall_ = __revlc_stopping, __revlc_off, pcall, xpcall
__revlc_stopping, __revlc_off = nil, nil
-- Once a script is to stop, the error that stops it can't be caught: a
-- pcall, xpcall or coroutine that caught it raises it again.
do
  local function check(...)
    if stopping() then error_("the script took too long and was stopped", 0) end
    return ...
  end
  pcall = function(...) return check(pcall_(...)) end
  xpcall = function(...) return check(xpcall_(...)) end
  if coroutine then
    -- Lua counts calls inside each other for each coroutine apart, so
    -- coroutines that resume others without end would fill the stack.
    local create, resume, depth = coroutine.create, coroutine.resume, 0
    local function back(...)
      depth = depth - 1
      return check(...)
    end
    local function go(co, ...)
      if type_(co) ~= "thread" then error_("bad argument #1 to 'resume' (coroutine expected)", 3) end
      if depth >= 50 then return false, "too many coroutines inside each other" end
      depth = depth + 1
      return back(resume(co, ...))
    end
    local function given(ok, ...)
      if ok then return ... end
      error_((...), type_((...)) == "string" and 3 or 0)
    end
    coroutine.resume = function(...) return go(...) end
    coroutine.wrap = function(f)
      local co = create(f)
      return function(...) return given(go(co, ...)) end
    end
  end
end
-- The time limit stops Lua code, and not what these do in one call.
newproxy = nil
do
  -- `f`, but the script stops before and after it if `over()`: each call can
  -- take a moment, and there can be many before the limit is looked at.
  local gsub_ = string.gsub
  local function watched(name, f, over)
    over = over or stopping
    local function check()
      if over() then error_("the script took too long and was stopped", 0) end
    end
    local function given(ok, ...)
      check()
      if ok then return ... end
      local why = ...
      if type_(why) == "string" then why = gsub_(why, "'%?'", "'" .. name .. "'", 1) end
      error_(why, 3)
    end
    return function(...)
      check()
      return given(pcall_(f, ...))
    end
  end
  -- One that's turned off while it waits for a program or a file does
  -- nothing more to either.
  for _, functions in ipairs({ os or {}, io or {}, io and getmetatable(io.stdout) or {} }) do
    for name, f in pairs(functions) do
      if type_(f) == "function" and name:sub(1, 2) ~= "__" then functions[name] = watched(name, f, off) end
    end
  end
  local rep, tonumber_ = watched("rep", string.rep), tonumber
  string.rep = function(s, n)
    if s == "" then return "" end
    return rep(s, n)
  end
  for _, name in ipairs({ "upper", "lower", "reverse", "format" }) do string[name] = watched(name, string[name]) end
  for _, name in ipairs({ "concat", "maxn" }) do table[name] = watched(name, table[name]) end
  collectgarbage, loadstring = watched("collectgarbage", collectgarbage), watched("loadstring", loadstring)
  tonumber = watched("tonumber", tonumber)

  -- A small table can have a border (`#`) in the hundreds of millions. These
  -- go up to it, so they're Lua code where that's far.
  local FAR = 10000
  local insert, remove, foreach, foreachi, sort = table.insert, table.remove, table.foreach, table.foreachi, table.sort
  local select_, rawget_, rawset_, next_ = select, rawget, rawset, next
  table.insert = function(t, ...)
    local n = select_('#', ...)
    local at = n > 1 and tonumber_((...)) or 1
    if not (at > -1000 and at < 2^31) then error_("bad argument #2 to 'insert' (position out of bounds)", 2) end
    if n ~= 2 or type_(t) ~= "table" or #t - at < FAR then return insert(t, ...) end
    local _, value = ...
    at = at - at % 1
    for i = #t + 1, at + 1, -1 do rawset_(t, i, rawget_(t, i - 1)) end
    rawset_(t, at, value)
  end
  table.remove = function(t, ...)
    local at = tonumber_((...))
    if type_(t) ~= "table" or not at then return remove(t, ...) end
    local last = #t
    at = at - at % 1
    if not (at >= 1 and at <= last) then return end
    if last - at < FAR then return remove(t, at) end
    local value = rawget_(t, at)
    for i = at, last - 1 do rawset_(t, i, rawget_(t, i + 1)) end
    rawset_(t, last, nil)
    return value
  end
  table.foreach = function(t, f)
    if type_(t) ~= "table" or type_(f) ~= "function" then return foreach(t, f) end
    for key, value in next_, t do
      local result = f(key, value)
      if result ~= nil then return result end
    end
  end
  table.foreachi = function(t, f)
    if type_(t) ~= "table" or type_(f) ~= "function" then return foreachi(t, f) end
    for i = 1, #t do
      local result = f(i, rawget_(t, i))
      if result ~= nil then return result end
    end
  end
  -- The same steps as Lua's own, which gives what's equal the same order.
  local function sorted(t, from, to, less)
    local function swap(i, a, j, b)
      rawset_(t, i, b)
      rawset_(t, j, a)
    end
    while from < to do
      local a, b = rawget_(t, from), rawget_(t, to)
      if less(b, a) then swap(from, a, to, b) end
      if to - from == 1 then return end
      local middle = (from + to - (from + to) % 2) / 2
      a, b = rawget_(t, middle), rawget_(t, from)
      if less(a, b) then
        swap(middle, a, from, b)
      else
        b = rawget_(t, to)
        if less(b, a) then swap(middle, a, to, b) end
      end
      if to - from == 2 then return end
      local pivot = rawget_(t, middle)
      swap(middle, pivot, to - 1, rawget_(t, to - 1))
      local i, j = from, to - 1
      while true do
        i = i + 1
        a = rawget_(t, i)
        while less(a, pivot) do
          if i > to then error_("invalid order function for sorting", 0) end
          i = i + 1
          a = rawget_(t, i)
        end
        j = j - 1
        b = rawget_(t, j)
        while less(pivot, b) do
          if j < from then error_("invalid order function for sorting", 0) end
          j = j - 1
          b = rawget_(t, j)
        end
        if j < i then break end
        swap(i, a, j, b)
      end
      swap(to - 1, rawget_(t, to - 1), i, rawget_(t, i))
      if i - from < to - i then
        sorted(t, from, i - 1, less)
        from = i + 1
      else
        sorted(t, i + 1, to, less)
        to = i - 1
      end
    end
  end
  table.sort = function(t, less)
    if type_(t) ~= "table" or (less ~= nil and type_(less) ~= "function") then return sort(t, less) end
    sorted(t, 1, #t, less or function(a, b) return a < b end)
  end
end
require = function(name)
  error_("module '" .. tostring_(name) .. "' is not available: ReVLC add-ons cannot load modules", 2)
end
if os then os.exit = nil end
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

/// Whether `source` can be the text of a script. Compiled Lua is refused:
/// see [`PRELUDE`].
fn check_text(source: &[u8]) -> Result<(), Fault> {
    let wrong = |kind, detail: &str| Err(Fault::new(kind, detail));
    match source {
        [] => wrong(Kind::Empty, "the file is empty"),
        [0x1b, ..] => wrong(Kind::Compiled, "compiled Lua is not supported; it must be a .lua source file"),
        _ if fault::is_web_page(source) => wrong(Kind::WebPage, "the file starts as a web page does"),
        _ => Ok(()),
    }
}

/// A Lua state with the given libraries, whose scripts are stopped at
/// `watch`'s limits.
fn state(libs: StdLib, memory: usize, check_every: u32, watch: &Arc<Watch>) -> Result<Lua, String> {
    let lua = Lua::new_with(libs, LuaOptions::default()).map_err(|e| e.to_string())?;
    lua.set_memory_limit(memory).map_err(|e| e.to_string())?;
    let watching = watch.clone();
    // Global, so that coroutines the script makes are watched too.
    lua.set_global_hook(HookTriggers::new().every_nth_instruction(check_every), move |_, _| {
        if watching.over() { Err(mlua::Error::runtime("the script took too long and was stopped")) } else { Ok(VmState::Continue) }
    })
    .map_err(|e| e.to_string())?;
    let watching = watch.clone();
    let stopping = lua.create_function(move |_, ()| Ok(watching.over())).map_err(|e| e.to_string())?;
    lua.globals().set("__revlc_stopping", stopping).map_err(|e| e.to_string())?;
    let watching = watch.clone();
    let off = lua.create_function(move |_, ()| Ok(watching.on().is_err())).map_err(|e| e.to_string())?;
    lua.globals().set("__revlc_off", off).map_err(|e| e.to_string())?;
    patterns::install(&lua, watch, memory).map_err(|e| e.to_string())?;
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

/// Reads one extension's descriptor. VLC runs the script with every library
/// here; ReVLC gives it Lua's own (strings, tables, maths), which top-level
/// code often uses, but no files or programs: the user hasn't allowed it yet.
pub fn describe(path: &Path) -> Result<Descriptor, Fault> {
    describe_within(path, Limits::default())
}

fn describe_within(path: &Path, limits: Limits) -> Result<Descriptor, Fault> {
    describe_source(path, read(path)?, limits)
}

fn read(path: &Path) -> Result<Vec<u8>, Fault> {
    std::fs::read(path).map_err(|e| Fault::new(Kind::Unreadable, e.to_string()))
}

fn hash_of(source: &[u8]) -> String {
    Sha256::digest(source).iter().map(|b| format!("{b:02x}")).collect()
}

/// [`describe`] for a file that holds, or is to hold, `source`. On a thread
/// of its own, which isn't waited for if it doesn't end: whoever asks for
/// the list must get it, whatever is in the folder.
fn describe_source(path: &Path, source: Vec<u8>, limits: Limits) -> Result<Descriptor, Fault> {
    let (reply, answer) = mpsc::channel();
    let path = path.to_path_buf();
    thread::Builder::new()
        .name("add-on file".into())
        .stack_size(STACK)
        .spawn(move || {
            let _ = reply.send(describe_here(&path, source, limits));
        })
        .map_err(|e| Fault::broken(e.to_string()))?;
    answer.recv_timeout(limits.scan * 2).unwrap_or_else(|_| Err(Fault::broken("the script took too long and didn't stop")))
}

fn describe_here(path: &Path, source: Vec<u8>, limits: Limits) -> Result<Descriptor, Fault> {
    check_text(&source)?;
    let watch = Watch::new(limits.scan);
    let source: Arc<[u8]> = source.into();
    let hash = hash_of(&source);
    let lua = state(StdLib::TABLE | StdLib::STRING | StdLib::MATH, limits.memory, SCAN_CHECK_EVERY, &watch).map_err(Fault::broken)?;
    load(&lua, path, &source).map_err(|e| Fault::new(if source.contains(&0) { Kind::NotLua } else { Kind::Broken }, e))?;
    if !matches!(lua.globals().get("descriptor"), Ok(Value::Function(_))) {
        return Err(Fault::new(Kind::NotAddon, "function descriptor() not found"));
    }
    let table: Value = call(&lua, "descriptor", ()).map_err(Fault::broken)?;
    let Value::Table(table) = table else {
        return Err(Fault::broken("function descriptor() did not return a table"));
    };
    if let Ok(Some(needs)) = table.get::<Option<f64>>("revlc")
        && needs > f64::from(revlc::VERSION)
    {
        return Err(Fault::new(Kind::TooNew, format!("it needs revlc.version {needs}; this is {}", revlc::VERSION)));
    }
    let text = |key: &str| -> Option<String> { table.get::<Option<String>>(key).ok().flatten().map(clip) };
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
                "link-listener" => capabilities.link_listener = true,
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

/// What files were found to be, by name and hash, so that one that's known
/// isn't run again each time the folder is read.
type Described = HashMap<(String, String), (Instant, Result<Descriptor, Fault>)>;

/// How long a file that couldn't be used isn't tried again: the computer may
/// only have been too busy.
const USELESS: Duration = Duration::from_secs(60);

/// Every `.lua` file directly in `dir`, in name order. A missing folder is
/// an empty one.
fn scan(dir: &Path, known: &mut Described) -> Scan {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|entries| entries.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    paths.retain(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lua")));
    paths.sort();
    let mut scan = Scan::default();
    let mut there = Described::new();
    for path in paths {
        let name = file_name(&path);
        let described = read(&path).and_then(|source| {
            let key = (name.clone(), hash_of(&source));
            let before = known.remove(&key).filter(|(at, described)| described.is_ok() || at.elapsed() < USELESS);
            let (at, described) = before.unwrap_or_else(|| {
                let described = describe_source(&path, source, Limits::default());
                (Instant::now(), described)
            });
            there.insert(key, (at, described.clone()));
            described
        });
        match described {
            Ok(descriptor) => scan.found.push(descriptor),
            Err(e) => scan.failed.push((name, e)),
        }
    }
    *known = there;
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
    Shown(Event),
    /// One of its links didn't play, and why once that's known.
    LinkFailed(Option<String>),
    /// What a function in [`Waiting`] waited for.
    Answer(u64, Answer),
    /// Nothing: it's to see that it has been stopped.
    Wake,
    Deactivate,
}

/// What came of something a script didn't wait for.
enum Answer {
    Nothing,
    Bytes(Vec<u8>),
    Json(serde_json::Value),
    Failed(crate::web::Failure),
}

/// Web requests one extension has under way at once. Others wait.
const FETCHES: usize = 16;
/// How long the requests of an extension that ended still go out.
const LAST_WORDS: Duration = Duration::from_secs(5);

/// The web requests of one extension.
struct Requests {
    /// Whose turn it is.
    turns: tokio::sync::Semaphore,
    /// The same for what it sends in its `deactivate()`, which doesn't wait
    /// for what was asked before.
    last_turns: tokio::sync::Semaphore,
    /// It's in its `deactivate()`, or past it.
    leaving: AtomicBool,
    /// How many are on their way that tell a server something, which
    /// quitting waits for a moment. One that only asks can be cut off.
    telling: Mutex<usize>,
    told: Condvar,
}

impl Default for Requests {
    fn default() -> Self {
        Self { turns: tokio::sync::Semaphore::new(FETCHES), last_turns: tokio::sync::Semaphore::new(FETCHES), leaving: AtomicBool::new(false), telling: Mutex::new(0), told: Condvar::new() }
    }
}

impl Requests {
    /// Sends `request` when it's its turn, and gives what comes of it to
    /// `answer`. Not at all if the extension is gone by then.
    fn send(self: Arc<Self>, request: crate::web::Request, limit: usize, answer: impl FnOnce(Result<Vec<u8>, crate::web::Failure>) + Send + 'static) {
        let last = self.leaving.load(Ordering::Relaxed);
        let tells = last || request.method != reqwest::Method::GET;
        if tells {
            *self.telling.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        }
        tauri::async_runtime::spawn(async move {
            if let Ok(_turn) = if last { &self.last_turns } else { &self.turns }.acquire().await {
                answer(crate::web::ask(request, limit).await);
            }
            if tells {
                *self.telling.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
                self.told.notify_all();
            }
        });
    }

    /// The extension is off, though its thread hasn't ended: what waits for
    /// its turn isn't sent any more.
    fn end(&self) {
        self.turns.close();
        self.last_turns.close();
    }

    /// The extension has ended as it should: what it asked for still goes
    /// out, but not for long.
    fn left(self: &Arc<Self>) {
        let requests = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(LAST_WORDS).await;
            requests.turns.close();
            requests.last_turns.close();
        });
    }

    /// Waits up to `limit` for what the extension tells a server.
    fn told_within(&self, limit: Duration) {
        let telling = self.telling.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.told.wait_timeout_while(telling, limit, |telling| *telling > 0);
    }
}

/// The script's functions that are called when an answer comes.
#[derive(Default)]
struct Waiting {
    last: u64,
    functions: HashMap<u64, RegistryKey>,
    requests: Arc<Requests>,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        if !self.requests.leaving.load(Ordering::Relaxed) {
            self.requests.turns.close();
        }
    }
}

impl Waiting {
    fn add(&mut self, lua: &Lua, function: Function) -> mlua::Result<u64> {
        self.last += 1;
        self.functions.insert(self.last, lua.create_registry_value(function)?);
        Ok(self.last)
    }

    fn take(&mut self, lua: &Lua, id: u64) -> Option<Function> {
        let key = self.functions.remove(&id)?;
        let function = lua.registry_value(&key).ok();
        let _ = lua.remove_registry_value(key);
        function
    }
}

/// Calls the function that waited for `answer` with it, or with nil and why
/// there's none.
fn answered(lua: &Lua, function: Function, answer: Answer) -> mlua::Result<()> {
    let mut status = None;
    let given = match answer {
        Answer::Nothing => return function.call(()),
        Answer::Bytes(body) => lua.create_string(body).map(Value::String).map_err(|e| e.to_string()),
        Answer::Json(value) => ui::to_lua(lua, &value).map_err(|e| e.to_string()),
        Answer::Failed(failure) => {
            status = failure.status;
            Err(failure.why)
        }
    };
    match given {
        Ok(value) => function.call((value, Value::Nil)),
        Err(why) => function.call((Value::Nil, why, status)),
    }
}

/// What one running script has open: kept on its thread.
#[derive(Clone, Default)]
struct Kept {
    dialogs: Rc<RefCell<dialog::Dialogs>>,
    shown: Rc<RefCell<ui::Shown>>,
    waiting: Rc<RefCell<Waiting>>,
}

impl Kept {
    fn flush(&self, name: &str, host: &dyn Host) {
        self.dialogs.borrow_mut().flush(name, host);
        self.shown.borrow_mut().flush(name, host);
    }

    fn end(&self, name: &str, host: &dyn Host) {
        self.dialogs.borrow_mut().delete_all(name, host);
        host.shown_gone(name);
    }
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

/// Why an extension isn't on.
pub enum NotStarted {
    Failed(String),
    /// Its `activate()` hasn't returned: it ends once it does.
    Stuck(Extension),
}

impl std::fmt::Display for NotStarted {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Self::Failed(why) => why,
            Self::Stuck(_) => "the add-on took too long to start",
        })
    }
}

impl std::fmt::Debug for NotStarted {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{self}")
    }
}

/// An activated extension. Dropping it ends the script without calling its
/// `deactivate()`.
pub struct Extension {
    commands: Sender<Command>,
    watch: Arc<Watch>,
    alive: Arc<AtomicBool>,
    ended: Arc<Ended>,
    requests: Arc<Requests>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Extension {
    /// Starts the extension on its own thread and waits for its
    /// `activate()` to return.
    pub fn activate(descriptor: &Descriptor, host: Arc<dyn Host>) -> Result<Self, NotStarted> {
        Self::activate_within(descriptor, host, Limits::default())
    }

    fn activate_within(descriptor: &Descriptor, host: Arc<dyn Host>, limits: Limits) -> Result<Self, NotStarted> {
        let (commands, inbox) = mpsc::channel();
        let (started, start) = mpsc::channel();
        let watch = Watch::new(limits.call);
        let alive = Arc::new(AtomicBool::new(true));
        let ended = Arc::new(Ended::default());
        let (descriptor, watching, living, ending) = (descriptor.clone(), watch.clone(), alive.clone(), ended.clone());
        let requests = Arc::new(Requests::default());
        let (own, asking) = (commands.clone(), requests.clone());
        let thread = thread::Builder::new()
            .name(format!("extension {}", descriptor.name))
            .stack_size(STACK)
            .spawn(move || {
                run(&descriptor, host, &watching, limits, (own, &inbox, asking), &started, &living);
                ending.set();
            })
            .map_err(|e| NotStarted::Failed(e.to_string()))?;
        let extension = Self { commands, watch, alive, ended, requests, thread: Mutex::new(Some(thread)) };
        let began = Instant::now();
        loop {
            match start.recv_timeout(Duration::from_millis(250)) {
                Ok(Ok(())) => return Ok(extension),
                Ok(Err(e)) => return Err(NotStarted::Failed(e)),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(NotStarted::Failed("the add-on stopped while starting".into())),
                Err(mpsc::RecvTimeoutError::Timeout) if began.elapsed() > limits.start || extension.watch.late().is_some_and(|late| late > limits.grace) => {
                    extension.cancel();
                    extension.requests.end();
                    return Err(NotStarted::Stuck(extension));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }

    /// Has the script stop at its next instruction.
    fn cancel(&self) {
        self.watch.cancelled.store(true, Ordering::Relaxed);
        let _ = self.commands.send(Command::Wake);
    }

    /// False once the script has ended, by itself or because it was stopped.
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    /// True once its thread has done all it does.
    pub fn has_ended(&self) -> bool {
        self.ended.wait(Duration::ZERO)
    }

    /// The entries of the extension's menu, each with the id to pass to
    /// [`Extension::trigger_menu`]. Waits up to `limit` for the hook running
    /// now, if any, and for menu().
    pub fn menu_within(&self, limit: Duration) -> Result<Vec<(i64, String)>, String> {
        let (reply, answer) = mpsc::channel();
        self.commands.send(Command::Menu(reply)).map_err(|_| "the add-on is not running".to_string())?;
        match answer.recv_timeout(limit) {
            Ok(entries) => entries,
            Err(mpsc::RecvTimeoutError::Timeout) => Err("busy".into()),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err("the add-on is not running".into()),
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

    /// The user did something in a page or panel of the extension's.
    pub fn used(&self, event: Event) {
        let _ = self.commands.send(Command::Shown(event));
    }

    pub fn link_failed(&self, why: Option<String>) {
        let _ = self.commands.send(Command::LinkFailed(why));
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
            self.requests.end();
            false
        }
    }
}

impl Extension {
    /// [`Extension::deactivate_within`] when quitting. What the script tells a
    /// server then gets a moment to arrive: up to `sending`, if that's left
    /// of `limit`.
    pub fn quit_within(&self, limit: Duration, sending: Duration) {
        let by = Instant::now() + limit;
        if self.deactivate_within(limit) {
            self.requests.told_within(sending.min(by.saturating_duration_since(Instant::now())));
        }
    }
}

impl Drop for Extension {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Runs a trigger-only extension's `trigger()` once, and waits for it.
pub fn trigger(descriptor: &Descriptor, host: Arc<dyn Host>) -> Result<(), String> {
    trigger_within(descriptor, host, Limits::default())
}

fn trigger_within(descriptor: &Descriptor, host: Arc<dyn Host>, limits: Limits) -> Result<(), String> {
    let descriptor = descriptor.clone();
    let work = move || trigger_here(&descriptor, host, limits);
    let thread = thread::Builder::new().name("extension once".into()).stack_size(STACK).spawn(work).map_err(|e| e.to_string())?;
    thread.join().unwrap_or_else(|_| Err("the add-on stopped".into()))
}

fn trigger_here(descriptor: &Descriptor, host: Arc<dyn Host>, limits: Limits) -> Result<(), String> {
    let watch = Watch::new(limits.call);
    let kept = Kept::default();
    let result = prepared(descriptor, &host, &watch, limits, &Arc::new(AtomicBool::new(false)), &kept, None).and_then(|lua| {
        let result = call::<()>(&lua, "trigger", ());
        // Nothing can answer a dialog once trigger() has returned.
        kept.end(&descriptor.name, host.as_ref());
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
    kept: &Kept,
    commands: Option<Sender<Command>>,
) -> Result<Lua, String> {
    let libs = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::OS | StdLib::IO;
    let lua = state(libs, limits.memory, CHECK_EVERY, watch)?;
    let context = api::Context {
        name: descriptor.name.clone(),
        host: host.clone(),
        watch: watch.clone(),
        limits,
        leaving: leaving.clone(),
        dialogs: kept.dialogs.clone(),
        shown: kept.shown.clone(),
        waiting: kept.waiting.clone(),
        commands,
    };
    api::install(&lua, &context).and_then(|()| revlc::install(&lua, &context)).map_err(|e| e.to_string())?;
    load(&lua, &descriptor.path, &descriptor.source)?;
    Ok(lua)
}

/// The extension's thread: `activate()`, then one hook per command until it
/// is told to stop, stops itself, or runs past its limits.
fn run(
    descriptor: &Descriptor,
    host: Arc<dyn Host>,
    watch: &Arc<Watch>,
    limits: Limits,
    (commands, inbox, requests): (Sender<Command>, &Receiver<Command>, Arc<Requests>),
    started: &Sender<Result<(), String>>,
    alive: &AtomicBool,
) {
    let name = descriptor.name.as_str();
    let leaving = Arc::new(AtomicBool::new(false));
    let kept = Kept::default();
    kept.waiting.borrow_mut().requests = requests.clone();
    let dialogs = &kept.dialogs;
    let lua = prepared(descriptor, &host, watch, limits, &leaving, &kept, Some(commands)).and_then(|lua| {
        watch.allow(limits.call);
        call::<()>(&lua, "activate", ()).map(|()| lua)
    });
    // Given up on meanwhile: it shows nothing any more.
    let lua = lua.and_then(|lua| if watch.cancelled.load(Ordering::Relaxed) { Err("the add-on took too long to start".into()) } else { Ok(lua) });
    let lua = match lua {
        Ok(lua) => lua,
        Err(e) => {
            kept.end(name, host.as_ref());
            alive.store(false, Ordering::Relaxed);
            host.stopped(name);
            let _ = started.send(Err(e));
            return;
        }
    };
    kept.flush(name, host.as_ref());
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
            Command::Shown(event) => {
                // Not borrowed while the function runs: it shows things too.
                let answer = kept.shown.borrow_mut().answer(&lua, event);
                match answer {
                    Some((function, args)) => args
                        .iter()
                        .map(|arg| ui::to_lua(&lua, arg))
                        .collect::<mlua::Result<mlua::Variadic<Value>>>()
                        .and_then(|args| function.call::<()>(args))
                        .map_err(|e| format!("a page's function: {e}")),
                    None => Ok(()),
                }
            }
            Command::LinkFailed(why) if capabilities.link_listener => call::<()>(&lua, "link_failed", why),
            Command::Answer(id, answer) => {
                let function = kept.waiting.borrow_mut().take(&lua, id);
                function.map_or(Ok(()), |f| answered(&lua, f, answer).map_err(|e| format!("a function called later: {e}")))
            }
            Command::LinkFailed(_) | Command::Wake => Ok(()),
            Command::Deactivate => {
                orderly = true;
                break;
            }
        };
        if watch.cancelled.load(Ordering::Relaxed) {
            break;
        }
        if watch.over() {
            host.log(name, Level::Error, "The add-on took too long and was stopped.");
            break;
        }
        // A hook that fails is reported; the extension stays active, as in VLC.
        if let Err(e) = result {
            host.log(name, Level::Warning, &e);
        }
        kept.flush(name, host.as_ref());
    }
    if orderly {
        watch.allow(limits.call);
        requests.leaving.store(true, Ordering::Relaxed);
        if let Err(e) = call::<()>(&lua, "deactivate", ()) {
            host.log(name, Level::Warning, &e);
        }
        requests.left();
    }
    kept.end(name, host.as_ref());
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
