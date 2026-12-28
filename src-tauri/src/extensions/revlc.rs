//! The `revlc` table: what ReVLC gives extensions beyond VLC's API. Pages
//! and panels (see `ui.rs`), web requests that don't hold the script up,
//! settings kept for it, and links that play under a name of their own and
//! can be changed for another. See `docs/extensions.md` for the list.
//!
//! VLC has no such table, so a script for both asks `if revlc then`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::time::Duration;

use mlua::{Function, Lua, Table, Value};
use reqwest::Method;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde::Deserialize;
use serde_json::Value as Json;

use super::api::Context;
use super::ui::{Text, plain, to_lua};
use super::{Answer, Command, NewLink, Waiting};
use crate::history::Place;
use crate::{store, web};

/// Goes up when something is added a script may want to ask for.
const VERSION: i32 = 1;
/// The most a web request brings in.
const MAX_ANSWER: usize = 32 << 20;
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
    let revlc = lua.create_table()?;
    revlc.set("version", VERSION)?;
    pages(lua, cx, &revlc)?;
    panels(lua, cx, &revlc)?;
    waiting(lua, cx, &revlc)?;
    saved(lua, cx, &revlc)?;
    links(lua, cx, &revlc)?;
    let h = cx.host.clone();
    revlc.set("notify", lua.create_function(move |lua, (text, kind): (Value, Option<String>)| {
        let text = lua.coerce_string(text)?.map(|s| s.to_string_lossy()).unwrap_or_default();
        h.notify(&text, kind.as_deref() == Some("error"));
        Ok(())
    })?)?;
    let h = cx.host.clone();
    revlc.set("browse", lua.create_function(move |lua, url: String| {
        let result = if web::is_http(&url) { h.browse(&url); Ok(()) } else { Err("only web addresses open in the browser".to_string()) };
        outcome(lua, result)
    })?)?;
    lua.globals().set("revlc", revlc)
}

fn pages(lua: &Lua, cx: &Context, revlc: &Table) -> mlua::Result<()> {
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

fn panels(lua: &Lua, cx: &Context, revlc: &Table) -> mlua::Result<()> {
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
    let commands = commands.clone().ok_or_else(|| err("this extension runs once, so there is nothing to wait with"))?;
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
fn waiting(lua: &Lua, cx: &Context, revlc: &Table) -> mlua::Result<()> {
    let (waiting, commands) = (cx.waiting.clone(), cx.commands.clone());
    let turns = cx.waiting.borrow().turns.clone();
    revlc.set("fetch", lua.create_function(move |lua, (what, callback): (Value, Function)| {
        let (request, json) = match what {
            Value::Table(t) => (request(lua, &t)?, t.get::<Option<bool>>("json")?.unwrap_or(false)),
            Value::String(s) => (web::Request { url: s.to_string_lossy(), ..Default::default() }, false),
            _ => return Err(err("revlc.fetch: an address was expected")),
        };
        let answer = wait_for(lua, &waiting, &commands, callback)?;
        let turns = turns.clone();
        tauri::async_runtime::spawn(async move {
            // Closed once the extension has ended: nobody waits for it then.
            let Ok(_turn) = turns.acquire_owned().await else { return };
            answer(match web::ask(request, MAX_ANSWER).await {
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

/// `revlc.save()` and `revlc.load()`: one table each extension keeps, in a
/// file only the user can read, since it may hold keys.
fn saved(lua: &Lua, cx: &Context, revlc: &Table) -> mlua::Result<()> {
    let name = cx.name.rsplit_once('.').map_or(cx.name.as_str(), |(stem, _)| stem);
    let file = cx.host.data_dir().join(format!("{name}.json"));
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

fn links(lua: &Lua, cx: &Context, revlc: &Table) -> mlua::Result<()> {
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
