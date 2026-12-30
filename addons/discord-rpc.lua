--[[
Discord Rich Presence add-on for ReVLC.

Broadcasts your current ReVLC playback (movies, TV episodes, music, and streams)
to Discord over the local Discord IPC socket using ReVLC's v2 Lua extension API.
Strictly Lua 5.1 compatible (no external modules, no bitwise operators).
]]

-- Optional default Discord Application ID. Left empty in the public repository;
-- users can paste their own Discord Application ID on the Discord sidebar page,
-- or packagers can set an official ReVLC Application ID here.
local DEFAULT_CLIENT_ID = ""
local DISCORD_DEV_URL = "https://discord.com/developers/applications"

-- Discord IPC opcodes
local OP_HANDSHAKE = 0
local OP_FRAME = 1
local OP_CLOSE = 2
local OP_PING = 3
local OP_PONG = 4

-- Discord activity types
local ACTIVITY_LISTENING = 2
local ACTIVITY_WATCHING = 3

-- Reconnect backoff intervals in seconds (capped at 30s)
local BACKOFF_STEPS = { 3, 5, 10, 15, 30 }
local HEARTBEAT_SECONDS = 5
local KEEPALIVE_SECONDS = 60
local HANDSHAKE_TIMEOUT_MS = 1500
local RESPONSE_TIMEOUT_MS = 200
local MAX_FRAME_LEN = 1048576
local MAX_DISCORD_TEXT_BYTES = 128

function descriptor()
  return {
    title = "Discord Rich Presence",
    version = "1.0.1",
    author = "ReVLC",
    shortdesc = "Show what you are watching or listening to on Discord",
    description = "Shows what you're watching or listening to as your Discord status, with privacy controls.",
    capabilities = { "input-listener", "playing-listener", "meta-listener" },
  }
end

-- ============================================================================
-- Pure Lua 5.1 little-endian framing
-- ============================================================================

local function pack_u32_le(n)
  n = math.floor(tonumber(n) or 0)
  if n < 0 then
    n = n + 4294967296
  end
  n = n % 4294967296
  local b1 = n % 256
  n = math.floor(n / 256)
  local b2 = n % 256
  n = math.floor(n / 256)
  local b3 = n % 256
  n = math.floor(n / 256)
  local b4 = n % 256
  return string.char(b1, b2, b3, b4)
end

local function unpack_u32_le(str, offset)
  if type(str) ~= "string" then
    return nil
  end
  offset = offset or 1
  local b1, b2, b3, b4 = string.byte(str, offset, offset + 3)
  if not b4 then
    return nil
  end
  return b1 + b2 * 256 + b3 * 65536 + b4 * 16777216
end

local function encode_frame(opcode, payload)
  payload = payload or ""
  return pack_u32_le(opcode) .. pack_u32_le(#payload) .. payload
end

-- ============================================================================
-- String, URI, and formatting helpers
-- ============================================================================

local function trim(s)
  if type(s) ~= "string" then
    return ""
  end
  local cleaned = string.gsub(s, "^%s+", "")
  cleaned = string.gsub(cleaned, "%s+$", "")
  return cleaned
end

local function is_non_empty(s)
  return type(s) == "string" and trim(s) ~= ""
end

local function pad2(n)
  local num = tonumber(n)
  if not num then
    return tostring(n or "")
  end
  if num < 10 then
    return "0" .. tostring(math.floor(num))
  end
  return tostring(math.floor(num))
end

local function format_duration(sec)
  sec = math.floor(tonumber(sec) or 0)
  if sec < 0 then
    sec = 0
  end
  local hours = math.floor(sec / 3600)
  local mins = math.floor((sec % 3600) / 60)
  local secs = sec % 60
  if hours > 0 then
    return string.format("%d:%02d:%02d", hours, mins, secs)
  end
  return string.format("%02d:%02d", mins, secs)
end

-- Truncate UTF-8 text cleanly without splitting a multi-byte sequence.
local function utf8_truncate(str, max_bytes)
  if #str <= max_bytes then
    return str
  end
  local cut = max_bytes
  -- UTF-8 continuation bytes are in range 0x80..0xBF (128..191).
  -- If the byte after our cut is a continuation byte, back up to the start of that character.
  while cut > 0 do
    local next_byte = string.byte(str, cut + 1)
    if next_byte and next_byte >= 128 and next_byte <= 191 then
      cut = cut - 1
    else
      break
    end
  end
  return string.sub(str, 1, cut)
end

-- Discord rejects activity text shorter than 2 characters or longer than 128 bytes.
local function clamp_discord_text(str)
  local cleaned = trim(str)
  if cleaned == "" then
    return nil
  end
  -- One character can be several bytes: only the first of them is outside 128..191.
  if #string.gsub(cleaned, "[\128-\191]", "") == 1 then
    return cleaned .. " "
  end
  if #cleaned > MAX_DISCORD_TEXT_BYTES then
    cleaned = trim(utf8_truncate(cleaned, MAX_DISCORD_TEXT_BYTES - 3)) .. "..."
  end
  return cleaned
end

local function decode_uri(str)
  if type(str) ~= "string" then
    return ""
  end
  if vlc and vlc.strings and type(vlc.strings.decode_uri) == "function" then
    local ok, decoded = pcall(vlc.strings.decode_uri, str)
    if ok and type(decoded) == "string" then
      return decoded
    end
  end
  local out = string.gsub(str, "%%(%x%x)", function(hex)
    local code = tonumber(hex, 16)
    if code then
      return string.char(code)
    end
    return "%" .. hex
  end)
  return out
end

local function strip_query_and_fragment(uri)
  local s = string.gsub(uri or "", "#.*$", "")
  s = string.gsub(s, "%?.*$", "")
  return s
end

local function is_stream_uri(uri)
  if type(uri) ~= "string" then
    return false
  end
  local lower = string.lower(uri)
  if string.sub(lower, 1, 7) == "file://" then
    return false
  end
  return string.match(lower, "^[a-z][a-z0-9%+%.%-]*://") ~= nil
end

local function extract_host(uri)
  if type(uri) ~= "string" then
    return nil
  end
  local host = string.match(uri, "^[a-zA-Z][a-zA-Z0-9%+%.%-]*://([^/:?#]+)")
  if host then
    host = string.gsub(host, "^www%.", "")
    if host ~= "" then
      return host
    end
  end
  return nil
end

local function extract_extension(uri)
  if type(uri) ~= "string" or uri == "" then
    return ""
  end
  local path = strip_query_and_fragment(uri)
  local filename = string.match(path, "([^/\\]+)$") or path
  local ext = string.match(filename, "%.([a-zA-Z0-9]+)$")
  if ext then
    return string.lower(ext)
  end
  return ""
end

local function extract_basename(uri)
  if type(uri) ~= "string" or uri == "" then
    return ""
  end
  local path = strip_query_and_fragment(uri)
  path = string.gsub(path, "[/\\]+$", "")
  local name = string.match(path, "([^/\\]+)$") or path
  return decode_uri(name)
end

-- ============================================================================
-- Media detection & release filename cleaner
-- ============================================================================

local AUDIO_EXTS = {
  mp3 = true, flac = true, aac = true, m4a = true, ogg = true, oga = true,
  opus = true, wav = true, wma = true, alac = true, aiff = true, aif = true,
  ape = true, wv = true, mka = true, mid = true, midi = true, dsf = true,
  dff = true, ac3 = true, dts = true, mp2 = true, amr = true, m4b = true,
  spx = true, caf = true,
}

local VIDEO_EXTS = {
  mp4 = true, m4v = true, mkv = true, avi = true, mov = true, wmv = true,
  flv = true, webm = true, mpeg = true, mpg = true, ts = true, m2ts = true,
  mts = true, vob = true, ogv = true, ["3gp"] = true, ["3g2"] = true,
  divx = true, asf = true, rm = true, rmvb = true, f4v = true, iso = true,
  m3u8 = true, mpd = true,
}

local function strip_media_extension(name)
  if type(name) ~= "string" or name == "" then
    return ""
  end
  local ext = string.match(name, "%.([a-zA-Z0-9]+)$")
  if ext then
    local low = string.lower(ext)
    if AUDIO_EXTS[low] or VIDEO_EXTS[low] then
      return string.sub(name, 1, #name - #ext - 1)
    end
  end
  return name
end

local RELEASE_EXACT_TAGS = {
  ["4k"] = true, ["8k"] = true, uhd = true, hdr = true, hdr10 = true,
  ["hdr10+"] = true, hdr10plus = true, dovi = true, dv = true, sdr = true,
  hlg = true, bluray = true, ["blu-ray"] = true, bd = true, bdrip = true,
  bdremux = true, brrip = true, ["br-rip"] = true, remux = true,
  webdl = true, ["web-dl"] = true, webrip = true, ["web-rip"] = true,
  hdtv = true, hdtvrip = true, pdtv = true, dvd = true, dvdrip = true,
  dvdscr = true, dvd5 = true, dvd9 = true, hdrip = true, ["hd-rip"] = true,
  hdcam = true, camrip = true, telesync = true, amzn = true, nf = true,
  dsnp = true, hmax = true, atvp = true, pcok = true, pmtp = true,
  hevc = true, avc = true, xvid = true, divx = true, av1 = true,
  ["10bit"] = true, ["10-bit"] = true, ["8bit"] = true, ["8-bit"] = true,
  ac3 = true, eac3 = true, ["e-ac-3"] = true, truehd = true, atmos = true,
  dts = true, ["dts-hd"] = true, dtshd = true, ["dts-x"] = true,
  ["dts-ma"] = true, flac = true, x264 = true, x265 = true, h264 = true,
  h265 = true, ["h.264"] = true, ["h.265"] = true,
}

local RELEASE_WORDS = {
  web = true, proper = true, repack = true, rerip = true, real = true,
  internal = true, limited = true, extended = true, unrated = true,
  uncut = true, remastered = true, imax = true, hybrid = true, multi = true,
  dual = true, dubbed = true, subbed = true, esub = true, esubs = true,
  hc = true, complete = true, hindi = true, eng = true, english = true,
  directors = true, cut = true, edition = true,
}

local function bare_token(token)
  local t = string.gsub(token, "^[%[%(]+", "")
  t = string.gsub(t, "[%]%)]+$", "")
  return t
end

local function is_release_tag_core(t)
  local low = string.lower(t)
  if RELEASE_EXACT_TAGS[low] then
    return true
  end
  if string.match(low, "^%d%d%d%d?[pi]$") then
    return true
  end
  if string.match(low, "^[xh]%.?26[45]$") then
    return true
  end
  if string.match(low, "^aac[%d%.]*$") or string.match(low, "^ddp[%d%.]*$")
    or string.match(low, "^dd[%d%.]+$") or string.match(low, "^dd%+[%d%.]*$") then
    return true
  end
  return false
end

local function is_release_tag(token)
  local t = bare_token(token)
  if t == "" then
    return false
  end
  if is_release_tag_core(t) then
    return true
  end
  local prefix = string.match(t, "^([^%-]+)%-")
  if prefix and is_release_tag_core(prefix) then
    return true
  end
  return false
end

local function is_release_word(token)
  local low = string.lower(bare_token(token))
  return RELEASE_WORDS[low] == true
end

local function match_year(token)
  local bare = bare_token(token)
  if string.match(bare, "^19%d%d$") or string.match(bare, "^20%d%d$") then
    return bare
  end
  return nil
end

local function split_words(s)
  local words = {}
  for w in string.gmatch(s, "%S+") do
    words[#words + 1] = w
  end
  return words
end

local function clean_title_fragment(s)
  local words = split_words(s or "")
  while #words > 0 and is_release_word(words[#words]) do
    words[#words] = nil
  end
  local joined = table.concat(words, " ")
  joined = string.gsub(joined, "^[%s%-%:%.,%(%[]+", "")
  joined = string.gsub(joined, "[%s%-%:%.,%(%[]+$", "")
  return trim(joined)
end

local function normalize_release_string(raw)
  local s = trim(raw)
  if s == "" then
    return ""
  end
  -- Strip leading bracketed release/fansub tags like "[SubsPlease] " or "[YTS.MX] "
  while true do
    local next_s, count = string.gsub(s, "^%[[^%]]*%]%s*", "")
    if count == 0 or next_s == "" then
      break
    end
    s = next_s
  end
  -- Strip leading website prefixes like "www.example.com - "
  s = string.gsub(s, "^[wW][wW][wW]%.?[%w%-]+%.[a-zA-Z][a-zA-Z][a-zA-Z]?%s*%-%s*", "")
  s = string.gsub(s, "^[%w%-]+%.[cC][oO][mM]%s*%-%s*", "")
  s = string.gsub(s, "^[%w%-]+%.[oO][rR][gG]%s*%-%s*", "")
  s = string.gsub(s, "^[%w%-]+%.[nN][eE][tT]%s*%-%s*", "")

  -- Replace underscores with spaces
  s = string.gsub(s, "_", " ")

  -- Replace dots with spaces when filename is dot-separated (e.g. The.Matrix.1999.1080p)
  -- while keeping initials/abbreviations like "Mr. Robot" or "S.W.A.T." intact.
  local trimmed = trim(s)
  local has_space = string.find(trimmed, "%s") ~= nil
  local first_word = string.match(trimmed, "^(%S+)") or ""
  local multi_char_parts = 0
  for part in string.gmatch(first_word, "[^%.]+") do
    if #part > 1 then
      multi_char_parts = multi_char_parts + 1
    end
  end
  if (not has_space) or multi_char_parts >= 2 then
    -- Preserve decimal audio channel tags like 5.1? Replacing dots is fine since
    -- tag matching catches 5/1 or we strip from the first release tag anyway.
    s = string.gsub(s, "%.", " ")
  end

  -- Strip trailing bracketed hashes/groups like " [1080p][ABCD1234]"
  s = string.gsub(s, "%s*%[[^%]]*%]$", "")
  s = string.gsub(s, "%s+", " ")
  return trim(s)
end

-- Extract TV episode code (S01E02, S01E02E03, S01E02-E03, 1x02) from normalized string.
local function find_episode_code(s)
  -- S01E02 or S01 E02 / S01-E02 with optional multi-episode tail (-E03 / E03)
  local start_pos, end_pos, season, ep, ep2 = string.find(s, "[sS](%d%d?)[%s%-%.]*[eE](%d%d?%d?)[%s%-]*[eE](%d%d?%d?)")
  if start_pos then
    -- Ensure boundary before 'S' and after last digit
    local before = start_pos > 1 and string.sub(s, start_pos - 1, start_pos - 1) or " "
    local after = end_pos < #s and string.sub(s, end_pos + 1, end_pos + 1) or " "
    if not string.match(before, "%w") and not string.match(after, "%w") then
      return start_pos, end_pos, season, ep, ep2, false
    end
  end

  start_pos, end_pos, season, ep = string.find(s, "[sS](%d%d?)[%s%-%.]*[eE](%d%d?%d?)")
  if start_pos then
    local before = start_pos > 1 and string.sub(s, start_pos - 1, start_pos - 1) or " "
    local after = end_pos < #s and string.sub(s, end_pos + 1, end_pos + 1) or " "
    if not string.match(before, "%w") and not string.match(after, "%w") then
      return start_pos, end_pos, season, ep, nil, false
    end
  end

  -- 1x02 format (requires release tag or clean separator to avoid false positives like "10x100")
  start_pos, end_pos, season, ep = string.find(s, "(%d%d?)[xX](%d%d%d?)")
  if start_pos then
    local before = start_pos > 1 and string.sub(s, start_pos - 1, start_pos - 1) or " "
    local after = end_pos < #s and string.sub(s, end_pos + 1, end_pos + 1) or " "
    if not string.match(before, "%w") and not string.match(after, "%w") then
      return start_pos, end_pos, season, ep, nil, true
    end
  end

  return nil
end

local function parse_filename(raw)
  local s = normalize_release_string(raw)
  if s == "" then
    return { title = "" }
  end

  local tokens = split_words(s)
  local first_tag_idx = nil
  for i = 2, #tokens do
    if is_release_tag(tokens[i]) then
      first_tag_idx = i
      break
    end
  end

  -- 1. Check for TV episode pattern
  local ep_start, ep_end, season, ep, ep2, is_nxm = find_episode_code(s)
  if ep_start then
    local prefix_str = string.sub(s, 1, ep_start - 1)
    local suffix_str = trim(string.sub(s, ep_end + 1))
    local suffix_tokens = split_words(suffix_str)

    local has_suffix_tag = false
    for i = 1, #suffix_tokens do
      if is_release_tag(suffix_tokens[i]) then
        has_suffix_tag = true
        break
      end
    end

    if (not is_nxm) or has_suffix_tag then
      -- Strip trailing year from show name like "The Office 2005 S01E01"
      prefix_str = string.gsub(prefix_str, "%(?[12][90]%d%d%)?%s*$", "")
      local show = clean_title_fragment(prefix_str)
      if show ~= "" then
        local ep_title_words = {}
        for i = 1, #suffix_tokens do
          local tok = suffix_tokens[i]
          if is_release_tag(tok) or is_release_word(tok) or match_year(tok) then
            break
          end
          ep_title_words[#ep_title_words + 1] = tok
        end
        local ep_title = clean_title_fragment(table.concat(ep_title_words, " "))
        -- Strip trailing release group suffix like "-NG" if there were no explicit tags
        if (not has_suffix_tag) and ep_title ~= "" then
          ep_title = trim(string.gsub(ep_title, "%s*%-[A-Za-z0-9]+$", ""))
        end
        return {
          kind_hint = "tv",
          show = show,
          season = pad2(season),
          episode = pad2(ep),
          episode_end = ep2 and pad2(ep2) or nil,
          episode_title = ep_title ~= "" and ep_title or nil,
          title = show,
        }
      end
    end
  end

  -- 2. Check for Movie / release-tagged video filename
  if first_tag_idx then
    local year_idx = nil
    local year_val = nil
    for i = 2, first_tag_idx - 1 do
      local y = match_year(tokens[i])
      if y then
        year_idx = i
        year_val = y
      end
    end

    local accept_release = year_idx ~= nil
    if not accept_release then
      local after_count = 0
      local tag_count = 0
      for i = first_tag_idx, #tokens do
        local b = bare_token(tokens[i])
        if not string.match(b, "^[%d%.]+$") then
          after_count = after_count + 1
          if is_release_tag(tokens[i]) then
            tag_count = tag_count + 1
          end
        end
      end
      if (tag_count >= 2 and tag_count * 2 >= after_count)
        or (tag_count == 1 and after_count == 1 and (string.match(tokens[first_tag_idx], "^[%[%(]") or string.find(tokens[first_tag_idx], "%-"))) then
        accept_release = true
      end
    end

    if accept_release then
      local stop_before = year_idx or first_tag_idx
      local title_parts = {}
      for i = 1, stop_before - 1 do
        title_parts[#title_parts + 1] = tokens[i]
      end
      local title = clean_title_fragment(table.concat(title_parts, " "))
      if title ~= "" then
        return {
          kind_hint = "movie",
          title = title,
          year = year_val,
        }
      end
    end
  end

  -- 3. Plain filename: strip leading track number (for audio like "01 - Artist - Track")
  local plain = string.gsub(s, "^%d%d?%s*[%.%-]%s+", "")
  local artist_part, title_part = string.match(plain, "^(.-)%s+%-%s+(.+)$")
  if is_non_empty(artist_part) and is_non_empty(title_part) then
    return {
      title = trim(title_part),
      artist = trim(artist_part),
      raw_title = trim(plain),
    }
  end

  return {
    title = trim(plain ~= "" and plain or s),
  }
end

-- ============================================================================
-- Settings & state
-- ============================================================================

local settings = {
  enabled = true,
  show_when_paused = true,
  show_timestamps = true,
  privacy_mode = "full",    -- "full" | "media_type"
  activity_mode = "auto",   -- "auto" | "watching" | "listening"
  client_id = "",
}

local state = {
  active = false,
  run_id = 0,
  nonce_seq = 0,
  conn = nil,
  socket_path = nil,
  conn_status = "disconnected", -- "unsupported" | "needs_client_id" | "disabled" | "disconnected" | "connecting" | "waiting" | "connected"
  username = nil,
  last_error = nil,
  backoff_index = 1,
  next_retry_at = nil,
  reconnect_scheduled = false,
  heartbeat_scheduled = false,
  last_sent_key = nil,
  last_sent_start = nil,
  last_sent_end = nil,
  last_sent_at = 0,
  last_has_activity = false,
  manually_cleared = false,
  last_media_uri = nil,
  last_preview = nil,
  form_error = nil,
  page = nil,
  view = nil,
}

local function log_info(msg)
  if vlc and vlc.msg and vlc.msg.info then
    vlc.msg.info("[discord-rpc] " .. tostring(msg))
  end
end

local function log_warn(msg)
  if vlc and vlc.msg and vlc.msg.warn then
    vlc.msg.warn("[discord-rpc] " .. tostring(msg))
  end
end

local function log_dbg(msg)
  if vlc and vlc.msg and vlc.msg.dbg then
    vlc.msg.dbg("[discord-rpc] " .. tostring(msg))
  end
end

local function has_ipc_api()
  return revlc
    and type(revlc.ipc_connect) == "function"
    and type(revlc.json_encode) == "function"
    and type(revlc.json_decode) == "function"
end

local function get_client_id()
  if is_non_empty(settings.client_id) then
    return trim(settings.client_id)
  end
  return trim(DEFAULT_CLIENT_ID)
end

local function validate_client_id(id)
  local cleaned = trim(id)
  if cleaned == "" then
    return nil, "Enter a Discord Application ID."
  end
  if not string.match(cleaned, "^%d+$") then
    return nil, "Application ID must contain digits only."
  end
  if #cleaned < 15 or #cleaned > 25 then
    return nil, "Application ID should be 15 to 25 digits long."
  end
  return cleaned, nil
end

local function get_pid()
  if revlc and type(revlc.pid) == "function" then
    local ok, pid = pcall(revlc.pid)
    if ok and type(pid) == "number" and pid > 0 then
      return math.floor(pid)
    end
  end
  return 1
end

local function next_nonce()
  state.nonce_seq = state.nonce_seq + 1
  return "revlc-" .. tostring(os.time()) .. "-" .. tostring(state.nonce_seq)
end

-- Says in the list of add-ons that the Application ID is still missing.
local function update_setup()
  if revlc and revlc.setup then
    local missing = settings.enabled and has_ipc_api() and get_client_id() == ""
    revlc.setup(missing and "add a Discord Application ID to show your status" or nil)
  end
end

local function load_settings()
  if not revlc or type(revlc.load) ~= "function" then
    return
  end
  local ok, saved = pcall(revlc.load)
  if not ok or type(saved) ~= "table" then
    return
  end
  if type(saved.enabled) == "boolean" then
    settings.enabled = saved.enabled
  end
  if type(saved.show_when_paused) == "boolean" then
    settings.show_when_paused = saved.show_when_paused
  end
  if type(saved.show_timestamps) == "boolean" then
    settings.show_timestamps = saved.show_timestamps
  end
  if saved.privacy_mode == "full" or saved.privacy_mode == "media_type" then
    settings.privacy_mode = saved.privacy_mode
  end
  if saved.activity_mode == "auto" or saved.activity_mode == "watching" or saved.activity_mode == "listening" then
    settings.activity_mode = saved.activity_mode
  end
  if type(saved.client_id) == "string" then
    settings.client_id = trim(saved.client_id)
  end
end

local function save_settings()
  update_setup()
  if not revlc or type(revlc.save) ~= "function" then
    return
  end
  local ok, res, err = pcall(revlc.save, {
    enabled = settings.enabled,
    show_when_paused = settings.show_when_paused,
    show_timestamps = settings.show_timestamps,
    privacy_mode = settings.privacy_mode,
    activity_mode = settings.activity_mode,
    client_id = settings.client_id,
  })
  if not ok then
    log_warn("Failed to save settings: " .. tostring(res))
  elseif res == nil and err then
    log_warn("Failed to save settings: " .. tostring(err))
  end
end

-- ============================================================================
-- Cross-platform Discord IPC socket discovery
-- ============================================================================

local function strip_trailing_slash(dir)
  if dir == "/" then
    return "/"
  end
  return string.gsub(dir, "/+$", "")
end

local function get_ipc_paths()
  local paths = {}
  local platform = revlc and revlc.platform or ""

  if platform == "windows" then
    for i = 0, 9 do
      paths[#paths + 1] = "\\\\.\\pipe\\discord-ipc-" .. tostring(i)
    end
    return paths
  end

  local dirs = {}
  local seen = {}
  local function add_dir(d)
    if type(d) ~= "string" or d == "" then
      return
    end
    local clean = strip_trailing_slash(d)
    if clean ~= "" and not seen[clean] then
      seen[clean] = true
      dirs[#dirs + 1] = clean
    end
  end

  local xdg = os.getenv("XDG_RUNTIME_DIR")
  add_dir(xdg)
  add_dir(os.getenv("TMPDIR"))
  add_dir(os.getenv("TMP"))
  add_dir(os.getenv("TEMP"))
  add_dir("/tmp")

  if type(xdg) == "string" and xdg ~= "" then
    local clean_xdg = strip_trailing_slash(xdg)
    -- Linux Flatpak and Snap sandboxed Discord socket directories
    add_dir(clean_xdg .. "/app/com.discordapp.Discord")
    add_dir(clean_xdg .. "/snap.discord")
  end

  -- Try index 0 across all candidate directories first before trying 1..9
  for i = 0, 9 do
    for j = 1, #dirs do
      paths[#paths + 1] = dirs[j] .. "/discord-ipc-" .. tostring(i)
    end
  end

  return paths
end

-- ============================================================================
-- Discord IPC wire transport
-- ============================================================================

local function ipc_send_raw(conn, opcode, payload)
  local frame = encode_frame(opcode, payload)
  local ok, err = conn:write(frame)
  if not ok then
    return nil, err or "write failed"
  end
  return true, nil
end

local function ipc_send_json(conn, opcode, data)
  local encoded, enc_err = revlc.json_encode(data)
  if not encoded then
    return nil, enc_err or "json encode failed"
  end
  return ipc_send_raw(conn, opcode, encoded)
end

local function ipc_read_frame(conn, timeout_ms)
  local header, err = conn:read_exact(8, timeout_ms)
  if not header then
    return nil, nil, err or "read header failed"
  end
  local opcode = unpack_u32_le(header, 1)
  local length = unpack_u32_le(header, 5)
  if not opcode or not length then
    return nil, nil, "invalid IPC header"
  end
  if length > MAX_FRAME_LEN then
    return nil, nil, "IPC frame exceeds maximum size"
  end
  local payload = ""
  if length > 0 then
    local body, body_err = conn:read_exact(length, timeout_ms)
    if not body then
      return nil, nil, body_err or "read payload failed"
    end
    payload = body
  end
  return opcode, payload, nil
end

local function reset_sent_cache()
  state.last_sent_key = nil
  state.last_sent_start = nil
  state.last_sent_end = nil
  state.last_sent_at = 0
  state.last_has_activity = false
end

local function close_connection(send_clear)
  local conn = state.conn
  state.conn = nil
  state.socket_path = nil
  state.username = nil
  reset_sent_cache()

  if not conn then
    return
  end

  if send_clear then
    pcall(ipc_send_json, conn, OP_FRAME, {
      cmd = "SET_ACTIVITY",
      args = { pid = get_pid() },
      nonce = next_nonce(),
    })
  end
  pcall(ipc_send_raw, conn, OP_CLOSE, "{}")
  pcall(function() conn:close() end)
end

-- Forward declarations for UI and timers
local refresh_ui
local schedule_reconnect
local schedule_heartbeat
local sync_presence

local function drain_response(conn, timeout_ms)
  -- Drain up to 3 frames (e.g. handle an interleaved PING before our command reply).
  for _ = 1, 3 do
    local op, payload, err = ipc_read_frame(conn, timeout_ms)
    if not op then
      if err == "timeout" then
        return true, nil
      end
      return false, err
    end

    if op == OP_PING then
      local ok, werr = ipc_send_raw(conn, OP_PONG, payload or "")
      if not ok then
        return false, werr
      end
    elseif op == OP_PONG then
      return true, nil
    elseif op == OP_CLOSE then
      local msg = revlc.json_decode(payload or "")
      local reason = type(msg) == "table" and msg.message or "Discord closed the connection"
      return false, reason
    elseif op == OP_FRAME then
      local msg = revlc.json_decode(payload or "")
      if type(msg) == "table" and msg.evt == "ERROR" then
        local err_msg = type(msg.data) == "table" and msg.data.message or "Discord rejected activity update"
        state.last_error = "Discord didn't accept the status. Choose Reconnect to try again."
        log_warn("Discord IPC error: " .. tostring(err_msg))
      else
        state.last_error = nil
      end
      return true, nil
    end
  end
  return true, nil
end

local function send_activity_frame(activity)
  if not state.conn then
    return false
  end

  local args = { pid = get_pid() }
  if activity ~= nil then
    args.activity = activity
  end

  local ok, werr = ipc_send_json(state.conn, OP_FRAME, {
    cmd = "SET_ACTIVITY",
    args = args,
    nonce = next_nonce(),
  })
  if not ok then
    log_dbg("Discord IPC write failed: " .. tostring(werr))
    close_connection(false)
    state.conn_status = "waiting"
    state.last_error = nil
    schedule_reconnect(false)
    return false
  end

  local alive, rerr = drain_response(state.conn, RESPONSE_TIMEOUT_MS)
  if not alive then
    log_dbg("Discord IPC disconnected: " .. tostring(rerr))
    close_connection(false)
    state.conn_status = "waiting"
    state.last_error = nil
    schedule_reconnect(false)
    return false
  end

  return true
end

local function try_connect()
  if not state.active then
    return false
  end
  if not has_ipc_api() then
    state.conn_status = "unsupported"
    return false
  end
  if not settings.enabled then
    state.conn_status = "disabled"
    return false
  end

  local client_id = get_client_id()
  if client_id == "" then
    state.conn_status = "needs_client_id"
    state.last_error = nil
    return false
  end

  if state.conn then
    return true
  end

  state.conn_status = "connecting"
  local paths = get_ipc_paths()

  for i = 1, #paths do
    local path = paths[i]
    local conn = revlc.ipc_connect(path)
    if conn then
      local wok, werr = ipc_send_json(conn, OP_HANDSHAKE, {
        v = 1,
        client_id = client_id,
      })
      if wok then
        local op, payload, rerr = ipc_read_frame(conn, HANDSHAKE_TIMEOUT_MS)
        if op == OP_FRAME then
          local msg = revlc.json_decode(payload or "")
          if type(msg) == "table" and msg.cmd == "DISPATCH" and msg.evt == "READY" then
            local user = type(msg.data) == "table" and msg.data.user or nil
            local username = nil
            if type(user) == "table" then
              if is_non_empty(user.username) then
                username = user.username
              elseif is_non_empty(user.global_name) then
                username = user.global_name
              end
            end

            state.conn = conn
            state.socket_path = path
            state.username = username
            state.conn_status = "connected"
            state.last_error = nil
            state.backoff_index = 1
            state.next_retry_at = nil
            reset_sent_cache()
            log_info("Connected to Discord" .. (username and (" as " .. username) or "") .. " via " .. path)
            return true
          end
        elseif op == OP_CLOSE then
          local msg = revlc.json_decode(payload or "")
          local reason = type(msg) == "table" and msg.message or "Handshake rejected"
          local code = type(msg) == "table" and msg.code or nil
          pcall(function() conn:close() end)
          state.conn_status = "disconnected"
          state.last_error = "Discord doesn't know that Application ID. Copy it from the Developer Portal again."
          log_warn("Discord rejected the Application ID: " .. tostring(reason) .. (code and (" (code " .. tostring(code) .. ")") or ""))
          -- Do not probe remaining sockets or spam retries when Discord rejected the Client ID.
          return false
        else
          log_dbg("Discord handshake failed on " .. path .. ": " .. tostring(rerr))
        end
      else
        log_dbg("Discord handshake write failed on " .. path .. ": " .. tostring(werr))
      end
      pcall(function() conn:close() end)
    end
  end

  state.conn_status = "waiting"
  state.last_error = nil
  return false
end

-- ============================================================================
-- Playback inspection & Rich Presence activity builder
-- ============================================================================

local function safe_var_get(obj, name)
  if not obj or not vlc or not vlc.var or type(vlc.var.get) ~= "function" then
    return nil
  end
  local ok, val = pcall(vlc.var.get, obj, name)
  if ok then
    return val
  end
  return nil
end

local function inspect_playback()
  if not vlc or not vlc.playlist or not vlc.input then
    return nil
  end

  local ok_st, pl_status = pcall(vlc.playlist.status)
  if not ok_st or pl_status == "stopped" then
    return nil
  end

  local ok_playing, has_input = pcall(vlc.input.is_playing)
  if not ok_playing or not has_input then
    return nil
  end

  local ok_item, item = pcall(vlc.input.item)
  if not ok_item or not item then
    return nil
  end

  local uri = ""
  local name = ""
  local duration = -1
  local metas = {}

  local ok_u, u = pcall(function() return item:uri() end)
  if ok_u and type(u) == "string" then
    uri = u
  end

  local ok_n, n = pcall(function() return item:name() end)
  if ok_n and type(n) == "string" then
    name = n
  end

  local ok_d, d = pcall(function() return item:duration() end)
  if ok_d and type(d) == "number" then
    duration = d
  end

  local ok_m, m = pcall(function() return item:metas() end)
  if ok_m and type(m) == "table" then
    metas = m
  end

  local elapsed = nil
  local rate = 1.0
  local ok_obj, inp = pcall(function()
    return vlc.object and vlc.object.input and vlc.object.input() or nil
  end)
  if ok_obj and inp then
    local time_us = safe_var_get(inp, "time")
    if type(time_us) == "number" and time_us >= 0 then
      elapsed = time_us / 1000000
    end
    local length_us = safe_var_get(inp, "length")
    if type(length_us) == "number" and length_us > 0 then
      duration = length_us / 1000000
    end
    local r = safe_var_get(inp, "rate")
    if type(r) == "number" and r >= 0.1 and r <= 16.0 then
      rate = r
    end
  end

  local ext = extract_extension(uri)
  local stream = is_stream_uri(uri)
  local raw_source = name
  if not is_non_empty(raw_source) then
    raw_source = strip_media_extension(extract_basename(uri))
  else
    raw_source = strip_media_extension(raw_source)
  end
  local parsed = parse_filename(raw_source)

  -- Extract metadata fields cleanly
  local meta_title = is_non_empty(metas.title) and trim(metas.title) or nil
  local meta_artist = is_non_empty(metas.artist) and trim(metas.artist)
    or (is_non_empty(metas.album_artist) and trim(metas.album_artist) or nil)
  local meta_album = is_non_empty(metas.album) and trim(metas.album) or nil
  local meta_show = is_non_empty(metas.show_name) and trim(metas.show_name)
    or (is_non_empty(metas.showName) and trim(metas.showName) or nil)
  local meta_season = is_non_empty(metas.season) and trim(metas.season)
    or (is_non_empty(metas.seasonNumber) and trim(metas.seasonNumber) or nil)
  local meta_episode = is_non_empty(metas.episode) and trim(metas.episode)
    or (is_non_empty(metas.episodeNumber) and trim(metas.episodeNumber) or nil)
  local meta_now_playing = is_non_empty(metas.now_playing) and trim(metas.now_playing) or nil

  -- If meta_title itself looks like a raw filename with release tags, clean it too.
  if meta_title and (parsed.kind_hint == "tv" or parsed.kind_hint == "movie") then
    local meta_stem = strip_media_extension(meta_title)
    if string.lower(meta_stem) == string.lower(raw_source) then
      meta_title = nil
    end
  end

  -- Determine media kind ("audio" or "video")
  local media_kind = "video"
  if meta_show or meta_season or meta_episode or parsed.kind_hint == "tv" or parsed.kind_hint == "movie" then
    media_kind = "video"
  elseif AUDIO_EXTS[ext] then
    media_kind = "audio"
  elseif VIDEO_EXTS[ext] then
    media_kind = "video"
  elseif meta_artist or meta_album or is_non_empty(metas.track_number) or meta_now_playing then
    media_kind = "audio"
  end

  return {
    status = pl_status, -- "playing" or "paused"
    uri = uri,
    ext = ext,
    is_stream = stream,
    host = nil, -- never leak loopback or private stream server hostnames to Discord
    media_kind = media_kind,
    elapsed = elapsed,
    duration = duration,
    rate = rate,
    parsed = parsed,
    meta_title = meta_title,
    meta_artist = meta_artist,
    meta_album = meta_album,
    meta_show = meta_show,
    meta_season = meta_season,
    meta_episode = meta_episode,
    meta_now_playing = meta_now_playing,
  }
end

local function resolve_activity_type(media_kind)
  if settings.activity_mode == "watching" then
    return ACTIVITY_WATCHING
  elseif settings.activity_mode == "listening" then
    return ACTIVITY_LISTENING
  end
  if media_kind == "audio" then
    return ACTIVITY_LISTENING
  end
  return ACTIVITY_WATCHING
end

local function build_activity(media)
  if not media then
    return nil, nil, "none"
  end

  local is_paused = media.status == "paused"
  if is_paused and not settings.show_when_paused then
    return nil, {
      suppressed_reason = "Playback is paused and 'Show when paused' is turned off.",
    }, "paused-hidden"
  end

  local act_type = resolve_activity_type(media.media_kind)
  local type_label = (act_type == ACTIVITY_LISTENING) and "Listening" or "Watching"

  local details = nil
  local state_line = nil

  if settings.privacy_mode == "media_type" then
    if act_type == ACTIVITY_LISTENING then
      details = "Listening to music"
    else
      details = "Watching a video"
    end
    state_line = is_paused and "Paused" or "Playing in ReVLC"
  else
    -- Full title & details mode
    local parsed = media.parsed
    if media.media_kind == "audio" then
      if media.meta_now_playing then
        local np_artist, np_title = string.match(media.meta_now_playing, "^(.-)%s+%-%s+(.+)$")
        if is_non_empty(np_artist) and is_non_empty(np_title) then
          details = trim(np_title)
          state_line = trim(np_artist)
        else
          details = media.meta_now_playing
          state_line = media.meta_title or media.host or "Listening in ReVLC"
        end
      else
        local track_title = media.meta_title or parsed.title
        local artist = media.meta_artist or parsed.artist
        local album = media.meta_album

        details = is_non_empty(track_title) and track_title or "Audio Track"
        if artist and album and string.lower(album) ~= string.lower(details) then
          state_line = artist .. " - " .. album
        elseif artist then
          state_line = artist
        elseif album then
          state_line = album
        elseif media.host then
          state_line = media.host
        else
          state_line = "Listening in ReVLC"
        end
      end
    else
      -- Video: TV show, movie, or stream
      local show_name = media.meta_show or (parsed.kind_hint == "tv" and parsed.show or nil)
      local season_num = media.meta_season or (parsed.kind_hint == "tv" and parsed.season or nil)
      local ep_num = media.meta_episode or (parsed.kind_hint == "tv" and parsed.episode or nil)

      if show_name and (season_num or ep_num) then
        details = show_name
        local code = ""
        if season_num and ep_num then
          code = "S" .. pad2(season_num) .. "E" .. pad2(ep_num)
          if parsed.episode_end then
            code = code .. "-E" .. parsed.episode_end
          end
        elseif ep_num then
          code = "Episode " .. tostring(tonumber(ep_num) or ep_num)
        elseif season_num then
          code = "Season " .. tostring(tonumber(season_num) or season_num)
        end

        local ep_title = nil
        if media.meta_title and string.lower(media.meta_title) ~= string.lower(show_name) then
          ep_title = media.meta_title
        elseif parsed.episode_title then
          ep_title = parsed.episode_title
        end

        if is_non_empty(ep_title) then
          state_line = code .. " · " .. ep_title
        else
          state_line = code
        end
      elseif parsed.kind_hint == "movie" then
        details = parsed.year and (parsed.title .. " (" .. parsed.year .. ")") or parsed.title
        state_line = media.host or "Playing in ReVLC"
      else
        details = media.meta_title or parsed.raw_title or parsed.title
        if not is_non_empty(details) then
          details = media.is_stream and "Live Stream" or "Video"
        end
        if media.meta_artist then
          state_line = media.meta_artist
        elseif media.host then
          state_line = media.host
        else
          state_line = "Playing in ReVLC"
        end
      end
    end

    if is_paused then
      if state_line == "Playing in ReVLC" or state_line == "Listening in ReVLC" then
        state_line = "Paused"
      elseif is_non_empty(state_line) then
        state_line = "Paused · " .. state_line
      else
        state_line = "Paused"
      end
    end
  end

  details = clamp_discord_text(details) or "ReVLC"
  state_line = clamp_discord_text(state_line)

  local activity = {
    type = act_type,
    details = details,
  }
  if state_line then
    activity.state = state_line
  end

  -- Timestamps: only sent while playing when enabled; cleared when paused.
  local start_ts = nil
  local end_ts = nil
  local time_preview = nil

  if is_paused then
    time_preview = "Paused"
  elseif settings.show_timestamps then
    local now = os.time()
    local elapsed = media.elapsed or 0
    if elapsed < 0 then
      elapsed = 0
    end
    local duration = media.duration or -1
    local rate = media.rate or 1.0

    if duration > 0 then
      if elapsed > duration then
        elapsed = duration
      end
      start_ts = math.floor(now - (elapsed / rate))
      end_ts = math.floor(now + ((duration - elapsed) / rate))
      if start_ts > 0 and end_ts > start_ts then
        activity.timestamps = {
          start = start_ts,
          ["end"] = end_ts,
        }
      elseif start_ts > 0 then
        activity.timestamps = {
          start = start_ts,
        }
        end_ts = nil
      end
      time_preview = format_duration(elapsed) .. " / " .. format_duration(duration)
    else
      start_ts = math.floor(now - (elapsed / rate))
      if start_ts > 0 then
        activity.timestamps = {
          start = start_ts,
        }
      else
        start_ts = nil
      end
      time_preview = "Elapsed " .. format_duration(elapsed)
    end
  else
    time_preview = "Time not shown"
  end

  local fingerprint = table.concat({
    tostring(act_type),
    details or "",
    state_line or "",
    start_ts and "S" or "-",
    end_ts and "E" or "-",
  }, "|")

  local preview = {
    type = act_type,
    type_label = type_label,
    details = details,
    state = state_line,
    time_preview = time_preview,
    is_paused = is_paused,
    start_ts = start_ts,
    end_ts = end_ts,
  }

  return activity, preview, fingerprint
end

-- ============================================================================
-- Timers & synchronization
-- ============================================================================

schedule_reconnect = function(immediate)
  if not state.active or not settings.enabled or not has_ipc_api() then
    return
  end
  if get_client_id() == "" then
    state.conn_status = "needs_client_id"
    return
  end
  if state.conn or state.reconnect_scheduled then
    return
  end

  local delay = 0
  if not immediate then
    delay = BACKOFF_STEPS[state.backoff_index] or BACKOFF_STEPS[#BACKOFF_STEPS]
    if state.backoff_index < #BACKOFF_STEPS then
      state.backoff_index = state.backoff_index + 1
    end
    state.next_retry_at = os.time() + delay
  else
    state.backoff_index = 1
    state.next_retry_at = nil
  end

  state.reconnect_scheduled = true
  local my_run = state.run_id
  revlc.later(delay, function()
    state.reconnect_scheduled = false
    if not state.active or my_run ~= state.run_id then
      return
    end
    if not settings.enabled or state.conn then
      return
    end
    local connected = try_connect()
    if connected then
      sync_presence(true)
      refresh_ui(true)
    else
      if state.conn_status == "waiting" then
        schedule_reconnect(false)
      end
      refresh_ui(true)
    end
  end)
end

schedule_heartbeat = function()
  if not state.active or state.heartbeat_scheduled then
    return
  end
  if not revlc or type(revlc.later) ~= "function" then
    return
  end
  state.heartbeat_scheduled = true
  local my_run = state.run_id
  revlc.later(HEARTBEAT_SECONDS, function()
    state.heartbeat_scheduled = false
    if not state.active or my_run ~= state.run_id then
      return
    end
    sync_presence(false)
    -- Only update live status/preview blocks on heartbeat so any typed form text is untouched.
    refresh_ui(false)
    schedule_heartbeat()
  end)
end

sync_presence = function(force)
  if not state.active then
    return
  end

  local media = inspect_playback()
  local current_uri = media and media.uri or nil
  if current_uri ~= state.last_media_uri then
    state.last_media_uri = current_uri
    state.manually_cleared = false
  end

  if not settings.enabled then
    state.last_preview = { suppressed_reason = "Rich Presence is turned off." }
    if state.conn then
      close_connection(true)
    end
    state.conn_status = "disabled"
    return
  end

  if not has_ipc_api() then
    state.conn_status = "unsupported"
    return
  end

  if get_client_id() == "" then
    local _, preview = build_activity(media)
    state.last_preview = preview
    if state.conn then
      close_connection(true)
    end
    state.conn_status = "needs_client_id"
    return
  end

  if state.manually_cleared then
    state.last_preview = {
      suppressed_reason = "You cleared your status. Play something else or choose Reconnect to show it again.",
    }
    if state.conn and state.last_has_activity then
      if send_activity_frame(nil) then
        reset_sent_cache()
      end
    end
    return
  end

  local activity, preview, fingerprint = build_activity(media)
  state.last_preview = preview

  -- Connect lazily or reconnect if needed
  if not state.conn then
    if state.conn_status ~= "disconnected" and not state.reconnect_scheduled then
      if not try_connect() and state.conn_status == "waiting" then
        schedule_reconnect(false)
      end
    end
    if not state.conn then
      return
    end
  end

  if not activity then
    if force or state.last_has_activity then
      if send_activity_frame(nil) then
        reset_sent_cache()
      end
    end
    return
  end

  local start_ts = preview and preview.start_ts or nil
  local end_ts = preview and preview.end_ts or nil

  local needs_send = force or (not state.last_has_activity) or (state.last_sent_key ~= fingerprint)
  if (not needs_send) and start_ts and state.last_sent_start then
    if math.abs(start_ts - state.last_sent_start) >= 3 then
      needs_send = true
    end
  end
  if (not needs_send) and end_ts and state.last_sent_end then
    if math.abs(end_ts - state.last_sent_end) >= 3 then
      needs_send = true
    end
  end

  if (not needs_send) and (os.time() - (state.last_sent_at or 0)) >= KEEPALIVE_SECONDS then
    needs_send = true
  end

  if needs_send then
    if send_activity_frame(activity) then
      state.last_sent_key = fingerprint
      state.last_sent_start = start_ts
      state.last_sent_end = end_ts
      state.last_sent_at = os.time()
      state.last_has_activity = true
    end
  end
end

-- ============================================================================
-- Sidebar page UI
-- ============================================================================

local function build_status_block()
  local icon = "activity"
  local title = "Disconnected"
  local sub = "Not connected to Discord."
  local badge = "Offline"
  local status_err = state.last_error
  local bad = is_non_empty(status_err)

  if state.conn_status == "unsupported" then
    icon = "warning"
    title = "Needs a newer version of ReVLC"
    sub = "Update ReVLC to connect to the Discord app on this computer."
    badge = "Unsupported"
    bad = true
  elseif state.conn_status == "disabled" then
    icon = "info"
    title = "Rich Presence is off"
    sub = "Turn on Enable Rich Presence below to share your playback."
    badge = "Off"
    status_err = nil
    bad = false
  elseif state.conn_status == "needs_client_id" then
    icon = "warning"
    title = "Needs Application ID"
    sub = "Paste a Discord Application ID below to connect to Discord."
    badge = "Setup"
  elseif state.conn_status == "connected" then
    icon = "check"
    if is_non_empty(state.username) then
      title = "Connected to Discord as " .. state.username
    else
      title = "Connected to Discord"
    end
    sub = "Sharing your status with the Discord app."
    badge = "Connected"
  elseif state.conn_status == "connecting" then
    icon = "activity"
    title = "Connecting to Discord…"
    sub = "Looking for the Discord app on this computer."
    badge = "Connecting"
  elseif state.conn_status == "waiting" then
    icon = "radio"
    title = "Waiting for Discord"
    if state.next_retry_at then
      local left = state.next_retry_at - os.time()
      if left > 0 then
        sub = "The Discord app isn't open. ReVLC looks again in " .. tostring(left) .. (left == 1 and " second." or " seconds.")
      else
        sub = "The Discord app isn't open. ReVLC looks again in a moment."
      end
    else
      sub = "Open the Discord app and ReVLC connects by itself."
    end
    badge = "Waiting"
  else
    icon = "warning"
    title = "Disconnected"
    sub = "Choose Reconnect to try again."
    badge = "Disconnected"
  end

  return {
    id = "status",
    kind = "list",
    look = "rows",
    label = "Connection status",
    items = {
      {
        icon = icon,
        title = title,
        sub = sub,
        status = status_err or "",
        bad = bad,
        ["end"] = badge,
      },
    },
  }
end

local function build_preview_block()
  local preview = state.last_preview
  if preview and preview.details then
    local icon = "play"
    if preview.is_paused then
      icon = "pause"
    elseif preview.type == ACTIVITY_LISTENING then
      icon = "music"
    end

    local badge = preview.type_label
    if state.conn_status ~= "connected" then
      badge = badge .. " (Preview)"
    end

    return {
      id = "preview",
      kind = "list",
      look = "rows",
      label = "Presence preview",
      items = {
        {
          icon = icon,
          title = preview.details,
          sub = preview.state or "",
          status = preview.time_preview or "",
          ["end"] = badge,
        },
      },
    }
  end

  local reason = (preview and preview.suppressed_reason)
    or "Play something in ReVLC to show it as your Discord status."

  return {
    id = "preview",
    kind = "list",
    look = "rows",
    label = "Presence preview",
    items = {
      {
        icon = "info",
        title = "No active presence",
        sub = reason,
        dim = true,
      },
    },
  }
end

local function on_reconnect()
  state.manually_cleared = false
  state.last_error = nil
  state.backoff_index = 1
  state.next_retry_at = nil

  if not settings.enabled then
    settings.enabled = true
    save_settings()
  end

  if get_client_id() == "" then
    state.conn_status = "needs_client_id"
    refresh_ui(true)
    revlc.notify("Add a Discord Application ID first.", "error")
    return
  end

  close_connection(false)
  local ok = try_connect()
  if ok then
    sync_presence(true)
    revlc.notify("Connected to Discord" .. (state.username and (" as " .. state.username) or ""))
  elseif state.conn_status == "waiting" then
    schedule_reconnect(false)
    revlc.notify("The Discord app isn't open yet. ReVLC keeps looking for it.")
  elseif state.last_error then
    revlc.notify(state.last_error, "error")
  end
  refresh_ui(true)
end

local function on_clear_presence()
  state.manually_cleared = true
  if state.conn then
    if send_activity_frame(nil) then
      reset_sent_cache()
      revlc.notify("Discord presence cleared")
    end
  end
  state.last_preview = {
    suppressed_reason = "You cleared your status. Play something else or choose Reconnect to show it again.",
  }
  refresh_ui(true)
end

local function build_view()
  local effective_id = get_client_id()
  local has_custom_id = is_non_empty(settings.client_id)

  local privacy_picked = (settings.privacy_mode == "media_type") and 2 or 1
  local type_picked = 1
  if settings.activity_mode == "watching" then
    type_picked = 2
  elseif settings.activity_mode == "listening" then
    type_picked = 3
  end

  local app_items = {}
  if effective_id ~= "" then
    local app_buttons = {}
    if has_custom_id then
      app_buttons[1] = {
        title = "Remove",
        tip = "Clear saved Application ID",
        pressed = function()
          settings.client_id = ""
          state.form_error = nil
          state.last_error = nil
          save_settings()
          close_connection(true)
          sync_presence(true)
          if state.page then
            state.view = state.page:reset(build_view())
          end
          revlc.notify("Discord Application ID removed")
        end,
      }
    end
    app_items[1] = {
      icon = "settings",
      title = effective_id,
      sub = has_custom_id and "Custom Discord Application ID" or "Default ReVLC Application ID",
      buttons = app_buttons,
    }
  else
    app_items[1] = {
      icon = "warning",
      title = "No Application ID saved",
      sub = "Create a free app in the Discord Developer Portal and paste its Application ID below.",
      dim = true,
    }
  end

  local placeholder = effective_id ~= ""
    and ("Current: " .. effective_id .. " (paste new ID to replace)")
    or "Paste your Discord Application ID (e.g. 123456789012345678)"

  return {
    buttons = {
      {
        title = "Reconnect",
        icon = "refresh",
        tip = "Reconnect to Discord",
        disabled = (effective_id == "") or (not has_ipc_api()),
        pressed = on_reconnect,
      },
      {
        title = "Clear presence",
        icon = "trash",
        tip = "Clear your current Discord Rich Presence",
        disabled = (state.conn == nil),
        pressed = on_clear_presence,
      },
    },
    blocks = {
      { id = "status_heading", kind = "heading", text = "Connection", small = true },
      build_status_block(),
      { id = "preview_heading", kind = "heading", text = "Status preview", small = true },
      build_preview_block(),
      { id = "settings_heading", kind = "heading", text = "Display and behaviour", small = true },
      {
        id = "settings",
        kind = "list",
        look = "rows",
        label = "Rich Presence settings",
        items = {
          {
            icon = "activity",
            title = "Enable Rich Presence",
            sub = "Share your current ReVLC playback status on Discord",
            switch = {
              on = settings.enabled,
              tip = "Toggle Discord Rich Presence",
              changed = function(on)
                settings.enabled = on and true or false
                state.manually_cleared = false
                save_settings()
                if settings.enabled then
                  state.backoff_index = 1
                  state.last_error = nil
                  sync_presence(true)
                else
                  close_connection(true)
                  state.conn_status = "disabled"
                  state.last_preview = { suppressed_reason = "Rich Presence is turned off." }
                end
                refresh_ui(true)
              end,
            },
          },
          {
            icon = "pause",
            title = "Show when paused",
            sub = "Show your status as Paused instead of clearing it",
            switch = {
              on = settings.show_when_paused,
              tip = "Toggle presence while paused",
              changed = function(on)
                settings.show_when_paused = on and true or false
                save_settings()
                sync_presence(true)
                refresh_ui(true)
              end,
            },
          },
          {
            icon = "play",
            title = "Show elapsed and remaining time",
            sub = "Discord then shows how far you are",
            switch = {
              on = settings.show_timestamps,
              tip = "Show elapsed and remaining time",
              changed = function(on)
                settings.show_timestamps = on and true or false
                save_settings()
                sync_presence(true)
                refresh_ui(true)
              end,
            },
          },
        },
      },
      { id = "privacy_heading", kind = "heading", text = "Privacy mode", small = true },
      {
        id = "privacy_choice",
        kind = "choice",
        label = "Privacy mode",
        options = {
          "Show title and details",
          "Show media type only",
        },
        picked = privacy_picked,
        pick = function(i)
          settings.privacy_mode = (i == 2) and "media_type" or "full"
          save_settings()
          sync_presence(true)
          refresh_ui(true)
        end,
      },
      { id = "type_heading", kind = "heading", text = "Activity type", small = true },
      {
        id = "type_choice",
        kind = "choice",
        label = "Activity type",
        options = {
          "Auto-detect",
          "Watching",
          "Listening",
        },
        picked = type_picked,
        pick = function(i)
          if i == 2 then
            settings.activity_mode = "watching"
          elseif i == 3 then
            settings.activity_mode = "listening"
          else
            settings.activity_mode = "auto"
          end
          save_settings()
          sync_presence(true)
          refresh_ui(true)
        end,
      },
      {
        id = "app_heading",
        kind = "heading",
        text = "Discord Application ID",
        small = false,
        button = {
          title = "Developer Portal",
          icon = "external",
          tip = "Open Discord Developer Portal in your browser",
          pressed = function()
            revlc.browse(DISCORD_DEV_URL)
          end,
        },
      },
      {
        id = "app_status",
        kind = "list",
        look = "rows",
        label = "Application ID status",
        items = app_items,
      },
      {
        id = "app_form",
        kind = "form",
        label = "Discord Application ID",
        placeholder = placeholder,
        button = "Save ID",
        error = state.form_error or "",
        submit = function(text)
          local valid, verr = validate_client_id(text)
          if not valid then
            state.form_error = verr
            refresh_ui(true)
            return
          end
          settings.client_id = valid
          state.form_error = nil
          state.last_error = nil
          state.manually_cleared = false
          state.backoff_index = 1
          save_settings()

          close_connection(false)
          if settings.enabled then
            local ok = try_connect()
            if ok then
              sync_presence(true)
              revlc.notify("Saved Application ID and connected to Discord")
            elseif state.conn_status == "waiting" then
              schedule_reconnect(false)
              revlc.notify("Application ID saved. ReVLC connects once the Discord app is open.")
            else
              revlc.notify(state.last_error or "Application ID saved, but Discord rejected it.", "error")
            end
          else
            revlc.notify("Discord Application ID saved")
          end

          if state.page then
            state.view = state.page:reset(build_view())
          end
        end,
      },
      {
        id = "app_help",
        kind = "note",
        text = "How to set up a Discord Application ID:\n1. Choose Developer Portal above and click New Application (name it ReVLC).\n2. Open General Information and copy the Application ID.\n3. Paste the ID above and choose Save ID.",
      },
    },
  }
end

refresh_ui = function(full)
  if not state.view then
    return
  end
  local ok_open, is_open = pcall(function() return state.view:is_open() end)
  if not ok_open or not is_open then
    return
  end
  if full then
    pcall(function() state.view:show(build_view()) end)
  else
    pcall(function() state.view:set("status", build_status_block()) end)
    pcall(function() state.view:set("preview", build_preview_block()) end)
  end
end

-- ============================================================================
-- VLC extension lifecycle & playback hooks
-- ============================================================================

function activate()
  if not revlc then
    log_warn("Discord Rich Presence requires ReVLC.")
    return
  end

  state.active = true
  state.run_id = state.run_id + 1
  state.reconnect_scheduled = false
  state.heartbeat_scheduled = false
  state.manually_cleared = false
  state.backoff_index = 1
  state.last_error = nil
  state.form_error = nil

  load_settings()
  update_setup()

  state.page = revlc.page{
    title = "Discord",
    icon = "activity",
    opened = function()
      sync_presence(false)
      state.view = state.page:reset(build_view())
    end,
  }

  if not has_ipc_api() then
    state.conn_status = "unsupported"
    log_warn("Discord Rich Presence requires ReVLC v2 API (revlc.ipc_connect).")
    return
  end

  if not settings.enabled then
    state.conn_status = "disabled"
  elseif get_client_id() == "" then
    state.conn_status = "needs_client_id"
  else
    local connected = try_connect()
    if connected then
      sync_presence(true)
    elseif state.conn_status == "waiting" then
      schedule_reconnect(false)
    end
  end

  schedule_heartbeat()
end

function deactivate()
  state.active = false
  state.run_id = state.run_id + 1
  state.reconnect_scheduled = false
  state.heartbeat_scheduled = false

  close_connection(true)

  if state.page then
    pcall(function() state.page:remove() end)
    state.page = nil
  end
  state.view = nil
end

function input_changed()
  if not state.active then
    return
  end
  sync_presence(true)
  refresh_ui(false)
end

function playing_changed()
  if not state.active then
    return
  end
  sync_presence(false)
  refresh_ui(false)
end

function meta_changed()
  if not state.active then
    return
  end
  sync_presence(false)
  refresh_ui(false)
end
