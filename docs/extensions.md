# Add-ons

Add-ons are Lua scripts that add things to ReVLC. They used to be called
extensions, as VLC calls its own, and the code and the names of folders
still do.

ReVLC runs VLC's Lua extensions: `.lua` scripts written for VLC 3's
extension API (`descriptor()`, `activate()`, `vlc.dialog` and so on). Most
that only need the player, dialogs, files and web requests run unchanged.

Add-ons written for ReVLC can do more: add pages to the sidebar and
buttons with a panel to the player, and play links they find. See
[ReVLC's own API](#revlcs-own-api). None is on until you turn it on, and
without one that adds them there are no such pages or buttons.

## Using add-ons

Everything is under **Add-ons** in the sidebar. (Settings → Add-ons leads
there too.)

- **Yours** shows every add-on you have, with a switch to turn it on or off
  (or a **Run** button). One that still needs something, such as signing
  in, says so under it. The **…** menu has its version and file, takes back
  its permission, and uninstalls it.
- **More add-ons** lists ReVLC's own (see [Where add-ons come
  from](#where-add-ons-come-from)). **Get** says what one does with your
  things first, then installs it and turns it on. **Update**, beside one you
  have, does the same with its newer version.
- **Install it…** installs any other `.lua` file, from a web address or from
  disk. Compiled `.luac` files can't be used: ask the author for the source.
  You can also put a file in the folder yourself (**Open add-ons folder**):
  it's listed when you come back to ReVLC.

The first time you turn one on, ReVLC asks whether you trust it: it never
runs an add-on you haven't allowed, and if its file changes afterwards it
asks again. Turning one off keeps your permission; **Remove permission** in
its **…** menu takes it back. Add-ons that are on stay on the next time
ReVLC starts.

Uninstalling deletes the add-on's file and forgets its permission. If it
saved anything, such as a sign-in or its settings, you can tick **Also
delete what it saved**; otherwise that stays, in case you install it again.
This covers what it kept with `revlc.save()`, not other files it wrote.

While something plays, open **Add-ons…** (in the player's ⚙ menu, Window →
Add-ons… on macOS, Tools → Add-ons… on Windows) to turn them on and off and
to pick their entries. Add-ons that run each time you choose them have a
**Run** button instead of a switch. An add-on acts on the player window in
front, and its dialogs open in that window. With two windows open and nothing
open in the one in front, add-ons act on the other one if something is open
there, until you use an add-on in the empty one. When add-ons move to another
window, Trakt Sync marks the first film as stopped where it was. Watch Party
stays with the window you joined the room in (`revlc.stay`).

When a file can't be used, the page says why in a sentence. The technical
reason is under **Messages** at the bottom of the page, with everything
add-ons write with `vlc.msg`: the place to look when one misbehaves.

The folder is `extensions` in ReVLC's data folder:
`~/Library/Application Support/app.revlc/extensions` on macOS,
`%APPDATA%\app.revlc\extensions` on Windows and
`~/.local/share/app.revlc/extensions` on Linux. Add-ons keep their
own files in its `data` subfolder (`vlc.config.userdatadir()`).

## Where add-ons come from

ReVLC's own add-ons come with the app, so they can be had offline. ReVLC's
website can have newer versions of them, and more add-ons, without a new
version of the app. Of each add-on, ReVLC offers whichever version is newer.

While the Add-ons page is open, ReVLC reads the website's list at most every
six hours, in the background, and remembers it. If that fails, it goes on
with what it has, and a line under **Messages** says why. The request says
which version of ReVLC asks, as the check for updates does, and nothing about
you or your add-ons. An add-on's file is downloaded only when you choose
**Get** or **Update**, and used only if it's exactly the file the list is
about (by its SHA-256).

What the page says an add-on does is what was said of the file you have. A
file from anywhere else is marked “Not from ReVLC”, even if it has the name of
one of ReVLC's. An add-on that needs a newer ReVLC says “Update ReVLC to get
it”.

## What an add-on can do

An add-on you allow runs with your permissions, as in VLC: it can read
and change your files, start programs and use the network. Only allow
add-ons from people you trust.

ReVLC adds a few limits VLC doesn't have:

- Nothing runs until you allow it, and a changed file has to be allowed
  again. Allowing it allows the version listed: if the file changed in the
  meantime, ReVLC says so and lists it again. What runs is the file as it
  was read and checked, never read again afterwards. (Listing the folder
  runs each script's top level and `descriptor()` to show its title, with
  Lua's string, table and maths functions but no files or programs.)
- Each hook has 10 seconds, extended by `vlc.keep_alive()` and by waiting
  on the network. Starting may take 30 seconds in all. A script that runs
  past that is stopped and turned off;
  `pcall` and coroutines can't catch that. A single long call into C (a
  program started with `os.execute`, say) can't be interrupted: an
  add-on turned off during one ends when the call returns, and can't be
  turned on again until then.
- Each add-on has 64 MB of Lua memory.
- Compiled Lua (bytecode) is refused everywhere, since Lua 5.1 doesn't
  check it. `os.exit`, `string.dump`, `debug`, `package` and `require` are
  not available.

Every add-on runs on its own thread, so a slow one can't stall playback
or the window.

## ReVLC's own API

The global table `revlc` has what VLC's API doesn't. VLC has no such table,
so a script for both asks `if revlc then`. `revlc.version` is 3. This part is
**experimental**: it may change between releases. An add-on that needs a
version says so in its descriptor, `revlc = 3`: an older ReVLC then asks the
user to update instead of failing.

A script describes what it shows as tables, and ReVLC draws it. Text is
always shown as text, never as HTML. A field that doesn't exist is an error,
which names it. Anything can be left out.

```lua
function descriptor() return { title = "Finds" } end

function activate()
  local page
  page = revlc.page{ title = "Finds", icon = "compass", opened = function()
    local view = page:reset{ blocks = { { id = "list", kind = "note", text = "Loading…", busy = true } } }
    revlc.fetch({ url = "https://example.org/finds.json", json = true }, function(finds, why)
      if not finds then return view:set("list", { kind = "note", text = why, error = true }) end
      local tiles = {}
      for i, f in ipairs(finds) do tiles[i] = { title = f.name, picture = f.poster } end
      view:set("list", { kind = "grid", items = tiles, open = function(i)
        revlc.play{ url = finds[i].url, title = finds[i].name, id = finds[i].id }
      end })
    end)
  end }
end

function deactivate() end
```

### Pages and panels

| Call | What it does |
|---|---|
| `revlc.page{ title, icon, opened }` | Adds a page to the sidebar. `opened()` is called whenever it comes on show |
| `page:push(view)`, `page:reset(view)` | Shows a view over what the page shows, or in place of it all; gives the view |
| `page:back()`, `page:home()`, `page:remove()` | Leaves the last view, all but the first, or takes the page away |
| `view:show(view)`, `view:set(id, block)` | Replaces all of a view, or one block (`nil` removes it). True if the view is still there |
| `view:is_open()` | Whether the page still has it |
| `revlc.panel{ title, icon, tip, opened }` | A panel beside the video, in the window the extension acts on. Its button is in the player while it shows something |
| `panel:show(view)`, `panel:hide()` | Gives it something to show, or takes it and its button away |
| `panel:open()`, `panel:close()` | As its button does |

A view has `back` (what its back button says), `subtitle` (panels),
`backdrop` (a picture's address), `search = { placeholder, text, submit }`,
`buttons` and `blocks`. A button has `title`, `icon`, `tip`, `disabled`,
`pressed`, `copy` (copies this instead) and, in a list, `confirm` (asks this
first). In a list, one with an `icon` shows only that, with its `tip` or
`title` as a tooltip; leave the icon out to show the words.

Each block has a `kind`, and an `id` to change it by:

| Kind | Fields |
|---|---|
| `hero` | Titles that take turns: `items` (`title`, `logo`, `picture`, `rating`, `facts`, `text`, `button`, `icon`), `open(i)`, `busy` |
| `row`, `grid` | Tiles: `title`, `items` (`title`, `sub`, `rating`, `picture`, `progress` up to 1), `open(i)`, `near()` (called when it, or a grid's end, is nearly in view), `more()` (a row's title), `busy`, `error`, `retry()` |
| `about` | `title`, `logo`, `picture`, `wide`, `rating`, `facts`, `tags`, `text`, `lines` (`label`, `text`) |
| `heading` | `text`, `small`, `button`, `choice` |
| `choice` | `label`, `options`, `picked` (from 1), `pick(i)` |
| `list` | `label`, `look` (`cards`, `rows` or none), `open(i)`, `items` (`picture`, `icon`, `label`, `title`, `sub`, `text`, `small`, `end`, `status`, `bad`, `busy`, `current`, `dim`, `buttons`, `switch = { on, tip, changed(on) }`). `cards` are for a few big choices: a title with a line under it, or a `text`. `rows` are for settings, people and messages. `busy` shows that something is being done |
| `note` | `text`, `busy`, `error`, `button` |
| `form` | `label`, `placeholder`, `button`, `secret`, `busy`, `error`, `submit(text)`. The label is above the field, except in an `empty`, whose text says what it's for |
| `empty` | `icon`, `title`, `text`, `form`, `button` |

Icons: `activity`, `check`, `cloud`, `compass`, `down`, `download`, `external`,
`film`, `folder`, `globe`, `history`, `info`, `layers`, `link`, `movie`, `music`, `pause`,
`play`, `plus`, `puzzle`, `queue`, `radio`, `refresh`, `search`, `server`,
`settings`, `shield`, `star`, `sync`, `trash`, `tv`, `up`, `users`, `warning`. Pictures
are web addresses; ReVLC fetches and keeps small copies of them.

### Links

A link is `{ url, title, art, id, group, headers, data }`. `title` and `art` (a
picture's address) are what it goes by in the player and the history. `id`
says what it's a link to: two links with one `id` are the same film, say, so
they share a place in the history. `group` says
what it's one of, such as a series: Home shows only the one played last, and
others left part-way keep their place. `data` is a table of the extension's own.
Only web and stream addresses play.

| Call | What it does |
|---|---|
| `revlc.play(link)`, `revlc.queue(link)` | Plays it, or adds it to the queue. True, or nil and why not |
| `revlc.line_up(url, link)` | Has `link` follow the link `url`, if that's what plays and the queue ends with it |
| `revlc.places{ { id, time, length, at } }` | Where links were left on other devices: `time` and `length` in seconds, `at` as `os.time()` gives it. Links with that `id` go on from there, unless they were played here since. Replaces what was said before |
| `revlc.link()` | The open link, if it's one of this extension's: `url`, `title`, `id`, `data`, `failed` |
| `revlc.switch(link, done)` | Changes the open link for another to the same thing. What plays goes on until the other answers, which then starts from the same place. `done(true)`, `done(false)` if another was picked meanwhile, or `done(nil, why)` |

With the capability `link-listener`, `link_failed()` is called when one of
the extension's links doesn't play, and `link_failed(why)` once the reason is
known. The player stays open and says so meanwhile.

### The rest

| Call | What it does |
|---|---|
| `revlc.fetch(url, done)`, `revlc.fetch({ url, json = true }, done)` | Gets something from the web while the script goes on: `done(answer)` or `done(nil, why)`. A server's error also gives its status: `done(nil, why, 404)`. `headers` and `body` are sent along, a table as JSON; `method` is then `POST` unless it says otherwise. 16 at once and 32 MB each at most |
| `revlc.later(seconds, done)` | Calls `done()` then |
| `revlc.save(table)`, `revlc.load()` | One table kept for the add-on, in a file only you can read. Uninstalling can delete it |
| `revlc.notify(text)`, `revlc.notify(text, "error")` | A short message in the window |
| `revlc.stay(true)`, `revlc.stay(false)` | Stays with the window the add-on acts on now: everything it reads, does, shows and is told is about that one, whichever window is in front and whatever is opened there. When that window closes, it goes to the one in front and stays there; `input_changed()` and `playing_changed()` say so. `revlc.stay(false)` goes with the window in front again, which can have something else open: look at once. Turning the add-on off ends it as well. It gives nothing more than an add-on can do anyway, one window at a time. Added in version 3: `if revlc.stay then` |
| `revlc.setup(text)` | What the user still has to do before the extension works, shown under it on the Add-ons page with a button that opens its page: `"sign in to Trakt to start syncing"` shows as “One more step: sign in to Trakt to start syncing.” 120 characters at most. `revlc.setup(nil)` once it's done. Added in version 3 |
| `revlc.browse(url)` | Opens a web page in the browser |
| `revlc.platform` | Operating system string: `"macos"`, `"windows"`, or `"linux"` |
| `revlc.pid()` | Current ReVLC process ID |
| `revlc.json_encode(value)`, `revlc.json_decode(text)` | Encodes a Lua value to JSON or decodes JSON to Lua; returns `(result, nil)` or `(nil, err)` |
| `revlc.ipc_connect(path)` | Connects to a Unix domain socket (Unix) or named pipe (Windows). Returns `(conn, nil)` or `(nil, err)` with `conn:write(bytes)`, `conn:read(max_bytes, timeout_ms?)`, `conn:read_exact(n, timeout_ms?)`, and `conn:close()` |
| `revlc.history()`, `revlc.merge_history(entries)` | Reads live playback history (`{ uri, title, position, length, updated, finished }`, times in seconds) and merges remote entries (last-write-wins by `updated`, local files from another computer are matched by a name and `length` that only one file here has) |
| `revlc.playlists()`, `revlc.merge_playlists(lists)` | Reads saved playlists (`{ id, name, updated, items = { { uri, title }, ... } }`) and merges remote playlists by `id` or case-insensitive `name` (last-write-wins by `updated`) |
| `revlc.pick_folder(title, done)`, `revlc.pick_file(opts, done)` | Opens a native folder or file picker asynchronously and calls `done(path_or_nil)`. `opts` may be a title string or `{ title, extensions = { "torrent" } }` |
| `revlc.list_dir(path, done)`, `revlc.list_dir({ path, extensions = { "torrent" } }, done)` | What's directly in a folder, by name, while the script goes on: `done(entries)` or `done(nil, why)`. Each has `name`, `path`, `is_dir`, `size` and `modified` (as `os.time()` gives it). With `extensions`, only files that end in one of them. 10,000 at most: more is an error. Added in version 3 |
| `revlc.open_path(path)` | Opens an existing local file or folder with the OS default handler |
| `revlc.add_library_folder(path)` | Adds an existing directory to ReVLC's media library |
| `revlc.torrent.add({ source, folder, sequential? }, done)` | Starts a BitTorrent download from a magnet URI, HTTP(S) `.torrent` URL, or local `.torrent` path into `folder`, calling `done(info, nil)` or `done(nil, err)`. `sequential` defaults to `true`, prioritizing media pieces in playback order (including container end metadata) so files can stream immediately |
| `revlc.torrent.list()`, `revlc.torrent.get(id)` | Returns current torrent snapshots (`{ id, info_hash, name, folder, state, finished, sequential, progress, downloaded, total, download_speed, upload_speed, peers, error, files }`). Each file entry includes `{ index, name, path, size, downloaded, finished, stream_url, ready_to_play }`: pass `stream_url` to `revlc.play()` to stream while downloading with live downloaded-range seek bar highlights and buffering indicator. What's played goes into the history as the file, not the stream. `path` is where the file is: characters that some systems don't allow in a name are replaced there, and names that differ only in capitals get a number |
| `revlc.torrent.pause(id, done)`, `revlc.torrent.resume(id, done)`, `revlc.torrent.remove(id, delete_files, done)` | Controls an active torrent asynchronously, calling `done(true, nil)` or `done(nil, err)` |
| `revlc.torrent.files(info_hash, folder)`, `revlc.torrent.delete_files(info_hash, folder, done)` | For a torrent that was downloaded before and isn't running now. `folder` is the torrent's own, as its snapshot gave it. The first gives the files that are still there (`name`, `path`, `size`), or nil if that's no longer the folder ReVLC made for it. The second deletes them and what's empty without them, calling `done(true, nil)` or `done(nil, err)`. Added in version 3 |

## Tests

`src-tauri/src/extensions/fixtures` holds six whole extensions, written only
against VLC 3's API, that `src-tauri/src/extensions/tests.rs` runs to test the
API end to end (following playback, seeking, menus, dialogs, saving files and
web requests). They are test files, not extensions for users.

## Supported API

VLC 3's extension API, as far as ReVLC implements it. A function that
isn't listed doesn't exist in ReVLC: an extension calling it fails at that
call, reported under Messages.

| Part | Supported | Notes |
|---|---|---|
| Hooks | `descriptor`, `activate`, `deactivate`, `close`, `menu`, `trigger_menu`, `trigger`, `input_changed`, `playing_changed`, `meta_changed` | Capabilities `menu`, `trigger`, `input-listener`, `playing-listener`, `meta-listener`. ReVLC also calls `playing_changed` with the same status when the speed changes |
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
