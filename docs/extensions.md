# Extensions

ReVLC runs VLC's Lua extensions: `.lua` scripts written for VLC 3's
extension API (`descriptor()`, `activate()`, `vlc.dialog` and so on). Most
extensions that only need the player, dialogs, files and web requests run
unchanged. The design and the reasons behind it are in
[plans/extensions-design.md](../plans/extensions-design.md).

## Using an extension

1. Open **Settings → Extensions** and click **Open extensions folder**.
2. Put the extension's `.lua` file in that folder, then click **Reload**.
   Compiled `.luac` files can't be used: ask the author for the source.
3. Turn on **Allow** next to it and confirm. ReVLC never runs an extension
   you haven't allowed, and if its file changes afterwards it asks again.
4. Open **Extensions…** (in the player's ⚙ menu, Window → Extensions… on
   macOS, Tools → Extensions… on Windows). Turn the extension on, then pick
   its entries there. Extensions marked "runs each time you choose it" have
   a **Run** button instead.

Extensions that are on stay on the next time ReVLC starts. An extension
acts on the player window that last had the focus, and its dialogs open in
that window.

Messages extensions write with `vlc.msg` are listed under **Messages** in
Settings → Extensions, which is the place to look when one misbehaves.

The folder is `extensions` in ReVLC's data folder:
`~/Library/Application Support/app.revlc/extensions` on macOS,
`%APPDATA%\app.revlc\extensions` on Windows and
`~/.local/share/app.revlc/extensions` on Linux. Extensions keep their
own files in its `data` subfolder (`vlc.config.userdatadir()`).

## What an extension can do

An extension you allow runs with your permissions, as in VLC: it can read
and change your files, start programs and use the network. Only allow
extensions from people you trust.

ReVLC adds a few limits VLC doesn't have:

- Nothing runs until you allow it, and a changed file has to be allowed
  again. Allowing it allows the version listed: if the file changed in the
  meantime, ReVLC says so and lists it again. What runs is the file as it
  was read and checked, never read again afterwards. (Listing the folder
  runs each script's `descriptor()` with no libraries, as VLC does, to
  show its title.)
- Each hook has 10 seconds, extended by `vlc.keep_alive()` and by waiting
  on the network. A script that runs past that is stopped and turned off;
  `pcall` and coroutines can't catch that. A single long call into C (a
  program started with `os.execute`, say) can't be interrupted: an
  extension turned off during one ends when the call returns, and can't be
  turned on again until then.
- Each extension has 64 MB of Lua memory.
- Compiled Lua (bytecode) is refused everywhere, since Lua 5.1 doesn't
  check it. `os.exit`, `string.dump`, `debug`, `package` and `require` are
  not available.

Every extension runs on its own thread, so a slow one can't stall playback
or the window.

## Example extensions

[examples/extensions](../examples/extensions) has six, each written only
against VLC 3's API (so they run in VLC too) and each tested in
`src-tauri/src/extensions/tests.rs`:

| Extension | Shows how to | Kind |
|---|---|---|
| [Now Playing](../examples/extensions/now_playing.lua) | Follow what's playing (`input-listener`, `meta-listener`), show a message over the video, an HTML dialog with tags | Menu |
| [Skip Intro](../examples/extensions/skip_intro.lua) | Seek with `vlc.var`, react to playback (`playing-listener`), a settings dialog with fields and a check box, save settings in `userdatadir()` | Menu |
| [Speed Presets](../examples/extensions/speed_presets.lua) | A menu built afresh each time, set the speed | Menu |
| [Queue Tools](../examples/extensions/queue_tools.lua) | Read and play the queue (`vlc.playlist`), add a URL or file, shuffle and repeat, a list widget | Menu |
| [Note Timestamp](../examples/extensions/note_timestamp.lua) | Run once when chosen (`trigger`), append to a file | Run once |
| [Wikipedia Lookup](../examples/extensions/wikipedia_lookup.lua) | Fetch from the web (`vlc.stream`), a drop-down, a spinner while waiting | Menu, uses the network |

To try them, copy the files into the extensions folder and follow the
steps above.

## Supported API

VLC 3's extension API, as far as ReVLC implements it. A function that
isn't listed doesn't exist in ReVLC: an extension calling it fails at that
call, reported under Messages.

| Part | Supported | Notes |
|---|---|---|
| Hooks | `descriptor`, `activate`, `deactivate`, `close`, `menu`, `trigger_menu`, `trigger`, `input_changed`, `playing_changed`, `meta_changed` | Capabilities `menu`, `trigger`, `input-listener`, `playing-listener`, `meta-listener` |
| `vlc.msg` | `dbg`, `info`, `warn`, `err` | |
| `vlc` | `deactivate`, `keep_alive` | |
| `vlc.input` | `is_playing`, `item`, `add_subtitle` | `item()` has `uri`, `name`, `duration`, `metas`, `is_preparsed`; `info` and `stats` are empty, `set_meta` does nothing |
| `vlc.playlist` | `play`, `pause`, `stop`, `next`, `prev`, `status`, `add`, `enqueue`, `clear`, `current`, `goto`, `gotoitem`, `get`, `random`, `loop`, `repeat_` | Item ids are queue positions from 1. `get()` (or `get("root")`, id -1) is the root node, holding the queue as its "Playlist" node (`get("playlist")`, id 0) and an empty "Media Library" (`get("ml")`, id -2); a node's id also finds it. Items' `path` is a URL (`file://` for a local file) and their `duration` is -1 |
| `vlc.object` | `input`, `playlist`, `libvlc`, `vout`, `aout` | Stand-ins for `vlc.var` |
| `vlc.var` | `get`, `set`, `inherit` | Input: `time` and `length` (µs), `position`, `rate`, `state`. Playlist: `random`, `loop`, `repeat`. `volume`. Other variables read as nil |
| `vlc.volume` | `get`, `set`, `up`, `down` | 256 is 100% |
| `vlc.osd` | `message` | Channel, position and duration are ignored; `icon`, `slider`, `channel_register`, `channel_clear` do nothing |
| `vlc.dialog` | Label, button, HTML, text, password, check box, drop-down, list, spin icon; `show`, `hide`, `update`, `delete`, `set_title`, `del_widget` | HTML keeps formatting tags only (no links, images or styles). Image widgets show the file's name |
| `vlc.stream` | `read`, `readline`, `addfilter`; `vlc.memory_stream` | `http`, `https`, `file` and paths. Read whole: 20 s and 16 MB at most |
| `vlc.strings` | `decode_uri`, `encode_uri_component`, `make_uri`, `make_path`, `url_parse`, `resolve_xml_special_chars`, `convert_xml_special_chars`, `from_charset` | `from_charset` converts Latin-1 only |
| `vlc.net` | `url_parse` | |
| `vlc.config` | `userdatadir`, `datadir`, `configdir`, `cachedir`, `homedir`, `datadir_list`; `get` and `set` do nothing | All folders but `homedir` are the extensions' `data` folder |
| `vlc.misc` | `version`, `copyright`, `license`, `mdate`, `mwait`, `should_die`, `quit` | `version()` is `3.0.21 ReVLC`; `quit()` only logs a warning |
| Lua | Lua 5.1 with `string`, `table`, `math`, `io` and `os` | |

Not available: `vlc.httpd`, `vlc.vlm`, `vlc.sd`, `vlc.net` sockets,
`vlc.win`, `vlc.io` (VLC 4), `vlc.xml`, `require` and VLC's helper modules
(`common`, `simplexml`, `dkjson`).
