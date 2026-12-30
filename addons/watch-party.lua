-- Watch Party add-on for ReVLC
-- Synchronizes local movie playback across friends in the same room via a
-- custom user-provided HTTP long-poll server. Strictly Lua 5.1 compatible.

function descriptor()
  return {
    title = "Watch Party",
    version = "1.0.0",
    author = "ReVLC",
    shortdesc = "Watch local movies together in sync",
    description = "Watch local movies together with friends in real time using your own Watch Party server. Syncs play, pause, seek, playback speed, ready checks, file duration verification, and live room chat right beside the video.",
    capabilities = { "input-listener", "playing-listener", "meta-listener" },
  }
end

--------------------------------------------------------------------------------
-- Constants
--------------------------------------------------------------------------------

local C = {
  POLL_TIMEOUT = 25,
  HEARTBEAT_SECONDS = 3.0,
  DRIFT_THRESHOLD = 1.5,
  LOCAL_SEEK_THRESHOLD = 3.5,
  REMOTE_SEEK_THRESHOLD = 0.75,
  ECHO_SUPPRESS_SECONDS = 1.8,
  DURATION_MISMATCH_SECONDS = 3.0,
  MAX_CHAT_MESSAGES = 50,
  MAX_ROOM_LOG = 30,
  MAX_ROOM_NAME_LEN = 64,
  MAX_NAME_LEN = 40,
  MAX_CHAT_LEN = 500,
  WORDS_A = {
    "amber", "cedar", "cinema", "cobalt", "comet", "coral", "crimson", "dusk",
    "ember", "frost", "harbor", "indigo", "lantern", "lunar", "maple", "midnight",
    "nebula", "nova", "onyx", "orchid", "prism", "quartz", "silver", "velvet",
  },
  WORDS_B = {
    "beacon", "fox", "frame", "horizon", "lounge", "meadow", "owl", "reel",
    "river", "screen", "signal", "spark", "stage", "star", "studio", "theater",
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
  reconnect_attempts = 0,
  poll_gen = 0,
  heartbeat_gen = 0,
  input_sync_gen = 0,

  -- Room data from server
  room_seq = 0,
  room_state = nil, -- { playing, time, rate, updatedAt, updatedBy, updatedByName }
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
  last_reported_file = "",
  last_reported_duration = 0,

  -- UI transient banners & form errors
  url_error = "",
  room_error = "",
  name_error = "",
  token_error = "",
  chat_error = "",
  test_busy = false,
  test_banner = nil, -- { text = "...", is_error = bool }
  settings_notice = nil, -- { text = "...", is_error = bool }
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
    return nil, "Server URL cannot be empty."
  end
  local scheme, rest = string.match(url, "^([Hh][Tt][Tt][Pp][Ss]?)://(.+)$")
  if not scheme then
    return nil, "URL must start with http:// or https://"
  end
  scheme = string.lower(scheme)
  local slash_pos = string.find(rest, "/", 1, true)
  local authority = slash_pos and string.sub(rest, 1, slash_pos - 1) or rest
  local path = slash_pos and string.sub(rest, slash_pos) or ""
  local at_pos = string.find(authority, "@", 1, true)
  if at_pos then
    return nil, "Do not embed credentials in the URL. Use the Room Secret field instead."
  end
  if authority == "" or string.find(authority, "%s") then
    return nil, "Server URL has an invalid host."
  end
  local host = string.match(authority, "^%[([^%]]+)%]") or string.match(authority, "^([^:]+)") or ""
  if host == "" then
    return nil, "Server URL is missing a hostname."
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
  if #candidate > 200 then
    candidate = string.sub(candidate, 1, 200)
  end
  return candidate
end

local function format_duration(seconds)
  local s = math.floor((tonumber(seconds) or 0) + 0.5)
  if s < 0 then s = 0 end
  local hrs = math.floor(s / 3600)
  local mins = math.floor((s % 3600) / 60)
  local secs = s % 60
  if hrs > 0 then
    return string.format("%d:%02d:%02d", hrs, mins, secs)
  end
  return string.format("%02d:%02d", mins, secs)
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
  if #name > C.MAX_NAME_LEN then
    name = string.sub(name, 1, C.MAX_NAME_LEN)
  end
  return name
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
  if #out.name > C.MAX_NAME_LEN then out.name = string.sub(out.name, 1, C.MAX_NAME_LEN) end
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

local function apply_remote_playback(st, seek_threshold, apply_play_state)
  if type(st) ~= "table" then return false end
  local pb = read_local_playback()
  if not pb.has_media then return false end

  local inp = nil
  if vlc and vlc.object and vlc.object.input then
    local ok, o = pcall(vlc.object.input)
    if ok then inp = o end
  end
  if not inp then return false end

  local target_time = compute_room_position(st)
  if pb.duration > 1 and target_time > pb.duration - 0.5 then
    target_time = pb.duration - 0.5
  end
  local target_rate = tonumber(st.rate) or 1.0
  target_rate = clamp(target_rate, 0.25, 4.0)
  local target_playing = st.playing == true
  local thresh = seek_threshold or C.REMOTE_SEEK_THRESHOLD

  local changed = false
  S.suppress_until = now_mono() + C.ECHO_SUPPRESS_SECONDS
  if apply_play_state ~= false then
    S.expected_remote_playing = target_playing
  else
    S.expected_remote_playing = nil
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
      badge = "No video",
      summary = "No one has a movie loaded yet. Open your local copy in ReVLC to start watching.",
      warning = "No one has a video loaded yet. Open your local movie file in ReVLC.",
      mismatches = per_member_mismatch,
    }
  end

  if has_dur_mismatch then
    local diff = format_duration(max_dur - min_dur)
    local extra = (#missing_names > 0) and (" Also waiting on: " .. table.concat(missing_names, ", ") .. ".") or ""
    return {
      status = "mismatch",
      badge = "Duration mismatch",
      summary = "Movie lengths differ by " .. diff .. " (>3s)." .. extra,
      warning = "File duration differs by " .. diff .. " across members — check that everyone opened the same cut." .. extra,
      mismatches = per_member_mismatch,
    }
  end

  if #missing_names > 0 then
    local who = table.concat(missing_names, ", ")
    return {
      status = "waiting",
      badge = tostring(loaded) .. "/" .. tostring(total) .. " loaded",
      summary = "Waiting for " .. who .. " to open the movie.",
      warning = "Waiting for " .. who .. " to load a local video file.",
      mismatches = per_member_mismatch,
    }
  end

  local avg_dur = (dur_count > 0) and format_duration(sum_dur / dur_count) or ""
  if file_variants > 1 then
    return {
      status = "ok",
      badge = "Durations match",
      summary = "Everyone has a matching length" .. (avg_dur ~= "" and (" (" .. avg_dur .. ")") or "") .. " (different filenames).",
      warning = nil,
      mismatches = per_member_mismatch,
    }
  end

  return {
    status = "ok",
    badge = "All matched",
    summary = "Everyone has the same movie loaded" .. (avg_dur ~= "" and (" (" .. avg_dur .. ")") or "") .. ".",
    warning = nil,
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
    if done then done(nil, "Network API is not available", nil) end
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

local function friendly_http_error(why, status)
  if status == 401 or status == 403 then
    return "Access denied (" .. tostring(status) .. "). Check your Room Secret / Access Token."
  elseif status == 404 then
    return "Endpoint not found (404). Make sure the server is running a Watch Party server."
  elseif status == 429 then
    return "Rate limited by server (429). Retrying shortly."
  elseif status then
    return "Server error (" .. tostring(status) .. "): " .. sanitize_text(why or "Request failed")
  end
  return sanitize_text(why or "Could not reach the Watch Party server.")
end

local function test_server_connection()
  if S.test_busy then return end
  local parsed, perr = parse_server_url(S.cfg.server_url)
  if not parsed then
    S.test_banner = { text = perr, is_error = true }
    refresh_ui(true)
    return
  end
  S.test_busy = true
  S.test_banner = { text = "Checking server connection...", is_error = false }
  refresh_ui(true)

  api_request({
    url = parsed.base_url .. "/health",
    method = "GET",
    json = true,
  }, function(data, why, status)
    if not S.active then return end
    S.test_busy = false
    if data then
      S.test_banner = { text = "Connected to " .. parsed.base_url .. " successfully.", is_error = false }
      notify_user("Watch Party server is reachable.")
    else
      S.test_banner = { text = friendly_http_error(why, status), is_error = true }
      notify_user(S.test_banner.text, true)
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
          show_osd(actor .. " joined the Watch Party")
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
              append_room_log("pause", "Auto-paused (" .. actor .. " " .. verb .. ")", "")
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
          S.room_state = target_state

          local seek_thresh = (ev_type == "seek" or ev_type == "sync") and 0.5 or C.REMOTE_SEEK_THRESHOLD
          apply_remote_playback(target_state, seek_thresh, true)

          if ev_type == "play" then
            append_room_log("play", actor .. " resumed at " .. t_str, "")
            show_osd(actor .. " played (" .. t_str .. ")")
          elseif ev_type == "pause" then
            append_room_log("pause", actor .. " paused at " .. t_str, "")
            show_osd(actor .. " paused (" .. t_str .. ")")
          elseif ev_type == "seek" then
            append_room_log("seek", actor .. " jumped to " .. t_str, "")
            show_osd(actor .. " sought to " .. t_str)
          elseif ev_type == "rate" then
            local r_str = string.format("%.2gx", target_state.rate)
            append_room_log("rate", actor .. " set speed to " .. r_str, "")
            show_osd(actor .. " set speed to " .. r_str)
          elseif ev_type == "sync" then
            local verb = target_state.playing and "playing" or "paused"
            append_room_log("sync", actor .. " synced room (" .. verb .. " at " .. t_str .. ")", "")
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
    if done then done(nil, "Server URL is not configured") end
    return
  end
  payload.clientId = S.client_id
  local my_gen = S.poll_gen

  api_request({
    url = url,
    method = "POST",
    body = payload,
    json = true,
  }, function(data, why, status)
    if not S.active or my_gen ~= S.poll_gen then return end
    if data then
      if type(data.state) == "table" then
        S.room_state = data.state
      end
      if type(data.members) == "table" then
        S.room_members = data.members
      end
      if done then done(data, nil) end
    else
      local msg = friendly_http_error(why, status)
      log_msg("warn", "Failed to send " .. tostring(payload.type) .. " event: " .. msg)
      if done then done(nil, msg) end
    end
  end)
end

local function rejoin_room_silent(my_gen)
  if not S.active or not S.in_room or my_gen ~= S.poll_gen then return end
  local url = room_endpoint(S.active_room, "/join")
  if not url then return end
  local pb = read_local_playback()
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
      S.room_seq = tonumber(data.seq) or 0
      if type(data.state) == "table" then S.room_state = data.state end
      if type(data.members) == "table" then S.room_members = data.members end
      if S.cfg.auto_sync and type(S.room_state) == "table" and (tonumber(S.room_state.updatedAt) or 0) > 0 then
        local cur_pb = read_local_playback()
        if cur_pb.has_media then
          apply_remote_playback(S.room_state, 0.8, true)
        end
      end
      append_room_log("info", "Reconnected to room " .. S.active_room, "")
      refresh_ui(true)
      start_long_poll(my_gen)
    else
      S.reconnect_attempts = S.reconnect_attempts + 1
      S.connection_state = "reconnecting"
      S.last_error = friendly_http_error(why, status)
      refresh_ui(true)
      local delay = clamp(2 + S.reconnect_attempts * 2, 2, 15)
      if revlc and revlc.later then
        revlc.later(delay, function() rejoin_room_silent(my_gen) end)
      end
    end
  end)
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

      local events_dirty = handle_incoming_events(data.events)

      if type(data.state) == "table" then
        S.room_state = data.state
      end

      if recovered or members_changed or events_dirty then
        refresh_ui(true)
      end

      if revlc and revlc.later then
        revlc.later(0.05, function() start_long_poll(my_gen) end)
      end
      return
    end

    -- Handle errors cleanly.
    if status == 401 or status == 403 then
      S.connection_state = "error"
      S.last_error = friendly_http_error(why, status)
      append_room_log("error", "Authentication error", S.last_error)
      notify_user(S.last_error, true)
      refresh_ui(true)
      return
    end

    if status == 404 then
      S.connection_state = "reconnecting"
      S.last_error = "Room session expired on server — rejoining..."
      refresh_ui(true)
      if revlc and revlc.later then
        revlc.later(1.5, function() rejoin_room_silent(my_gen) end)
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

join_room = function(optional_room)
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
    S.room_error = "Enter a room code or click Generate Room Code."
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
  S.joining = true
  S.connection_state = "connecting"
  S.last_error = ""
  S.poll_gen = S.poll_gen + 1
  local my_gen = S.poll_gen
  refresh_ui(true)

  local pb = read_local_playback()
  record_local_observation(pb)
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
      S.connection_state = "error"
      S.last_error = friendly_http_error(why, status)
      notify_user("Could not join room: " .. S.last_error, true)
      refresh_ui(true)
      return
    end

    S.in_room = true
    S.active_room = target_room
    S.connection_state = "connected"
    S.last_error = ""
    S.reconnect_attempts = 0
    S.room_seq = tonumber(data.seq) or 0
    S.room_state = type(data.state) == "table" and data.state or {
      playing = false,
      time = 0,
      rate = 1.0,
      updatedAt = 0,
      updatedBy = "",
    }
    S.room_members = type(data.members) == "table" and data.members or {}
    S.chat = {}
    S.chat_seen = {}
    S.room_log = {}

    if type(data.messages) == "table" then
      for i = 1, #data.messages do
        add_chat_message(data.messages[i])
      end
    end

    append_room_log("join", "Joined room " .. target_room, tostring(#S.room_members) .. " member(s) connected")
    show_osd("Joined room " .. target_room)
    notify_user("Joined Watch Party room: " .. target_room)

    -- Initial playback alignment:
    local cur_pb = read_local_playback()
    record_local_observation(cur_pb)
    if cur_pb.has_media then
      local has_remote_state = (tonumber(S.room_state.updatedAt) or 0) > 0
        and tostring(S.room_state.updatedBy or "") ~= ""
        and tostring(S.room_state.updatedBy or "") ~= S.client_id
      if has_remote_state then
        apply_remote_playback(S.room_state, 0.6, true)
        local t_str = format_duration(compute_room_position(S.room_state))
        append_room_log("sync", "Synced playback to room (" .. t_str .. ")", "")
      elseif #S.room_members <= 1 then
        -- First member in room with a video loaded: seed room state.
        send_event({
          type = "sync",
          time = cur_pb.time,
          playing = cur_pb.playing,
          rate = cur_pb.rate,
        })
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
  S.reconnect_attempts = 0
  S.room_seq = 0
  S.room_state = nil
  S.room_members = {}
  S.chat = {}
  S.chat_seen = {}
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
      show_osd("Left room " .. prev_room)
      notify_user("Left Watch Party room: " .. prev_room)
    end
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
    notify_user("Open a local video in ReVLC before syncing the room to you.", true)
    return
  end
  record_local_observation(pb)
  local t_str = format_duration(pb.time)
  local verb = pb.playing and "playing" or "paused"
  S.room_state = {
    playing = pb.playing,
    time = pb.time,
    rate = pb.rate,
    updatedAt = estimate_server_now(),
    updatedBy = S.client_id,
    updatedByName = S.cfg.name,
  }
  send_event({
    type = "sync",
    time = pb.time,
    playing = pb.playing,
    rate = pb.rate,
  }, function(ok, err)
    if ok then
      append_room_log("sync", "Synced everyone to you (" .. verb .. " at " .. t_str .. ")", "")
      show_osd("Synced room to " .. t_str)
      notify_user("Synced room to " .. t_str)
      refresh_ui(true)
    elseif err then
      notify_user("Sync failed: " .. err, true)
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
      append_room_log("ready", S.is_ready and "Marked yourself ready" or "Marked yourself not ready", "")
      refresh_ui(true)
    elseif err then
      notify_user("Could not update ready state: " .. err, true)
    end
  end)
end

local function send_chat_message(raw_text)
  if not S.in_room then return end
  local text = trim(raw_text)
  if text == "" then
    S.chat_error = "Message cannot be empty."
    refresh_ui(true)
    return
  end
  if #text > C.MAX_CHAT_LEN then
    text = string.sub(text, 1, C.MAX_CHAT_LEN)
  end
  S.chat_error = ""
  send_event({
    type = "chat",
    text = text,
  }, function(data, err)
    if data then
      add_chat_message({
        seq = data.seq,
        clientId = S.client_id,
        name = S.cfg.name,
        text = text,
        at = (os and os.time) and os.time() or 0,
      })
      refresh_ui(true)
    elseif err then
      S.chat_error = err
      notify_user("Could not send message: " .. err, true)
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

local function heartbeat_tick(my_gen)
  if not S.active or not S.in_room or my_gen ~= S.heartbeat_gen then return end

  local pb = read_local_playback()
  local now = now_mono()
  local file_updated = report_file_if_changed(pb)

  if pb.has_media and now >= S.suppress_until then
    local dt = now - S.last_obs_mono
    if dt < 0 then dt = 0 end

    if S.last_obs_has_media then
      -- 1. Detect local playback rate change.
      if math.abs(pb.rate - S.last_obs_rate) > 0.04 then
        local r_str = string.format("%.2gx", pb.rate)
        S.room_state = {
          playing = pb.playing,
          time = pb.time,
          rate = pb.rate,
          updatedAt = estimate_server_now(),
          updatedBy = S.client_id,
          updatedByName = S.cfg.name,
        }
        send_event({
          type = "rate",
          time = pb.time,
          playing = pb.playing,
          rate = pb.rate,
        })
        append_room_log("rate", "You changed speed to " .. r_str, "")
        record_local_observation(pb)
        refresh_ui(true)
        schedule_heartbeat()
        return
      end

      -- 2. Detect local user seek (libVLC does not have a dedicated seek hook).
      if pb.playing == S.last_obs_playing and dt < 15.0 then
        local expected = S.last_obs_time
        if pb.playing then
          expected = expected + dt * S.last_obs_rate
        end
        if math.abs(pb.time - expected) > C.LOCAL_SEEK_THRESHOLD then
          local t_str = format_duration(pb.time)
          S.room_state = {
            playing = pb.playing,
            time = pb.time,
            rate = pb.rate,
            updatedAt = estimate_server_now(),
            updatedBy = S.client_id,
            updatedByName = S.cfg.name,
          }
          send_event({
            type = "seek",
            time = pb.time,
            playing = pb.playing,
            rate = pb.rate,
          })
          append_room_log("seek", "You sought to " .. t_str, "")
          record_local_observation(pb)
          refresh_ui(true)
          schedule_heartbeat()
          return
        end
      end
    end

    -- 3. Periodic drift correction while playing.
    if S.cfg.auto_sync and pb.playing and type(S.room_state) == "table" and S.room_state.playing then
      local target = compute_room_position(S.room_state)
      local drift = math.abs(pb.time - target)
      if drift > C.DRIFT_THRESHOLD then
        log_msg("dbg", string.format("Drift %.2fs detected (local=%.2f, room=%.2f); re-syncing", drift, pb.time, target))
        apply_remote_playback(S.room_state, C.DRIFT_THRESHOLD, false)
        append_room_log("sync", "Auto-corrected " .. string.format("%.1fs", drift) .. " drift", "")
        schedule_heartbeat()
        return
      end
    end
  end

  record_local_observation(pb)
  if file_updated then
    refresh_ui(true)
  end
  schedule_heartbeat()
end

schedule_heartbeat = function()
  if not S.active or not S.in_room then return end
  S.heartbeat_gen = S.heartbeat_gen + 1
  local my_gen = S.heartbeat_gen
  if revlc and revlc.later then
    revlc.later(C.HEARTBEAT_SECONDS, function()
      heartbeat_tick(my_gen)
    end)
  end
end

--------------------------------------------------------------------------------
-- UI Helpers & Builders (Strictly conforms to src-tauri/src/extensions/ui.rs)
--------------------------------------------------------------------------------

local function connection_badge()
  if S.joining or S.connection_state == "connecting" then return "Connecting..." end
  if S.connection_state == "connected" then return "Connected" end
  if S.connection_state == "reconnecting" then return "Reconnecting..." end
  if S.connection_state == "error" then return "Error" end
  return "Not connected"
end

local function playback_summary()
  if type(S.room_state) ~= "table" or ((tonumber(S.room_state.updatedAt) or 0) <= 0 and not S.room_state.playing) then
    return "Waiting for playback"
  end
  local pos = format_duration(compute_room_position(S.room_state))
  local prefix = S.room_state.playing and "Playing" or "Paused"
  local rate = tonumber(S.room_state.rate) or 1.0
  local rate_str = (math.abs(rate - 1.0) > 0.03) and string.format(" · %.2gx", rate) or ""
  return prefix .. " · " .. pos .. rate_str
end

local function build_member_items(match)
  local items = {}
  local list = type(S.room_members) == "table" and S.room_members or {}
  for i = 1, #list do
    local m = list[i]
    local is_me = (tostring(m.clientId or "") == S.client_id)
    local mname = trim(tostring(m.name or "Viewer"))
    if mname == "" then mname = "Viewer" end
    local fname = trim(tostring(m.file or ""))
    local dur = tonumber(m.duration) or 0
    local sub_text = "No video loaded"
    if fname ~= "" then
      sub_text = fname .. (dur > 0 and (" · " .. format_duration(dur)) or "")
    end
    local has_mismatch = match.mismatches[tostring(m.clientId or i)] == true
    local status = "Not ready"
    local bad = false
    local icon = "film"
    if has_mismatch then
      status = "Duration differs"
      bad = true
      icon = "warning"
    elseif fname == "" then
      status = "No video"
      icon = "info"
    elseif m.ready then
      status = "Ready"
      icon = "check"
    end

    items[#items + 1] = {
      icon = icon,
      title = mname .. (is_me and " (You)" or ""),
      sub = sub_text,
      status = status,
      bad = bad,
      current = is_me,
    }
  end
  if #items == 0 then
    items[1] = {
      icon = "info",
      title = "No members listed yet",
      dim = true,
    }
  end
  return items
end

local function build_chat_items(limit)
  local items = {}
  local max_n = limit or 20
  local count = math.min(#S.chat, max_n)
  for i = 1, count do
    local msg = S.chat[i]
    local is_me = (msg.clientId == S.client_id)
    items[#items + 1] = {
      title = msg.name .. (is_me and " (You)" or ""),
      text = msg.text,
      ["end"] = format_clock_time(msg.at),
      current = is_me,
    }
  end
  if #items == 0 then
    items[1] = {
      icon = "info",
      title = "No messages yet",
      sub = "Say hello or coordinate when to press play.",
      dim = true,
    }
  end
  return items
end

local function build_preferences_items()
  return {
    {
      icon = "sync",
      title = "Auto-sync playback drift",
      sub = "Automatically seek if playback drifts by more than 1.5 seconds while playing.",
      switch = {
        on = S.cfg.auto_sync == true,
        tip = "Toggle automatic drift correction",
        changed = function(on)
          S.cfg.auto_sync = (on == true)
          save_config()
          refresh_ui(true)
        end,
      },
    },
    {
      icon = "tv",
      title = "On-screen notifications",
      sub = "Show ReVLC OSD messages when members play, pause, seek, join, or chat.",
      switch = {
        on = S.cfg.show_osd == true,
        tip = "Toggle on-screen overlay notifications",
        changed = function(on)
          S.cfg.show_osd = (on == true)
          save_config()
          refresh_ui(true)
        end,
      },
    },
    {
      icon = "pause",
      title = "Pause when someone disconnects",
      sub = "Automatically pause local playback if another room member leaves or times out.",
      switch = {
        on = S.cfg.pause_on_disconnect == true,
        tip = "Toggle auto-pause on disconnect",
        changed = function(on)
          S.cfg.pause_on_disconnect = (on == true)
          save_config()
          refresh_ui(true)
        end,
      },
    },
  }
end

local function on_save_server_url(raw)
  local parsed, perr = parse_server_url(raw)
  if not parsed then
    S.url_error = perr
    S.settings_notice = { text = perr, is_error = true }
    refresh_ui(true)
    return
  end
  S.cfg.server_url = parsed.base_url
  S.url_error = ""
  S.test_banner = nil
  S.settings_notice = { text = "Saved server URL: " .. parsed.base_url, is_error = false }
  save_config()
  notify_user("Watch Party server saved.")
  refresh_ui(true)
end

local function on_save_name(raw)
  local clean = trim(raw)
  if clean == "" then
    S.name_error = "Display name cannot be empty."
    S.settings_notice = { text = S.name_error, is_error = true }
    refresh_ui(true)
    return
  end
  if #clean > C.MAX_NAME_LEN then
    clean = string.sub(clean, 1, C.MAX_NAME_LEN)
  end
  S.cfg.name = clean
  S.name_error = ""
  S.settings_notice = { text = "Display name updated to " .. clean, is_error = false }
  save_config()
  notify_user("Display name saved.")
  refresh_ui(true)
end

local function on_save_token(raw)
  local clean = trim(raw)
  S.cfg.token = clean
  S.token_error = ""
  save_config()
  if clean == "" then
    S.settings_notice = { text = "Room secret cleared.", is_error = false }
    notify_user("Room secret cleared.")
  else
    S.settings_notice = { text = "Room secret saved privately.", is_error = false }
    notify_user("Room secret saved.")
  end
  refresh_ui(true)
end

local function on_generate_room_code()
  S.cfg.room = generate_room_code()
  S.room_error = ""
  save_config()
  notify_user("Generated room code: " .. S.cfg.room)
  refresh_ui(true)
end

local function open_settings_view()
  if not S.page then return end
  S.settings_notice = nil
  local view_obj
  local function build_settings()
    local blocks = {}
    if S.settings_notice then
      blocks[#blocks + 1] = {
        id = "settings_notice",
        kind = "note",
        text = S.settings_notice.text,
        error = S.settings_notice.is_error == true,
      }
    end
    if S.test_banner then
      blocks[#blocks + 1] = {
        id = "settings_test",
        kind = "note",
        text = S.test_banner.text,
        busy = S.test_busy == true,
        error = S.test_banner.is_error == true,
      }
    end

    local parsed = parse_server_url(S.cfg.server_url)
    if parsed and parsed.scheme == "http" and not is_local_host(parsed.host) then
      blocks[#blocks + 1] = {
        id = "settings_http_warn",
        kind = "note",
        text = "Warning: Using plain http:// over a non-local host. Use HTTPS (e.g. Caddy, Nginx, or Tailscale Serve) outside your LAN.",
        error = false,
      }
    end

    blocks[#blocks + 1] = {
      id = "settings_conn_heading",
      kind = "heading",
      text = "Server & Identity",
      button = {
        title = S.test_busy and "Testing..." or "Test Server",
        icon = "server",
        disabled = S.test_busy or (S.cfg.server_url == ""),
        pressed = test_server_connection,
      },
    }
    blocks[#blocks + 1] = {
      id = "settings_url_form",
      kind = "form",
      label = "Watch Party Server URL",
      placeholder = S.cfg.server_url ~= "" and safe_display_url(S.cfg.server_url) or "https://party.example.com or http://192.168.1.10:8787",
      button = "Save Server",
      error = S.url_error,
      submit = on_save_server_url,
    }
    blocks[#blocks + 1] = {
      id = "settings_name_form",
      kind = "form",
      label = "Display Name",
      placeholder = S.cfg.name,
      button = "Save Name",
      error = S.name_error,
      submit = on_save_name,
    }

    local has_token = (S.cfg.token ~= "")
    blocks[#blocks + 1] = {
      id = "settings_sec_heading",
      kind = "heading",
      text = "Room Secret / Access Token",
      small = true,
      button = has_token and {
        title = "Clear Secret",
        icon = "trash",
        pressed = function() on_save_token("") end,
      } or nil,
    }
    blocks[#blocks + 1] = {
      id = "settings_token_form",
      kind = "form",
      label = has_token and "Secret configured (enter a new value to replace)" or "Optional bearer token (sent in Authorization header)",
      placeholder = has_token and "Saved privately — enter new secret to replace" or "Optional access token",
      button = "Save Secret",
      secret = true,
      error = S.token_error,
      submit = on_save_token,
    }

    blocks[#blocks + 1] = {
      id = "settings_prefs_heading",
      kind = "heading",
      text = "Sync & Notification Preferences",
      small = true,
    }
    blocks[#blocks + 1] = {
      id = "settings_prefs_list",
      kind = "list",
      look = "rows",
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
  local blocks = {
    {
      id = "setup_empty",
      kind = "empty",
      icon = "tv",
      title = "Watch Local Movies Together",
      text = "Connect to a custom Watch Party server so everyone in the same room stays in sync while playing their own local copy of the movie. See docs/watch-party-server.md for copy-paste Node.js and Python servers.",
      form = {
        label = "Watch Party Server URL",
        placeholder = "https://party.example.com or http://192.168.1.10:8787",
        button = "Save Server",
        error = S.url_error,
        submit = on_save_server_url,
      },
    },
    {
      id = "setup_identity_heading",
      kind = "heading",
      text = "Profile & Room",
      small = true,
      button = {
        title = "Generate Room Code",
        icon = "refresh",
        pressed = on_generate_room_code,
      },
    },
    {
      id = "setup_name_form",
      kind = "form",
      label = "Display Name",
      placeholder = S.cfg.name,
      button = "Save Name",
      error = S.name_error,
      submit = on_save_name,
    },
    {
      id = "setup_token_form",
      kind = "form",
      label = "Room Secret / Access Token (optional)",
      placeholder = (S.cfg.token ~= "") and "Saved privately — enter new secret to replace" or "Optional bearer token",
      button = "Save Secret",
      secret = true,
      error = S.token_error,
      submit = on_save_token,
    },
  }

  return {
    blocks = blocks,
  }
end

local function build_lobby_view()
  local pb = read_local_playback()
  local has_token = (S.cfg.token ~= "")
  local parsed = parse_server_url(S.cfg.server_url)

  local top_buttons = {
    {
      title = S.joining and "Joining..." or "Join Room",
      icon = "play",
      disabled = S.joining or (S.cfg.room == ""),
      pressed = function() join_room(S.cfg.room) end,
    },
    {
      title = "Generate Code",
      icon = "refresh",
      tip = "Generate a random room code",
      pressed = on_generate_room_code,
    },
  }
  if S.cfg.room ~= "" then
    top_buttons[#top_buttons + 1] = {
      title = "Copy Invite Code",
      icon = "link",
      tip = "Copy room code to clipboard",
      copy = S.cfg.room,
    }
  end
  top_buttons[#top_buttons + 1] = {
    title = S.test_busy and "Testing..." or "Test Server",
    icon = "server",
    disabled = S.test_busy,
    pressed = test_server_connection,
  }
  top_buttons[#top_buttons + 1] = {
    title = "Settings",
    icon = "settings",
    pressed = open_settings_view,
  }

  local blocks = {}

  if S.joining then
    blocks[#blocks + 1] = {
      id = "lobby_joining",
      kind = "note",
      text = "Joining room " .. S.cfg.room .. "...",
      busy = true,
    }
  elseif S.last_error ~= "" then
    blocks[#blocks + 1] = {
      id = "lobby_error",
      kind = "note",
      text = S.last_error,
      error = true,
    }
  end

  if S.test_banner then
    blocks[#blocks + 1] = {
      id = "lobby_test",
      kind = "note",
      text = S.test_banner.text,
      busy = S.test_busy == true,
      error = S.test_banner.is_error == true,
    }
  end

  if parsed and parsed.scheme == "http" and not is_local_host(parsed.host) then
    blocks[#blocks + 1] = {
      id = "lobby_http_warn",
      kind = "note",
      text = "Using unencrypted http:// on a non-local address. Consider placing your server behind HTTPS.",
      error = false,
    }
  end

  local room_buttons = {
    {
      title = "Generate",
      icon = "refresh",
      pressed = on_generate_room_code,
    },
  }
  if S.cfg.room ~= "" then
    room_buttons[#room_buttons + 1] = {
      title = "Copy Code",
      icon = "link",
      copy = S.cfg.room,
    }
  end

  blocks[#blocks + 1] = {
    id = "lobby_summary",
    kind = "list",
    label = "Watch Party Lobby",
    look = "cards",
    items = {
      {
        icon = "server",
        label = "Server",
        title = safe_display_url(S.cfg.server_url),
        sub = has_token and "Bearer access token configured" or "No room secret set (open server)",
        status = "Ready",
      },
      {
        icon = "tv",
        label = "Room Code",
        title = S.cfg.room ~= "" and S.cfg.room or "No room selected",
        sub = "Share this code with friends connected to the same server.",
        buttons = room_buttons,
      },
      {
        icon = "globe",
        label = "Display Name",
        title = S.cfg.name,
        sub = "How you appear to everyone in the room.",
      },
      {
        icon = "film",
        label = "Local Movie",
        title = pb.has_media and pb.file or "No video loaded yet",
        sub = pb.has_media and ("Duration: " .. format_duration(pb.duration) .. " (only filename & duration are shared)") or "Open your local movie in ReVLC before or after joining.",
        dim = not pb.has_media,
      },
    },
  }

  blocks[#blocks + 1] = {
    id = "lobby_join_heading",
    kind = "heading",
    text = "Join a Room",
    small = true,
  }
  blocks[#blocks + 1] = {
    id = "lobby_room_form",
    kind = "form",
    label = "Room Code / Name",
    placeholder = S.cfg.room ~= "" and S.cfg.room or "e.g. movie-night-42",
    button = "Join Room",
    busy = S.joining == true,
    error = S.room_error,
    submit = function(text)
      local code = normalize_room_code(text)
      if code == "" then
        code = normalize_room_code(S.cfg.room)
      end
      if code == "" then
        S.room_error = "Enter a room code or click Generate Code."
        refresh_ui(true)
        return
      end
      join_room(code)
    end,
  }
  blocks[#blocks + 1] = {
    id = "lobby_name_form",
    kind = "form",
    label = "Display Name",
    placeholder = S.cfg.name,
    button = "Save Name",
    error = S.name_error,
    submit = on_save_name,
  }

  return {
    buttons = top_buttons,
    blocks = blocks,
  }
end

local function build_room_view()
  local pb = read_local_playback()
  local match = analyze_file_match(S.room_members)

  local top_buttons = {
    {
      title = "Sync Everyone to Me",
      icon = "sync",
      tip = "Snap everyone in the room to your current playback position and play/pause state",
      disabled = not pb.has_media,
      pressed = broadcast_sync_to_me,
    },
    {
      title = S.is_ready and "Mark Not Ready" or "Mark Ready",
      icon = "check",
      tip = "Toggle your ready indicator for the room",
      pressed = toggle_ready,
    },
    {
      title = "Copy Invite Code",
      icon = "link",
      tip = "Copy room code to clipboard",
      copy = S.active_room,
    },
    {
      title = "Player Panel",
      icon = "tv",
      tip = "Open the Watch Party panel beside the video",
      pressed = function()
        if S.panel then
          pcall(function() S.panel:open() end)
        end
      end,
    },
    {
      title = "Leave Room",
      icon = "trash",
      tip = "Disconnect from this Watch Party room",
      confirm = "Leave Watch Party room '" .. S.active_room .. "'?",
      pressed = function() leave_room(false) end,
    },
  }

  local blocks = {}

  if S.connection_state == "reconnecting" then
    blocks[#blocks + 1] = {
      id = "room_conn_note",
      kind = "note",
      text = "Reconnecting to server... " .. S.last_error,
      busy = true,
    }
  elseif S.connection_state == "error" and S.last_error ~= "" then
    blocks[#blocks + 1] = {
      id = "room_conn_note",
      kind = "note",
      text = S.last_error,
      error = true,
      button = {
        title = "Reconnect",
        icon = "refresh",
        pressed = function()
          S.connection_state = "reconnecting"
          S.reconnect_attempts = 0
          refresh_ui(true)
          rejoin_room_silent(S.poll_gen)
        end,
      },
    }
  end

  if match.warning then
    blocks[#blocks + 1] = {
      id = "room_file_warn",
      kind = "note",
      text = match.warning,
      error = (match.status == "mismatch"),
    }
  end

  blocks[#blocks + 1] = {
    id = "room_overview",
    kind = "list",
    look = "cards",
    items = {
      {
        icon = "tv",
        label = "Active Room",
        title = S.active_room,
        sub = safe_display_url(S.cfg.server_url),
        status = connection_badge(),
        bad = (S.connection_state == "error"),
        busy = (S.connection_state == "reconnecting"),
        ["end"] = playback_summary(),
      },
      {
        icon = (match.status == "mismatch") and "warning" or "film",
        label = "Movie Verification",
        title = pb.has_media and pb.file or "No local movie loaded",
        sub = match.summary,
        status = match.badge,
        bad = (match.status == "mismatch"),
      },
    },
  }

  blocks[#blocks + 1] = {
    id = "room_members_heading",
    kind = "heading",
    text = "Members (" .. tostring(#S.room_members) .. ")",
    small = true,
  }
  blocks[#blocks + 1] = {
    id = "room_members_list",
    kind = "list",
    look = "rows",
    items = build_member_items(match),
  }

  blocks[#blocks + 1] = {
    id = "room_chat_heading",
    kind = "heading",
    text = "Room Chat",
    small = true,
  }
  blocks[#blocks + 1] = {
    id = "room_chat_form",
    kind = "form",
    placeholder = "Send a message to the room...",
    button = "Send",
    error = S.chat_error,
    submit = send_chat_message,
  }
  blocks[#blocks + 1] = {
    id = "room_chat_list",
    kind = "list",
    look = "rows",
    items = build_chat_items(15),
  }

  blocks[#blocks + 1] = {
    id = "room_prefs_heading",
    kind = "heading",
    text = "Room Settings",
    small = true,
  }
  blocks[#blocks + 1] = {
    id = "room_prefs_list",
    kind = "list",
    look = "rows",
    items = build_preferences_items(),
  }

  local log_items = {}
  local log_count = math.min(#S.room_log, 12)
  for i = 1, log_count do
    local entry = S.room_log[i]
    local icon = "activity"
    if entry.kind == "play" then icon = "play"
    elseif entry.kind == "pause" then icon = "pause"
    elseif entry.kind == "sync" or entry.kind == "seek" then icon = "sync"
    elseif entry.kind == "join" or entry.kind == "ready" then icon = "check"
    elseif entry.kind == "leave" then icon = "info"
    elseif entry.kind == "error" then icon = "warning" end
    log_items[#log_items + 1] = {
      icon = icon,
      title = entry.summary,
      sub = entry.detail,
      ["end"] = format_clock_time(entry.at),
      bad = (entry.kind == "error"),
    }
  end
  if #log_items == 0 then
    log_items[1] = {
      icon = "info",
      title = "No room activity yet",
      dim = true,
    }
  end

  blocks[#blocks + 1] = {
    id = "room_log_heading",
    kind = "heading",
    text = "Recent Room Log",
    small = true,
    button = (#S.room_log > 0) and {
      title = "Clear",
      icon = "trash",
      pressed = function()
        S.room_log = {}
        refresh_ui(true)
      end,
    } or nil,
  }
  blocks[#blocks + 1] = {
    id = "room_log_list",
    kind = "list",
    look = "rows",
    items = log_items,
  }

  return {
    buttons = top_buttons,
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
  local st = S.room_state or {}
  local playing = (st.playing == true)
  local updated_by = trim(tostring(st.updatedByName or ""))
  local state_sub = (updated_by ~= "") and ("Last updated by " .. updated_by) or "Shared room playback state"

  local buttons = {
    {
      title = "Sync to Me",
      icon = "sync",
      tip = "Sync everyone in the room to your current playback position",
      disabled = not pb.has_media,
      pressed = broadcast_sync_to_me,
    },
    {
      title = S.is_ready and "Not Ready" or "Ready",
      icon = "check",
      tip = "Toggle your ready badge",
      pressed = toggle_ready,
    },
    {
      title = "Copy Code",
      icon = "link",
      tip = "Copy room invite code",
      copy = S.active_room,
    },
    {
      title = "Leave",
      icon = "trash",
      tip = "Leave this Watch Party room",
      confirm = "Leave room '" .. S.active_room .. "'?",
      pressed = function() leave_room(false) end,
    },
  }

  local blocks = {}

  if S.connection_state == "reconnecting" then
    blocks[#blocks + 1] = {
      id = "panel_conn",
      kind = "note",
      text = "Reconnecting... " .. S.last_error,
      busy = true,
    }
  elseif S.connection_state == "error" and S.last_error ~= "" then
    blocks[#blocks + 1] = {
      id = "panel_conn",
      kind = "note",
      text = S.last_error,
      error = true,
      button = {
        title = "Reconnect",
        icon = "refresh",
        pressed = function()
          S.connection_state = "reconnecting"
          S.reconnect_attempts = 0
          refresh_ui(true)
          rejoin_room_silent(S.poll_gen)
        end,
      },
    }
  end

  if match.warning then
    blocks[#blocks + 1] = {
      id = "panel_file_warn",
      kind = "note",
      text = match.warning,
      error = (match.status == "mismatch"),
    }
  end

  blocks[#blocks + 1] = {
    id = "panel_state",
    kind = "list",
    look = "rows",
    items = {
      {
        icon = playing and "play" or "pause",
        title = playback_summary(),
        sub = state_sub,
        status = connection_badge(),
        bad = (S.connection_state == "error"),
        busy = (S.connection_state == "reconnecting"),
      },
    },
  }

  blocks[#blocks + 1] = {
    id = "panel_members_heading",
    kind = "heading",
    text = "Members (" .. tostring(#S.room_members) .. ")",
    small = true,
  }
  blocks[#blocks + 1] = {
    id = "panel_members",
    kind = "list",
    look = "rows",
    items = build_member_items(match),
  }

  blocks[#blocks + 1] = {
    id = "panel_chat_heading",
    kind = "heading",
    text = "Room Chat",
    small = true,
  }
  blocks[#blocks + 1] = {
    id = "panel_chat_form",
    kind = "form",
    placeholder = "Chat with the room...",
    button = "Send",
    error = S.chat_error,
    submit = send_chat_message,
  }
  blocks[#blocks + 1] = {
    id = "panel_chat_list",
    kind = "list",
    look = "rows",
    items = build_chat_items(20),
  }

  return {
    subtitle = "Room " .. S.active_room .. " · " .. playback_summary(),
    buttons = buttons,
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
      icon = "tv",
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

  log_msg("info", "Watch Party add-on activated.")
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
  log_msg("info", "Watch Party add-on deactivated.")
end

function close()
  -- Dialog close hook (unused; UI lives in sidebar page and player panel).
end

function input_changed()
  if not S.active then return end
  local pb = read_local_playback()
  local had_media = S.last_obs_has_media
  record_local_observation(pb)

  if not S.in_room then
    if S.main_view and S.main_view:is_open() then
      refresh_ui(false)
    end
    return
  end

  report_file_if_changed(pb)
  refresh_ui(true)

  -- If the user just opened a video while already in an active room, suppress outgoing
  -- playback events immediately so 0:00 doesn't pull the room before alignment settles.
  if (not had_media) and S.cfg.auto_sync
    and type(S.room_state) == "table" and (tonumber(S.room_state.updatedAt) or 0) > 0
  then
    S.suppress_until = now_mono() + 2.0
    S.expected_remote_playing = nil
    S.input_sync_gen = S.input_sync_gen + 1
    local my_sync = S.input_sync_gen
    if revlc and revlc.later then
      revlc.later(0.6, function()
        if not S.active or not S.in_room or my_sync ~= S.input_sync_gen then return end
        local settled_pb = read_local_playback()
        report_file_if_changed(settled_pb)
        if settled_pb.has_media and type(S.room_state) == "table" then
          apply_remote_playback(S.room_state, 0.6, true)
          local t_str = format_duration(compute_room_position(S.room_state))
          append_room_log("sync", "Synced newly opened video to room (" .. t_str .. ")", "")
          show_osd("Synced to room (" .. t_str .. ")")
          refresh_ui(true)
        end
      end)
    end
  end
end

function meta_changed()
  if not S.active or not S.in_room then return end
  local pb = read_local_playback()
  if report_file_if_changed(pb) then
    refresh_ui(true)
  end
end

function playing_changed()
  if not S.active then return end
  local pb = read_local_playback()
  local now = now_mono()

  if not S.in_room then
    record_local_observation(pb)
    return
  end

  if now < S.suppress_until then
    -- Only suppress the echo matching the remote state we just applied; if the user
    -- deliberately toggled to the opposite play state right after, let it broadcast.
    if S.expected_remote_playing == nil or pb.playing == S.expected_remote_playing then
      record_local_observation(pb)
      return
    end
    S.suppress_until = 0
    S.expected_remote_playing = nil
  end

  if not pb.has_media then
    record_local_observation(pb)
    report_file_if_changed(pb)
    refresh_ui(true)
    return
  end

  if pb.playing ~= S.last_obs_playing then
    local ev_type = pb.playing and "play" or "pause"
    local t_str = format_duration(pb.time)
    S.room_state = {
      playing = pb.playing,
      time = pb.time,
      rate = pb.rate,
      updatedAt = estimate_server_now(),
      updatedBy = S.client_id,
      updatedByName = S.cfg.name,
    }
    send_event({
      type = ev_type,
      time = pb.time,
      playing = pb.playing,
      rate = pb.rate,
    })
    append_room_log(ev_type, (pb.playing and "You resumed at " or "You paused at ") .. t_str, "")
    record_local_observation(pb)
    refresh_ui(true)
    return
  end

  record_local_observation(pb)
end
