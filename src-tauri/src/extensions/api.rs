//! The `vlc` table: the part of VLC 3's Lua extension API that ReVLC
//! supports, each function backed by [`Host`]. See `docs/extensions.md`
//! for the list.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use mlua::{FromLuaMulti, IntoLuaMulti, Lua, Table, Value, Variadic};

use super::dialog::{Cell, Dialogs};
use super::stream::{self, Reader};
use super::{strings, Host, Level, Limits, Modes, NewItem, QueueItem, Status, Watch};

/// What every function of one extension's `vlc` table works with.
pub(super) struct Context {
    /// The extension's file name.
    pub name: String,
    pub host: Arc<dyn Host>,
    pub watch: Arc<Watch>,
    pub limits: Limits,
    /// Set by `vlc.deactivate()`.
    pub leaving: Arc<AtomicBool>,
    pub dialogs: Rc<RefCell<Dialogs>>,
    pub shown: Rc<RefCell<super::ui::Shown>>,
    pub waiting: Rc<RefCell<super::Waiting>>,
    /// Where answers to what the script doesn't wait for go. A script that
    /// runs once has nobody there for them.
    pub commands: Option<std::sync::mpsc::Sender<super::Command>>,
}

/// VLC's version, as `vlc.misc.version()` gives it: scripts compare it to
/// decide which API to use, and ReVLC implements VLC 3's.
const VLC_VERSION: &str = "3.0.21 ReVLC";
/// The ids of `vlc.playlist.get()`'s nodes. Items' ids are their places in
/// the queue, from 1, so the nodes' are 0 and below.
const PLAYLIST_NODE: i64 = 0;
const ROOT_NODE: i64 = -1;
const LIBRARY_NODE: i64 = -2;

/// How much `vlc.volume.up()` and `down()` change the volume per step, in
/// VLC's units (256 is 100%), as VLC's default `volume-step`.
const VOLUME_STEP: f64 = 12.8;

/// The key in an object table that says which object it stands for.
const OBJECT: &str = "__revlc_object";
/// The keys in dialog and widget tables that hold their ids.
const ID: &str = "__revlc_id";
const DIALOG: &str = "__revlc_dialog";

fn err(text: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(text.into())
}

/// Any value as text, the way Lua's `tostring` would for strings and
/// numbers; nil and the rest are empty.
fn text(lua: &Lua, value: Value) -> mlua::Result<String> {
    Ok(lua.coerce_string(value)?.map(|s| s.to_string_lossy()).unwrap_or_default())
}

fn number(lua: &Lua, value: Value) -> mlua::Result<Option<f64>> {
    lua.coerce_number(value)
}

/// The `n`th argument as an integer, if it is a number.
fn int_arg(lua: &Lua, args: &[Value], n: usize) -> mlua::Result<Option<i32>> {
    match args.get(n) {
        Some(v @ (Value::Number(_) | Value::Integer(_) | Value::String(_))) => Ok(number(lua, v.clone())?.map(|n| n as i32)),
        _ => Ok(None),
    }
}

fn cell(lua: &Lua, args: &[Value], from: usize) -> mlua::Result<Cell> {
    Ok(Cell { col: int_arg(lua, args, from)?, row: int_arg(lua, args, from + 1)?, col_span: int_arg(lua, args, from + 2)?, row_span: int_arg(lua, args, from + 3)? })
}

/// A dialog's or widget's id from its table.
fn id_of(value: &Value, key: &str) -> mlua::Result<u64> {
    match value {
        Value::Table(t) => t.get::<Option<f64>>(key)?.map(|id| id as u64).ok_or_else(|| err("not a dialog or widget")),
        _ => Err(err("not a dialog or widget; call it with ':'")),
    }
}

/// Microseconds since ReVLC started, VLC's clock for `mdate()`.
fn mdate() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as f64
}

/// A script's Lua state, to make functions for it in. Once the extension is
/// off they do nothing any more: a script that was waiting for something
/// then goes on for a moment before it's stopped.
pub(super) struct Api<'a> {
    lua: &'a Lua,
    watch: Arc<Watch>,
}

impl<'a> Api<'a> {
    pub fn new(lua: &'a Lua, cx: &Context) -> Self {
        Self { lua, watch: cx.watch.clone() }
    }

    pub fn create_function<F, A, R>(&self, function: F) -> mlua::Result<mlua::Function>
    where
        F: Fn(&Lua, A) -> mlua::Result<R> + 'static,
        A: FromLuaMulti,
        R: IntoLuaMulti,
    {
        let watch = self.watch.clone();
        self.lua.create_function(move |lua, args: A| {
            watch.on()?;
            let result = function(lua, args)?;
            // It may have been turned off meanwhile.
            watch.on()?;
            Ok(result)
        })
    }
}

impl std::ops::Deref for Api<'_> {
    type Target = Lua;
    fn deref(&self) -> &Lua {
        self.lua
    }
}

pub(super) fn install(lua: &Lua, cx: &Context) -> mlua::Result<()> {
    let lua = &Api::new(lua, cx);
    let vlc = lua.create_table()?;
    vlc.set("msg", msg(lua, cx)?)?;

    // Takes effect once the running hook returns, as in VLC.
    let flag = cx.leaving.clone();
    vlc.set("deactivate", lua.create_function(move |_, ()| {
        flag.store(true, Ordering::Relaxed);
        Ok(true)
    })?)?;
    let (watching, limits) = (cx.watch.clone(), cx.limits);
    vlc.set("keep_alive", lua.create_function(move |_, ()| {
        watching.allow(limits.call);
        Ok(true)
    })?)?;

    vlc.set("input", input(lua, cx)?)?;
    vlc.set("playlist", playlist(lua, cx)?)?;
    vlc.set("volume", volume(lua, cx)?)?;
    vlc.set("osd", osd(lua, cx)?)?;
    vlc.set("object", object(lua, cx)?)?;
    vlc.set("var", var(lua, cx)?)?;
    vlc.set("misc", misc(lua, cx)?)?;
    vlc.set("config", config(lua, cx)?)?;
    let strings = strings_table(lua)?;
    let net = lua.create_table()?;
    // VLC 2's name for it, which older scripts still use.
    net.set("url_parse", strings.get::<Value>("url_parse")?)?;
    vlc.set("strings", strings)?;
    vlc.set("net", net)?;
    let (open, memory) = streams(lua, cx)?;
    vlc.set("stream", open)?;
    vlc.set("memory_stream", memory)?;
    vlc.set("dialog", dialog(lua, cx)?)?;
    lua.globals().set("vlc", vlc)
}

fn msg(lua: &Api, cx: &Context) -> mlua::Result<Table> {
    let msg = lua.create_table()?;
    for (function, level) in [("dbg", Level::Debug), ("info", Level::Info), ("warn", Level::Warning), ("err", Level::Error)] {
        let (host, name) = (cx.host.clone(), cx.name.clone());
        // One line per argument, as VLC logs them.
        msg.set(function, lua.create_function(move |lua, args: Variadic<Value>| {
            for arg in args {
                host.log(&name, level, &text(lua, arg)?);
            }
            Ok(())
        })?)?;
    }
    Ok(msg)
}

fn input(lua: &Api, cx: &Context) -> mlua::Result<Table> {
    let input = lua.create_table()?;
    let h = cx.host.clone();
    input.set("is_playing", lua.create_function(move |_, ()| Ok(h.playing().is_some()))?)?;
    let h = cx.host.clone();
    input.set("item", lua.create_function(move |lua, ()| {
        let Some(playing) = h.playing() else { return Ok(Value::Nil) };
        // A copy of the item as it is now, with VLC's methods.
        let item = lua.create_table()?;
        let uri = playing.uri.clone();
        item.set("uri", lua.create_function(move |_, _: Value| Ok(uri.clone()))?)?;
        let name = playing.name.clone();
        item.set("name", lua.create_function(move |_, _: Value| Ok(name.clone()))?)?;
        let duration = playing.duration;
        item.set("duration", lua.create_function(move |_, _: Value| Ok(duration))?)?;
        item.set("is_preparsed", lua.create_function(|_, _: Value| Ok(true))?)?;
        let metas = playing.metas.clone();
        item.set("metas", lua.create_function(move |lua, _: Value| {
            let table = lua.create_table()?;
            for (key, value) in &metas {
                table.set(key.as_str(), value.as_str())?;
            }
            Ok(table)
        })?)?;
        // Codec details and statistics are in ReVLC's own Media Information.
        item.set("info", lua.create_function(|lua, _: Value| lua.create_table())?)?;
        item.set("stats", lua.create_function(|lua, _: Value| lua.create_table())?)?;
        // Tags are read from the file; a script cannot change them.
        item.set("set_meta", lua.create_function(|_, _: Variadic<Value>| Ok(()))?)?;
        Ok(Value::Table(item))
    })?)?;
    let h = cx.host.clone();
    input.set("add_subtitle", lua.create_function(move |lua, location: Value| {
        let location = text(lua, location)?;
        Ok(match h.add_subtitle(&location) {
            Ok(()) => (Value::Boolean(true), Value::Nil),
            Err(e) => (Value::Nil, Value::String(lua.create_string(e)?)),
        })
    })?)?;
    Ok(input)
}

/// The queue items a script passed to `vlc.playlist.add()` or `enqueue()`.
fn new_items(lua: &Lua, list: Table) -> mlua::Result<Vec<NewItem>> {
    let mut items = Vec::new();
    for entry in list.sequence_values::<Value>() {
        let item = match entry? {
            Value::Table(t) => {
                let uri = text(lua, t.get("path")?)?;
                if uri.is_empty() {
                    return Err(err("a playlist item needs a path"));
                }
                let name = match t.get::<Value>("name")? {
                    Value::Nil => t.get::<Option<String>>("title")?,
                    v => Some(text(lua, v)?),
                };
                let mut options = Vec::new();
                if let Some(list) = t.get::<Option<Table>>("options")? {
                    for option in list.sequence_values::<Value>() {
                        options.push(text(lua, option?)?);
                    }
                }
                NewItem { uri, name, options }
            }
            v @ Value::String(_) => NewItem { uri: text(lua, v)?, name: None, options: Vec::new() },
            _ => return Err(err("a playlist item must be a table with a path")),
        };
        items.push(item);
    }
    Ok(items)
}

/// A queue item as `vlc.playlist.get()` shows it. Ids count from 1.
fn queue_item(lua: &Lua, index: usize, item: &super::QueueItem) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("id", index as f64 + 1.0)?;
    t.set("path", item.uri.as_str())?;
    t.set("name", item.name.as_str())?;
    t.set("duration", -1.0)?;
    t.set("flags", lua.create_table()?)?;
    Ok(t)
}

/// "on" or true sets a mode, "off" or false clears it, nothing toggles it.
fn mode_arg(lua: &Lua, value: Value, current: bool) -> mlua::Result<bool> {
    Ok(match value {
        Value::Nil => !current,
        Value::Boolean(b) => b,
        v => !matches!(text(lua, v)?.as_str(), "off" | "false" | "0"),
    })
}

fn playlist(lua: &Api, cx: &Context) -> mlua::Result<Table> {
    let playlist = lua.create_table()?;
    type Verb = fn(&dyn Host);
    let verbs: [(&str, Verb); 5] = [
        ("play", |h| h.play()),
        ("pause", |h| h.toggle_pause()),
        ("stop", |h| h.stop()),
        ("next", |h| h.next()),
        ("prev", |h| h.previous()),
    ];
    for (function, verb) in verbs {
        let h = cx.host.clone();
        playlist.set(function, lua.create_function(move |_, ()| {
            verb(h.as_ref());
            Ok(())
        })?)?;
    }
    let h = cx.host.clone();
    playlist.set("status", lua.create_function(move |_, ()| {
        Ok(match h.status() {
            Status::Stopped => "stopped",
            Status::Playing => "playing",
            Status::Paused => "paused",
        })
    })?)?;
    for (function, play) in [("add", true), ("enqueue", false)] {
        let h = cx.host.clone();
        playlist.set(function, lua.create_function(move |lua, list: Table| {
            let items = new_items(lua, list)?;
            let count = items.len();
            h.enqueue(items, play).map_err(err)?;
            Ok(count)
        })?)?;
    }
    let h = cx.host.clone();
    playlist.set("clear", lua.create_function(move |_, ()| {
        h.clear();
        Ok(())
    })?)?;
    let h = cx.host.clone();
    playlist.set("current", lua.create_function(move |_, ()| Ok(h.queue().current.map_or(-1.0, |i| i as f64 + 1.0)))?)?;
    let h = cx.host.clone();
    let go = lua.create_function(move |_, id: f64| {
        if id.is_nan() || id < 1.0 {
            return Err(err("no such playlist item"));
        }
        h.play_index(id as usize - 1).map_err(err)?;
        Ok(0)
    })?;
    playlist.set("goto", go.clone())?;
    playlist.set("gotoitem", go)?;
    let h = cx.host.clone();
    // As VLC 3: an item by id (a number, or a string of one), the "playlist"
    // (or "normal") node, the "ml" ("media library") node, or with nothing
    // or "root", the root node holding both. The queue is the playlist node;
    // the media library is empty.
    playlist.set("get", lua.create_function(move |lua, which: Value| {
        let queue = h.queue();
        let node = |id: i64, name: &str, items: &[QueueItem]| -> mlua::Result<Table> {
            let node = lua.create_table()?;
            node.set("id", id)?;
            node.set("name", name)?;
            node.set("flags", lua.create_table()?)?;
            let children = lua.create_table()?;
            for (i, item) in items.iter().enumerate() {
                children.set(i + 1, queue_item(lua, i, item)?)?;
            }
            node.set("children", children)?;
            Ok(node)
        };
        let id = match &which {
            Value::Number(_) | Value::Integer(_) => number(lua, which.clone())?,
            Value::String(s) => s.to_str().ok().and_then(|s| s.trim().parse::<f64>().ok()),
            _ => None,
        };
        let what = match (id, &which) {
            // The nodes' own ids name them too.
            (Some(id), _) if id == ROOT_NODE as f64 => "root".to_string(),
            (Some(id), _) if id == PLAYLIST_NODE as f64 => "playlist".to_string(),
            (Some(id), _) if id == LIBRARY_NODE as f64 => "ml".to_string(),
            (Some(id), _) => {
                let index = id as usize;
                return match (id >= 1.0).then(|| queue.items.get(index - 1)).flatten() {
                    Some(item) => Ok(Value::Table(queue_item(lua, index - 1, item)?)),
                    None => Ok(Value::Nil),
                };
            }
            (None, Value::String(s)) => s.to_str().map(|s| s.to_ascii_lowercase()).unwrap_or_default(),
            _ => "root".to_string(),
        };
        match what.as_str() {
            "playlist" | "normal" => Ok(Value::Table(node(PLAYLIST_NODE, "Playlist", &queue.items)?)),
            "ml" | "media library" => Ok(Value::Table(node(LIBRARY_NODE, "Media Library", &[])?)),
            "root" => {
                let root = node(ROOT_NODE, "", &[])?;
                let children: Table = root.get("children")?;
                children.set(1, node(PLAYLIST_NODE, "Playlist", &queue.items)?)?;
                children.set(2, node(LIBRARY_NODE, "Media Library", &[])?)?;
                Ok(Value::Table(root))
            }
            // A services discovery module's name, in VLC: none here.
            _ => Ok(Value::Nil),
        }
    })?)?;
    type Mode = fn(&mut Modes) -> &mut bool;
    let modes: [(&str, Mode); 3] = [("random", |m| &mut m.random), ("loop", |m| &mut m.loop_all), ("repeat_", |m| &mut m.repeat_one)];
    for (function, field) in modes {
        let h = cx.host.clone();
        playlist.set(function, lua.create_function(move |lua, value: Value| {
            let mut modes = h.queue().modes;
            let on = mode_arg(lua, value, *field(&mut modes))?;
            *field(&mut modes) = on;
            // Looping the queue and repeating one item are one setting in ReVLC.
            if on && function == "loop" {
                modes.repeat_one = false;
            }
            if on && function == "repeat_" {
                modes.loop_all = false;
            }
            h.set_modes(modes);
            Ok(on)
        })?)?;
    }
    Ok(playlist)
}

fn volume(lua: &Api, cx: &Context) -> mlua::Result<Table> {
    let volume = lua.create_table()?;
    let h = cx.host.clone();
    volume.set("get", lua.create_function(move |_, ()| Ok(h.volume()))?)?;
    let h = cx.host.clone();
    volume.set("set", lua.create_function(move |_, level: f64| {
        h.set_volume(level as i32);
        Ok(())
    })?)?;
    for (function, sign) in [("up", 1.0), ("down", -1.0)] {
        let h = cx.host.clone();
        volume.set(function, lua.create_function(move |_, steps: Option<f64>| {
            let level = (h.volume() as f64 + sign * steps.unwrap_or(1.0) * VOLUME_STEP).round().clamp(0.0, 512.0) as i32;
            h.set_volume(level);
            Ok(level)
        })?)?;
    }
    Ok(volume)
}

fn osd(lua: &Api, cx: &Context) -> mlua::Result<Table> {
    let osd = lua.create_table()?;
    let h = cx.host.clone();
    // VLC's channel, position and duration arguments are accepted and ignored.
    osd.set("message", lua.create_function(move |lua, (message, _rest): (Value, Variadic<Value>)| {
        h.message(&text(lua, message)?);
        Ok(())
    })?)?;
    // VLC's icons and sliders: ReVLC's own controls show these already.
    osd.set("icon", lua.create_function(|_, _: Variadic<Value>| Ok(()))?)?;
    osd.set("slider", lua.create_function(|_, _: Variadic<Value>| Ok(()))?)?;
    osd.set("channel_register", lua.create_function(|_, ()| Ok(1))?)?;
    osd.set("channel_clear", lua.create_function(|_, _: Variadic<Value>| Ok(()))?)?;
    Ok(osd)
}

/// A table standing for one of VLC's objects, for `vlc.var`.
fn object_table(lua: &Lua, kind: &str) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set(OBJECT, kind)?;
    Ok(t)
}

fn object(lua: &Api, cx: &Context) -> mlua::Result<Table> {
    let object = lua.create_table()?;
    let h = cx.host.clone();
    // None while nothing is playing, as in VLC.
    object.set("input", lua.create_function(move |lua, ()| match h.status() {
        Status::Stopped => Ok(Value::Nil),
        _ => Ok(Value::Table(object_table(lua, "input")?)),
    })?)?;
    for kind in ["playlist", "libvlc"] {
        object.set(kind, lua.create_function(move |lua, ()| object_table(lua, kind))?)?;
    }
    let h = cx.host.clone();
    object.set("vout", lua.create_function(move |lua, ()| match h.status() {
        Status::Stopped => Ok(Value::Nil),
        _ => Ok(Value::Table(object_table(lua, "vout")?)),
    })?)?;
    let h = cx.host.clone();
    object.set("aout", lua.create_function(move |lua, ()| match h.status() {
        Status::Stopped => Ok(Value::Nil),
        _ => Ok(Value::Table(object_table(lua, "aout")?)),
    })?)?;
    Ok(object)
}

fn object_kind(value: &Value) -> mlua::Result<String> {
    match value {
        Value::Table(t) => Ok(t.get::<Option<String>>(OBJECT)?.unwrap_or_default()),
        Value::Nil => Err(err("vlc.var: the object is nil (is anything playing?)")),
        _ => Err(err("vlc.var: not an object")),
    }
}

fn var(lua: &Api, cx: &Context) -> mlua::Result<Table> {
    let var = lua.create_table()?;
    let h = cx.host.clone();
    var.set("get", lua.create_function(move |_, (object, name): (Value, String)| {
        let kind = object_kind(&object)?;
        Ok(match (kind.as_str(), name.as_str()) {
            ("input", "time") => Value::Number(h.position().time as f64 * 1000.0),
            ("input", "length") => Value::Number(h.position().length as f64 * 1000.0),
            ("input", "position") => {
                let p = h.position();
                Value::Number(if p.length > 0 { p.time as f64 / p.length as f64 } else { 0.0 })
            }
            ("input", "rate") => Value::Number(h.position().rate as f64),
            // VLC's input states: 2 playing, 3 paused, 4 ended.
            ("input", "state") => Value::Number(match h.status() {
                Status::Playing => 2.0,
                Status::Paused => 3.0,
                Status::Stopped => 4.0,
            }),
            ("playlist", "random") => Value::Boolean(h.queue().modes.random),
            ("playlist", "loop") => Value::Boolean(h.queue().modes.loop_all),
            ("playlist", "repeat") => Value::Boolean(h.queue().modes.repeat_one),
            ("aout" | "libvlc" | "playlist", "volume") => Value::Number(h.volume() as f64),
            _ => Value::Nil,
        })
    })?)?;
    let (h, name_) = (cx.host.clone(), cx.name.clone());
    var.set("set", lua.create_function(move |lua, (object, name, value): (Value, String, Value)| {
        let kind = object_kind(&object)?;
        let as_number = |v: Value| -> mlua::Result<f64> { number(lua, v)?.ok_or_else(|| err(format!("vlc.var.set: {name} needs a number"))) };
        match (kind.as_str(), name.as_str()) {
            ("input", "time") => h.seek((as_number(value)? / 1000.0) as i64),
            ("input", "position") => {
                let length = h.position().length;
                if length > 0 {
                    h.seek((as_number(value)?.clamp(0.0, 1.0) * length as f64) as i64);
                }
            }
            ("input", "rate") => h.set_rate(as_number(value)? as f32),
            ("playlist", mode @ ("random" | "loop" | "repeat")) => {
                let mut modes = h.queue().modes;
                let on = matches!(value, Value::Boolean(true)) || number(lua, value)?.is_some_and(|n| n != 0.0);
                match mode {
                    "random" => modes.random = on,
                    "loop" => (modes.loop_all, modes.repeat_one) = (on, modes.repeat_one && !on),
                    _ => (modes.repeat_one, modes.loop_all) = (on, modes.loop_all && !on),
                }
                h.set_modes(modes);
            }
            ("aout" | "libvlc" | "playlist", "volume") => h.set_volume(as_number(value)? as i32),
            _ => h.log(&name_, Level::Debug, &format!("vlc.var.set: {kind} has no variable {name} in ReVLC")),
        }
        Ok(())
    })?)?;
    var.set("inherit", lua.create_function(|_, _: Variadic<Value>| Ok(Value::Nil))?)?;
    Ok(var)
}

fn misc(lua: &Api, cx: &Context) -> mlua::Result<Table> {
    let misc = lua.create_table()?;
    misc.set("version", lua.create_function(|_, ()| Ok(VLC_VERSION))?)?;
    misc.set("copyright", lua.create_function(|_, ()| Ok("Copyright © the ReVLC authors; libVLC © the VideoLAN team"))?)?;
    misc.set("license", lua.create_function(|_, ()| Ok("GNU General Public License, version 3 or later"))?)?;
    misc.set("mdate", lua.create_function(|_, ()| Ok(mdate()))?)?;
    let (watch, limits) = (cx.watch.clone(), cx.limits);
    // Waits until `deadline` (from `mdate()`), at most one hook's time.
    misc.set("mwait", lua.create_function(move |_, deadline: f64| {
        let until = Instant::now() + Duration::from_micros((deadline - mdate()).clamp(0.0, limits.call.as_micros() as f64) as u64);
        while Instant::now() < until {
            if watch.cancelled.load(Ordering::Relaxed) {
                return Err(err("the add-on is stopping"));
            }
            std::thread::sleep((until - Instant::now()).min(Duration::from_millis(50)));
        }
        watch.allow(limits.call);
        Ok(())
    })?)?;
    let (watch, leaving) = (cx.watch.clone(), cx.leaving.clone());
    misc.set("should_die", lua.create_function(move |_, ()| Ok(watch.cancelled.load(Ordering::Relaxed) || leaving.load(Ordering::Relaxed)))?)?;
    let (h, name) = (cx.host.clone(), cx.name.clone());
    // Ending the app is the user's call, not an extension's.
    misc.set("quit", lua.create_function(move |_, ()| {
        h.log(&name, Level::Warning, "vlc.misc.quit() is not available in ReVLC");
        Ok(())
    })?)?;
    Ok(misc)
}

fn config(lua: &Api, cx: &Context) -> mlua::Result<Table> {
    let config = lua.create_table()?;
    // VLC's preferences are not ReVLC's.
    config.set("get", lua.create_function(|_, _: Variadic<Value>| Ok(Value::Nil))?)?;
    config.set("set", lua.create_function(|_, _: Variadic<Value>| Ok(()))?)?;
    let h = cx.host.clone();
    let data_dir = lua.create_function(move |_, ()| {
        let dir = h.data_dir();
        // Scripts write into it straight away.
        let _ = std::fs::create_dir_all(&dir);
        Ok(dir.to_string_lossy().into_owned())
    })?;
    for function in ["userdatadir", "datadir", "configdir", "cachedir"] {
        config.set(function, data_dir.clone())?;
    }
    config.set("homedir", lua.create_function(|_, ()| {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_default();
        Ok(home.to_string_lossy().into_owned())
    })?)?;
    config.set("datadir_list", lua.create_function(|lua, _: Variadic<Value>| lua.create_table())?)?;
    Ok(config)
}

fn strings_table(lua: &Lua) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set("decode_uri", lua.create_function(|lua, s: mlua::LuaString| lua.create_string(strings::decode_uri(&s.as_bytes())))?)?;
    t.set("encode_uri_component", lua.create_function(|_, s: mlua::LuaString| Ok(strings::encode_uri_component(&s.as_bytes())))?)?;
    t.set("make_uri", lua.create_function(|_, path: String| Ok(strings::make_uri(&path)))?)?;
    t.set("make_path", lua.create_function(|_, uri: String| Ok(strings::make_path(&uri)))?)?;
    t.set("url_parse", lua.create_function(|lua, url: String| {
        let parts = strings::url_parse(&url);
        let t = lua.create_table()?;
        t.set("protocol", parts.protocol)?;
        t.set("username", parts.username)?;
        t.set("password", parts.password)?;
        t.set("host", parts.host)?;
        t.set("port", parts.port)?;
        t.set("path", parts.path)?;
        t.set("option", parts.option)?;
        Ok(t)
    })?)?;
    t.set("resolve_xml_special_chars", lua.create_function(|_, s: String| Ok(strings::resolve_xml_special_chars(&s)))?)?;
    t.set("convert_xml_special_chars", lua.create_function(|_, s: String| Ok(strings::convert_xml_special_chars(&s)))?)?;
    t.set("from_charset", lua.create_function(|lua, (charset, s): (String, mlua::LuaString)| lua.create_string(strings::from_charset(&charset, &s.as_bytes())))?)?;
    Ok(t)
}

/// A stream object with VLC's `read`, `readline` and `addfilter` methods.
fn stream_object(lua: &Lua, body: Vec<u8>) -> mlua::Result<Table> {
    let reader = Rc::new(RefCell::new(Reader::new(body)));
    let t = lua.create_table()?;
    let r = reader.clone();
    t.set("read", lua.create_function(move |lua, (_this, n): (Value, f64)| match r.borrow_mut().read(n.max(0.0) as usize) {
        Some(piece) => Ok(Value::String(lua.create_string(piece)?)),
        None => Ok(Value::Nil),
    })?)?;
    t.set("readline", lua.create_function(move |lua, _this: Value| match reader.borrow_mut().readline() {
        Some(line) => Ok(Value::String(lua.create_string(line)?)),
        None => Ok(Value::Nil),
    })?)?;
    // Decompression filters: ReVLC's web requests decompress already.
    t.set("addfilter", lua.create_function(|_, (this, _): (Value, Variadic<Value>)| Ok(this))?)?;
    Ok(t)
}

fn streams(lua: &Api, cx: &Context) -> mlua::Result<(mlua::Function, mlua::Function)> {
    let (watch, limits) = (cx.watch.clone(), cx.limits);
    let open = lua.create_function(move |lua, location: String| {
        let body = stream::open(&location);
        // Waiting for a server is not the script running: its time starts again.
        watch.allow(limits.call);
        match body {
            Ok(body) => Ok((Value::Table(stream_object(lua, body)?), Value::Nil)),
            Err(e) => Ok((Value::Nil, Value::String(lua.create_string(format!("Error when opening stream: {e}"))?))),
        }
    })?;
    let memory = lua.create_function(|lua, text: mlua::LuaString| stream_object(lua, text.as_bytes().to_vec()))?;
    Ok((open, memory))
}

/// `vlc.dialog(title)`, and the methods of the dialogs and widgets it makes.
fn dialog(lua: &Api, cx: &Context) -> mlua::Result<mlua::Function> {
    let widget_methods = widget_methods(lua, cx)?;
    let widget_meta = lua.create_table()?;
    widget_meta.set("__index", widget_methods)?;
    let dialog_methods = dialog_methods(lua, cx, widget_meta)?;
    let dialog_meta = lua.create_table()?;
    dialog_meta.set("__index", dialog_methods)?;
    let dialogs = cx.dialogs.clone();
    lua.create_function(move |lua, title: Value| {
        let id = dialogs.borrow_mut().create(text(lua, title)?);
        let d = lua.create_table()?;
        d.set(ID, id as f64)?;
        d.set_metatable(Some(dialog_meta.clone()))?;
        Ok(d)
    })
}

/// How many arguments each `add_*` method takes before the grid cell, and
/// the kind of widget it makes.
const ADDERS: [(&str, &str, usize); 10] = [
    ("add_label", "label", 1),
    ("add_button", "button", 2),
    ("add_html", "html", 1),
    ("add_text_input", "text", 1),
    ("add_password", "password", 1),
    ("add_check_box", "checkbox", 2),
    ("add_dropdown", "dropdown", 0),
    ("add_list", "list", 0),
    ("add_image", "image", 1),
    ("add_spin_icon", "spin", 0),
];

fn dialog_methods(lua: &Api, cx: &Context, widget_meta: Table) -> mlua::Result<Table> {
    let methods = lua.create_table()?;
    for (method, kind, before) in ADDERS {
        let (dialogs, meta) = (cx.dialogs.clone(), widget_meta.clone());
        methods.set(method, lua.create_function(move |lua, args: Variadic<Value>| {
            let dialog = id_of(args.first().unwrap_or(&Value::Nil), ID)?;
            let label = if before >= 1 { text(lua, args.get(1).cloned().unwrap_or(Value::Nil))? } else { String::new() };
            let callback = match (kind, args.get(2)) {
                ("button", Some(Value::Function(f))) => Some(lua.create_registry_value(f.clone())?),
                ("button", _) => return Err(err("add_button: the second argument must be a function")),
                _ => None,
            };
            let checked = kind == "checkbox" && matches!(args.get(2), Some(Value::Boolean(true)));
            let cell = cell(lua, &args, 1 + before)?;
            let mut all = dialogs.borrow_mut();
            let id = all.add(dialog, kind, label, cell, callback).map_err(err)?;
            if checked {
                all.change(dialog, id, |w| w.checked = true).map_err(err)?;
            }
            let w = lua.create_table()?;
            w.set(ID, id as f64)?;
            w.set(DIALOG, dialog as f64)?;
            w.set_metatable(Some(meta.clone()))?;
            Ok(w)
        })?)?;
    }
    let dialogs = cx.dialogs.clone();
    methods.set("del_widget", lua.create_function(move |lua, (this, widget): (Value, Value)| {
        let key = dialogs.borrow_mut().remove(id_of(&this, ID)?, id_of(&widget, ID)?).map_err(err)?;
        if let Some(key) = key {
            lua.remove_registry_value(key)?;
        }
        Ok(())
    })?)?;
    let dialogs = cx.dialogs.clone();
    methods.set("set_title", lua.create_function(move |lua, (this, title): (Value, Value)| {
        dialogs.borrow_mut().set_title(id_of(&this, ID)?, text(lua, title)?).map_err(err)
    })?)?;
    for (method, visible) in [("show", Some(true)), ("hide", Some(false)), ("update", None)] {
        let (dialogs, host, name) = (cx.dialogs.clone(), cx.host.clone(), cx.name.clone());
        methods.set(method, lua.create_function(move |_, this: Value| {
            let mut all = dialogs.borrow_mut();
            if let Some(visible) = visible {
                all.set_visible(id_of(&this, ID)?, visible).map_err(err)?;
            }
            all.flush(&name, host.as_ref());
            Ok(())
        })?)?;
    }
    let dialogs = cx.dialogs.clone();
    methods.set("delete", lua.create_function(move |lua, this: Value| {
        let keys = dialogs.borrow_mut().delete(id_of(&this, ID)?);
        for key in keys {
            lua.remove_registry_value(key)?;
        }
        Ok(())
    })?)?;
    Ok(methods)
}

fn widget_methods(lua: &Api, cx: &Context) -> mlua::Result<Table> {
    let methods = lua.create_table()?;
    let ids = |this: &Value| -> mlua::Result<(u64, u64)> { Ok((id_of(this, DIALOG)?, id_of(this, ID)?)) };

    let dialogs = cx.dialogs.clone();
    methods.set("set_text", lua.create_function(move |lua, (this, value): (Value, Value)| {
        let (d, w) = ids(&this)?;
        let value = text(lua, value)?;
        dialogs.borrow_mut().change(d, w, |w| w.text = value).map_err(err)
    })?)?;
    let dialogs = cx.dialogs.clone();
    methods.set("get_text", lua.create_function(move |_, this: Value| {
        let (d, w) = ids(&this)?;
        dialogs
            .borrow_mut()
            .read(d, w, |w| match w.kind {
                // A drop-down's text is the entry picked.
                "dropdown" => w.selected.first().and_then(|id| w.values.iter().find(|(v, _)| v == id)).map(|(_, t)| t.clone()).unwrap_or_default(),
                _ => w.text.clone(),
            })
            .map_err(err)
    })?)?;
    let dialogs = cx.dialogs.clone();
    methods.set("get_checked", lua.create_function(move |_, this: Value| {
        let (d, w) = ids(&this)?;
        dialogs.borrow_mut().read(d, w, |w| w.checked).map_err(err)
    })?)?;
    let dialogs = cx.dialogs.clone();
    methods.set("set_checked", lua.create_function(move |_, (this, checked): (Value, bool)| {
        let (d, w) = ids(&this)?;
        dialogs.borrow_mut().change(d, w, |w| w.checked = checked).map_err(err)
    })?)?;
    let dialogs = cx.dialogs.clone();
    methods.set("add_value", lua.create_function(move |lua, (this, value, id): (Value, Value, Option<f64>)| {
        let (d, w) = ids(&this)?;
        let value = text(lua, value)?;
        dialogs
            .borrow_mut()
            .change(d, w, |w| {
                let id = id.map_or(w.values.len() as i64 + 1, |id| id as i64);
                w.values.push((id, value));
                // A drop-down shows its first entry until one is picked.
                if w.kind == "dropdown" && w.selected.is_empty() {
                    w.selected.push(id);
                }
            })
            .map_err(err)
    })?)?;
    let dialogs = cx.dialogs.clone();
    methods.set("clear", lua.create_function(move |_, this: Value| {
        let (d, w) = ids(&this)?;
        dialogs
            .borrow_mut()
            .change(d, w, |w| {
                w.values.clear();
                w.selected.clear();
            })
            .map_err(err)
    })?)?;
    let dialogs = cx.dialogs.clone();
    // A drop-down's pick: its id and text.
    methods.set("get_value", lua.create_function(move |lua, this: Value| {
        let (d, w) = ids(&this)?;
        let picked = dialogs.borrow_mut().read(d, w, |w| w.selected.first().and_then(|id| w.values.iter().find(|(v, _)| v == id)).cloned()).map_err(err)?;
        Ok(match picked {
            Some((id, text)) => (Value::Number(id as f64), Value::String(lua.create_string(text)?)),
            None => (Value::Nil, Value::Nil),
        })
    })?)?;
    let dialogs = cx.dialogs.clone();
    // A list's picks: a table of id = text.
    methods.set("get_selection", lua.create_function(move |lua, this: Value| {
        let (d, w) = ids(&this)?;
        let picked: Vec<(i64, String)> = dialogs
            .borrow_mut()
            .read(d, w, |w| w.values.iter().filter(|(id, _)| w.selected.contains(id)).cloned().collect())
            .map_err(err)?;
        let t = lua.create_table()?;
        for (id, text) in picked {
            t.set(id, text)?;
        }
        Ok(t)
    })?)?;
    let dialogs = cx.dialogs.clone();
    methods.set("animate", lua.create_function(move |_, (this, _): (Value, Variadic<Value>)| {
        let (d, w) = ids(&this)?;
        dialogs.borrow_mut().change(d, w, |w| w.animating = true).map_err(err)
    })?)?;
    let dialogs = cx.dialogs.clone();
    methods.set("stop", lua.create_function(move |_, this: Value| {
        let (d, w) = ids(&this)?;
        dialogs.borrow_mut().change(d, w, |w| w.animating = false).map_err(err)
    })?)?;
    Ok(methods)
}
