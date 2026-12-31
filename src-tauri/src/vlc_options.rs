//! Every option libVLC and its plugins have, as VLC's Preferences list them
//! with "Show settings: All": read from the module descriptions libvlccore
//! keeps, which aren't part of libVLC's public API.

use super::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// An option's value. On and off, whole numbers, decimals and text are all
/// libVLC has; the kinds below say what they stand for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Bool,
    Int,
    Float,
    Colour,
    Text,
    Password,
    Key,
    /// One plugin, by name.
    Module,
    /// Several plugins, their names joined with colons.
    Modules,
    OpenFile,
    SaveFile,
    Folder,
    Font,
}

impl Kind {
    /// Mirrors CONFIG_ITEM_* in vlc_plugin.h; `None` for headings.
    fn from_vlc(ty: u8) -> Option<Self> {
        Some(match ty {
            0x20 => Self::Float,
            0x41 => Self::Colour,
            0x60 => Self::Bool,
            0x81 => Self::Password,
            0x82 => Self::Key,
            0x84 | 0x85 => Self::Module,
            0x86 | 0x87 => Self::Modules,
            0x8C => Self::OpenFile,
            0x8D => Self::SaveFile,
            0x8E => Self::Folder,
            0x8F => Self::Font,
            t if t & 0xE0 == 0x40 => Self::Int,
            t if t & 0x80 != 0 => Self::Text,
            _ => return None,
        })
    }

    /// `value` as this kind of option holds it, or `None` if it can't be one.
    /// JSON writes 3.0 and 3 alike, so whole numbers count as decimals too.
    pub fn accept(self, value: &Value) -> Option<Value> {
        Some(match (self, value) {
            (Self::Bool, Value::Bool(_)) => value.clone(),
            (Self::Int | Self::Colour, Value::Int(_)) => value.clone(),
            (Self::Float, Value::Float(f)) if f.is_finite() => value.clone(),
            (Self::Float, Value::Int(i)) => Value::Float(*i as f64),
            (Self::Bool | Self::Int | Self::Colour | Self::Float, _) => return None,
            // libVLC reads C strings, and one option per line in its own file.
            (_, Value::Str(s)) => Value::Str(s.replace(['\0', '\n', '\r'], "")),
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VlcOption {
    pub name: String,
    /// The plugin it belongs to: its short name, and what to call it.
    pub module: String,
    pub module_name: String,
    /// CAT_* and SUBCAT_* (vlc_plugin.h): where VLC's tree puts it.
    pub category: i64,
    pub subcategory: i64,
    pub kind: Kind,
    pub label: String,
    pub help: String,
    pub default: Value,
    /// The range, when libVLC limits it.
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// The values to choose from, when they're a fixed list.
    pub choices: Vec<(Value, String)>,
}

impl VlcOption {
    /// `value` as libVLC would take it, kept within the option's range.
    pub fn accept(&self, value: &Value) -> Option<Value> {
        let (min, max) = (self.min.unwrap_or(f64::MIN), self.max.unwrap_or(f64::MAX));
        Some(match self.kind.accept(value)? {
            Value::Int(i) if (i as f64) < min => Value::Int(min as i64),
            Value::Int(i) if (i as f64) > max => Value::Int(max as i64),
            Value::Float(f) => Value::Float(f.clamp(min, max)),
            v => v,
        })
    }
}

/// `module_config_t` of libVLC 3.0 on 64-bit systems. Its flags are a
/// bit-field, laid out differently by each compiler, and not needed here.
#[repr(C)]
struct ModuleConfig {
    kind: u8,
    _flags: [u8; 7],
    capability: *const c_char,
    name: *const c_char,
    text: *const c_char,
    long_text: *const c_char,
    /// `module_value_t` unions: a pointer, an int64_t or a float.
    value: u64,
    default: u64,
    min: u64,
    max: u64,
    list_count: u16,
    list: *const c_void,
    list_text: *const *const c_char,
    list_cb_name: *const c_char,
    owner: *const c_void,
}

const SUBCATEGORY_ITEM: u8 = 0x07;
const CATEGORY_ITEM: u8 = 0x06;

/// The libvlccore functions this needs, on top of [`CoreApi`]'s.
pub(super) struct OptionsApi {
    module_list_get: unsafe extern "C" fn(*mut usize) -> *mut *mut c_void,
    module_list_free: unsafe extern "C" fn(*mut *mut c_void),
    module_config_get: unsafe extern "C" fn(*const c_void, *mut c_uint) -> *mut ModuleConfig,
    module_config_free: unsafe extern "C" fn(*mut ModuleConfig),
    module_get_object: unsafe extern "C" fn(*const c_void) -> *const c_char,
    module_get_name: unsafe extern "C" fn(*const c_void, bool) -> *const c_char,
    module_provides: unsafe extern "C" fn(*const c_void, *const c_char) -> bool,
    config_get_type: unsafe extern "C" fn(*const c_char) -> c_int,
    config_find: unsafe extern "C" fn(*const c_char) -> *const ModuleConfig,
}

impl OptionsApi {
    /// `None` when this libVLC doesn't have them, or isn't one whose
    /// `module_config_t` is the one above: then there's no list of options,
    /// and everything else still works.
    pub(super) fn load(core: &'static Library, version: &str) -> Option<Self> {
        if !version.starts_with("3.0.") || size_of::<usize>() != 8 || size_of::<ModuleConfig>() != 112 {
            return None;
        }
        // SAFETY: the signatures in VLC 3.0's vlc_modules.h and vlc_configuration.h.
        let api = unsafe {
            Self {
                module_list_get: *core.get(b"module_list_get\0").ok()?,
                module_list_free: *core.get(b"module_list_free\0").ok()?,
                module_config_get: *core.get(b"module_config_get\0").ok()?,
                module_config_free: *core.get(b"module_config_free\0").ok()?,
                module_get_object: *core.get(b"module_get_object\0").ok()?,
                module_get_name: *core.get(b"module_get_name\0").ok()?,
                module_provides: *core.get(b"module_provides\0").ok()?,
                config_get_type: *core.get(b"config_GetType\0").ok()?,
                config_find: *core.get(b"config_FindConfig\0").ok()?,
            }
        };
        Some(api)
    }

    /// Whether there's a plugin with one of `names` that does `capability`.
    /// Both, as plugins of other kinds share some names.
    pub(super) fn has_plugin(&self, names: &[&CStr], capability: &CStr) -> bool {
        // SAFETY: the list holds `count` modules, and stays valid until it's freed.
        unsafe {
            let mut count = 0;
            let modules = (self.module_list_get)(&mut count);
            if modules.is_null() {
                return false;
            }
            let found = (0..count).any(|i| {
                let module: *const c_void = *modules.add(i);
                let name = (self.module_get_object)(module);
                !name.is_null() && names.contains(&CStr::from_ptr(name)) && (self.module_provides)(module, capability.as_ptr())
            });
            (self.module_list_free)(modules);
            found
        }
    }

    /// Checks the layout on an option every libVLC 3 has, before trusting it
    /// for the others. Only once libVLC has started: that fills its list.
    fn layout_holds(&self) -> bool {
        unsafe {
            let caching = (self.config_find)(c"network-caching".as_ptr());
            !caching.is_null()
                && (*caching).kind == 0x40
                && !(*caching).name.is_null()
                && CStr::from_ptr((*caching).name) == c"network-caching"
                && (*caching).min == 0
                && (*caching).max == 60_000
        }
    }
}

fn text(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().trim().to_string() }
}

/// What an option says of itself, speaking of ReVLC, the app it's shown in.
/// Only whole words: names such as VLC_PLUGIN_PATH stay.
fn ours(text: &str) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let names = [("VLC media player", "ReVLC"), ("libVLC", "the playback engine"), ("LibVLC", "The playback engine"), ("VLC", "ReVLC")];
    names.iter().fold(text.to_string(), |text, (theirs, ours)| {
        let (mut out, mut from) = (String::new(), 0);
        for (at, _) in text.match_indices(theirs) {
            let end = at + theirs.len();
            if !text[..at].ends_with(word) && !text[end..].starts_with(word) {
                out.push_str(&text[from..at]);
                out.push_str(ours);
                from = end;
            }
        }
        out + &text[from..]
    })
}

/// A C float as its shortest decimal: 0.1, not 0.10000000149.
fn float(bits: u64) -> f64 {
    let f = f32::from_bits(bits as u32);
    f.to_string().parse().unwrap_or(f as f64)
}

/// The value in one of [`ModuleConfig`]'s unions.
unsafe fn read(kind: Kind, bits: u64) -> Value {
    match kind {
        Kind::Bool => Value::Bool(bits != 0),
        Kind::Int | Kind::Colour => Value::Int(bits as i64),
        Kind::Float => Value::Float(float(bits)),
        _ => Value::Str(text(bits as *const c_char)),
    }
}

/// The range in `min` and `max`, leaving out ends that aren't limits:
/// libVLC stores the smallest and largest numbers there are.
fn range(kind: Kind, min: u64, max: u64) -> (Option<f64>, Option<f64>) {
    match kind {
        Kind::Int => {
            let (min, max) = (min as i64, max as i64);
            // Some options give INT_MIN or INT_MAX to mean none.
            ((min > i32::MIN as i64).then_some(min as f64), (max < i32::MAX as i64).then_some(max as f64))
        }
        Kind::Float => {
            let ends = (f32::from_bits(min as u32), f32::from_bits(max as u32));
            ((ends.0 > -f32::MAX).then(|| float(min)), (ends.1 < f32::MAX).then(|| float(max)))
        }
        _ => (None, None),
    }
}

/// A plugin found while listing: what module options choose from.
struct Plugin {
    ptr: *const c_void,
    name: String,
    long_name: String,
    subcategories: Vec<i64>,
}

impl Instance {
    /// Every option of this libVLC, in the order its plugins list them.
    /// Reads libVLC's own tables, loading no plugins; still, not on the
    /// main thread.
    pub fn options(&self) -> Result<Vec<VlcOption>, String> {
        let Some(api) = self.core.options.as_ref().filter(|api| api.layout_holds()) else {
            eprintln!("revlc: libVLC {} doesn't describe its options the way ReVLC reads them", self.version);
            return Err("ReVLC can't read them from this version of the playback engine".into());
        };
        let mut found: Vec<VlcOption> = Vec::new();
        // Options that choose from the plugins: filled in once all are known.
        // By (index in `found`, capability, subcategory).
        let mut choosers: Vec<(usize, Option<CString>, i64)> = Vec::new();
        let mut plugins = Vec::new();
        let mut seen = HashSet::new();
        // SAFETY: the list holds `count` modules, and stays valid until it's
        // freed; `config` holds `items` entries laid out as checked above.
        unsafe {
            let mut count = 0;
            let modules = (api.module_list_get)(&mut count);
            if modules.is_null() {
                return Err("the playback engine didn't list any".into());
            }
            for i in 0..count {
                let module: *const c_void = *modules.add(i);
                let name = text((api.module_get_object)(module));
                let module_name = ours(&text((api.module_get_name)(module, false)));
                let mut plugin = Plugin { ptr: module, name: name.clone(), long_name: ours(&text((api.module_get_name)(module, true))), subcategories: Vec::new() };
                let mut items = 0;
                let config = (api.module_config_get)(module, &mut items);
                let (mut category, mut subcategory) = (0, 0);
                for c in (0..if config.is_null() { 0 } else { items as usize }).map(|j| &*config.add(j)) {
                    match c.kind {
                        CATEGORY_ITEM => (category, subcategory) = (c.value as i64, 0),
                        SUBCATEGORY_ITEM => {
                            subcategory = c.value as i64;
                            plugin.subcategories.push(subcategory);
                        }
                        _ => {}
                    }
                    let Some(kind) = Kind::from_vlc(c.kind) else { continue };
                    let option = text(c.name);
                    // Two plugins can share an option (the two scaletempos
                    // do), and libVLC keeps one value for both.
                    if option.is_empty() || !seen.insert(option.clone()) {
                        continue;
                    }
                    let (min, max) = range(kind, c.min, c.max);
                    let mut choices = Vec::new();
                    if c.list_count > 0 && !c.list.is_null() {
                        for k in 0..c.list_count as usize {
                            let value = match kind {
                                Kind::Int | Kind::Colour => Value::Int(*(c.list as *const c_int).add(k) as i64),
                                Kind::Bool | Kind::Float => break,
                                _ => Value::Str(text(*(c.list as *const *const c_char).add(k))),
                            };
                            let label = if c.list_text.is_null() { String::new() } else { ours(&text(*c.list_text.add(k))) };
                            let label = match (&value, label.is_empty()) {
                                (_, false) => label,
                                (Value::Int(i), _) => i.to_string(),
                                (Value::Str(s), _) if !s.is_empty() => s.clone(),
                                _ => "Default".into(),
                            };
                            choices.push((value, label));
                        }
                    }
                    if matches!(kind, Kind::Module | Kind::Modules) {
                        // By what the plugins can do, or by where they're listed.
                        let by_place = matches!(c.kind, 0x85 | 0x87);
                        let capability = (!by_place && !c.capability.is_null()).then(|| CStr::from_ptr(c.capability).to_owned());
                        choosers.push((found.len(), capability, if by_place { c.min as i64 } else { 0 }));
                    }
                    found.push(VlcOption {
                        name: option,
                        module: name.clone(),
                        module_name: module_name.clone(),
                        category,
                        subcategory,
                        kind,
                        label: ours(&text(c.text)),
                        help: ours(&text(c.long_text)),
                        default: read(kind, c.default),
                        min,
                        max,
                        choices,
                    });
                }
                if !config.is_null() {
                    (api.module_config_free)(config);
                }
                plugins.push(plugin);
            }
            for (at, capability, place) in choosers {
                let fits = |p: &&Plugin| match &capability {
                    Some(capability) => (api.module_provides)(p.ptr, capability.as_ptr()),
                    None => place != 0 && p.subcategories.contains(&place),
                };
                let mut choices: Vec<(Value, String)> = plugins
                    .iter()
                    .filter(fits)
                    .filter(|p| p.name != "core")
                    .map(|p| (Value::Str(p.name.clone()), if p.long_name.is_empty() { p.name.clone() } else { p.long_name.clone() }))
                    .collect();
                choices.sort_by_key(|(_, label)| label.to_lowercase());
                choices.dedup();
                if found[at].kind == Kind::Module {
                    // As VLC's own list: its choice first, then none at all.
                    // Some defaults say "any" for that.
                    let automatic = if found[at].default == Value::Str("any".into()) { "any" } else { "" };
                    choices.insert(0, (Value::Str(automatic.into()), "Automatic".into()));
                    choices.push((Value::Str("none".into()), "None".into()));
                }
                found[at].choices = choices;
            }
            (api.module_list_free)(modules);
        }
        Ok(found)
    }

    /// `value` as the type this libVLC has for the option, by its exact
    /// name; `None` if it has no such option, or of another type.
    fn typed(&self, name: &str, value: &Value) -> Option<Value> {
        let n = cstr(name);
        let class = unsafe { (self.core.options.as_ref()?.config_get_type)(n.as_ptr()) } & VAR_CLASS;
        match (class, value) {
            (VAR_FLOAT, Value::Int(i)) => Some(Value::Float(*i as f64)),
            (VAR_BOOL, Value::Bool(_)) | (VAR_INTEGER, Value::Int(_)) | (VAR_FLOAT, Value::Float(_)) | (VAR_STRING, Value::Str(_)) => Some(value.clone()),
            _ => None,
        }
    }

    /// The names of the `options` this libVLC doesn't have, or not with that
    /// type of value. `None` if this one can't tell.
    pub fn misfits<'a>(&self, options: impl IntoIterator<Item = (&'a String, &'a Value)>) -> Option<Vec<String>> {
        self.core.options.as_ref()?;
        Some(options.into_iter().filter(|(name, value)| self.typed(name, value).is_none()).map(|(name, _)| name.clone()).collect())
    }

    /// Gives an option a value in the running libVLC, the same way its own
    /// command line does: as a variable of the root object, which wins over
    /// the configuration [`Instance::set_config`] changes. What's opened from
    /// then on reads it. False if libVLC doesn't have the option, or not with
    /// that type of value.
    pub fn set_option(&self, name: &str, value: &Value) -> bool {
        let Some(value) = self.typed(name, value) else { return false };
        let n = cstr(name);
        let string = if let Value::Str(s) = &value { cstr(s) } else { CString::default() };
        let (ty, bits) = match &value {
            Value::Bool(b) => (VAR_BOOL, *b as i64),
            Value::Int(i) => (VAR_INTEGER, *i),
            Value::Float(f) => (VAR_FLOAT, (*f as f32).to_bits() as i64),
            Value::Str(_) => (VAR_STRING, string.as_ptr() as i64),
        };
        // SAFETY: libVLC copies the text. The root object is found as in `put_config`.
        unsafe {
            let obj = *(self.inst as *mut *mut c_void);
            let current = (self.core.var_type)(obj, n.as_ptr());
            if current == 0 {
                (self.core.var_create)(obj, n.as_ptr(), ty);
            } else if current & VAR_CLASS != ty {
                return false;
            }
            (self.core.var_set)(obj, n.as_ptr(), ty, bits) == 0
        }
    }
}

const VAR_BOOL: c_int = 0x20;
/// VLC_VAR_CLASS: the type without its flags.
const VAR_CLASS: c_int = 0xF0;

/// Filter chains the user asked for under Advanced, by option name. ReVLC sets
/// its own chain on each player for the Effects panel, which would hide them.
static BASE_CHAINS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

pub fn set_base_chain(option: &str, chain: &str) {
    let mut chains = BASE_CHAINS.lock().unwrap_or_else(|e| e.into_inner());
    chains.get_or_insert_default().insert(option.to_string(), chain.trim_matches(':').to_string());
}

/// ReVLC's `chain` for `option`, after the user's own filters.
pub(super) fn with_base_chain(option: &str, chain: &str) -> String {
    let chains = BASE_CHAINS.lock().unwrap_or_else(|e| e.into_inner());
    match chains.as_ref().and_then(|c| c.get(option)).filter(|base| !base.is_empty()) {
        Some(base) if chain.is_empty() => base.clone(),
        Some(base) => format!("{base}:{chain}"),
        None => chain.to_string(),
    }
}

impl VlcEngine {
    pub fn instance(&self) -> Arc<Instance> {
        self.instance.clone()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn options_speak_of_revlc() {
        assert_eq!(super::ours("Use VLC's own font (VLC media player)."), "Use ReVLC's own font (ReVLC).");
        assert_eq!(super::ours("LibVLC reads VLC_PLUGIN_PATH, as libVLC does."), "The playback engine reads VLC_PLUGIN_PATH, as the playback engine does.");
    }
}
