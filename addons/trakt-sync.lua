--[[
Trakt Sync for ReVLC
Automatic movie and TV episode scrobbling, OAuth Device Code sign-in, and
playback progress / watch history sync with Trakt.tv (API v2).

Users supply their own Trakt Client ID and Client Secret in the add-on UI.
Credentials and OAuth tokens are stored privately via revlc.save().
Strict Lua 5.1 compatible.
]]

local API_BASE = "https://api.trakt.tv"
local APP_VERSION = "1.0.0"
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
    shortdesc = "Automatic Trakt scrobbling and playback progress sync",
    description = "Connect your Trakt account using Device Code OAuth to automatically scrobble movies and TV episodes, sync in-progress playback resume points with ReVLC history, and view recent Trakt watches.",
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
  return s:sub(1, 6) .. "..." .. s:sub(-4)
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
  if diff >= 0 and diff < 60 then return "Just now" end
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

local function normalize_match_title(s)
  s = trim(tostring(s or "")):lower()
  s = s:gsub("['`’]", "")
  s = s:gsub("[^%w]+", " ")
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
  -- Strip trailing hyphens, colons, open brackets
  s = s:gsub("[%s%-:–%(%[]+$", "")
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
  local created = tonumber(payload.created_at) or os.time()
  local expires_in = tonumber(payload.expires_in) or 86400
  state.auth.access_token = access
  if refresh ~= "" then
    state.auth.refresh_token = refresh
  end
  state.auth.expires_at = created + expires_in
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

local function ensure_token(force_refresh, done)
  if not has_credentials() then
    return done(nil, "Trakt Client ID and Client Secret are required")
  end
  local now = os.time()
  local needs_refresh = force_refresh
    or state.auth.access_token == ""
    or (state.auth.expires_at > 0 and now >= (state.auth.expires_at - TOKEN_REFRESH_MARGIN))

  if not needs_refresh then
    return done(state.auth.access_token, nil)
  end

  if state.auth.refresh_token == "" then
    return done(nil, "Session expired. Please sign in with Trakt again.")
  end

  state.refresh_waiters[#state.refresh_waiters + 1] = done
  if state.refreshing then return end
  state.refreshing = true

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

    local err_msg = "Could not refresh Trakt token"
    if status == 400 or status == 401 then
      clear_auth_tokens()
      err_msg = "Trakt session expired or revoked. Please sign in again."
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

local function trakt_authed_request(opts, done, retried)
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
      if status == 401 and not retried and state.auth.refresh_token ~= "" then
        return ensure_token(true, function(new_token, refresh_err)
          if not new_token then
            return done(nil, refresh_err or "Trakt authorization expired", 401)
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
    state.auth_error = "Enter and save both your Trakt Client ID and Client Secret first."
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
      local detail = status == 403 and "Invalid Trakt Client ID (HTTP 403)."
        or ("Could not start Trakt sign-in: " .. tostring(why or "unexpected response"))
      return fail_flow(detail)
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
        return fail_flow("Activation code expired. Click Sign in with Trakt for a new code.")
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
          log_activity("check", "Signed in to Trakt", "OAuth Device Code approved", false)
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
          return fail_flow("Invalid activation code (HTTP 404). Try signing in again.")
        elseif tok_status == 409 then
          return fail_flow("That activation code was already used (HTTP 409). Start a new sign-in.")
        elseif tok_status == 410 then
          return fail_flow("Activation code expired (HTTP 410). Click Sign in with Trakt for a new code.")
        elseif tok_status == 418 then
          return fail_flow("Sign-in was denied on Trakt (HTTP 418).")
        elseif tok_status == 401 or tok_status == 403 then
          return fail_flow("Trakt rejected Client ID or Client Secret (HTTP " .. tostring(tok_status) .. ").")
        else
          flow.net_errors = flow.net_errors + 1
          if flow.net_errors <= 3 then
            revlc.later(flow.interval, poll)
            return
          end
          return fail_flow("Lost connection while waiting for Trakt: " .. tostring(tok_why or "network error"))
        end
      end)
    end

    revlc.later(flow.interval, poll)
  end)
end

function sign_out()
  local old_token = state.auth.access_token
  if old_token ~= "" and has_credentials() then
    -- Best-effort revoke without json = true (response may be empty)
    revlc.fetch({
      url = API_BASE .. "/oauth/revoke",
      method = "POST",
      headers = trakt_headers(false),
      body = {
        token = old_token,
        client_id = state.cfg.client_id,
        client_secret = state.cfg.client_secret,
      },
    }, function() end)
  end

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
      local cand_title = text(obj.title)
      local cand_norm = normalize_match_title(cand_title)
      local cand_year = tonumber(obj.year)

      -- Require an exact normalized title match so unrelated filenames never
      -- scrobble the wrong movie or show to the user's Trakt account.
      if cand_norm == target_norm then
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
    return done(nil, "Could not parse media title")
  end

  local cache_key = parsed.key
  if not force_fresh then
    local cached = state.search_cache[cache_key]
    if cached then
      if cached.resolved then
        return done(cached.resolved, nil)
      elseif (os.time() - (cached.at or 0)) < NEGATIVE_CACHE_TTL then
        return done(nil, cached.why or "Not found on Trakt")
      end
    end
  end

  if parsed.kind == "movie" then
    local function search_movie(use_year)
      local q = "/search/movie?query=" .. url_encode(parsed.title) .. "&limit=10"
      if use_year and parsed.year then
        q = q .. "&years=" .. tostring(parsed.year)
      end
      trakt_request({ path = q, method = "GET", auth = false, json = true }, function(answer, why)
        if type(answer) ~= "table" then
          return done(nil, "Trakt search failed: " .. tostring(why or "network error"))
        end
        local match = pick_best_search_match(answer, "movie", parsed.title, parsed.year)
        if not match and use_year and parsed.year then
          -- Retry without strict year filter in case release year differs by +/- 1
          return search_movie(false)
        end
        if not match then
          cache_put(cache_key, { resolved = nil, why = "Movie not found on Trakt", at = os.time() })
          return done(nil, "Movie not found on Trakt")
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
    local q = "/search/show?query=" .. url_encode(parsed.show) .. "&limit=10"
    if use_year and parsed.year then
      q = q .. "&years=" .. tostring(parsed.year)
    end
    trakt_request({ path = q, method = "GET", auth = false, json = true }, function(answer, why)
      if type(answer) ~= "table" then
        return done(nil, "Trakt search failed: " .. tostring(why or "network error"))
      end
      local show = pick_best_search_match(answer, "show", parsed.show, parsed.year)
      if not show and use_year and parsed.year then
        return search_show(false)
      end
      if not show then
        cache_put(cache_key, { resolved = nil, why = "Show not found on Trakt", at = os.time() })
        return done(nil, "Show not found on Trakt")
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

  local time_s, length_s, progress, input_state = 0, 0, 0, 4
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
        sess.status_text = string.format("Scrobbling active (%.0f%%)", raw_progress or send_progress)
        sess.status_bad = false
        log_activity("play", label, string.format("Started scrobbling at %.0f%%", raw_progress or send_progress), false)
      elseif action == "pause" then
        sess.status_text = string.format("Paused on Trakt (%.0f%%)", raw_progress or send_progress)
        sess.status_bad = false
        log_activity("pause", label, string.format("Paused at %.0f%%", raw_progress or send_progress), false)
      elseif action == "stop" then
        if resp_action == "scrobble" or will_mark_watched then
          sess.scrobbled = true
          sess.status_text = string.format("Scrobbled as watched (%.0f%%)", raw_progress or send_progress)
          sess.status_bad = false
          log_activity("check", label, string.format("Scrobbled as watched at %.0f%%", raw_progress or send_progress), false)
        else
          sess.status_text = string.format("Stopped · progress saved (%.0f%%)", raw_progress or send_progress)
          sess.status_bad = false
          log_activity("pause", label, string.format("Stopped at %.0f%% (below %d%% threshold)", raw_progress or send_progress, state.cfg.threshold), false)
        end
      end
      if state.session == sess then render_main() end
      return
    end

    if status == 409 and action == "stop" then
      -- Trakt returns 409 when this item was already scrobbled within the cooldown window
      sess.scrobbled = true
      sess.status_text = "Already scrobbled recently"
      sess.status_bad = false
      log_activity("check", label, "Already scrobbled on Trakt", false)
      if state.session == sess then render_main() end
      return
    end

    local err_detail = "Scrobble " .. action .. " failed"
      .. (status and (" (HTTP " .. tostring(status) .. ")") or "")
      .. (why and (": " .. tostring(why)) or "")
    sess.status_text = err_detail
    sess.status_bad = true
    -- Allow retry on next state change
    sess.last_sent = nil
    log_warn(err_detail)
    log_activity("warning", label, err_detail, true)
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
        -- before the very end never loses the watch.
        if not sess.scrobbled and metrics.progress >= state.cfg.threshold then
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
  sess.status_text = "Matching on Trakt..."
  sess.status_bad = false
  render_main()

  if not has_credentials() then
    sess.resolving = false
    sess.status_text = "Configure Trakt Client ID to match media"
    sess.status_bad = false
    render_main()
    return
  end

  resolve_media(sess.parsed, force_fresh, function(resolved, why)
    if not state.alive or not state.session or state.session.id ~= sid then return end
    sess.resolving = false
    if not resolved then
      sess.resolved = nil
      sess.status_text = why or "Not found on Trakt"
      sess.status_bad = true
      render_main()
      return
    end

    sess.resolved = resolved
    sess.status_bad = false
    sess.status_text = state.cfg.auto_scrobble and "Matched on Trakt" or "Matched (auto-scrobble off)"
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
    finalized = false,
    last_sent = nil,
    time_s = metrics.time_s,
    length_s = metrics.length_s,
    progress = metrics.progress,
    play_state = metrics.status,
    status_text = parsed and "Pending match..." or "Unrecognized filename/metadata",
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

  if status_code == 2 or metrics.status == "playing" then
    sess.play_state = "playing"
    if sess.resolved and state.cfg.auto_scrobble and is_signed_in() then
      sess.started = true
      send_scrobble(sess, "start", metrics.progress, false)
    end
    schedule_tick()
  elseif status_code == 3 or metrics.status == "paused" then
    sess.play_state = "paused"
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

  local to_merge = {}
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
          item.merged = true
        end
      end
    end
  end

  if #to_merge > 0 then
    local ok_m, err_m = pcall(revlc.merge_history, to_merge)
    if not ok_m then
      log_warn("revlc.merge_history failed: " .. tostring(err_m))
      return 0
    end
  end

  return #to_merge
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
    revlc.notify("Sign in to Trakt before syncing", "error")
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
      state.sync_error = table.concat(err_msgs, " | ")
      revlc.notify("Trakt sync failed", "error")
      log_activity("warning", "Sync failed", state.sync_error, true)
      render_main()
      return
    end

    local merged_count = 0
    if pb_items then
      merged_count = merge_remote_playback_into_history(pb_items)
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
      string.format("%d recent watches", hist_count),
    }
    if merged_count > 0 then
      parts[#parts + 1] = string.format("updated %d local resume %s", merged_count, merged_count == 1 and "point" or "points")
    end
    state.last_sync_summary = table.concat(parts, " · ")
    if #err_msgs > 0 then
      state.sync_error = table.concat(err_msgs, " | ")
    end

    revlc.notify("Trakt synced: " .. state.last_sync_summary)
    log_activity("sync", "Playback & history synced", state.last_sync_summary, false)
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

local function credential_blocks(prefix_id)
  local blocks = {}

  blocks[#blocks + 1] = {
    id = prefix_id .. "_id_form",
    kind = "form",
    label = "Trakt Client ID",
    placeholder = state.cfg.client_id ~= ""
      and ("Saved (" .. mask_id(state.cfg.client_id) .. ") - paste new ID to replace")
      or "Paste your Trakt Client ID",
    button = "Save ID",
    secret = false,
    error = state.form_err_id,
    submit = function(val)
      local cleaned = trim(val)
      if cleaned == "" then
        state.form_err_id = "Client ID cannot be empty."
        render_main()
        render_settings()
        return
      end
      state.cfg.client_id = cleaned
      state.form_err_id = ""
      state.auth_error = nil
      save_state()
      revlc.notify("Trakt Client ID saved")
      render_main()
      render_settings()
    end,
  }

  blocks[#blocks + 1] = {
    id = prefix_id .. "_secret_form",
    kind = "form",
    label = "Trakt Client Secret",
    placeholder = state.cfg.client_secret ~= ""
      and "Saved (hidden) - paste new secret to replace"
      or "Paste your Trakt Client Secret",
    button = "Save Secret",
    secret = true,
    error = state.form_err_secret,
    submit = function(val)
      local cleaned = trim(val)
      if cleaned == "" then
        state.form_err_secret = "Client Secret cannot be empty."
        render_main()
        render_settings()
        return
      end
      state.cfg.client_secret = cleaned
      state.form_err_secret = ""
      state.auth_error = nil
      save_state()
      revlc.notify("Trakt Client Secret saved")
      render_main()
      render_settings()
    end,
  }

  local status_items = {
    {
      icon = state.cfg.client_id ~= "" and "check" or "warning",
      title = "Client ID",
      sub = state.cfg.client_id ~= "" and mask_id(state.cfg.client_id) or "Not configured",
      dim = state.cfg.client_id == "",
    },
    {
      icon = state.cfg.client_secret ~= "" and "check" or "warning",
      title = "Client Secret",
      sub = state.cfg.client_secret ~= "" and "Stored privately (masked)" or "Not configured",
      dim = state.cfg.client_secret == "",
    },
  }

  if state.cfg.client_id ~= "" or state.cfg.client_secret ~= "" then
    status_items[2].buttons = {
      {
        title = "Clear credentials",
        icon = "trash",
        confirm = "Remove saved Client ID and Client Secret? You will also be signed out.",
        pressed = function()
          if is_signed_in() then sign_out() end
          state.cfg.client_id = ""
          state.cfg.client_secret = ""
          state.form_err_id = ""
          state.form_err_secret = ""
          save_state()
          revlc.notify("Trakt credentials cleared")
          render_main()
          render_settings()
        end,
      },
    }
  end

  blocks[#blocks + 1] = {
    id = prefix_id .. "_cred_status",
    kind = "list",
    look = "rows",
    label = "Saved API credentials",
    items = status_items,
  }

  return blocks
end

local function build_setup_view()
  local blocks = {}

  blocks[#blocks + 1] = {
    id = "setup_heading",
    kind = "heading",
    text = "Connect Trakt",
    button = {
      title = "Create Trakt App",
      icon = "external",
      tip = "Open trakt.tv/oauth/applications/new",
      pressed = function() revlc.browse(CREATE_APP_URL) end,
    },
  }

  blocks[#blocks + 1] = {
    id = "setup_instructions",
    kind = "note",
    text = "Scrobble movies and TV episodes automatically and sync playback progress with Trakt.tv.\n\n1. Open trakt.tv and create a free API application (set Redirect URI to urn:ietf:wg:oauth:2.0:oob).\n2. Save your Client ID and Client Secret below.\n3. Sign in with Trakt using the Device Code.",
  }

  if state.auth_error then
    blocks[#blocks + 1] = {
      id = "auth_error",
      kind = "note",
      text = state.auth_error,
      error = true,
    }
  end

  -- Active Device Code authorization panel
  if state.auth_flow then
    local flow = state.auth_flow
    if flow.stage == "requesting" then
      blocks[#blocks + 1] = {
        id = "auth_flow_card",
        kind = "note",
        text = "Requesting activation code from Trakt...",
        busy = true,
      }
    else
      local left = math.max(0, flow.expires_at - os.time())
      blocks[#blocks + 1] = {
        id = "auth_flow_card",
        kind = "list",
        look = "cards",
        label = "Authorize this device on Trakt",
        items = {
          {
            icon = "tv",
            label = "ACTIVATION CODE",
            title = flow.user_code,
            sub = "Visit " .. flow.verification_url .. " and enter this code",
            text = "Waiting for Trakt approval... Expires in " .. format_duration(left),
            busy = true,
            current = true,
            buttons = {
              {
                title = "Copy code",
                icon = "link",
                tip = "Copy activation code to clipboard",
                copy = flow.user_code,
              },
              {
                title = "Open trakt.tv/activate",
                icon = "external",
                tip = "Open Trakt activation page in browser",
                pressed = function() revlc.browse(flow.verification_url) end,
              },
              {
                title = "Cancel",
                icon = "trash",
                pressed = function() cancel_device_auth() end,
              },
            },
          },
        },
      }
    end
  elseif has_credentials() then
    blocks[#blocks + 1] = {
      id = "auth_start_card",
      kind = "list",
      look = "cards",
      items = {
        {
          icon = "tv",
          title = "Ready to sign in",
          sub = "Credentials saved. Authenticate with Trakt using a one-time device code.",
          buttons = {
            {
              title = "Sign in with Trakt",
              icon = "tv",
              pressed = function() start_device_auth() end,
            },
          },
        },
      },
    }
  end

  blocks[#blocks + 1] = {
    id = "cred_heading",
    kind = "heading",
    text = "Trakt API Credentials",
    small = true,
  }

  for _, b in ipairs(credential_blocks("setup")) do
    blocks[#blocks + 1] = b
  end

  return {
    blocks = blocks,
    buttons = {
      {
        title = "Create Trakt App",
        icon = "external",
        tip = "Open trakt.tv/oauth/applications/new",
        pressed = function() revlc.browse(CREATE_APP_URL) end,
      },
    },
  }
end

local function build_now_scrobbling_block()
  local sess = state.session
  if not sess then
    return {
      id = "now_scrobbling",
      kind = "list",
      look = "cards",
      items = {
        {
          icon = "tv",
          title = "Nothing playing",
          sub = state.cfg.auto_scrobble
            and "Play a movie or TV episode in ReVLC to scrobble automatically."
            or "Auto-scrobbling is currently paused in settings.",
          dim = true,
        },
      },
    }
  end

  local title = sess.resolved and format_resolved_label(sess.resolved)
    or (sess.parsed and format_parsed_label(sess.parsed))
    or (sess.raw_name ~= "" and sess.raw_name)
    or "Current media"

  local kind_label = "MEDIA"
  if sess.resolved then
    kind_label = sess.resolved.kind == "episode" and "EPISODE" or "MOVIE"
  elseif sess.parsed then
    kind_label = sess.parsed.kind == "episode" and "EPISODE" or "MOVIE"
  end

  local state_word = sess.play_state == "playing" and "Playing"
    or (sess.play_state == "paused" and "Paused" or "Active")

  local time_part = sess.length_s > 0
    and (format_duration(sess.time_s) .. " / " .. format_duration(sess.length_s))
    or ""

  local progress_part = string.format("%.1f%%", sess.progress or 0)
  local icon = sess.resolving and "sync"
    or (sess.play_state == "playing" and "play" or "pause")

  local buttons = {}
  if sess.parsed and (not sess.resolved or sess.status_bad) and not sess.resolving then
    buttons[#buttons + 1] = {
      title = "Retry match",
      icon = "refresh",
      pressed = function() resolve_session_media(sess, true) end,
    }
  end

  return {
    id = "now_scrobbling",
    kind = "list",
    look = "cards",
    items = {
      {
        icon = icon,
        label = kind_label,
        title = title,
        sub = joined(state_word, progress_part, time_part),
        status = sess.status_text or "",
        bad = sess.status_bad == true,
        busy = sess.resolving or sess.sending,
        current = sess.play_state == "playing" and sess.resolved ~= nil,
        ["end"] = string.format("%.0f%%", sess.progress or 0),
        buttons = buttons,
      },
    },
  }
end

local function build_dashboard_view()
  local blocks = {}

  -- Connected account summary
  local user_title = state.auth.username ~= ""
    and ("Connected as @" .. state.auth.username)
    or "Connected to Trakt"
  local user_sub = joined(
    state.auth.name ~= "" and state.auth.name or nil,
    state.auth.vip and "Trakt VIP" or nil,
    state.cfg.auto_scrobble and ("Auto-scrobble at " .. tostring(state.cfg.threshold) .. "%") or "Auto-scrobble off"
  )

  blocks[#blocks + 1] = {
    id = "account_card",
    kind = "list",
    look = "rows",
    items = {
      {
        icon = "check",
        title = user_title,
        sub = user_sub,
        buttons = {
          {
            title = "Sign out",
            icon = "trash",
            confirm = "Sign out of Trakt? Your saved Client ID and Client Secret will stay configured.",
            pressed = function() sign_out() end,
          },
        },
      },
    },
  }

  if state.last_error then
    blocks[#blocks + 1] = {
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
    }
  end

  -- Now Scrobbling section
  blocks[#blocks + 1] = {
    id = "now_heading",
    kind = "heading",
    text = "Now Scrobbling",
    small = true,
  }
  blocks[#blocks + 1] = build_now_scrobbling_block()

  -- Scrobble settings section
  blocks[#blocks + 1] = {
    id = "settings_heading",
    kind = "heading",
    text = "Scrobble Settings",
    small = true,
  }

  blocks[#blocks + 1] = {
    id = "settings_list",
    kind = "list",
    look = "rows",
    items = {
      {
        icon = "tv",
        title = "Automatic scrobbling",
        sub = "Send start, pause, and stop updates to Trakt while watching",
        switch = {
          on = state.cfg.auto_scrobble,
          tip = "Enable or disable automatic scrobbling",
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
      {
        icon = "settings",
        title = "Trakt API credentials",
        sub = "Client ID: " .. mask_id(state.cfg.client_id),
        buttons = {
          {
            title = "Manage",
            icon = "settings",
            pressed = function() open_settings_view() end,
          },
        },
      },
    },
  }

  blocks[#blocks + 1] = {
    id = "threshold_choice",
    kind = "choice",
    label = "Scrobble threshold",
    options = THRESHOLD_LABELS,
    picked = threshold_index(state.cfg.threshold),
    pick = function(i)
      local chosen = THRESHOLD_OPTIONS[i]
      if chosen then
        state.cfg.threshold = chosen
        save_state()
        revlc.notify("Scrobble threshold set to " .. tostring(chosen) .. "%")
        render_main()
      end
    end,
  }

  -- Playback progress & watch history sync
  blocks[#blocks + 1] = {
    id = "sync_heading",
    kind = "heading",
    text = "Playback Progress & History",
    small = true,
    button = {
      title = state.syncing and "Syncing..." or "Sync Playback Progress",
      icon = "sync",
      disabled = state.syncing,
      pressed = function() sync_now() end,
    },
  }

  if state.syncing then
    blocks[#blocks + 1] = {
      id = "sync_status",
      kind = "note",
      text = "Fetching in-progress playback and watch history from Trakt...",
      busy = true,
    }
  elseif state.sync_error then
    blocks[#blocks + 1] = {
      id = "sync_status",
      kind = "note",
      text = "Sync warning: " .. state.sync_error,
      error = true,
    }
  elseif state.last_sync_at > 0 then
    blocks[#blocks + 1] = {
      id = "sync_status",
      kind = "note",
      text = "Last synced " .. format_time_short(state.last_sync_at) .. " · " .. state.last_sync_summary,
    }
  else
    blocks[#blocks + 1] = {
      id = "sync_status",
      kind = "note",
      text = "Click Sync Playback Progress to pull Trakt in-progress items, merge newer resume points into ReVLC history, and load your recent watches.",
    }
  end

  -- In-progress list from Trakt
  if #state.remote_playback > 0 then
    local pb_rows = {}
    for _, item in ipairs(state.remote_playback) do
      pb_rows[#pb_rows + 1] = {
        icon = item.type == "episode" and "tv" or "movie",
        title = item.title,
        sub = joined(
          item.sub_title ~= "" and item.sub_title or nil,
          item.paused_at > 0 and ("Paused " .. format_time_short(item.paused_at)) or nil,
          item.merged and "Synced to ReVLC history" or nil
        ),
        ["end"] = string.format("%.0f%%", item.progress),
      }
    end
    blocks[#blocks + 1] = {
      id = "remote_playback",
      kind = "list",
      look = "rows",
      label = "In-progress on Trakt",
      items = pb_rows,
    }
  elseif state.last_sync_at > 0 then
    blocks[#blocks + 1] = {
      id = "remote_playback",
      kind = "note",
      text = "No in-progress items on Trakt.",
    }
  end

  -- Recent watches list from Trakt
  if #state.remote_history > 0 then
    local hist_rows = {}
    for _, item in ipairs(state.remote_history) do
      hist_rows[#hist_rows + 1] = {
        icon = "check",
        title = item.title,
        sub = joined(
          item.sub_title ~= "" and item.sub_title or nil,
          item.action ~= "" and item.action or nil
        ),
        ["end"] = item.watched_at > 0 and format_time_short(item.watched_at) or "",
      }
    end
    blocks[#blocks + 1] = {
      id = "remote_history",
      kind = "list",
      look = "rows",
      label = "Recent watches on Trakt",
      items = hist_rows,
    }
  elseif state.last_sync_at > 0 then
    blocks[#blocks + 1] = {
      id = "remote_history",
      kind = "note",
      text = "No recent watches found on Trakt.",
    }
  end

  -- Recent Scrobble Activity Log (last 20 events)
  blocks[#blocks + 1] = {
    id = "activity_heading",
    kind = "heading",
    text = "Recent Scrobble Activity",
    small = true,
    button = #state.activity > 0 and {
      title = "Clear",
      icon = "trash",
      pressed = function()
        state.activity = {}
        save_state()
        render_main()
      end,
    } or nil,
  }

  if #state.activity > 0 then
    local act_rows = {}
    for _, e in ipairs(state.activity) do
      act_rows[#act_rows + 1] = {
        icon = e.icon,
        title = e.title,
        sub = e.detail,
        ["end"] = format_clock(e.at),
        bad = e.is_error,
      }
    end
    blocks[#blocks + 1] = {
      id = "activity_log",
      kind = "list",
      look = "rows",
      items = act_rows,
    }
  else
    blocks[#blocks + 1] = {
      id = "activity_log",
      kind = "note",
      text = "No scrobble activity recorded yet.",
    }
  end

  return {
    blocks = blocks,
    buttons = {
      {
        title = state.syncing and "Syncing..." or "Sync Playback Progress",
        icon = "sync",
        tip = "Fetch Trakt playback progress and watch history",
        disabled = state.syncing,
        pressed = function() sync_now() end,
      },
      {
        title = "Settings",
        icon = "settings",
        tip = "Manage Trakt API credentials and token",
        pressed = function() open_settings_view() end,
      },
    },
  }
end

local function build_settings_view()
  local blocks = {
    {
      id = "s_heading",
      kind = "heading",
      text = "Trakt API Settings",
      button = {
        title = "Create Trakt App",
        icon = "external",
        pressed = function() revlc.browse(CREATE_APP_URL) end,
      },
    },
    {
      id = "s_info",
      kind = "note",
      text = "Your Client ID and Client Secret are saved locally in ReVLC's private extension storage. Use Redirect URI urn:ietf:wg:oauth:2.0:oob when creating your app on trakt.tv.",
    },
  }

  for _, b in ipairs(credential_blocks("settings")) do
    blocks[#blocks + 1] = b
  end

  if is_signed_in() then
    local expiry_sub = "Unknown"
    if state.auth.expires_at > 0 then
      local left = state.auth.expires_at - os.time()
      if left <= 0 then
        expiry_sub = "Expired (will refresh automatically)"
      else
        expiry_sub = "Valid for " .. format_duration(left)
      end
    end
    blocks[#blocks + 1] = {
      id = "s_token_heading",
      kind = "heading",
      text = "OAuth Token",
      small = true,
    }
    blocks[#blocks + 1] = {
      id = "s_token_list",
      kind = "list",
      look = "rows",
      items = {
        {
          icon = "info",
          title = "Access token status",
          sub = expiry_sub,
          buttons = {
            {
              title = "Refresh token",
              icon = "refresh",
              disabled = state.refreshing or state.auth.refresh_token == "",
              pressed = function()
                ensure_token(true, function(tok, err)
                  if tok then
                    revlc.notify("Trakt token refreshed")
                  else
                    revlc.notify(err or "Token refresh failed", "error")
                  end
                  render_settings()
                end)
              end,
            },
          },
        },
      },
    }
  end

  return {
    back = "Trakt",
    blocks = blocks,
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
    log_warn("Trakt Sync requires ReVLC's extension API")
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
    -- Pick up anything already playing when the extension activates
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
