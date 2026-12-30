//! The `revlc` table: what ReVLC gives extensions beyond VLC's API. Pages
//! and panels (see `ui.rs`), web requests that don't hold the script up,
//! settings kept for it, and links that play under a name of their own and
//! can be changed for another. See `docs/extensions.md` for the list.
//!
//! VLC has no such table, so a script for both asks `if revlc then`.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::time::{Duration, UNIX_EPOCH};

use mlua::{Function, Lua, Table, Value};
use reqwest::Method;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use super::api::{Api, Context};
use super::ui::{Text, plain, to_lua};
use super::{Answer, Command, HistoryEntry, NewLink, PlaylistEntry, PlaylistItem, Waiting};
use crate::history::Place;
use crate::{store, web};

/// Goes up when something is added a script may want to ask for.
pub(super) const VERSION: i32 = 3;
/// The most a web request brings in.
const MAX_ANSWER: usize = 32 << 20;
/// The most files and folders `revlc.list_dir()` gives.
const MAX_LISTED: usize = 10_000;
/// The longest line about what is left to set up.
const MAX_SETUP: usize = 120;
/// The keys in page, view and panel tables that hold their ids.
const ID: &str = "__revlc_id";

fn err(text: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(text.into())
}

fn id_of(this: &Table) -> mlua::Result<u64> {
    this.get::<Option<f64>>(ID)?.map(|id| id as u64).ok_or_else(|| err("call it with ':'"))
}

/// nil and why, or true.
fn outcome(lua: &Lua, result: Result<(), String>) -> mlua::Result<(Value, Value)> {
    Ok(match result {
        Ok(()) => (Value::Boolean(true), Value::Nil),
        Err(e) => (Value::Nil, Value::String(lua.create_string(e)?)),
    })
}

/// A table with id `id` whose methods are `methods`.
fn object(lua: &Lua, id: u64, methods: &Table) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.set(ID, id as f64)?;
    let meta = lua.create_table()?;
    meta.set("__index", methods.clone())?;
    t.set_metatable(Some(meta))?;
    Ok(t)
}

pub(super) fn install(lua: &Lua, cx: &Context) -> mlua::Result<()> {
    let lua = &Api::new(lua, cx);
    let revlc = lua.create_table()?;
    revlc.set("version", VERSION)?;
    let platform = if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    };
    revlc.set("platform", platform)?;
    revlc.set("pid", lua.create_function(|_, ()| Ok(std::process::id() as f64))?)?;
    revlc.set("json_encode", lua.create_function(|lua, value: Value| {
        match plain(lua, value).and_then(|json| serde_json::to_string(&json).map_err(|e| err(e.to_string()))) {
            Ok(text) => Ok((Value::String(lua.create_string(text)?), Value::Nil)),
            Err(e) => Ok((Value::Nil, Value::String(lua.create_string(e.to_string())?))),
        }
    })?)?;
    revlc.set("json_decode", lua.create_function(|lua, text: String| {
        match serde_json::from_str::<Json>(&text) {
            Ok(json) => match to_lua(lua, &json) {
                Ok(val) => Ok((val, Value::Nil)),
                Err(e) => Ok((Value::Nil, Value::String(lua.create_string(e.to_string())?))),
            },
            Err(e) => Ok((Value::Nil, Value::String(lua.create_string(e.to_string())?))),
        }
    })?)?;
    let watch = cx.watch.clone();
    revlc.set("ipc_connect", lua.create_function(move |lua, path: String| {
        match super::ipc::IpcConn::connect(&path, watch.clone()) {
            Ok(conn) => Ok((Value::UserData(lua.create_userdata(conn)?), Value::Nil)),
            Err(e) => Ok((Value::Nil, Value::String(lua.create_string(e)?))),
        }
    })?)?;
    pages(lua, cx, &revlc)?;
    panels(lua, cx, &revlc)?;
    waiting(lua, cx, &revlc)?;
    saved(lua, cx, &revlc)?;
    links(lua, cx, &revlc)?;
    sync_primitives(lua, cx, &revlc)?;
    dialogs_and_paths(lua, cx, &revlc)?;
    torrents(lua, cx, &revlc)?;
    let h = cx.host.clone();
    revlc.set("notify", lua.create_function(move |lua, (text, kind): (Value, Option<String>)| {
        let text = lua.coerce_string(text)?.map(|s| s.to_string_lossy()).unwrap_or_default();
        h.notify(&text, kind.as_deref() == Some("error"));
        Ok(())
    })?)?;
    let h = cx.host.clone();
    revlc.set("stay", lua.create_function(move |_, on: bool| {
        h.stay(on);
        Ok(())
    })?)?;
    let (h, name) = (cx.host.clone(), cx.name.clone());
    revlc.set("setup", lua.create_function(move |lua, step: Value| {
        let step = match step {
            Value::Nil => None,
            other => lua.coerce_string(other)?.map(|s| s.to_string_lossy()),
        };
        // One short line in the list of extensions.
        let step = step
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_SETUP).collect::<String>())
            .filter(|s| !s.is_empty());
        h.setup(&name, step);
        Ok(())
    })?)?;
    let h = cx.host.clone();
    revlc.set("browse", lua.create_function(move |lua, url: String| {
        let result = if web::is_http(&url) { h.browse(&url); Ok(()) } else { Err("only web addresses open in the browser".to_string()) };
        outcome(lua, result)
    })?)?;
    lua.globals().set("revlc", revlc)
}

fn pages(lua: &Api, cx: &Context, revlc: &Table) -> mlua::Result<()> {
    let views = lua.create_table()?;
    let shown = cx.shown.clone();
    views.set("show", lua.create_function(move |lua, (this, view): (Table, Value)| shown.borrow_mut().show(lua, id_of(&this)?, view))?)?;
    let shown = cx.shown.clone();
    views.set("set", lua.create_function(move |lua, (this, id, block): (Table, String, Value)| shown.borrow_mut().set(lua, id_of(&this)?, id, block))?)?;
    let shown = cx.shown.clone();
    views.set("is_open", lua.create_function(move |_, this: Table| Ok(shown.borrow().is_open(id_of(&this)?)))?)?;

    let methods = lua.create_table()?;
    for (name, reset) in [("push", false), ("reset", true)] {
        let (shown, views) = (cx.shown.clone(), views.clone());
        methods.set(name, lua.create_function(move |lua, (this, view): (Table, Value)| {
            let id = shown.borrow_mut().push(lua, id_of(&this)?, view, reset)?;
            object(lua, id, &views)
        })?)?;
    }
    let shown = cx.shown.clone();
    methods.set("back", lua.create_function(move |lua, this: Table| {
        shown.borrow_mut().pop(lua, id_of(&this)?);
        Ok(())
    })?)?;
    let shown = cx.shown.clone();
    methods.set("home", lua.create_function(move |lua, this: Table| {
        shown.borrow_mut().home(lua, id_of(&this)?);
        Ok(())
    })?)?;
    let shown = cx.shown.clone();
    methods.set("remove", lua.create_function(move |lua, this: Table| {
        shown.borrow_mut().page_gone(lua, id_of(&this)?);
        Ok(())
    })?)?;
    let shown = cx.shown.clone();
    revlc.set("page", lua.create_function(move |lua, about: Value| {
        let id = shown.borrow_mut().page(lua, about)?;
        object(lua, id, &methods)
    })?)
}

fn panels(lua: &Api, cx: &Context, revlc: &Table) -> mlua::Result<()> {
    let methods = lua.create_table()?;
    let shown = cx.shown.clone();
    methods.set("show", lua.create_function(move |lua, (this, view): (Table, Value)| shown.borrow_mut().panel_show(lua, id_of(&this)?, view))?)?;
    let shown = cx.shown.clone();
    methods.set("hide", lua.create_function(move |lua, this: Table| shown.borrow_mut().panel_show(lua, id_of(&this)?, Value::Nil))?)?;
    for (name, open) in [("open", true), ("close", false)] {
        let shown = cx.shown.clone();
        methods.set(name, lua.create_function(move |_, this: Table| {
            shown.borrow_mut().panel_open(id_of(&this)?, open);
            Ok(())
        })?)?;
    }
    let shown = cx.shown.clone();
    revlc.set("panel", lua.create_function(move |lua, about: Value| {
        let id = shown.borrow_mut().panel(lua, about)?;
        object(lua, id, &methods)
    })?)
}

/// Keeps `callback` for when an answer comes, and gives what sends it.
fn wait_for(lua: &Lua, waiting: &Rc<RefCell<Waiting>>, commands: &Option<Sender<Command>>, callback: Function) -> mlua::Result<impl FnOnce(Answer) + Send + 'static> {
    let commands = commands.clone().ok_or_else(|| err("this add-on runs once, so there is nothing to wait with"))?;
    let id = waiting.borrow_mut().add(lua, callback)?;
    Ok(move |answer| {
        let _ = commands.send(Command::Answer(id, answer));
    })
}

/// What a script asks a server: the address, and what it sends along.
fn request(lua: &Lua, t: &Table) -> mlua::Result<web::Request> {
    let mut headers = HeaderMap::new();
    for pair in t.get::<Option<Table>>("headers")?.iter().flat_map(|h| h.pairs::<String, String>()) {
        let (name, value) = pair?;
        let bad = |_| err(format!("revlc.fetch: the header {name} can't be sent"));
        headers.insert(HeaderName::from_bytes(name.as_bytes()).map_err(|_| bad(()))?, HeaderValue::from_str(&value).map_err(|_| bad(()))?);
    }
    let body = match t.get("body")? {
        Value::Nil => None,
        Value::String(s) => Some(s.as_bytes().to_vec()),
        // A table is sent as JSON.
        table => {
            headers.entry(CONTENT_TYPE).or_insert(HeaderValue::from_static("application/json"));
            Some(plain(lua, table)?.to_string().into_bytes())
        }
    };
    let method = match t.get::<Option<String>>("method")? {
        Some(m) => Method::from_bytes(m.to_uppercase().as_bytes()).map_err(|_| err("revlc.fetch: that isn't a method"))?,
        None if body.is_some() => Method::POST,
        None => Method::GET,
    };
    Ok(web::Request { url: t.get("url")?, method, headers, body })
}

/// `revlc.fetch()` and `revlc.later()`: the script goes on, and its function
/// is called when it's time.
fn waiting(lua: &Api, cx: &Context, revlc: &Table) -> mlua::Result<()> {
    let (waiting, commands) = (cx.waiting.clone(), cx.commands.clone());
    let requests = cx.waiting.borrow().requests.clone();
    revlc.set("fetch", lua.create_function(move |lua, (what, callback): (Value, Function)| {
        let (request, json) = match what {
            Value::Table(t) => (request(lua, &t)?, t.get::<Option<bool>>("json")?.unwrap_or(false)),
            Value::String(s) => (web::Request { url: s.to_string_lossy(), ..Default::default() }, false),
            _ => return Err(err("revlc.fetch: an address was expected")),
        };
        let answer = wait_for(lua, &waiting, &commands, callback)?;
        requests.clone().send(request, MAX_ANSWER, move |came| {
            answer(match came {
                Err(failure) => Answer::Failed(failure),
                Ok(body) if json => serde_json::from_slice(&body).map_or_else(|_| Answer::Failed("sent something unexpected".into()), Answer::Json),
                Ok(body) => Answer::Bytes(body),
            });
        });
        Ok(())
    })?)?;
    let (waiting, commands) = (cx.waiting.clone(), cx.commands.clone());
    revlc.set("later", lua.create_function(move |lua, (seconds, callback): (f64, Function)| {
        let answer = wait_for(lua, &waiting, &commands, callback)?;
        let wait = Duration::from_secs_f64(if seconds.is_finite() { seconds.clamp(0.0, 86_400.0) } else { 0.0 });
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(wait).await;
            answer(Answer::Nothing);
        });
        Ok(())
    })?)
}

/// Where the extension in file `name` keeps its table.
pub(super) fn saved_file(data_dir: &Path, name: &str) -> PathBuf {
    data_dir.join(format!("{}.json", name.rsplit_once('.').map_or(name, |(stem, _)| stem)))
}

/// `revlc.save()` and `revlc.load()`: one table each extension keeps, in a
/// file only the user can read, since it may hold keys.
fn saved(lua: &Api, cx: &Context, revlc: &Table) -> mlua::Result<()> {
    let file = saved_file(&cx.host.data_dir(), &cx.name);
    let to = file.clone();
    revlc.set("save", lua.create_function(move |lua, table: Table| {
        let value = plain(lua, Value::Table(table))?;
        let _ = std::fs::create_dir_all(to.parent().unwrap_or(&to));
        outcome(lua, store::write_json_private(&to, &value, false))
    })?)?;
    revlc.set("load", lua.create_function(move |lua, ()| match store::read_json::<Json>(&file) {
        Ok(Some(value)) => to_lua(lua, &value),
        _ => Ok(Value::Nil),
    })?)
}

/// A link as a script gives it.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawLink {
    url: Text,
    title: Text,
    art: Text,
    id: Text,
    group: Text,
    headers: Json,
    data: Json,
}

/// Where a script says a link was left, in seconds.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPlace {
    id: String,
    time: f64,
    length: f64,
    at: f64,
}

fn new_link(lua: &Lua, table: Value) -> mlua::Result<NewLink> {
    let raw: RawLink = serde_json::from_value(plain(lua, table)?).map_err(|e| err(format!("a link: {e}")))?;
    let headers = raw.headers.as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect();
    Ok(NewLink { url: raw.url.0, title: raw.title.0, art: raw.art.0, id: raw.id.0, group: raw.group.0, headers, data: raw.data })
}

fn links(lua: &Api, cx: &Context, revlc: &Table) -> mlua::Result<()> {
    for (function, play) in [("play", true), ("queue", false)] {
        let (h, name) = (cx.host.clone(), cx.name.clone());
        revlc.set(function, lua.create_function(move |lua, link: Value| {
            let link = new_link(lua, link)?;
            outcome(lua, h.play_link(&name, link, play))
        })?)?;
    }
    let (h, name) = (cx.host.clone(), cx.name.clone());
    revlc.set("line_up", lua.create_function(move |lua, (after, link): (String, Value)| {
        let link = new_link(lua, link)?;
        Ok(h.line_up(&name, &after, link))
    })?)?;
    let (h, name) = (cx.host.clone(), cx.name.clone());
    revlc.set("places", lua.create_function(move |lua, places: Value| {
        let mut raw: Vec<RawPlace> = match plain(lua, places)? {
            // Lua's empty table can be either.
            Json::Object(none) if none.is_empty() => Vec::new(),
            places => serde_json::from_value(places).map_err(|e| err(format!("a place: {e}")))?,
        };
        // The latest of one id counts.
        raw.sort_by(|a, b| a.at.total_cmp(&b.at));
        let ms = |s: f64| (s * 1000.0) as i64;
        h.left_elsewhere(&name, raw.into_iter().map(|p| (p.id, Place { time: ms(p.time), length: ms(p.length), at: p.at as u64 })).collect());
        Ok(())
    })?)?;
    let (h, name) = (cx.host.clone(), cx.name.clone());
    revlc.set("link", lua.create_function(move |lua, ()| {
        let Some(link) = h.link(&name) else { return Ok(Value::Nil) };
        let t = lua.create_table()?;
        t.set("url", link.url)?;
        t.set("title", link.title)?;
        t.set("id", link.id)?;
        t.set("data", to_lua(lua, &link.data)?)?;
        t.set("failed", link.failed)?;
        Ok(Value::Table(t))
    })?)?;
    let (h, name, waiting, commands) = (cx.host.clone(), cx.name.clone(), cx.waiting.clone(), cx.commands.clone());
    revlc.set("switch", lua.create_function(move |lua, (link, callback): (Value, Function)| {
        let link = new_link(lua, link)?;
        let answer = wait_for(lua, &waiting, &commands, callback)?;
        h.switch_link(&name, link, Box::new(move |result| {
            answer(match result {
                Ok(done) => Answer::Json(Json::Bool(done)),
                Err(why) => Answer::Failed(why.as_str().into()),
            });
        }));
        Ok(())
    })?)
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawHistoryEntry {
    uri: Text,
    title: Text,
    position: f64,
    length: f64,
    updated: f64,
    finished: bool,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawPlaylistItem {
    uri: Text,
    title: Text,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawPlaylist {
    id: Text,
    name: Text,
    updated: f64,
    items: Vec<RawPlaylistItem>,
}

fn sync_primitives(lua: &Api, cx: &Context, revlc: &Table) -> mlua::Result<()> {
    let h = cx.host.clone();
    revlc.set("history", lua.create_function(move |lua, ()| {
        let list = h.history();
        let out = lua.create_table_with_capacity(list.len(), 0)?;
        for (i, entry) in list.into_iter().enumerate() {
            let t = lua.create_table_with_capacity(0, 6)?;
            t.set("uri", entry.uri)?;
            t.set("title", entry.title)?;
            t.set("position", entry.position)?;
            t.set("length", entry.length)?;
            t.set("updated", entry.updated as f64)?;
            t.set("finished", entry.finished)?;
            out.raw_set(i + 1, t)?;
        }
        Ok(out)
    })?)?;

    let h = cx.host.clone();
    revlc.set("merge_history", lua.create_function(move |lua, entries: Value| {
        let raw: Vec<RawHistoryEntry> = match plain(lua, entries)? {
            Json::Object(none) if none.is_empty() => Vec::new(),
            val => serde_json::from_value(val).map_err(|e| err(format!("revlc.merge_history: {e}")))?,
        };
        let mapped = raw
            .into_iter()
            .map(|r| HistoryEntry {
                uri: r.uri.0,
                title: r.title.0,
                position: r.position,
                length: r.length,
                updated: if r.updated.is_finite() && r.updated >= 0.0 { r.updated as u64 } else { 0 },
                finished: r.finished,
            })
            .collect();
        match h.merge_history(mapped) {
            Ok(count) => Ok((Value::Number(count as f64), Value::Nil)),
            Err(e) => Ok((Value::Nil, Value::String(lua.create_string(e)?))),
        }
    })?)?;

    let h = cx.host.clone();
    revlc.set("playlists", lua.create_function(move |lua, ()| {
        let lists = h.playlists();
        let out = lua.create_table_with_capacity(lists.len(), 0)?;
        for (i, list) in lists.into_iter().enumerate() {
            let t = lua.create_table_with_capacity(0, 4)?;
            t.set("id", list.id)?;
            t.set("name", list.name)?;
            t.set("updated", list.updated as f64)?;
            let items = lua.create_table_with_capacity(list.items.len(), 0)?;
            for (j, item) in list.items.into_iter().enumerate() {
                let it = lua.create_table_with_capacity(0, 2)?;
                it.set("uri", item.uri)?;
                it.set("title", item.title)?;
                items.raw_set(j + 1, it)?;
            }
            t.set("items", items)?;
            out.raw_set(i + 1, t)?;
        }
        Ok(out)
    })?)?;

    let h = cx.host.clone();
    revlc.set("merge_playlists", lua.create_function(move |lua, lists: Value| {
        let raw: Vec<RawPlaylist> = match plain(lua, lists)? {
            Json::Object(none) if none.is_empty() => Vec::new(),
            val => serde_json::from_value(val).map_err(|e| err(format!("revlc.merge_playlists: {e}")))?,
        };
        let mapped = raw
            .into_iter()
            .map(|r| PlaylistEntry {
                id: r.id.0,
                name: r.name.0,
                updated: if r.updated.is_finite() && r.updated >= 0.0 { r.updated as u64 } else { 0 },
                items: r.items.into_iter().map(|it| PlaylistItem { uri: it.uri.0, title: it.title.0 }).collect(),
            })
            .collect();
        match h.merge_playlists(mapped) {
            Ok(count) => Ok((Value::Number(count as f64), Value::Nil)),
            Err(e) => Ok((Value::Nil, Value::String(lua.create_string(e)?))),
        }
    })?)
}

/// A table's `extensions`: file name endings, with or without their dot.
fn endings(t: &Table) -> mlua::Result<Vec<String>> {
    let mut endings = Vec::new();
    for ending in t.get::<Option<Table>>("extensions")?.iter().flat_map(|list| list.sequence_values::<String>()) {
        let ending = ending?.trim().trim_start_matches('.').to_string();
        if !ending.is_empty() {
            endings.push(ending);
        }
    }
    Ok(endings)
}

/// What's directly in `dir`, in name order; only files with one of the
/// `endings`, if there are any. What goes away meanwhile is left out.
fn list_dir(dir: &Path, endings: &[String]) -> Result<Vec<Json>, String> {
    let mut listed = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if !endings.is_empty() && !path.extension().is_some_and(|e| endings.iter().any(|x| e.eq_ignore_ascii_case(x))) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        if !endings.is_empty() && !meta.is_file() {
            continue;
        }
        if listed.len() == MAX_LISTED {
            return Err(format!("there's more than {MAX_LISTED} files in it"));
        }
        let modified = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let size = if meta.is_dir() { 0 } else { meta.len() };
        listed.push((name.to_lowercase(), json!({ "name": name, "path": path.to_string_lossy(), "is_dir": meta.is_dir(), "size": size, "modified": modified })));
    }
    listed.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(listed.into_iter().map(|(_, entry)| entry).collect())
}

fn dialogs_and_paths(lua: &Api, cx: &Context, revlc: &Table) -> mlua::Result<()> {
    let (waiting, commands) = (cx.waiting.clone(), cx.commands.clone());
    revlc.set("pick_folder", lua.create_function(move |lua, (title, callback): (Option<String>, Function)| {
        let answer = wait_for(lua, &waiting, &commands, callback)?;
        let title = title.unwrap_or_default();
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new();
            if !title.is_empty() {
                dialog = dialog.set_title(&title);
            }
            let picked = dialog.pick_folder().map(|p| p.to_string_lossy().into_owned());
            answer(Answer::Json(picked.map_or(Json::Null, Json::String)));
        });
        Ok(())
    })?)?;

    let (waiting, commands) = (cx.waiting.clone(), cx.commands.clone());
    revlc.set("pick_file", lua.create_function(move |lua, (opts, callback): (Value, Function)| {
        let (title, extensions) = match opts {
            Value::Nil => (String::new(), Vec::new()),
            Value::String(s) => (s.to_string_lossy(), Vec::new()),
            Value::Table(t) => {
                let title = t.get::<Option<String>>("title")?.unwrap_or_default();
                (title, endings(&t)?)
            }
            _ => return Err(err("revlc.pick_file: expected a title or options table")),
        };
        let answer = wait_for(lua, &waiting, &commands, callback)?;
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new();
            if !title.is_empty() {
                dialog = dialog.set_title(&title);
            }
            if !extensions.is_empty() {
                let refs: Vec<&str> = extensions.iter().map(String::as_str).collect();
                dialog = dialog.add_filter("Files", &refs);
            }
            let picked = dialog.pick_file().map(|p| p.to_string_lossy().into_owned());
            answer(Answer::Json(picked.map_or(Json::Null, Json::String)));
        });
        Ok(())
    })?)?;

    let (waiting, commands) = (cx.waiting.clone(), cx.commands.clone());
    revlc.set("list_dir", lua.create_function(move |lua, (what, callback): (Value, Function)| {
        let (path, endings) = match what {
            Value::Table(t) => (t.get::<String>("path")?, endings(&t)?),
            Value::String(s) => (s.to_string_lossy(), Vec::new()),
            _ => return Err(err("revlc.list_dir: a folder was expected")),
        };
        let answer = wait_for(lua, &waiting, &commands, callback)?;
        // A thread of its own: a folder on a drive that doesn't answer, or
        // that macOS asks the user about, can take as long as it likes.
        std::thread::spawn(move || {
            answer(match list_dir(Path::new(&path), &endings) {
                Ok(entries) => Answer::Json(entries.into()),
                Err(why) => Answer::Failed(why.as_str().into()),
            });
        });
        Ok(())
    })?)?;

    let h = cx.host.clone();
    revlc.set("open_path", lua.create_function(move |lua, path: String| outcome(lua, h.open_path(&path)))?)?;

    let h = cx.host.clone();
    revlc.set("add_library_folder", lua.create_function(move |lua, path: String| outcome(lua, h.add_library_folder(&path)))?)
}

fn torrent_id_arg(lua: &Lua, val: Value) -> mlua::Result<String> {
    match val {
        Value::Integer(n) if n >= 0 => Ok(n.to_string()),
        Value::Number(n) if n.is_finite() && n >= 0.0 => Ok((n as u64).to_string()),
        Value::String(s) => Ok(s.to_string_lossy()),
        other => lua
            .coerce_string(other)?
            .map(|s| s.to_string_lossy())
            .ok_or_else(|| err("revlc.torrent: expected a torrent id or info hash")),
    }
}

/// What to tell the script, and the user. The rest is for Messages.
fn torrent_failed(host: &dyn super::Host, name: &str, failed: super::torrent::Failed) -> Answer {
    if let Some(detail) = failed.detail {
        host.log(name, super::Level::Warning, &detail);
    }
    Answer::Failed(failed.say.as_str().into())
}

fn torrents(lua: &Api, cx: &Context, revlc: &Table) -> mlua::Result<()> {
    let table = lua.create_table()?;

    let (h, ext_name, waiting, commands) = (cx.host.clone(), cx.name.clone(), cx.waiting.clone(), cx.commands.clone());
    table.set("add", lua.create_function(move |lua, (opts, callback): (Table, Function)| {
        let source: String = opts.get("source").map_err(|_| err("revlc.torrent.add: source is required"))?;
        let folder: String = opts.get("folder").map_err(|_| err("revlc.torrent.add: folder is required"))?;
        let sequential: bool = opts.get::<Option<bool>>("sequential")?.unwrap_or(true);
        let answer = wait_for(lua, &waiting, &commands, callback)?;
        let Some(manager) = h.torrent_manager() else {
            answer(Answer::Failed("torrent engine is not available".into()));
            return Ok(());
        };
        let (owner, h, name) = (manager.owner(&ext_name), h.clone(), ext_name.clone());
        tauri::async_runtime::spawn(async move {
            match manager.add(source, folder, sequential, owner).await {
                Ok(info) => match serde_json::to_value(info) {
                    Ok(v) => answer(Answer::Json(v)),
                    Err(e) => answer(Answer::Failed(e.to_string().as_str().into())),
                },
                Err(e) => answer(torrent_failed(h.as_ref(), &name, e)),
            }
        });
        Ok(())
    })?)?;

    let h = cx.host.clone();
    table.set("list", lua.create_function(move |lua, ()| {
        let list = h.torrent_manager().map(|m| m.list()).unwrap_or_default();
        let val = serde_json::to_value(list).map_err(|e| err(e.to_string()))?;
        to_lua(lua, &val)
    })?)?;

    let h = cx.host.clone();
    table.set("get", lua.create_function(move |lua, id: Value| {
        let id = torrent_id_arg(lua, id)?;
        let Some(info) = h.torrent_manager().and_then(|m| m.get(&id)) else {
            return Ok(Value::Nil);
        };
        let val = serde_json::to_value(info).map_err(|e| err(e.to_string()))?;
        to_lua(lua, &val)
    })?)?;

    for (name, is_pause) in [("pause", true), ("resume", false)] {
        let (h, ext_name, waiting, commands) = (cx.host.clone(), cx.name.clone(), cx.waiting.clone(), cx.commands.clone());
        table.set(name, lua.create_function(move |lua, (id, callback): (Value, Function)| {
            let id = torrent_id_arg(lua, id)?;
            let answer = wait_for(lua, &waiting, &commands, callback)?;
            let Some(manager) = h.torrent_manager() else {
                answer(Answer::Failed("torrent engine is not available".into()));
                return Ok(());
            };
            let (owner, h, name) = (manager.owner(&ext_name), h.clone(), ext_name.clone());
            tauri::async_runtime::spawn(async move {
                let res = if is_pause { manager.pause(&id).await } else { manager.resume(&id, owner).await };
                match res {
                    Ok(()) => answer(Answer::Json(Json::Bool(true))),
                    Err(e) => answer(torrent_failed(h.as_ref(), &name, e)),
                }
            });
            Ok(())
        })?)?;
    }

    let (h, ext_name, waiting, commands) = (cx.host.clone(), cx.name.clone(), cx.waiting.clone(), cx.commands.clone());
    table.set("remove", lua.create_function(move |lua, (id, delete_or_done, maybe_done): (Value, Value, Option<Function>)| {
        let id = torrent_id_arg(lua, id)?;
        let (delete_files, callback) = match (delete_or_done, maybe_done) {
            (Value::Function(cb), None) => (false, cb),
            (Value::Boolean(del), Some(cb)) => (del, cb),
            (Value::Nil, Some(cb)) => (false, cb),
            _ => return Err(err("revlc.torrent.remove: expected (id, delete_files, done)")),
        };
        let answer = wait_for(lua, &waiting, &commands, callback)?;
        let Some(manager) = h.torrent_manager() else {
            answer(Answer::Failed("torrent engine is not available".into()));
            return Ok(());
        };
        let (h, name) = (h.clone(), ext_name.clone());
        tauri::async_runtime::spawn(async move {
            match manager.remove(&id, delete_files).await {
                Ok(()) => answer(Answer::Json(Json::Bool(true))),
                Err(e) => answer(torrent_failed(h.as_ref(), &name, e)),
            }
        });
        Ok(())
    })?)?;

    let h = cx.host.clone();
    table.set("files", lua.create_function(move |lua, (hash, folder): (String, String)| {
        let Some(files) = h.torrent_manager().and_then(|m| m.files(&hash, &folder)) else {
            return Ok(Value::Nil);
        };
        let val = serde_json::to_value(files).map_err(|e| err(e.to_string()))?;
        to_lua(lua, &val)
    })?)?;

    let (h, ext_name, waiting, commands) = (cx.host.clone(), cx.name.clone(), cx.waiting.clone(), cx.commands.clone());
    table.set("delete_files", lua.create_function(move |lua, (hash, folder, callback): (String, String, Function)| {
        let answer = wait_for(lua, &waiting, &commands, callback)?;
        let Some(manager) = h.torrent_manager() else {
            answer(Answer::Failed("torrent engine is not available".into()));
            return Ok(());
        };
        let (h, name) = (h.clone(), ext_name.clone());
        tauri::async_runtime::spawn(async move {
            match manager.delete_files(&hash, &folder).await {
                Ok(()) => answer(Answer::Json(Json::Bool(true))),
                Err(e) => answer(torrent_failed(h.as_ref(), &name, e)),
            }
        });
        Ok(())
    })?)?;

    revlc.set("torrent", table)
}
