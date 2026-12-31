-- Runs the real add-ons against a pretend ReVLC: what they ask the web for
-- waits in `asked` and what they want later in `timers`, until a test answers.

local app, asked, timers, player

local function expect(ok, what)
  if not ok then error(what, 2) end
end

-- Starts the add-on in `file` afresh, with `saved` as what it kept.
local function start(file, saved, more)
  asked, timers = {}, {}
  player = { status = "stopped", time = 0, length = 6000, rate = 1, clock = 1000 }
  app = { saved = saved, said = {}, log = {}, views = {} }
  local function view(spec)
    local v = { spec = spec }
    function v:show(new) self.spec = new; return true end
    function v:is_open() return true end
    function v:set(id, block)
      for i, b in ipairs(self.spec.blocks) do
        if b.id == id then self.spec.blocks[i] = block end
      end
      return true
    end
    return v
  end
  local page = { back = function() end, remove = function() end }
  function page:reset(spec) app.main = view(spec); return app.main end
  function page:push(spec) app.pushed = view(spec); return app.pushed end
  local function log(text) app.log[#app.log + 1] = text end
  local env = setmetatable({}, { __index = _G })
  env.revlc = {
    version = 3,
    fetch = function(what, done) asked[#asked + 1] = { url = what.url, body = what.body, done = done } end,
    later = function(seconds, done) timers[#timers + 1] = { seconds = seconds, done = done } end,
    load = function() return app.saved end,
    save = function(t) app.saved = t; app.saves = (app.saves or 0) + 1; return true end,
    notify = function(text) app.said[#app.said + 1] = text end,
    page = function(about) app.open = about.opened; return page end,
    panel = function() return { show = function() end, hide = function() end } end,
  }
  for name, value in pairs(more or {}) do env.revlc[name] = value end
  env.vlc = {
    msg = { info = log, warn = log, dbg = log, err = log },
    misc = { mdate = function() return player.clock * 1000000 end },
    playlist = {
      status = function() return player.status end,
      play = function() player.status = "playing" end,
      pause = function() player.status = "paused" end,
    },
    input = { is_playing = function() return player.uri ~= nil end, item = function()
      return player.uri and player.status ~= "stopped" and { uri = function() return player.uri end, name = function() return "" end,
        duration = function() return player.length end, metas = function() return {} end }
    end },
    object = { input = function() return player.uri and {} end },
    var = {
      get = function(_, name)
        if name == "time" or name == "length" then return player[name] * 1000000 end
        return name == "rate" and player.rate or nil
      end,
      set = function(_, name, value) player[name] = name == "time" and value / 1000000 or value end,
    },
  }
  local run = assert(loadstring(sources[file], file))
  setfenv(run, env)
  run()
  env.activate()
  return env
end

-- Answers the oldest request whose address has `part` in it.
local function answer(part, data, status, why)
  for i, request in ipairs(asked) do
    if request.url:find(part, 1, true) then
      table.remove(asked, i)
      request.done(data, not data and (why or "no") or nil, status)
      return request
    end
  end
  error("nothing asked for " .. part, 2)
end

local function count(part)
  local n = 0
  for _, request in ipairs(asked) do
    if request.url:find(part, 1, true) then n = n + 1 end
  end
  return n
end

local function tick()
  local due = timers
  timers = {}
  for _, timer in ipairs(due) do timer.done() end
end

local function block(view, id)
  for _, b in ipairs(view.spec.blocks) do
    if b.id:sub(1, #id) == id then return b end
  end
  error("no " .. id, 2)
end

-- Trakt Sync --------------------------------------------------------------------

local function trakt(more)
  return start("trakt-sync.lua", {
    cfg = { client_id = "id", client_secret = "secret" },
    auth = { access_token = "old", refresh_token = "again", expires_at = os.time() + 9999, username = "me" },
  }, more)
end

local function plays(env, name)
  player.uri, player.status = "file:///Films/" .. name, "playing"
  env.input_changed()
end

-- Titles that aren't English, or are written a little differently.
for name, title in pairs({
  ["千と千尋の神隠し (2001).mkv"] = "千と千尋の神隠し",
  ["一.mkv"] = "一",
  ["ИРОНИЯ СУДЬБЫ (1976).mkv"] = "Ирония судьбы",
  ["À Bout de Souffle – (1960).mkv"] = "à bout de souffle",
  ["Ocean’s Eleven (2001).mkv"] = "Ocean's Eleven",
}) do
  plays(trakt(), name)
  local request = answer("/search/movie", { { movie = { title = "Something", ids = { trakt = 1 } } }, { movie = { title = title, ids = { trakt = 7 } } } })
  expect(not request.url:find("%E4%B8&", 1, true), "half a character was sent: " .. request.url)
  expect(answer("/scrobble/start", {}).body.movie.ids.trakt == 7, name .. " wasn't found")
end
plays(trakt(), "千と千尋の神隠し (2001).mkv")
answer("/search/movie", { { movie = { title = "Spirited Away", original_title = "千と千尋の神隠し", year = 2001, ids = { trakt = 7 } } } })
expect(count("/scrobble/start") == 1, "the original title wasn't looked at")

-- Offline past the end: one try, then another only after a pause.
local env = trakt()
plays(env, "Film (2001).mkv")
answer("/search/movie", { { movie = { title = "Film", ids = { trakt = 7 } } } })
answer("/scrobble/start", {})
player.time = 5000
tick()
answer("/scrobble/start")
answer("/scrobble/stop")
for _ = 1, 5 do tick() end
expect(#asked == 0, "it was tried again while playing")
player.status = "paused"
env.playing_changed(3)
player.status = "playing"
env.playing_changed(2)
tick()
expect(count("/scrobble/stop") == 1, "it wasn't tried again after a pause")

-- Another speed is nothing to tell Trakt, also once the film was marked.
env = trakt()
plays(env, "Film (2001).mkv")
answer("/search/movie", { { movie = { title = "Film", ids = { trakt = 7 } } } })
answer("/scrobble/start", {})
player.rate, player.time = 1.5, 1000
env.playing_changed(2)
expect(#asked == 0, "Trakt was told of another speed")
player.time = 5900
tick()
answer("/scrobble/start", {})
answer("/scrobble/stop", {})
player.rate = 2
env.playing_changed(2)
expect(#asked == 0, "it was started again after it was marked")

-- Signed out while new tokens are on their way.
trakt()
app.open()
app.saved.auth = nil
for _, button in ipairs(app.main.spec.buttons) do
  if button.title == "Sync now" then button.pressed() end
end
answer("/sync/playback", nil, 401)
block(app.main, "account").items[1].buttons[1].pressed()
answer("/oauth/token", { access_token = "new", refresh_token = "new", expires_in = 100 })
expect(app.saved.auth.access_token == "", "signing out was undone")

-- Where films were left couldn't be saved here.
trakt({
  history = function() return { { uri = "file:///Film%20(2001).mkv", title = "", position = 5, length = 6000, updated = 5 } } end,
  merge_history = function() return nil, "disk full" end,
})
app.open()
app.main.spec.buttons[1].pressed()
answer("/sync/history", {})
answer("/sync/playback", { { type = "movie", progress = 50, paused_at = "2026-01-01T00:00:00.000Z", movie = { title = "Film", year = 2001 } } })
expect(app.said[1]:find("couldn't be saved", 1, true) and not app.said[1]:find("disk full", 1, true), app.said[1])

-- Half a Client ID is told apart at once, and a wrong one from being offline.
start("trakt-sync.lua")
app.open()
block(app.main, "client_id").submit("abc")
expect(block(app.main, "client_id").error:find("64 letters and digits", 1, true), "half a Client ID was taken")
block(app.main, "client_id").submit(("a1"):rep(32))
block(app.main, "client_secret").submit(("b2"):rep(32))
for _, item in ipairs(block(app.main, "step_rows").items) do
  for _, button in ipairs(item.buttons) do
    if button.title == "Sign in" then button.pressed() end
  end
end
answer("/oauth/device/code", nil, 401)
expect(block(app.main, "auth_error").text:find("Trakt doesn't know that Client ID", 1, true), block(app.main, "auth_error").text)

-- Watch Party -------------------------------------------------------------------

local me, other

local function party()
  me, other = { clientId = "me", name = "Me" }, { clientId = "other", name = "Other" }
  local env = start("watch-party.lua", { server_url = "http://localhost:1", room = "room", client_id = "me", name = "Me" })
  app.open()
  player.uri, player.status, player.time = "file:///one.mkv", "playing", 100
  env.input_changed()
  block(app.main, "lobby_room_form").submit("room")
  answer("/join", { seq = 5, members = { me, other }, messages = { { seq = 5, clientId = "other", name = "Other", text = "before" } } })
  return env
end

local function chats(text)
  local list = block(app.main, "room_chat_list")
  for _, item in ipairs(list.items or {}) do
    if item.text == text then return true end
  end
  return false
end

-- The server was started again: its new room counts from the start.
party()
answer("/events", nil, 404)
tick()
answer("/join", { seq = 1, members = { me }, messages = {} })
answer("/events", { seq = 5, members = { me }, events = { { seq = 5, type = "chat", clientId = "other", name = "Other", text = "after" } } })
expect(chats("before") and chats("after"), "a message is missing after a restart")

-- Dropped by the server while away: joins again, and gets what was said.
party()
answer("/events", { seq = 6, members = { other }, events = {} })
tick()
expect(count("/events") == 0, "it went on as if it were in the room")
expect(answer("/join", { seq = 8, members = { other, me }, messages = { { seq = 7, clientId = "other", name = "Other", text = "missed" } } }).body.name == "Me", "it joined without a name")
expect(chats("missed"), "what was said meanwhile is missing")

-- The password was changed: it says so and stops trying.
party()
answer("/events", nil, 404)
tick()
timers = {}
answer("/join", nil, 401)
expect(#timers == 0 and #asked == 0, "it goes on trying")
expect(block(app.main, "room_conn_note").error, "it doesn't say why")

-- A server that wants a password, before joining: it can be typed right there.
start("watch-party.lua", { server_url = "", client_id = "me", name = "Me" })
app.open()
app.main.spec.blocks[1].form.submit("http://localhost:1")
answer("/health", nil, 401)
expect(block(app.main, "lobby_summary").items[1].status:find("below", 1, true), "it doesn't say where")
block(app.main, "lobby_password").submit("secret")
answer("/health", {})
expect(app.saved.token == "secret" and not pcall(block, app.main, "lobby_password"), "the password isn't taken there")

-- Another window comes to the front, just before it's told. Then a real jump.
env = party()
player.uri, player.time, player.clock = "file:///two.mkv", 4000, player.clock + 3
tick()
player.uri, player.time = "file:///one.mkv", 103
env.playing_changed(2)
player.uri, player.time, player.status = "file:///two.mkv", 4000, "paused"
env.playing_changed(3)
for _, request in ipairs(asked) do
  expect(not request.body or request.body.type == nil or request.body.type == "file", "the room was moved: " .. tostring(request.body and request.body.type))
end
env = party()
player.time, player.clock = 4000, player.clock + 3
tick()
expect(asked[2].body.type == "seek" and asked[2].body.time == 4000, "a real jump wasn't told")

-- The chat's field empties once a message is sent, which is never cut inside a character.
party()
block(app.main, "room_chat_form").submit(("日"):rep(600))
expect(block(app.main, "room_chat_form").busy, "the field isn't told that it's being sent")
table.remove(asked, 1) -- the one waiting for news
expect(answer("/event", { seq = 6 }).body.text == ("日"):rep(500), "the message was cut wrongly")
expect(not block(app.main, "room_chat_form").busy, "it stays busy")

-- In a room, with a film of `length` seconds just opened; the other one has
-- one of 6000 seconds open.
local function opens(length, seq, state)
  local env = start("watch-party.lua", { server_url = "http://localhost:1", room = "room", client_id = "me", name = "Me" }, { stay = function() end })
  app.open()
  block(app.main, "lobby_room_form").submit("room")
  me, other = { clientId = "me", name = "Me" }, { clientId = "other", name = "Other", file = "one.mkv", duration = 6000 }
  answer("/join", { seq = seq, state = state, serverTime = 1000, members = { me, other }, messages = {} })
  player.uri, player.status, player.length = "file:///mine.mkv", "playing", length
  env.input_changed()
  return env
end
local function sent(kind)
  for _, request in ipairs(asked) do
    if request.body and request.body.type == kind then return request.body end
  end
end
local there = { playing = true, time = 4000, rate = 1, updatedAt = 1000, updatedBy = "other" }

-- Another film than the room's is left where it is, and doesn't move the others.
env = opens(20, 5, there)
tick()
expect(player.time == 0, "the wrong film was moved to " .. player.time)
expect(block(app.main, "room_overview").items[2].status:find("Only films of about the same length", 1, true), "it doesn't say so")
player.status = "paused"
player.clock = player.clock + 3
env.playing_changed(3)
expect(not sent("pause"), "the wrong film paused the others")
-- That they're apart is only said once it lasts: the next film can do that too.
local function said_apart()
  for _, item in ipairs(block(app.main, "room_log_list").items) do
    if item.title:find("different films open", 1, true) then return true end
  end
end
tick()
expect(not said_apart(), "it's said at once that they're apart")
player.clock = player.clock + 6
tick()
expect(said_apart(), "it isn't said that they're apart")
-- The right one goes there, also where it's a little shorter, but never to its end.
opens(5990, 5, there)
tick()
expect(player.time == 4000, "it didn't catch up")
opens(5990, 5, { playing = false, time = 5989, rate = 1, updatedAt = 1000, updatedBy = "other" })
tick()
expect(player.time == 0, "it was moved to its end")

-- Nobody has moved the room: the first to open the film says where they are
-- once someone else has it, and where a film resumes isn't a jump.
opens(6000, 5)
answer("/event", { seq = 6 })
player.time, player.clock = 500, player.clock + 3
tick()
expect(not sent("seek") and not sent("sync"), "the second one moved the first")
local function news(events) answer("/events", { seq = 9, members = { me, other }, events = events }) end
opens(6000, 5)
player.time, player.clock = 500, player.clock + 3
tick()
news({ { seq = 6, type = "file", clientId = "me", file = "mine.mkv" }, { seq = 7, type = "file", clientId = "other", file = "again.mkv" } })
expect(sent("sync") and sent("sync").time == 500, "the first one didn't say where they are")

-- A jump right after someone else did something is told all the same.
env = opens(6000, 5, there)
tick()
news({ { seq = 6, type = "seek", clientId = "other", name = "Other", time = 100, playing = true, rate = 1, at = 1000 } })
expect(player.time == 100, "it didn't follow the other one")
player.time, player.clock = 403, player.clock + 0.3
env.playing_changed(2)
tick()
player.clock = player.clock + 2
player.time = 405
tick()
expect(sent("seek") and sent("seek").time == 405, "the jump was lost")

-- On to the next episode while the other one is still at this one: it starts
-- where it starts, and what's done in it is nobody else's, until they open it.
env = opens(6000, 5, there)
player.uri = "file:///one.mkv"
env.input_changed()
player.uri, player.time, player.length = "file:///two.mkv", 0, 6010
env.input_changed()
tick()
player.clock = player.clock + 3
tick()
expect(player.time == 0, "the next one starts at " .. player.time)
player.status = "paused"
env.playing_changed(3)
expect(not sent("pause"), "it paused the last one")
other.file = "two.mkv"
answer("/events", { seq = 9, members = { me, other }, events = {
  { seq = 7, type = "file", clientId = "me", file = "two.mkv" },
  { seq = 8, type = "file", clientId = "other", file = "two.mkv" },
} })
expect(sent("sync"), "they don't start it together")

-- Add-ons look at the player a little after it says something, so a film that
-- opens can be told of in any order. It never moves the others to its start or
-- to where it resumes, and goes to where they are.
local function comes(env, order)
  for what in order:gmatch("%S+") do
    if what == "stopped" then player.status = "stopped"
    elseif what == "starts" then player.status, player.time = "playing", 0
    elseif what == "resumes" then player.time = 500
    elseif what == "changed" then env.input_changed()
    elseif what == "looks" then tick()
    else env.playing_changed(tonumber(what)) end
  end
end
local missed = {}
for _, before in ipairs({ "nothing", "the same film", "one that failed", "the last episode" }) do
  for _, order in ipairs({
    "stopped changed starts 1 2 resumes", "starts changed 1 2 resumes", "starts 1 changed 2 resumes",
    "starts looks changed 1 2 resumes", "stopped 4 starts changed 1 2 resumes", "starts 4 changed 1 2 resumes",
  }) do
    env = opens(6000, 5, before ~= "the last episode" and there or { playing = true, time = 5900, rate = 1, updatedAt = 1000, updatedBy = "other" })
    player.status = "stopped"
    env.playing_changed(before == "one that failed" and 5 or 4)
    if before == "nothing" then
      env = start("watch-party.lua", { server_url = "http://localhost:1", room = "room", client_id = "me", name = "Me" }, { stay = function() end })
      app.open()
      block(app.main, "lobby_room_form").submit("room")
      answer("/join", { seq = 5, state = there, serverTime = 1000, members = { me, other }, messages = {} })
    elseif before ~= "one that failed" then
      player.status = "playing"
      env.input_changed()
      tick()
      player.clock, player.time = player.clock + 3, player.time + 3
      tick()
    end
    asked = {}
    -- The same film opened over itself, and looked at before anything is said
    -- of it, is the same as a jump to its start.
    if before == "the same film" then order = order:gsub("^starts looks", "stopped 4 starts looks") end
    player.uri = before == "the last episode" and "file:///next.mkv" or "file:///mine.mkv"
    comes(env, order)
    for _ = 1, 3 do
      player.clock = player.clock + 2.5
      player.time = player.time + 2.5
      tick()
    end
    local at = before == "the last episode" and 507.5 or 4000 + player.clock - 1000
    local moved = sent("play") or sent("pause") or sent("seek") or sent("rate")
    if moved or math.abs(player.time - at) > 1.5 then
      missed[#missed + 1] = before .. ": " .. order .. ": " .. (moved and moved.type .. " at " .. moved.time or "it's at " .. player.time)
    end
  end
end
expect(#missed == 0, "\n" .. table.concat(missed, "\n"))

-- Another speed is told as soon as ReVLC says that something changed.
env = party()
player.rate = 1.25
env.playing_changed(2)
expect(sent("rate") and block(app.main, "room_log_list").items[1].title == "You set the speed to 1.25×", "the speed wasn't told")

-- The password changes: the film stays where it is until the right one is
-- typed, which can be done right there.
env = opens(6000, 5, there)
tick()
answer("/events", nil, 401)
player.time, player.clock = 100, player.clock + 9
tick()
expect(player.time == 100, "it still follows the room")
block(app.main, "room_conn_note_password").submit("new")
expect(app.saved.token == "new", "the password wasn't saved")
answer("/join", { seq = 9, state = there, members = { me, other }, messages = {} })
expect(player.time == 4009, "it isn't back in the room")

-- Discord -----------------------------------------------------------------------

-- Another speed waits for the next look, as Discord takes few updates in a row.
local written = 0
env = start("discord-rpc.lua", { client_id = "123456789012345678" }, {
  pid = function() return 1 end,
  json_encode = function() return "{}" end,
  json_decode = function() return { cmd = "DISPATCH", evt = "READY" } end,
  ipc_connect = function()
    return {
      write = function() written = written + 1; return true end,
      read_exact = function(_, n) return n == 8 and "\1\0\0\0\2\0\0\0" or "{}" end,
      close = function() end,
    }
  end,
})
player.time = 100
plays(env, "Film (2001).mkv")
env.playing_changed(2)
local before = written
expect(before > 1, "nothing was shown")
for _, rate in ipairs({ 1.25, 1.5, 1.75 }) do
  player.rate = rate
  env.playing_changed(2)
end
expect(written == before, "each speed was sent")
tick()
expect(written == before + 1, "the time left was sent " .. written - before .. " times")

-- Torrent Downloader ------------------------------------------------------------

local function downloader()
  local resumed = {}
  start("torrent-downloader.lua", {
    download_folder = "/d",
    saved_torrents = { { source = "magnet:a", info_hash = "aa" }, { source = "magnet:b", info_hash = "bb", paused = true } },
  }, { torrent = {
    list = function()
      return { { id = 0, info_hash = "aa", name = "A", state = "paused", files = {} }, { id = 1, info_hash = "bb", name = "B", state = "paused", files = {} } }
    end,
    add = function(what, done) asked[#asked + 1] = { url = what.source, done = done } end,
    resume = function(id) resumed[#resumed + 1] = id end,
  } })
  app.open()
  return resumed
end

-- Turned off and on again: what was going on goes on, what the user paused doesn't.
local resumed = downloader()
expect(#resumed == 1 and resumed[1] == 0, "the wrong downloads go on")
block(app.main, "prefs_list").items[1].switch.changed(true)
expect(not app.saved.saved_torrents[1].paused and app.saved.saved_torrents[2].paused, "it's saved as paused by the user")

for _, address in ipairs({ "HTTPS://example.com/a.torrent", "http://[::1]:8080/a.torrent" }) do
  block(app.main, "add_form").submit(address)
  answer(address, nil)
  local wrong = block(app.main, "add_form").error
  expect(wrong:find("There's no .torrent file at that address", 1, true), wrong)
end

-- Why it failed is said as ReVLC says it.
for _, why in ipairs({
  "The .torrent file couldn't be read.",
  "The download couldn't be started. Check that there's space on the disk and that the download folder can be changed.",
}) do
  for _, source in ipairs({ "/d/a.torrent", "magnet:?xt=urn:btih:" .. ("c"):rep(40) }) do
    block(app.main, "add_form").submit(source)
    answer(source, nil, nil, why)
    expect(block(app.main, "add_form").error == why, block(app.main, "add_form").error)
  end
end

-- A finished download is the same before and after a restart, which doesn't
-- start it: only whether it's shared differs.
local function row(torrents, saved, files, deleted)
  start("torrent-downloader.lua", { download_folder = "/d", saved_torrents = { saved } }, { torrent = {
    list = function() return torrents end,
    add = function() error("it was started") end,
    remove = function() error("it isn't running") end,
    files = function(hash, folder) return hash == "aa" and folder == "/d/A" and files or nil end,
    delete_files = function(hash, folder, done) deleted[#deleted + 1] = hash .. folder; done(true) end,
  } })
  app.open()
  return block(app.main, "downloads_list").items[1]
end
local function tips(item)
  local all = {}
  for i, b in ipairs(item.buttons) do all[i] = b.tip end
  return table.concat(all, ", ")
end
local files = { { index = 0, name = "a.mkv", path = "/d/A/a.mkv", size = 2048, downloaded = 2048, finished = true } }
local entry = { source = "magnet:a", folder = "/d", name = "A", info_hash = "aa" }
local running = row({ { id = 0, info_hash = "aa", name = "A", folder = "/d/A", state = "live", finished = true, total = 2048, files = files } }, entry, files)
expect(running.sub == "Finished · 2.0 KB · Sharing", running.sub)
expect(tips(running) == "Play, Stop sharing, Files and details, Open its folder, Remove from the list", tips(running))
local deleted = {}
local after = row({}, app.saved.saved_torrents[1], files, deleted)
expect(after.title == running.title and after.sub == "Finished · 2.0 KB", after.sub)
expect(tips(after) == "Play, Share again, Files and details, Open its folder, Remove from the list", tips(after))
after.buttons[3].pressed()
local controls = block(app.pushed, "detail_controls").items
expect(controls[2].sub == "/d/A", "it opens the wrong folder")
controls[3].buttons[2].pressed()
expect(deleted[1] == "aa/d/A" and #app.saved.saved_torrents == 0, "its files weren't deleted")
-- Its files are gone: there's nothing to play.
local gone = row({}, { source = "magnet:a", folder = "/d", own_folder = "/d/A", name = "A", info_hash = "aa", finished = true })
expect(gone.sub == "Finished · Its files were moved or deleted" and not tips(gone):find("Play"), gone.sub)
