-- Cross-Device Sync add-on for ReVLC
-- Syncs watch history and saved playlists via a user-provided REST JSON endpoint
-- or WebDAV JSON file server. Strictly Lua 5.1 compatible.

function descriptor()
  return {
    title = "Cross-Device Sync",
    version = "1.0.0",
    author = "ReVLC",
    shortdesc = "Sync watch history and saved playlists via your own server or WebDAV.",
    description = "Keep your ReVLC watch progress, history, and saved playlists in sync across macOS, Windows, and Linux using your own REST JSON endpoint or WebDAV server (Nextcloud, OwnCloud, Caddy, rclone, or a self-hosted script).",
    capabilities = { "input-listener", "playing-listener" },
  }
end

--------------------------------------------------------------------------------
-- Constants
--------------------------------------------------------------------------------

local SNAPSHOT_VERSION = 1
local MAX_HISTORY_ITEMS = 200
local MAX_ACTIVITY_LOG = 20
local STARTUP_SYNC_DELAY = 3
local PLAYBACK_DEBOUNCE_SECONDS = 5
local INTERVAL_OPTIONS = { "Off", "1 min", "5 min", "15 min" }
local INTERVAL_MINUTES = { 0, 1, 5, 15 }
local AUTH_OPTIONS = { "None", "Bearer Token", "Basic (Username & Password)" }
local AUTH_MODES = { "none", "bearer", "basic" }
local B64_ALPHABET = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"

--------------------------------------------------------------------------------
-- Runtime State (initialized in activate())
--------------------------------------------------------------------------------

local active = false
local page = nil
local main_view = nil
local settings_view = nil
local cfg = nil

local sync_in_progress = false
local sync_queued = false
local test_in_progress = false
local test_banner = nil -- { text = "...", is_error = bool }
local settings_notice = nil -- { text = "...", is_error = bool }
local url_form_error = ""

local timer_gen = 0
local debounce_gen = 0

--------------------------------------------------------------------------------
-- Pure Lua 5.1 Helpers (no os/io/vlc/revlc calls at top level)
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

-- Pure Lua 5.1 Base64 encoder (no bitwise operators).
local function base64_encode(data)
  if type(data) ~= "string" or #data == 0 then return "" end
  local out = {}
  local len = #data
  local i = 1
  while i <= len do
    local b1 = string.byte(data, i)
    local b2 = string.byte(data, i + 1)
    local b3 = string.byte(data, i + 2)
    local n = b1 * 65536 + (b2 or 0) * 256 + (b3 or 0)

    local c1 = math.floor(n / 262144) % 64
    local c2 = math.floor(n / 4096) % 64
    local c3 = math.floor(n / 64) % 64
    local c4 = n % 64

    out[#out + 1] = string.sub(B64_ALPHABET, c1 + 1, c1 + 1)
    out[#out + 1] = string.sub(B64_ALPHABET, c2 + 1, c2 + 1)
    if b2 == nil then
      out[#out + 1] = "=="
    elseif b3 == nil then
      out[#out + 1] = string.sub(B64_ALPHABET, c3 + 1, c3 + 1)
      out[#out + 1] = "="
    else
      out[#out + 1] = string.sub(B64_ALPHABET, c3 + 1, c3 + 1)
      out[#out + 1] = string.sub(B64_ALPHABET, c4 + 1, c4 + 1)
    end
    i = i + 3
  end
  return table.concat(out)
end

local function escape_lua_pattern(s)
  local escaped = string.gsub(s, "([%^%$%(%)%%%.%[%]%*%+%-%?])", "%%%1")
  return escaped
end

-- Strip any embedded userinfo (user:pass@) from a URL before display or logging.
local function strip_url_credentials(url)
  if type(url) ~= "string" then return "" end
  local scheme, rest = string.match(url, "^([Hh][Tt][Tt][Pp][Ss]?://)(.+)$")
  if not scheme then return url end
  local slash_pos = string.find(rest, "/", 1, true)
  local authority = slash_pos and string.sub(rest, 1, slash_pos - 1) or rest
  local path = slash_pos and string.sub(rest, slash_pos) or ""
  local at_pos = string.find(authority, "@", 1, true)
  if at_pos then
    authority = string.sub(authority, at_pos + 1)
  end
  return scheme .. authority .. path
end

local function parse_url(url)
  url = trim(url)
  if url == "" then return nil, "Server URL cannot be empty." end
  local scheme, rest = string.match(url, "^([Hh][Tt][Tt][Pp][Ss]?)://(.+)$")
  if not scheme then
    return nil, "URL must start with http:// or https://"
  end
  scheme = string.lower(scheme)
  local slash_pos = string.find(rest, "/", 1, true)
  local authority = slash_pos and string.sub(rest, 1, slash_pos - 1) or rest
  local path = slash_pos and string.sub(rest, slash_pos) or ""
  local at_pos = string.find(authority, "@", 1, true)
  local hostport = at_pos and string.sub(authority, at_pos + 1) or authority
  if hostport == "" or string.find(hostport, "%s") then
    return nil, "URL has an invalid host."
  end
  local host = string.match(hostport, "^%[([^%]]+)%]") or string.match(hostport, "^([^:]+)") or ""
  if host == "" then
    return nil, "URL is missing a hostname."
  end
  return {
    scheme = scheme,
    host = string.lower(host),
    hostport = hostport,
    path = path,
    safe_url = scheme .. "://" .. hostport .. path,
  }
end

local function is_local_host(host)
  if not host or host == "" then return false end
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

local function safe_host_label(url)
  local parsed = parse_url(url)
  if not parsed then return "Unconfigured" end
  return parsed.hostport
end

local function safe_display_url(url)
  local parsed = parse_url(url)
  if not parsed then return strip_url_credentials(url or "") end
  return parsed.safe_url
end

-- Scrub any saved secrets or embedded credentials before showing or logging text.
local function sanitize_text(text)
  if type(text) ~= "string" then return tostring(text or "") end
  local out = text
  if cfg then
    if type(cfg.token) == "string" and #cfg.token >= 4 then
      out = string.gsub(out, escape_lua_pattern(cfg.token), "[redacted]")
    end
    if type(cfg.password) == "string" and #cfg.password >= 3 then
      out = string.gsub(out, escape_lua_pattern(cfg.password), "[redacted]")
    end
    if type(cfg.username) == "string" and type(cfg.password) == "string" and #cfg.password > 0 then
      local b64 = base64_encode(cfg.username .. ":" .. cfg.password)
      if #b64 >= 4 then
        out = string.gsub(out, escape_lua_pattern(b64), "[redacted]")
      end
    end
  end
  -- Also strip inline user:pass@ in any URL inside error messages.
  out = string.gsub(out, "([Hh][Tt][Tt][Pp][Ss]?://)[^/%s@]+@", "%1[redacted]@")
  return out
end

local function log_msg(level, text)
  if not (vlc and vlc.msg) then return end
  local fn = vlc.msg[level] or vlc.msg.info
  if fn then
    pcall(fn, "[Cross-Device Sync] " .. sanitize_text(text))
  end
end

local function percent_decode(str)
  if type(str) ~= "string" then return "" end
  local decoded = string.gsub(str, "%%(%x%x)", function(hex)
    return string.char(tonumber(hex, 16))
  end)
  return decoded
end

local function is_local_uri(uri)
  if type(uri) ~= "string" or uri == "" then return false end
  local lower = string.lower(uri)
  if string.sub(lower, 1, 7) == "file://" then return true end
  if string.sub(uri, 1, 1) == "/" then return true end
  if string.match(uri, "^[A-Za-z]:[\\/]") then return true end
  return false
end

-- Extract a normalized lowercase basename for local files so macOS, Windows,
-- and Linux paths to the same file match cleanly.
local function local_basename(uri)
  if not is_local_uri(uri) then return nil end
  local path = uri
  if string.sub(string.lower(path), 1, 7) == "file://" then
    path = string.sub(path, 8)
  end
  -- Strip query/fragment if any.
  local q = string.find(path, "[?#]")
  if q then path = string.sub(path, 1, q - 1) end
  path = percent_decode(path)
  path = string.gsub(path, "\\", "/")
  path = string.gsub(path, "/+$", "")
  local base = string.match(path, "([^/]+)$")
  if not base or base == "" then return nil end
  base = string.lower(trim(base))
  if base == "" then return nil end
  return base
end

local function platform_display()
  local p = revlc and revlc.platform or ""
  if p == "macos" then return "macOS" end
  if p == "windows" then return "Windows" end
  if p == "linux" then return "Linux" end
  return "Desktop"
end

local function default_device_name()
  local host = nil
  if os and os.getenv then
    host = os.getenv("COMPUTERNAME") or os.getenv("HOSTNAME")
  end
  host = trim(host or "")
  if host ~= "" then
    return host .. " (" .. platform_display() .. ")"
  end
  return "ReVLC (" .. platform_display() .. ")"
end

local function format_clock_time(ts)
  ts = tonumber(ts) or 0
  if ts <= 0 then return "" end
  local ok, str = pcall(os.date, "%H:%M", math.floor(ts))
  if ok and type(str) == "string" then return str end
  return ""
end

local function format_relative_time(ts)
  ts = tonumber(ts) or 0
  if ts <= 0 then return "Never" end
  local now = os.time()
  local diff = now - math.floor(ts)
  if diff < 0 then diff = 0 end
  if diff < 10 then return "Just now" end
  if diff < 60 then return tostring(diff) .. "s ago" end
  local mins = math.floor(diff / 60)
  if mins < 60 then return tostring(mins) .. " min ago" end
  local hrs = math.floor(mins / 60)
  if hrs < 24 then return tostring(hrs) .. " hr ago" end
  local ok, date_str = pcall(os.date, "%Y-%m-%d %H:%M", math.floor(ts))
  if ok and type(date_str) == "string" then return date_str end
  return tostring(math.floor(hrs / 24)) .. "d ago"
end

local function interval_index(minutes)
  for i = 1, #INTERVAL_MINUTES do
    if INTERVAL_MINUTES[i] == minutes then return i end
  end
  return 3 -- 5 min default
end

local function interval_label(minutes)
  local idx = interval_index(minutes)
  if minutes == 0 then return "Off (manual & playback events only)" end
  return "Every " .. INTERVAL_OPTIONS[idx] .. " & on playback pause/stop"
end

local function auth_mode_index(mode)
  for i = 1, #AUTH_MODES do
    if AUTH_MODES[i] == mode then return i end
  end
  return 2 -- bearer
end

local function has_credentials()
  if not cfg then return false end
  if cfg.auth_mode == "bearer" then
    return cfg.token ~= ""
  elseif cfg.auth_mode == "basic" then
    return cfg.username ~= "" or cfg.password ~= ""
  end
  return false
end

local function sync_scope_label()
  if cfg.sync_history and cfg.sync_playlists then
    return "Watch history & saved playlists"
  elseif cfg.sync_history then
    return "Watch history only"
  elseif cfg.sync_playlists then
    return "Saved playlists only"
  end
  return "Both watch history and playlists are turned off"
end

local function protocol_label()
  if cfg.mode == "webdav" then
    return "WebDAV JSON file (GET / PUT)"
  end
  local m = (cfg.rest_method == "POST") and "POST" or "PUT"
  return "REST JSON endpoint (GET / " .. m .. ")"
end

--------------------------------------------------------------------------------
-- Configuration Persistence & Activity Log
--------------------------------------------------------------------------------

local function default_config()
  return {
    url = "",
    mode = "rest", -- "rest" | "webdav"
    rest_method = "PUT", -- "PUT" | "POST"
    auth_mode = "bearer", -- "none" | "bearer" | "basic"
    token = "",
    username = "",
    password = "",
    device_name = default_device_name(),
    sync_history = true,
    sync_playlists = true,
    interval_minutes = 5,
    last_sync_at = 0,
    last_sync_status = "idle", -- "idle" | "ok" | "error"
    last_sync_error = "",
    last_pulled_history = 0,
    last_pulled_playlists = 0,
    last_pushed_history = 0,
    last_pushed_playlists = 0,
    last_total_history = 0,
    last_total_playlists = 0,
    activity_log = {},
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
  -- Normalize types defensively.
  out.url = trim(tostring(out.url or ""))
  if out.mode ~= "rest" and out.mode ~= "webdav" then out.mode = "rest" end
  if out.rest_method ~= "PUT" and out.rest_method ~= "POST" then out.rest_method = "PUT" end
  if out.auth_mode ~= "none" and out.auth_mode ~= "bearer" and out.auth_mode ~= "basic" then
    out.auth_mode = (out.mode == "webdav") and "basic" or "bearer"
  end
  out.token = tostring(out.token or "")
  out.username = tostring(out.username or "")
  out.password = tostring(out.password or "")
  out.device_name = trim(tostring(out.device_name or ""))
  if out.device_name == "" then out.device_name = default_device_name() end
  out.sync_history = out.sync_history ~= false
  out.sync_playlists = out.sync_playlists ~= false
  out.interval_minutes = tonumber(out.interval_minutes)
  if out.interval_minutes ~= 0 and out.interval_minutes ~= 1 and out.interval_minutes ~= 5 and out.interval_minutes ~= 15 then
    out.interval_minutes = 5
  end
  out.last_sync_at = tonumber(out.last_sync_at) or 0
  out.last_sync_status = tostring(out.last_sync_status or "idle")
  out.last_sync_error = sanitize_text(tostring(out.last_sync_error or ""))
  out.last_pulled_history = tonumber(out.last_pulled_history) or 0
  out.last_pulled_playlists = tonumber(out.last_pulled_playlists) or 0
  out.last_pushed_history = tonumber(out.last_pushed_history) or 0
  out.last_pushed_playlists = tonumber(out.last_pushed_playlists) or 0
  out.last_total_history = tonumber(out.last_total_history) or 0
  out.last_total_playlists = tonumber(out.last_total_playlists) or 0
  if type(out.activity_log) ~= "table" then
    out.activity_log = {}
  end
  return out
end

local function save_config()
  if not (revlc and revlc.save and cfg) then return end
  local ok, err = revlc.save(cfg)
  if not ok and err then
    log_msg("warn", "Could not save settings: " .. tostring(err))
  end
end

local function append_activity(kind, summary, detail)
  if not cfg then return end
  local entry = {
    at = os.time(),
    kind = kind or "info",
    summary = sanitize_text(summary or ""),
    detail = sanitize_text(detail or ""),
  }
  table.insert(cfg.activity_log, 1, entry)
  while #cfg.activity_log > MAX_ACTIVITY_LOG do
    table.remove(cfg.activity_log)
  end
  save_config()
end

--------------------------------------------------------------------------------
-- Deterministic Last-Write-Wins Merge Engine
--------------------------------------------------------------------------------

local function normalize_history_entry(raw)
  if type(raw) ~= "table" then return nil end
  local uri = trim(tostring(raw.uri or ""))
  if uri == "" then return nil end
  local length = round2(tonumber(raw.length) or 0)
  local position = round2(tonumber(raw.position) or 0)
  if length > 0 and position > length then
    position = length
  end
  local updated = math.floor(tonumber(raw.updated) or 0)
  if updated < 0 then updated = 0 end
  local title = trim(tostring(raw.title or ""))
  local finished = raw.finished == true
  return {
    uri = uri,
    title = title,
    position = position,
    length = length,
    updated = updated,
    finished = finished,
  }
end

local function history_entries_equal(a, b)
  if not a or not b then return false end
  if a.updated ~= b.updated then return false end
  if a.finished ~= b.finished then return false end
  if math.abs((a.position or 0) - (b.position or 0)) >= 0.5 then return false end
  if math.abs((a.length or 0) - (b.length or 0)) >= 0.5 then return false end
  if (a.title or "") ~= (b.title or "") then return false end
  return true
end

-- Build a map of local basenames -> count of distinct exact URIs across a list.
local function count_basenames(entries)
  local seen_by_base = {}
  local counts = {}
  for i = 1, #entries do
    local e = entries[i]
    local base = local_basename(e.uri)
    if base then
      if not seen_by_base[base] then
        seen_by_base[base] = {}
        counts[base] = 0
      end
      if not seen_by_base[base][e.uri] then
        seen_by_base[base][e.uri] = true
        counts[base] = counts[base] + 1
      end
    end
  end
  return counts
end

-- Choose the canonical merge key for a history entry.
-- Uses unique normalized local filename basename across OSes when unambiguous,
-- and falls back to exact URI otherwise.
local function history_key(entry, local_counts, remote_counts)
  local base = local_basename(entry.uri)
  if base then
    local lc = local_counts[base] or 0
    local rc = remote_counts[base] or 0
    if lc <= 1 and rc <= 1 then
      return "file:" .. base
    end
  end
  return "uri:" .. entry.uri
end

-- Deterministically merge two normalized history entries for the same item.
-- Last-write-wins by `updated`; on ties, prefers finished > higher position >
-- known length > non-empty title, preventing older/paused progress from
-- overwriting newer playback progress.
local function pick_history_winner(loc, rem)
  local winner, loser
  local remote_won = false

  if rem.updated > loc.updated then
    winner, loser = rem, loc
    remote_won = true
  elseif loc.updated > rem.updated then
    winner, loser = loc, rem
    remote_won = false
  else
    -- Equal timestamps: deterministic tie-breaker favoring watched progress.
    if rem.finished ~= loc.finished then
      remote_won = rem.finished
    elseif math.abs(rem.position - loc.position) >= 0.01 then
      remote_won = rem.position > loc.position
    elseif math.abs(rem.length - loc.length) >= 0.01 then
      remote_won = rem.length > loc.length
    elseif (rem.title ~= "") ~= (loc.title ~= "") then
      remote_won = (rem.title ~= "")
    else
      remote_won = rem.uri < loc.uri
    end
    if remote_won then
      winner, loser = rem, loc
    else
      winner, loser = loc, rem
    end
  end

  -- Preserve duration/title metadata if the winning side is missing them.
  local merged_length = winner.length
  if merged_length <= 0 and loser.length > 0 then
    merged_length = loser.length
  end
  local merged_title = winner.title
  if merged_title == "" and loser.title ~= "" then
    merged_title = loser.title
  end
  local merged_pos = winner.position
  if merged_length > 0 and merged_pos > merged_length then
    merged_pos = merged_length
  end

  local merged = {
    uri = winner.uri,
    title = merged_title,
    position = merged_pos,
    length = merged_length,
    updated = winner.updated,
    finished = winner.finished,
  }
  return merged, remote_won
end

-- Merge local and remote history lists.
-- Returns:
--   merged_list        : sorted array for remote snapshot
--   to_apply_local     : entries to pass to revlc.merge_history()
--   remote_changed     : true if remote snapshot needs updating
--   pushed_count       : count of items where local was newer or new to remote
local function merge_history_lists(local_raw, remote_raw)
  local local_list = {}
  local remote_list = {}

  if type(local_raw) == "table" then
    for i = 1, #local_raw do
      local e = normalize_history_entry(local_raw[i])
      if e then local_list[#local_list + 1] = e end
    end
  end
  if type(remote_raw) == "table" then
    for i = 1, #remote_raw do
      local e = normalize_history_entry(remote_raw[i])
      if e then remote_list[#remote_list + 1] = e end
    end
  end

  local local_counts = count_basenames(local_list)
  local remote_counts = count_basenames(remote_list)

  local local_map = {}
  for i = 1, #local_list do
    local e = local_list[i]
    local k = history_key(e, local_counts, remote_counts)
    local prev = local_map[k]
    if not prev then
      local_map[k] = e
    else
      local merged = pick_history_winner(prev, e)
      local_map[k] = merged
    end
  end

  local remote_map = {}
  for i = 1, #remote_list do
    local e = remote_list[i]
    local k = history_key(e, local_counts, remote_counts)
    local prev = remote_map[k]
    if not prev then
      remote_map[k] = e
    else
      local merged = pick_history_winner(prev, e)
      remote_map[k] = merged
    end
  end

  local all_keys = {}
  local seen = {}
  for k in pairs(local_map) do
    seen[k] = true
    all_keys[#all_keys + 1] = k
  end
  for k in pairs(remote_map) do
    if not seen[k] then
      seen[k] = true
      all_keys[#all_keys + 1] = k
    end
  end

  local merged_list = {}
  local to_apply_local = {}
  local remote_changed = false
  local pushed_count = 0

  for i = 1, #all_keys do
    local k = all_keys[i]
    local loc = local_map[k]
    local rem = remote_map[k]

    if loc and not rem then
      merged_list[#merged_list + 1] = loc
      remote_changed = true
      pushed_count = pushed_count + 1
    elseif rem and not loc then
      merged_list[#merged_list + 1] = rem
      to_apply_local[#to_apply_local + 1] = rem
    else
      local merged = pick_history_winner(loc, rem)
      merged_list[#merged_list + 1] = merged

      if not history_entries_equal(merged, loc) then
        -- Keep the local device's exact URI so host history updates in-place cleanly.
        to_apply_local[#to_apply_local + 1] = {
          uri = loc.uri,
          title = merged.title,
          position = merged.position,
          length = merged.length,
          updated = merged.updated,
          finished = merged.finished,
        }
      end
      if not history_entries_equal(merged, rem) then
        remote_changed = true
        pushed_count = pushed_count + 1
      end
    end
  end

  table.sort(merged_list, function(a, b)
    if a.updated ~= b.updated then
      return a.updated > b.updated
    end
    return a.uri < b.uri
  end)

  if #merged_list > MAX_HISTORY_ITEMS then
    local trimmed = {}
    for i = 1, MAX_HISTORY_ITEMS do
      trimmed[i] = merged_list[i]
    end
    merged_list = trimmed
  end

  return merged_list, to_apply_local, remote_changed, pushed_count
end

local function normalize_playlist(raw)
  if type(raw) ~= "table" then return nil end
  local id = trim(tostring(raw.id or ""))
  local name = trim(tostring(raw.name or ""))
  if id == "" and name == "" then return nil end
  if id == "" then
    id = "name:" .. string.lower(name)
  end
  if name == "" then name = "Untitled Playlist" end
  local updated = math.floor(tonumber(raw.updated) or 0)
  if updated < 0 then updated = 0 end

  local items = {}
  if type(raw.items) == "table" then
    for i = 1, #raw.items do
      local it = raw.items[i]
      if type(it) == "table" then
        local uri = trim(tostring(it.uri or ""))
        if uri ~= "" then
          items[#items + 1] = {
            uri = uri,
            title = trim(tostring(it.title or "")),
          }
        end
      end
    end
  end

  return {
    id = id,
    name = name,
    updated = updated,
    items = items,
  }
end

local function playlists_equal(a, b)
  if not a or not b then return false end
  if a.id ~= b.id or a.name ~= b.name or a.updated ~= b.updated then
    return false
  end
  if #a.items ~= #b.items then return false end
  for i = 1, #a.items do
    if a.items[i].uri ~= b.items[i].uri or a.items[i].title ~= b.items[i].title then
      return false
    end
  end
  return true
end

local function pick_playlist_winner(loc, rem)
  if rem.updated > loc.updated then
    return rem
  elseif loc.updated > rem.updated then
    return loc
  end
  -- Equal timestamps: deterministic tie-breaker.
  if #rem.items ~= #loc.items then
    return (#rem.items > #loc.items) and rem or loc
  end
  if rem.name ~= loc.name then
    return (rem.name < loc.name) and rem or loc
  end
  for i = 1, #rem.items do
    if rem.items[i].uri ~= loc.items[i].uri then
      return (rem.items[i].uri < loc.items[i].uri) and rem or loc
    end
  end
  return loc
end

local function merge_playlist_lists(local_raw, remote_raw)
  local local_map = {}
  local remote_map = {}

  if type(local_raw) == "table" then
    for i = 1, #local_raw do
      local p = normalize_playlist(local_raw[i])
      if p then
        local prev = local_map[p.id]
        local_map[p.id] = prev and pick_playlist_winner(prev, p) or p
      end
    end
  end

  if type(remote_raw) == "table" then
    for i = 1, #remote_raw do
      local p = normalize_playlist(remote_raw[i])
      if p then
        local prev = remote_map[p.id]
        remote_map[p.id] = prev and pick_playlist_winner(prev, p) or p
      end
    end
  end

  local all_ids = {}
  local seen = {}
  for id in pairs(local_map) do
    seen[id] = true
    all_ids[#all_ids + 1] = id
  end
  for id in pairs(remote_map) do
    if not seen[id] then
      seen[id] = true
      all_ids[#all_ids + 1] = id
    end
  end

  local merged_list = {}
  local to_apply_local = {}
  local remote_changed = false
  local pushed_count = 0

  for i = 1, #all_ids do
    local id = all_ids[i]
    local loc = local_map[id]
    local rem = remote_map[id]

    if loc and not rem then
      merged_list[#merged_list + 1] = loc
      remote_changed = true
      pushed_count = pushed_count + 1
    elseif rem and not loc then
      merged_list[#merged_list + 1] = rem
      to_apply_local[#to_apply_local + 1] = rem
    else
      local winner = pick_playlist_winner(loc, rem)
      merged_list[#merged_list + 1] = winner
      if not playlists_equal(winner, loc) then
        to_apply_local[#to_apply_local + 1] = winner
      end
      if not playlists_equal(winner, rem) then
        remote_changed = true
        pushed_count = pushed_count + 1
      end
    end
  end

  table.sort(merged_list, function(a, b)
    if a.updated ~= b.updated then
      return a.updated > b.updated
    end
    return a.id < b.id
  end)

  return merged_list, to_apply_local, remote_changed, pushed_count
end

--------------------------------------------------------------------------------
-- Forward declarations for UI refresh & scheduling
--------------------------------------------------------------------------------

local refresh_ui
local schedule_auto_sync
local trigger_sync

--------------------------------------------------------------------------------
-- HTTP / Sync Transport (REST JSON & WebDAV JSON)
--------------------------------------------------------------------------------

local function build_headers(include_content_type)
  local headers = {
    ["Accept"] = "application/json",
    ["Cache-Control"] = "no-cache",
  }
  if include_content_type then
    headers["Content-Type"] = "application/json"
  end
  if cfg.auth_mode == "bearer" and cfg.token ~= "" then
    headers["Authorization"] = "Bearer " .. cfg.token
  elseif cfg.auth_mode == "basic" and (cfg.username ~= "" or cfg.password ~= "") then
    headers["Authorization"] = "Basic " .. base64_encode(cfg.username .. ":" .. cfg.password)
  end
  return headers
end

local function describe_http_error(why, status)
  local clean_why = sanitize_text(tostring(why or "Request failed"))
  if status == 401 then
    return "Unauthorized (HTTP 401). Check your bearer token or username/password."
  elseif status == 403 then
    return "Forbidden (HTTP 403). Your credentials do not have access to this path."
  elseif status == 405 then
    return "Method not allowed (HTTP 405). Try switching the upload HTTP method in Settings."
  elseif status == 409 then
    return "Conflict (HTTP 409). On WebDAV, make sure the parent folder exists."
  elseif status and status >= 400 then
    return "HTTP " .. tostring(status) .. ": " .. clean_why
  end
  return clean_why
end

local function decode_remote_body(body)
  if body == nil then
    return { version = SNAPSHOT_VERSION, updated = 0, device = "", history = {}, playlists = {} }, true
  end
  if type(body) == "table" then
    return body, false
  end
  local text = trim(tostring(body))
  if text == "" then
    return { version = SNAPSHOT_VERSION, updated = 0, device = "", history = {}, playlists = {} }, true
  end
  local ok, parsed = pcall(revlc.json_decode, text)
  if not ok or type(parsed) ~= "table" then
    return nil, false, "Server returned invalid JSON. Verify the sync URL and authentication."
  end
  return parsed, false
end

local function pull_remote(done)
  revlc.fetch({
    url = cfg.url,
    method = "GET",
    headers = build_headers(false),
    json = false,
  }, function(answer, why, status)
    if not active then return end
    if answer == nil then
      if status == 404 then
        -- 404 is treated cleanly as an empty initial remote state.
        done({
          version = SNAPSHOT_VERSION,
          updated = 0,
          device = "",
          history = {},
          playlists = {},
        }, true, nil)
        return
      end
      done(nil, false, describe_http_error(why, status))
      return
    end
    local parsed, was_empty, decode_err = decode_remote_body(answer)
    if not parsed then
      done(nil, false, decode_err)
      return
    end
    done(parsed, was_empty, nil)
  end)
end

local function push_remote(snapshot, done)
  local ok_enc, encoded = pcall(revlc.json_encode, snapshot)
  if not ok_enc or type(encoded) ~= "string" then
    done(false, "Failed to encode sync snapshot as JSON.")
    return
  end
  local method = (cfg.mode == "webdav") and "PUT" or ((cfg.rest_method == "POST") and "POST" or "PUT")
  revlc.fetch({
    url = cfg.url,
    method = method,
    headers = build_headers(true),
    body = encoded,
    json = false,
  }, function(answer, why, status)
    if not active then return end
    if answer == nil then
      done(false, describe_http_error(why, status))
      return
    end
    done(true, nil)
  end)
end

local function finish_sync_cycle()
  sync_in_progress = false
  refresh_ui()
  if sync_queued and active then
    sync_queued = false
    revlc.later(2, function()
      if active then
        trigger_sync("queued")
      end
    end)
  end
end

trigger_sync = function(reason)
  if not active or not cfg then return end
  if cfg.url == "" then
    if reason == "manual" then
      revlc.notify("Configure a sync server URL first.", "error")
    end
    return
  end
  local parsed_url, url_err = parse_url(cfg.url)
  if not parsed_url then
    cfg.last_sync_status = "error"
    cfg.last_sync_error = url_err
    save_config()
    if reason == "manual" then
      revlc.notify(url_err, "error")
    end
    refresh_ui()
    return
  end
  if not cfg.sync_history and not cfg.sync_playlists then
    if reason == "manual" then
      revlc.notify("Enable Watch History or Saved Playlists in Sync Settings first.", "error")
    end
    return
  end
  if not (revlc.history and revlc.merge_history and revlc.playlists and revlc.merge_playlists and revlc.json_encode and revlc.json_decode) then
    local msg = "Cross-Device Sync requires ReVLC host API v2."
    cfg.last_sync_status = "error"
    cfg.last_sync_error = msg
    save_config()
    if reason == "manual" then revlc.notify(msg, "error") end
    refresh_ui()
    return
  end

  if sync_in_progress then
    sync_queued = true
    return
  end

  sync_in_progress = true
  test_banner = nil
  refresh_ui()

  pull_remote(function(remote, remote_was_empty, pull_err)
    if not active then return end
    if pull_err then
      cfg.last_sync_status = "error"
      cfg.last_sync_error = pull_err
      append_activity("error", "Sync pull failed", pull_err)
      log_msg("warn", "Sync pull failed (" .. safe_host_label(cfg.url) .. "): " .. pull_err)
      if reason == "manual" then
        revlc.notify("Sync failed: " .. pull_err, "error")
      end
      finish_sync_cycle()
      return
    end

    local ok_hist, local_history = pcall(revlc.history)
    if not ok_hist or type(local_history) ~= "table" then local_history = {} end

    local ok_pl, local_playlists = pcall(revlc.playlists)
    if not ok_pl or type(local_playlists) ~= "table" then local_playlists = {} end

    local remote_history = (type(remote.history) == "table") and remote.history or {}
    local remote_playlists = (type(remote.playlists) == "table") and remote.playlists or {}

    local merged_history = remote_history
    local history_to_apply = {}
    local history_remote_changed = false
    local pushed_history = 0

    if cfg.sync_history then
      merged_history, history_to_apply, history_remote_changed, pushed_history =
        merge_history_lists(local_history, remote_history)
    end

    local merged_playlists = remote_playlists
    local playlists_to_apply = {}
    local playlists_remote_changed = false
    local pushed_playlists = 0

    if cfg.sync_playlists then
      merged_playlists, playlists_to_apply, playlists_remote_changed, pushed_playlists =
        merge_playlist_lists(local_playlists, remote_playlists)
    end

    -- Apply remote changes locally.
    local pulled_history = 0
    if cfg.sync_history and #history_to_apply > 0 then
      local ok_m, count = pcall(revlc.merge_history, history_to_apply)
      if ok_m then
        pulled_history = tonumber(count) or #history_to_apply
      else
        log_msg("warn", "merge_history failed: " .. tostring(count))
      end
    end

    local pulled_playlists = 0
    if cfg.sync_playlists and #playlists_to_apply > 0 then
      local ok_m, count = pcall(revlc.merge_playlists, playlists_to_apply)
      if ok_m then
        pulled_playlists = tonumber(count) or #playlists_to_apply
      else
        log_msg("warn", "merge_playlists failed: " .. tostring(count))
      end
    end

    local should_push = history_remote_changed or playlists_remote_changed
      or (remote_was_empty and (#merged_history > 0 or #merged_playlists > 0 or reason == "manual"))
      or (tonumber(remote.version) ~= SNAPSHOT_VERSION and not remote_was_empty)

    local function complete_success(did_push)
      local now = os.time()
      cfg.last_sync_at = now
      cfg.last_sync_status = "ok"
      cfg.last_sync_error = ""
      cfg.last_pulled_history = pulled_history
      cfg.last_pulled_playlists = pulled_playlists
      cfg.last_pushed_history = did_push and pushed_history or 0
      cfg.last_pushed_playlists = did_push and pushed_playlists or 0
      cfg.last_total_history = #merged_history
      cfg.last_total_playlists = #merged_playlists

      local total_pulled = pulled_history + pulled_playlists
      local total_pushed = did_push and (pushed_history + pushed_playlists) or 0
      local summary
      local detail_parts = {}
      if cfg.sync_history then
        detail_parts[#detail_parts + 1] = string.format("History: %d pulled, %d pushed", pulled_history, did_push and pushed_history or 0)
      end
      if cfg.sync_playlists then
        detail_parts[#detail_parts + 1] = string.format("Playlists: %d pulled, %d pushed", pulled_playlists, did_push and pushed_playlists or 0)
      end
      local detail = table.concat(detail_parts, " · ")

      if total_pulled == 0 and total_pushed == 0 then
        summary = did_push and "Initialized remote sync snapshot" or "Up to date"
      else
        summary = string.format("Synced (%d pulled, %d pushed)", total_pulled, total_pushed)
      end

      -- Always log manual syncs or syncs that changed data; avoid flooding log
      -- on idle background polls when nothing changed.
      if reason == "manual" or total_pulled > 0 or total_pushed > 0 or did_push or #cfg.activity_log == 0 then
        append_activity("sync", summary, detail)
      else
        save_config()
      end

      log_msg("info", summary .. " (" .. safe_host_label(cfg.url) .. ")")
      if reason == "manual" then
        revlc.notify(summary)
      end
      finish_sync_cycle()
    end

    if not should_push then
      complete_success(false)
      return
    end

    local snapshot = {
      version = SNAPSHOT_VERSION,
      updated = os.time(),
      device = cfg.device_name,
      history = merged_history,
      playlists = merged_playlists,
    }

    push_remote(snapshot, function(ok_push, push_err)
      if not active then return end
      if not ok_push then
        cfg.last_sync_status = "error"
        cfg.last_sync_error = push_err
        append_activity("error", "Sync upload failed", push_err)
        log_msg("warn", "Sync upload failed (" .. safe_host_label(cfg.url) .. "): " .. push_err)
        if reason == "manual" then
          revlc.notify("Sync upload failed: " .. push_err, "error")
        end
        finish_sync_cycle()
        return
      end
      complete_success(true)
    end)
  end)
end

local function run_test_connection()
  if not active or not cfg or test_in_progress then return end
  local parsed, url_err = parse_url(cfg.url)
  if not parsed then
    test_banner = { text = url_err, is_error = true }
    settings_notice = test_banner
    revlc.notify(url_err, "error")
    refresh_ui()
    return
  end

  test_in_progress = true
  test_banner = nil
  settings_notice = nil
  refresh_ui()

  pull_remote(function(remote, was_empty, err)
    if not active then return end
    test_in_progress = false
    if err then
      test_banner = { text = "Connection failed: " .. err, is_error = true }
      settings_notice = test_banner
      append_activity("error", "Connection test failed", err)
      revlc.notify("Connection failed: " .. err, "error")
    else
      local msg
      if was_empty then
        msg = "Connected to " .. parsed.hostport .. " (no remote snapshot yet; first sync will create it)."
      else
        local h_count = (type(remote.history) == "table") and #remote.history or 0
        local p_count = (type(remote.playlists) == "table") and #remote.playlists or 0
        local dev = trim(tostring(remote.device or ""))
        local extra = (dev ~= "") and (" · last from " .. dev) or ""
        msg = string.format("Connected to %s (%d history, %d playlists%s).", parsed.hostport, h_count, p_count, extra)
      end
      test_banner = { text = msg, is_error = false }
      settings_notice = test_banner
      append_activity("test", "Connection test succeeded", msg)
      revlc.notify("Sync server connection OK")
    end
    refresh_ui()
  end)
end

--------------------------------------------------------------------------------
-- Auto-Sync Timer & Playback Debounce
--------------------------------------------------------------------------------

schedule_auto_sync = function()
  timer_gen = timer_gen + 1
  local my_gen = timer_gen
  if not active or not cfg then return end
  if cfg.url == "" or cfg.interval_minutes <= 0 then return end
  local delay_sec = cfg.interval_minutes * 60
  revlc.later(delay_sec, function()
    if not active or my_gen ~= timer_gen then return end
    trigger_sync("interval")
    schedule_auto_sync()
  end)
end

local function schedule_playback_sync(source)
  if not active or not cfg or cfg.url == "" then return end
  if not cfg.sync_history and not cfg.sync_playlists then return end
  debounce_gen = debounce_gen + 1
  local my_gen = debounce_gen
  revlc.later(PLAYBACK_DEBOUNCE_SECONDS, function()
    if not active or my_gen ~= debounce_gen then return end
    trigger_sync(source or "playback")
  end)
end

--------------------------------------------------------------------------------
-- UI Views
--------------------------------------------------------------------------------

local build_main_view
local build_settings_view

local function open_settings()
  if not page then return end
  url_form_error = ""
  settings_notice = nil
  settings_view = page:push(build_settings_view())
end

local function reset_and_disconnect()
  local keep_device = cfg and cfg.device_name or default_device_name()
  cfg = default_config()
  cfg.device_name = keep_device
  save_config()
  timer_gen = timer_gen + 1
  debounce_gen = debounce_gen + 1
  test_banner = nil
  settings_notice = nil
  url_form_error = ""
  revlc.notify("Disconnected from sync server")
  if page then
    page:home()
    settings_view = nil
  end
  refresh_ui()
end

local function clear_activity_log()
  if not cfg then return end
  cfg.activity_log = {}
  save_config()
  refresh_ui()
end

local function save_url_value(raw_url)
  local cleaned = trim(raw_url)
  local parsed, err = parse_url(cleaned)
  if not parsed then
    url_form_error = err
    settings_notice = { text = err, is_error = true }
    revlc.notify(err, "error")
    refresh_ui()
    return false
  end
  url_form_error = ""
  cfg.url = cleaned
  -- Auto-detect likely WebDAV paths when configuring for the first time.
  if string.find(string.lower(parsed.path), "/dav/") or string.match(string.lower(parsed.path), "%.json$") then
    if cfg.last_sync_at == 0 and cfg.mode == "rest" and string.find(string.lower(parsed.path), "dav") then
      cfg.mode = "webdav"
      if cfg.token == "" then
        cfg.auth_mode = "basic"
      end
    end
  end
  save_config()
  schedule_auto_sync()
  return true
end

build_settings_view = function()
  local blocks = {}

  if test_in_progress then
    blocks[#blocks + 1] = {
      id = "settings_status",
      kind = "note",
      text = "Testing connection to " .. safe_host_label(cfg.url) .. "...",
      busy = true,
    }
  elseif settings_notice then
    blocks[#blocks + 1] = {
      id = "settings_status",
      kind = "note",
      text = settings_notice.text,
      error = settings_notice.is_error == true,
    }
  end

  local parsed = parse_url(cfg.url)
  if parsed and parsed.scheme == "http" and not is_local_host(parsed.host) and has_credentials() then
    blocks[#blocks + 1] = {
      id = "http_warning",
      kind = "note",
      text = "Warning: You are sending credentials over unencrypted HTTP to a non-local server. Use HTTPS whenever possible.",
      error = true,
    }
  end

  blocks[#blocks + 1] = { id = "h_server", kind = "heading", text = "Server", small = true }

  blocks[#blocks + 1] = {
    id = "mode_choice",
    kind = "choice",
    label = "Protocol Mode",
    options = { "REST JSON endpoint", "WebDAV JSON file" },
    picked = (cfg.mode == "webdav") and 2 or 1,
    pick = function(i)
      cfg.mode = (i == 2) and "webdav" or "rest"
      if cfg.mode == "webdav" and cfg.auth_mode == "bearer" and cfg.token == "" then
        cfg.auth_mode = "basic"
      elseif cfg.mode == "rest" and cfg.auth_mode == "basic" and cfg.username == "" and cfg.password == "" then
        cfg.auth_mode = "bearer"
      end
      settings_notice = { text = "Protocol set to " .. protocol_label() .. ".", is_error = false }
      save_config()
      refresh_ui()
    end,
  }

  if cfg.mode == "rest" then
    blocks[#blocks + 1] = {
      id = "method_choice",
      kind = "choice",
      label = "Upload HTTP Method",
      options = { "PUT", "POST" },
      picked = (cfg.rest_method == "POST") and 2 or 1,
      pick = function(i)
        cfg.rest_method = (i == 2) and "POST" or "PUT"
        settings_notice = { text = "Upload method set to " .. cfg.rest_method .. ".", is_error = false }
        save_config()
        refresh_ui()
      end,
    }
  end

  local url_label = "Server URL"
  if cfg.url ~= "" then
    url_label = "Server URL (current: " .. safe_display_url(cfg.url) .. ")"
  end
  local url_placeholder = (cfg.mode == "webdav")
    and "https://cloud.example.com/remote.php/dav/files/user/revlc-sync.json"
    or "https://sync.example.com/revlc"

  blocks[#blocks + 1] = {
    id = "url_form",
    kind = "form",
    label = url_label,
    placeholder = url_placeholder,
    button = "Save URL",
    error = url_form_error,
    submit = function(text)
      if save_url_value(text) then
        settings_notice = { text = "Server URL saved (" .. safe_host_label(cfg.url) .. ").", is_error = false }
        revlc.notify("Server URL saved")
        refresh_ui()
      end
    end,
  }

  blocks[#blocks + 1] = { id = "h_auth", kind = "heading", text = "Authentication", small = true }

  blocks[#blocks + 1] = {
    id = "auth_choice",
    kind = "choice",
    label = "Authentication Method",
    options = AUTH_OPTIONS,
    picked = auth_mode_index(cfg.auth_mode),
    pick = function(i)
      cfg.auth_mode = AUTH_MODES[i] or "none"
      settings_notice = { text = "Authentication method set to " .. (AUTH_OPTIONS[i] or "None") .. ".", is_error = false }
      save_config()
      refresh_ui()
    end,
  }

  if cfg.auth_mode == "bearer" then
    local tok_label = (cfg.token ~= "")
      and "Bearer Token (saved - enter a new token to replace)"
      or "Bearer Token (optional)"
    blocks[#blocks + 1] = {
      id = "token_form",
      kind = "form",
      label = tok_label,
      placeholder = "Paste bearer token",
      button = "Save Token",
      secret = true,
      submit = function(text)
        cfg.token = trim(text)
        save_config()
        if cfg.token == "" then
          settings_notice = { text = "Bearer token cleared.", is_error = false }
          revlc.notify("Bearer token cleared")
        else
          settings_notice = { text = "Bearer token saved privately on this device.", is_error = false }
          revlc.notify("Bearer token saved")
        end
        refresh_ui()
      end,
    }
    if cfg.token ~= "" then
      blocks[#blocks + 1] = {
        id = "token_actions",
        kind = "list",
        look = "rows",
        items = {
          {
            icon = "check",
            title = "Bearer token configured",
            sub = "Stored privately in ReVLC extension data and never logged.",
            buttons = {
              {
                title = "Clear Token",
                icon = "trash",
                confirm = "Remove the saved bearer token?",
                pressed = function()
                  cfg.token = ""
                  save_config()
                  settings_notice = { text = "Bearer token removed.", is_error = false }
                  revlc.notify("Bearer token removed")
                  refresh_ui()
                end,
              },
            },
          },
        },
      }
    end
  elseif cfg.auth_mode == "basic" then
    local user_label = (cfg.username ~= "")
      and ("Username (current: " .. cfg.username .. ")")
      or "Username"
    blocks[#blocks + 1] = {
      id = "user_form",
      kind = "form",
      label = user_label,
      placeholder = "WebDAV or HTTP username",
      button = "Save Username",
      submit = function(text)
        cfg.username = trim(text)
        save_config()
        settings_notice = { text = "Username saved.", is_error = false }
        revlc.notify("Username saved")
        refresh_ui()
      end,
    }
    local pass_label = (cfg.password ~= "")
      and "Password (saved - enter a new password to replace)"
      or "Password / App Password"
    blocks[#blocks + 1] = {
      id = "pass_form",
      kind = "form",
      label = pass_label,
      placeholder = "Enter password or app password",
      button = "Save Password",
      secret = true,
      submit = function(text)
        cfg.password = text or ""
        save_config()
        if cfg.password == "" then
          settings_notice = { text = "Password cleared.", is_error = false }
          revlc.notify("Password cleared")
        else
          settings_notice = { text = "Password saved privately on this device.", is_error = false }
          revlc.notify("Password saved")
        end
        refresh_ui()
      end,
    }
    if cfg.username ~= "" or cfg.password ~= "" then
      blocks[#blocks + 1] = {
        id = "basic_actions",
        kind = "list",
        look = "rows",
        items = {
          {
            icon = "check",
            title = "Basic credentials configured",
            sub = "Encoded as HTTP Basic Auth and never logged in plaintext.",
            buttons = {
              {
                title = "Clear Credentials",
                icon = "trash",
                confirm = "Remove the saved username and password?",
                pressed = function()
                  cfg.username = ""
                  cfg.password = ""
                  save_config()
                  settings_notice = { text = "Saved credentials removed.", is_error = false }
                  revlc.notify("Credentials removed")
                  refresh_ui()
                end,
              },
            },
          },
        },
      }
    end
  end

  blocks[#blocks + 1] = { id = "h_behavior", kind = "heading", text = "Sync Behavior", small = true }

  blocks[#blocks + 1] = {
    id = "device_form",
    kind = "form",
    label = "Device Name (current: " .. cfg.device_name .. ")",
    placeholder = "e.g. Living Room Mac",
    button = "Save Name",
    submit = function(text)
      local name = trim(text)
      if name == "" then
        name = default_device_name()
      end
      cfg.device_name = name
      save_config()
      settings_notice = { text = "Device name updated to " .. cfg.device_name .. ".", is_error = false }
      revlc.notify("Device name saved")
      refresh_ui()
    end,
  }

  blocks[#blocks + 1] = {
    id = "interval_choice",
    kind = "choice",
    label = "Auto-Sync Interval",
    options = INTERVAL_OPTIONS,
    picked = interval_index(cfg.interval_minutes),
    pick = function(i)
      cfg.interval_minutes = INTERVAL_MINUTES[i] or 5
      save_config()
      schedule_auto_sync()
      settings_notice = { text = "Auto-sync set to " .. (INTERVAL_OPTIONS[i] or "5 min") .. ".", is_error = false }
      refresh_ui()
    end,
  }

  blocks[#blocks + 1] = {
    id = "toggles_list",
    kind = "list",
    look = "rows",
    items = {
      {
        icon = "sync",
        title = "Sync Watch History",
        sub = "Merge playback positions and watched status across devices (last-write-wins).",
        switch = {
          on = cfg.sync_history,
          tip = "Include watch history in sync",
          changed = function(on)
            cfg.sync_history = on == true
            save_config()
            refresh_ui()
          end,
        },
      },
      {
        icon = "sync",
        title = "Sync Saved Playlists",
        sub = "Keep named ReVLC playlists synchronized across devices.",
        switch = {
          on = cfg.sync_playlists,
          tip = "Include saved playlists in sync",
          changed = function(on)
            cfg.sync_playlists = on == true
            save_config()
            refresh_ui()
          end,
        },
      },
    },
  }

  blocks[#blocks + 1] = { id = "h_reset", kind = "heading", text = "Disconnect", small = true }

  blocks[#blocks + 1] = {
    id = "reset_list",
    kind = "list",
    look = "rows",
    items = {
      {
        icon = "trash",
        title = "Reset & Disconnect",
        sub = "Clears server URL, credentials, and local sync log. Data on your server is not deleted.",
        bad = true,
        buttons = {
          {
            title = "Disconnect",
            icon = "trash",
            confirm = "Disconnect from the sync server and clear saved credentials on this device?",
            pressed = reset_and_disconnect,
          },
        },
      },
    },
  }

  return {
    back = "Sync",
    buttons = {
      {
        title = "Test Connection",
        icon = "check",
        disabled = test_in_progress or cfg.url == "",
        pressed = run_test_connection,
      },
    },
    blocks = blocks,
  }
end

build_main_view = function()
  if cfg.url == "" then
    return {
      blocks = {
        {
          id = "empty_setup",
          kind = "empty",
          icon = "sync",
          title = "Cross-Device Sync",
          text = "Point ReVLC at your own REST JSON endpoint or WebDAV file to sync watch progress and saved playlists across macOS, Windows, and Linux.",
          form = {
            label = "Server URL",
            placeholder = "https://sync.example.com/revlc",
            button = "Save & Continue",
            error = url_form_error,
            submit = function(text)
              if save_url_value(text) then
                revlc.notify("Server URL saved. Configure auth in Settings or click Sync Now.")
                refresh_ui()
              end
            end,
          },
          button = {
            title = "Open Settings",
            icon = "settings",
            pressed = open_settings,
          },
        },
        {
          id = "setup_info",
          kind = "list",
          label = "Supported self-hosted backends",
          look = "rows",
          items = {
            {
              icon = "server",
              title = "REST JSON endpoint",
              sub = "Simple GET + PUT/POST JSON endpoint with optional Bearer token (see docs/sync-server.md for 40-line Node.js & Python servers).",
            },
            {
              icon = "cloud",
              title = "WebDAV JSON file",
              sub = "Works directly with Nextcloud, OwnCloud, Caddy WebDAV, or rclone using HTTP Basic Auth or a Bearer token.",
            },
          },
        },
      },
    }
  end

  local blocks = {}
  local host = safe_host_label(cfg.url)

  if sync_in_progress then
    blocks[#blocks + 1] = {
      id = "live_banner",
      kind = "note",
      text = "Syncing with " .. host .. "...",
      busy = true,
    }
  elseif test_in_progress then
    blocks[#blocks + 1] = {
      id = "live_banner",
      kind = "note",
      text = "Testing connection to " .. host .. "...",
      busy = true,
    }
  elseif test_banner then
    blocks[#blocks + 1] = {
      id = "live_banner",
      kind = "note",
      text = test_banner.text,
      error = test_banner.is_error == true,
    }
  elseif cfg.last_sync_status == "error" and cfg.last_sync_error ~= "" then
    blocks[#blocks + 1] = {
      id = "live_banner",
      kind = "note",
      text = "Last sync error: " .. cfg.last_sync_error,
      error = true,
      button = {
        title = "Retry",
        icon = "refresh",
        pressed = function() trigger_sync("manual") end,
      },
    }
  end

  local status_badge = "Ready"
  if sync_in_progress then
    status_badge = "Syncing"
  elseif cfg.last_sync_status == "ok" then
    status_badge = "Connected"
  elseif cfg.last_sync_status == "error" then
    status_badge = "Error"
  end

  local last_sync_sub
  if cfg.last_sync_at > 0 then
    last_sync_sub = string.format(
      "%d history, %d playlists · last run: %d pulled, %d pushed",
      cfg.last_total_history,
      cfg.last_total_playlists,
      cfg.last_pulled_history + cfg.last_pulled_playlists,
      cfg.last_pushed_history + cfg.last_pushed_playlists
    )
  else
    last_sync_sub = "Click Sync Now to run your first merge"
  end

  local auth_summary = "No auth"
  if cfg.auth_mode == "bearer" and cfg.token ~= "" then
    auth_summary = "Bearer token set"
  elseif cfg.auth_mode == "basic" and (cfg.username ~= "" or cfg.password ~= "") then
    auth_summary = "Basic auth (" .. (cfg.username ~= "" and cfg.username or "configured") .. ")"
  end

  blocks[#blocks + 1] = { id = "h_status", kind = "heading", text = "Connection", small = true }

  blocks[#blocks + 1] = {
    id = "status_list",
    kind = "list",
    look = "rows",
    items = {
      {
        icon = (cfg.mode == "webdav") and "cloud" or "server",
        label = "Server",
        title = host,
        sub = protocol_label() .. " · " .. auth_summary,
        status = status_badge,
        bad = cfg.last_sync_status == "error",
        busy = sync_in_progress,
      },
      {
        icon = "info",
        label = "Device",
        title = cfg.device_name,
        sub = platform_display() .. " · " .. sync_scope_label(),
      },
      {
        icon = "sync",
        label = "Last sync",
        title = format_relative_time(cfg.last_sync_at),
        sub = last_sync_sub,
        ["end"] = format_clock_time(cfg.last_sync_at),
      },
      {
        icon = "refresh",
        label = "Auto-sync",
        title = interval_label(cfg.interval_minutes),
        sub = "Also syncs on startup and playback pause/stop",
        buttons = {
          {
            title = "Configure",
            icon = "settings",
            pressed = open_settings,
          },
        },
      },
    },
  }

  local log_heading = {
    id = "h_activity",
    kind = "heading",
    text = "Recent Activity",
    small = true,
  }
  if #cfg.activity_log > 0 then
    log_heading.button = {
      title = "Clear",
      icon = "trash",
      pressed = clear_activity_log,
    }
  end
  blocks[#blocks + 1] = log_heading

  if #cfg.activity_log == 0 then
    blocks[#blocks + 1] = {
      id = "activity_empty",
      kind = "note",
      text = "No sync activity yet. Click Sync Now or Test Connection above.",
    }
  else
    local log_items = {}
    for i = 1, #cfg.activity_log do
      local entry = cfg.activity_log[i]
      local icon = "sync"
      if entry.kind == "error" then
        icon = "warning"
      elseif entry.kind == "test" then
        icon = "check"
      elseif entry.kind == "info" then
        icon = "info"
      end
      log_items[#log_items + 1] = {
        icon = icon,
        title = entry.summary or "",
        sub = entry.detail or "",
        ["end"] = format_clock_time(entry.at),
        bad = entry.kind == "error",
      }
    end
    blocks[#blocks + 1] = {
      id = "activity_list",
      kind = "list",
      look = "rows",
      items = log_items,
    }
  end

  return {
    buttons = {
      {
        title = "Sync Now",
        icon = "refresh",
        disabled = sync_in_progress,
        pressed = function() trigger_sync("manual") end,
      },
      {
        title = "Test Connection",
        icon = "check",
        disabled = sync_in_progress or test_in_progress,
        pressed = run_test_connection,
      },
      {
        title = "Settings",
        icon = "settings",
        pressed = open_settings,
      },
    },
    blocks = blocks,
  }
end

refresh_ui = function()
  if not active or not cfg then return end
  if main_view and main_view:is_open() then
    main_view:show(build_main_view())
  end
  if settings_view and settings_view:is_open() then
    settings_view:show(build_settings_view())
  end
end

--------------------------------------------------------------------------------
-- Extension Lifecycle & VLC Playback Hooks
--------------------------------------------------------------------------------

function activate()
  if not revlc then
    log_msg("err", "Cross-Device Sync requires ReVLC's revlc extension API.")
    return
  end

  active = true
  cfg = load_config()

  page = revlc.page{
    title = "Sync",
    icon = "sync",
    opened = function()
      if not active then return end
      settings_view = nil
      main_view = page:reset(build_main_view())
    end,
  }

  -- Schedule periodic auto-sync and a short delayed startup sync if configured.
  schedule_auto_sync()
  if cfg.url ~= "" and (cfg.sync_history or cfg.sync_playlists) then
    revlc.later(STARTUP_SYNC_DELAY, function()
      if active then
        trigger_sync("startup")
      end
    end)
  end

  log_msg("info", "Cross-Device Sync activated.")
end

function deactivate()
  active = false
  timer_gen = timer_gen + 1
  debounce_gen = debounce_gen + 1
  if page then
    pcall(function() page:remove() end)
    page = nil
  end
  main_view = nil
  settings_view = nil
  log_msg("info", "Cross-Device Sync deactivated.")
end

function close()
  -- No vlc.dialog used; sidebar page manages its own lifecycle.
end

-- Called when playback state changes:
-- 1 = opening, 2 = playing, 3 = paused, 4 = stopped/ended, 5 = error.
function playing_changed(status)
  if not active then return end
  if status == 3 or status == 4 then
    schedule_playback_sync(status == 3 and "pause" or "stop")
  elseif status == nil and vlc and vlc.input and not vlc.input.is_playing() then
    schedule_playback_sync("stop")
  end
end

-- Called when the active media item changes or closes.
function input_changed()
  if not active then return end
  schedule_playback_sync("media_change")
end
