--[[
Trakt Sync for ReVLC
Automatic movie and TV episode scrobbling, OAuth Device Code sign-in, and
playback progress / watch history sync with Trakt.tv (API v2).

Users supply their own Trakt Client ID and Client Secret in the add-on UI.
Credentials and OAuth tokens are stored privately via revlc.save().
Strict Lua 5.1 compatible.
]]

local API_BASE = "https://api.trakt.tv"
local APP_VERSION = "1.2.0"
local USER_AGENT = "ReVLC-TraktSync/" .. APP_VERSION
local OOB_REDIRECT = "urn:ietf:wg:oauth:2.0:oob"
local CREATE_APP_URL = "https://trakt.tv/oauth/applications/new"

local TICK_SECONDS = 10
local TOKEN_REFRESH_MARGIN = 300
local MAX_ACTIVITY = 20
local MAX_SEARCH_CACHE = 200
local NEGATIVE_CACHE_TTL = 300
local START_KEEPALIVE_SECONDS = 900
local THRESHOLD_OPTIONS = { 75, 80, 85, 90 }
local THRESHOLD_LABELS = { "75%", "80%", "85%", "90%" }

function descriptor()
  return {
    title = "Trakt Sync",
    version = APP_VERSION,
    author = "ReVLC",
    shortdesc = "Marks what you watch on Trakt",
    description = "Marks the films and episodes you watch on Trakt, and brings where you stopped on your other devices into ReVLC.",
    capabilities = { "input-listener", "playing-listener", "meta-listener" },
  }
end

-- State ---------------------------------------------------------------------

local state = {
  alive = false,
  page = nil,
  main_view = nil,
  settings_view = nil,

  -- Persisted config
  cfg = {
    client_id = "",
    client_secret = "",
    auto_scrobble = true,
    threshold = 80,
  },

  -- Persisted OAuth & profile
  auth = {
    access_token = "",
    refresh_token = "",
    expires_at = 0,
    username = "",
    name = "",
    vip = false,
  },

  -- Transient OAuth Device Code flow
  auth_flow = nil,
  auth_seq = 0,
  auth_error = nil,
  refreshing = false,
  refresh_waiters = {},

  -- Form feedback messages
  form_err_id = "",
  form_err_secret = "",
  saved_forms = {}, -- settings form id -> how often it was saved
  last_error = nil,

  -- Playback & scrobbling session
  session = nil,
  session_seq = 0,
  tick_seq = 0,
  search_cache = {},
  search_cache_count = 0,

  -- Sync state
  syncing = false,
  last_sync_at = 0,
  last_sync_summary = "",
  sync_error = nil,
  remote_playback = {},
  remote_history = {},

  -- Persisted recent scrobble activity (newest first, max 20)
  activity = {},
}

-- Forward declarations
local render_main, render_settings, open_settings_view
local save_state, log_activity
local start_device_auth, cancel_device_auth, sign_out
local fetch_user_profile, sync_now
local resolve_session_media, sync_playback_state, start_or_update_session

-- Utility helpers -----------------------------------------------------------

local function trim(s)
  if type(s) ~= "string" then return "" end
  return (s:gsub("^%s+", ""):gsub("%s+$", ""))
end

local function text(v)
  if type(v) == "string" then return trim(v) end
  if type(v) == "number" then
    if v == math.floor(v) then return string.format("%d", v) end
    return tostring(v)
  end
  return ""
end

local function clamp(n, lo, hi)
  if n < lo then return lo end
  if n > hi then return hi end
  return n
end

local function round2(n)
  return math.floor(n * 100 + 0.5) / 100
end

local function joined(...)
  local out = {}
  for i = 1, select("#", ...) do
    local s = select(i, ...)
    if type(s) == "string" and s ~= "" then
      out[#out + 1] = s
    end
  end
  return table.concat(out, " · ")
end

local function url_encode(s)
  s = tostring(s or "")
  if vlc and vlc.strings and vlc.strings.encode_uri_component then
    return vlc.strings.encode_uri_component(s)
  end
  return (s:gsub("([^%w%-_%.~])", function(c)
    return string.format("%%%02X", string.byte(c))
  end))
end

local function url_decode(s)
  s = tostring(s or "")
  if vlc and vlc.strings and vlc.strings.decode_uri then
    return vlc.strings.decode_uri(s)
  end
  return (s:gsub("%%(%x%x)", function(hex)
    return string.char(tonumber(hex, 16))
  end))
end

local function mask_id(s)
  s = trim(s)
  if s == "" then return "Not set" end
  if #s <= 10 then return string.rep("*", #s) end
  return s:sub(1, 6) .. "…" .. s:sub(-4)
end

local function format_duration(seconds)
  seconds = math.floor(tonumber(seconds) or 0)
  if seconds < 0 then seconds = 0 end
  local h = math.floor(seconds / 3600)
  local m = math.floor((seconds % 3600) / 60)
  local s = seconds % 60
  if h > 0 then
    return string.format("%d:%02d:%02d", h, m, s)
  end
  return string.format("%d:%02d", m, s)
end

-- Parse ISO 8601 UTC timestamp ("YYYY-MM-DDTHH:MM:SS.000Z") to Unix seconds.
local function parse_iso_utc(iso)
  if type(iso) ~= "string" then return nil end
  local y, mo, d, h, mi, se = iso:match("^(%d%d%d%d)-(%d%d)-(%d%d)[T ](%d%d):(%d%d):(%d%d)")
  if not y then
    y, mo, d = iso:match("^(%d%d%d%d)-(%d%d)-(%d%d)")
    if not y then return nil end
    h, mi, se = 0, 0, 0
  end
  y, mo, d = tonumber(y), tonumber(mo), tonumber(d)
  h, mi, se = tonumber(h) or 0, tonumber(mi) or 0, tonumber(se) or 0
  if mo <= 2 then
    y = y - 1
    mo = mo + 12
  end
  local days = 365 * y + math.floor(y / 4) - math.floor(y / 100) + math.floor(y / 400)
    + math.floor((153 * (mo - 3) + 2) / 5) + d - 719469
  return days * 86400 + h * 3600 + mi * 60 + se
end

local function format_time_short(ts)
  ts = tonumber(ts) or 0
  if ts <= 0 then return "" end
  local diff = os.time() - ts
  if diff >= 0 and diff < 60 then return "just now" end
  if diff >= 0 and diff < 3600 then
    return tostring(math.floor(diff / 60)) .. "m ago"
  end
  if diff >= 0 and diff < 86400 then
    return tostring(math.floor(diff / 3600)) .. "h ago"
  end
  return (os.date("%d %b", ts):gsub("^0", ""))
end

local function format_clock(ts)
  ts = tonumber(ts) or 0
  if ts <= 0 then return "" end
  local diff = os.time() - ts
  if diff >= 0 and diff < 86400 then
    return os.date("%H:%M", ts)
  end
  return (os.date("%d %b %H:%M", ts):gsub("^0", ""))
end

local function threshold_index(val)
  for i, v in ipairs(THRESHOLD_OPTIONS) do
    if v == val then return i end
  end
  return 2 -- default 80%
end

local function is_signed_in()
  return state.auth.access_token ~= "" or state.auth.refresh_token ~= ""
end

local function has_credentials()
  return state.cfg.client_id ~= "" and state.cfg.client_secret ~= ""
end

local function log_info(msg)
  if vlc and vlc.msg and vlc.msg.info then
    vlc.msg.info("[Trakt Sync] " .. tostring(msg))
  end
end

local function log_warn(msg)
  if vlc and vlc.msg and vlc.msg.warn then
    vlc.msg.warn("[Trakt Sync] " .. tostring(msg))
  end
end

-- Persistence & Activity Log ------------------------------------------------

local function load_state()
  local saved = revlc.load()
  if type(saved) ~= "table" then return end

  if type(saved.cfg) == "table" then
    state.cfg.client_id = text(saved.cfg.client_id)
    state.cfg.client_secret = text(saved.cfg.client_secret)
    if type(saved.cfg.auto_scrobble) == "boolean" then
      state.cfg.auto_scrobble = saved.cfg.auto_scrobble
    end
    local th = tonumber(saved.cfg.threshold)
    if th then
      state.cfg.threshold = THRESHOLD_OPTIONS[threshold_index(th)]
    end
  end

  if type(saved.auth) == "table" then
    state.auth.access_token = text(saved.auth.access_token)
    state.auth.refresh_token = text(saved.auth.refresh_token)
    state.auth.expires_at = tonumber(saved.auth.expires_at) or 0
    state.auth.username = text(saved.auth.username)
    state.auth.name = text(saved.auth.name)
    state.auth.vip = saved.auth.vip == true
  end

  if type(saved.activity) == "table" then
    local list = {}
    for i = 1, math.min(#saved.activity, MAX_ACTIVITY) do
      local e = saved.activity[i]
      if type(e) == "table" and type(e.title) == "string" then
        list[#list + 1] = {
          at = tonumber(e.at) or 0,
          icon = text(e.icon) ~= "" and text(e.icon) or "info",
          title = text(e.title),
          detail = text(e.detail),
          is_error = e.is_error == true,
        }
      end
    end
    state.activity = list
  end
end

-- Says in the list of add-ons that signing in is still to be done.
local function update_setup()
  if revlc.setup then
    revlc.setup(not is_signed_in() and "sign in to Trakt to start syncing" or nil)
  end
end

function save_state()
  update_setup()
  local ok, why = revlc.save({
    cfg = {
      client_id = state.cfg.client_id,
      client_secret = state.cfg.client_secret,
      auto_scrobble = state.cfg.auto_scrobble,
      threshold = state.cfg.threshold,
    },
    auth = {
      access_token = state.auth.access_token,
      refresh_token = state.auth.refresh_token,
      expires_at = state.auth.expires_at,
      username = state.auth.username,
      name = state.auth.name,
      vip = state.auth.vip,
    },
    activity = state.activity,
  })
  if not ok then
    log_warn("Failed to save state: " .. tostring(why))
  end
end

function log_activity(icon, title, detail, is_error)
  local entry = {
    at = os.time(),
    icon = icon or "info",
    title = text(title) ~= "" and text(title) or "Trakt Sync",
    detail = text(detail),
    is_error = is_error == true,
  }
  table.insert(state.activity, 1, entry)
  while #state.activity > MAX_ACTIVITY do
    table.remove(state.activity)
  end
  save_state()
  render_main()
end

-- Smart Media Identification & Filename Parser ------------------------------

local VIDEO_EXTS = {
  mkv = true, mp4 = true, avi = true, m4v = true, mov = true, webm = true,
  ts = true, m2ts = true, wmv = true, flv = true, mpg = true, mpeg = true,
  ogm = true, ogv = true, iso = true, vob = true, divx = true, ["3gp"] = true,
}

local RELEASE_STOP_WORDS = {
  ["2160p"] = true, ["1080p"] = true, ["1080i"] = true, ["720p"] = true,
  ["576p"] = true, ["480p"] = true, ["4k"] = true, ["uhd"] = true,
  ["hdr"] = true, ["hdr10"] = true, ["hdr10plus"] = true, ["dv"] = true,
  ["dovi"] = true, ["dolby"] = true, ["bluray"] = true, ["blu-ray"] = true,
  ["bdrip"] = true, ["brrip"] = true, ["webrip"] = true, ["web-dl"] = true,
  ["webdl"] = true, ["web"] = true, ["hdtv"] = true, ["pdtv"] = true,
  ["dvdrip"] = true, ["dvdscr"] = true, ["remux"] = true, ["x264"] = true,
  ["x265"] = true, ["h264"] = true, ["h265"] = true, ["hevc"] = true,
  ["avc"] = true, ["av1"] = true, ["xvid"] = true, ["divx"] = true,
  ["aac"] = true, ["aac2"] = true, ["ac3"] = true, ["eac3"] = true,
  ["ddp"] = true, ["ddp5"] = true, ["dd5"] = true, ["dts"] = true,
  ["dtshd"] = true, ["truehd"] = true, ["atmos"] = true, ["flac"] = true,
  ["10bit"] = true, ["8bit"] = true, ["repack"] = true, ["proper"] = true,
  ["extended"] = true, ["unrated"] = true, ["uncut"] = true, ["remastered"] = true,
  ["directors"] = true, ["internal"] = true, ["multi"] = true, ["dual"] = true,
  ["subbed"] = true, ["dubbed"] = true, ["nf"] = true, ["amzn"] = true,
  ["dsnp"] = true, ["atvp"] = true, ["hmax"] = true, ["max"] = true,
}

local GENERIC_FOLDERS = {
  movies = true, movie = true, films = true, film = true, videos = true,
  video = true, downloads = true, download = true, desktop = true, media = true,
  shows = true, tv = true, ["tv shows"] = true, series = true, anime = true,
  extras = true, specials = true, featurettes = true, samples = true,
}

local function strip_extension(name)
  local base, ext = name:match("^(.*)%.([%w]+)$")
  if base and ext and VIDEO_EXTS[ext:lower()] then
    return base
  end
  return name
end

-- What characters beyond ASCII count as when titles are compared: small letters
-- for capitals, a space for punctuation, nothing for apostrophes. Lua's own
-- patterns see bytes, so they can't tell these characters apart.
local SAME_AS = {}
do
  local function each(chars)
    return chars:gmatch("[\194-\244][\128-\191]*")
  end
  local small = each("àáâãäåæçèéêëìíîïðñòóôõöøùúûüýþāăąćčďđēęěğīłńňōőœřśşšťūůűźżžάέήίόύώαβγδεζηθικλμνξοπρστυφχψωабвгдежзийклмнопрстуфхцчшщъыьэюяёєіїґў")
  for capital in each("ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏÐÑÒÓÔÕÖØÙÚÛÜÝÞĀĂĄĆČĎĐĒĘĚĞĪŁŃŇŌŐŒŘŚŞŠŤŪŮŰŹŻŽΆΈΉΊΌΎΏΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟΠΡΣΤΥΦΧΨΩАБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯЁЄІЇҐЎ") do
    SAME_AS[capital] = small()
  end
  for mark in each("\194\160“”„«»‹›–—‐‑−…·•¡¿　、。，．・：；！？「」『』（）［］【】《》〈〉～〜") do
    SAME_AS[mark] = " "
  end
  for mark in each("’‘ʼ＇´") do
    SAME_AS[mark] = ""
  end
end

local function normalize_match_title(s)
  s = trim(tostring(s or "")):lower()
  s = s:gsub("[\194-\244][\128-\191]*", SAME_AS)
  s = s:gsub("['`]", "")
  s = s:gsub("[^%w\128-\255]+", " ")
  s = s:gsub("^%s+", ""):gsub("%s+$", "")
  return s
end

local function clean_title_tokens(raw)
  local s = trim(raw or "")
  -- Strip leading release-group brackets like "[SubsPlease] " when followed by text
  s = s:gsub("^%b[]%s*", "")
  -- Replace dots and underscores with spaces
  s = s:gsub("[%.%_]+", " ")
  -- Remove bracketed release tags at the end
  s = s:gsub("%s*%b[]%s*$", "")
  -- Strip trailing hyphens, dashes, colons, open brackets
  local before
  repeat
    before = s
    s = s:gsub("[%s%-:%(%[]+$", "")
    s = s:gsub("–$", "")
  until s == before
  s = s:gsub("%s+", " ")
  return trim(s)
end

local function extract_trailing_year(s)
  -- Match "(2023)" or " 2023" at the end of a title
  local before, yr = s:match("^(.-)%s*%((19%d%d)%)%s*$")
  if not before then
    before, yr = s:match("^(.-)%s*%((20%d%d)%)%s*$")
  end
  if not before then
    before, yr = s:match("^(.-)%s+(19%d%d)%s*$")
  end
  if not before then
    before, yr = s:match("^(.-)%s+(20%d%d)%s*$")
  end
  if before and trim(before) ~= "" and yr then
    return trim(before), tonumber(yr)
  end
  return s, nil
end

local function cut_at_release_tags(s)
  local tokens = {}
  for tok in s:gmatch("%S+") do
    local lower = tok:lower():gsub("^[%(%[]+", ""):gsub("[%)%]]+$", "")
    local is_resolution = lower:match("^%d%d%d%d?x%d%d%d%d?$") ~= nil
    if #tokens > 0 and (RELEASE_STOP_WORDS[lower] or is_resolution) then
      break
    end
    tokens[#tokens + 1] = tok
  end
  return clean_title_tokens(table.concat(tokens, " "))
end

local function uri_path_segments(uri)
  if type(uri) ~= "string" or uri == "" then return {} end
  local path = uri:gsub("^file://localhost", ""):gsub("^file://", "")
  path = path:gsub("^https?://[^/]+", "")
  path = path:gsub("[?#].*$", "")
  path = url_decode(path)
  local segs = {}
  for part in path:gmatch("[^/\\]+") do
    if part ~= "" then
      segs[#segs + 1] = part
    end
  end
  return segs
end

local function parent_show_from_uri(uri)
  local segs = uri_path_segments(uri)
  if #segs < 2 then return "" end
  for i = #segs - 1, math.max(1, #segs - 3), -1 do
    local folder = clean_title_tokens(segs[i])
    local lower = folder:lower()
    local is_season = lower:match("^season%s*%d+$") ~= nil
      or lower:match("^s%d+$") ~= nil
      or lower:match("^series%s*%d+$") ~= nil
    if folder ~= "" and not is_season and not GENERIC_FOLDERS[lower] then
      return folder
    end
  end
  return ""
end

local function has_episode_boundary(work, e_pos)
  local after = work:sub(e_pos + 1, e_pos + 1)
  if after == "" then return true end
  if after:match("[%s%.%_%-%)%]]") then return true end
  -- Multi-episode formats like S01E02E03
  if after:lower() == "e" and work:sub(e_pos + 2, e_pos + 2):match("%d") then
    return true
  end
  return false
end

local function parse_episode_from_string(raw, fallback_show)
  local s = strip_extension(trim(raw or ""))
  if s == "" then return nil end

  -- Strip leading [Group] tag before matching
  local work = s:gsub("^%b[]%s*", "")

  local prefix, season_s, ep_s, is_x_pattern
  local function try_pat(pat, has_prefix, x_pat)
    local p1, p2, c1, c2, c3 = work:find(pat)
    if not p1 or not has_episode_boundary(work, p2) then return false end
    if has_prefix then
      prefix, season_s, ep_s = c1, c2, c3
    else
      prefix, season_s, ep_s = "", c1, c2
    end
    is_x_pattern = x_pat
    return true
  end

  -- Pattern 1: S01E02, S1.E2, S01 E02, S01-E02
  if not try_pat("^(.-)[%.%s_%-%(%[]+[Ss](%d%d?)[%.%s_%-]*[Ee](%d%d%d?)", true, false) then
    if not try_pat("^[Ss](%d%d?)[%.%s_%-]*[Ee](%d%d%d?)", false, false) then
      -- Pattern 2: 1x02, 01x02
      if not try_pat("^(.-)[%.%s_%-%(%[]+(%d%d?)[Xx](%d%d%d?)", true, true) then
        if not try_pat("^(%d%d?)[Xx](%d%d%d?)", false, true) then
          -- Pattern 3: Season 1 Episode 2
          if not try_pat("^(.-)[%.%s_%-]+[Ss]eason[%.%s_%-]*(%d%d?)[%.%s_%-]+[Ee]pisode[%.%s_%-]*(%d%d%d?)", true, false) then
            try_pat("^[Ss]eason[%.%s_%-]*(%d%d?)[%.%s_%-]+[Ee]pisode[%.%s_%-]*(%d%d%d?)", false, false)
          end
        end
      end
    end
  end

  if not season_s then return nil end

  local season = tonumber(season_s)
  local episode = tonumber(ep_s)
  if not season or not episode or season > 99 or episode > 999 then return nil end

  -- Avoid mistaking aspect ratios like 16x9 or 4x3 for Season x Episode
  if is_x_pattern and #ep_s == 1 and ((season == 16 and episode == 9) or (season == 4 and episode == 3)) then
    return nil
  end

  local show = clean_title_tokens(prefix or "")
  if show == "" and fallback_show and fallback_show ~= "" then
    show = clean_title_tokens(fallback_show)
  end
  if show == "" then return nil end

  local show_clean, year = extract_trailing_year(show)
  show_clean = cut_at_release_tags(show_clean)
  if show_clean == "" then return nil end

  return {
    kind = "episode",
    show = show_clean,
    year = year,
    season = season,
    episode = episode,
    key = "ep:" .. normalize_match_title(show_clean) .. ":s" .. season .. "e" .. episode,
  }
end

local function parse_movie_from_string(raw, fallback_year)
  local s = strip_extension(trim(raw or ""))
  if s == "" then return nil end

  -- Remove leading [Group] tag if followed by more content
  local work = s:gsub("^%b[]%s*", "")
  -- Replace dots and underscores with spaces so token/year matching is uniform
  local spaced = work:gsub("[%.%_]+", " ")

  local max_year = (tonumber(os.date("%Y")) or 2030) + 1
  -- Find the best 4-digit release year (1900..max_year) that is NOT at position 1 and NOT a resolution like 1920x1080
  local best_pos, best_year = nil, nil
  local init = 1
  while true do
    local p1, p2, yr_str = spaced:find("([12][09]%d%d)", init)
    if not p1 then break end
    local yr = tonumber(yr_str)
    local prev_ch = p1 > 1 and spaced:sub(p1 - 1, p1 - 1) or ""
    local next_ch = p2 < #spaced and spaced:sub(p2 + 1, p2 + 1) or ""
    local valid_prev = prev_ch == "" or prev_ch:match("[%s%(%[%-]") ~= nil
    local valid_next = next_ch == "" or next_ch:match("[%s%)%]%-]") ~= nil
    local is_res = next_ch:lower() == "x" or next_ch:lower() == "p"
    if p1 > 1 and yr and yr >= 1900 and yr <= max_year and valid_prev and valid_next and not is_res then
      local before = trim(spaced:sub(1, p1 - 1):gsub("[%(%[%-]+$", ""))
      if before ~= "" then
        best_pos = p1
        best_year = yr
      end
    end
    init = p2 + 1
  end

  local title, year
  if best_pos then
    title = clean_title_tokens(spaced:sub(1, best_pos - 1))
    year = best_year
  else
    title = cut_at_release_tags(spaced)
    year = fallback_year
  end

  title = title:gsub("%s*%b()%s*$", "")
  title = clean_title_tokens(title)
  if title == "" then return nil end

  return {
    kind = "movie",
    title = title,
    year = year,
    key = "movie:" .. normalize_match_title(title) .. (year and (":" .. tostring(year)) or ""),
  }
end

local AUDIO_ONLY_EXTS = {
  mp3 = true, flac = true, m4a = true, m4b = true, aac = true, ogg = true,
  oga = true, opus = true, wav = true, wma = true, aiff = true, aif = true,
  ape = true, wv = true, mka = true, tta = true, mpc = true, ac3 = true, dts = true,
}

local VIDEO_EXTS = {
  mp4 = true, m4v = true, mkv = true, webm = true, mov = true, avi = true,
  ts = true, m2ts = true, mpg = true, mpeg = true, wmv = true, flv = true,
  ogv = true, ["3gp"] = true, mts = true, vob = true, divx = true, mxf = true,
}

local function uri_ext_lower(uri)
  if type(uri) ~= "string" then return "" end
  local clean = uri:match("^([^?#]+)") or uri
  return (clean:match("%.([%w]+)$") or ""):lower()
end

local function parse_media_info(uri, name, metas)
  metas = type(metas) == "table" and metas or {}
  local meta_show = text(metas.show_name or metas.showName)
  local meta_season = tonumber(metas.season or metas.seasonNumber)
  local meta_episode = tonumber(metas.episode or metas.episodeNumber)
  local meta_title = text(metas.title)
  local meta_filename = text(metas.filename)
  local meta_date = text(metas.date)
  local meta_year = tonumber(meta_date:match("([12][09]%d%d)"))

  -- Never scrobble audio-only music/podcast files as movies.
  local ext = uri_ext_lower(uri)
  if ext == "" and meta_filename ~= "" then ext = uri_ext_lower(meta_filename) end
  if AUDIO_ONLY_EXTS[ext] then return nil end
  if not VIDEO_EXTS[ext] and meta_show == "" then
    if text(metas.artist) ~= "" or text(metas.album) ~= "" or text(metas.track_number) ~= "" then
      return nil
    end
  end

  -- 1. Structured VLC show/season/episode metadata
  if meta_show ~= "" and meta_season and meta_episode then
    local show_clean, yr = extract_trailing_year(clean_title_tokens(meta_show))
    return {
      kind = "episode",
      show = show_clean,
      year = yr or meta_year,
      season = math.floor(meta_season),
      episode = math.floor(meta_episode),
      episode_title = (meta_title ~= "" and meta_title ~= meta_show) and meta_title or nil,
      key = "ep:" .. normalize_match_title(show_clean) .. ":s" .. math.floor(meta_season) .. "e" .. math.floor(meta_episode),
    }
  end

  local segs = uri_path_segments(uri)
  local basename = #segs > 0 and segs[#segs] or ""
  local parent_show = parent_show_from_uri(uri)

  local is_web_stream = type(uri) == "string" and uri:lower():find("^https?://") ~= nil

  -- Candidate strings in order of reliability for filename/episode patterns
  local candidates = {}
  local function add_cand(s)
    s = trim(s or "")
    if s ~= "" then candidates[#candidates + 1] = s end
  end
  if is_web_stream then
    add_cand(name)
    add_cand(meta_title)
    add_cand(meta_filename)
    add_cand(basename)
  else
    add_cand(meta_filename)
    add_cand(basename)
    add_cand(name)
    add_cand(meta_title)
  end

  -- 2. Try TV episode parsing across candidates
  for _, c in ipairs(candidates) do
    local ep = parse_episode_from_string(c, parent_show)
    if ep then return ep end
  end

  -- 3. Try Movie parsing across candidates
  for _, c in ipairs(candidates) do
    local mv = parse_movie_from_string(c, meta_year)
    if mv then return mv end
  end

  return nil
end

local function format_parsed_label(parsed)
  if not parsed then return "Unknown media" end
  if parsed.kind == "episode" then
    return string.format("%s · S%02dE%02d", parsed.show, parsed.season, parsed.episode)
  end
  if parsed.year then
    return string.format("%s (%d)", parsed.title, parsed.year)
  end
  return parsed.title
end

local function format_resolved_label(resolved)
  if not resolved then return "Unknown media" end
  if resolved.kind == "episode" then
    local base = string.format("%s · S%02dE%02d", resolved.show_title, resolved.season, resolved.episode)
    if resolved.episode_title and resolved.episode_title ~= "" then
      return base .. " - " .. resolved.episode_title
    end
    return base
  end
  if resolved.year then
    return string.format("%s (%d)", resolved.title, resolved.year)
  end
  return resolved.title
end

-- Trakt HTTP & OAuth Token Layer --------------------------------------------

local function trakt_headers(include_auth)
  local h = {
    ["Content-Type"] = "application/json",
    ["trakt-api-version"] = "2",
    ["trakt-api-key"] = state.cfg.client_id,
    ["User-Agent"] = USER_AGENT,
  }
  if include_auth and state.auth.access_token ~= "" then
    h["Authorization"] = "Bearer " .. state.auth.access_token
  end
  return h
end

local function trakt_request(opts, done)
  local req = {
    url = API_BASE .. opts.path,
    method = opts.method,
    headers = trakt_headers(opts.auth == true),
    body = opts.body,
    json = opts.json,
  }
  revlc.fetch(req, function(answer, why, status)
    if not state.alive then return end
    done(answer, why, status)
  end)
end

local function apply_token_payload(payload)
  if type(payload) ~= "table" then return false end
  local access = text(payload.access_token)
  if access == "" then return false end
  local refresh = text(payload.refresh_token)
  local expires_in = tonumber(payload.expires_in) or 86400
  state.auth.access_token = access
  if refresh ~= "" then
    state.auth.refresh_token = refresh
  end
  -- By this computer's clock, which it's compared with, not Trakt's.
  state.auth.expires_at = os.time() + expires_in
  save_state()
  return true
end

local function clear_auth_tokens()
  state.auth.access_token = ""
  state.auth.refresh_token = ""
  state.auth.expires_at = 0
  state.auth.username = ""
  state.auth.name = ""
  state.auth.vip = false
  save_state()
end

-- Tells Trakt to forget a token, if it can be reached.
local function revoke(token)
  if token == "" or not has_credentials() then return end
  -- Without json = true: the answer may be empty.
  revlc.fetch({
    url = API_BASE .. "/oauth/revoke",
    method = "POST",
    headers = trakt_headers(false),
    body = {
      token = token,
      client_id = state.cfg.client_id,
      client_secret = state.cfg.client_secret,
    },
  }, function() end)
end

local function ensure_token(force_refresh, done)
  if not has_credentials() then
    return done(nil, "Add your Trakt app's Client ID and Client Secret first.")
  end
  local now = os.time()
  local needs_refresh = force_refresh
    or state.auth.access_token == ""
    or (state.auth.expires_at > 0 and now >= (state.auth.expires_at - TOKEN_REFRESH_MARGIN))

  if not needs_refresh then
    return done(state.auth.access_token, nil)
  end

  if state.auth.refresh_token == "" then
    return done(nil, "Trakt signed you out. Sign in again.")
  end

  state.refresh_waiters[#state.refresh_waiters + 1] = done
  if state.refreshing then return end
  state.refreshing = true
  local seq = state.auth_seq

  log_info("Refreshing Trakt OAuth access token")
  trakt_request({
    path = "/oauth/token",
    method = "POST",
    auth = false,
    json = true,
    body = {
      refresh_token = state.auth.refresh_token,
      client_id = state.cfg.client_id,
      client_secret = state.cfg.client_secret,
      redirect_uri = OOB_REDIRECT,
      grant_type = "refresh_token",
    },
  }, function(answer, why, status)
    if seq ~= state.auth_seq then
      -- Signed out meanwhile: these tokens aren't wanted any more.
      if type(answer) == "table" then revoke(text(answer.access_token)) end
      return
    end
    state.refreshing = false
    local waiters = state.refresh_waiters
    state.refresh_waiters = {}

    if type(answer) == "table" and apply_token_payload(answer) then
      state.last_error = nil
      for _, cb in ipairs(waiters) do
        cb(state.auth.access_token, nil)
      end
      render_settings()
      return
    end

    local err_msg = "Trakt couldn't be reached"
    if status == 400 or status == 401 then
      clear_auth_tokens()
      err_msg = "Trakt signed you out. Sign in again."
      state.auth_error = err_msg
      render_main()
      render_settings()
    elseif why then
      err_msg = err_msg .. ": " .. tostring(why)
    end
    log_warn(err_msg)
    for _, cb in ipairs(waiters) do
      cb(nil, err_msg)
    end
  end)
end

-- `done` isn't called if the user signs out before the answer.
local function trakt_authed_request(opts, done, retried)
  local seq = state.auth_seq
  ensure_token(false, function(token, err)
    if not token then
      return done(nil, err or "Not signed in to Trakt", nil)
    end
    local req_opts = {
      path = opts.path,
      method = opts.method,
      auth = true,
      body = opts.body,
      json = opts.json,
    }
    trakt_request(req_opts, function(answer, why, status)
      if seq ~= state.auth_seq then return end
      if status == 401 and not retried and state.auth.refresh_token ~= "" then
        return ensure_token(true, function(new_token, refresh_err)
          if not new_token then
            return done(nil, refresh_err or "Trakt signed you out. Sign in again.", 401)
          end
          trakt_authed_request(opts, done, true)
        end)
      end
      done(answer, why, status)
    end)
  end)
end

function fetch_user_profile(done)
  trakt_authed_request({ path = "/users/settings", method = "GET", json = true }, function(answer, why)
    if type(answer) == "table" and type(answer.user) == "table" then
      local u = answer.user
      state.auth.username = text(u.username)
      if state.auth.username == "" and type(u.ids) == "table" then
        state.auth.username = text(u.ids.slug)
      end
      state.auth.name = text(u.name)
      state.auth.vip = u.vip == true
      save_state()
      render_main()
      render_settings()
      if done then done(true) end
    else
      log_warn("Could not fetch Trakt profile: " .. tostring(why))
      if done then done(false, why) end
    end
  end)
end

-- OAuth Device Code Flow ----------------------------------------------------

function cancel_device_auth()
  state.auth_flow = nil
  state.auth_error = nil
  render_main()
end

function start_device_auth()
  if not has_credentials() then
    state.auth_error = "Add your Trakt app's Client ID and Client Secret first."
    render_main()
    return
  end

  state.auth_seq = state.auth_seq + 1
  local aid = state.auth_seq
  state.auth_error = nil
  state.auth_flow = {
    id = aid,
    stage = "requesting",
    user_code = "",
    device_code = "",
    verification_url = "https://trakt.tv/activate",
    expires_at = os.time() + 600,
    interval = 5,
    net_errors = 0,
  }
  render_main()

  local function fail_flow(msg)
    if not state.auth_flow or state.auth_flow.id ~= aid then return end
    state.auth_flow = nil
    state.auth_error = msg
    render_main()
  end

  trakt_request({
    path = "/oauth/device/code",
    method = "POST",
    auth = false,
    json = true,
    body = { client_id = state.cfg.client_id },
  }, function(answer, why, status)
    if not state.auth_flow or state.auth_flow.id ~= aid then return end
    if type(answer) ~= "table" or text(answer.device_code) == "" or text(answer.user_code) == "" then
      log_warn("Could not start signing in: " .. tostring(why) .. " " .. tostring(status or ""))
      return fail_flow((status == 400 or status == 401 or status == 403) and "Trakt doesn't know that Client ID. Choose Start over and paste it again."
        or "Trakt didn't answer. Check that you're online and try again.")
    end

    local flow = state.auth_flow
    flow.stage = "polling"
    flow.device_code = text(answer.device_code)
    flow.user_code = text(answer.user_code)
    flow.verification_url = text(answer.verification_url) ~= "" and text(answer.verification_url) or "https://trakt.tv/activate"
    flow.expires_at = os.time() + (tonumber(answer.expires_in) or 600)
    flow.interval = math.max(2, tonumber(answer.interval) or 5)
    render_main()

    local function poll()
      if not state.alive or not state.auth_flow or state.auth_flow.id ~= aid then return end
      if os.time() >= flow.expires_at then
        return fail_flow("The code ran out before it was typed on Trakt. Try again for a new one.")
      end

      trakt_request({
        path = "/oauth/device/token",
        method = "POST",
        auth = false,
        json = true,
        body = {
          code = flow.device_code,
          client_id = state.cfg.client_id,
          client_secret = state.cfg.client_secret,
        },
      }, function(tok, tok_why, tok_status)
        if not state.alive or not state.auth_flow or state.auth_flow.id ~= aid then return end

        if type(tok) == "table" and apply_token_payload(tok) then
          state.auth_flow = nil
          state.auth_error = nil
          state.last_error = nil
          revlc.notify("Signed in to Trakt")
          log_activity("check", "Signed in to Trakt", "", false)
          render_main()
          fetch_user_profile(function()
            start_or_update_session(true)
          end)
          return
        end

        if tok_status == 400 then
          -- Pending user authorization
          flow.net_errors = 0
          render_main()
          revlc.later(flow.interval, poll)
          return
        elseif tok_status == 429 then
          -- Slow down polling
          flow.net_errors = 0
          flow.interval = math.min(flow.interval + 5, 30)
          log_warn("Trakt device poll rate-limited (429); backing off to " .. tostring(flow.interval) .. "s")
          revlc.later(flow.interval, poll)
          return
        elseif tok_status == 404 then
          return fail_flow("Trakt doesn't know that code. Try again for a new one.")
        elseif tok_status == 409 then
          return fail_flow("That code was used already. Try again for a new one.")
        elseif tok_status == 410 then
          return fail_flow("The code ran out before it was typed on Trakt. Try again for a new one.")
        elseif tok_status == 418 then
          return fail_flow("You said no on Trakt, so you weren't signed in.")
        elseif tok_status == 401 or tok_status == 403 then
          return fail_flow("Trakt didn't accept the Client ID or Client Secret. Choose Start over and paste them again.")
        else
          flow.net_errors = flow.net_errors + 1
          if flow.net_errors <= 3 then
            revlc.later(flow.interval, poll)
            return
          end
          return fail_flow("The connection to Trakt was lost. Check that you're online and try again.")
        end
      end)
    end

    revlc.later(flow.interval, poll)
  end)
end

function sign_out()
  revoke(state.auth.access_token)

  -- What's still being asked for the old account is dropped when it's answered.
  state.auth_seq = state.auth_seq + 1
  state.refreshing = false
  state.refresh_waiters = {}
  state.syncing = false

  state.auth_flow = nil
  state.auth_error = nil
  state.last_error = nil
  state.remote_playback = {}
  state.remote_history = {}
  state.last_sync_at = 0
  state.last_sync_summary = ""
  state.sync_error = nil
  clear_auth_tokens()

  if state.session then
    state.session.sending = false
    state.session.last_sent = nil
    state.session.status_text = "Signed out"
  end

  revlc.notify("Signed out of Trakt")
  render_main()
  render_settings()
end

-- Media Resolution & Caching ------------------------------------------------

local function cache_put(key, entry)
  if state.search_cache[key] == nil then
    if state.search_cache_count >= MAX_SEARCH_CACHE then
      state.search_cache = {}
      state.search_cache_count = 0
    end
    state.search_cache_count = state.search_cache_count + 1
  end
  state.search_cache[key] = entry
end

local function pick_best_search_match(results, kind, target_title, target_year)
  if type(results) ~= "table" or #results == 0 then return nil end
  local target_norm = normalize_match_title(target_title)
  if target_norm == "" then return nil end
  local best, best_score = nil, -1

  for idx, item in ipairs(results) do
    local obj = type(item) == "table" and item[kind] or nil
    if type(obj) == "table" and type(obj.ids) == "table" and tonumber(obj.ids.trakt) then
      local cand_year = tonumber(obj.year)

      -- Require an exact normalized title match so unrelated filenames never
      -- scrobble the wrong movie or show to the user's Trakt account. Trakt's
      -- titles are English; the original one is there too with extended=full.
      if normalize_match_title(obj.title) == target_norm or normalize_match_title(obj.original_title) == target_norm then
        local year_ok = true
        local score = 1000 + (tonumber(item.score) or 0)

        if target_year and cand_year then
          local diff = math.abs(cand_year - target_year)
          if diff == 0 then
            score = score + 500
          elseif diff == 1 then
            score = score + 150
          else
            year_ok = false
          end
        end

        if year_ok then
          score = score - (idx * 0.5)
          if score > best_score then
            best_score = score
            best = obj
          end
        end
      end
    end
  end

  return best
end

local function resolve_media(parsed, force_fresh, done)
  if not parsed then
    return done(nil, "The file's name doesn't say which film or episode it is, so it isn't marked.")
  end

  local cache_key = parsed.key
  if not force_fresh then
    local cached = state.search_cache[cache_key]
    if cached then
      if cached.resolved then
        return done(cached.resolved, nil)
      elseif (os.time() - (cached.at or 0)) < NEGATIVE_CACHE_TTL then
        return done(nil, cached.why or "This isn't on Trakt, so it isn't marked.")
      end
    end
  end

  if parsed.kind == "movie" then
    local function search_movie(use_year)
      local q = "/search/movie?query=" .. url_encode(parsed.title) .. "&limit=10&extended=full"
      if use_year and parsed.year then
        q = q .. "&years=" .. tostring(parsed.year)
      end
      trakt_request({ path = q, method = "GET", auth = false, json = true }, function(answer, why)
        if type(answer) ~= "table" then
          return done(nil, "Trakt didn't answer. Try again in a moment.")
        end
        local match = pick_best_search_match(answer, "movie", parsed.title, parsed.year)
        if not match and use_year and parsed.year then
          -- Retry without strict year filter in case release year differs by +/- 1
          return search_movie(false)
        end
        if not match then
          cache_put(cache_key, { resolved = nil, why = "This film isn't on Trakt, so it isn't marked.", at = os.time() })
          return done(nil, "This film isn't on Trakt, so it isn't marked.")
        end
        local resolved = {
          kind = "movie",
          trakt_id = tonumber(match.ids.trakt),
          title = text(match.title),
          year = tonumber(match.year),
          key = "trakt:movie:" .. tostring(match.ids.trakt),
        }
        cache_put(cache_key, { resolved = resolved, at = os.time() })
        done(resolved, nil)
      end)
    end
    search_movie(parsed.year ~= nil)
    return
  end

  -- Episode resolution: search show, then optionally look up exact episode details
  local function search_show(use_year)
    local q = "/search/show?query=" .. url_encode(parsed.show) .. "&limit=10&extended=full"
    if use_year and parsed.year then
      q = q .. "&years=" .. tostring(parsed.year)
    end
    trakt_request({ path = q, method = "GET", auth = false, json = true }, function(answer, why)
      if type(answer) ~= "table" then
        return done(nil, "Trakt didn't answer. Try again in a moment.")
      end
      local show = pick_best_search_match(answer, "show", parsed.show, parsed.year)
      if not show and use_year and parsed.year then
        return search_show(false)
      end
      if not show then
        cache_put(cache_key, { resolved = nil, why = "This series isn't on Trakt, so it isn't marked.", at = os.time() })
        return done(nil, "This series isn't on Trakt, so it isn't marked.")
      end

      local show_id = tonumber(show.ids.trakt)
      local base_resolved = {
        kind = "episode",
        show_trakt_id = show_id,
        show_title = text(show.title),
        show_year = tonumber(show.year),
        season = parsed.season,
        episode = parsed.episode,
        episode_trakt_id = nil,
        episode_title = parsed.episode_title or "",
        key = string.format("trakt:ep:%d:s%de%d", show_id, parsed.season, parsed.episode),
      }

      -- Enrich with exact episode ID & title when available
      local ep_path = string.format("/shows/%d/seasons/%d/episodes/%d", show_id, parsed.season, parsed.episode)
      trakt_request({ path = ep_path, method = "GET", auth = false, json = true }, function(ep_ans)
        if type(ep_ans) == "table" and type(ep_ans.ids) == "table" and tonumber(ep_ans.ids.trakt) then
          base_resolved.episode_trakt_id = tonumber(ep_ans.ids.trakt)
          if text(ep_ans.title) ~= "" then
            base_resolved.episode_title = text(ep_ans.title)
          end
        end
        cache_put(cache_key, { resolved = base_resolved, at = os.time() })
        done(base_resolved, nil)
      end)
    end)
  end
  search_show(parsed.year ~= nil)
end

-- Scrobbling Engine ---------------------------------------------------------

local function read_playback_metrics()
  local status_str = "stopped"
  if vlc and vlc.playlist and vlc.playlist.status then
    local ok, s = pcall(vlc.playlist.status)
    if ok and type(s) == "string" then status_str = s end
  end

  local item = nil
  if vlc and vlc.input and vlc.input.item then
    local ok, it = pcall(vlc.input.item)
    if ok then item = it end
  end

  local time_s, length_s, progress, input_state, rate = 0, 0, 0, 4, 1
  local input = nil
  if vlc and vlc.object and vlc.object.input then
    local ok, inp = pcall(vlc.object.input)
    if ok then input = inp end
  end

  if input and vlc and vlc.var and vlc.var.get then
    local ok_t, t_us = pcall(vlc.var.get, input, "time")
    local ok_l, l_us = pcall(vlc.var.get, input, "length")
    local ok_p, pos = pcall(vlc.var.get, input, "position")
    local ok_s, st = pcall(vlc.var.get, input, "state")

    if ok_t and tonumber(t_us) then time_s = tonumber(t_us) / 1000000.0 end
    if ok_l and tonumber(l_us) then length_s = tonumber(l_us) / 1000000.0 end
    if ok_s and tonumber(st) then input_state = tonumber(st) end
    local ok_r, r = pcall(vlc.var.get, input, "rate")
    if ok_r and tonumber(r) then rate = tonumber(r) end

    if length_s <= 0 and item then
      local ok_d, d = pcall(function() return item:duration() end)
      if ok_d and tonumber(d) and tonumber(d) > 0 then
        length_s = tonumber(d)
      end
    end

    if length_s > 0 and time_s >= 0 then
      progress = (time_s / length_s) * 100.0
    elseif ok_p and tonumber(pos) and tonumber(pos) > 0 then
      progress = tonumber(pos) * 100.0
    end
  end

  progress = round2(clamp(progress, 0, 100))
  return {
    status = status_str,
    input_state = input_state,
    item = item,
    time_s = time_s,
    length_s = length_s,
    progress = progress,
    rate = rate,
  }
end

local function build_scrobble_body(resolved, progress)
  local body = {
    progress = round2(clamp(progress, 0, 100)),
    app_version = APP_VERSION,
  }
  if resolved.kind == "movie" then
    body.movie = {
      title = resolved.title,
      year = resolved.year,
      ids = { trakt = resolved.trakt_id },
    }
  else
    body.show = {
      title = resolved.show_title,
      year = resolved.show_year,
      ids = { trakt = resolved.show_trakt_id },
    }
    body.episode = {
      season = resolved.season,
      number = resolved.episode,
    }
    if resolved.episode_trakt_id then
      body.episode.ids = { trakt = resolved.episode_trakt_id }
    end
  end
  return body
end

local function should_skip_duplicate(sess, action, send_progress)
  local last = sess.last_sent
  if not last then return false end
  if last.action ~= action then return false end
  local now = os.time()
  if action == "start" then
    if math.abs(send_progress - last.progress) < 5.0 and (now - last.at) < START_KEEPALIVE_SECONDS then
      return true
    end
  elseif action == "pause" then
    if math.abs(send_progress - last.progress) < 1.0 then
      return true
    end
  elseif action == "stop" then
    if sess.scrobbled and send_progress >= state.cfg.threshold then
      return true
    end
    if math.abs(send_progress - last.progress) < 1.0 and (now - last.at) < 30 then
      return true
    end
  end
  return false
end

local function send_scrobble(sess, action, raw_progress, allow_after_deactivate)
  if not sess or not sess.resolved then return end
  if not state.cfg.auto_scrobble then return end
  if not is_signed_in() or not has_credentials() then return end

  local send_progress = round2(clamp(raw_progress or sess.progress or 0, 0, 100))
  local will_mark_watched = false

  if action == "stop" then
    if send_progress >= state.cfg.threshold then
      -- Trakt marks /scrobble/stop as watched when progress >= 80.
      -- Respect user threshold (e.g. 75%) by lifting sent stop progress to at least 80.
      send_progress = math.max(send_progress, 80)
      will_mark_watched = true
    else
      -- Below user threshold (e.g. 82% when threshold is 85%): cap below 80 so
      -- Trakt saves resume progress without marking watched prematurely.
      if send_progress < 1.0 then return end
      send_progress = math.min(send_progress, 79.9)
    end
  end

  if should_skip_duplicate(sess, action, send_progress) then
    return
  end

  local endpoint = "/scrobble/" .. action
  local body = build_scrobble_body(sess.resolved, send_progress)
  local label = format_resolved_label(sess.resolved)

  sess.sending = true
  sess.last_sent = { action = action, progress = send_progress, at = os.time() }
  if state.session == sess then render_main() end

  if allow_after_deactivate then
    -- Fire-and-forget direct request during deactivate()
    if state.auth.access_token ~= "" then
      revlc.fetch({
        url = API_BASE .. endpoint,
        method = "POST",
        headers = trakt_headers(true),
        body = body,
        json = true,
      }, function() end)
    end
    return
  end

  trakt_authed_request({
    path = endpoint,
    method = "POST",
    body = body,
    json = true,
  }, function(answer, why, status)
    sess.sending = false

    if type(answer) == "table" then
      local resp_action = text(answer.action)
      if action == "start" then
        sess.status_text = "Shown on Trakt as watching now"
        sess.status_bad = false
        log_activity("play", label, string.format("Started at %.0f%%", raw_progress or send_progress), false)
      elseif action == "pause" then
        sess.status_text = "Paused on Trakt"
        sess.status_bad = false
        log_activity("pause", label, string.format("Paused at %.0f%%", raw_progress or send_progress), false)
      elseif action == "stop" then
        if resp_action == "scrobble" or will_mark_watched then
          sess.scrobbled = true
          sess.status_text = "Marked as watched on Trakt"
          sess.status_bad = false
          log_activity("check", label, "Marked as watched", false)
        else
          sess.status_text = "Stopped. Trakt knows where."
          sess.status_bad = false
          log_activity("pause", label, string.format("Stopped at %.0f%%", raw_progress or send_progress), false)
        end
      end
      if state.session == sess then render_main() end
      return
    end

    if status == 409 and action == "stop" then
      -- Trakt returns 409 when this item was already scrobbled within the cooldown window
      sess.scrobbled = true
      sess.status_text = "Marked as watched on Trakt already"
      sess.status_bad = false
      log_activity("check", label, "Marked as watched already", false)
      if state.session == sess then render_main() end
      return
    end

    sess.status_text = "Couldn't update Trakt. ReVLC will try again when you pause or stop."
    sess.status_bad = true
    -- Allow retry on next state change
    sess.last_sent = nil
    log_warn("Could not send " .. action .. ": " .. tostring(why) .. " " .. tostring(status or ""))
    -- Without that, as it's here for good, and nothing is tried again after a stop.
    log_activity("warning", label, "Couldn't update Trakt.", true)
    if state.session == sess then render_main() end
  end)
end

local function finalize_session(sess, allow_after_deactivate)
  if not sess or sess.finalized then return end
  sess.finalized = true
  if not sess.resolved then return end
  if sess.progress >= 1.0 or sess.started then
    send_scrobble(sess, "stop", sess.progress, allow_after_deactivate)
  end
end

local function schedule_tick()
  state.tick_seq = state.tick_seq + 1
  local tid = state.tick_seq
  local function tick()
    if not state.alive or state.tick_seq ~= tid then return end
    if not state.session then return end

    local metrics = read_playback_metrics()
    if metrics.status == "stopped" then
      finalize_session(state.session, false)
      state.session = nil
      render_main()
      return
    end

    local sess = state.session
    local prev_progress = sess.progress
    sess.time_s = metrics.time_s
    sess.length_s = metrics.length_s
    sess.progress = metrics.progress
    sess.play_state = metrics.status

    if sess.resolved and state.cfg.auto_scrobble and is_signed_in() then
      if metrics.status == "playing" then
        -- Detect significant seek or first start once progress/length settles
        local jumped = math.abs(metrics.progress - prev_progress) > 5.0
        if not sess.started or jumped then
          sess.started = true
          send_scrobble(sess, "start", metrics.progress, false)
        end
        -- Once past the user's scrobble threshold, proactively scrobble once so quitting
        -- before the very end never loses the watch. If that fails, pausing or stopping
        -- is the next try.
        if not sess.scrobbled and not sess.tried_early and metrics.progress >= state.cfg.threshold then
          sess.tried_early = true
          send_scrobble(sess, "stop", metrics.progress, false)
        end
      end
    end

    render_main()
    if metrics.status == "playing" then
      revlc.later(TICK_SECONDS, tick)
    end
  end

  revlc.later(TICK_SECONDS, tick)
end

function resolve_session_media(sess, force_fresh)
  if not sess or not sess.parsed then return end
  local sid = sess.id
  sess.resolving = true
  sess.status_text = "Looking it up on Trakt…"
  sess.status_bad = false
  render_main()

  if not has_credentials() then
    sess.resolving = false
    sess.status_text = "Set up Trakt first"
    sess.status_bad = false
    render_main()
    return
  end

  resolve_media(sess.parsed, force_fresh, function(resolved, why)
    if not state.alive or not state.session or state.session.id ~= sid then return end
    sess.resolving = false
    if not resolved then
      sess.resolved = nil
      sess.status_text = why or "This isn't on Trakt, so it isn't marked."
      sess.status_bad = true
      render_main()
      return
    end

    sess.resolved = resolved
    sess.status_bad = false
    sess.status_text = state.cfg.auto_scrobble and "Found on Trakt" or "Found on Trakt. Marking is off."
    render_main()

    local metrics = read_playback_metrics()
    sess.time_s = metrics.time_s
    sess.length_s = metrics.length_s
    sess.progress = metrics.progress
    sess.play_state = metrics.status

    if state.cfg.auto_scrobble and is_signed_in() then
      if metrics.status == "playing" then
        sess.started = true
        send_scrobble(sess, "start", metrics.progress, false)
      elseif metrics.status == "paused" then
        send_scrobble(sess, "pause", metrics.progress, false)
      end
    end
  end)
end

function start_or_update_session(force_recheck)
  local metrics = read_playback_metrics()
  if not metrics.item or metrics.status == "stopped" then
    if state.session then
      finalize_session(state.session, false)
      state.session = nil
      state.tick_seq = state.tick_seq + 1
      render_main()
    end
    return
  end

  local uri = ""
  local name = ""
  local metas = {}
  pcall(function() uri = metrics.item:uri() or "" end)
  pcall(function() name = metrics.item:name() or "" end)
  pcall(function() metas = metrics.item:metas() or {} end)

  local parsed = parse_media_info(uri, name, metas)
  local parsed_key = parsed and parsed.key or ("raw:" .. uri)

  if state.session and state.session.uri == uri and not force_recheck then
    -- Same URI; check if metadata changed to a different parsed identity
    if state.session.parsed_key == parsed_key then
      state.session.time_s = metrics.time_s
      state.session.length_s = metrics.length_s
      state.session.progress = metrics.progress
      state.session.play_state = metrics.status
      render_main()
      return
    end
  end

  -- Different item (or metadata yielded a brand new identity): finalize previous if URI changed
  if state.session and state.session.uri ~= uri then
    finalize_session(state.session, false)
  end

  state.session_seq = state.session_seq + 1
  local sess = {
    id = state.session_seq,
    uri = uri,
    raw_name = name,
    parsed = parsed,
    parsed_key = parsed_key,
    resolved = nil,
    resolving = false,
    sending = false,
    started = false,
    scrobbled = false,
    tried_early = false, -- whether it was marked, or tried to be, before the end
    finalized = false,
    last_sent = nil,
    time_s = metrics.time_s,
    length_s = metrics.length_s,
    progress = metrics.progress,
    play_state = metrics.status,
    rate = metrics.rate,
    status_text = parsed and "Looking it up on Trakt…" or "The file's name doesn't say which film or episode it is, so it isn't marked.",
    status_bad = parsed == nil,
  }
  state.session = sess
  render_main()

  if parsed then
    resolve_session_media(sess, false)
  end
  if metrics.status == "playing" then
    schedule_tick()
  end
end

function sync_playback_state(status_code)
  local metrics = read_playback_metrics()
  -- VLC status codes: 1 opening, 2 playing, 3 paused, 4 stopped/ended, 5 error
  if status_code == 4 or status_code == 5 or metrics.status == "stopped" then
    if state.session then
      -- Refresh last known progress if still readable
      if metrics.progress > 0 then
        state.session.progress = metrics.progress
      end
      finalize_session(state.session, false)
      state.session = nil
      state.tick_seq = state.tick_seq + 1
      render_main()
    end
    return
  end

  if not state.session then
    start_or_update_session(false)
    return
  end

  local sess = state.session
  sess.time_s = metrics.time_s
  sess.length_s = metrics.length_s
  sess.progress = metrics.progress

  -- Another speed is nothing to tell Trakt.
  local faster = sess.rate ~= metrics.rate and sess.play_state == metrics.status
  sess.rate = metrics.rate
  if faster then return render_main() end

  if status_code == 2 or metrics.status == "playing" then
    sess.play_state = "playing"
    if sess.resolved and state.cfg.auto_scrobble and is_signed_in() then
      sess.started = true
      send_scrobble(sess, "start", metrics.progress, false)
    end
    schedule_tick()
  elseif status_code == 3 or metrics.status == "paused" then
    sess.play_state = "paused"
    sess.tried_early = false
    state.tick_seq = state.tick_seq + 1
    if sess.resolved and state.cfg.auto_scrobble and is_signed_in() then
      send_scrobble(sess, "pause", metrics.progress, false)
    end
  end
  render_main()
end

-- Playback Progress & History Sync ------------------------------------------

local function trakt_item_match_keys(entry)
  if type(entry) ~= "table" then return nil, nil end
  if entry.type == "episode" and type(entry.show) == "table" and type(entry.episode) == "table" then
    local show_norm = normalize_match_title(entry.show.title)
    local s = tonumber(entry.episode.season)
    local e = tonumber(entry.episode.number)
    if show_norm ~= "" and s and e then
      local key = string.format("ep:%s:s%de%d", show_norm, math.floor(s), math.floor(e))
      return key, key
    end
  elseif entry.type == "movie" and type(entry.movie) == "table" then
    local title_norm = normalize_match_title(entry.movie.title)
    local year = tonumber(entry.movie.year)
    if title_norm ~= "" then
      local exact = "movie:" .. title_norm .. (year and (":" .. tostring(year)) or "")
      local loose = "movie:" .. title_norm
      return exact, loose
    end
  end
  return nil, nil
end

-- Gives how many places were brought in, and whether saving them failed.
local function merge_remote_playback_into_history(playback_items)
  if not revlc.history or not revlc.merge_history then
    return 0
  end

  local ok_h, local_history = pcall(revlc.history)
  if not ok_h or type(local_history) ~= "table" or #local_history == 0 then
    return 0
  end

  -- Index local history entries by exact and loose media match keys
  local by_exact = {}
  local by_loose = {}

  local function register(index, key, entry)
    if not key or key == "" then return end
    local existing = index[key]
    if not existing or (tonumber(entry.updated) or 0) > (tonumber(existing.updated) or 0) then
      index[key] = entry
    end
  end

  for _, h in ipairs(local_history) do
    if type(h) == "table" and type(h.uri) == "string" and (tonumber(h.length) or 0) > 0 then
      local parsed = parse_media_info(h.uri, h.title or "", {})
      if parsed then
        register(by_exact, parsed.key, h)
        if parsed.kind == "movie" then
          register(by_loose, "movie:" .. normalize_match_title(parsed.title), h)
        end
      end
    end
  end

  local to_merge, merged_items = {}, {}
  for _, item in ipairs(playback_items) do
    local exact_key, loose_key = trakt_item_match_keys(item.raw)
    local local_entry = (exact_key and by_exact[exact_key]) or (loose_key and by_loose[loose_key]) or nil
    if local_entry then
      local local_len = tonumber(local_entry.length) or 0
      local local_upd = tonumber(local_entry.updated) or 0
      local local_pos = tonumber(local_entry.position) or 0
      local remote_upd = item.paused_at or 0
      local remote_pct = tonumber(item.progress) or 0

      if local_len > 0 and remote_upd > local_upd and remote_pct > 0 and remote_pct < 100 then
        local remote_pos = math.floor((remote_pct / 100.0) * local_len + 0.5)
        if remote_pos > 0 and remote_pos < local_len and math.abs(remote_pos - local_pos) >= 5 then
          to_merge[#to_merge + 1] = {
            uri = local_entry.uri,
            title = local_entry.title,
            position = remote_pos,
            length = local_len,
            updated = remote_upd,
            finished = remote_pct >= state.cfg.threshold,
          }
          merged_items[#merged_items + 1] = item
        end
      end
    end
  end

  if #to_merge == 0 then return 0 end
  local ok_m, count, why = pcall(revlc.merge_history, to_merge)
  if not ok_m or not count then
    log_warn("Could not save where you stopped: " .. tostring(ok_m and why or count))
    return 0, true
  end
  -- ReVLC leaves out what was played here in the meantime, without saying which.
  if count == #to_merge then
    for _, item in ipairs(merged_items) do item.merged = true end
  end
  return count
end

local function format_trakt_playback_entry(raw)
  if type(raw) ~= "table" then return nil end
  local kind = text(raw.type)
  local progress = round2(clamp(tonumber(raw.progress) or 0, 0, 100))
  local paused_at = parse_iso_utc(raw.paused_at) or 0

  if kind == "episode" and type(raw.show) == "table" and type(raw.episode) == "table" then
    local s = tonumber(raw.episode.season) or 0
    local e = tonumber(raw.episode.number) or 0
    local title = string.format("%s · S%02dE%02d", text(raw.show.title), s, e)
    local ep_title = text(raw.episode.title)
    return {
      type = "episode",
      title = title,
      sub_title = ep_title,
      progress = progress,
      paused_at = paused_at,
      merged = false,
      raw = raw,
    }
  elseif kind == "movie" and type(raw.movie) == "table" then
    local yr = tonumber(raw.movie.year)
    local title = yr and string.format("%s (%d)", text(raw.movie.title), yr) or text(raw.movie.title)
    return {
      type = "movie",
      title = title,
      sub_title = "",
      progress = progress,
      paused_at = paused_at,
      merged = false,
      raw = raw,
    }
  end
  return nil
end

local function format_trakt_history_entry(raw)
  if type(raw) ~= "table" then return nil end
  local kind = text(raw.type)
  local watched_at = parse_iso_utc(raw.watched_at) or 0
  local action = text(raw.action)

  if kind == "episode" and type(raw.show) == "table" and type(raw.episode) == "table" then
    local s = tonumber(raw.episode.season) or 0
    local e = tonumber(raw.episode.number) or 0
    local title = string.format("%s · S%02dE%02d", text(raw.show.title), s, e)
    return {
      type = "episode",
      title = title,
      sub_title = text(raw.episode.title),
      watched_at = watched_at,
      action = action,
    }
  elseif kind == "movie" and type(raw.movie) == "table" then
    local yr = tonumber(raw.movie.year)
    local title = yr and string.format("%s (%d)", text(raw.movie.title), yr) or text(raw.movie.title)
    return {
      type = "movie",
      title = title,
      sub_title = "",
      watched_at = watched_at,
      action = action,
    }
  end
  return nil
end

function sync_now()
  if state.syncing then return end
  if not is_signed_in() then
    revlc.notify("Sign in to Trakt first", "error")
    return
  end

  state.syncing = true
  state.sync_error = nil
  render_main()

  local pending = 2
  local pb_items = nil
  local hist_items = nil
  local err_msgs = {}

  local function finish_one()
    pending = pending - 1
    if pending > 0 then return end
    state.syncing = false

    if #err_msgs > 0 and not pb_items and not hist_items then
      state.sync_error = "Trakt didn't answer, so nothing was synced. Check that you're online and try again."
      log_warn("Sync failed: " .. table.concat(err_msgs, " | "))
      revlc.notify("Couldn't sync with Trakt", "error")
      render_main()
      return
    end

    local merged_count, not_saved = 0, false
    if pb_items then
      merged_count, not_saved = merge_remote_playback_into_history(pb_items)
      state.remote_playback = pb_items
    end
    if hist_items then
      state.remote_history = hist_items
    end

    state.last_sync_at = os.time()
    local pb_count = #state.remote_playback
    local hist_count = #state.remote_history
    local parts = {
      string.format("%d in progress", pb_count),
      string.format("%d watched lately", hist_count),
    }
    if merged_count > 0 then
      parts[#parts + 1] = string.format("%d now %s where you stopped", merged_count, merged_count == 1 and "resumes" or "resume")
    end
    state.last_sync_summary = table.concat(parts, " · ")
    if #err_msgs > 0 then
      state.sync_error = "Only part of it came from Trakt. Try again."
      log_warn("Sync incomplete: " .. table.concat(err_msgs, " | "))
    end

    if not_saved then
      state.sync_error = "Where you stopped couldn't be saved on this computer. Check that its disk isn't full, then sync again."
      revlc.notify(state.sync_error, "error")
    else
      revlc.notify("Synced with Trakt: " .. state.last_sync_summary)
    end
    render_main()
  end

  trakt_authed_request({ path = "/sync/playback", method = "GET", json = true }, function(answer, why, status)
    if type(answer) == "table" then
      local list = {}
      for _, raw in ipairs(answer) do
        local formatted = format_trakt_playback_entry(raw)
        if formatted then list[#list + 1] = formatted end
      end
      table.sort(list, function(a, b) return a.paused_at > b.paused_at end)
      pb_items = list
    else
      err_msgs[#err_msgs + 1] = "Playback: " .. tostring(why or ("HTTP " .. tostring(status or "error")))
    end
    finish_one()
  end)

  trakt_authed_request({ path = "/sync/history?limit=25", method = "GET", json = true }, function(answer, why, status)
    if type(answer) == "table" then
      local list = {}
      for _, raw in ipairs(answer) do
        local formatted = format_trakt_history_entry(raw)
        if formatted then list[#list + 1] = formatted end
      end
      hist_items = list
    else
      err_msgs[#err_msgs + 1] = "History: " .. tostring(why or ("HTTP " .. tostring(status or "error")))
    end
    finish_one()
  end)
end

-- UI Builders ---------------------------------------------------------------

-- Shows a changed credential, or what's wrong with it, wherever it's asked for.
local function save_credential(field, err_field, name, val)
  local cleaned = trim(val)
  if cleaned == "" then
    state[err_field] = "Paste the " .. name .. " first."
  elseif #cleaned ~= 64 or not cleaned:match("^%w+$") then
    state[err_field] = "That isn't the whole " .. name .. ", which is 64 letters and digits. Copy it from Trakt again."
  else
    state.cfg[field] = cleaned
    state[err_field] = ""
    state.auth_error = nil
    -- A form keeps what was typed for as long as it has the same id.
    state.saved_forms[field] = (state.saved_forms[field] or 0) + 1
    save_state()
  end
  render_main()
  render_settings()
end

local function settings_form_id(field)
  return "s_" .. field .. "_" .. (state.saved_forms[field] or 0)
end

local function client_id_form(id, label, button)
  return {
    id = id,
    kind = "form",
    label = label,
    placeholder = "Client ID",
    button = button,
    error = state.form_err_id,
    submit = function(val) save_credential("client_id", "form_err_id", "Client ID", val) end,
  }
end

local function client_secret_form(id, label, button)
  return {
    id = id,
    kind = "form",
    label = label,
    placeholder = "Client Secret",
    button = button,
    secret = true,
    error = state.form_err_secret,
    submit = function(val) save_credential("client_secret", "form_err_secret", "Client Secret", val) end,
  }
end

local function forget_credentials()
  if is_signed_in() then sign_out() end
  state.auth_flow = nil
  state.auth_error = nil
  state.cfg.client_id = ""
  state.cfg.client_secret = ""
  state.form_err_id = ""
  state.form_err_secret = ""
  save_state()
  -- Back to the page, which is at its first step again.
  if state.settings_view and state.settings_view:is_open() then state.page:back() end
  render_main()
end

-- Setting up, one step at a time: the app on Trakt, its secret, signing in.
local function build_setup_view()
  local blocks = {}
  local function add(block) blocks[#blocks + 1] = block end
  local function step(n, title)
    add({ id = "step", kind = "heading", small = true, text = "Step " .. n .. " of 3" })
    add({ id = "step_title", kind = "heading", text = title })
  end
  local function step_error()
    if state.auth_error then
      add({ id = "auth_error", kind = "note", text = state.auth_error, error = true })
    end
  end

  if state.cfg.client_id == "" then
    step(1, "Create a free Trakt app")
    add({
      id = "step_text",
      kind = "note",
      text = "Trakt marks what you watch and remembers where you stopped. It asks everyone who connects a player to make their own app there first. It's free and takes a minute.",
    })
    step_error()
    add({
      id = "step_rows",
      kind = "list",
      look = "rows",
      label = "What to do on Trakt",
      items = {
        {
          icon = "tv",
          title = "Make an app on trakt.tv",
          sub = "Any name will do",
          buttons = {
            { title = "Create Trakt app", tip = "Opens trakt.tv in your browser", pressed = function() revlc.browse(CREATE_APP_URL) end },
          },
        },
        {
          icon = "link",
          title = "Paste this as its Redirect URI",
          sub = OOB_REDIRECT,
          buttons = { { title = "Copy", tip = "Copy the Redirect URI", copy = OOB_REDIRECT } },
        },
      },
    })
    add(client_id_form("client_id", "Then paste the Client ID Trakt gives you", "Next"))
    return { blocks = blocks }
  end

  local app_row = {
    icon = "check",
    title = "Client ID",
    sub = mask_id(state.cfg.client_id),
    buttons = { { title = "Start over", tip = "Paste another Client ID and Client Secret", pressed = forget_credentials } },
  }

  if state.cfg.client_secret == "" then
    step(2, "Paste the Client Secret")
    add({
      id = "step_text",
      kind = "note",
      text = "It's on the same page on Trakt, under the Client ID. Both are kept on this computer, in a file only you can read.",
    })
    step_error()
    add({ id = "step_rows", kind = "list", look = "rows", label = "Your Trakt app", items = { app_row } })
    add(client_secret_form("client_secret", "Client Secret", "Next"))
    return { blocks = blocks }
  end

  local flow = state.auth_flow
  if flow and flow.stage ~= "requesting" then
    step(3, "Type this code on Trakt")
    local minutes = math.max(1, math.ceil((flow.expires_at - os.time()) / 60))
    add({
      id = "step_rows",
      kind = "list",
      look = "rows",
      label = "Signing in",
      items = {
        {
          icon = "link",
          title = flow.user_code,
          sub = "Your code",
          buttons = { { title = "Copy", tip = "Copy the code", copy = flow.user_code } },
        },
        {
          icon = "external",
          title = "Open Trakt and type the code",
          sub = flow.verification_url,
          buttons = { { title = "Open Trakt", pressed = function() revlc.browse(flow.verification_url) end } },
        },
      },
    })
    add({
      id = "step_wait",
      kind = "note",
      busy = true,
      text = "Waiting for you on Trakt. The code works for another " .. (minutes == 1 and "minute" or minutes .. " minutes") .. ".",
      button = { title = "Cancel", pressed = function() cancel_device_auth() end },
    })
    return { blocks = blocks }
  end

  step(3, "Sign in to Trakt")
  add({
    id = "step_text",
    kind = "note",
    text = "You get a short code to type on trakt.tv. ReVLC never sees your password.",
  })
  step_error()
  add({
    id = "step_rows",
    kind = "list",
    look = "rows",
    label = "Signing in",
    items = {
      {
        icon = "users",
        title = "Your Trakt account",
        sub = flow and "Asking Trakt for a code…" or "Not signed in",
        busy = flow ~= nil,
        buttons = { { title = state.auth_error and "Try again" or "Sign in", disabled = flow ~= nil, pressed = function() start_device_auth() end } },
      },
      app_row,
    },
  })
  return { blocks = blocks }
end

local function build_now_playing_block()
  local sess = state.session
  if not sess then
    return {
      id = "now_playing",
      kind = "note",
      text = state.cfg.auto_scrobble
        and "Nothing is playing. Films and episodes you play here are marked on Trakt."
        or "Nothing is playing.",
    }
  end

  local buttons = {}
  if sess.parsed and (not sess.resolved or sess.status_bad) and not sess.resolving then
    buttons[1] = { title = "Try again", pressed = function() resolve_session_media(sess, true) end }
  end
  return {
    id = "now_playing",
    kind = "list",
    look = "rows",
    label = "Playing now",
    items = {
      {
        icon = sess.play_state == "playing" and "play" or "pause",
        title = sess.resolved and format_resolved_label(sess.resolved)
          or (sess.parsed and format_parsed_label(sess.parsed))
          or (sess.raw_name ~= "" and sess.raw_name)
          or "What's playing",
        sub = not sess.status_bad and sess.status_text or "",
        status = sess.status_bad and sess.status_text or "",
        bad = sess.status_bad == true,
        busy = sess.resolving or sess.sending,
        ["end"] = sess.length_s > 0
          and (format_duration(sess.time_s) .. " / " .. format_duration(sess.length_s))
          or string.format("%.0f%%", sess.progress or 0),
        buttons = buttons,
      },
    },
  }
end

local function build_dashboard_view()
  local blocks = {}
  local function add(block) blocks[#blocks + 1] = block end

  if state.last_error then
    add({
      id = "last_error",
      kind = "note",
      text = state.last_error,
      error = true,
      button = {
        title = "Dismiss",
        pressed = function()
          state.last_error = nil
          render_main()
        end,
      },
    })
  end

  local sync_title, sync_sub = "Not synced yet", "Sync brings in where you stopped on your other devices"
  if state.syncing then
    sync_title, sync_sub = "Syncing with Trakt…", ""
  elseif state.last_sync_at > 0 then
    sync_title, sync_sub = "Synced " .. format_time_short(state.last_sync_at), state.last_sync_summary
  end
  add({
    id = "account",
    kind = "list",
    look = "rows",
    label = "Your Trakt account",
    items = {
      {
        icon = "check",
        title = state.auth.username ~= "" and ("Connected as " .. state.auth.username) or "Connected to Trakt",
        sub = joined(state.auth.name, state.auth.vip and "Trakt VIP" or nil),
        buttons = {
          {
            title = "Sign out",
            confirm = "Sign out of Trakt? Your Client ID and Client Secret stay here for next time.",
            pressed = function() sign_out() end,
          },
        },
      },
      {
        icon = state.sync_error and "warning" or "sync",
        title = sync_title,
        sub = sync_sub,
        status = state.sync_error or "",
        bad = state.sync_error ~= nil,
        busy = state.syncing,
      },
    },
  })

  add({ id = "now_heading", kind = "heading", text = "Playing now", small = true })
  add(build_now_playing_block())

  add({ id = "marking_heading", kind = "heading", text = "Marking what you watch", small = true })
  add({
    id = "marking",
    kind = "list",
    look = "rows",
    label = "Marking what you watch",
    items = {
      {
        icon = "tv",
        title = "Mark what I watch on Trakt",
        sub = "Films and episodes, and where you stopped",
        switch = {
          on = state.cfg.auto_scrobble,
          tip = "Mark what I watch on Trakt",
          changed = function(on)
            state.cfg.auto_scrobble = on
            save_state()
            if on and state.session then
              if state.session.resolved then
                sync_playback_state(nil)
              else
                resolve_session_media(state.session, false)
              end
            end
            render_main()
          end,
        },
      },
    },
  })
  add({ id = "threshold_heading", kind = "heading", text = "Counts as watched after", small = true })
  add({
    id = "threshold",
    kind = "choice",
    label = "Counts as watched after",
    options = THRESHOLD_LABELS,
    picked = threshold_index(state.cfg.threshold),
    pick = function(i)
      if THRESHOLD_OPTIONS[i] then
        state.cfg.threshold = THRESHOLD_OPTIONS[i]
        save_state()
        render_main()
      end
    end,
  })

  if #state.remote_playback > 0 then
    local rows = {}
    for _, item in ipairs(state.remote_playback) do
      rows[#rows + 1] = {
        icon = item.type == "episode" and "tv" or "movie",
        title = item.title,
        sub = joined(
          item.sub_title,
          item.paused_at > 0 and ("Stopped " .. format_time_short(item.paused_at)) or nil,
          item.merged and "Resumes here too" or nil
        ),
        ["end"] = string.format("%.0f%%", item.progress),
      }
    end
    add({ id = "remote_playback_heading", kind = "heading", text = "In progress on Trakt", small = true })
    add({ id = "remote_playback", kind = "list", look = "rows", label = "In progress on Trakt", items = rows })
  end

  if #state.remote_history > 0 then
    local rows = {}
    for _, item in ipairs(state.remote_history) do
      rows[#rows + 1] = {
        icon = item.type == "episode" and "tv" or "movie",
        title = item.title,
        sub = item.sub_title,
        ["end"] = format_time_short(item.watched_at),
      }
    end
    add({ id = "remote_history_heading", kind = "heading", text = "Watched lately", small = true })
    add({ id = "remote_history", kind = "list", look = "rows", label = "Watched lately", items = rows })
  end

  if #state.activity > 0 then
    local rows = {}
    for _, e in ipairs(state.activity) do
      rows[#rows + 1] = {
        icon = e.icon,
        title = e.title,
        sub = not e.is_error and e.detail or "",
        status = e.is_error and e.detail or "",
        bad = e.is_error,
        ["end"] = format_clock(e.at),
      }
    end
    add({
      id = "activity_heading",
      kind = "heading",
      text = "Sent from this computer",
      small = true,
      button = {
        title = "Clear",
        pressed = function()
          state.activity = {}
          save_state()
          render_main()
        end,
      },
    })
    add({ id = "activity", kind = "list", look = "rows", label = "Sent from this computer", items = rows })
  end

  return {
    blocks = blocks,
    buttons = {
      {
        title = state.syncing and "Syncing…" or "Sync now",
        icon = "sync",
        tip = "Bring in where you stopped, and what you watched, from Trakt",
        disabled = state.syncing,
        pressed = function() sync_now() end,
      },
      { title = "Settings", icon = "settings", tip = "Your Trakt app's Client ID and Client Secret", pressed = function() open_settings_view() end },
    },
  }
end

local function build_settings_view()
  return {
    back = "Trakt",
    blocks = {
      { id = "s_heading", kind = "heading", text = "Your Trakt app" },
      {
        id = "s_text",
        kind = "note",
        text = "ReVLC talks to Trakt through the app you made there. Its two codes are kept on this computer, in a file only you can read.",
      },
      {
        id = "s_saved",
        kind = "list",
        look = "rows",
        label = "Saved",
        items = {
          {
            icon = "check",
            title = "Client ID",
            sub = mask_id(state.cfg.client_id),
            buttons = {
              {
                title = "Forget both",
                confirm = "Forget the Client ID and Client Secret? You'll be signed out too.",
                pressed = forget_credentials,
              },
            },
          },
          { icon = "check", title = "Client Secret", sub = "Saved, not shown" },
        },
      },
      client_id_form(settings_form_id("client_id"), "Use another Client ID", "Save"),
      client_secret_form(settings_form_id("client_secret"), "Use another Client Secret", "Save"),
    },
  }
end

function render_main()
  if not state.alive or not state.main_view then return end
  if not state.main_view:is_open() then return end
  local view = is_signed_in() and build_dashboard_view() or build_setup_view()
  state.main_view:show(view)
end

function render_settings()
  if not state.alive or not state.settings_view then return end
  if not state.settings_view:is_open() then return end
  state.settings_view:show(build_settings_view())
end

function open_settings_view()
  if not state.page then return end
  if state.settings_view and state.settings_view:is_open() then
    return render_settings()
  end
  state.settings_view = state.page:push(build_settings_view())
end

-- Lifecycle & VLC Listener Hooks --------------------------------------------

function activate()
  if not revlc then
    log_warn("Trakt Sync needs ReVLC")
    if vlc and vlc.deactivate then vlc.deactivate() end
    return
  end

  state.alive = true
  load_state()
  update_setup()

  state.page = revlc.page({
    title = "Trakt",
    icon = "tv",
    opened = function()
      if state.session then
        local metrics = read_playback_metrics()
        if metrics.status ~= "stopped" then
          state.session.time_s = metrics.time_s
          state.session.length_s = metrics.length_s
          state.session.progress = metrics.progress
          state.session.play_state = metrics.status
        end
      end
      local view = is_signed_in() and build_dashboard_view() or build_setup_view()
      if state.main_view and state.main_view:is_open() then
        state.main_view:show(view)
      else
        state.main_view = state.page:reset(view)
      end
      if is_signed_in() and state.auth.username == "" then
        fetch_user_profile()
      end
    end,
  })

  if is_signed_in() then
    if state.auth.username == "" then
      fetch_user_profile()
    end
    -- Pick up anything already playing when the add-on is turned on
    start_or_update_session(false)
  end
end

function deactivate()
  if not state.alive then return end
  state.alive = false
  state.auth_flow = nil
  state.tick_seq = state.tick_seq + 1

  if state.session then
    local metrics = read_playback_metrics()
    if metrics.progress > 0 then
      state.session.progress = metrics.progress
    end
    finalize_session(state.session, true)
    state.session = nil
  end

  save_state()
  state.page = nil
  state.main_view = nil
  state.settings_view = nil
end

function input_changed()
  if not state.alive then return end
  start_or_update_session(false)
end

function playing_changed(status)
  if not state.alive then return end
  sync_playback_state(status)
end

function meta_changed()
  if not state.alive then return end
  start_or_update_session(false)
end
