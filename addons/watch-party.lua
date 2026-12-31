-- Watch Party add-on for ReVLC
-- Synchronizes local movie playback across friends in the same room via a
-- custom user-provided HTTP long-poll server. Strictly Lua 5.1 compatible.

function descriptor()
  return {
    title = "Watch Party",
    version = "1.2.0",
    author = "ReVLC",
    shortdesc = "Watch the same film in time with friends",
    description = "Watch the same film in time with friends, on your own server, with a chat beside the video.",
    capabilities = { "input-listener", "playing-listener", "meta-listener" },
  }
end

--------------------------------------------------------------------------------
-- Constants
--------------------------------------------------------------------------------

local C = {
  SERVER_GUIDE = "https://github.com/HiteshRohira/ReVLC/blob/main/docs/watch-party-server.md",
  POLL_TIMEOUT = 25,
  HEARTBEAT_SECONDS = 3.0,
  DRIFT_THRESHOLD = 1.5,
  LOCAL_SEEK_THRESHOLD = 3.5,
  REMOTE_SEEK_THRESHOLD = 0.75,
  ECHO_SUPPRESS_SECONDS = 1.8,
  DURATION_MISMATCH_SECONDS = 3.0,
  OPENING_SECONDS = 2.0,
  ENDING_SECONDS = 5.0,
  APART_SECONDS = 5.0,
  MAX_CHAT_MESSAGES = 50,
  MAX_ROOM_LOG = 30,
  MAX_ROOM_NAME_LEN = 64,
  MAX_NAME_LEN = 40,
  MAX_CHAT_LEN = 500,
  WORDS_A = {
    "amber", "cedar", "cinema", "cobalt", "comet", "coral", "crimson", "dusk",
    "ember", "frost", "harbour", "indigo", "lantern", "lunar", "maple", "midnight",
    "nebula", "nova", "onyx", "orchid", "prism", "quartz", "silver", "velvet",
  },
  WORDS_B = {
    "beacon", "fox", "frame", "horizon", "lounge", "meadow", "owl", "reel",
    "river", "screen", "signal", "spark", "stage", "star", "studio", "theatre",
    "tiger", "trail", "wave", "wolf",
  },
}

--------------------------------------------------------------------------------
-- Runtime State (initialized in activate())
--------------------------------------------------------------------------------

local S = {
  active = false,
  page = nil,
  main_view = nil,
  settings_view = nil,
  panel = nil,
  cfg = nil,

  -- Session state
  client_id = "",
  in_room = false,
  joining = false,
  active_room = "",
  connection_state = "idle", -- "idle" | "connecting" | "connected" | "reconnecting" | "error"
  last_error = "",
  last_detail = "",
  needs_password = false,
  reconnect_attempts = 0,
  poll_gen = 0,
  heartbeat_gen = 0,
  input_sync_gen = 0,

  -- Room data from server
  room_seq = 0,
  room_state = nil, -- { playing, time, rate, updatedAt, updatedBy, updatedByName, length }
  seen_state = "", -- which of the server's states was looked at last
  room_behind = false, -- the server doesn't know where the films like yours are
  opened = {}, -- client id -> { file, seq }: who has had their film open the longest
  alone = false, -- joined with a code, and nobody else has been here
  room_members = {},
  chat = {},
  chat_seen = {},
  room_log = {},
  is_ready = false,

  -- Clock offset: estimated_server_time = now_mono() + server_offset
  server_offset = nil,

  -- Local playback observation & echo suppression
  suppress_until = 0,
  last_obs_mono = 0,
  last_obs_time = 0,
  last_obs_playing = false,
  last_obs_rate = 1.0,
  last_obs_has_media = false,
  last_obs_uri = "",
  last_reported_file = "",
  last_reported_duration = 0,
  had = {}, -- client id -> the names of the films they had open in this room
  opening_gen = 0,
  opening = false, -- a film was just opened: where it starts isn't a jump
  told_apart = false,
  apart_since = nil,

  -- UI transient banners & form errors
  url_error = "",
  room_error = "",
  name_error = "",
  chat_error = "",
  chat_busy = false,
  saved_forms = {}, -- settings form id -> how often it was saved
  test_busy = false,
  test_banner = nil, -- { text = "...", is_error = bool }
}

--------------------------------------------------------------------------------
-- Pure Lua 5.1 Helpers (safe during descriptor scan; no os/io/vlc/revlc calls)
--------------------------------------------------------------------------------

local function trim(s)
  if type(s) ~= "string" then return "" end
  local out = string.gsub(s, "^%s+", "")
  out = string.gsub(out, "%s+$", "")
  return out
end

-- The first `max` characters of UTF-8 text.
local function shorten(s, max)
  local count = 0
  for i = 1, #s do
    local b = string.byte(s, i)
    if b < 128 or b > 191 then
      count = count + 1
      if count > max then return string.sub(s, 1, i - 1) end
    end
  end
  return s
end

local function round2(n)
  n = tonumber(n) or 0
  if n < 0 then n = 0 end
  return math.floor(n * 100 + 0.5) / 100
end

local function clamp(v, lo, hi)
  if v < lo then return lo end
  if v > hi then return hi end
  return v
end

local function escape_lua_pattern(s)
  local escaped = string.gsub(s, "([%^%$%(%)%%%.%[%]%*%+%-%?])", "%%%1")
  return escaped
end

local function url_encode(str)
  if type(str) ~= "string" then return "" end
  local encoded = string.gsub(str, "([^%w%-_%.~])", function(ch)
    return string.format("%%%02X", string.byte(ch))
  end)
  return encoded
end

local function percent_decode(str)
  if type(str) ~= "string" then return "" end
  local decoded = string.gsub(str, "%%(%x%x)", function(hex)
    return string.char(tonumber(hex, 16))
  end)
  return decoded
end

local function parse_server_url(raw)
  local url = trim(raw)
  if url == "" then
    return nil, "Paste the server's address first."
  end
  local scheme, rest = string.match(url, "^([Hh][Tt][Tt][Pp][Ss]?)://(.+)$")
  if not scheme then
    return nil, "The address should start with https:// or http://."
  end
  scheme = string.lower(scheme)
  local slash_pos = string.find(rest, "/", 1, true)
  local authority = slash_pos and string.sub(rest, 1, slash_pos - 1) or rest
  local path = slash_pos and string.sub(rest, slash_pos) or ""
  local at_pos = string.find(authority, "@", 1, true)
  if at_pos then
    return nil, "Leave the name and password out of the address. A password goes in Settings."
  end
  if authority == "" or string.find(authority, "%s") then
    return nil, "That address isn't complete. Check it and paste it again."
  end
  local host = string.match(authority, "^%[([^%]]+)%]") or string.match(authority, "^([^:]+)") or ""
  if host == "" then
    return nil, "That address isn't complete. Check it and paste it again."
  end
  -- Strip query/fragment and trailing slashes from base path.
  local q = string.find(path, "[?#]")
  if q then path = string.sub(path, 1, q - 1) end
  path = string.gsub(path, "/+$", "")
  local normalized = scheme .. "://" .. authority .. path
  return {
    scheme = scheme,
    host = string.lower(host),
    authority = authority,
    path = path,
    base_url = normalized,
  }
end

local function is_local_host(host)
  if type(host) ~= "string" or host == "" then return false end
  if host == "localhost" or host == "127.0.0.1" or host == "::1" then
    return true
  end
  if string.match(host, "^10%.") or string.match(host, "^192%.168%.") then
    return true
  end
  local second = string.match(host, "^172%.(%d+)%.")
  if second then
    local n = tonumber(second)
    if n and n >= 16 and n <= 31 then return true end
  end
  if string.match(host, "%.local$") or string.match(host, "%.lan$") then
    return true
  end
  return false
end

local function normalize_room_code(raw)
  local s = string.lower(trim(raw))
  s = string.gsub(s, "%s+", "-")
  s = string.gsub(s, "[^%w%-_]", "")
  s = string.gsub(s, "%-+", "-")
  s = string.gsub(s, "^%-+", "")
  s = string.gsub(s, "%-+$", "")
  if #s > C.MAX_ROOM_NAME_LEN then
    s = string.sub(s, 1, C.MAX_ROOM_NAME_LEN)
  end
  return s
end

local function sanitize_text(text)
  if type(text) ~= "string" then return tostring(text or "") end
  local out = text
  if S.cfg and type(S.cfg.token) == "string" and #S.cfg.token >= 4 then
    out = string.gsub(out, escape_lua_pattern(S.cfg.token), "[redacted]")
  end
  out = string.gsub(out, "([Hh][Tt][Tt][Pp][Ss]?://)[^/%s@]+@", "%1[redacted]@")
  return out
end

local function safe_display_url(url)
  local parsed = parse_server_url(url)
  if parsed then return parsed.base_url end
  return sanitize_text(trim(url or ""))
end

local function extract_filename(uri, fallback_name)
  local candidate = ""
  if type(uri) == "string" and trim(uri) ~= "" then
    local path = uri
    local lower = string.lower(path)
    if string.sub(lower, 1, 7) == "file://" then
      path = string.sub(path, 8)
    end
    local q = string.find(path, "[?#]")
    if q then path = string.sub(path, 1, q - 1) end
    path = percent_decode(path)
    path = string.gsub(path, "\\", "/")
    path = string.gsub(path, "/+$", "")
    local base = string.match(path, "([^/]+)$")
    if base and trim(base) ~= "" then
      candidate = trim(base)
    end
  end
  if candidate == "" and type(fallback_name) == "string" then
    local clean = string.gsub(fallback_name, "\\", "/")
    clean = string.match(clean, "([^/]+)$") or clean
    candidate = trim(clean)
  end
  return shorten(candidate, 200)
end

local function format_duration(seconds)
  local s = math.max(0, math.floor(tonumber(seconds) or 0))
  local hrs = math.floor(s / 3600)
  local mins = math.floor((s % 3600) / 60)
  local secs = s % 60
  if hrs > 0 then
    return string.format("%d:%02d:%02d", hrs, mins, secs)
  end
  return string.format("%d:%02d", mins, secs)
end

-- A speed as the player shows it: 1.25×, 1.5×, 2×.
local function format_speed(rate)
  return tostring(math.floor(rate * 100 + 0.5) / 100) .. "×"
end

local function format_clock_time(ts)
  ts = tonumber(ts) or 0
  if ts <= 0 then return "" end
  if os and os.date then
    local ok, str = pcall(os.date, "%H:%M", math.floor(ts))
    if ok and type(str) == "string" then return str end
  end
  return ""
end

local function now_mono()
  if vlc and vlc.misc and vlc.misc.mdate then
    local ok, us = pcall(vlc.misc.mdate)
    if ok and type(us) == "number" then
      return us / 1000000.0
    end
  end
  if os and os.time then
    return os.time()
  end
  return 0
end

local function estimate_server_now()
  if S.server_offset ~= nil then
    return now_mono() + S.server_offset
  end
  if os and os.time then
    return os.time()
  end
  return now_mono()
end

local function update_clock_offset(server_time, sample_mono, is_tight)
  local st = tonumber(server_time)
  if not st or st <= 0 then return end
  local measured = st - sample_mono
  if S.server_offset == nil or math.abs(measured - S.server_offset) > 2.0 then
    S.server_offset = measured
  elseif is_tight then
    -- Smoothly converge small network jitter.
    S.server_offset = S.server_offset * 0.6 + measured * 0.4
  elseif math.abs(measured - S.server_offset) > 0.5 then
    S.server_offset = S.server_offset * 0.5 + measured * 0.5
  end
end

local function log_msg(level, text)
  if not (vlc and vlc.msg) then return end
  local fn = vlc.msg[level] or vlc.msg.info
  if fn then
    pcall(fn, "[Watch Party] " .. sanitize_text(text))
  end
end

local function show_osd(text)
  if not (S.cfg and S.cfg.show_osd) then return end
  if vlc and vlc.osd and vlc.osd.message then
    pcall(vlc.osd.message, "Watch Party: " .. sanitize_text(text))
  end
end

local function notify_user(text, is_error)
  if revlc and revlc.notify then
    if is_error then
      pcall(revlc.notify, sanitize_text(text), "error")
    else
      pcall(revlc.notify, sanitize_text(text))
    end
  end
end

local function generate_random_hex(len)
  local chars = "0123456789abcdef"
  local out = {}
  for i = 1, len do
    local idx = math.random(1, 16)
    out[i] = string.sub(chars, idx, idx)
  end
  return table.concat(out)
end

local function generate_room_code()
  local a = C.WORDS_A[math.random(1, #C.WORDS_A)]
  local b = C.WORDS_B[math.random(1, #C.WORDS_B)]
  local num = math.random(10, 99)
  return a .. "-" .. b .. "-" .. tostring(num)
end

local function default_display_name()
  local name = ""
  if os and os.getenv then
    name = trim(os.getenv("USER") or os.getenv("USERNAME") or os.getenv("COMPUTERNAME") or "")
  end
  if name == "" then
    local p = revlc and revlc.platform or ""
    if p == "macos" then name = "Mac Viewer"
    elseif p == "windows" then name = "Windows Viewer"
    elseif p == "linux" then name = "Linux Viewer"
    else name = "Viewer" end
  end
  return shorten(name, C.MAX_NAME_LEN)
end

--------------------------------------------------------------------------------
-- Configuration Persistence & Room Log
--------------------------------------------------------------------------------

local function default_config()
  return {
    server_url = "",
    name = default_display_name(),
    room = "",
    token = "",
    client_id = "wp_" .. generate_random_hex(12),
    auto_sync = true,
    show_osd = true,
    pause_on_disconnect = false,
  }
end

local function load_config()
  local defaults = default_config()
  local saved = revlc and revlc.load and revlc.load() or nil
  if type(saved) ~= "table" then
    return defaults
  end
  local out = {}
  for k, v in pairs(defaults) do
    if saved[k] ~= nil then
      out[k] = saved[k]
    else
      out[k] = v
    end
  end
  out.server_url = trim(tostring(out.server_url or ""))
  local parsed = parse_server_url(out.server_url)
  if parsed then out.server_url = parsed.base_url end
  out.name = trim(tostring(out.name or ""))
  if out.name == "" then out.name = default_display_name() end
  out.name = shorten(out.name, C.MAX_NAME_LEN)
  out.room = normalize_room_code(tostring(out.room or ""))
  out.token = tostring(out.token or "")
  out.client_id = trim(tostring(out.client_id or ""))
  if out.client_id == "" then
    out.client_id = "wp_" .. generate_random_hex(12)
  end
  out.auto_sync = out.auto_sync ~= false
  out.show_osd = out.show_osd ~= false
  out.pause_on_disconnect = out.pause_on_disconnect == true
  return out
end

local function save_config()
  -- Says in the list of add-ons that the server is still missing.
  if revlc and revlc.setup and S.cfg then
    revlc.setup(S.cfg.server_url == "" and "add the address of your Watch Party server" or nil)
  end
  if not (revlc and revlc.save and S.cfg) then return end
  local ok, err = revlc.save(S.cfg)
  if not ok and err then
    log_msg("warn", "Could not save settings: " .. tostring(err))
  end
end

local function append_room_log(kind, summary, detail)
  local at = (os and os.time) and os.time() or 0
  table.insert(S.room_log, 1, {
    at = at,
    kind = kind or "info",
    summary = sanitize_text(summary or ""),
    detail = sanitize_text(detail or ""),
  })
  while #S.room_log > C.MAX_ROOM_LOG do
    table.remove(S.room_log)
  end
end

local function add_chat_message(msg)
  if type(msg) ~= "table" then return false end
  local text = trim(tostring(msg.text or ""))
  if text == "" then return false end
  local key = nil
  local id_num = tonumber(msg.seq or msg.id)
  if id_num and id_num > 0 then
    key = "seq:" .. tostring(math.floor(id_num))
    if S.chat_seen[key] then return false end
    S.chat_seen[key] = true
  end
  local entry = {
    seq = id_num or 0,
    clientId = tostring(msg.clientId or ""),
    name = trim(tostring(msg.name or "Viewer")),
    text = text,
    at = tonumber(msg.at) or ((os and os.time) and os.time() or 0),
  }
  if entry.name == "" then entry.name = "Viewer" end
  table.insert(S.chat, 1, entry)
  while #S.chat > C.MAX_CHAT_MESSAGES do
    table.remove(S.chat)
  end
  return true
end

--------------------------------------------------------------------------------
-- Local Playback Bridge & File Verification
--------------------------------------------------------------------------------

local function read_local_playback()
  local status = "stopped"
  if vlc and vlc.playlist and vlc.playlist.status then
    local ok, s = pcall(vlc.playlist.status)
    if ok and type(s) == "string" then status = s end
  end

  local item = nil
  if vlc and vlc.input and vlc.input.item then
    local ok, it = pcall(vlc.input.item)
    if ok then item = it end
  end

  local uri, name, duration = "", "", 0
  if item then
    local ok_u, u = pcall(function() return item:uri() end)
    if ok_u and type(u) == "string" then uri = u end
    local ok_n, n = pcall(function() return item:name() end)
    if ok_n and type(n) == "string" then name = n end
    local ok_d, d = pcall(function() return item:duration() end)
    if ok_d and type(d) == "number" and d > 0 then duration = d end
  end

  local time_sec, length_sec, rate = 0, duration, 1.0
  local inp = nil
  if vlc and vlc.object and vlc.object.input then
    local ok, o = pcall(vlc.object.input)
    if ok then inp = o end
  end
  if inp and vlc.var and vlc.var.get then
    local ok_t, t_us = pcall(vlc.var.get, inp, "time")
    if ok_t and type(t_us) == "number" and t_us >= 0 then
      time_sec = t_us / 1000000.0
    end
    local ok_l, l_us = pcall(vlc.var.get, inp, "length")
    if ok_l and type(l_us) == "number" and l_us > 0 then
      length_sec = l_us / 1000000.0
    end
    local ok_r, r = pcall(vlc.var.get, inp, "rate")
    if ok_r and type(r) == "number" and r > 0.05 and r <= 16.0 then
      rate = r
    end
  end

  local filename = extract_filename(uri, name)
  local has_media = (status ~= "stopped") and (item ~= nil or filename ~= "")
  return {
    has_media = has_media,
    uri = uri,
    status = status,
    playing = (status == "playing"),
    time = round2(time_sec),
    duration = round2(length_sec),
    rate = round2(rate),
    file = has_media and filename or "",
  }
end

local function record_local_observation(pb)
  local t = now_mono()
  S.last_obs_mono = t
  S.last_obs_time = pb.time
  S.last_obs_playing = pb.playing
  S.last_obs_rate = pb.rate
  S.last_obs_has_media = pb.has_media
  S.last_obs_uri = pb.uri
end

-- Whether `pb` is a film that input_changed() hasn't seen yet. What ReVLC says
-- arrives a little later than it happens, and in any order, so whoever looks
-- first leaves the film to input_changed().
local function just_opened(pb)
  return pb.has_media and (not S.last_obs_has_media or pb.uri ~= S.last_obs_uri)
end

local function compute_room_position(st)
  if type(st) ~= "table" then return 0 end
  local base_time = tonumber(st.time) or 0
  local updated_at = tonumber(st.updatedAt) or 0
  if st.playing and updated_at > 0 then
    local elapsed = estimate_server_now() - updated_at
    if elapsed < 0 then elapsed = 0 end
    if elapsed > 86400 then elapsed = 0 end
    local rate = tonumber(st.rate) or 1.0
    if rate <= 0.05 or rate > 16.0 then rate = 1.0 end
    base_time = base_time + elapsed * rate
  end
  if base_time < 0 then base_time = 0 end
  return round2(base_time)
end

-- Whether two lengths are another film's, not another copy's of the same one.
local function lengths_differ(a, b)
  a, b = tonumber(a) or 0, tonumber(b) or 0
  return a > 0 and b > 0 and math.abs(a - b) > math.min(120, math.max(a, b) * 0.1)
end

-- The name and length of the film someone has open.
local function film_of(client_id)
  for _, m in ipairs(S.room_members) do
    if tostring(m.clientId or "") == client_id then
      local file = trim(tostring(m.file or ""))
      return file, file ~= "" and tonumber(m.duration) or 0
    end
  end
  return "", 0
end

local function had(client_id, file)
  if file == "" then return end
  S.had[client_id] = S.had[client_id] or {}
  S.had[client_id][file] = true
end

-- Whether someone with `file` open, `length` seconds long, is in another film
-- than yours: a clearly longer or shorter one, or one that either of you had
-- open before going on to the next.
local function other_film(client_id, file, length, pb)
  if lengths_differ(length, pb.duration) then return true end
  file = trim(tostring(file or ""))
  if file == "" or file == pb.file then return false end
  return (S.had[S.client_id] or {})[file] or (S.had[client_id] or {})[pb.file] or false
end

-- Whether others have a film open, and every one of those is another than yours.
local function others_differ(pb)
  local found = false
  for _, m in ipairs(S.room_members) do
    local id = tostring(m.clientId or "")
    if id ~= S.client_id and trim(tostring(m.file or "")) ~= "" then
      if not other_film(id, m.file, m.duration, pb) then return false end
      found = true
    end
  end
  return found
end

-- Whether the film that's open can go where `st` says the room is: not when
-- the room is in another film, or past the end of this one or `margin` before it.
local function can_follow(st, pb, margin)
  if S.connection_state ~= "connected" or not pb.has_media then return false end
  if type(st) ~= "table" or (tonumber(st.updatedAt) or 0) <= 0 then return false end
  if other_film(tostring(st.updatedBy or ""), st.file, st.length, pb) or others_differ(pb) then return false end
  -- Until its length is known, a film that was just opened could be any.
  if pb.duration <= 0 and S.opening then return false end
  local ends = pb.duration
  if (tonumber(st.length) or 0) > 0 then ends = math.min(ends, st.length) end
  return ends <= 1 or compute_room_position(st) <= ends - margin
end

-- Remembers where the server says the room is, and how long that film is.
local function take_state(state, joined)
  if type(state) ~= "table" then return end
  local which = tostring(state.updatedBy or "") .. " " .. tostring(state.updatedAt or 0)
  if which == S.seen_state and not joined then return end
  S.seen_state = which
  state.file, state.length = film_of(tostring(state.updatedBy or ""))
  if joined then
    -- Whoever moved the room may have opened something else since.
    for _, m in ipairs(S.room_members) do
      if lengths_differ(m.duration, state.length) then state.length = 0 end
    end
  end
  S.room_state = state
  S.room_behind = false
end

local function apply_remote_playback(st, seek_threshold, apply_play_state)
  local pb = read_local_playback()
  if just_opened(pb) or not can_follow(st, pb, 0.5) then return false end

  local inp = nil
  if vlc and vlc.object and vlc.object.input then
    local ok, o = pcall(vlc.object.input)
    if ok then inp = o end
  end
  if not inp then return false end

  local target_time = compute_room_position(st)
  local target_rate = tonumber(st.rate) or 1.0
  target_rate = clamp(target_rate, 0.25, 4.0)
  local target_playing = st.playing == true
  local thresh = seek_threshold or C.REMOTE_SEEK_THRESHOLD

  local changed = false
  S.suppress_until = now_mono() + C.ECHO_SUPPRESS_SECONDS
  if apply_play_state ~= false then
    S.expected_remote_playing = target_playing
  else
    S.expected_remote_playing = pb.playing
  end

  if math.abs(pb.time - target_time) > thresh then
    local ok = pcall(vlc.var.set, inp, "time", math.floor(target_time * 1000000 + 0.5))
    if ok then changed = true end
  end

  if math.abs(pb.rate - target_rate) > 0.03 then
    local ok = pcall(vlc.var.set, inp, "rate", target_rate)
    if ok then changed = true end
  end

  if apply_play_state ~= false then
    if target_playing and pb.status ~= "playing" then
      if vlc.playlist and vlc.playlist.play then
        pcall(vlc.playlist.play)
        changed = true
      end
    elseif (not target_playing) and pb.status == "playing" then
      -- In ReVLC, vlc.playlist.pause() toggles pause; only call when playing.
      if vlc.playlist and vlc.playlist.pause then
        pcall(vlc.playlist.pause)
        changed = true
      end
    end
  end

  -- Record expected post-apply observation so heartbeat does not treat this as a user seek.
  S.last_obs_mono = now_mono()
  if math.abs(pb.time - target_time) > thresh then
    S.last_obs_time = target_time
  else
    S.last_obs_time = pb.time
  end
  if apply_play_state ~= false then
    S.last_obs_playing = target_playing
  else
    S.last_obs_playing = pb.playing
  end
  S.last_obs_rate = target_rate
  S.last_obs_has_media = true
  S.last_obs_uri = pb.uri
  return changed
end

local function analyze_file_match(members)
  local list = type(members) == "table" and members or {}
  local total = #list
  local loaded = 0
  local min_dur, max_dur = nil, nil
  local sum_dur, dur_count = 0, 0
  local missing_names = {}
  local unique_files = {}
  local file_variants = 0
  local ref_dur = nil

  for i = 1, total do
    local m = list[i]
    local fname = trim(tostring(m.file or ""))
    local dur = tonumber(m.duration) or 0
    if fname ~= "" then
      loaded = loaded + 1
      local lower_f = string.lower(fname)
      if not unique_files[lower_f] then
        unique_files[lower_f] = true
        file_variants = file_variants + 1
      end
      if dur > 0 then
        if min_dur == nil or dur < min_dur then min_dur = dur end
        if max_dur == nil or dur > max_dur then max_dur = dur end
        sum_dur = sum_dur + dur
        dur_count = dur_count + 1
        if m.clientId == S.client_id then
          ref_dur = dur
        end
      end
    else
      missing_names[#missing_names + 1] = trim(tostring(m.name or "Viewer"))
    end
  end

  if ref_dur == nil and dur_count > 0 then
    ref_dur = sum_dur / dur_count
  end

  local per_member_mismatch = {}
  local has_dur_mismatch = (min_dur ~= nil and max_dur ~= nil and (max_dur - min_dur) > C.DURATION_MISMATCH_SECONDS)
  if has_dur_mismatch and ref_dur ~= nil then
    for i = 1, total do
      local m = list[i]
      local dur = tonumber(m.duration) or 0
      if dur > 0 and math.abs(dur - ref_dur) > C.DURATION_MISMATCH_SECONDS then
        per_member_mismatch[tostring(m.clientId or i)] = true
      end
    end
  end

  if total == 0 or loaded == 0 then
    return {
      status = "none",
      summary = "Nobody has the film open yet. Open your copy to start.",
      mismatches = per_member_mismatch,
    }
  end

  if has_dur_mismatch then
    local diff = format_duration(max_dur - min_dur)
    local extra = (#missing_names > 0) and (" Still waiting for " .. table.concat(missing_names, ", ") .. ".") or ""
    local so = lengths_differ(min_dur, max_dur) and ". Only films of about the same length are kept in time."
      or ", so they may be different versions."
    return {
      status = "mismatch",
      summary = "The films differ in length by " .. diff .. so .. extra,
      mismatches = per_member_mismatch,
    }
  end

  local pb = read_local_playback()
  for i = 1, total do
    local m = list[i]
    if pb.has_media and m.clientId ~= S.client_id and other_film(tostring(m.clientId or ""), m.file, m.duration, pb) then
      return {
        status = "waiting",
        summary = "Not everyone is watching the same video. People on the same video will stay in sync.",
        mismatches = per_member_mismatch,
      }
    end
  end

  if #missing_names > 0 then
    local who = table.concat(missing_names, ", ")
    return {
      status = "waiting",
      summary = "Waiting for " .. who .. " to open the film.",
      mismatches = per_member_mismatch,
    }
  end

  if file_variants > 1 then
    return {
      status = "ok",
      summary = "Everyone has a film of the same length open",
      mismatches = per_member_mismatch,
    }
  end

  return {
    status = "ok",
    summary = "Everyone has the same film open",
    mismatches = per_member_mismatch,
  }
end

--------------------------------------------------------------------------------
-- Forward declarations for UI refresh & networking
--------------------------------------------------------------------------------

local refresh_ui
local start_long_poll
local schedule_heartbeat
local send_event
local join_room
local leave_room

--------------------------------------------------------------------------------
-- HTTP Client & Long-Poll Protocol
--------------------------------------------------------------------------------

local function auth_headers()
  local headers = {
    ["Accept"] = "application/json",
  }
  if S.cfg and type(S.cfg.token) == "string" and S.cfg.token ~= "" then
    headers["Authorization"] = "Bearer " .. S.cfg.token
  end
  return headers
end

local function room_endpoint(room, suffix)
  local parsed = parse_server_url(S.cfg and S.cfg.server_url or "")
  if not parsed then return nil end
  return parsed.base_url .. "/rooms/" .. url_encode(room) .. suffix
end

local function api_request(opts, done)
  if not (revlc and revlc.fetch) then
    if done then done(nil, "This version of ReVLC can't reach it", nil) end
    return
  end
  local sent_mono = now_mono()
  local req = {
    url = opts.url,
    method = opts.method or (opts.body and "POST" or "GET"),
    headers = auth_headers(),
    json = (opts.json ~= false),
  }
  if opts.body ~= nil then
    req.body = opts.body
  end
  revlc.fetch(req, function(data, why, status)
    local recv_mono = now_mono()
    if type(data) == "table" and data.serverTime ~= nil then
      if opts.is_long_poll then
        update_clock_offset(data.serverTime, recv_mono, false)
      else
        local mid = (sent_mono + recv_mono) * 0.5
        update_clock_offset(data.serverTime, mid, true)
      end
    end
    if done then
      done(data, why, status)
    end
  end)
end

-- `here` is where the password goes: "below" where there's a field for it.
local function password_error(here)
  here = here or "in Settings on the Watch Party page"
  if S.cfg.token == "" then return "The Watch Party server wants a password. Type it " .. here .. "." end
  return "The Watch Party server doesn't accept the password saved here. Type the right one " .. here .. "."
end

local function friendly_http_error(why, status, here)
  -- Once each: a lost server is tried again and again.
  local detail = "Server: " .. sanitize_text(tostring(why)) .. " " .. tostring(status or "")
  if detail ~= S.last_detail then
    S.last_detail = detail
    log_msg("warn", detail)
  end
  if status == 401 then
    return password_error(here)
  elseif status == 403 then
    return "The Watch Party server didn't let you in. The room may be full, or the password may be wrong."
  elseif status == 404 then
    return "There's no Watch Party server at that address. Check it in Settings."
  elseif status == 429 then
    return "The server is busy. Try again in a moment."
  elseif status then
    return "The server had a problem. Ask whoever runs it to have a look."
  end
  return "The server didn't answer. Check that it's running and that you're online."
end

local test_server_connection
test_server_connection = function()
  if S.test_busy then return end
  local parsed, perr = parse_server_url(S.cfg.server_url)
  if not parsed then
    S.test_banner = { text = perr, is_error = true }
    refresh_ui(true)
    return
  end
  S.test_busy = true
  S.test_banner = nil
  local token = S.cfg.token
  refresh_ui(true)

  api_request({
    url = parsed.base_url .. "/health",
    method = "GET",
    json = true,
  }, function(data, why, status)
    if not S.active then return end
    S.test_busy = false
    -- Another address or password was saved meanwhile.
    if S.cfg.server_url ~= parsed.base_url or S.cfg.token ~= token then return test_server_connection() end
    if data then
      S.test_banner = { text = "", is_error = false }
    else
      S.test_banner = { text = friendly_http_error(why, status, "below"), is_error = true, needs_password = (status == 401) }
    end
    refresh_ui(true)
  end)
end

local function handle_incoming_events(events)
  if type(events) ~= "table" or #events == 0 then return false end
  local ui_dirty = false

  for i = 1, #events do
    local ev = events[i]
    if type(ev) == "table" then
      local ev_type = tostring(ev.type or "")
      local from_self = (tostring(ev.clientId or "") == S.client_id)
      local actor = trim(tostring(ev.name or "Someone"))
      if actor == "" then actor = "Someone" end
      local ev_client = tostring(ev.clientId or "")

      -- Who opened their film first: the same for everyone, as the server counts.
      if ev_type == "leave" then
        S.opened[ev_client] = nil
      elseif ev_type == "file" or ev_type == "join" then
        local file = trim(tostring(ev.file or ""))
        local before = S.opened[ev_client]
        had(ev_client, file)
        if file == "" then
          S.opened[ev_client] = nil
        elseif ev_type == "join" or not before or before.file ~= file or before.seq == math.huge then
          S.opened[ev_client] = { file = file, seq = tonumber(ev.seq) or 0 }
        end
      end

      if ev_type == "chat" then
        if add_chat_message(ev) then
          ui_dirty = true
          if not from_self then
            show_osd(actor .. ": " .. tostring(ev.text or ""))
          end
        end
      elseif ev_type == "join" then
        ui_dirty = true
        if not from_self then
          append_room_log("join", actor .. " joined the room", "")
          show_osd(actor .. " joined")
        end
      elseif ev_type == "leave" then
        ui_dirty = true
        if not from_self then
          local reason = tostring(ev.reason or "left")
          local verb = (reason == "timeout") and "disconnected" or "left the room"
          append_room_log("leave", actor .. " " .. verb, "")
          show_osd(actor .. " " .. verb)
          if S.cfg.pause_on_disconnect then
            local pb = read_local_playback()
            if pb.has_media and pb.playing then
              S.suppress_until = now_mono() + C.ECHO_SUPPRESS_SECONDS
              if vlc and vlc.playlist and vlc.playlist.pause then
                pcall(vlc.playlist.pause)
              end
              S.last_obs_mono = now_mono()
              S.last_obs_playing = false
              if type(S.room_state) == "table" then
                S.room_state.playing = false
                S.room_state.time = pb.time
              end
              append_room_log("pause", "Paused, because " .. actor .. " " .. verb, "")
              show_osd("Paused because " .. actor .. " " .. verb)
            end
          end
        end
      elseif ev_type == "ready" then
        ui_dirty = true
        if not from_self then
          local label = ev.ready and "is ready" or "is not ready"
          append_room_log("ready", actor .. " " .. label, "")
        end
      elseif ev_type == "file" then
        ui_dirty = true
        if not from_self then
          local fname = trim(tostring(ev.file or ""))
          local msg = (fname ~= "") and (actor .. " loaded " .. fname) or (actor .. " closed their video")
          append_room_log("file", msg, "")
        end
      elseif ev_type == "play" or ev_type == "pause" or ev_type == "seek" or ev_type == "rate" or ev_type == "sync" then
        ui_dirty = true
        local t_str = format_duration(ev.time or 0)
        if not from_self then
          local resolved_playing = false
          if ev_type == "play" then
            resolved_playing = true
          elseif ev_type == "pause" then
            resolved_playing = false
          elseif ev.playing ~= nil then
            resolved_playing = (ev.playing == true)
          elseif S.room_state then
            resolved_playing = (S.room_state.playing == true)
          end
          local target_state = {
            playing = resolved_playing,
            time = tonumber(ev.time) or (S.room_state and S.room_state.time) or 0,
            rate = tonumber(ev.rate) or (S.room_state and S.room_state.rate) or 1.0,
            updatedAt = tonumber(ev.at) or estimate_server_now(),
            updatedBy = tostring(ev.clientId or ""),
            updatedByName = actor,
          }
          target_state.file, target_state.length = film_of(ev_client)
          S.room_state = target_state
          S.room_behind = false
          local pb = read_local_playback()
          local followed = not other_film(ev_client, target_state.file, target_state.length, pb)
          if followed then
            local seek_thresh = (ev_type == "seek" or ev_type == "sync") and 0.5 or C.REMOTE_SEEK_THRESHOLD
            apply_remote_playback(target_state, seek_thresh, true)
          end

          if not followed then
            log_msg("dbg", actor .. " has another film open, so this one stays where it is")
          elseif ev_type == "play" then
            append_room_log("play", actor .. " resumed at " .. t_str, "")
            show_osd(actor .. " played (" .. t_str .. ")")
          elseif ev_type == "pause" then
            append_room_log("pause", actor .. " paused at " .. t_str, "")
            show_osd(actor .. " paused (" .. t_str .. ")")
          elseif ev_type == "seek" then
            append_room_log("seek", actor .. " jumped to " .. t_str, "")
            show_osd(actor .. " jumped to " .. t_str)
          elseif ev_type == "rate" then
            local r_str = format_speed(target_state.rate)
            append_room_log("rate", actor .. " set the speed to " .. r_str, "")
            show_osd(actor .. " set the speed to " .. r_str)
          elseif ev_type == "sync" then
            append_room_log("sync", actor .. " took everyone to " .. t_str, "")
            show_osd("Synced to " .. actor .. " (" .. t_str .. ")")
          end
        end
      end
    end
  end

  return ui_dirty
end

send_event = function(payload, done)
  if not S.in_room or S.active_room == "" then
    if done then done(nil, "Not in a room") end
    return
  end
  local url = room_endpoint(S.active_room, "/event")
  if not url then
    if done then done(nil, "No server is set") end
    return
  end
  payload.clientId = S.client_id
  -- A server that dropped you while you were away takes you back with these.
  payload.name = S.cfg.name
  if payload.file == nil then
    payload.file = S.last_reported_file
    payload.duration = S.last_reported_duration
  end
  if payload.ready == nil then payload.ready = S.is_ready end
  local my_gen = S.poll_gen

  api_request({
    url = url,
    method = "POST",
    body = payload,
    json = true,
  }, function(data, why, status)
    if not S.active or my_gen ~= S.poll_gen then return end
    if data then
      if type(data.members) == "table" then
        S.room_members = data.members
      end
      take_state(data.state)
      if done then done(data, nil) end
    else
      local msg = friendly_http_error(why, status)
      log_msg("warn", "Failed to send " .. tostring(payload.type) .. " event: " .. msg)
      if done then done(nil, msg) end
    end
  end)
end

-- Tells the room what you did in the film, but not those who have another one
-- open, and not a server that turned you away.
local function tell_room(kind, pb, done)
  -- What was about to catch up with the room no longer has to.
  S.input_sync_gen = S.input_sync_gen + 1
  if S.connection_state == "error" or others_differ(pb) then
    S.room_behind = true
    if done then done(nil, S.last_error) end
    return
  end
  S.room_behind = false
  S.room_state = {
    playing = pb.playing,
    time = pb.time,
    rate = pb.rate,
    updatedAt = estimate_server_now(),
    updatedBy = S.client_id,
    updatedByName = S.cfg.name,
    file = pb.file,
    length = pb.duration,
  }
  send_event({ type = kind, time = pb.time, playing = pb.playing, rate = pb.rate }, done)
end

-- Opening a film doesn't move the room, so whoever had theirs open first says
-- where they are once someone else has it too, if the server doesn't know.
local function lead_the_others()
  local pb = read_local_playback()
  if not pb.has_media or S.opening or just_opened(pb) or not S.opened[S.client_id] then return end
  if can_follow(S.room_state, pb, C.ENDING_SECONDS) and not S.room_behind then return end
  local mine = S.opened[S.client_id].seq
  local found = false
  for _, m in ipairs(S.room_members) do
    local id = tostring(m.clientId or "")
    local theirs = S.opened[id]
    if id ~= S.client_id and theirs and trim(tostring(m.file or "")) ~= "" and not other_film(id, m.file, m.duration, pb) then
      if theirs.seq < mine or (theirs.seq == mine and id < S.client_id) then return end
      found = true
    end
  end
  if found then
    record_local_observation(pb)
    tell_room("sync", pb)
  end
end

-- Who has a film open already, on joining: they all had it before you.
local function note_who_was_first(seq)
  for _, m in ipairs(S.room_members) do
    local id, file = tostring(m.clientId or ""), trim(tostring(m.file or ""))
    had(id, file)
    if id == S.client_id then
      if file == "" then
        S.opened[id] = nil
      elseif not S.opened[id] or S.opened[id].seq == math.huge then
        S.opened[id] = { file = file, seq = seq }
      end
    elseif file ~= "" and not S.opened[id] then
      S.opened[id] = { file = file, seq = 0 }
    end
  end
end

-- Says so, once, when your film isn't the others'.
local function tell_apart(pb)
  local apart = pb.has_media and others_differ(pb)
  -- Going on to the next film, you're apart for a moment.
  S.apart_since = apart and (S.apart_since or now_mono()) or nil
  if apart and now_mono() - S.apart_since < C.APART_SECONDS then return false end
  if apart and not S.told_apart then
    append_room_log("info", "You and the others have different films open, so they aren't kept in time", "")
    show_osd("You and the others have different films open, so they aren't kept in time")
  end
  local changed = apart ~= S.told_apart
  S.told_apart = apart
  return changed
end

-- The server refused you: trying again wouldn't help until something changes.
local function turned_away(why, status)
  S.connection_state = "error"
  S.needs_password = (status == 401)
  S.last_error = friendly_http_error(why, status, "below")
  append_room_log("error", "The server turned you away", "")
  notify_user(friendly_http_error(why, status, "on the Watch Party page, or in its panel beside the video"), true)
  refresh_ui(true)
end

-- `room_gone`: the server didn't know the room any more, so this makes it anew.
local function rejoin_room_silent(my_gen, room_gone)
  if not S.active or not S.in_room or my_gen ~= S.poll_gen then return end
  local url = room_endpoint(S.active_room, "/join")
  if not url then return end
  local pb = read_local_playback()
  S.last_reported_file = pb.file
  S.last_reported_duration = pb.duration
  api_request({
    url = url,
    method = "POST",
    body = {
      clientId = S.client_id,
      name = S.cfg.name,
      file = pb.file,
      duration = pb.duration,
      ready = S.is_ready,
    },
    json = true,
  }, function(data, why, status)
    if not S.active or not S.in_room or my_gen ~= S.poll_gen then return end
    if data then
      S.reconnect_attempts = 0
      S.connection_state = "connected"
      S.last_error = ""
      S.needs_password = false
      local seq = tonumber(data.seq) or 0
      -- A new room counts from the start again.
      if room_gone or seq < S.room_seq then S.chat_seen, S.opened = {}, {} end
      S.room_seq = seq
      if type(data.members) == "table" then S.room_members = data.members end
      note_who_was_first(seq)
      take_state(data.state, true)
      if type(data.messages) == "table" then
        for i = 1, #data.messages do
          add_chat_message(data.messages[i])
        end
      end
      if S.cfg.auto_sync then apply_remote_playback(S.room_state, 0.8, true) end
      append_room_log("info", "Reconnected", "")
      refresh_ui(true)
      start_long_poll(my_gen)
    elseif status == 401 or status == 403 then
      turned_away(why, status)
    else
      S.reconnect_attempts = S.reconnect_attempts + 1
      S.connection_state = "reconnecting"
      S.last_error = friendly_http_error(why, status)
      refresh_ui(true)
      local delay = clamp(2 + S.reconnect_attempts * 2, 2, 15)
      if revlc and revlc.later then
        revlc.later(delay, function() rejoin_room_silent(my_gen, room_gone) end)
      end
    end
  end)
end

local function is_member(members)
  for i = 1, #members do
    if type(members[i]) == "table" and tostring(members[i].clientId or "") == S.client_id then return true end
  end
  return false
end

local function members_equal(a, b)
  if type(a) ~= "table" or type(b) ~= "table" then return false end
  if #a ~= #b then return false end
  for i = 1, #a do
    local x, y = a[i], b[i]
    if type(x) ~= "table" or type(y) ~= "table" then return false end
    if tostring(x.clientId or "") ~= tostring(y.clientId or "")
      or tostring(x.name or "") ~= tostring(y.name or "")
      or tostring(x.file or "") ~= tostring(y.file or "")
      or math.abs((tonumber(x.duration) or 0) - (tonumber(y.duration) or 0)) > 0.5
      or (x.ready == true) ~= (y.ready == true)
    then
      return false
    end
  end
  return true
end

start_long_poll = function(my_gen)
  if not S.active or not S.in_room or my_gen ~= S.poll_gen then return end
  local url = room_endpoint(
    S.active_room,
    "/events?since=" .. tostring(math.floor(S.room_seq or 0))
      .. "&clientId=" .. url_encode(S.client_id)
      .. "&timeout=" .. tostring(C.POLL_TIMEOUT)
  )
  if not url then return end

  api_request({
    url = url,
    method = "GET",
    json = true,
    is_long_poll = true,
  }, function(data, why, status)
    if not S.active or not S.in_room or my_gen ~= S.poll_gen then return end

    if type(data) == "table" then
      local recovered = (S.connection_state ~= "connected")
      S.reconnect_attempts = 0
      S.connection_state = "connected"
      S.last_error = ""

      local new_seq = tonumber(data.seq)
      if new_seq and new_seq >= (S.room_seq or 0) then
        S.room_seq = new_seq
      end

      local members_changed = false
      if type(data.members) == "table" then
        if not members_equal(data.members, S.room_members) then
          members_changed = true
        end
        S.room_members = data.members
      end

      if #S.room_members > 1 then S.alone = false end

      local events_dirty = handle_incoming_events(data.events)
      take_state(data.state)
      lead_the_others()

      if recovered or members_changed or events_dirty then
        refresh_ui(true)
      end

      if revlc and revlc.later then
        -- The server drops whoever it hasn't heard from for a while.
        local dropped = type(data.members) == "table" and not is_member(data.members)
        revlc.later(0.05, function()
          if not dropped then return start_long_poll(my_gen) end
          S.opened[S.client_id] = nil
          rejoin_room_silent(my_gen)
        end)
      end
      return
    end

    -- Handle errors cleanly.
    if status == 401 or status == 403 then
      turned_away(why, status)
      return
    end

    if status == 404 then
      S.connection_state = "reconnecting"
      S.last_error = "The room was closed, so you're joining it again."
      refresh_ui(true)
      if revlc and revlc.later then
        revlc.later(1.5, function() rejoin_room_silent(my_gen, true) end)
      end
      return
    end

    S.reconnect_attempts = S.reconnect_attempts + 1
    S.connection_state = "reconnecting"
    S.last_error = friendly_http_error(why, status)
    if S.reconnect_attempts == 1 or S.reconnect_attempts == 3 then
      log_msg("warn", "Long-poll interrupted (" .. S.last_error .. "), retrying...")
    end
    refresh_ui(true)

    local delay = clamp(1 + S.reconnect_attempts * 2, 1, 15)
    if revlc and revlc.later then
      revlc.later(delay, function() start_long_poll(my_gen) end)
    end
  end)
end

-- `is_new`: a room of your own, where nobody can be yet.
join_room = function(optional_room, is_new)
  if S.joining then return end
  local parsed, perr = parse_server_url(S.cfg.server_url)
  if not parsed then
    S.url_error = perr
    notify_user(perr, true)
    refresh_ui(true)
    return
  end

  local target_room = optional_room and normalize_room_code(optional_room) or normalize_room_code(S.cfg.room)
  if target_room == "" then
    S.room_error = "Type the room's code, or start a new room."
    notify_user(S.room_error, true)
    refresh_ui(true)
    return
  end

  if S.in_room then
    leave_room(true)
  end

  S.cfg.room = target_room
  save_config()
  S.url_error = ""
  S.room_error = ""
  S.chat_error = ""
  S.chat_busy = false
  S.joining = true
  S.connection_state = "connecting"
  S.last_error = ""
  S.poll_gen = S.poll_gen + 1
  local my_gen = S.poll_gen
  -- The room is about this window from now on, whichever is in front.
  if revlc.stay then revlc.stay(true) end
  refresh_ui(true)

  local pb = read_local_playback()
  record_local_observation(pb)
  S.opening = false
  S.last_reported_file = pb.file
  S.last_reported_duration = pb.duration
  S.is_ready = false

  local url = room_endpoint(target_room, "/join")
  api_request({
    url = url,
    method = "POST",
    body = {
      clientId = S.client_id,
      name = S.cfg.name,
      file = pb.file,
      duration = pb.duration,
      ready = false,
    },
    json = true,
  }, function(data, why, status)
    if not S.active or my_gen ~= S.poll_gen then return end
    S.joining = false

    if type(data) ~= "table" then
      if revlc.stay then revlc.stay(false) end
      S.connection_state = "error"
      S.last_error = friendly_http_error(why, status)
      notify_user("You couldn't join. " .. S.last_error, true)
      refresh_ui(true)
      return
    end

    S.in_room = true
    S.active_room = target_room
    S.connection_state = "connected"
    S.last_error = ""
    S.reconnect_attempts = 0
    S.needs_password = false
    S.room_seq = tonumber(data.seq) or 0
    S.room_members = type(data.members) == "table" and data.members or {}
    S.alone = not is_new and #S.room_members <= 1
    S.room_state = nil
    S.seen_state = ""
    S.room_behind = false
    S.told_apart = false
    S.apart_since = nil
    S.opened, S.had = {}, {}
    note_who_was_first(S.room_seq)
    take_state(data.state, true)
    S.chat = {}
    S.chat_seen = {}
    S.room_log = {}

    if type(data.messages) == "table" then
      for i = 1, #data.messages do
        add_chat_message(data.messages[i])
      end
    end

    append_room_log("join", "You joined " .. target_room, "")
    show_osd("Joined " .. target_room)

    -- Initial playback alignment:
    local cur_pb = read_local_playback()
    record_local_observation(cur_pb)
    if cur_pb.has_media then
      local alone = #S.room_members <= 1
      if can_follow(S.room_state, cur_pb, C.ENDING_SECONDS) and not (alone and S.room_state.updatedBy == S.client_id) then
        apply_remote_playback(S.room_state, 0.6, true)
        append_room_log("sync", "Caught up with the room at " .. format_duration(compute_room_position(S.room_state)), "")
      elseif alone then
        tell_room("sync", cur_pb)
      end
    end

    refresh_ui(true)
    start_long_poll(my_gen)
    schedule_heartbeat()
  end)
end

leave_room = function(silent)
  local prev_room = S.active_room
  local was_in_room = S.in_room

  S.poll_gen = S.poll_gen + 1
  S.heartbeat_gen = S.heartbeat_gen + 1
  S.input_sync_gen = S.input_sync_gen + 1
  S.in_room = false
  S.joining = false
  S.active_room = ""
  S.connection_state = "idle"
  S.last_error = ""
  S.needs_password = false
  S.alone = false
  S.reconnect_attempts = 0
  S.room_seq = 0
  S.room_state = nil
  S.room_members = {}
  S.chat = {}
  S.chat_seen = {}
  S.chat_busy = false
  S.is_ready = false

  if S.panel then
    pcall(function() S.panel:hide() end)
  end

  if was_in_room and prev_room ~= "" then
    local url = room_endpoint(prev_room, "/leave")
    if url then
      api_request({
        url = url,
        method = "POST",
        body = { clientId = S.client_id },
        json = true,
      }, function() end)
    end
    if not silent then
      notify_user("You left " .. prev_room .. ".")
    end
  end

  -- What's in front can be another film.
  if revlc.stay then
    revlc.stay(false)
    record_local_observation(read_local_playback())
  end
  if not silent then
    refresh_ui(true)
  end
end

--------------------------------------------------------------------------------
-- User Actions & Periodic Drift / Seek Heartbeat
--------------------------------------------------------------------------------

local function broadcast_sync_to_me()
  if not S.in_room then return end
  local pb = read_local_playback()
  if not pb.has_media then
    notify_user("Open your copy of the film first.", true)
    return
  end
  if others_differ(pb) then
    notify_user("The others have another film open, so they can't be taken to where you are.", true)
    return
  end
  record_local_observation(pb)
  local t_str = format_duration(pb.time)
  tell_room("sync", pb, function(ok, err)
    if ok then
      append_room_log("sync", "You took everyone to " .. t_str, "")
      show_osd("Everyone is at " .. t_str .. " now")
      refresh_ui(true)
    elseif err then
      notify_user("The others weren't synced. " .. err, true)
    end
  end)
end

local function toggle_ready()
  if not S.in_room then return end
  S.is_ready = not S.is_ready
  -- Update local copy of our member entry immediately for responsive UI.
  for i = 1, #S.room_members do
    if S.room_members[i].clientId == S.client_id then
      S.room_members[i].ready = S.is_ready
      break
    end
  end
  refresh_ui(true)
  send_event({
    type = "ready",
    ready = S.is_ready,
  }, function(ok, err)
    if ok then
      append_room_log("ready", S.is_ready and "You are ready" or "You are not ready", "")
      refresh_ui(true)
    elseif err then
      notify_user("The others weren't told. " .. err, true)
    end
  end)
end

local function send_chat_message(raw_text)
  if not S.in_room then return end
  local text = trim(raw_text)
  if text == "" then
    S.chat_error = "Type a message first."
    refresh_ui(true)
    return
  end
  text = shorten(text, C.MAX_CHAT_LEN)
  S.chat_error = ""
  -- The form empties once this is over.
  S.chat_busy = true
  refresh_ui(true)
  send_event({
    type = "chat",
    text = text,
  }, function(data, err)
    S.chat_busy = false
    if data then
      add_chat_message({
        seq = data.seq,
        clientId = S.client_id,
        name = S.cfg.name,
        text = text,
        at = (os and os.time) and os.time() or 0,
      })
      refresh_ui(true)
    else
      S.chat_error = "That wasn't sent. " .. tostring(err)
      refresh_ui(true)
    end
  end)
end

local function report_file_if_changed(pb)
  if not S.in_room then return false end
  local file_changed = (pb.file ~= S.last_reported_file)
  local dur_changed = (pb.file ~= "" and pb.duration > 0 and math.abs(pb.duration - S.last_reported_duration) > 2.0)
  if not file_changed and not dur_changed then
    return false
  end
  if file_changed then
    -- Its place among the others' is known once the server has counted it.
    S.opened[S.client_id] = pb.file ~= "" and { file = pb.file, seq = math.huge } or nil
    -- Going on to the next one while the last one ends: the room is there still.
    local st, before = S.room_state, S.had[S.client_id]
    if pb.file ~= "" and before and not before[pb.file] and st and (st.length or 0) > 0 and compute_room_position(st) > st.length * 0.9 then
      S.room_state, S.room_behind = nil, true
    end
    had(S.client_id, pb.file)
  end
  S.last_reported_file = pb.file
  S.last_reported_duration = pb.duration
  for i = 1, #S.room_members do
    if S.room_members[i].clientId == S.client_id then
      S.room_members[i].file = pb.file
      S.room_members[i].duration = pb.duration
      break
    end
  end
  send_event({
    type = "file",
    file = pb.file,
    duration = pb.duration,
  })
  return true
end

-- Tells the room if you set another speed or jumped, which ReVLC doesn't say by itself.
local function tell_changes(pb)
  -- Another film is somewhere else without anyone having jumped, and one that
  -- was just opened goes to where you stopped, at the speed you had.
  if not pb.has_media or S.opening then return false end
  if just_opened(pb) then return false end

  local kind, what
  local dt = math.max(0, now_mono() - S.last_obs_mono)
  if math.abs(pb.rate - S.last_obs_rate) > 0.04 then
    kind, what = "rate", "You set the speed to " .. format_speed(pb.rate)
  elseif pb.playing == S.last_obs_playing and dt < 15.0 then
    local expected = S.last_obs_time + (pb.playing and dt * S.last_obs_rate or 0)
    if math.abs(pb.time - expected) > C.LOCAL_SEEK_THRESHOLD then
      kind, what = "seek", "You jumped to " .. format_duration(pb.time)
    end
  end
  if not kind then return false end
  tell_room(kind, pb)
  append_room_log(kind, what, "")
  record_local_observation(pb)
  refresh_ui(true)
  return true
end

local function heartbeat_tick(my_gen)
  if not S.active or not S.in_room or my_gen ~= S.heartbeat_gen then return end

  local pb = read_local_playback()
  if just_opened(pb) then
    input_changed()
    return schedule_heartbeat()
  end
  local now = now_mono()
  local file_updated = report_file_if_changed(pb)
  if tell_apart(pb) then file_updated = true end
  if file_updated then refresh_ui(true) end

  -- What someone else just did is still settling. What you do meanwhile is
  -- told right after, so the last observation stays as it is.
  if now < S.suppress_until and pb.uri == S.last_obs_uri and not S.opening then
    return schedule_heartbeat(S.suppress_until - now + 0.1)
  end

  if not tell_changes(pb) then
    if S.cfg.auto_sync and pb.playing and now >= S.suppress_until and can_follow(S.room_state, pb, C.ENDING_SECONDS) and S.room_state.playing then
      local target = compute_room_position(S.room_state)
      local drift = math.abs(pb.time - target)
      if drift > C.DRIFT_THRESHOLD then
        log_msg("dbg", string.format("Drift %.2fs detected (local=%.2f, room=%.2f); re-syncing", drift, pb.time, target))
        apply_remote_playback(S.room_state, C.DRIFT_THRESHOLD, false)
        append_room_log("sync", "Caught up " .. string.format("%.1f", drift) .. " seconds", "")
        return schedule_heartbeat()
      end
    end
    record_local_observation(pb)
  end
  schedule_heartbeat()
end

schedule_heartbeat = function(seconds)
  if not S.active or not S.in_room then return end
  S.heartbeat_gen = S.heartbeat_gen + 1
  local my_gen = S.heartbeat_gen
  if revlc and revlc.later then
    revlc.later(seconds or C.HEARTBEAT_SECONDS, function()
      heartbeat_tick(my_gen)
    end)
  end
end

--------------------------------------------------------------------------------
-- UI Helpers & Builders (Strictly conforms to src-tauri/src/extensions/ui.rs)
--------------------------------------------------------------------------------

local function playback_summary()
  local pb = read_local_playback()
  local st = S.room_state
  local open = false
  for _, m in ipairs(S.room_members) do
    if trim(tostring(m.file or "")) ~= "" then open = true end
  end
  if not open then return "Nothing is playing yet" end
  -- Your own film, where the room has nothing to say about it.
  if pb.has_media and not can_follow(st, pb, 0) then st = pb end
  if type(st) ~= "table" or (st ~= pb and (tonumber(st.updatedAt) or 0) <= 0) then
    return "Nothing is playing yet"
  end
  local rate = tonumber(st.rate) or 1.0
  -- Without the time while it plays, which would stand still here.
  return (st.playing and "Playing" or "Paused · " .. format_duration(st.time))
    .. (math.abs(rate - 1.0) > 0.03 and " · " .. format_speed(rate) or "")
end

local function build_member_items(match)
  local items = {}
  local list = type(S.room_members) == "table" and S.room_members or {}
  local _, own = film_of(S.client_id)
  local pb = read_local_playback()
  for i = 1, #list do
    local m = list[i]
    local is_me = (tostring(m.clientId or "") == S.client_id)
    local mname = trim(tostring(m.name or "Viewer"))
    if mname == "" then mname = "Viewer" end
    local fname = trim(tostring(m.file or ""))
    local dur = tonumber(m.duration) or 0
    local sub_text = "No film open"
    if fname ~= "" then
      sub_text = fname .. (dur > 0 and (" · " .. format_duration(dur)) or "")
    end
    local has_mismatch = match.mismatches[tostring(m.clientId or i)] == true
    local icon = m.ready and "check" or "film"
    if has_mismatch then icon = "warning" end
    local other = not is_me and pb.has_media and other_film(tostring(m.clientId or ""), m.file, dur, pb)

    items[#items + 1] = {
      icon = icon,
      title = mname .. (is_me and " (you)" or ""),
      sub = sub_text,
      status = has_mismatch and (lengths_differ(dur, own) and "Different length from yours, so not synced" or "Not the same length as yours")
        or (other and "Watching a different video, so not synced") or "",
      bad = has_mismatch or other,
      ["end"] = m.ready and "Ready" or "Not ready",
    }
  end
  if #items == 0 then
    items[1] = {
      icon = "info",
      title = "Nobody yet",
      dim = true,
    }
  end
  return items
end

-- The chat, newest first, or that there's none yet.
local function build_chat_block(id, limit)
  if #S.chat == 0 then
    return { id = id, kind = "note", text = "No messages yet." }
  end
  local items = {}
  for i = 1, math.min(#S.chat, limit) do
    local msg = S.chat[i]
    items[i] = {
      title = msg.name .. ((msg.clientId == S.client_id) and " (you)" or ""),
      text = msg.text,
      ["end"] = format_clock_time(msg.at),
    }
  end
  return { id = id, kind = "list", look = "rows", label = "Chat", items = items }
end

-- The server and whether it answers.
local function build_server_item(button)
  local parsed = parse_server_url(S.cfg.server_url)
  local open = parsed and parsed.scheme == "http" and not is_local_host(parsed.host)
  local failed = S.test_banner ~= nil and S.test_banner.is_error
  local sub = "Your Watch Party server"
  if S.test_busy then
    sub = "Checking that it answers…"
  elseif open then
    sub = "Its address isn't encrypted (http://), so others on your network could read what you send. Ask for an https:// address."
  elseif S.test_banner and not failed then
    sub = "It answers"
  end
  return {
    icon = failed and "warning" or "server",
    title = safe_display_url(S.cfg.server_url),
    sub = not failed and sub or "",
    status = failed and S.test_banner.text or "",
    bad = failed,
    busy = S.test_busy == true,
    buttons = button and { button } or (failed and { { title = "Try again", pressed = test_server_connection } } or nil),
  }
end

local function build_preferences_items()
  local function option(icon, title, sub, key)
    return {
      icon = icon,
      title = title,
      sub = sub,
      switch = {
        on = S.cfg[key] == true,
        tip = title,
        changed = function(on)
          S.cfg[key] = (on == true)
          save_config()
          refresh_ui(true)
        end,
      },
    }
  end
  return {
    option("sync", "Catch up by itself", "Jumps to where the others are when you're 1.5 seconds off", "auto_sync"),
    option("tv", "Say what the others do", "Shows over the video when someone plays, pauses, jumps or writes", "show_osd"),
    option("pause", "Pause when someone leaves", "Also when their connection drops", "pause_on_disconnect"),
  }
end

-- A form keeps what was typed for as long as it has the same id.
local function form_id(id)
  return id .. "_" .. tostring(S.saved_forms[id] or 0)
end

local function empty_form(id)
  S.saved_forms[id] = (S.saved_forms[id] or 0) + 1
end

local function try_again()
  S.connection_state = "reconnecting"
  S.reconnect_attempts = 0
  refresh_ui(true)
  rejoin_room_silent(S.poll_gen)
end

-- What was wrong with the server before its address or password changed is no longer known.
local function check_changed_server()
  if not S.in_room then S.last_error = "" end
  S.test_banner = nil
  save_config()
  refresh_ui(true)
  test_server_connection()
  if S.in_room and S.connection_state == "error" then try_again() end
end

local function on_save_server_url(raw)
  local parsed, perr = parse_server_url(raw)
  if not parsed then
    S.url_error = perr
    refresh_ui(true)
    return
  end
  S.cfg.server_url = parsed.base_url
  S.url_error = ""
  empty_form("settings_url_form")
  check_changed_server()
end

local function on_save_name(raw)
  local clean = trim(raw)
  if clean == "" then
    S.name_error = "Type a name first."
    refresh_ui(true)
    return
  end
  clean = shorten(clean, C.MAX_NAME_LEN)
  S.cfg.name = clean
  S.name_error = ""
  empty_form("settings_name_form")
  save_config()
  notify_user("The others now see you as " .. clean .. ".")
  refresh_ui(true)
end

local function on_save_token(raw)
  local clean = trim(raw)
  S.cfg.token = clean
  empty_form("settings_token_form")
  notify_user(clean == "" and "Password forgotten" or "Password saved")
  check_changed_server()
end

-- A new room with a code of its own, for others to join.
local function on_start_room()
  join_room(generate_room_code(), true)
end

local function open_settings_view()
  if not S.page then return end
  local view_obj
  local function build_settings()
    local blocks = {}
    blocks[#blocks + 1] = { id = "settings_server_heading", kind = "heading", text = "Server", small = true }
    blocks[#blocks + 1] = {
      id = "settings_server",
      kind = "list",
      look = "rows",
      label = "Server",
      items = { build_server_item({ title = S.test_busy and "Checking…" or "Check it", disabled = S.test_busy, pressed = test_server_connection }) },
    }
    blocks[#blocks + 1] = {
      id = form_id("settings_url_form"),
      kind = "form",
      label = "Use another server",
      placeholder = "https://party.example.com",
      button = "Save",
      error = S.url_error,
      submit = on_save_server_url,
    }
    blocks[#blocks + 1] = {
      id = form_id("settings_token_form"),
      kind = "form",
      label = (S.cfg.token ~= "") and "Change its password" or "Its password, if it has one",
      placeholder = "Password",
      button = "Save",
      secret = true,
      submit = on_save_token,
    }
    if S.cfg.token ~= "" then
      blocks[#blocks + 1] = {
        id = "settings_token",
        kind = "note",
        text = "A password is saved, in a file only you can read.",
        button = { title = "Forget it", pressed = function() on_save_token("") end },
      }
    end

    blocks[#blocks + 1] = { id = "settings_you_heading", kind = "heading", text = "You", small = true }
    blocks[#blocks + 1] = {
      id = form_id("settings_name_form"),
      kind = "form",
      label = "Your name, as the others see it",
      placeholder = S.cfg.name,
      button = "Save",
      error = S.name_error,
      submit = on_save_name,
    }

    blocks[#blocks + 1] = { id = "settings_prefs_heading", kind = "heading", text = "While you watch", small = true }
    blocks[#blocks + 1] = {
      id = "settings_prefs_list",
      kind = "list",
      look = "rows",
      label = "While you watch",
      items = build_preferences_items(),
    }

    return {
      back = "Watch Party",
      blocks = blocks,
    }
  end

  view_obj = S.page:push(build_settings())
  S.settings_view = {
    view = view_obj,
    build = build_settings,
  }
end

local function build_setup_view()
  return {
    blocks = {
      {
        id = "setup_empty",
        kind = "empty",
        icon = "sync",
        title = "Watch together, wherever you are",
        text = "Everyone plays their own copy of the film, and a small server that one of you runs keeps you in time. Paste its address, which whoever runs it can send you.",
        form = {
          label = "Server address",
          placeholder = "https://party.example.com",
          button = "Next",
          error = S.url_error,
          submit = on_save_server_url,
        },
        button = {
          title = "How to set up a server",
          icon = "external",
          tip = "Opens the guide in your browser",
          pressed = function() revlc.browse(C.SERVER_GUIDE) end,
        },
      },
    },
  }
end

local function build_lobby_view()
  local pb = read_local_playback()
  local blocks = {}

  if S.joining then
    blocks[#blocks + 1] = {
      id = "lobby_joining",
      kind = "note",
      text = "Joining " .. S.cfg.room .. "…",
      busy = true,
    }
  elseif S.last_error ~= "" then
    blocks[#blocks + 1] = {
      id = "lobby_error",
      kind = "note",
      text = "You couldn't join " .. S.cfg.room .. ". " .. S.last_error,
      error = true,
    }
  end

  local ways = {
    {
      icon = "plus",
      title = "Start a new room",
      sub = "You get a code to send to your friends",
      buttons = { { title = "Start", tip = "Start a new room", disabled = S.joining, pressed = on_start_room } },
    },
  }
  if S.cfg.room ~= "" then
    ways[2] = {
      icon = "history",
      title = "Go back to " .. S.cfg.room,
      sub = "The last room you were in",
      buttons = { { title = "Rejoin", tip = "Rejoin " .. S.cfg.room, disabled = S.joining, pressed = function() join_room(S.cfg.room) end } },
    }
  end
  blocks[#blocks + 1] = {
    id = "lobby_room_form",
    kind = "form",
    label = "Room code from a friend",
    placeholder = "movie-night-42",
    button = "Join",
    busy = S.joining == true,
    error = S.room_error,
    submit = function(code) join_room(code) end,
  }
  blocks[#blocks + 1] = { id = "lobby_ways", kind = "list", look = "rows", label = "Rooms", items = ways }

  blocks[#blocks + 1] = { id = "lobby_heading", kind = "heading", text = "Before you join", small = true }
  blocks[#blocks + 1] = {
    id = "lobby_summary",
    kind = "list",
    look = "rows",
    label = "Before you join",
    items = {
      build_server_item(nil),
      { icon = "users", title = S.cfg.name, sub = "How the others see you" },
      {
        icon = "film",
        title = pb.has_media and pb.file or "No film open yet",
        sub = pb.has_media and "The others see its name and length, never the film itself" or "Open your copy once you're in the room",
        ["end"] = (pb.has_media and pb.duration > 0) and format_duration(pb.duration) or "",
      },
    },
  }

  if S.test_banner and S.test_banner.needs_password then
    blocks[#blocks + 1] = { id = "lobby_password", kind = "form", label = "Server password", placeholder = "Password", button = "Save", secret = true, submit = on_save_token }
  end

  return {
    buttons = { { title = "Settings", icon = "settings", tip = "Server, your name and more", pressed = open_settings_view } },
    blocks = blocks,
  }
end

-- What's wrong with the connection, if anything, and that nobody else is here.
local function connection_blocks(id)
  if S.connection_state == "reconnecting" then
    return { { id = id, kind = "note", text = "Reconnecting… " .. S.last_error, busy = true } }
  elseif S.connection_state == "error" and S.last_error ~= "" then
    local blocks = {
      { id = id, kind = "note", text = S.last_error, error = true, button = { title = "Try again", icon = "refresh", pressed = try_again } },
    }
    if S.needs_password then
      blocks[2] = { id = id .. "_password", kind = "form", label = "Server password", placeholder = "Password", button = "Save", secret = true, submit = on_save_token }
    end
    return blocks
  elseif S.alone and #S.room_members <= 1 then
    return { { id = id .. "_alone", kind = "note", text = "You're the only one here. Check the code if your friends are already in." } }
  end
  return {}
end

-- The room, the film and whether you're ready: the same on the page and in the panel.
local function build_room_items(match)
  return {
    {
      icon = "sync",
      title = S.active_room,
      sub = "Send this code to your friends",
      buttons = { { title = "Copy code", copy = S.active_room } },
    },
    {
      icon = (match.status == "mismatch") and "warning" or "film",
      title = S.last_reported_file ~= "" and S.last_reported_file or "No film open",
      sub = (match.status ~= "mismatch") and match.summary or "",
      status = (match.status == "mismatch") and match.summary or "",
      bad = (match.status == "mismatch"),
      ["end"] = (S.last_reported_file ~= "" and S.last_reported_duration > 0) and format_duration(S.last_reported_duration) or "",
    },
    {
      icon = "check",
      title = "I'm ready",
      sub = "Tells the others you can start",
      switch = { on = S.is_ready == true, tip = "I'm ready", changed = toggle_ready },
    },
  }
end

local function build_room_view()
  local pb = read_local_playback()
  local match = analyze_file_match(S.room_members)
  local blocks = connection_blocks("room_conn_note")

  blocks[#blocks + 1] = { id = "room_state_heading", kind = "heading", text = playback_summary() }
  blocks[#blocks + 1] = {
    id = "room_overview",
    kind = "list",
    look = "rows",
    label = "This room",
    items = build_room_items(match),
  }

  blocks[#blocks + 1] = {
    id = "room_members_heading",
    kind = "heading",
    text = "In the room (" .. tostring(#S.room_members) .. ")",
    small = true,
  }
  blocks[#blocks + 1] = {
    id = "room_members_list",
    kind = "list",
    look = "rows",
    label = "In the room",
    items = build_member_items(match),
  }

  blocks[#blocks + 1] = { id = "room_chat_heading", kind = "heading", text = "Chat", small = true }
  blocks[#blocks + 1] = {
    id = "room_chat_form",
    kind = "form",
    placeholder = "Message everyone",
    button = "Send",
    busy = S.chat_busy,
    error = S.chat_error,
    submit = send_chat_message,
  }
  blocks[#blocks + 1] = build_chat_block("room_chat_list", 15)

  blocks[#blocks + 1] = { id = "room_prefs_heading", kind = "heading", text = "While you watch", small = true }
  blocks[#blocks + 1] = {
    id = "room_prefs_list",
    kind = "list",
    look = "rows",
    label = "While you watch",
    items = build_preferences_items(),
  }

  if #S.room_log > 0 then
    local log_items = {}
    for i = 1, math.min(#S.room_log, 12) do
      local entry = S.room_log[i]
      local icon = "activity"
      if entry.kind == "play" then icon = "play"
      elseif entry.kind == "pause" then icon = "pause"
      elseif entry.kind == "sync" or entry.kind == "seek" then icon = "sync"
      elseif entry.kind == "join" or entry.kind == "ready" then icon = "check"
      elseif entry.kind == "leave" then icon = "info"
      elseif entry.kind == "error" then icon = "warning" end
      log_items[i] = {
        icon = icon,
        title = entry.summary,
        sub = entry.detail,
        ["end"] = format_clock_time(entry.at),
      }
    end
    blocks[#blocks + 1] = {
      id = "room_log_heading",
      kind = "heading",
      text = "What happened",
      small = true,
      button = {
        title = "Clear",
        pressed = function()
          S.room_log = {}
          refresh_ui(true)
        end,
      },
    }
    blocks[#blocks + 1] = { id = "room_log_list", kind = "list", look = "rows", label = "What happened", items = log_items }
  end

  return {
    buttons = {
      {
        title = "Sync everyone to me",
        icon = "sync",
        tip = "Takes everyone to where you are in the film",
        disabled = not pb.has_media,
        pressed = broadcast_sync_to_me,
      },
      { title = "Settings", icon = "settings", tip = "Server, your name and more", pressed = open_settings_view },
      { title = "Leave", tip = "Leave this room", pressed = function() leave_room(false) end },
    },
    blocks = blocks,
  }
end

local function build_main_view()
  if S.in_room then
    return build_room_view()
  end
  if not S.cfg or S.cfg.server_url == "" then
    return build_setup_view()
  end
  return build_lobby_view()
end

local function build_panel_view()
  local pb = read_local_playback()
  local match = analyze_file_match(S.room_members)
  local blocks = connection_blocks("panel_conn")

  blocks[#blocks + 1] = {
    id = "panel_room",
    kind = "list",
    look = "rows",
    label = "This room",
    items = build_room_items(match),
  }
  blocks[#blocks + 1] = {
    id = "panel_members_heading",
    kind = "heading",
    text = "In the room (" .. tostring(#S.room_members) .. ")",
    small = true,
    button = { title = "Leave", tip = "Leave this room", pressed = function() leave_room(false) end },
  }
  blocks[#blocks + 1] = {
    id = "panel_members",
    kind = "list",
    look = "rows",
    label = "In the room",
    items = build_member_items(match),
  }

  blocks[#blocks + 1] = { id = "panel_chat_heading", kind = "heading", text = "Chat", small = true }
  blocks[#blocks + 1] = {
    id = "panel_chat_form",
    kind = "form",
    placeholder = "Message everyone",
    button = "Send",
    busy = S.chat_busy,
    error = S.chat_error,
    submit = send_chat_message,
  }
  blocks[#blocks + 1] = build_chat_block("panel_chat_list", 20)

  return {
    subtitle = playback_summary(),
    buttons = {
      {
        title = "Sync everyone to me",
        icon = "sync",
        tip = "Takes everyone to where you are in the film",
        disabled = not pb.has_media,
        pressed = broadcast_sync_to_me,
      },
    },
    blocks = blocks,
  }
end

refresh_ui = function(update_panel)
  if not S.active then return end

  if S.main_view and S.main_view:is_open() then
    pcall(function() S.main_view:show(build_main_view()) end)
  end

  if S.settings_view and S.settings_view.view and S.settings_view.view:is_open() then
    pcall(function() S.settings_view.view:show(S.settings_view.build()) end)
  else
    S.settings_view = nil
  end

  if S.panel then
    if S.in_room then
      if update_panel ~= false then
        pcall(function() S.panel:show(build_panel_view()) end)
      end
    else
      pcall(function() S.panel:hide() end)
    end
  end
end

--------------------------------------------------------------------------------
-- VLC Extension Lifecycle & Playback Hooks
--------------------------------------------------------------------------------

function activate()
  S.active = true
  -- Seed Lua PRNG using time, pid, and monotonic clock.
  local seed = 0
  if os and os.time then seed = seed + os.time() end
  if revlc and revlc.pid then
    local ok, p = pcall(revlc.pid)
    if ok and type(p) == "number" then seed = seed + p * 7919 end
  end
  if vlc and vlc.misc and vlc.misc.mdate then
    local ok, m = pcall(vlc.misc.mdate)
    if ok and type(m) == "number" then seed = seed + math.floor(m % 1000000) end
  end
  math.randomseed(seed)
  math.random()
  math.random()

  S.cfg = load_config()
  S.client_id = S.cfg.client_id
  save_config()

  local pb = read_local_playback()
  record_local_observation(pb)

  if revlc and revlc.page then
    S.page = revlc.page({
      title = "Watch Party",
      icon = "sync",
      opened = function()
        if not S.active then return end
        S.settings_view = nil
        S.main_view = S.page:reset(build_main_view())
      end,
    })
  end

  if revlc and revlc.panel then
    S.panel = revlc.panel({
      title = "Watch Party",
      icon = "sync",
      tip = "Watch Party room",
      opened = function()
        if not S.active or not S.in_room then return end
        pcall(function() S.panel:show(build_panel_view()) end)
      end,
    })
  end

  log_msg("info", "Watch Party is on.")
end

function deactivate()
  if S.in_room then
    leave_room(true)
  end
  S.active = false
  S.poll_gen = S.poll_gen + 1
  S.heartbeat_gen = S.heartbeat_gen + 1
  S.input_sync_gen = S.input_sync_gen + 1
  if S.panel then
    pcall(function() S.panel:hide() end)
    S.panel = nil
  end
  if S.page then
    pcall(function() S.page:remove() end)
    S.page = nil
  end
  S.main_view = nil
  S.settings_view = nil
  log_msg("info", "Watch Party is off.")
end

function close()
  -- Dialog close hook (unused; UI lives in sidebar page and player panel).
end

-- Takes a film that was just opened to where the room is, once its length is known.
local function catch_up(tries)
  if not (revlc and revlc.later) then return end
  tries = tries or 5
  S.input_sync_gen = S.input_sync_gen + 1
  local my_sync = S.input_sync_gen
  revlc.later(0.6, function()
    if not S.active or not S.in_room or my_sync ~= S.input_sync_gen then return end
    local pb = read_local_playback()
    if not pb.has_media then return end
    if report_file_if_changed(pb) then refresh_ui(true) end
    if pb.duration <= 0 and tries > 1 then return catch_up(tries - 1) end
    if not S.cfg.auto_sync or not can_follow(S.room_state, pb, C.ENDING_SECONDS) then return end
    apply_remote_playback(S.room_state, 0.6, true)
    local t_str = format_duration(compute_room_position(S.room_state))
    append_room_log("sync", "Caught up with the room at " .. t_str, "")
    show_osd("Caught up with the room (" .. t_str .. ")")
    refresh_ui(true)
  end)
end

-- From here on, a jump or another speed is the user's.
local function opened()
  if not (revlc and revlc.later) then return end
  S.opening_gen = S.opening_gen + 1
  local my_opening = S.opening_gen
  revlc.later(C.OPENING_SECONDS, function()
    if not S.active or my_opening ~= S.opening_gen then return end
    local pb = read_local_playback()
    if just_opened(pb) then return input_changed() end
    S.opening = false
    record_local_observation(pb)
    if S.in_room then lead_the_others() end
  end)
end

function input_changed()
  if not S.active then return end
  local pb = read_local_playback()
  -- Where ReVLC keeps this to one window, it's always a film that was opened,
  -- also the same one again, and not another window that's in front.
  local opens = pb.has_media and (not S.last_obs_has_media or revlc.stay ~= nil)
  if opens or pb.uri ~= S.last_obs_uri then S.opening = pb.has_media end
  record_local_observation(pb)

  if not S.in_room then
    if S.main_view and S.main_view:is_open() then
      refresh_ui(false)
    end
    return
  end

  report_file_if_changed(pb)
  refresh_ui(true)
  if S.opening then opened() end

  if opens then
    -- Nothing it does while it opens is the user's, so that 0:00 doesn't pull
    -- the room before this has caught up with it.
    S.suppress_until = now_mono() + C.OPENING_SECONDS
    S.expected_remote_playing = nil
    catch_up()
  end
end

function meta_changed()
  if not S.active or not S.in_room then return end
  local pb = read_local_playback()
  if report_file_if_changed(pb) then
    refresh_ui(true)
  end
end

function playing_changed(status)
  if not S.active then return end
  local pb = read_local_playback()
  local now = now_mono()

  if not S.in_room then
    record_local_observation(pb)
    return
  end

  -- It opens, stopped or failed: what was open is gone, though something may
  -- be open again by now, such as the same film.
  if status == 1 or status == 4 or status == 5 then S.last_obs_has_media = false end
  if not pb.has_media then
    record_local_observation(pb)
    report_file_if_changed(pb)
    refresh_ui(true)
    return
  end
  if just_opened(pb) then return input_changed() end

  if now < S.suppress_until then
    -- Only suppress the echo matching the remote state we just applied; if the user
    -- deliberately toggled to the opposite play state right after, let it broadcast.
    if S.expected_remote_playing == nil then return record_local_observation(pb) end
    if pb.playing == S.expected_remote_playing then
      S.last_obs_playing = pb.playing
      -- The speed can only be the user's: the one that was applied is known.
      if pb.has_media and math.abs(pb.rate - S.last_obs_rate) > 0.04 then tell_changes(pb) end
      return
    end
    S.suppress_until = 0
    S.expected_remote_playing = nil
  end

  if pb.playing ~= S.last_obs_playing then
    local ev_type = pb.playing and "play" or "pause"
    local t_str = format_duration(pb.time)
    tell_room(ev_type, pb)
    append_room_log(ev_type, (pb.playing and "You resumed at " or "You paused at ") .. t_str, "")
    record_local_observation(pb)
    refresh_ui(true)
    return
  end

  -- Such as another speed, said at once where ReVLC tells add-ons about it.
  if not tell_changes(pb) then record_local_observation(pb) end
end
