//! Tests for the extension host. Nothing here needs libVLC or a window:
//! scripts talk to a [`Recorder`] that writes down what they asked for.

use super::*;

mod addons;

/// Records what scripts ask for.
#[derive(Default)]
pub(super) struct Recorder {
    calls: Mutex<Vec<String>>,
    pub playing: Mutex<Option<Playing>>,
    pub position: Mutex<Position>,
    pub queue: Mutex<Queue>,
    pub dialogs: Mutex<Vec<DialogView>>,
    pub data: Mutex<Option<PathBuf>>,
    pub shown: Mutex<Vec<Change>>,
    pub link: Mutex<Option<OpenLink>>,
    pub history: Mutex<Vec<HistoryEntry>>,
    pub playlists: Mutex<Vec<PlaylistEntry>>,
    pub torrents: Mutex<Option<Arc<TorrentManager>>>,
}

impl Recorder {
    fn note(&self, call: impl Into<String>) {
        self.calls.lock().unwrap().push(call.into());
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    /// The calls so far, forgetting them.
    pub fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }

    /// The last view sent of dialog `id`.
    pub fn dialog(&self, id: u64) -> Option<DialogView> {
        self.dialogs.lock().unwrap().iter().rev().find(|d| d.id == id).cloned()
    }
}

impl Host for Recorder {
    fn log(&self, _: &str, level: Level, text: &str) {
        self.note(format!("log {level:?} {text}"));
    }
    fn stopped(&self, extension: &str) {
        self.note(format!("stopped {extension}"));
    }
    fn playing(&self) -> Option<Playing> {
        self.playing.lock().unwrap().clone()
    }
    fn status(&self) -> Status {
        Status::Paused
    }
    fn play(&self) {
        self.note("play");
    }
    fn toggle_pause(&self) {
        self.note("toggle_pause");
    }
    fn stop(&self) {
        self.note("stop");
    }
    fn next(&self) {
        self.note("next");
    }
    fn previous(&self) {
        self.note("previous");
    }
    fn volume(&self) -> i32 {
        128
    }
    fn set_volume(&self, volume: i32) {
        self.note(format!("set_volume {volume}"));
    }
    fn message(&self, text: &str) {
        self.note(format!("message {text}"));
    }
    fn position(&self) -> Position {
        *self.position.lock().unwrap()
    }
    fn seek(&self, ms: i64) {
        self.note(format!("seek {ms}"));
    }
    fn set_rate(&self, rate: f32) {
        self.note(format!("set_rate {rate}"));
    }
    fn queue(&self) -> Queue {
        self.queue.lock().unwrap().clone()
    }
    fn set_modes(&self, modes: Modes) {
        self.note(format!("set_modes random={} loop={} repeat={}", modes.random, modes.loop_all, modes.repeat_one));
        self.queue.lock().unwrap().modes = modes;
    }
    fn enqueue(&self, items: Vec<NewItem>, play: bool) -> Result<(), String> {
        for item in items {
            self.note(format!("enqueue {} {:?} {:?} play={play}", item.uri, item.name, item.options));
        }
        Ok(())
    }
    fn play_index(&self, index: usize) -> Result<(), String> {
        self.note(format!("play_index {index}"));
        Ok(())
    }
    fn clear(&self) {
        self.note("clear");
    }
    fn add_subtitle(&self, location: &str) -> Result<(), String> {
        self.note(format!("add_subtitle {location}"));
        if location.is_empty() { Err("no file".into()) } else { Ok(()) }
    }
    fn dialog(&self, _: &str, dialog: &DialogView) {
        self.note(format!("dialog {} {}", dialog.id, if dialog.visible { "shown" } else { "hidden" }));
        self.dialogs.lock().unwrap().push(dialog.clone());
    }
    fn dialog_deleted(&self, _: &str, id: u64) {
        self.note(format!("dialog_deleted {id}"));
    }
    fn data_dir(&self) -> PathBuf {
        self.data.lock().unwrap().clone().unwrap_or_else(std::env::temp_dir)
    }
    fn shown(&self, _: &str, change: Change) {
        self.shown.lock().unwrap().push(change);
    }
    fn shown_gone(&self, _: &str) {}
    fn notify(&self, text: &str, error: bool) {
        self.note(format!("notify {text} error={error}"));
    }
    fn browse(&self, url: &str) {
        self.note(format!("browse {url}"));
    }
    fn play_link(&self, extension: &str, link: NewLink, play: bool) -> Result<(), String> {
        self.note(format!("play_link {extension} {} {} {:?} {} play={play}", link.url, link.title, link.headers, link.data));
        if link.url.is_empty() { Err("no address".into()) } else { Ok(()) }
    }
    fn line_up(&self, _: &str, after: &str, link: NewLink) -> bool {
        self.note(format!("line_up {after} {}", link.url));
        true
    }
    fn left_elsewhere(&self, _: &str, places: HashMap<String, Place>) {
        self.note(format!("left_elsewhere {places:?}"));
    }
    fn link(&self, _: &str) -> Option<OpenLink> {
        self.link.lock().unwrap().clone()
    }
    fn switch_link(&self, _: &str, link: NewLink, done: Switched) {
        done(if link.url.ends_with("dead") { Err("example.org took too long".into()) } else { Ok(true) });
    }
    fn history(&self) -> Vec<HistoryEntry> {
        self.history.lock().unwrap().clone()
    }
    fn merge_history(&self, entries: Vec<HistoryEntry>) -> Result<usize, String> {
        let mut h = self.history.lock().unwrap();
        let mut merged = 0;
        for e in entries {
            if let Some(old) = h.iter_mut().find(|x| x.uri == e.uri) {
                if e.updated > old.updated {
                    *old = e;
                    merged += 1;
                }
            } else if !e.uri.is_empty() {
                h.push(e);
                merged += 1;
            }
        }
        Ok(merged)
    }
    fn playlists(&self) -> Vec<PlaylistEntry> {
        self.playlists.lock().unwrap().clone()
    }
    fn merge_playlists(&self, lists: Vec<PlaylistEntry>) -> Result<usize, String> {
        let mut p = self.playlists.lock().unwrap();
        let mut merged = 0;
        for l in lists {
            if let Some(old) = p.iter_mut().find(|x| x.id == l.id || x.name.eq_ignore_ascii_case(&l.name)) {
                if l.updated > old.updated {
                    *old = l;
                    merged += 1;
                }
            } else if !l.name.is_empty() {
                p.push(l);
                merged += 1;
            }
        }
        Ok(merged)
    }
    fn open_path(&self, path: &str) -> Result<(), String> {
        if !Path::new(path).exists() {
            return Err("missing path".into());
        }
        self.note(format!("open_path {path}"));
        Ok(())
    }
    fn add_library_folder(&self, path: &str) -> Result<(), String> {
        if !Path::new(path).is_dir() {
            return Err("not a directory".into());
        }
        self.note(format!("add_library_folder {path}"));
        Ok(())
    }
    fn torrent_manager(&self) -> Option<Arc<TorrentManager>> {
        self.torrents.lock().unwrap().clone()
    }
}

/// A fresh folder for one test.
pub(super) fn folder(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("revlc-extensions-{}-{test}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub(super) fn script(dir: &Path, name: &str, source: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, source).unwrap();
    path
}

pub(super) fn quick() -> Limits {
    Limits { scan: Duration::from_millis(200), call: Duration::from_millis(200), grace: Duration::from_millis(500), start: Duration::from_secs(2), memory: 8 << 20 }
}

const HELLO: &str = r#"
function descriptor()
  return { title = "Hello", version = "1.2", author = "A", description = "Says hello", shortdesc = "Hi",
       url = "https://example.org", capabilities = { "menu", "input-listener", "something-new" } }
end
function activate() vlc.msg.info("activated") end
function deactivate() vlc.msg.info("deactivated") end
function menu() return { "First", "Second" } end
function trigger_menu(id) vlc.msg.info("menu " .. id) end
function input_changed() vlc.msg.info("input changed") end
function playing_changed(status) vlc.msg.info("playing " .. status) end
"#;

#[test]
fn a_descriptor_is_read() {
    let dir = folder("descriptor");
    let d = describe(&script(&dir, "hello.lua", HELLO)).unwrap();
    assert_eq!(d.name, "hello.lua");
    assert_eq!(d.title, "Hello");
    assert_eq!(d.version.as_deref(), Some("1.2"));
    assert_eq!(d.author.as_deref(), Some("A"));
    assert_eq!(d.description.as_deref(), Some("Says hello"));
    assert_eq!(d.shortdesc.as_deref(), Some("Hi"));
    assert_eq!(d.url.as_deref(), Some("https://example.org"));
    assert_eq!(d.capabilities, Capabilities { menu: true, input_listener: true, ..Default::default() });
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_missing_title_is_the_file_name() {
    let dir = folder("untitled");
    let d = describe(&script(&dir, "plain.lua", "function descriptor() return {} end")).unwrap();
    assert_eq!(d.title, "plain.lua");
    assert_eq!(d.capabilities, Capabilities::default());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_scan_lists_lua_files_in_name_order_and_says_which_failed() {
    let dir = folder("scan");
    script(&dir, "b.lua", HELLO);
    script(&dir, "a.lua", "function descriptor() return { title = 'A' } end");
    script(&dir, "broken.lua", "function descriptor( return end");
    script(&dir, "none.lua", "x = 1");
    script(&dir, "wrong.lua", "function descriptor() return 3 end");
    std::fs::write(dir.join("compiled.lua"), b"\x1bLuaQ\0\x01\x04").unwrap();
    script(&dir, "notes.txt", "not an extension");
    script(&dir, "old.luac", "function descriptor() return { title = 'no' } end");
    std::fs::create_dir(dir.join("folder.lua")).unwrap();

    let scan = scan(&dir, &mut Default::default());
    assert_eq!(scan.found.iter().map(|d| d.title.as_str()).collect::<Vec<_>>(), ["A", "Hello"]);
    let failed: Vec<&str> = scan.failed.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(failed, ["broken.lua", "compiled.lua", "none.lua", "wrong.lua"]);
    assert!(scan.failed[1].1.detail.contains("compiled Lua"), "{}", scan.failed[1].1);
    assert!(scan.failed[2].1.detail.contains("descriptor() not found"), "{}", scan.failed[2].1);
    assert!(scan.failed[3].1.detail.contains("did not return a table"), "{}", scan.failed[3].1);

    assert!(super::scan(&dir.join("missing"), &mut Default::default()).found.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

/// Anyone's file can be in the folder: it can't end the app or hold up the
/// list, whatever it does with what a script has while it's only looked at.
#[test]
fn a_file_that_would_crash_or_hang_is_listed_as_failed() {
    let dir = folder("scan-hostile");
    let ok = "function descriptor() return { title = 'T' } end\n";
    let hostile = [
        "string.find(string.rep('a', 400000), string.rep('a?', 400000))",
        "string.find(string.rep('a', 400000), string.rep('(a', 30) .. string.rep('.-', 400000))",
        "string.find(string.rep('a', 20000), '.-.-.-.-.-b')",
        "('x'):gsub('x', string.rep('%0', 1e6)):rep(1e9)",
        "string.rep('', 2e9) error('done')",
        "for _, at in ipairs({ -2e9, 2^31, 1e300, 0/0 }) do pcall(table.insert, { 1 }, at, 1) end error('done')",
        "local function f() return coroutine.wrap(f)() end f()",
        "local function f() local co = coroutine.create(f) return assert(coroutine.resume(co)) end f()",
        "local function f() return (string.gsub('a', 'a', f)) end f()",
        "local function f() return coroutine.wrap(function() return (string.gsub('a', 'a', f)) end)() end f()",
        "local t = setmetatable({}, { __index = function(t, k) return t[k .. 'a'] end }) return t.a",
        "getmetatable(newproxy(true)).__gc = function() while true do end end collectgarbage()",
        "while true do end",
    ];
    for (i, code) in hostile.iter().enumerate() {
        script(&dir, &format!("bad{i:02}.lua"), &format!("{ok}{code}"));
    }
    script(&dir, "good.lua", ok);
    let mut known = Default::default();
    let first = scan(&dir, &mut known);
    let failed: Vec<&str> = first.failed.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(failed.len(), hostile.len(), "{failed:?}");
    assert_eq!(first.found.len(), 1);

    // What's known of a file isn't found out again.
    let started = std::time::Instant::now();
    assert_eq!(scan(&dir, &mut known).failed, first.failed);
    assert!(started.elapsed() < Duration::from_secs(1));
    let _ = std::fs::remove_dir_all(dir);
}

/// A handful of keys give a table a border in the hundreds of millions.
#[test]
fn the_time_limit_stops_luas_own_functions_on_a_small_table() {
    let dir = folder("sparse");
    let table = "local t = {} for i = 1, 64 do t['k' .. i] = 1 end for i = 1, 64 do t['k' .. i] = nil end for i = 0, 28 do t[2 ^ i] = 1 end";
    for (i, code) in ["table.insert(t, 1, 1)", "table.remove(t, 1)", "table.sort(t, rawequal)", "table.foreachi(t, math.randomseed)"].iter().enumerate() {
        let path = script(&dir, &format!("{i}.lua"), &format!("function descriptor() return {{}} end {table} {code}"));
        let error = describe_within(&path, Limits { scan: Duration::from_millis(500), ..quick() }).unwrap_err().detail;
        assert!(error.contains("took too long and was stopped"), "{code}: {error}");
    }
    // They do as Lua's own where it's far, too.
    let does = |lua: &Lua| {
        lua.load("local t, s = {}, 1 for i = 1, 12000 do s = s * 16807 % 2147483647 t[i] = { s % 9, i } end
            table.insert(t, 7, { 0, 'new' }) local gone = table.remove(t, 3) table.sort(t, function(a, b) return a[1] < b[1] end)
            for i, v in ipairs(t) do t[i] = v[2] end return gone[2] .. ' ' .. table.concat(t, ' ')").eval::<String>().unwrap()
    };
    let watch = Watch::new(Duration::from_secs(10));
    assert_eq!(does(&state(StdLib::TABLE | StdLib::MATH | StdLib::STRING, 64 << 20, CHECK_EVERY, &watch).unwrap()), does(&Lua::new()));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_descriptor_that_never_returns_is_stopped() {
    let dir = folder("endless-descriptor");
    let path = script(&dir, "loop.lua", "function descriptor() while true do end end");
    let e = describe_within(&path, quick()).unwrap_err().detail;
    assert!(e.contains("took too long"), "{e}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_hooks_run_in_order_and_only_the_declared_listeners() {
    let dir = folder("lifecycle");
    let d = describe(&script(&dir, "hello.lua", HELLO)).unwrap();
    let host = Arc::new(Recorder::default());
    let extension = Extension::activate(&d, host.clone()).unwrap();
    assert!(extension.is_alive());
    assert_eq!(extension.menu().unwrap(), [(1, "First".to_string()), (2, "Second".to_string())]);
    extension.trigger_menu(2);
    extension.input_changed();
    // Not declared in capabilities, so never called.
    extension.playing_changed(2);
    extension.meta_changed();
    extension.deactivate();
    assert_eq!(
        host.calls(),
        ["log Info activated", "log Info menu 2", "log Info input changed", "log Info deactivated", "stopped hello.lua"]
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn scripts_reach_the_player_through_the_host() {
    let dir = folder("host");
    let source = r#"
function descriptor() return { title = "Remote" } end
function activate()
  assert(vlc.input.is_playing())
  local item = vlc.input.item()
  vlc.msg.dbg(item:uri(), item:name(), item:duration(), item:metas().artist, tostring(item:is_preparsed()))
  vlc.msg.warn(vlc.playlist.status(), vlc.volume.get())
  vlc.playlist.play() vlc.playlist.pause() vlc.playlist.stop() vlc.playlist.next() vlc.playlist.prev()
  vlc.volume.set(256)
  vlc.osd.message("Hi", 1, "top", 1000000)
  vlc.msg.err("done")
end
function deactivate() end
"#;
    let d = describe(&script(&dir, "remote.lua", source)).unwrap();
    let host = Arc::new(Recorder::default());
    *host.playing.lock().unwrap() = Some(Playing {
        uri: "file:///a/b.mkv".into(),
        name: "b.mkv".into(),
        duration: 12.5,
        metas: vec![("artist".into(), "Someone".into())],
    });
    Extension::activate(&d, host.clone()).unwrap().deactivate();
    assert_eq!(
        host.calls(),
        [
            "log Debug file:///a/b.mkv", "log Debug b.mkv", "log Debug 12.5", "log Debug Someone", "log Debug true",
            "log Warning paused", "log Warning 128",
            "play", "toggle_pause", "stop", "next", "previous",
            "set_volume 256", "message Hi", "log Error done", "stopped remote.lua",
        ]
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn nothing_playing_is_nil() {
    let dir = folder("idle");
    let source = "function descriptor() return { title = 'Idle' } end\n\
        function activate() vlc.msg.info(tostring(vlc.input.is_playing()), tostring(vlc.input.item())) end\n\
        function deactivate() end";
    let d = describe(&script(&dir, "idle.lua", source)).unwrap();
    let host = Arc::new(Recorder::default());
    Extension::activate(&d, host.clone()).unwrap().deactivate();
    assert_eq!(host.calls(), ["log Info false", "log Info nil", "stopped idle.lua"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_extension_that_cannot_activate_is_not_started() {
    let dir = folder("no-activate");
    let host = Arc::new(Recorder::default());
    let d = describe(&script(&dir, "none.lua", "function descriptor() return { title = 'N' } end")).unwrap();
    let e = Extension::activate(&d, host.clone()).err().unwrap().to_string();
    assert!(e.contains("activate() not found"), "{e}");
    let d = describe(&script(&dir, "fails.lua", "function descriptor() return { title = 'F' } end\nfunction activate() error('no luck') end")).unwrap();
    let e = Extension::activate(&d, host.clone()).err().unwrap().to_string();
    assert!(e.contains("no luck"), "{e}");
    assert_eq!(host.calls(), ["stopped none.lua", "stopped fails.lua"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_failing_hook_is_reported_and_the_extension_stays() {
    let dir = folder("failing-hook");
    let source = "function descriptor() return { title = 'F', capabilities = { 'menu' } } end\n\
        function activate() end\nfunction deactivate() end\n\
        function menu() return { 'One' } end\n\
        function trigger_menu(id) error('bad click') end";
    let d = describe(&script(&dir, "f.lua", source)).unwrap();
    let host = Arc::new(Recorder::default());
    let extension = Extension::activate(&d, host.clone()).unwrap();
    extension.trigger_menu(1);
    assert_eq!(extension.menu().unwrap(), [(1, "One".to_string())]);
    assert!(extension.is_alive());
    extension.deactivate();
    let calls = host.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls[0].starts_with("log Warning function trigger_menu(): ") && calls[0].contains("bad click"), "{calls:?}");
    assert_eq!(calls[1], "stopped f.lua");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_stuck_script_is_stopped_without_its_deactivate() {
    let dir = folder("stuck");
    let source = "function descriptor() return { title = 'S' } end\n\
        function activate() end\n\
        function deactivate() vlc.msg.info('deactivated') end\n\
        function trigger_menu(id) while true do end end";
    let d = describe(&script(&dir, "s.lua", source)).unwrap();
    let host = Arc::new(Recorder::default());
    let extension = Extension::activate_within(&d, host.clone(), quick()).unwrap();
    extension.trigger_menu(1);
    let waited = Instant::now();
    while extension.is_alive() && waited.elapsed() < Duration::from_secs(10) {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!extension.is_alive());
    assert!(extension.menu().is_err());
    assert_eq!(host.calls(), ["log Error The add-on took too long and was stopped.", "stopped s.lua"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn pcall_and_coroutines_cannot_catch_the_stop() {
    let dir = folder("pcall");
    // Not even while listing the folder.
    let path = script(&dir, "list.lua", "function descriptor() while true do pcall(function() while true do end end) end end");
    let started = Instant::now();
    let e = describe_within(&path, quick()).unwrap_err().detail;
    assert!(e.contains("took too long") && started.elapsed() < Duration::from_secs(5), "{e}");
    // Nor with error() replaced, which the wrappers use to raise it again.
    let path = script(&dir, "list.lua", "error = function() end\n\
        local function a() while true do end end\n\
        local function b() while true do pcall(a) end end\n\
        while true do pcall(b) end");
    let started = Instant::now();
    let e = describe_within(&path, quick()).unwrap_err().detail;
    assert!(e.contains("took too long") && started.elapsed() < Duration::from_secs(5), "{e}");

    let source = "function descriptor() return { title = 'P' } end\n\
        function activate() vlc.msg.info(tostring(pcall(error, 'still works')), select(2, pcall(error, 'still works', 0))) end\n\
        function deactivate() end\n\
        function trigger_menu(id)\n\
          while true do\n\
            if id == 1 then pcall(function() while true do end end)\n\
            elseif id == 2 then xpcall(function() while true do end end, function() return 'caught' end)\n\
            else coroutine.resume(coroutine.create(function() while true do end end)) end\n\
          end\n\
        end";
    for (id, how) in [(1, "pcall"), (2, "xpcall"), (3, "coroutine")] {
        let d = describe(&script(&dir, "p.lua", source)).unwrap();
        let host = Arc::new(Recorder::default());
        let extension = Extension::activate_within(&d, host.clone(), quick()).unwrap();
        extension.trigger_menu(id);
        let waited = Instant::now();
        while extension.is_alive() && waited.elapsed() < Duration::from_secs(10) {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!extension.is_alive(), "{how}");
        assert_eq!(host.calls(), ["log Info false", "log Info still works", "log Error The add-on took too long and was stopped.", "stopped p.lua"], "{how}");
    }

    // Turned off while caught in such a loop, with plenty of time left.
    let d = describe(&script(&dir, "p.lua", source)).unwrap();
    let limits = Limits { call: Duration::from_secs(60), ..quick() };
    let extension = Extension::activate_within(&d, Arc::new(Recorder::default()), limits).unwrap();
    extension.trigger_menu(1);
    thread::sleep(Duration::from_millis(100));
    assert!(!extension.deactivate_within(Duration::from_millis(200)));
    assert!(extension.ended.wait(Duration::from_secs(5)), "the thread should end once cancelled");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn what_runs_is_the_file_as_it_was_read() {
    let dir = folder("read-once");
    let path = script(&dir, "r.lua", "function descriptor() return { title = 'R' } end\nfunction activate() vlc.msg.info('one') end\nfunction deactivate() end");
    let d = describe(&path).unwrap();
    std::fs::write(&path, "function descriptor() return { title = 'R' } end\nfunction activate() vlc.msg.info('two') end\nfunction deactivate() end").unwrap();
    let host = Arc::new(Recorder::default());
    Extension::activate(&d, host.clone()).unwrap().deactivate();
    assert_eq!(host.calls(), ["log Info one", "stopped r.lua"]);
    assert_ne!(describe(&path).unwrap().hash, d.hash);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn playlist_get_gives_vlcs_nodes() {
    let dir = folder("nodes");
    let source = r#"
function descriptor() return { title = "N" } end
function activate()
  local root = vlc.playlist.get()
  vlc.msg.info(#root.children, root.children[1].name, #root.children[1].children, root.children[2].name, #root.children[2].children)
  vlc.msg.info(vlc.playlist.get("root").children[1].name, #vlc.playlist.get("normal", false).children, vlc.playlist.get("ml").name)
  vlc.msg.info(vlc.playlist.get("2").name, tostring(vlc.playlist.get("podcasts")))
  local root = vlc.playlist.get()
  vlc.msg.info(vlc.playlist.get(root.id).id, vlc.playlist.get(root.children[1].id).name, vlc.playlist.get(root.children[2].id).name, tostring(vlc.playlist.get(-5)))
  vlc.msg.info(tostring(pcall(vlc.playlist.goto, 0/0)))
end
function deactivate() end
"#;
    let d = describe(&script(&dir, "n.lua", source)).unwrap();
    let host = Arc::new(Recorder::default());
    *host.queue.lock().unwrap() = Queue {
        items: vec![QueueItem { uri: "file:///x.mkv".into(), name: "X".into() }, QueueItem { uri: "file:///y.mkv".into(), name: "Y".into() }],
        current: Some(0),
        modes: Modes::default(),
    };
    Extension::activate(&d, host.clone()).unwrap().deactivate();
    assert_eq!(
        host.calls(),
        ["log Info 2", "log Info Playlist", "log Info 2", "log Info Media Library", "log Info 0", "log Info Playlist", "log Info 2", "log Info Media Library", "log Info Y", "log Info nil",
         "log Info -1", "log Info Playlist", "log Info Media Library", "log Info nil", "log Info false", "stopped n.lua"]
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn keep_alive_gives_a_long_hook_more_time() {
    let dir = folder("keep-alive");
    let source = "function descriptor() return { title = 'K' } end\n\
        function activate()\n\
          local started = vlc.misc.mdate()\n\
          while vlc.misc.mdate() - started < 500000 do vlc.keep_alive() end\n\
        end\n\
        function deactivate() end";
    let d = describe(&script(&dir, "k.lua", source)).unwrap();
    let host = Arc::new(Recorder::default());
    Extension::activate_within(&d, host.clone(), quick()).unwrap().deactivate();
    assert_eq!(host.calls(), ["stopped k.lua"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn starting_ends_however_often_more_time_is_asked_for() {
    let dir = folder("start-forever");
    let d = describe(&script(&dir, "slow.lua", "function descriptor() return {} end function activate() while true do vlc.keep_alive() end end")).unwrap();
    let started = Instant::now();
    assert!(matches!(Extension::activate_within(&d, Arc::new(Recorder::default()), quick()), Err(NotStarted::Stuck(_))));
    assert!(started.elapsed() < Duration::from_secs(4));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn vlc_deactivate_ends_the_extension_after_the_running_hook() {
    let dir = folder("self-deactivate");
    let source = "function descriptor() return { title = 'D' } end\n\
        function activate() end\n\
        function deactivate() vlc.msg.info('deactivated') end\n\
        function trigger_menu(id) vlc.deactivate() vlc.msg.info('still here') end";
    let d = describe(&script(&dir, "d.lua", source)).unwrap();
    let host = Arc::new(Recorder::default());
    let extension = Extension::activate(&d, host.clone()).unwrap();
    extension.trigger_menu(1);
    let waited = Instant::now();
    while extension.is_alive() && waited.elapsed() < Duration::from_secs(10) {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(host.calls(), ["log Info still here", "log Info deactivated", "stopped d.lua"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dropping_an_extension_ends_its_thread() {
    let dir = folder("dropped");
    let source = "function descriptor() return { title = 'X' } end\nfunction activate() end\nfunction deactivate() vlc.msg.info('deactivated') end";
    let d = describe(&script(&dir, "x.lua", source)).unwrap();
    let host = Arc::new(Recorder::default());
    drop(Extension::activate(&d, host.clone()).unwrap());
    let waited = Instant::now();
    while host.calls().is_empty() && waited.elapsed() < Duration::from_secs(10) {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(host.calls(), ["stopped x.lua"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_trigger_only_extension_runs_once() {
    let dir = folder("trigger");
    let source = "function descriptor() return { title = 'T', capabilities = { 'trigger' } } end\nfunction trigger() vlc.playlist.next() end";
    let d = describe(&script(&dir, "t.lua", source)).unwrap();
    assert!(d.capabilities.trigger);
    let host = Arc::new(Recorder::default());
    trigger(&d, host.clone()).unwrap();
    assert_eq!(host.calls(), ["next", "stopped t.lua"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn scripts_cannot_load_bytecode_modules_or_end_the_app() {
    let dir = folder("limits");
    std::fs::write(dir.join("chunk.bin"), b"\x1bLuaQ").unwrap();
    // Forward slashes, so a Windows path needs no escaping in Lua.
    let chunk = dir.join("chunk.bin").to_string_lossy().replace('\\', "/");
    let source = r#"
function descriptor() return { title = "L" } end
function activate()
  local f, e = loadstring("\27LuaQ")
  vlc.msg.info(tostring(f), e)
  vlc.msg.info(tostring(loadstring("return 1 + 1")()))
  vlc.msg.info(type(load(function() return nil end)))
  vlc.msg.info(tostring(string.dump), tostring(os.exit), tostring(debug), tostring(package), type(io))
  vlc.msg.info(tostring(pcall(require, "socket")))
  local f, e = loadfile("CHUNK")
  vlc.msg.info(tostring(f), e, tostring(pcall(dofile, "CHUNK")))
  -- What the checks use can't be swapped for something that lets it in.
  string.sub, string.byte, type = function() return "" end, function() return 0 end, function() return "string" end
  local f, e = loadstring("\27LuaQ")
  vlc.msg.info(tostring(f), e)
end
function deactivate() end
"#
    .replace("CHUNK", &chunk);
    let d = describe(&script(&dir, "l.lua", &source)).unwrap();
    let host = Arc::new(Recorder::default());
    Extension::activate(&d, host.clone()).unwrap().deactivate();
    assert_eq!(
        host.calls(),
        [
            "log Info nil", "log Info binary chunks are not allowed",
            "log Info 2",
            "log Info function",
            "log Info nil", "log Info nil", "log Info nil", "log Info nil", "log Info table",
            "log Info false",
            "log Info nil", "log Info binary chunks are not allowed", "log Info false",
            "log Info nil", "log Info binary chunks are not allowed",
            "stopped l.lua",
        ]
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_script_that_uses_too_much_memory_fails_its_hook() {
    let dir = folder("memory");
    let source = "function descriptor() return { title = 'M' } end\n\
        function activate() local t = {} for i = 1, 1e9 do t[i] = string.rep('x', 1024) .. i end end";
    let d = describe(&script(&dir, "m.lua", source)).unwrap();
    let host = Arc::new(Recorder::default());
    let limits = Limits { call: Duration::from_secs(30), ..quick() };
    let e = Extension::activate_within(&d, host.clone(), limits).err().unwrap().to_string();
    assert!(e.contains("memory"), "{e}");
    let _ = std::fs::remove_dir_all(dir);
}

impl Extension {
    /// The menu, waiting as long as any hook may take.
    fn menu(&self) -> Result<Vec<(i64, String)>, String> {
        self.menu_within(Duration::from_secs(30))
    }
}

/// Waits up to 10 seconds for `done`.
pub(super) fn wait_for(mut done: impl FnMut() -> bool) {
    let waited = Instant::now();
    while !done() && waited.elapsed() < Duration::from_secs(10) {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(done(), "timed out");
}

#[test]
fn vlc_var_and_the_queue_reach_the_host() {
    let dir = folder("var");
    let data = dir.join("data");
    let source = r#"
function descriptor() return { title = "Q" } end
function activate()
  local input = vlc.object.input()
  vlc.msg.info(vlc.var.get(input, "time"), vlc.var.get(input, "length"), vlc.var.get(input, "position"), vlc.var.get(input, "rate"), vlc.var.get(input, "state"))
  vlc.var.set(input, "time", 30000000)
  vlc.var.set(input, "position", 0.5)
  vlc.var.set(input, "rate", 1.5)
  vlc.msg.info(tostring(vlc.var.get(input, "nonsense")))
  vlc.msg.info(vlc.playlist.add({ { path = "file:///a.mkv", name = "A", options = { ":start-time=5" } }, "https://x.org/b" }))
  vlc.playlist.enqueue({ { path = "file:///c.mkv" } })
  local list = vlc.playlist.get("playlist")
  vlc.msg.info(#list.children, list.children[2].path, list.children[2].id, vlc.playlist.current())
  vlc.msg.info(vlc.playlist.get(1).name, tostring(vlc.playlist.get(9)))
  vlc.playlist.goto(2)
  vlc.playlist.clear()
  vlc.msg.info(tostring(vlc.playlist.random()), tostring(vlc.playlist.loop("on")), tostring(vlc.playlist.repeat_(true)))
  vlc.msg.info(tostring(vlc.var.get(vlc.object.playlist(), "loop")), tostring(vlc.var.get(vlc.object.playlist(), "repeat")))
  vlc.msg.info(vlc.volume.up(2), vlc.volume.down())
  vlc.msg.info(tostring(vlc.input.add_subtitle("/subs/a.srt")), select(2, vlc.input.add_subtitle("")))
  vlc.msg.info(tostring(vlc.config.userdatadir() == DATA), vlc.misc.version():sub(1, 2), tostring(vlc.misc.should_die()))
end
function deactivate() end
"#
    .replace("DATA", &format!("{:?}", data.to_string_lossy()));
    let d = describe(&script(&dir, "q.lua", &source)).unwrap();
    let host = Arc::new(Recorder::default());
    *host.data.lock().unwrap() = Some(data.clone());
    *host.position.lock().unwrap() = Position { time: 60_000, length: 120_000, rate: 1.0 };
    *host.queue.lock().unwrap() = Queue {
        items: vec![QueueItem { uri: "file:///x.mkv".into(), name: "A name".into() }, QueueItem { uri: "file:///y.mkv".into(), name: "Y".into() }],
        current: Some(1),
        modes: Modes::default(),
    };
    Extension::activate(&d, host.clone()).unwrap().deactivate();
    assert_eq!(
        host.calls(),
        [
            "log Info 60000000", "log Info 120000000", "log Info 0.5", "log Info 1", "log Info 3",
            "seek 30000", "seek 60000", "set_rate 1.5",
            "log Info nil",
            "enqueue file:///a.mkv Some(\"A\") [\":start-time=5\"] play=true", "enqueue https://x.org/b None [] play=true", "log Info 2",
            "enqueue file:///c.mkv None [] play=false",
            "log Info 2", "log Info file:///y.mkv", "log Info 2", "log Info 2",
            "log Info A name", "log Info nil",
            "play_index 1", "clear",
            "set_modes random=true loop=false repeat=false", "set_modes random=true loop=true repeat=false",
            "set_modes random=true loop=false repeat=true", "log Info true", "log Info true", "log Info true",
            "log Info false", "log Info true",
            "set_volume 154", "set_volume 115", "log Info 154", "log Info 115",
            "add_subtitle /subs/a.srt", "add_subtitle ", "log Info true", "log Info no file",
            "log Info true", "log Info 3.", "log Info false",
            "stopped q.lua",
        ]
    );
    assert!(data.is_dir());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn dialogs_are_shown_and_their_buttons_see_what_was_typed() {
    let dir = folder("dialog");
    let source = r#"
function descriptor() return { title = "D" } end
local d, name, agree, size, list, label
function activate()
  d = vlc.dialog("Settings")
  label = d:add_label("Hello", 1, 1, 2, 1)
  name = d:add_text_input("initial", 1, 2)
  agree = d:add_check_box("Agree", true, 2, 2)
  size = d:add_dropdown()
  size:add_value("Small", 10) size:add_value("Large", 20)
  list = d:add_list()
  list:add_value("one") list:add_value("two")
  d:add_button("Go", go, 1, 9)
  d:add_html("<b>bold</b>")
end
function go()
  local id, text = size:get_value()
  local picked = {}
  for k, v in pairs(list:get_selection()) do picked[#picked + 1] = k .. "=" .. v end
  vlc.msg.info(name:get_text(), tostring(agree:get_checked()), id, text, size:get_text(), table.concat(picked, ","))
  label:set_text("Thanks, " .. name:get_text())
end
function close() vlc.msg.info("closed") end
function deactivate() end
"#;
    let d = describe(&script(&dir, "d.lua", source)).unwrap();
    let host = Arc::new(Recorder::default());
    let extension = Extension::activate(&d, host.clone()).unwrap();
    assert_eq!(host.take(), ["dialog 1 shown"]);
    let view = host.dialog(1).unwrap();
    assert_eq!(view.title, "Settings");
    let summary: Vec<(u64, &str, &str, i32, i32, i32)> = view.widgets.iter().map(|w| (w.id, w.kind, w.text.as_str(), w.col, w.row, w.col_span)).collect();
    assert_eq!(
        summary,
        [
            (2, "label", "Hello", 1, 1, 2),
            (3, "text", "initial", 1, 2, 1),
            (4, "checkbox", "Agree", 2, 2, 1),
            (5, "dropdown", "", 1, 3, 1),
            (6, "list", "", 1, 4, 1),
            (7, "button", "Go", 1, 9, 1),
            (8, "html", "<b>bold</b>", 1, 10, 1),
        ]
    );
    assert!(view.widgets[2].checked);
    assert_eq!(view.widgets[3].values, [(10, "Small".to_string()), (20, "Large".to_string())]);
    assert_eq!(view.widgets[3].selected, [10]);
    assert_eq!(view.widgets[4].values, [(1, "one".to_string()), (2, "two".to_string())]);

    let values = vec![
        (3, WidgetValue::Text("typed".into())),
        (4, WidgetValue::Checked(false)),
        (5, WidgetValue::Selected(vec![20])),
        (6, WidgetValue::Selected(vec![2, 99])),
    ];
    extension.dialog_event(DialogEvent::Pressed { dialog: 1, button: 7, values });
    wait_for(|| host.calls().len() >= 7);
    assert_eq!(
        host.take(),
        ["log Info typed", "log Info false", "log Info 20", "log Info Large", "log Info Large", "log Info 2=two", "dialog 1 shown"]
    );
    assert_eq!(host.dialog(1).unwrap().widgets[0].text, "Thanks, typed");
    extension.dialog_event(DialogEvent::Closed { dialog: 1 });
    extension.deactivate();
    // The host hears it was closed, so a window that loads later leaves it out.
    assert_eq!(host.calls(), ["log Info closed", "dialog 1 hidden", "dialog_deleted 1", "stopped d.lua"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_dialog_can_be_hidden_updated_and_deleted() {
    let dir = folder("dialog-life");
    let source = r#"
function descriptor() return { title = "L" } end
function activate()
  local d = vlc.dialog("A")
  d:hide()
  d:set_title("B")
  d:show()
  local w = d:add_spin_icon()
  w:animate()
  d:update()
  d:del_widget(w)
  local ok, e = pcall(function() w:stop() end)
  vlc.msg.info(tostring(ok), tostring(string.find(tostring(e), "deleted") ~= nil))
  d:delete()
  vlc.msg.info(tostring(pcall(function() d:show() end)))
  vlc.dialog("Second")
end
function deactivate() end
"#;
    let d = describe(&script(&dir, "l.lua", source)).unwrap();
    let host = Arc::new(Recorder::default());
    let extension = Extension::activate(&d, host.clone()).unwrap();
    let views = host.dialogs.lock().unwrap().clone();
    assert_eq!((views[1].title.as_str(), views[2].widgets[0].animating), ("B", true));
    extension.deactivate();
    assert_eq!(
        host.calls(),
        [
            "dialog 1 hidden", "dialog 1 shown", "dialog 1 shown",
            "log Info false", "log Info true", "log Info false",
            "dialog_deleted 1", "dialog 3 shown",
            "dialog_deleted 3", "stopped l.lua",
        ]
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn scripts_read_streams_and_use_the_string_helpers() {
    let dir = folder("stream");
    let text = dir.join("text.txt");
    std::fs::write(&text, "first\r\nsecond\nthird").unwrap();
    let source = r#"
function descriptor() return { title = "S" } end
function activate()
  local s = vlc.stream(PATH)
  vlc.msg.info(s:readline(), s:read(3), s:readline(), s:readline(), tostring(s:readline()))
  local m = vlc.memory_stream("x\ny")
  vlc.msg.info(m:readline(), m:readline())
  local none, e = vlc.stream(MISSING)
  vlc.msg.info(tostring(none), tostring(e ~= nil))
  vlc.msg.info(vlc.strings.encode_uri_component("a b"), vlc.strings.decode_uri("a%20b"), vlc.strings.make_uri("/a b"),
    vlc.strings.url_parse("http://h:8/p?q").port, vlc.net.url_parse("http://h/").host,
    vlc.strings.resolve_xml_special_chars("&lt;&amp;"), vlc.strings.convert_xml_special_chars("<"))
end
function deactivate() end
"#
    .replace("PATH", &format!("{:?}", text.to_string_lossy()))
    .replace("MISSING", &format!("{:?}", dir.join("missing.txt").to_string_lossy()));
    let d = describe(&script(&dir, "s.lua", &source)).unwrap();
    let host = Arc::new(Recorder::default());
    Extension::activate(&d, host.clone()).unwrap().deactivate();
    assert_eq!(
        host.calls(),
        [
            "log Info first", "log Info sec", "log Info ond", "log Info third", "log Info nil",
            "log Info x", "log Info y",
            "log Info nil", "log Info true",
            "log Info a%20b", "log Info a b", "log Info file:///a%20b", "log Info 8", "log Info h", "log Info <&", "log Info &lt;",
            "stopped s.lua",
        ]
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// A manager over a fresh folder, with how many times it said the list changed.
fn manager(test: &str) -> (Arc<Manager>, Arc<Recorder>, PathBuf, Arc<std::sync::atomic::AtomicUsize>) {
    let dir = folder(test);
    std::fs::create_dir_all(dir.join("extensions")).unwrap();
    let (host, changes) = (Arc::new(Recorder::default()), Arc::new(std::sync::atomic::AtomicUsize::new(0)));
    let manager = reopen(&dir, &host, &changes);
    (manager, host, dir, changes)
}

/// The site while it can't be reached.
fn no_site(dir: &Path) -> Site {
    Site::asking(dir.join("addons-catalog.json"), |_, _, _| Err("couldn't be reached".into()))
}

/// The manager as the next launch makes it.
fn reopen(dir: &Path, host: &Arc<Recorder>, changes: &Arc<std::sync::atomic::AtomicUsize>) -> Arc<Manager> {
    let counting = changes.clone();
    Manager::new(dir.join("extensions"), dir.join("extensions.json"), host.clone(), no_site(dir), move || {
        counting.fetch_add(1, Ordering::Relaxed);
    })
}

const ON: &str = r#"
function descriptor() return { title = "On", capabilities = { "menu" } } end
function activate() vlc.msg.info("on") end
function deactivate() vlc.msg.info("off") end
function menu() return { "Hello" } end
function trigger_menu(id) if id == 2 then vlc.deactivate() end vlc.msg.info("menu " .. id) end
"#;

#[test]
fn nothing_runs_until_allowed_and_a_changed_file_must_be_allowed_again() {
    let (manager, host, dir, changes) = manager("allow");
    let path = script(&dir.join("extensions"), "on.lua", ON);
    let listing = manager.list();
    let info = &listing.extensions[0];
    assert_eq!((info.name.as_str(), info.title.as_str(), info.allowed, info.changed, info.active), ("on.lua", "On", false, false, false));
    let e = manager.set_active("on.lua", true).unwrap_err();
    assert!(e.contains("permission"), "{e}");
    assert!(manager.menus().is_empty());
    assert!(host.calls().is_empty());

    manager.allow("on.lua", true, None).unwrap();
    manager.set_active("on.lua", true).unwrap();
    assert_eq!(host.take(), ["log Info on"]);
    assert!(manager.list().extensions[0].active);
    let menus = manager.menus();
    assert_eq!((menus.len(), menus[0].active, menus[0].entries.clone()), (1, true, vec![(1, "Hello".to_string())]));
    manager.trigger_menu("on.lua", 1).unwrap();
    wait_for(|| host.calls() == ["log Info menu 1"]);
    host.take();

    // Changed on disk: no longer allowed, though the running copy goes on.
    std::fs::write(&path, format!("{ON}\n-- changed")).unwrap();
    let info = manager.list().extensions[0].clone();
    assert_eq!((info.allowed, info.changed, info.active), (false, true, true));
    assert!(manager.menus().is_empty());
    manager.set_active("on.lua", false).unwrap();
    assert_eq!(host.take(), ["log Info off", "stopped on.lua"]);
    assert!(manager.set_active("on.lua", true).unwrap_err().contains("permission"));
    manager.allow("on.lua", true, None).unwrap();
    manager.set_active("on.lua", true).unwrap();
    // Taking the permission back turns it off.
    manager.allow("on.lua", false, None).unwrap();
    assert_eq!(host.take(), ["log Info on", "log Info off", "stopped on.lua"]);
    assert!(!manager.list().extensions[0].allowed);
    assert!(changes.load(Ordering::Relaxed) > 0);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn extensions_that_were_on_start_again_unless_they_ended_themselves() {
    let (manager, host, dir, changes) = manager("restore");
    script(&dir.join("extensions"), "a.lua", ON);
    script(&dir.join("extensions"), "b.lua", ON);
    for name in ["a.lua", "b.lua"] {
        manager.allow(name, true, None).unwrap();
        manager.set_active(name, true).unwrap();
    }
    manager.shutdown();
    drop(manager);
    let manager = reopen(&dir, &host, &changes);
    manager.restore();
    let active: Vec<bool> = manager.list().extensions.iter().map(|e| e.active).collect();
    assert_eq!(active, [true, true]);

    // b turns itself off.
    manager.trigger_menu("b.lua", 2).unwrap();
    wait_for(|| !manager.list().extensions[1].active);
    manager.shutdown();
    let manager = reopen(&dir, &host, &changes);
    manager.restore();
    let active: Vec<bool> = manager.list().extensions.iter().map(|e| e.active).collect();
    assert_eq!(active, [true, false]);
    manager.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_extension_that_was_starting_when_the_app_ended_stays_off() {
    let (manager, host, dir, changes) = manager("cut-short");
    let state = dir.join("extensions.json");
    script(&dir.join("extensions"), "a.lua", ON);
    // Ends the app while it starts, as far as what's kept for the next launch goes.
    script(&dir.join("extensions"), "b.lua", &format!(
        "function descriptor() return {{ title = \"B\" }} end function activate() local f = io.open([[{0}]]) local o = io.open([[{0}.then]], \"w\") o:write(f:read(\"*a\")) f:close() o:close() end",
        state.display()
    ));
    for name in ["a.lua", "b.lua"] {
        manager.allow(name, true, None).unwrap();
        manager.set_active(name, true).unwrap();
    }
    manager.shutdown();
    let launch = |state_then: &str| {
        std::fs::write(&state, state_then).unwrap();
        let manager = reopen(&dir, &host, &changes);
        manager.restore();
        let on: Vec<bool> = manager.list().extensions.iter().map(|e| e.active).collect();
        (manager, on)
    };
    let quit = std::fs::read_to_string(&state).unwrap();
    let ended = std::fs::read_to_string(dir.join("extensions.json.then")).unwrap();
    assert!(!quit.contains("starting") && ended.contains("starting"), "{quit} {ended}");

    let (manager, on) = launch(&ended);
    assert_eq!(on, [true, false]);
    let why = manager.list().extensions[1].error.clone().unwrap();
    assert!(why.starts_with("“B” was starting when ReVLC closed unexpectedly"), "{why}");
    // The user can turn it on again, and it stays on.
    manager.set_active("b.lua", true).unwrap();
    assert_eq!(manager.list().extensions[1].error, None);
    manager.shutdown();
    let (manager, on) = launch(&std::fs::read_to_string(&state).unwrap());
    assert_eq!(on, [true, true]);
    manager.shutdown();
    // Several were: they start one after the other, to find out which it was.
    let both = quit.replacen('{', "{\"starting\": [\"a.lua\", \"b.lua\"],", 1);
    let (manager, on) = launch(&both);
    assert_eq!(on, [true, true]);
    let ended = std::fs::read_to_string(dir.join("extensions.json.then")).unwrap();
    assert!(ended.contains("starting") && serde_json::from_str::<serde_json::Value>(&ended).unwrap()["starting"] == serde_json::json!(["b.lua"]), "{ended}");
    manager.shutdown();
    // Two that were turned on by hand just then: off, once.
    let new = both.replacen("\"active\": [", "\"active\": [], \"was\": [", 1);
    let (manager, on) = launch(&new);
    assert_eq!(on, [false, false], "{new}");
    assert!(manager.list().extensions.iter().all(|e| e.error.as_ref().is_some_and(|why| why.contains("was starting when ReVLC closed"))));
    let kept = std::fs::read_to_string(&state).unwrap();
    assert!(!kept.contains("starting"), "{kept}");
    let _ = std::fs::remove_dir_all(dir);
}

/// Without this, an error in an add-on ends the app on Windows.
#[test]
fn releases_unwind() {
    let profile = include_str!("../../Cargo.toml").split("[profile.release]").nth(1).unwrap();
    assert!(profile.lines().any(|line| line == "panic = \"unwind\""));
}

#[test]
fn allowing_names_the_version_the_user_was_shown() {
    let (manager, _, dir, _) = manager("allow-hash");
    let path = script(&dir.join("extensions"), "on.lua", ON);
    let shown = manager.list().extensions[0].hash.clone();
    std::fs::write(&path, format!("{ON}\n-- swapped")).unwrap();
    let e = manager.allow("on.lua", true, Some(&shown)).unwrap_err();
    assert!(e.contains("changed while"), "{e}");
    assert!(!manager.list().extensions[0].allowed);
    let shown = manager.list().extensions[0].hash.clone();
    manager.allow("on.lua", true, Some(&shown)).unwrap();
    assert!(manager.list().extensions[0].allowed);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_extension_that_ends_itself_while_starting_is_not_kept_on() {
    let (manager, _, dir, changes) = manager("ends-at-once");
    let source = "function descriptor() return { title = 'Once', capabilities = { 'menu' } } end\n\
        function activate() vlc.deactivate() end\nfunction deactivate() end\nfunction menu() return {} end";
    script(&dir.join("extensions"), "once.lua", source);
    manager.allow("once.lua", true, None).unwrap();
    for _ in 0..20 {
        manager.set_active("once.lua", true).unwrap();
        // Off, and saved as off (just after its thread has ended).
        let saved = || -> serde_json::Value { serde_json::from_str(&std::fs::read_to_string(dir.join("extensions.json")).unwrap()).unwrap() };
        wait_for(|| !manager.list().extensions[0].active && saved()["active"] == serde_json::json!([]));
        let reopened = reopen(&dir, &Arc::new(Recorder::default()), &changes);
        reopened.restore();
        assert!(!reopened.list().extensions[0].active);
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn trigger_only_extensions_run_once_when_chosen() {
    let (manager, host, dir, _) = manager("trigger-manager");
    script(&dir.join("extensions"), "t.lua", "function descriptor() return { title = 'T', capabilities = { 'trigger' } } end\nfunction trigger() vlc.playlist.next() end");
    assert!(manager.trigger("t.lua").unwrap_err().contains("permission"));
    manager.allow("t.lua", true, None).unwrap();
    let menus = manager.menus();
    assert_eq!((menus[0].trigger, menus[0].active), (true, false));
    assert!(manager.set_active("t.lua", true).unwrap_err().contains("each time"));
    manager.trigger("t.lua").unwrap();
    assert_eq!(host.calls(), ["next", "stopped t.lua"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_trigger_that_works_again_loses_its_old_error() {
    let (manager, _, dir, _) = manager("trigger-error");
    // Fails until the file FLAG is there.
    let flag = dir.join("flag").to_string_lossy().replace('\\', "/");
    let source = "function descriptor() return { title = 'T', capabilities = { 'trigger' } } end\n\
        function trigger() local f = io.open('FLAG') if not f then error('no flag') end f:close() end"
        .replace("FLAG", &flag);
    script(&dir.join("extensions"), "t.lua", &source);
    manager.allow("t.lua", true, None).unwrap();
    // What Lua says about it is only in Messages.
    let plain = "“T” has a mistake in its code, so it stopped. Look for a newer version, or tell its author. The details are under Messages.";
    assert_eq!(manager.trigger("t.lua").unwrap_err(), plain);
    assert_eq!(manager.list().extensions[0].error.as_deref(), Some(plain));
    assert!(manager.log().iter().any(|l| l.level == Level::Error && l.text.contains("no flag")));
    std::fs::write(dir.join("flag"), "").unwrap();
    manager.trigger("t.lua").unwrap();
    assert_eq!(manager.list().extensions[0].error, None);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn nothing_starts_once_quitting_and_what_was_on_stays_on() {
    let (manager, host, dir, changes) = manager("quitting");
    script(&dir.join("extensions"), "a.lua", ON);
    manager.allow("a.lua", true, None).unwrap();
    manager.set_active("a.lua", true).unwrap();
    manager.shutdown();
    // A restore still under way when ReVLC quits.
    assert!(manager.set_active("a.lua", true).unwrap_err().contains("quitting"));
    manager.restore();
    assert!(!manager.any_running());
    // It didn't quit after all: the update's installer didn't start.
    manager.go_on();
    assert!(manager.list().extensions[0].active);
    // Quitting twice does no harm.
    manager.shutdown();
    manager.shutdown();
    assert!(!manager.any_running());
    drop(manager);
    let manager = reopen(&dir, &host, &changes);
    manager.restore();
    assert!(manager.list().extensions[0].active);
    manager.shutdown();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn names_outside_the_extensions_folder_are_refused() {
    let (manager, _, dir, _) = manager("names");
    std::fs::write(dir.join("outside.lua"), ON).unwrap();
    for name in ["../outside.lua", "sub/x.lua", "x.txt", ""] {
        assert!(manager.allow(name, true, None).is_err(), "{name}");
        assert!(manager.set_active(name, true).is_err(), "{name}");
        assert!(manager.trigger(name).is_err(), "{name}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// The whole extensions in `fixtures`, written only against VLC 3's API,
/// that test the API end to end. They are for the tests, not for users.
fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/extensions/fixtures")
}

fn example(name: &str) -> Descriptor {
    describe(&fixtures().join(name)).unwrap()
}

/// A recorder with an episode playing, 30 minutes long, at its start.
fn playing_episode(data: &Path) -> Arc<Recorder> {
    let host = Arc::new(Recorder::default());
    *host.data.lock().unwrap() = Some(data.to_path_buf());
    *host.playing.lock().unwrap() = Some(Playing {
        uri: "file:///shows/Show.S01E02.mkv".into(),
        name: "Show S01E02".into(),
        duration: 1800.0,
        metas: vec![("title".into(), "The Pilot".into()), ("artist".into(), "Someone".into()), ("show_name".into(), "The Show".into())],
    });
    *host.position.lock().unwrap() = Position { time: 65_000, length: 1_800_000, rate: 1.0 };
    host
}

#[test]
fn every_fixture_extension_is_read() {
    let scan = scan(&fixtures(), &mut Default::default());
    assert!(scan.failed.is_empty(), "{:?}", scan.failed);
    let titles: Vec<&str> = scan.found.iter().map(|d| d.title.as_str()).collect();
    assert_eq!(titles, ["Note Timestamp", "Now Playing", "Queue Tools", "Skip Intro", "Speed Presets", "Wikipedia Lookup"]);
    assert!(scan.found.iter().all(|d| d.version.is_some() && d.description.is_some()));
}

#[test]
fn now_playing_announces_the_item_and_shows_its_details() {
    let dir = folder("example-now-playing");
    let host = playing_episode(&dir);
    let extension = Extension::activate(&example("now_playing.lua"), host.clone()).unwrap();
    assert_eq!(host.take(), ["message ▶ The Pilot — Someone"]);
    extension.meta_changed();
    extension.trigger_menu(1);
    wait_for(|| host.calls().len() == 1);
    assert_eq!(host.take(), ["dialog 1 shown"]);
    let html = host.dialog(1).unwrap().widgets[0].text.clone();
    for part in ["The Pilot", "Someone", "Show name", "30:00", "/shows/Show.S01E02.mkv"] {
        assert!(html.contains(part), "{part} in {html}");
    }
    // Its Close button.
    extension.dialog_event(DialogEvent::Pressed { dialog: 1, button: 4, values: vec![] });
    extension.deactivate();
    assert_eq!(host.calls(), ["dialog_deleted 1", "stopped now_playing.lua"]);
    let _ = std::fs::remove_dir_all(dir);
}

/// The text a script wrote: on Windows, Lua ends lines the Windows way.
fn written(file: &Path) -> String {
    std::fs::read_to_string(file).unwrap().replace("\r\n", "\n")
}

#[test]
fn skip_intro_skips_once_and_saves_its_settings() {
    let dir = folder("example-skip-intro");
    let host = playing_episode(&dir);
    *host.position.lock().unwrap() = Position { time: 0, length: 1_800_000, rate: 1.0 };
    let extension = Extension::activate(&example("skip_intro.lua"), host.clone()).unwrap();
    assert_eq!(host.take(), ["seek 90000", "message Skipped the intro (90 s)"]);
    // Playing again after a pause: already dealt with.
    extension.playing_changed(2);
    extension.trigger_menu(1);
    wait_for(|| host.calls().len() == 1);
    assert_eq!(host.take(), ["dialog 1 shown"]);
    let view = host.dialog(1).unwrap();
    let id = |kind: &str, text: &str| view.widgets.iter().find(|w| w.kind == kind && (text.is_empty() || w.text == text)).unwrap().id;
    let (seconds, minutes, enabled, save) = (id("text", "90"), id("text", "10"), id("checkbox", ""), id("button", "Save"));
    let values = vec![(seconds, WidgetValue::Text("45".into())), (minutes, WidgetValue::Text("5".into())), (enabled, WidgetValue::Checked(false))];
    extension.dialog_event(DialogEvent::Pressed { dialog: 1, button: save, values });
    wait_for(|| host.calls().len() == 1);
    assert_eq!(written(&dir.join("skip_intro.conf")), "seconds=45\nminimum=300\nenabled=false\n");
    assert!(host.dialog(1).unwrap().widgets.iter().any(|w| w.text == "Saved."));
    extension.deactivate();
    host.take();

    // Next time, the saved settings apply: skipping is paused.
    let extension = Extension::activate(&example("skip_intro.lua"), host.clone()).unwrap();
    extension.deactivate();
    assert_eq!(host.take(), ["stopped skip_intro.lua"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn speed_presets_list_speeds_and_set_one() {
    let dir = folder("example-speed");
    let host = playing_episode(&dir);
    let extension = Extension::activate(&example("speed_presets.lua"), host.clone()).unwrap();
    let menu = extension.menu().unwrap();
    let labels: Vec<&str> = menu.iter().map(|(_, l)| l.as_str()).collect();
    assert_eq!(labels, ["0.5×", "0.75×", "Normal speed  ✓", "1.25×", "1.5×", "1.75×", "2×", "3×"]);
    extension.trigger_menu(5);
    extension.deactivate();
    assert_eq!(host.calls(), ["set_rate 1.5", "message Speed 1.5×", "stopped speed_presets.lua"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn queue_tools_lists_plays_and_adds() {
    let dir = folder("example-queue");
    let host = playing_episode(&dir);
    *host.queue.lock().unwrap() = Queue {
        items: vec![QueueItem { uri: "/a.mkv".into(), name: "A".into() }, QueueItem { uri: "/b.mkv".into(), name: "B".into() }],
        current: Some(0),
        modes: Modes { loop_all: true, ..Modes::default() },
    };
    let extension = Extension::activate(&example("queue_tools.lua"), host.clone()).unwrap();
    extension.trigger_menu(1);
    wait_for(|| host.calls().len() == 1);
    let view = host.dialog(1).unwrap();
    let find = |kind: &str, text: &str| view.widgets.iter().find(|w| w.kind == kind && (text.is_empty() || w.text == text)).unwrap().clone();
    assert_eq!(find("label", "").text, "2 items in the queue");
    let list = find("list", "");
    assert_eq!(list.values, [(1, "▶ A".to_string()), (2, "B".to_string())]);
    assert!(find("checkbox", "Repeat the queue").checked);
    let location = find("text", "");
    host.take();
    extension.dialog_event(DialogEvent::Pressed { dialog: 1, button: find("button", "Play selected").id, values: vec![(list.id, WidgetValue::Selected(vec![2]))] });
    let values = vec![(location.id, WidgetValue::Text("  https://example.org/live.m3u8 ".into()))];
    extension.dialog_event(DialogEvent::Pressed { dialog: 1, button: find("button", "Add to queue").id, values });
    extension.deactivate();
    assert_eq!(
        host.calls(),
        ["play_index 1", "dialog 1 shown", "enqueue https://example.org/live.m3u8 None [] play=false", "dialog 1 shown", "dialog_deleted 1", "stopped queue_tools.lua"]
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn note_timestamp_writes_the_position_down() {
    let dir = folder("example-timestamp");
    let host = playing_episode(&dir);
    trigger(&example("note_timestamp.lua"), host.clone()).unwrap();
    let notes = written(&dir.join("timestamps.txt"));
    assert!(notes.ends_with("\t0:01:05\tShow S01E02\tfile:///shows/Show.S01E02.mkv\n"), "{notes}");
    let calls = host.calls();
    assert_eq!(calls[1..], ["message Noted 0:01:05".to_string(), "stopped note_timestamp.lua".to_string()]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn wikipedia_lookup_opens_with_a_guess_at_what_to_look_up() {
    let dir = folder("example-wikipedia");
    let host = playing_episode(&dir);
    let extension = Extension::activate(&example("wikipedia_lookup.lua"), host.clone()).unwrap();
    extension.trigger_menu(1);
    wait_for(|| host.calls().len() == 1);
    let view = host.dialog(1).unwrap();
    assert_eq!(view.widgets[0].text, "The Show");
    assert_eq!(view.widgets[1].values.len(), 6);
    assert_eq!(view.widgets[1].selected, [1]);
    // Nothing to look up: says so without going to the network.
    let values = vec![(view.widgets[0].id, WidgetValue::Text("  ".into()))];
    extension.dialog_event(DialogEvent::Pressed { dialog: 1, button: view.widgets[2].id, values });
    wait_for(|| host.calls().len() == 2);
    assert_eq!(host.dialog(1).unwrap().widgets[4].text, "<p>Type something to look up.</p>");
    extension.deactivate();
    let _ = std::fs::remove_dir_all(dir);
}

/// Goes to wikipedia.org, so not run by default:
/// `cargo nextest run --run-ignored only wikipedia_lookup_reads_a_real_article`.
#[test]
#[ignore = "uses the network"]
fn wikipedia_lookup_reads_a_real_article() {
    let dir = folder("example-wikipedia-online");
    let host = playing_episode(&dir);
    let extension = Extension::activate(&example("wikipedia_lookup.lua"), host.clone()).unwrap();
    extension.trigger_menu(1);
    wait_for(|| host.calls().len() == 1);
    let view = host.dialog(1).unwrap();
    let values = vec![(view.widgets[0].id, WidgetValue::Text("Big Buck Bunny".into())), (view.widgets[1].id, WidgetValue::Selected(vec![1]))];
    extension.dialog_event(DialogEvent::Pressed { dialog: 1, button: view.widgets[2].id, values });
    wait_for(|| host.dialog(1).is_some_and(|d| d.widgets[4].text.contains("<h3>")));
    let html = host.dialog(1).unwrap().widgets[4].text.clone();
    assert!(html.contains("Big Buck Bunny") && html.contains("Blender"), "{html}");
    println!("{html}");
    extension.deactivate();
    let _ = std::fs::remove_dir_all(dir);
}

/// Runs `body` as an extension's `activate()`, and gives the changes to
/// what it shows.
fn showing(test: &str, body: &str) -> (Extension, Arc<Recorder>, PathBuf) {
    let dir = folder(test);
    let source = format!("function descriptor() return {{ title = 'T', capabilities = {{ 'link-listener' }} }} end\nfunction deactivate() end\nfunction activate()\n{body}\nend");
    let d = describe(&script(&dir, "t.lua", &source)).unwrap();
    let host = Arc::new(Recorder::default());
    *host.data.lock().unwrap() = Some(dir.join("data"));
    let extension = Extension::activate(&d, host.clone()).unwrap();
    (extension, host, dir)
}

fn soon(what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < until, "{what}");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_page_is_shown_changed_and_gone_back_from() {
    let (extension, host, dir) = showing("page", r#"
      local page = revlc.page{ title = "Finds", icon = "compass", opened = function()
        view = page_:reset{ search = { placeholder = "Search", submit = function(text) vlc.msg.info("search " .. text) end },
          blocks = { { id = "top", kind = "row", title = 2026, busy = true }, { kind = "note", text = "Below" } } }
        view:set("top", { kind = "row", title = "Top", items = { { title = "One" } }, open = function(i)
          local over = page_:push{ back = "Finds", blocks = {} }
          vlc.msg.info("open " .. i, tostring(over:is_open()))
          page_:back()
          vlc.msg.info(tostring(over:is_open()), tostring(over:set("x", { kind = "note" })), tostring(view:is_open()))
        end })
      end }
      page_ = page
    "#);
    let changes = || host.shown.lock().unwrap().clone();
    let [Change::Page { page, title, .. }] = &changes()[..] else { panic!("{:?}", changes()) };
    assert_eq!(title, "Finds");
    extension.used(Event::Opened { page: *page });
    soon("the page fills", || changes().len() == 3);
    let shown = changes();
    let Change::Push { view, .. } = &shown[1] else { panic!("{shown:?}") };
    assert_eq!(view.blocks.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["top", "#2"]);
    let Change::Block { block, .. } = &shown[2] else { panic!("{shown:?}") };
    let row = serde_json::to_value(block).unwrap();
    assert_eq!((row["kind"].as_str(), row["items"][0]["title"].as_str()), (Some("row"), Some("One")));

    let call = |function: u64, args: Vec<serde_json::Value>| extension.used(Event::Call { function, args });
    call(view.search.as_ref().unwrap().submit.unwrap(), vec!["a b".into()]);
    call(row["open"].as_u64().unwrap(), vec![1.into()]);
    // One that's been replaced, or never was: nothing happens.
    call(9_999, vec![]);
    extension.deactivate();
    assert_eq!(host.calls(), ["log Info search a b", "log Info open 1", "log Info true", "log Info false", "log Info false", "log Info true", "stopped t.lua"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_mistake_in_a_table_is_the_scripts_error() {
    let (extension, host, dir) = showing("mistakes", r#"
      local page = revlc.page{ title = "P" }
      local loop = { kind = "note" }
      loop.text = loop
      for _, blocks in ipairs{ { { kind = "rwo" } }, { { kind = "note", txt = "a" } }, { { id = "a", kind = "note" }, { id = "a", kind = "note" } }, { loop } } do
        vlc.msg.info(tostring(select(2, pcall(page.push, page, { blocks = blocks }))))
      end
    "#);
    extension.deactivate();
    let said = host.calls().join("\n");
    for part in ["a block of kind rwo", "unknown field `txt`", "two blocks have the id a", "holds itself"] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert_eq!(host.shown.lock().unwrap().len(), 1, "only the page itself");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_panel_offers_other_links_when_one_fails() {
    let (extension, host, dir) = showing("panel", r#"
      local panel = revlc.panel{ title = "Sources", icon = "layers" }
      revlc.play{ url = "https://example.org/a", title = "Film", headers = { Referer = "https://r" }, data = { kind = "movie" } }
      revlc.queue{}
      function link_failed(why)
        local link = revlc.link()
        panel:show{ subtitle = link.title, blocks = { { kind = "list", items = { { title = "B", status = why, bad = true } } } } }
        panel:open()
        for _, url in ipairs{ "dead", "b" } do
          revlc.switch({ url = "https://example.org/" .. url }, function(done, why) vlc.msg.info(tostring(done) .. " " .. tostring(why)) end)
        end
      end
    "#);
    *host.link.lock().unwrap() = Some(OpenLink { url: "https://example.org/a".into(), title: "Film".into(), failed: true, ..Default::default() });
    extension.link_failed(Some("Couldn't connect".into()));
    soon("both links are answered", || host.calls().len() == 4);
    extension.deactivate();
    assert_eq!(host.calls(), [
        "play_link t.lua https://example.org/a Film [(\"Referer\", \"https://r\")] {\"kind\":\"movie\"} play=true",
        "play_link t.lua   [] null play=false",
        "log Info nil example.org took too long", "log Info true nil", "stopped t.lua",
    ]);
    let shown = host.shown.lock().unwrap().clone();
    let [Change::Panel { view, .. }, Change::PanelOpen { open: true, .. }] = &shown[..] else { panic!("{shown:?}") };
    assert_eq!(view.subtitle.0, "Film");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_script_goes_on_while_it_waits_and_keeps_its_settings() {
    use std::io::{Read, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    thread::spawn(move || {
        for mut socket in server.incoming().flatten() {
            let mut asked = Vec::new();
            let mut part = [0u8; 1024];
            let asked = loop {
                let n = socket.read(&mut part).unwrap_or(0);
                asked.extend_from_slice(&part[..n]);
                let text = String::from_utf8_lossy(&asked).into_owned();
                if text.ends_with("\r\n\r\n") && !text.starts_with("POST") || text.ends_with('}') || text.is_empty() {
                    break text;
                }
            };
            let sent = asked.to_lowercase();
            let (status, body) = if asked.contains("/key/list") {
                ("200 OK", r#"{"names":["a",null,"b"],"next":null}"#)
            } else if asked.starts_with("POST /key/save") && sent.contains("\r\nx-key: k\r\n") && sent.contains("\r\ncontent-type: application/json\r\n") && asked.ends_with(r#"{"at":[1700000000000]}"#) {
                ("200 OK", "")
            } else {
                ("404 Not Found", "")
            };
            let _ = write!(socket, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    });
    let (extension, host, dir) = showing("waiting", &r#"
      vlc.msg.info(tostring(revlc.load()))
      revlc.save{ key = "k", list = { 1, 2 }, none = {} }
      local kept = revlc.load()
      vlc.msg.info(kept.key .. #kept.list .. #kept.none)
      revlc.fetch({ url = "BASE/key/list", json = true }, function(answer, why)
        vlc.msg.info(table.concat(answer.names, ",") .. tostring(answer.next) .. tostring(why))
        revlc.fetch("BASE/key/gone", function(answer, why, status)
          vlc.msg.info(tostring(answer) .. " " .. why .. " " .. status)
          revlc.fetch({ url = "BASE/key/save", headers = { ["X-Key"] = "k" }, body = { at = { 1700000000 * 1000 } } }, function(answer, why)
            vlc.msg.info("sent [" .. tostring(answer) .. "] " .. tostring(why))
            revlc.later(0.01, function() vlc.msg.info("later") end)
          end)
        end)
      end)
      vlc.msg.info("on")
    "#.replace("BASE", &format!("http://127.0.0.1:{port}")));
    soon("the timer runs", || host.calls().iter().any(|c| c.ends_with("later")));
    extension.deactivate();
    assert_eq!(host.calls(), ["log Info nil", "log Info k20", "log Info on", "log Info a,bnilnil", "log Info nil answered with an error (404) 404", "log Info sent [] nil", "log Info later", "stopped t.lua"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(dir.join("data/t.json")).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn revlc_v2_env_json_sync_paths_and_torrents() {
    let dir = folder("revlc-v2");
    let lib_dir = dir.join("media");
    std::fs::create_dir_all(&lib_dir).unwrap();
    let sample_file = lib_dir.join("clip.mp4");
    std::fs::write(&sample_file, b"demo").unwrap();
    std::fs::create_dir_all(lib_dir.join("Sub.mp4")).unwrap();

    let host = Arc::new(Recorder::default());
    *host.data.lock().unwrap() = Some(dir.join("data"));
    *host.torrents.lock().unwrap() = Some(Arc::new(TorrentManager::new(dir.join("torrents"))));
    host.history.lock().unwrap().push(HistoryEntry {
        uri: "https://example.org/a.mp4".into(),
        title: "Alpha".into(),
        position: 42.5,
        length: 120.0,
        updated: 1000,
        finished: false,
    });
    host.playlists.lock().unwrap().push(PlaylistEntry {
        id: "pl-1".into(),
        name: "Favorites".into(),
        updated: 1000,
        items: vec![PlaylistItem { uri: "https://example.org/a.mp4".into(), title: "Alpha".into() }],
    });

    let lua_src = format!(
        r#"
        function descriptor() return {{ title = "V2 Test" }} end
        function activate()
          assert(revlc.version == 3, "expected version 3")
          assert(revlc.platform == "macos" or revlc.platform == "windows" or revlc.platform == "linux")
          assert(type(revlc.pid()) == "number" and revlc.pid() > 0)

          local enc, eerr = revlc.json_encode({{ hello = "world", nums = {{ 1, 2, 3 }}, flag = true }})
          assert(enc ~= nil and eerr == nil)
          local dec, derr = revlc.json_decode(enc)
          assert(derr == nil and dec.hello == "world" and dec.nums[2] == 2 and dec.flag == true)
          local bad_enc, bad_eerr = revlc.json_encode(function() end)
          assert(bad_enc == nil and bad_eerr ~= nil)
          local bad_dec, bad_derr = revlc.json_decode("{{broken")
          assert(bad_dec == nil and bad_derr ~= nil)

          local hist = revlc.history()
          assert(#hist == 1 and hist[1].uri == "https://example.org/a.mp4" and hist[1].position == 42.5)
          local merged_h, mh_err = revlc.merge_history({{
            {{ uri = "https://example.org/a.mp4", title = "Alpha", position = 90.0, length = 120.0, updated = 2000, finished = false }},
            {{ uri = "https://example.org/b.mp4", title = "Beta", position = 0, length = 60.0, updated = 2001, finished = true }},
          }})
          assert(mh_err == nil and merged_h == 2)
          assert(#revlc.history() == 2)

          local pls = revlc.playlists()
          assert(#pls == 1 and pls[1].name == "Favorites" and #pls[1].items == 1)
          local merged_p, mp_err = revlc.merge_playlists({{
            {{ id = "pl-1", name = "Favorites", updated = 2500, items = {{ {{ uri = "https://example.org/b.mp4", title = "Beta" }} }} }},
            {{ id = "pl-2", name = "Queue", updated = 2600, items = {{}} }},
          }})
          assert(mp_err == nil and merged_p == 2)
          assert(#revlc.playlists() == 2)

          local ok1, err1 = revlc.open_path({file_lit:?})
          assert(ok1 == true and err1 == nil)
          local ok2, err2 = revlc.open_path("/definitely/does/not/exist-revlc-test")
          assert(ok2 == nil and err2 ~= nil)

          local ok3, err3 = revlc.add_library_folder({dir_lit:?})
          assert(ok3 == true and err3 == nil)
          local ok4, err4 = revlc.add_library_folder({file_lit:?})
          assert(ok4 == nil and err4 ~= nil)

          revlc.list_dir({dir_lit:?}, function(all, why)
            assert(why == nil and #all == 2)
            assert(all[1].name == "clip.mp4" and all[1].size == 4 and all[1].modified > 0 and not all[1].is_dir)
            assert(all[2].name == "Sub.mp4" and all[2].is_dir)
            revlc.list_dir({{ path = {dir_lit:?}, extensions = {{ ".MP4" }} }}, function(files)
              assert(#files == 1 and files[1].path == {file_lit:?})
              revlc.list_dir("/definitely/does/not/exist-revlc-test", function(none, reason)
                assert(none == nil and reason ~= nil)
                vlc.msg.info("listed")
              end)
            end)
          end)

          -- Lazy torrent manager: list/get work without starting a session.
          assert(#revlc.torrent.list() == 0)
          assert(revlc.torrent.get(0) == nil)
          vlc.msg.info("v2-ok")
        end
        function deactivate() end
        "#,
        file_lit = sample_file.to_string_lossy(),
        dir_lit = lib_dir.to_string_lossy(),
    );

    let path = script(&dir, "v2.lua", &lua_src);
    let desc = describe(&path).unwrap();
    let ext = Extension::activate(&desc, host.clone()).unwrap();
    wait_for(|| host.calls().iter().any(|c| c == "log Info listed" || c.starts_with("log Warning")));
    ext.deactivate();

    let calls = host.calls();
    assert!(calls.iter().any(|c| c == "log Info v2-ok"), "calls: {calls:?}");
    assert!(calls.iter().any(|c| c == "log Info listed"), "calls: {calls:?}");
    assert!(calls.iter().any(|c| c.starts_with("open_path ")));
    assert!(calls.iter().any(|c| c.starts_with("add_library_folder ")));
    assert_eq!(host.history.lock().unwrap().len(), 2);
    assert_eq!(host.playlists.lock().unwrap().len(), 2);

    let _ = std::fs::remove_dir_all(dir);
}

#[cfg(unix)]
#[test]
fn revlc_ipc_connect_over_unix_socket() {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;

    let dir = folder("revlc-ipc");
    let sock_path = dir.join("test.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    let server = thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut buf = [0u8; 5];
            stream.read_exact(&mut buf).unwrap();
            assert_eq!(&buf, b"hello");
            stream.write_all(b"world!").unwrap();
            stream.flush().unwrap();
            // Hold open briefly so client timeout check sees timeout before close.
            thread::sleep(Duration::from_millis(250));
        }
    });

    let lua_src = format!(
        r#"
        function descriptor() return {{ title = "IPC Test" }} end
        function activate()
          local conn, err = revlc.ipc_connect({sock:?})
          assert(conn ~= nil and err == nil, tostring(err))
          local wok, werr = conn:write("hello")
          assert(wok == true and werr == nil, tostring(werr))
          local part, rerr = conn:read_exact(6, 1000)
          assert(part == "world!" and rerr == nil, tostring(rerr))
          local timed, terr = conn:read(8, 60)
          assert(timed == nil and terr == "timeout", "expected timeout, got " .. tostring(terr))
          conn:close()
          conn:close()
          local after, aerr = conn:write("x")
          assert(after == nil and aerr == "closed")
          vlc.msg.info("ipc-ok")
        end
        function deactivate() end
        "#,
        sock = sock_path.to_string_lossy(),
    );

    let host = Arc::new(Recorder::default());
    let path = script(&dir, "ipc.lua", &lua_src);
    let desc = describe(&path).unwrap();
    let ext = Extension::activate(&desc, host.clone()).unwrap();
    ext.deactivate();
    let _ = server.join();
    assert!(host.calls().iter().any(|c| c == "log Info ipc-ok"), "calls: {:?}", host.calls());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn manager_catalog_install_and_uninstall_lifecycle() {
    let dir = folder("catalog-lifecycle");
    let ext_dir = dir.join("extensions");
    let state_file = dir.join("extensions.json");
    let host = Arc::new(Recorder::default());
    let changes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let c = changes.clone();
    let manager = Manager::new(ext_dir.clone(), state_file, host, no_site(&dir), move || {
        c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });

    // Built-in catalog contains all 4 official add-ons.
    let catalog = manager.catalog();
    assert_eq!(catalog.len(), 4);
    for id in ["trakt-sync", "watch-party", "discord-rpc", "torrent-downloader"] {
        assert!(catalog.iter().any(|item| item.id == id), "missing {id}");
    }

    assert!(manager.install_bytes("../escape.lua", b"function descriptor() return { title = 'x' } end").is_err());

    // Install from local file.
    let src_file = dir.join("custom_addon.lua");
    let valid_lua = r#"
      function descriptor() return { title = "Custom Add-on", version = "1.2.0", author = "Tester" } end
      function activate() end
      function deactivate() end
    "#;
    std::fs::write(&src_file, valid_lua).unwrap();
    let info = manager.install_file(&src_file).unwrap();
    assert_eq!(info.name, "custom_addon.lua");
    assert_eq!(info.title, "Custom Add-on");
    assert!(!info.allowed);
    assert!(!info.active);
    assert!(ext_dir.join("custom_addon.lua").exists());

    // Install via URL bytes (deriving filename from URL path).
    let info_url = manager
        .install_url_bytes("https://example.org/addons/trakt-sync.lua?v=1", valid_lua.replace("Custom", "Another").as_bytes())
        .unwrap();
    assert_eq!(info_url.name, "trakt-sync.lua");
    let catalog_after = manager.catalog();
    let trakt = catalog_after.iter().find(|c| c.id == "trakt-sync").unwrap();
    assert!(trakt.installed);
    assert!(!trakt.allowed);
    // Another file under its name is told apart from the one that comes with ReVLC.
    assert!(trakt.built_in && Some(&trakt.offered_hash) != trakt.hash.as_ref());
    assert_eq!(info_url.official, None);
    assert!(catalog_after.iter().all(|c| !c.uses.is_empty()));

    // Allow, activate, then uninstall cleanly removes permissions and file.
    manager.allow("custom_addon.lua", true, Some(&info.hash)).unwrap();
    manager.set_active("custom_addon.lua", true).unwrap();
    assert!(manager.list().extensions.iter().any(|e| e.name == "custom_addon.lua" && e.active));

    manager.uninstall("custom_addon.lua", false).unwrap();
    assert!(!ext_dir.join("custom_addon.lua").exists());
    assert!(!manager.list().extensions.iter().any(|e| e.name == "custom_addon.lua"));
    assert!(changes.load(std::sync::atomic::Ordering::SeqCst) >= 4);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn what_cannot_be_installed_is_said_plainly_with_the_details_in_messages() {
    let (manager, _, dir, _) = manager("install-errors");
    let ok = "function descriptor() return { title = 'Finds' } end";
    let mut large = ok.as_bytes().to_vec();
    large.resize(MAX_INSTALL_BYTES + 1, b' ');
    let cases: [(&str, &[u8], &str, &str); 7] = [
        ("broken.lua", b"local x = 1\nfunction descriptor( end", "has a mistake in its code", "broken.lua:2:"),
        ("page.lua", b"\n<!DOCTYPE html><html>", "is a web page", "web page"),
        ("zip.lua", b"PK\x03\x04\0\0", "isn't a Lua file", "syntax error"),
        ("made.lua", b"\x1bLuaQ", "is compiled Lua", "compiled"),
        ("other.lua", b"return 1", "not an add-on for ReVLC", "descriptor() not found"),
        ("later.lua", b"function descriptor() return { title = 'L', revlc = 99 } end", "newer version of ReVLC", "revlc.version 99"),
        ("large.lua", &large, "larger than 2 MB", "bytes"),
    ];
    for (name, bytes, say, detail) in cases {
        let e = manager.install_url_bytes(&format!("https://example.org/{name}?key=secret"), bytes).unwrap_err();
        assert!(e.contains(say) && e.contains(name), "{name}: {e}");
        assert!(!["syntax error", ".tmp", "secret", ".lua:"].iter().any(|code| e.contains(code)), "{name}: {e}");
        let line = manager.log().pop().unwrap();
        assert!(line.extension == name && line.text.contains(detail) && !line.text.contains(".tmp"), "{line:?}");
    }
    assert!(manager.install_file(&dir.join("notes.txt")).unwrap_err().contains("“notes.txt” isn't a Lua file"));
    assert!(manager.install_file(&dir.join("gone.lua")).unwrap_err().contains("“gone.lua” couldn't be read"));
    assert!(manager.install_url_bytes("https://example.org/get?id=1", b"<html>").unwrap_err().contains("a web page on example.org"));
    let failed = |status, why: &str| manager.not_fetched("https://example.org/finds.lua?key=secret", &crate::web::Failure { why: why.into(), status });
    assert!(failed(Some(404), "answered with an error (404)").contains("“finds.lua” wasn't found on example.org"));
    assert!(failed(None, "couldn't be reached").contains("example.org couldn't be reached"));
    assert!(manager.log().iter().all(|l| !l.text.contains("secret")));

    // The same file twice, whatever it's called.
    manager.install_url_bytes("https://example.org/finds.lua", ok.as_bytes()).unwrap();
    assert!(manager.install_url_bytes("https://example.org/copy.lua", ok.as_bytes()).unwrap_err().contains("“Finds” is already installed"));

    // One that can't be read is listed the same way, and written down once.
    script(&dir.join("extensions"), "broken.lua", "function descriptor( end");
    let before = manager.log().len();
    manager.list();
    let failed = manager.list().failed;
    assert!(failed.len() == 1 && failed[0].error.contains("has a mistake in its code"), "{failed:?}");
    assert_eq!(manager.log().len(), before + 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn uninstalling_deletes_what_an_extension_saved_only_when_asked() {
    let (manager, host, dir, _) = manager("saved-data");
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    *host.data.lock().unwrap() = Some(data.clone());
    // Saves again as it's turned off.
    let source = |title: &str| format!("function descriptor() return {{ title = '{title}' }} end\nfunction activate() revlc.save({{ key = 1 }}) end\nfunction deactivate() revlc.save({{ key = 2 }}) end");
    let on = |name: &str| {
        manager.install_bytes(name, source(name).as_bytes()).unwrap();
        manager.allow(name, true, None).unwrap();
        manager.set_active(name, true).unwrap();
    };
    let has_data = |name: &str| manager.list().extensions.iter().find(|e| e.name == name).unwrap().has_data;
    manager.install_bytes("a.lua", source("a.lua").as_bytes()).unwrap();
    assert!(!has_data("a.lua"));
    on("a.lua");
    on("a-damaged-1.lua");
    for other in ["a-damaged-2.json", "a-b.json", "ab.json", "a.txt"] {
        std::fs::write(data.join(other), "{}").unwrap();
    }
    std::fs::write(dir.join("outside.json"), "{}").unwrap();
    assert!(has_data("a.lua"));

    manager.uninstall("a.lua", false).unwrap();
    assert!(data.join("a.json").exists());
    on("a.lua");
    assert!(manager.uninstall("../outside.lua", true).is_err());
    manager.uninstall("a.lua", true).unwrap();
    let mut left: Vec<String> = std::fs::read_dir(&data).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, ["a-b.json", "a-damaged-1.json", "a.txt", "ab.json"]);
    assert!(dir.join("outside.json").exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn bundled_addons_install_activate_open_page_and_deactivate_cleanly() {
    let dir = folder("bundled-addons-smoke");
    let ext_dir = dir.join("extensions");
    let state_file = dir.join("extensions.json");
    let host = Arc::new(Recorder::default());
    let manager = Manager::new(ext_dir.clone(), state_file, host.clone(), no_site(&dir), || {});

    let catalog = manager.catalog();
    assert_eq!(catalog.len(), 4);
    for item in &catalog {
        assert!(item.available, "bundled add-on {} should be embedded by build.rs", item.id);
    }

    for id in ["trakt-sync", "watch-party", "discord-rpc", "torrent-downloader"] {
        host.shown.lock().unwrap().clear();
        let info = manager.install_bundled(id).unwrap_or_else(|e| panic!("install_bundled({id}) failed: {e}"));
        manager.allow(&info.name, true, Some(&info.hash)).unwrap();
        manager.set_active(&info.name, true).unwrap_or_else(|e| panic!("activate({id}) failed: {e}"));

        // Find the page registered by this add-on and simulate opening it in the sidebar.
        let page_id = host
            .shown
            .lock()
            .unwrap()
            .iter()
            .find_map(|change| match change {
                Change::Page { page, .. } => Some(*page),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{id} did not register a sidebar page on activate()"));

        manager.used(&info.name, Event::Opened { page: page_id }).unwrap();
        // Give the extension thread a brief moment to push its initial view.
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut pushed = false;
        while std::time::Instant::now() < deadline {
            if host
                .shown
                .lock()
                .unwrap()
                .iter()
                .any(|c| matches!(c, Change::Push { page, .. } if *page == page_id))
            {
                pushed = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(pushed, "{id} did not push a view when its sidebar page opened");

        // Nothing is signed in or filled in yet, and each says so while it's on.
        let setup = || manager.list().extensions.into_iter().find(|e| e.name == info.name).unwrap().setup;
        assert!(setup().is_some(), "{id} doesn't say what's left to set up");
        manager.set_active(&info.name, false).unwrap();
        assert_eq!(setup(), None);

        let errors: Vec<_> = manager
            .log()
            .into_iter()
            .filter(|l| l.extension == info.name && l.level == Level::Error)
            .collect();
        assert!(errors.is_empty(), "{id} logged runtime errors: {errors:?}");
    }

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_extension_says_what_is_left_to_set_up_until_it_is_done() {
    let dir = folder("setup-step");
    let changes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let c = changes.clone();
    let manager = Manager::new(dir.join("extensions"), dir.join("extensions.json"), Arc::new(Recorder::default()), no_site(&dir), move || {
        c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
    let script = r#"
      function descriptor() return { title = "Needs a key", capabilities = { "menu" } } end
      function activate() revlc.setup("  add\n your key ") end
      function menu() return { "Done", "Long" } end
      function trigger_menu(id) if id == 1 then revlc.setup(nil) else revlc.setup(string.rep("x", 500)) end end
    "#;
    let info = manager.install_bytes("key.lua", script.as_bytes()).unwrap();
    manager.allow("key.lua", true, Some(&info.hash)).unwrap();
    manager.set_active("key.lua", true).unwrap();
    let setup = || manager.list().extensions[0].setup.clone();
    assert_eq!(setup().as_deref(), Some("add your key"));

    manager.trigger_menu("key.lua", 2).unwrap();
    wait_for(|| setup().is_some_and(|s| s.len() == 120));
    let before = changes.load(std::sync::atomic::Ordering::SeqCst);
    manager.trigger_menu("key.lua", 1).unwrap();
    wait_for(|| setup().is_none());
    wait_for(|| changes.load(std::sync::atomic::Ordering::SeqCst) > before);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn torrent_urls_bypass_webcache_and_kept_handles_unknown_urls() {
    let url = "http://127.0.0.1:45678/torrent/a1/0/1/Sample%20Movie.mkv";
    assert!(torrent::is_torrent_url(url));
    assert_eq!(crate::webcache::wrap(url), None);
    assert_eq!(crate::webcache::follow("http://127.0.0.1:45678/torrent/a1/0/2/Track.mp3"), None);
    assert_eq!(torrent::kept(url, 120_000), None);
    assert_eq!(torrent::kept("https://example.org/movie.mkv", 120_000), None);
}

#[test]
fn torrent_downloader_addon_activates_and_opens_page_cleanly() {
    let dir = folder("torrent-addon-smoke");
    let ext_dir = dir.join("extensions");
    let state_file = dir.join("extensions.json");
    let host = Arc::new(Recorder::default());
    *host.torrents.lock().unwrap() = Some(Arc::new(TorrentManager::new(dir.join("torrents"))));
    let manager = Manager::new(ext_dir, state_file, host.clone(), no_site(&dir), || {});

    let info = manager
        .install_bundled("torrent-downloader")
        .expect("torrent-downloader should install from bundle");
    manager.allow(&info.name, true, Some(&info.hash)).unwrap();
    manager.set_active(&info.name, true).unwrap();

    let page_id = host
        .shown
        .lock()
        .unwrap()
        .iter()
        .find_map(|c| match c {
            Change::Page { page, .. } => Some(*page),
            _ => None,
        })
        .expect("torrent-downloader should register a sidebar page");

    manager.used(&info.name, Event::Opened { page: page_id }).unwrap();
    wait_for(|| {
        host.shown
            .lock()
            .unwrap()
            .iter()
            .any(|c| matches!(c, Change::Push { page, .. } if *page == page_id))
    });

    manager.set_active(&info.name, false).unwrap();
    let errors: Vec<_> = manager
        .log()
        .into_iter()
        .filter(|l| l.extension == info.name && l.level == Level::Error)
        .collect();
    assert!(errors.is_empty(), "torrent-downloader logged errors: {errors:?}");

    let _ = std::fs::remove_dir_all(dir);
}

/// A file the site was asked for, and the ETag sent along.
type Asked = (String, Option<String>);

/// A stand-in for the site: what it has by file name, and what it was asked.
#[derive(Clone, Default)]
struct Shelf {
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    asked: Arc<Mutex<Vec<Asked>>>,
}

impl Shelf {
    fn put(&self, file: &str, bytes: impl Into<Vec<u8>>) {
        self.files.lock().unwrap().insert(file.into(), bytes.into());
    }
    fn catalog(&self, entries: &[serde_json::Value]) {
        self.put("catalog.json", serde_json::to_vec(entries).unwrap());
    }
    fn asked(&self) -> Vec<Asked> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
    fn manager(&self, dir: &Path) -> Arc<Manager> {
        let shelf = self.clone();
        let site = Site::asking(dir.join("addons-catalog.json"), move |file, etag, limit| {
            shelf.asked.lock().unwrap().push((file.into(), etag.map(str::to_string)));
            let bytes = shelf.files.lock().unwrap().get(file).cloned().ok_or("answered with 404")?;
            assert!(bytes.len() <= limit);
            let now = catalog::sha256_hex(&bytes);
            Ok(if etag == Some(now.as_str()) { site::Answer::Same } else { site::Answer::Body { bytes, etag: Some(now) } })
        });
        Manager::new(dir.join("extensions"), dir.join("extensions.json"), Arc::new(Recorder::default()), site, || {})
    }
}

fn addon(title: &str, version: &str) -> String {
    format!("function descriptor() return {{ title = '{title}', version = '{version}' }} end\nfunction activate() end\nfunction deactivate() end")
}

fn entry(id: &str, version: &str, source: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id, "file": format!("{id}.lua"), "title": id, "version": version, "author": "ReVLC", "category": "Test", "icon": "tv",
        "description": "From the site.", "uses": [{ "icon": "globe", "text": "Does as the site says" }], "sha256": catalog::sha256_hex(source.as_bytes()), "revlc": 3,
    })
}

fn item(manager: &Manager, id: &str) -> CatalogItem {
    manager.catalog().into_iter().find(|i| i.id == id).unwrap()
}

#[test]
fn the_newer_of_the_built_in_and_the_sites_add_on_is_offered_and_installed() {
    let dir = folder("site-newer");
    let shelf = Shelf::default();
    let (trakt, extra) = (addon("Trakt Sync", "9.0.0"), addon("Extra", "1.0"));
    let mut later = entry("later", "1.0", &extra);
    later["revlc"] = 99.into();
    let mut too_new = entry("discord-rpc", "9.0.0", &extra);
    too_new["revlc"] = 99.into();
    shelf.catalog(&[entry("trakt-sync", "9.0.0", &trakt), entry("watch-party", "0.1", &extra), entry("extra", "1.0", &extra), later, too_new]);
    shelf.put("trakt-sync.lua", trakt.as_str());
    shelf.put("extra.lua", extra.as_str());
    let manager = shelf.manager(&dir);

    // The page isn't held up: first what's built in.
    let first = manager.catalog();
    assert!(first.len() == 4 && first.iter().all(|i| i.available && i.built_in && !i.uses.is_empty()));
    wait_for(|| manager.catalog().len() == 6);
    let trakt_item = item(&manager, "trakt-sync");
    assert!(!trakt_item.built_in && trakt_item.version == "9.0.0" && trakt_item.uses[0].text == "Does as the site says");
    // Older there, or not for this ReVLC: the built-in one stays.
    assert!(item(&manager, "watch-party").built_in && item(&manager, "discord-rpc").built_in);
    assert!(!item(&manager, "later").available);
    assert!(manager.install_bundled("later").unwrap_err().contains("Update ReVLC to get it"));

    // The one built in, then its update, as after an update on the site.
    let own = catalog::built_in().iter().find(|s| s.id == "trakt-sync").unwrap();
    let old = manager.install_bytes("trakt-sync.lua", catalog::bundled_source("trakt-sync.lua").unwrap().as_bytes()).unwrap();
    assert_eq!(old.official, Some(own.about()));
    manager.allow("trakt-sync.lua", true, Some(&old.hash)).unwrap();
    assert!(item(&manager, "trakt-sync").update_available);
    let new = manager.install_bundled("trakt-sync").unwrap();
    assert_eq!(new.hash, trakt_item.offered_hash);
    assert!(new.changed && !new.allowed, "a new file is asked about again");
    let said = new.official.unwrap();
    assert!(!said.built_in && said.description == "From the site.");
    assert!(!item(&manager, "trakt-sync").update_available);
    manager.install_bundled("extra").unwrap();

    // Asked for once in all this, and not again at the next launch.
    assert_eq!(shelf.asked().iter().filter(|(file, _)| file == "catalog.json").count(), 1);
    let again = shelf.manager(&dir);
    assert_eq!(again.catalog().len(), 6);
    assert_eq!(shelf.asked(), []);

    // What was said of the installed file holds, though the site moved on or is gone.
    std::fs::remove_file(dir.join("addons-catalog.json")).unwrap();
    let offline = shelf.manager(&dir);
    let installed = offline.list().extensions;
    assert!(installed.iter().all(|e| e.official.as_ref().is_some_and(|o| o.description == "From the site.")) && installed.len() == 2);
    // Not of another file by its name.
    offline.install_bytes("extra.lua", addon("Extra", "2.0").as_bytes()).unwrap();
    assert_eq!(offline.list().extensions.iter().find(|e| e.name == "extra.lua").unwrap().official, None);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_file_that_is_not_the_one_the_site_lists_is_never_installed() {
    let dir = folder("site-hash");
    let shelf = Shelf::default();
    let (listed, sent) = (addon("Extra", "1.0"), addon("Extra", "1.1"));
    shelf.catalog(&[entry("extra", "1.0", &listed), entry("gone", "1.0", &listed), entry("trakt-sync", "9.0.0", &listed)]);
    shelf.put("extra.lua", sent.as_str());
    shelf.put("trakt-sync.lua", sent.as_str());
    let manager = shelf.manager(&dir);
    manager.catalog();
    wait_for(|| manager.catalog().len() == 6);

    assert!(manager.install_bundled("extra").unwrap_err().contains("didn't arrive as it should"));
    assert!(manager.install_bundled("gone").unwrap_err().contains("couldn't be downloaded"));
    assert!(manager.log().iter().any(|l| l.extension == "gone.lua" && l.text == "the site answered with 404"));
    assert!(manager.list().extensions.is_empty() && !dir.join("extensions/extra.lua").exists());
    // The one that comes with the app does instead, and says so.
    let own = manager.install_bundled("trakt-sync").unwrap();
    assert!(own.official.unwrap().built_in && own.hash != item(&manager, "trakt-sync").offered_hash);
    // But not in place of an installed one.
    assert!(manager.install_bundled("trakt-sync").is_err());

    // The site has a newer one than the list from a while ago says.
    shelf.asked();
    shelf.catalog(&[entry("extra", "1.1", &sent)]);
    assert!(manager.install_bundled("extra").unwrap_err().contains("newer version of extra by now"));
    let asked = shelf.asked();
    assert!(asked.len() == 2 && asked[1].1.is_some(), "with the ETag: {asked:?}");
    manager.install_bundled("extra").unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_bad_entry_in_the_sites_catalogue_is_left_out_and_the_others_stay() {
    let ok = addon("X", "1.0");
    let changed = |field: &str, value: serde_json::Value| {
        let mut e = entry("bad", "1.0", &ok);
        e[field] = value;
        e
    };
    let use_of = |text: &str| serde_json::json!({ "icon": "tv", "text": text });
    let mut bad = vec![
        serde_json::json!(null),
        serde_json::json!([[[]]]),
        serde_json::json!({ "id": "bad" }),
        changed("file", "../bad.lua".into()),
        changed("file", "other.lua".into()),
        changed("title", 5.into()),
        changed("title", "x".repeat(10_000).into()),
        changed("title", "a\nb".into()),
        changed("description", "abc\u{202e}def".into()),
        changed("version", "1.0-beta".into()),
        changed("version", "99999999999999999999".into()),
        changed("sha256", "abc".into()),
        changed("sha256", serde_json::json!(null)),
        changed("revlc", "3".into()),
        changed("revlc", (-1).into()),
        changed("revlc", 0.into()),
        changed("uses", serde_json::json!([])),
        changed("uses", serde_json::json!([use_of("same"), use_of("same")])),
        changed("uses", vec![use_of("x"); 1000].into()),
        entry("good", "9.0", &addon("Another", "9.0")),
    ];
    for id in ["", "..", "../up", "a/b", "a\\b", "Upper", "con", "com1", "-a", "a.b", "é", "c:a"] {
        bad.push(entry(id, "1.0", &ok));
    }
    let mut odd = entry("odd-icons", "1.0", &ok);
    odd["icon"] = "../../x".into();
    let mut all = vec![entry("good", "1.0", &ok), odd];
    let count = bad.len();
    all.extend(bad);
    let (specs, wrong) = catalog::parse(&serde_json::to_vec(&all).unwrap()).unwrap();
    assert_eq!(wrong.len(), count, "{wrong:#?}");
    assert!(wrong.iter().all(|w| w.len() < 100), "{wrong:#?}");
    assert_eq!(specs.iter().map(|s| (s.id.as_str(), s.version.as_str(), s.icon.as_str())).collect::<Vec<_>>(), [("good", "1.0", "tv"), ("odd-icons", "1.0", "puzzle")]);
    assert_eq!(catalog::parse(&serde_json::to_vec(&vec![1; 5000]).unwrap()).unwrap().1.len(), 101);

    // Not a list at all: what there was stays, and Messages says so.
    let dir = folder("site-bad");
    let shelf = Shelf::default();
    for page in ["<!DOCTYPE html>".to_string(), "{}".into(), format!("\"{}\"", "x".repeat(5000)), "[".repeat(5000)] {
        shelf.put("catalog.json", page);
        let manager = shelf.manager(&dir);
        assert_eq!(manager.catalog().len(), 4);
        wait_for(|| manager.log().iter().any(|l| l.extension == "Add-ons" && l.text.contains("isn't a list of add-ons") && l.text.len() < 200));
        assert_eq!(manager.catalog().len(), 4);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// The real add-on with downloads that are only noted (what's in a .torrent
/// file is its name) and a clock a hundred times as fast.
#[test]
fn torrent_downloader_downloads_each_new_file_in_its_watch_folder_once() {
    let dir = folder("torrent-watch");
    // One folder can be both.
    let inbox = dir.join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::create_dir_all(dir.join("data")).unwrap();
    std::fs::write(dir.join("data/t.json"), serde_json::json!({ "download_folder": inbox, "watch_folder": inbox }).to_string()).unwrap();
    let source = r#"
      if revlc then
        local later, live = revlc.later, {}
        revlc.later = function(seconds, done) later(seconds / 100, done) end
        revlc.torrent = {
          list = function() return live end,
          add = function(opts, done)
            later(0, function()
              local file = io and io.open(opts.source)
              local name = file and file:read("*a") or "bad"
              if file then file:close() end
              if name == "bad" then return done(nil, "bencode error") end
              for _, t in ipairs(live) do if t.name == name then return done(t) end end
              live[#live + 1] = { id = #live, name = name, info_hash = name, state = "paused", files = {} }
              done(live[#live])
            end)
          end,
        }
      end
    "#
    .to_string()
        + include_str!("../../../addons/torrent-downloader.lua");
    let descriptor = describe(&script(&dir, "t.lua", &source)).unwrap();
    let host = Arc::new(Recorder::default());
    *host.data.lock().unwrap() = Some(dir.join("data"));
    let put = |name: &str, what: &str| std::fs::write(inbox.join(name), what).unwrap();
    let said = || host.calls().into_iter().filter(|c| c.starts_with("notify")).collect::<Vec<_>>();
    let says = |what: &str| soon(what, || said().last().is_some_and(|c| c.contains(what)));

    put("old.torrent", "Old");
    let extension = Extension::activate(&descriptor, host.clone()).unwrap();
    soon("what was there is noted", || std::fs::read_to_string(dir.join("data/t.json")).unwrap().contains("old.torrent"));
    // A browser may make the file before it has what's in it.
    put("a.torrent", "");
    thread::sleep(Duration::from_millis(200));
    put("a.torrent", "One");
    says("Downloading 'One'.");
    put("a (1).torrent", "One");
    says("'One' is already in your downloads.");
    put("bad.torrent", "bad");
    says("'bad.torrent' couldn't be downloaded. It may be damaged.");

    // The folder goes away, and comes back with another file in it.
    std::fs::rename(&inbox, dir.join("away")).unwrap();
    soon("it's missed", || host.calls().iter().any(|c| c.contains("Can't open the watch folder")));
    std::fs::write(dir.join("away/b.torrent"), "Two").unwrap();
    std::fs::rename(dir.join("away"), &inbox).unwrap();
    says("Downloading 'Two'.");

    // One put there while ReVLC is closed is found; the rest isn't said again.
    extension.deactivate();
    put("c.torrent", "Three");
    let extension = Extension::activate(&descriptor, host.clone()).unwrap();
    says("Downloading 'Three'.");
    thread::sleep(Duration::from_millis(300));
    extension.deactivate();
    assert_eq!(said().len(), 5, "{:?}", said());
    let _ = std::fs::remove_dir_all(dir);
}

/// What an add-on tells a server as it's turned off, or as ReVLC quits,
/// arrives, though a server that never answers holds up neither.
#[test]
fn what_an_add_on_sends_as_it_ends_goes_out() {
    use std::io::Read;
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    let (told, came) = std::sync::mpsc::channel();
    // It reads what it's asked, and never answers.
    thread::spawn(move || {
        for mut socket in server.incoming().flatten() {
            let told = told.clone();
            thread::spawn(move || {
                let mut asked = [0u8; 1024];
                let n = socket.read(&mut asked).unwrap_or(0);
                let _ = told.send(String::from_utf8_lossy(&asked[..n]).split(' ').nth(1).unwrap_or_default().to_string());
                thread::sleep(Duration::from_secs(20));
            });
        }
    });
    let (manager, _, dir, _) = manager("last-words");
    let source = format!(
        "function descriptor() return {{ title = 'T' }} end
        local function ask(path) revlc.fetch({{ url = 'http://127.0.0.1:{port}/' .. path, method = 'POST', body = 'x' }}, function() end) end
        function activate() for i = 1, 40 do ask('wait') end end
        function deactivate() for i = 1, 10 do ask('bye') end end"
    );
    let info = manager.install_bytes("t.lua", source.as_bytes()).unwrap();
    manager.allow("t.lua", true, Some(&info.hash)).unwrap();
    let byes = || std::iter::from_fn(|| came.recv_timeout(Duration::from_secs(4)).ok()).filter(|path| path == "/bye").take(10).count();
    for quit in [false, true] {
        manager.set_active("t.lua", true).unwrap();
        let started = std::time::Instant::now();
        if quit { manager.shutdown() } else { manager.set_active("t.lua", false).unwrap() }
        assert!(started.elapsed() < Duration::from_millis(if quit { 1800 } else { 700 }), "{:?}", started.elapsed());
        assert_eq!(byes(), 10);
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A script that waits for something as it's turned off goes on for a moment
/// once that comes, and what it does then no longer counts.
#[test]
fn nothing_an_add_on_does_counts_once_its_off() {
    let dir = folder("off");
    let kept = dir.join("kept.txt");
    std::fs::write(&kept, "mine").unwrap();
    let acts = [
        "vlc.playlist.clear()".to_string(),
        "revlc.notify('hello')".into(),
        "revlc.save({ 1 })".into(),
        "vlc.dialog('d'):show()".into(),
        format!("os.remove({kept:?})"),
        "file:write('more') file:flush()".into(),
    ];
    let ended: Vec<_> = acts
        .iter()
        .enumerate()
        .map(|(i, act)| {
            let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let written = dir.join(format!("{i}.txt"));
            let address = server.local_addr().unwrap();
            let code = format!(
                "local file = io and io.open({written:?}, 'w')
                function descriptor() return {{ capabilities = {{ 'menu' }} }} end
                function activate() end
                function trigger_menu() vlc.stream('http://{address}/a') {act} end"
            );
            let d = describe(&script(&dir, &format!("{i}.lua"), &code)).unwrap();
            let host = Arc::new(Recorder::default());
            *host.data.lock().unwrap() = Some(dir.join("data"));
            let extension = Extension::activate(&d, host.clone()).unwrap();
            extension.trigger_menu(1);
            let mut asked = server.accept().unwrap().0;
            assert!(!extension.deactivate_within(Duration::from_millis(20)));
            let _ = std::io::Read::read(&mut asked, &mut [0; 1024]);
            std::io::Write::write_all(&mut asked, b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\na").unwrap();
            assert!(extension.ended.wait(Duration::from_secs(10)));
            (act, host.calls(), std::fs::read(written).unwrap())
        })
        .collect();
    for (i, (act, calls, written)) in ended.into_iter().enumerate() {
        assert_eq!(calls, [format!("stopped {i}.lua")], "{act}");
        assert!(written.is_empty(), "{act}");
    }
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "mine");
    assert!(!dir.join("data").exists());
    let _ = std::fs::remove_dir_all(dir);
}
