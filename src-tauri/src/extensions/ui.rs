//! What an extension adds to ReVLC's window with the `revlc` table: pages in
//! the sidebar, and panels beside the video with a button in the player.
//!
//! A script describes what they show as tables, which are read into the
//! types here, and ReVLC draws them. So nothing a script or a web service
//! sends is ever run or shown as HTML, and a mistake in a table is an error
//! in the script rather than a broken page. The functions in those tables
//! stay on the extension's thread: the window is given a number for each.

use std::collections::{BTreeMap, HashMap};

use mlua::{Function, Lua, RegistryKey, Value};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value as Json;

use super::Host;

/// How deep a table may go, and how many values one description may hold.
const MAX_DEPTH: usize = 24;
const MAX_VALUES: usize = 200_000;
/// How much text counts as one more value: a table can hold one long text
/// many times over, which takes no more of Lua's memory.
const VALUE_TEXT: usize = 512;

/// The number the window calls one of the script's functions by.
type Call = Option<u64>;

/// Text from a script, which may have left it out or given a number.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Text(pub String);

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        match Json::deserialize(from)? {
            Json::Null => Ok(Self::default()),
            Json::String(s) => Ok(Self(s)),
            Json::Number(n) => Ok(Self(n.to_string())),
            _ => Err(serde::de::Error::custom("text was expected")),
        }
    }
}

/// Declares a part of a description: every field can be left out, and one
/// that doesn't exist is an error, so a typing mistake is found.
macro_rules! parts {
    ($($(#[$doc:meta])* $name:ident { $($(#[$about:meta])* $field:ident: $type:ty),* $(,)? })*) => {$(
        $(#[$doc])*
        #[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct $name { $($(#[$about])* pub $field: $type),* }
    )*};
}

parts! {
    /// A button. `copy`: copies this text instead of calling `pressed`.
    /// `confirm`: asks this first.
    Button { title: Text, icon: Text, tip: Text, disabled: bool, copy: Text, confirm: Text, pressed: Call }
    /// The search field at the top of a page.
    Search { placeholder: Text, text: Text, submit: Call }
    /// Titles that take turns at the top of a page.
    Hero { items: Vec<HeroItem>, busy: bool, open: Call }
    HeroItem { title: Text, logo: Text, picture: Text, rating: Text, facts: Text, text: Text, button: Text, icon: Text }
    /// Tiles with a picture, in a row that scrolls sideways or in a grid.
    /// `near`: called when it's nearly in view, or for a grid when its end
    /// is. `more`: the row's title opens it.
    Tiles { title: Text, items: Vec<Tile>, busy: bool, error: Text, open: Call, near: Call, more: Call, retry: Call }
    /// `progress`: how much of it was watched, up to 1.
    Tile { title: Text, sub: Text, rating: Text, picture: Text, progress: f64 }
    /// What a page is about. `wide`: its picture is a still, not a poster.
    About { title: Text, logo: Text, picture: Text, wide: bool, rating: Text, facts: Text, tags: Vec<Text>, text: Text, lines: Vec<Line> }
    Line { label: Text, text: Text }
    /// A heading, with a button or a choice next to it.
    Heading { text: Text, small: bool, button: Option<Button>, choice: Option<Choice> }
    /// One of several, picked by its place from 1.
    Choice { label: Text, options: Vec<Text>, picked: usize, pick: Call }
    /// Things to pick from. `look`: `cards` have a frame each, for a few with
    /// more to say; `rows` are small, for settings; else they're as episodes.
    List { label: Text, look: Text, items: Vec<Item>, open: Call }
    Item { picture: Text, icon: Text, label: Text, title: Text, sub: Text, text: Text, small: Text, end: Text, status: Text, bad: bool, busy: bool, current: bool, dim: bool, switch: Option<Switch>, buttons: Vec<Button> }
    Switch { on: bool, tip: Text, changed: Call }
    /// A line of text. `error`: it's about something that went wrong.
    Note { text: Text, busy: bool, error: bool, button: Option<Button> }
    /// One field and its button. `secret`: what's typed isn't shown.
    Form { label: Text, placeholder: Text, button: Text, secret: bool, busy: bool, error: Text, submit: Call }
    /// Nothing here yet: what this is for, and what to do.
    Empty { icon: Text, title: Text, text: Text, form: Option<Form>, button: Option<Button> }
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Body {
    Hero(Hero),
    Row(Tiles),
    Grid(Tiles),
    About(About),
    Heading(Heading),
    Choice(Choice),
    List(List),
    Note(Note),
    Form(Form),
    Empty(Empty),
}

/// One part of a page or panel, replaced on its own by its id.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Block {
    pub id: String,
    #[serde(flatten)]
    pub body: Body,
}

/// What a page or a panel shows.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct View {
    /// Where its back button says it goes.
    pub back: Text,
    /// Under a panel's title.
    pub subtitle: Text,
    /// A picture behind it all.
    pub backdrop: Text,
    pub search: Option<Search>,
    pub buttons: Vec<Button>,
    pub blocks: Vec<Block>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct RawView {
    back: Text,
    subtitle: Text,
    backdrop: Text,
    search: Option<Search>,
    buttons: Vec<Button>,
    /// Read one by one: see [`block`].
    blocks: Vec<Json>,
}

/// A change to what an extension shows, for the window to make too.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "do", rename_all = "camelCase")]
pub enum Change {
    /// A page in the sidebar.
    Page { page: u64, title: String, icon: String },
    PageGone { page: u64 },
    /// Goes on to `view`, over what the page showed.
    Push { page: u64, id: u64, view: View },
    /// Goes back until `keep` views are left.
    Back { page: u64, keep: usize },
    /// View `id` shows this now.
    View { page: u64, id: u64, view: View },
    /// One block of view `id` changed. One it doesn't have comes last.
    Block { page: u64, id: u64, block: Block },
    BlockGone { page: u64, id: u64, block: String },
    /// A panel, and its button in the player.
    Panel { panel: u64, title: String, icon: String, tip: String, view: View },
    PanelGone { panel: u64 },
    /// Opens or closes a panel that's there.
    PanelOpen { panel: u64, open: bool },
}

/// What the user did in a page or a panel.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Event {
    /// Used something that has one of the script's functions.
    Call { function: u64, #[serde(default)] args: Vec<Json> },
    /// The page came on show.
    Opened { page: u64 },
    Back { page: u64 },
    /// Back to the page's first view.
    Home { page: u64 },
    /// The panel was opened.
    PanelOpened { panel: u64 },
}

// Reading a script's tables ---------------------------------------------------

/// A Lua value as JSON, with each function in it kept in `functions`.
fn json(lua: &Lua, value: Value, functions: &mut Functions, made: &mut Vec<u64>) -> mlua::Result<Json> {
    let mut left = MAX_VALUES;
    walk(lua, value, &mut |lua, f| {
        let id = functions.add(lua, f)?;
        made.push(id);
        Ok(Json::from(id))
    }, 0, &mut left)
}

/// Takes out the characters that turn the text after them around, with which
/// a file's name can look like another one. What's shown goes through this.
fn unturned(value: &mut Json) {
    const TURNING: [std::ops::RangeInclusive<char>; 2] = ['\u{202a}'..='\u{202e}', '\u{2066}'..='\u{2069}'];
    match value {
        Json::String(s) if s.contains(|c| TURNING.iter().any(|range| range.contains(&c))) => s.retain(|c| !TURNING.iter().any(|range| range.contains(&c))),
        Json::Array(list) => list.iter_mut().for_each(unturned),
        Json::Object(map) => map.values_mut().for_each(unturned),
        _ => {}
    }
}

/// A Lua value as JSON, for what holds no functions.
pub(super) fn plain(lua: &Lua, value: Value) -> mlua::Result<Json> {
    walk(lua, value, &mut |_, _| Err(mlua::Error::runtime("a function can't be saved")), 0, &mut { MAX_VALUES })
}

fn walk(lua: &Lua, value: Value, function: &mut dyn FnMut(&Lua, Function) -> mlua::Result<Json>, depth: usize, left: &mut usize) -> mlua::Result<Json> {
    let too_big = || mlua::Error::runtime("the table is too big, or holds itself");
    let takes = |s: &mlua::LuaString| 1 + s.as_bytes().len() / VALUE_TEXT;
    let value_takes = if let Value::String(s) = &value { takes(s) } else { 1 };
    if depth > MAX_DEPTH {
        return Err(too_big());
    }
    *left = left.checked_sub(value_takes).ok_or_else(too_big)?;
    Ok(match value {
        Value::Nil => Json::Null,
        Value::Boolean(b) => b.into(),
        Value::Integer(n) => n.into(),
        // Lua 5.1 has only floats: a whole one is written as such.
        Value::Number(n) if n.fract() == 0.0 && n.abs() < 9e15 => (n as i64).into(),
        Value::Number(n) => serde_json::Number::from_f64(n).map_or(Json::Null, Json::Number),
        Value::String(s) => s.to_string_lossy().into(),
        Value::Function(f) => function(lua, f)?,
        Value::Table(t) => {
            let length = t.raw_len();
            if length > 0 {
                let mut list = Vec::with_capacity(length.min(*left));
                for i in 1..=length {
                    list.push(walk(lua, t.raw_get(i)?, function, depth + 1, left)?);
                }
                return Ok(Json::Array(list));
            }
            let mut map = serde_json::Map::new();
            for pair in t.pairs::<Value, Value>() {
                let (key, value) = pair?;
                let key = lua.coerce_string(key)?.ok_or_else(|| mlua::Error::runtime("a table's keys must be text"))?;
                *left = left.checked_sub(takes(&key) - 1).ok_or_else(too_big)?;
                map.insert(key.to_string_lossy(), walk(lua, value, function, depth + 1, left)?);
            }
            // An empty table is as good as an empty list.
            if map.is_empty() { Json::Array(Vec::new()) } else { Json::Object(map) }
        }
        _ => return Err(mlua::Error::runtime("a table can hold text, numbers, true or false, tables and functions")),
    })
}

/// JSON as a Lua value. Nothing stands for null, as for what's left out.
pub(super) fn to_lua(lua: &Lua, value: &Json) -> mlua::Result<Value> {
    Ok(match value {
        Json::Null => Value::Nil,
        Json::Bool(b) => Value::Boolean(*b),
        Json::Number(n) => Value::Number(n.as_f64().unwrap_or_default()),
        Json::String(s) => Value::String(lua.create_string(s)?),
        Json::Array(list) => {
            let t = lua.create_table_with_capacity(list.len(), 0)?;
            let mut at = 0;
            for v in list.iter().filter(|v| !v.is_null()) {
                at += 1;
                t.raw_set(at, to_lua(lua, v)?)?;
            }
            Value::Table(t)
        }
        Json::Object(map) => {
            let t = lua.create_table_with_capacity(0, map.len())?;
            for (k, v) in map.iter().filter(|(_, v)| !v.is_null()) {
                t.raw_set(k.as_str(), to_lua(lua, v)?)?;
            }
            Value::Table(t)
        }
    })
}

/// Reads one block. `id`: its id, when it isn't in the table.
fn block(mut value: Json, id: impl FnOnce() -> String) -> Result<Block, String> {
    let fields = value.as_object_mut().ok_or("a block must be a table with a kind")?;
    let own = match fields.remove("id") {
        None | Some(Json::Null) => None,
        Some(Json::String(s)) if s.is_empty() => return Err("a block's id can't be empty".into()),
        Some(Json::String(s)) => Some(s),
        Some(Json::Number(n)) => Some(n.to_string()),
        Some(_) => return Err("a block's id must be text".into()),
    };
    let kind = fields.get("kind").and_then(Json::as_str).unwrap_or("nothing").to_string();
    let body = serde_json::from_value(value).map_err(|e| format!("a block of kind {kind}: {e}"))?;
    Ok(Block { id: own.unwrap_or_else(id), body })
}

fn view(value: Json) -> Result<View, String> {
    let raw: RawView = serde_json::from_value(value).map_err(|e| format!("a view: {e}"))?;
    let mut blocks: Vec<Block> = Vec::with_capacity(raw.blocks.len());
    for (i, value) in raw.blocks.into_iter().enumerate() {
        let block = block(value, || format!("#{}", i + 1))?;
        if blocks.iter().any(|b| b.id == block.id) {
            return Err(format!("a view: two blocks have the id {}", block.id));
        }
        blocks.push(block);
    }
    Ok(View { back: raw.back, subtitle: raw.subtitle, backdrop: raw.backdrop, search: raw.search, buttons: raw.buttons, blocks })
}

/// The functions the window can call, by the numbers it was given. None is
/// used twice, so a click on something just replaced does nothing.
#[derive(Default)]
struct Functions {
    last: u64,
    kept: HashMap<u64, RegistryKey>,
}

impl Functions {
    fn add(&mut self, lua: &Lua, f: Function) -> mlua::Result<u64> {
        self.last += 1;
        self.kept.insert(self.last, lua.create_registry_value(f)?);
        Ok(self.last)
    }

    fn drop(&mut self, lua: &Lua, ids: &[u64]) {
        for key in ids.iter().filter_map(|id| self.kept.remove(id)) {
            let _ = lua.remove_registry_value(key);
        }
    }
}

/// The functions a view on show has: its own under "", and its blocks'.
type Held = HashMap<String, Vec<u64>>;

#[derive(Default)]
struct Page {
    opened: Vec<u64>,
    /// Its views, the one on show last.
    views: Vec<(u64, Held)>,
}

struct Panel {
    title: String,
    icon: String,
    tip: String,
    opened: Vec<u64>,
    /// The functions of what it shows.
    held: Vec<u64>,
}

/// Everything one extension shows besides its dialogs.
#[derive(Default)]
pub(super) struct Shown {
    /// The last id given to a page, view or panel.
    last: u64,
    functions: Functions,
    pages: BTreeMap<u64, Page>,
    panels: BTreeMap<u64, Panel>,
    /// Not sent yet.
    changes: Vec<Change>,
}

/// A page's or panel's fixed parts.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Named {
    title: Text,
    icon: Text,
    tip: Text,
    opened: Call,
}

fn named(value: Json) -> Result<Named, String> {
    let named: Named = serde_json::from_value(value).map_err(|e| e.to_string())?;
    if named.title.0.trim().is_empty() { Err("it needs a title".into()) } else { Ok(named) }
}

fn error(text: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(text.into())
}

impl Shown {
    fn next_id(&mut self) -> u64 {
        self.last += 1;
        self.last
    }

    /// Reads a table with `read`, giving the functions in it too. They're
    /// dropped again if the table is wrong.
    fn read<T>(&mut self, lua: &Lua, table: Value, read: impl FnOnce(Json) -> Result<T, String>) -> mlua::Result<(T, Vec<u64>)> {
        let mut made = Vec::new();
        let result = json(lua, table, &mut self.functions, &mut made).and_then(|mut value| {
            unturned(&mut value);
            read(value).map_err(error)
        });
        match result {
            Ok(read) => Ok((read, made)),
            Err(e) => {
                self.functions.drop(lua, &made);
                Err(e)
            }
        }
    }

    /// Reads a view, and which of its functions each block has.
    fn view(&mut self, lua: &Lua, table: Value) -> mlua::Result<(View, Held)> {
        let (view, made) = self.read(lua, table, view)?;
        let mut held = Held::new();
        let mut left: std::collections::HashSet<u64> = made.into_iter().collect();
        for block in &view.blocks {
            let mut ids = Vec::new();
            calls(&serde_json::to_value(block).unwrap_or_default(), &mut ids);
            ids.retain(|id| left.remove(id));
            held.insert(block.id.clone(), ids);
        }
        held.insert(String::new(), left.into_iter().collect());
        Ok((view, held))
    }

    pub fn page(&mut self, lua: &Lua, table: Value) -> mlua::Result<u64> {
        let (named, functions) = self.read(lua, table, |v| named(v).map_err(|e| format!("revlc.page: {e}")))?;
        let page = self.next_id();
        self.pages.insert(page, Page { opened: functions, views: Vec::new() });
        self.changes.push(Change::Page { page, title: named.title.0, icon: named.icon.0 });
        Ok(page)
    }

    pub fn page_gone(&mut self, lua: &Lua, page: u64) {
        if let Some(gone) = self.pages.remove(&page) {
            self.functions.drop(lua, &gone.opened);
            gone.views.iter().for_each(|(_, held)| held.values().for_each(|ids| self.functions.drop(lua, ids)));
            self.changes.push(Change::PageGone { page });
        }
    }

    /// Shows a new view over what the page shows, or in place of it all.
    pub fn push(&mut self, lua: &Lua, page: u64, table: Value, reset: bool) -> mlua::Result<u64> {
        if !self.pages.contains_key(&page) {
            return Err(error("this page has been removed"));
        }
        let (view, held) = self.view(lua, table)?;
        if reset {
            self.back(lua, page, 0);
        }
        let id = self.next_id();
        self.pages.entry(page).or_default().views.push((id, held));
        self.changes.push(Change::Push { page, id, view });
        Ok(id)
    }

    /// Goes back until `keep` views are left.
    fn back(&mut self, lua: &Lua, page: u64, keep: usize) {
        let Some(on) = self.pages.get_mut(&page).filter(|p| p.views.len() > keep) else { return };
        for (_, held) in on.views.split_off(keep) {
            held.values().for_each(|ids| self.functions.drop(lua, ids));
        }
        self.changes.push(Change::Back { page, keep });
    }

    /// Goes back one view, unless it's the first.
    pub fn pop(&mut self, lua: &Lua, page: u64) {
        let keep = self.pages.get(&page).map_or(0, |p| p.views.len().saturating_sub(1));
        if keep > 0 {
            self.back(lua, page, keep);
        }
    }

    pub fn home(&mut self, lua: &Lua, page: u64) {
        self.back(lua, page, 1);
    }

    /// The page `view` is on, unless it's gone: an answer that comes after
    /// the user went back has nowhere to go.
    fn page_of(&self, view: u64) -> Option<u64> {
        self.pages.iter().find(|(_, p)| p.views.iter().any(|(id, _)| *id == view)).map(|(page, _)| *page)
    }

    pub fn is_open(&self, view: u64) -> bool {
        self.page_of(view).is_some()
    }

    fn held(&mut self, page: u64, view: u64) -> Option<&mut Held> {
        self.pages.get_mut(&page)?.views.iter_mut().find(|(id, _)| *id == view).map(|(_, held)| held)
    }

    /// Makes view `id` show something else. False if it's gone.
    pub fn show(&mut self, lua: &Lua, id: u64, table: Value) -> mlua::Result<bool> {
        let Some(page) = self.page_of(id) else { return Ok(false) };
        let (view, new) = self.view(lua, table)?;
        let old = self.held(page, id).map(|held| std::mem::replace(held, new)).unwrap_or_default();
        old.values().for_each(|ids| self.functions.drop(lua, ids));
        self.changes.push(Change::View { page, id, view });
        Ok(true)
    }

    /// Replaces block `name` of view `id`, or takes it away. False if the
    /// view is gone.
    pub fn set(&mut self, lua: &Lua, id: u64, name: String, table: Value) -> mlua::Result<bool> {
        if name.is_empty() {
            return Err(error("a block's id can't be empty"));
        }
        let Some(page) = self.page_of(id) else { return Ok(false) };
        let (new, functions) = if table.is_nil() {
            (None, Vec::new())
        } else {
            let (mut block, functions) = self.read(lua, table, |v| block(v, String::new))?;
            block.id.clone_from(&name);
            (Some(block), functions)
        };
        let old = self.held(page, id).and_then(|held| if new.is_some() { held.insert(name.clone(), functions) } else { held.remove(&name) });
        self.functions.drop(lua, &old.unwrap_or_default());
        self.changes.push(match new {
            Some(block) => Change::Block { page, id, block },
            None => Change::BlockGone { page, id, block: name },
        });
        Ok(true)
    }

    pub fn panel(&mut self, lua: &Lua, table: Value) -> mlua::Result<u64> {
        let (named, functions) = self.read(lua, table, |v| named(v).map_err(|e| format!("revlc.panel: {e}")))?;
        let panel = self.next_id();
        self.panels.insert(panel, Panel { title: named.title.0, icon: named.icon.0, tip: named.tip.0, opened: functions, held: Vec::new() });
        Ok(panel)
    }

    /// Shows the panel's button in the player, and what it opens. Nothing
    /// takes it away.
    pub fn panel_show(&mut self, lua: &Lua, panel: u64, table: Value) -> mlua::Result<()> {
        if !self.panels.contains_key(&panel) {
            return Err(error("no such panel"));
        }
        let (change, new) = if table.is_nil() {
            (Change::PanelGone { panel }, Vec::new())
        } else {
            let (view, made) = self.read(lua, table, view)?;
            let on = &self.panels[&panel];
            (Change::Panel { panel, title: on.title.clone(), icon: on.icon.clone(), tip: on.tip.clone(), view }, made)
        };
        let old = self.panels.get_mut(&panel).map(|p| std::mem::replace(&mut p.held, new)).unwrap_or_default();
        self.functions.drop(lua, &old);
        self.changes.push(change);
        Ok(())
    }

    pub fn panel_open(&mut self, panel: u64, open: bool) {
        self.changes.push(Change::PanelOpen { panel, open });
    }

    /// The script's function for what the user did, and what to give it.
    pub fn answer(&mut self, lua: &Lua, event: Event) -> Option<(Function, Vec<Json>)> {
        let (id, args) = match event {
            Event::Call { function, args } => (function, args),
            Event::Opened { page } => (*self.pages.get(&page)?.opened.first()?, Vec::new()),
            Event::PanelOpened { panel } => (*self.panels.get(&panel)?.opened.first()?, Vec::new()),
            Event::Back { page } => {
                self.pop(lua, page);
                return None;
            }
            Event::Home { page } => {
                self.home(lua, page);
                return None;
            }
        };
        let function = lua.registry_value(self.functions.kept.get(&id)?).ok()?;
        Some((function, args))
    }

    /// Sends the window what changed since it last heard.
    pub fn flush(&mut self, extension: &str, host: &dyn Host) {
        for change in self.changes.drain(..) {
            host.shown(extension, change);
        }
    }
}

/// The numbers of the functions in a block, as [`json`] wrote them.
fn calls(value: &Json, found: &mut Vec<u64>) {
    match value {
        Json::Object(map) => {
            for (key, value) in map {
                match value {
                    Json::Number(n) if matches!(key.as_str(), "pressed" | "submit" | "open" | "near" | "more" | "retry" | "pick" | "changed") => found.extend(n.as_u64()),
                    _ => calls(value, found),
                }
            }
        }
        Json::Array(list) => list.iter().for_each(|v| calls(v, found)),
        _ => {}
    }
}
