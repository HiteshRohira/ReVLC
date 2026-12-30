-- Torrent Downloader add-on for ReVLC.
-- Point a folder and download torrent files (magnet links, .torrent URLs,
-- or local .torrent files) directly into ReVLC with live progress and playback.

function descriptor()
  return {
    title = "Torrent Downloader",
    version = "1.1.0",
    author = "ReVLC",
    shortdesc = "Watch a .torrent folder and auto-download files into your destination folder.",
    description = "Point one folder for incoming .torrent files and a destination folder for downloads. New .torrent files dropped into the watch folder download sequentially into your destination folder so you can stream videos while they download.",
    capabilities = {},
  }
end

-- Constants -------------------------------------------------------------------

local POLL_INTERVAL = 1.5
local WATCH_INTERVAL = 3.0

local FILTER_ALL = 1
local FILTER_ACTIVE = 2
local FILTER_COMPLETED = 3
local FILTER_PAUSED = 4

local VIDEO_EXTS = {
  mp4 = true,
  mkv = true,
  avi = true,
  mov = true,
  webm = true,
  m4v = true,
  ts = true,
}

local AUDIO_EXTS = {
  mp3 = true,
  flac = true,
  m4a = true,
  ogg = true,
  wav = true,
  opus = true,
}

-- Runtime state ---------------------------------------------------------------

local rt = {
  active = false,
  page = nil,
  main_view = nil,
  main_mode = nil, -- "unavailable" | "setup" | "main"
  detail_view = nil,
  detail_torrent_id = nil,
  detail_play_warn = nil, -- { path, name, pct }
  detail_controls_key = nil,
  detail_fingerprint = nil,
  main_fingerprint = nil,

  filter = FILTER_ALL,
  add_busy = false,
  add_error = nil,

  poll_token = 0,
  poll_scheduled = false,
  watch_token = 0,
  watch_scheduled = false,
  watch_pending = {},
  watch_in_flight = {},
  watch_error = nil,
  watch_last_count = 0,

  -- Maps live torrent id -> original source string
  id_to_source = {},
  -- Persisted settings and saved torrent sources
  prefs = {
    watch_folder = nil,
    download_folder = nil,
    auto_watch = true,
    auto_add_library = false,
    auto_resume = true,
    sequential = true,
    library_folders = {},
    saved_torrents = {},
    watched_seen = {},
  },
}

-- Logging & host helpers ------------------------------------------------------

local function log_info(msg)
  if vlc and vlc.msg and vlc.msg.info then
    vlc.msg.info("[Torrent Downloader] " .. tostring(msg))
  end
end

local function log_warn(msg)
  if vlc and vlc.msg and vlc.msg.warn then
    vlc.msg.warn("[Torrent Downloader] " .. tostring(msg))
  end
end

local function notify(text, is_error)
  if revlc and revlc.notify then
    if is_error then
      revlc.notify(tostring(text), "error")
    else
      revlc.notify(tostring(text))
    end
  end
end

local function has_torrent_api()
  return revlc ~= nil
    and type(revlc.torrent) == "table"
    and type(revlc.torrent.list) == "function"
    and type(revlc.torrent.add) == "function"
end

-- Formatting & validation helpers ---------------------------------------------

local function trim(s)
  if type(s) ~= "string" then
    return ""
  end
  local out = string.gsub(s, "^%s*(.-)%s*$", "%1")
  return out
end

local function basename(path)
  if type(path) ~= "string" or path == "" then
    return ""
  end
  local cleaned = string.gsub(path, "[/\\]+$", "")
  if cleaned == "" then
    return path
  end
  local name = string.match(cleaned, "([^/\\]+)$")
  return name or cleaned
end

local function file_extension(name_or_path)
  if type(name_or_path) ~= "string" or name_or_path == "" then
    return nil
  end
  local ext = string.match(name_or_path, "%.([^%.\\/]+)$")
  if not ext then
    return nil
  end
  return string.lower(ext)
end

local function media_kind(name_or_path)
  local ext = file_extension(name_or_path)
  if not ext then
    return nil
  end
  if VIDEO_EXTS[ext] then
    return "video"
  end
  if AUDIO_EXTS[ext] then
    return "audio"
  end
  return nil
end

local function safe_number(v)
  if type(v) ~= "number" or v ~= v then
    return 0
  end
  if v < 0 then
    return 0
  end
  return v
end

local function format_bytes(n)
  n = safe_number(n)
  if n < 1024 then
    return string.format("%d B", math.floor(n + 0.5))
  end
  local kb = n / 1024
  if kb < 1024 then
    if kb >= 100 then
      return string.format("%.0f KB", kb)
    end
    return string.format("%.1f KB", kb)
  end
  local mb = kb / 1024
  if mb < 1024 then
    if mb >= 100 then
      return string.format("%.0f MB", mb)
    end
    return string.format("%.1f MB", mb)
  end
  local gb = mb / 1024
  if gb < 1024 then
    if gb < 10 then
      return string.format("%.2f GB", gb)
    end
    return string.format("%.1f GB", gb)
  end
  local tb = gb / 1024
  return string.format("%.2f TB", tb)
end

local function format_speed(bps)
  return format_bytes(bps) .. "/s"
end

local function torrent_percent(info)
  if not info then
    return 0
  end
  if info.finished then
    return 100
  end
  local total = safe_number(info.total)
  local downloaded = safe_number(info.downloaded)
  local p = nil
  if type(info.progress) == "number" and info.progress == info.progress then
    p = info.progress
  elseif total > 0 then
    p = downloaded / total
  end
  if not p or p <= 0 then
    return 0
  end
  if p >= 1 then
    if total > 0 and downloaded >= total then
      return 100
    end
    return 99
  end
  local pct = math.floor(p * 100 + 0.5)
  if pct >= 100 and not info.finished then
    return 99
  end
  return pct
end

local function file_percent(file)
  if not file then
    return 0
  end
  if file.finished then
    return 100
  end
  local size = safe_number(file.size)
  local downloaded = safe_number(file.downloaded)
  if size <= 0 then
    return 0
  end
  local ratio = downloaded / size
  if ratio <= 0 then
    return 0
  end
  if ratio >= 1 then
    return 99
  end
  local pct = math.floor(ratio * 100 + 0.5)
  if pct >= 100 then
    return 99
  end
  return pct
end

local function short_hash(hash)
  if type(hash) ~= "string" or hash == "" then
    return ""
  end
  if string.len(hash) > 12 then
    return string.sub(hash, 1, 12) .. "…"
  end
  return hash
end

local function torrent_display_name(info)
  if type(info.name) == "string" and trim(info.name) ~= "" then
    return info.name
  end
  if type(info.info_hash) == "string" and info.info_hash ~= "" then
    return "Torrent " .. short_hash(info.info_hash)
  end
  if info.state == "initializing" then
    return "Fetching metadata…"
  end
  return "Unnamed torrent"
end

local function format_size_pair(downloaded, total, finished, initializing)
  downloaded = safe_number(downloaded)
  total = safe_number(total)
  if total > 0 then
    if finished then
      return format_bytes(total)
    end
    return format_bytes(downloaded) .. " / " .. format_bytes(total)
  end
  if downloaded > 0 then
    return format_bytes(downloaded)
  end
  if initializing then
    return "Pending size"
  end
  return "0 B"
end

local function format_peers(peers)
  local count = math.floor(safe_number(peers) + 0.5)
  if count == 1 then
    return "1 peer"
  end
  return tostring(count) .. " peers"
end

local function torrent_state_label(info)
  if info.state == "error" then
    return "Error"
  end
  if info.finished then
    return "Completed"
  end
  if info.state == "paused" then
    return "Paused"
  end
  if info.state == "initializing" then
    return "Initializing"
  end
  if info.state == "live" then
    return "Downloading"
  end
  return tostring(info.state or "Unknown")
end

local function is_torrent_active(info)
  if not info then
    return false
  end
  if info.state == "initializing" then
    return true
  end
  if info.state == "live" and not info.finished then
    return true
  end
  return false
end

local function validate_source(raw)
  local s = trim(raw)
  if s == "" then
    return nil, "Paste a magnet link or .torrent URL."
  end
  local lower = string.lower(s)

  -- Magnet URI validation
  if string.sub(lower, 1, 7) == "magnet:" then
    if string.sub(lower, 1, 8) ~= "magnet:?" then
      return nil, "Invalid magnet link. Expected magnet:?xt=urn:btih:…"
    end
    local btih = string.match(lower, "[%?&]xt=urn:btih:([%w]+)")
    local btmh = string.match(lower, "[%?&]xt=urn:btmh:([%w]+)")
    if btih then
      local len = string.len(btih)
      if len ~= 40 and len ~= 32 then
        return nil, "Invalid magnet link: info hash must be 40 hex or 32 base32 characters."
      end
      return s, nil
    end
    if btmh and string.len(btmh) >= 32 then
      return s, nil
    end
    return nil, "Invalid magnet link: missing a valid xt=urn:btih info hash."
  end

  -- HTTP(S) URL validation
  if string.sub(lower, 1, 7) == "http://" or string.sub(lower, 1, 8) == "https://" then
    if string.find(s, "%s") then
      return nil, "Invalid URL: address cannot contain spaces."
    end
    local host = string.match(s, "^https?://([^/%?#:]+)")
    if not host or host == "" then
      return nil, "Invalid URL: missing host name."
    end
    return s, nil
  end

  -- Local .torrent path validation
  if string.sub(lower, -8) == ".torrent" then
    local is_abs = (string.sub(s, 1, 1) == "/")
      or (string.match(s, "^%a:[/\\]") ~= nil)
      or (string.sub(s, 1, 2) == "\\\\")
    if is_abs then
      return s, nil
    end
    return nil, "Use an absolute .torrent file path or click Open .torrent file…"
  end

  return nil, "Unsupported link. Paste a magnet:? link, an http(s):// .torrent URL, or use Open .torrent file…"
end

-- Persistence -----------------------------------------------------------------

local function is_folder_in_library(folder)
  if type(folder) ~= "string" or folder == "" then
    return false
  end
  for i = 1, #rt.prefs.library_folders do
    if rt.prefs.library_folders[i] == folder then
      return true
    end
  end
  return false
end

local function mark_folder_in_library(folder)
  if type(folder) ~= "string" or folder == "" then
    return
  end
  if not is_folder_in_library(folder) then
    rt.prefs.library_folders[#rt.prefs.library_folders + 1] = folder
  end
end

local function persist_prefs()
  if not revlc or type(revlc.save) ~= "function" then
    return
  end
  local saved_list = {}
  for i = 1, #rt.prefs.saved_torrents do
    local entry = rt.prefs.saved_torrents[i]
    if type(entry) == "table" and type(entry.source) == "string" and entry.source ~= "" then
      saved_list[#saved_list + 1] = {
        source = entry.source,
        folder = type(entry.folder) == "string" and entry.folder or "",
        name = type(entry.name) == "string" and entry.name or "",
        info_hash = type(entry.info_hash) == "string" and entry.info_hash or "",
        paused = entry.paused == true,
        finished = entry.finished == true,
      }
    end
  end

  local lib_list = {}
  for i = 1, #rt.prefs.library_folders do
    if type(rt.prefs.library_folders[i]) == "string" and rt.prefs.library_folders[i] ~= "" then
      lib_list[#lib_list + 1] = rt.prefs.library_folders[i]
    end
  end

  local seen_map = {}
  for k, v in pairs(rt.prefs.watched_seen) do
    if type(k) == "string" and type(v) == "string" and k ~= "" then
      seen_map[k] = v
    end
  end

  local payload = {
    watch_folder = rt.prefs.watch_folder or "",
    download_folder = rt.prefs.download_folder or "",
    auto_watch = rt.prefs.auto_watch == true,
    auto_add_library = rt.prefs.auto_add_library == true,
    auto_resume = rt.prefs.auto_resume == true,
    sequential = rt.prefs.sequential == true,
    library_folders = lib_list,
    saved_torrents = saved_list,
    watched_seen = seen_map,
  }
  local ok, err = revlc.save(payload)
  if not ok and err then
    log_warn("Failed to save settings: " .. tostring(err))
  end
end

local function load_prefs()
  if not revlc or type(revlc.load) ~= "function" then
    return
  end
  local ok, data = pcall(revlc.load)
  if not ok or type(data) ~= "table" then
    return
  end
  if type(data.watch_folder) == "string" and trim(data.watch_folder) ~= "" then
    rt.prefs.watch_folder = data.watch_folder
  else
    rt.prefs.watch_folder = nil
  end
  if type(data.download_folder) == "string" and trim(data.download_folder) ~= "" then
    rt.prefs.download_folder = data.download_folder
  else
    rt.prefs.download_folder = nil
  end
  if type(data.auto_watch) == "boolean" then
    rt.prefs.auto_watch = data.auto_watch
  else
    rt.prefs.auto_watch = true
  end
  rt.prefs.auto_add_library = data.auto_add_library == true
  if type(data.auto_resume) == "boolean" then
    rt.prefs.auto_resume = data.auto_resume
  else
    rt.prefs.auto_resume = true
  end
  if type(data.sequential) == "boolean" then
    rt.prefs.sequential = data.sequential
  else
    rt.prefs.sequential = true
  end

  rt.prefs.library_folders = {}
  if type(data.library_folders) == "table" then
    for i = 1, #data.library_folders do
      local f = data.library_folders[i]
      if type(f) == "string" and f ~= "" then
        rt.prefs.library_folders[#rt.prefs.library_folders + 1] = f
      end
    end
  end

  rt.prefs.saved_torrents = {}
  if type(data.saved_torrents) == "table" then
    for i = 1, #data.saved_torrents do
      local item = data.saved_torrents[i]
      if type(item) == "table" and type(item.source) == "string" and item.source ~= "" then
        rt.prefs.saved_torrents[#rt.prefs.saved_torrents + 1] = {
          source = item.source,
          folder = type(item.folder) == "string" and item.folder or "",
          name = type(item.name) == "string" and item.name or "",
          info_hash = type(item.info_hash) == "string" and item.info_hash or "",
          paused = item.paused == true,
          finished = item.finished == true,
        }
      end
    end
  end

  rt.prefs.watched_seen = {}
  if type(data.watched_seen) == "table" then
    for k, v in pairs(data.watched_seen) do
      if type(k) == "string" and type(v) == "string" and k ~= "" then
        rt.prefs.watched_seen[k] = v
      end
    end
  end
end

local function find_saved_index(source, info_hash)
  local hash_low = (type(info_hash) == "string" and info_hash ~= "") and string.lower(info_hash) or nil
  for i = 1, #rt.prefs.saved_torrents do
    local e = rt.prefs.saved_torrents[i]
    if hash_low and type(e.info_hash) == "string" and e.info_hash ~= "" and string.lower(e.info_hash) == hash_low then
      return i
    end
    if source and source ~= "" and e.source == source then
      return i
    end
  end
  return nil
end

local function record_saved_torrent(source, folder, info)
  if type(source) ~= "string" or source == "" then
    return
  end
  local hash = (info and type(info.info_hash) == "string") and info.info_hash or ""
  local name = (info and type(info.name) == "string") and info.name or ""
  local paused = (info and info.state == "paused") == true
  local finished = (info and info.finished == true) == true
  local idx = find_saved_index(source, hash)
  local entry = {
    source = source,
    folder = folder or rt.prefs.download_folder or (info and info.folder) or "",
    name = name,
    info_hash = hash,
    paused = paused,
    finished = finished,
  }
  if idx then
    local prev = rt.prefs.saved_torrents[idx]
    if entry.name == "" then
      entry.name = prev.name or ""
    end
    if entry.info_hash == "" then
      entry.info_hash = prev.info_hash or ""
    end
    if type(prev.folder) == "string" and prev.folder ~= "" and (folder == nil or folder == "") then
      entry.folder = prev.folder
    end
    rt.prefs.saved_torrents[idx] = entry
  else
    rt.prefs.saved_torrents[#rt.prefs.saved_torrents + 1] = entry
  end
  if info and info.id ~= nil then
    rt.id_to_source[tostring(info.id)] = source
  end
  persist_prefs()
end

local function update_saved_from_live(torrents)
  local dirty = false
  for i = 1, #torrents do
    local t = torrents[i]
    local id_key = tostring(t.id)
    local source = rt.id_to_source[id_key]
    local idx = find_saved_index(source, t.info_hash)
    if idx then
      local e = rt.prefs.saved_torrents[idx]
      if not source and e.source ~= "" then
        rt.id_to_source[id_key] = e.source
      end
      if type(t.name) == "string" and t.name ~= "" and e.name ~= t.name then
        e.name = t.name
        dirty = true
      end
      if type(t.info_hash) == "string" and t.info_hash ~= "" and e.info_hash ~= t.info_hash then
        e.info_hash = t.info_hash
        dirty = true
      end
      local now_paused = (t.state == "paused")
      if e.paused ~= now_paused then
        e.paused = now_paused
        dirty = true
      end
      local now_finished = (t.finished == true)
      if e.finished ~= now_finished then
        e.finished = now_finished
        dirty = true
      end
    end
  end
  if dirty then
    persist_prefs()
  end
end

local function remove_saved_torrent(source, info_hash)
  local idx = find_saved_index(source, info_hash)
  if idx then
    table.remove(rt.prefs.saved_torrents, idx)
    persist_prefs()
  end
end

-- Torrent list fetching & grouping --------------------------------------------

local function fetch_torrents()
  if not has_torrent_api() then
    return {}
  end
  local ok, list = pcall(revlc.torrent.list)
  if not ok or type(list) ~= "table" then
    return {}
  end
  return list
end

local function fetch_torrent_by_id(id)
  if not has_torrent_api() or id == nil then
    return nil
  end
  if type(revlc.torrent.get) == "function" then
    local ok, info = pcall(revlc.torrent.get, id)
    if ok then
      return info
    end
  end
  local all = fetch_torrents()
  local key = tostring(id)
  for i = 1, #all do
    if tostring(all[i].id) == key then
      return all[i]
    end
  end
  return nil
end

local function get_unrestored_saved(live_torrents)
  local live_hashes = {}
  local live_sources = {}
  for i = 1, #live_torrents do
    local t = live_torrents[i]
    if type(t.info_hash) == "string" and t.info_hash ~= "" then
      live_hashes[string.lower(t.info_hash)] = true
    end
    local mapped = rt.id_to_source[tostring(t.id)]
    if mapped then
      live_sources[mapped] = true
    end
  end

  local unrestored = {}
  for i = 1, #rt.prefs.saved_torrents do
    local e = rt.prefs.saved_torrents[i]
    local hash_present = (type(e.info_hash) == "string" and e.info_hash ~= "" and live_hashes[string.lower(e.info_hash)])
    local src_present = (type(e.source) == "string" and live_sources[e.source])
    if not hash_present and not src_present then
      unrestored[#unrestored + 1] = e
    end
  end
  return unrestored
end

local function sort_rank(info)
  if info.state == "initializing" or (info.state == "live" and not info.finished) then
    return 1
  end
  if info.state == "error" then
    return 2
  end
  if info.state == "paused" then
    return 3
  end
  if info.finished then
    return 4
  end
  return 5
end

local function build_entries(live_torrents)
  local sorted = {}
  for i = 1, #live_torrents do
    sorted[i] = live_torrents[i]
  end
  table.sort(sorted, function(a, b)
    local ra = sort_rank(a)
    local rb = sort_rank(b)
    if ra ~= rb then
      return ra < rb
    end
    return tostring(a.id or "") < tostring(b.id or "")
  end)

  local entries = {}
  for i = 1, #sorted do
    entries[#entries + 1] = { live = true, info = sorted[i] }
  end
  local unrestored = get_unrestored_saved(live_torrents)
  for i = 1, #unrestored do
    entries[#entries + 1] = { live = false, saved = unrestored[i] }
  end
  return entries, unrestored
end

local function entry_matches_filter(entry, filter)
  if filter == FILTER_ALL then
    return true
  end
  if not entry.live then
    return filter == FILTER_PAUSED
  end
  local info = entry.info
  if filter == FILTER_ACTIVE then
    return is_torrent_active(info)
  end
  if filter == FILTER_COMPLETED then
    return info.finished == true
  end
  if filter == FILTER_PAUSED then
    return info.state == "paused" or info.state == "error"
  end
  return true
end

local function count_filters(entries)
  local counts = { 0, 0, 0, 0 }
  counts[FILTER_ALL] = #entries
  for i = 1, #entries do
    local e = entries[i]
    if not e.live then
      counts[FILTER_PAUSED] = counts[FILTER_PAUSED] + 1
    else
      local info = e.info
      if is_torrent_active(info) then
        counts[FILTER_ACTIVE] = counts[FILTER_ACTIVE] + 1
      end
      if info.finished == true then
        counts[FILTER_COMPLETED] = counts[FILTER_COMPLETED] + 1
      end
      if info.state == "paused" or info.state == "error" then
        counts[FILTER_PAUSED] = counts[FILTER_PAUSED] + 1
      end
    end
  end
  return counts
end

local function make_main_fingerprint(entries, filter)
  local parts = { tostring(filter), tostring(#entries) }
  for i = 1, #entries do
    local e = entries[i]
    if e.live then
      local t = e.info
      local ready_stream = false
      if not t.finished and type(t.files) == "table" then
        for j = 1, #t.files do
          local f = t.files[j]
          if f.ready_to_play and type(f.stream_url) == "string" and f.stream_url ~= "" and media_kind(f.name or f.path) ~= nil then
            ready_stream = true
            break
          end
        end
      end
      parts[#parts + 1] = table.concat({
        "L",
        tostring(t.id or ""),
        tostring(t.name or ""),
        tostring(t.state or ""),
        tostring(t.finished == true),
        tostring(ready_stream),
        tostring(torrent_percent(t)),
        tostring(math.floor(safe_number(t.downloaded))),
        tostring(math.floor(safe_number(t.total))),
        tostring(math.floor(safe_number(t.download_speed))),
        tostring(math.floor(safe_number(t.upload_speed))),
        tostring(math.floor(safe_number(t.peers))),
        tostring(t.error or ""),
      }, "|")
    else
      local s = e.saved
      parts[#parts + 1] = "S|" .. tostring(s.source or "") .. "|" .. tostring(s.name or "")
    end
  end
  return table.concat(parts, ";")
end

local function make_detail_fingerprint(info)
  local files = (type(info.files) == "table") and info.files or {}
  local parts = {
    tostring(info.id or ""),
    tostring(info.info_hash or ""),
    tostring(info.name or ""),
    tostring(info.folder or ""),
    tostring(info.state or ""),
    tostring(info.finished == true),
    tostring(info.sequential == true),
    tostring(torrent_percent(info)),
    tostring(math.floor(safe_number(info.downloaded))),
    tostring(math.floor(safe_number(info.total))),
    tostring(math.floor(safe_number(info.download_speed))),
    tostring(math.floor(safe_number(info.upload_speed))),
    tostring(math.floor(safe_number(info.peers))),
    tostring(info.error or ""),
    tostring(#files),
  }
  for i = 1, #files do
    local f = files[i]
    parts[#parts + 1] = table.concat({
      tostring(f.index or (i - 1)),
      tostring(f.name or ""),
      tostring(f.path or ""),
      tostring(math.floor(safe_number(f.size))),
      tostring(math.floor(safe_number(f.downloaded))),
      tostring(f.finished == true),
      tostring(f.ready_to_play == true),
      tostring(f.stream_url or ""),
    }, "|")
  end
  return table.concat(parts, ";")
end

-- Forward declarations for mutually recursive view/action functions -----------

local render_main_view
local refresh_live_views
local ensure_polling
local open_detail_view
local render_detail_view

-- Polling lifecycle -----------------------------------------------------------

local function stop_polling()
  rt.poll_token = rt.poll_token + 1
  rt.poll_scheduled = false
end

local function any_view_open()
  if rt.detail_view and rt.detail_view:is_open() then
    return true
  end
  if rt.main_view and rt.main_view:is_open() then
    return true
  end
  return false
end

local function has_any_active(torrents)
  for i = 1, #torrents do
    if is_torrent_active(torrents[i]) then
      return true
    end
  end
  return false
end

ensure_polling = function(torrents)
  if not rt.active then
    return
  end
  if not revlc or type(revlc.later) ~= "function" then
    return
  end
  if not any_view_open() then
    stop_polling()
    return
  end
  local list = torrents or fetch_torrents()
  if not has_any_active(list) then
    stop_polling()
    return
  end
  if rt.poll_scheduled then
    return
  end

  rt.poll_scheduled = true
  local token = rt.poll_token
  revlc.later(POLL_INTERVAL, function()
    if not rt.active or token ~= rt.poll_token then
      return
    end
    rt.poll_scheduled = false
    if not any_view_open() then
      return
    end
    local latest = fetch_torrents()
    refresh_live_views(latest)
    if has_any_active(latest) and any_view_open() then
      ensure_polling(latest)
    end
  end)
end

-- Local file playback & folder actions ----------------------------------------

local function open_folder_path(path)
  if type(path) ~= "string" or trim(path) == "" then
    notify("No folder selected yet.", true)
    return
  end
  if not revlc or type(revlc.open_path) ~= "function" then
    notify("Opening folders is not supported in this version of ReVLC.", true)
    return
  end
  local ok, err = revlc.open_path(path)
  if not ok then
    notify("Couldn't open folder: " .. tostring(err or "unknown error"), true)
  end
end

local function add_folder_to_library(path, silent_success)
  if type(path) ~= "string" or trim(path) == "" then
    notify("Choose a download folder first.", true)
    return false
  end
  if not revlc or type(revlc.add_library_folder) ~= "function" then
    notify("Adding library folders is not supported in this version of ReVLC.", true)
    return false
  end
  local ok, err = revlc.add_library_folder(path)
  if not ok then
    notify("Couldn't add folder to Library: " .. tostring(err or "unknown error"), true)
    return false
  end
  mark_folder_in_library(path)
  persist_prefs()
  if not silent_success then
    notify("Added '" .. basename(path) .. "' to Library.")
  end
  return true
end

local function has_stream_url(file)
  return type(file) == "table" and type(file.stream_url) == "string" and trim(file.stream_url) ~= ""
end

local function clean_media_title(file)
  if type(file) ~= "table" then
    return "Torrent stream"
  end
  local raw = (type(file.name) == "string" and file.name ~= "") and basename(file.name) or basename(file.path or "")
  if raw == "" then
    return "Torrent stream"
  end
  return raw
end

local function play_torrent_stream(info, file, queue_only)
  if not has_stream_url(file) then
    notify("Stream URL is not available for this file yet.", true)
    return
  end
  local fn = queue_only and (revlc and revlc.queue) or (revlc and revlc.play)
  if type(fn) ~= "function" then
    notify("Streaming playback API is unavailable.", true)
    return
  end
  local title = clean_media_title(file)
  local hash_or_id = (info and type(info.info_hash) == "string" and info.info_hash ~= "") and info.info_hash or tostring(info and info.id or "")
  local idx = (type(file.index) == "number") and math.floor(file.index) or 0
  local link = {
    url = file.stream_url,
    title = title,
    id = "torrent:" .. hash_or_id .. ":" .. tostring(idx),
  }
  local ok, err = fn(link)
  if not ok then
    notify("Couldn't " .. (queue_only and "queue" or "stream") .. " file: " .. tostring(err or "unknown error"), true)
    return
  end
  if queue_only then
    notify("Queued '" .. title .. "' for streaming.")
  else
    notify("Streaming '" .. title .. "'…")
  end
end

local function find_primary_streamable_file(info, ready_only)
  if not info or type(info.files) ~= "table" then
    return nil
  end
  local best = nil
  local best_rank = -1
  local best_size = -1
  for i = 1, #info.files do
    local f = info.files[i]
    local kind = media_kind(f.name or f.path)
    if kind ~= nil and has_stream_url(f) and (not ready_only or f.ready_to_play == true) then
      local rank = (kind == "video") and 2 or 1
      local size = safe_number(f.size)
      if rank > best_rank or (rank == best_rank and size > best_size) then
        best = f
        best_rank = rank
        best_size = size
      end
    end
  end
  return best
end

local function play_local_file(file, queue_only)
  if not file or type(file.path) ~= "string" or trim(file.path) == "" then
    notify("File path is not available yet.", true)
    return
  end
  if not vlc or not vlc.playlist or not vlc.strings or type(vlc.strings.make_uri) ~= "function" then
    notify("Playback API is unavailable.", true)
    return
  end
  local uri = vlc.strings.make_uri(file.path)
  if not uri or uri == "" then
    notify("Couldn't build playable URI for file.", true)
    return
  end
  local display = (type(file.name) == "string" and file.name ~= "") and file.name or basename(file.path)
  local item = { { path = uri, name = display } }
  local ok, err
  if queue_only then
    ok, err = pcall(vlc.playlist.enqueue, item)
  else
    ok, err = pcall(vlc.playlist.add, item)
  end
  if not ok then
    notify("Couldn't " .. (queue_only and "queue" or "play") .. " file: " .. tostring(err), true)
    return
  end
  if queue_only then
    if not file.finished then
      notify("Queued '" .. display .. "' (" .. tostring(file_percent(file)) .. "% downloaded, may stop early).")
    else
      notify("Added '" .. display .. "' to queue.")
    end
  else
    notify("Playing '" .. display .. "'.")
  end
end

local function play_all_finished_files(files)
  if not vlc or not vlc.playlist or not vlc.strings or type(vlc.strings.make_uri) ~= "function" then
    notify("Playback API is unavailable.", true)
    return
  end
  local items = {}
  for i = 1, #files do
    local f = files[i]
    if f.finished and media_kind(f.name or f.path) ~= nil and type(f.path) == "string" and f.path ~= "" then
      local uri = vlc.strings.make_uri(f.path)
      if uri and uri ~= "" then
        items[#items + 1] = {
          path = uri,
          name = (type(f.name) == "string" and f.name ~= "") and f.name or basename(f.path),
        }
      end
    end
  end
  if #items == 0 then
    notify("No finished media files to play yet.", true)
    return
  end
  local ok, err = pcall(vlc.playlist.add, items)
  if not ok then
    notify("Couldn't start playback: " .. tostring(err), true)
    return
  end
  if #items == 1 then
    notify("Playing '" .. items[1].name .. "'.")
  else
    notify("Playing " .. tostring(#items) .. " media files.")
  end
end

-- Torrent actions -------------------------------------------------------------

local function start_torrent_download(source, folder, opts)
  opts = opts or {}
  if not has_torrent_api() then
    notify("Torrent downloader API is unavailable.", true)
    return
  end
  local target_folder = folder or rt.prefs.download_folder
  if type(target_folder) ~= "string" or trim(target_folder) == "" then
    if opts.from_form then
      rt.add_busy = false
      rt.add_error = "Choose a download folder first."
      render_main_view(false)
    else
      notify("Choose a download folder first.", true)
    end
    return
  end

  if opts.from_form then
    rt.add_busy = true
    rt.add_error = nil
    if rt.main_view and rt.main_view:is_open() and rt.main_mode == "main" then
      rt.main_view:set("add_form", {
        kind = "form",
        label = "Magnet link or .torrent URL",
        placeholder = "Paste magnet:?... link or https://... .torrent URL",
        button = "Adding…",
        busy = true,
        submit = function() end,
      })
    end
  end

  revlc.torrent.add({
    source = source,
    folder = target_folder,
    sequential = rt.prefs.sequential == true,
  }, function(info, err)
    if opts.from_watch and opts.watch_key then
      rt.watch_in_flight[opts.watch_key] = nil
    end
    if not rt.active then
      return
    end
    if opts.from_form then
      rt.add_busy = false
    end
    if not info then
      local msg = tostring(err or "Couldn't add torrent.")
      if opts.from_form then
        rt.add_error = msg
        render_main_view(false)
      elseif opts.from_watch then
        log_warn("Watch folder failed to add '" .. tostring(opts.watch_name or source) .. "': " .. msg)
      else
        if not opts.silent then
          notify("Couldn't add torrent: " .. msg, true)
        else
          log_warn("Failed to restore saved torrent: " .. msg)
        end
      end
      return
    end

    if opts.from_watch and opts.watch_key and opts.watch_sig then
      rt.prefs.watched_seen[opts.watch_key] = opts.watch_sig
    end

    if opts.from_form then
      rt.add_error = nil
    end
    record_saved_torrent(source, target_folder, info)

    if opts.from_watch then
      notify("Auto-started '" .. torrent_display_name(info) .. "' from watch folder.")
    elseif not opts.silent then
      notify("Started downloading '" .. torrent_display_name(info) .. "'.")
    end
    local latest = fetch_torrents()
    if rt.main_view and rt.main_view:is_open() then
      render_main_view(false, latest)
      ensure_polling(latest)
    end
  end)
end

local function has_list_dir_api()
  return revlc ~= nil and type(revlc.list_dir) == "function"
end

local function normalize_watch_key(path)
  if type(path) ~= "string" then
    return ""
  end
  if revlc and revlc.platform == "windows" then
    return string.lower((string.gsub(path, "/", "\\")))
  end
  return path
end

local function is_watchable_torrent_file(entry)
  if type(entry) ~= "table" or entry.is_dir then
    return false
  end
  local name = type(entry.name) == "string" and entry.name or ""
  if name == "" or string.sub(name, 1, 1) == "." then
    return false
  end
  local ext = file_extension(name)
  if ext ~= "torrent" then
    return false
  end
  return safe_number(entry.size) > 0
end

local function stop_watch_loop()
  rt.watch_token = rt.watch_token + 1
  rt.watch_scheduled = false
end

local ensure_watch_loop

local function scan_watch_folder(immediate)
  if not rt.active or not has_torrent_api() or not has_list_dir_api() then
    return 0
  end
  local watch_dir = rt.prefs.watch_folder
  local dest_dir = rt.prefs.download_folder
  if type(watch_dir) ~= "string" or watch_dir == "" then
    rt.watch_error = nil
    return 0
  end
  if type(dest_dir) ~= "string" or dest_dir == "" then
    rt.watch_error = "Choose a destination download folder to start watching."
    return 0
  end

  local entries, err = revlc.list_dir(watch_dir)
  if not entries then
    rt.watch_error = tostring(err or "Couldn't read watch folder.")
    return 0
  end
  rt.watch_error = nil

  local present = {}
  local started = 0
  local torrent_count = 0

  for i = 1, #entries do
    local item = entries[i]
    if is_watchable_torrent_file(item) then
      torrent_count = torrent_count + 1
      local key = normalize_watch_key(item.path)
      local sig = tostring(math.floor(safe_number(item.size))) .. ":" .. tostring(math.floor(safe_number(item.modified)))
      present[key] = true

      if rt.prefs.watched_seen[key] ~= sig and not rt.watch_in_flight[key] then
        -- Wait one scan cycle for file size/mtime stability unless manually scanned,
        -- so a browser finishing a .torrent write is never read half-written.
        if immediate or rt.watch_pending[key] == sig then
          rt.watch_pending[key] = nil
          rt.watch_in_flight[key] = true
          started = started + 1
          start_torrent_download(item.path, dest_dir, {
            from_form = false,
            silent = true,
            from_watch = true,
            watch_key = key,
            watch_sig = sig,
            watch_name = item.name,
          })
        else
          rt.watch_pending[key] = sig
        end
      end
    end
  end

  for k, _ in pairs(rt.watch_pending) do
    if not present[k] then
      rt.watch_pending[k] = nil
    end
  end
  rt.watch_last_count = torrent_count
  return started
end

ensure_watch_loop = function()
  if not rt.active or not rt.prefs.auto_watch then
    stop_watch_loop()
    return
  end
  local watch_dir = rt.prefs.watch_folder
  local dest_dir = rt.prefs.download_folder
  if type(watch_dir) ~= "string" or watch_dir == "" or type(dest_dir) ~= "string" or dest_dir == "" then
    stop_watch_loop()
    return
  end
  if not has_torrent_api() or not has_list_dir_api() or not revlc or type(revlc.later) ~= "function" then
    return
  end
  if rt.watch_scheduled then
    return
  end
  rt.watch_scheduled = true
  local token = rt.watch_token
  revlc.later(WATCH_INTERVAL, function()
    if not rt.active or rt.watch_token ~= token then
      return
    end
    rt.watch_scheduled = false
    scan_watch_folder(false)
    ensure_watch_loop()
  end)
end

local function pick_watch_folder(after_pick)
  if not revlc or type(revlc.pick_folder) ~= "function" then
    notify("Folder picker is not available in this version of ReVLC.", true)
    return
  end
  revlc.pick_folder("Choose .torrent watch folder", function(path)
    if not rt.active then
      return
    end
    if type(path) ~= "string" or trim(path) == "" then
      return
    end
    rt.prefs.watch_folder = path
    rt.watch_error = nil
    rt.watch_pending = {}
    persist_prefs()

    notify("Watching '" .. basename(path) .. "' for new .torrent files.")
    if rt.prefs.download_folder and rt.prefs.download_folder ~= "" then
      scan_watch_folder(true)
      ensure_watch_loop()
    end
    render_main_view(false)
    if type(after_pick) == "function" then
      after_pick(path)
    end
  end)
end

local function clear_watch_folder()
  rt.prefs.watch_folder = nil
  rt.watch_error = nil
  rt.watch_pending = {}
  stop_watch_loop()
  persist_prefs()
  notify("Stopped watching .torrent folder.")
  render_main_view(false)
end

local function pick_download_folder(after_pick)
  if not revlc or type(revlc.pick_folder) ~= "function" then
    notify("Folder picker is not available in this version of ReVLC.", true)
    return
  end
  revlc.pick_folder("Choose destination download folder", function(path)
    if not rt.active then
      return
    end
    if type(path) ~= "string" or trim(path) == "" then
      return
    end
    rt.prefs.download_folder = path
    rt.add_error = nil
    persist_prefs()

    if rt.prefs.auto_add_library then
      add_folder_to_library(path, true)
      notify("Destination folder set to '" .. basename(path) .. "' and added to Library.")
    else
      notify("Destination folder set to '" .. basename(path) .. "'.")
    end

    if rt.prefs.watch_folder and rt.prefs.watch_folder ~= "" then
      scan_watch_folder(true)
      ensure_watch_loop()
    end
    render_main_view(false)
    if type(after_pick) == "function" then
      after_pick(path)
    end
  end)
end

local function pick_torrent_file()
  if not has_torrent_api() then
    notify("Torrent downloader API is unavailable.", true)
    return
  end
  if not revlc or type(revlc.pick_file) ~= "function" then
    notify("File picker is not available in this version of ReVLC.", true)
    return
  end
  local function open_picker(folder)
    revlc.pick_file({ title = "Open torrent file", extensions = { "torrent" } }, function(path)
      if not rt.active then
        return
      end
      if type(path) ~= "string" or trim(path) == "" then
        return
      end
      start_torrent_download(path, folder, { from_form = false })
    end)
  end

  if type(rt.prefs.download_folder) ~= "string" or trim(rt.prefs.download_folder) == "" then
    pick_download_folder(function(folder)
      open_picker(folder)
    end)
  else
    open_picker(rt.prefs.download_folder)
  end
end

local function on_submit_source(raw)
  if rt.add_busy then
    return
  end
  local source, err = validate_source(raw)
  if not source then
    rt.add_error = err
    render_main_view(false)
    return
  end
  if type(rt.prefs.download_folder) ~= "string" or trim(rt.prefs.download_folder) == "" then
    pick_download_folder(function(folder)
      start_torrent_download(source, folder, { from_form = true })
    end)
    return
  end
  start_torrent_download(source, rt.prefs.download_folder, { from_form = true })
end

local function pause_torrent(info)
  if not has_torrent_api() or type(revlc.torrent.pause) ~= "function" then
    notify("Pause is unavailable.", true)
    return
  end
  revlc.torrent.pause(info.id, function(ok, err)
    if not rt.active then
      return
    end
    if not ok then
      notify("Couldn't pause torrent: " .. tostring(err or "unknown error"), true)
      return
    end
    local idx = find_saved_index(rt.id_to_source[tostring(info.id)], info.info_hash)
    if idx then
      rt.prefs.saved_torrents[idx].paused = true
      persist_prefs()
    end
    local latest = fetch_torrents()
    refresh_live_views(latest, true)
    ensure_polling(latest)
  end)
end

local function resume_torrent(info)
  if not has_torrent_api() or type(revlc.torrent.resume) ~= "function" then
    notify("Resume is unavailable.", true)
    return
  end
  revlc.torrent.resume(info.id, function(ok, err)
    if not rt.active then
      return
    end
    if not ok then
      notify("Couldn't resume torrent: " .. tostring(err or "unknown error"), true)
      return
    end
    local idx = find_saved_index(rt.id_to_source[tostring(info.id)], info.info_hash)
    if idx then
      rt.prefs.saved_torrents[idx].paused = false
      persist_prefs()
    end
    local latest = fetch_torrents()
    refresh_live_views(latest, true)
    ensure_polling(latest)
  end)
end

local function remove_torrent(info, delete_files, from_detail)
  if not has_torrent_api() or type(revlc.torrent.remove) ~= "function" then
    notify("Remove is unavailable.", true)
    return
  end
  local name = torrent_display_name(info)
  local id_key = tostring(info.id)
  local mapped_source = rt.id_to_source[id_key]
  local hash = info.info_hash

  revlc.torrent.remove(info.id, delete_files == true, function(ok, err)
    if not rt.active then
      return
    end
    if not ok then
      notify("Couldn't remove torrent: " .. tostring(err or "unknown error"), true)
      return
    end
    rt.id_to_source[id_key] = nil
    remove_saved_torrent(mapped_source, hash)

    if delete_files then
      notify("Deleted '" .. name .. "' and its files.")
    else
      notify("Removed '" .. name .. "' from Downloads.")
    end

    if from_detail and rt.detail_view and rt.detail_view:is_open() and rt.page then
      rt.detail_view = nil
      rt.detail_torrent_id = nil
      rt.detail_play_warn = nil
      rt.page:back()
    end

    local latest = fetch_torrents()
    render_main_view(false, latest)
    ensure_polling(latest)
  end)
end

local function restore_saved_entry(entry, silent)
  local folder = (type(entry.folder) == "string" and entry.folder ~= "") and entry.folder or rt.prefs.download_folder
  if type(folder) ~= "string" or trim(folder) == "" then
    if not silent then
      pick_download_folder(function(picked)
        start_torrent_download(entry.source, picked, { silent = silent })
      end)
    end
    return
  end
  start_torrent_download(entry.source, folder, { silent = silent })
end

local function restore_all_unrestored()
  local live = fetch_torrents()
  local _, unrestored = build_entries(live)
  if #unrestored == 0 then
    return
  end
  for i = 1, #unrestored do
    restore_saved_entry(unrestored[i], true)
  end
  if #unrestored == 1 then
    notify("Restoring 1 saved torrent…")
  else
    notify("Restoring " .. tostring(#unrestored) .. " saved torrents…")
  end
end

-- Main view block builders ----------------------------------------------------

local function build_add_form_block()
  local block = {
    id = "add_form",
    kind = "form",
    label = "Magnet link or .torrent URL",
    placeholder = "Paste magnet:?... link or https://... .torrent URL",
    button = rt.add_busy and "Adding…" or "Download",
    busy = rt.add_busy,
    submit = on_submit_source,
  }
  if rt.add_error and rt.add_error ~= "" then
    block.error = rt.add_error
  end
  return block
end

local function build_folder_card_block()
  local watch_dir = rt.prefs.watch_folder
  local has_watch = type(watch_dir) == "string" and watch_dir ~= ""
  local dest_dir = rt.prefs.download_folder
  local has_dest = type(dest_dir) == "string" and dest_dir ~= ""

  local watch_buttons = {
    {
      title = has_watch and "Change" or "Choose Watch Folder",
      pressed = function()
        pick_watch_folder()
      end,
    },
  }
  if has_watch then
    watch_buttons[#watch_buttons + 1] = {
      icon = "refresh",
      title = "Scan now",
      tip = "Scan watch folder for new .torrent files now",
      pressed = function()
        local found = scan_watch_folder(true)
        if found == 0 then
          notify(rt.watch_error or "No new .torrent files found in watch folder.", rt.watch_error ~= nil)
        end
        render_main_view(false)
      end,
    }
    watch_buttons[#watch_buttons + 1] = {
      icon = "folder",
      title = "Open",
      tip = "Open .torrent watch folder",
      pressed = function()
        open_folder_path(watch_dir)
      end,
    }
    watch_buttons[#watch_buttons + 1] = {
      icon = "trash",
      title = "Clear",
      tip = "Stop watching this folder",
      pressed = clear_watch_folder,
    }
  end

  local watch_status = nil
  local watch_bad = false
  if rt.watch_error then
    watch_status = rt.watch_error
    watch_bad = true
  elseif has_watch then
    if not has_dest then
      watch_status = "Choose a destination folder to start watching"
    elseif rt.prefs.auto_watch then
      watch_status = "Watching automatically for new .torrent files"
    else
      watch_status = "Auto-watch paused"
    end
  end

  local watch_item = {
    icon = "search",
    title = has_watch and ("Watch folder: " .. basename(watch_dir)) or "Watch folder (not set)",
    sub = has_watch and watch_dir or "Drop .torrent files here to start downloading automatically",
    status = watch_status,
    bad = watch_bad,
    buttons = watch_buttons,
  }

  local dest_buttons = {
    {
      title = has_dest and "Change" or "Choose Destination",
      pressed = function()
        pick_download_folder()
      end,
    },
  }
  if has_dest then
    dest_buttons[#dest_buttons + 1] = {
      title = is_folder_in_library(dest_dir) and "Re-add to Library" or "Add to Library",
      pressed = function()
        if add_folder_to_library(dest_dir, false) then
          render_main_view(false)
        end
      end,
    }
    dest_buttons[#dest_buttons + 1] = {
      icon = "folder",
      title = "Open",
      tip = "Open destination download folder",
      pressed = function()
        open_folder_path(dest_dir)
      end,
    }
  end

  local dest_item = {
    icon = "folder",
    title = has_dest and ("Destination folder: " .. basename(dest_dir)) or "Destination folder (not set)",
    sub = has_dest and dest_dir or "Where downloaded videos and files are saved",
    buttons = dest_buttons,
  }
  if has_dest and is_folder_in_library(dest_dir) then
    dest_item.status = "Added to Library"
  end

  return {
    id = "folder_card",
    kind = "list",
    look = "rows",
    label = "Folders",
    items = { watch_item, dest_item },
  }
end

local function build_downloads_heading_block(entries, unrestored)
  local active_count = 0
  local total_down_speed = 0
  for i = 1, #entries do
    if entries[i].live then
      local t = entries[i].info
      if is_torrent_active(t) then
        active_count = active_count + 1
        total_down_speed = total_down_speed + safe_number(t.download_speed)
      end
    end
  end

  local title = "Downloads"
  if active_count > 0 then
    title = title .. " · " .. tostring(active_count) .. " active"
    if total_down_speed > 0 then
      title = title .. " · " .. format_speed(total_down_speed) .. " ↓"
    end
  end

  local block = {
    id = "downloads_heading",
    kind = "heading",
    text = title,
  }
  if #unrestored > 0 then
    block.button = {
      title = "Restore Saved (" .. tostring(#unrestored) .. ")",
      icon = "play",
      tip = "Resume saved torrents from previous sessions",
      pressed = restore_all_unrestored,
    }
  end
  return block
end

local function build_filter_chips_block(counts)
  local function label(name, n)
    if n > 0 then
      return name .. " (" .. tostring(n) .. ")"
    end
    return name
  end

  return {
    id = "filter_chips",
    kind = "choice",
    label = "Filter downloads",
    options = {
      label("All", counts[FILTER_ALL]),
      label("Active", counts[FILTER_ACTIVE]),
      label("Completed", counts[FILTER_COMPLETED]),
      label("Paused", counts[FILTER_PAUSED]),
    },
    picked = rt.filter,
    pick = function(i)
      if i >= FILTER_ALL and i <= FILTER_PAUSED and i ~= rt.filter then
        rt.filter = i
        rt.main_fingerprint = nil
        local latest = fetch_torrents()
        refresh_live_views(latest, true)
      end
    end,
  }
end

local function build_live_torrent_item(info)
  local name = torrent_display_name(info)
  local pct = torrent_percent(info)
  local initializing = (info.state == "initializing")
  local finished = (info.finished == true)
  local paused = (info.state == "paused")
  local is_err = (info.state == "error")

  local icon = "download"
  if is_err then
    icon = "warning"
  elseif finished then
    icon = "check"
  elseif paused then
    icon = "pause"
  end

  local size_str = format_size_pair(info.downloaded, info.total, finished, initializing)
  local sub_parts = {}
  if initializing then
    sub_parts[#sub_parts + 1] = "Fetching metadata…"
    sub_parts[#sub_parts + 1] = format_peers(info.peers)
  elseif finished then
    sub_parts[#sub_parts + 1] = "100% · " .. size_str
    if info.state == "live" and safe_number(info.upload_speed) > 0 then
      sub_parts[#sub_parts + 1] = format_speed(info.upload_speed) .. " ↑"
      sub_parts[#sub_parts + 1] = format_peers(info.peers)
    end
  elseif paused or is_err then
    sub_parts[#sub_parts + 1] = tostring(pct) .. "% · " .. size_str
  else
    sub_parts[#sub_parts + 1] = tostring(pct) .. "% · " .. size_str
    sub_parts[#sub_parts + 1] = format_speed(info.download_speed) .. " ↓ · " .. format_speed(info.upload_speed) .. " ↑"
    sub_parts[#sub_parts + 1] = format_peers(info.peers)
  end

  local status_text = torrent_state_label(info)
  if is_err and info.error and tostring(info.error) ~= "" then
    status_text = "Error: " .. tostring(info.error)
  end

  local end_text = tostring(pct) .. "%"
  if finished then
    end_text = "100%"
  elseif initializing then
    end_text = "…"
  end

  local target_folder = (type(info.folder) == "string" and info.folder ~= "") and info.folder or rt.prefs.download_folder

  local buttons = {}
  if not finished then
    local ready_media = find_primary_streamable_file(info, true)
    if ready_media then
      buttons[#buttons + 1] = {
        icon = "play",
        title = "Stream",
        tip = "Stream '" .. clean_media_title(ready_media) .. "' while downloading",
        pressed = function()
          play_torrent_stream(info, ready_media, false)
        end,
      }
    end
  end

  if paused or is_err then
    buttons[#buttons + 1] = {
      icon = "play",
      title = "Resume",
      tip = "Resume download",
      pressed = function()
        resume_torrent(info)
      end,
    }
  else
    buttons[#buttons + 1] = {
      icon = "pause",
      title = "Pause",
      tip = "Pause download",
      pressed = function()
        pause_torrent(info)
      end,
    }
  end

  buttons[#buttons + 1] = {
    icon = "info",
    title = "Details",
    tip = "View files and torrent details",
    pressed = function()
      open_detail_view(info.id)
    end,
  }

  buttons[#buttons + 1] = {
    icon = "folder",
    title = "Open Folder",
    tip = "Open download folder",
    pressed = function()
      open_folder_path(target_folder)
    end,
  }

  buttons[#buttons + 1] = {
    icon = "trash",
    title = "Remove",
    tip = "Remove from list",
    confirm = "Remove '" .. name .. "' from Downloads? Downloaded files will be kept. Open Details to delete files too.",
    pressed = function()
      remove_torrent(info, false, false)
    end,
  }

  return {
    icon = icon,
    title = name,
    sub = table.concat(sub_parts, " · "),
    status = status_text,
    bad = is_err,
    dim = paused,
    ["end"] = end_text,
    buttons = buttons,
  }
end

local function build_saved_torrent_item(saved)
  local name = (type(saved.name) == "string" and saved.name ~= "") and saved.name
    or ((type(saved.info_hash) == "string" and saved.info_hash ~= "") and ("Torrent " .. short_hash(saved.info_hash)) or "Saved torrent")
  local folder = (type(saved.folder) == "string" and saved.folder ~= "") and saved.folder or (rt.prefs.download_folder or "")
  local sub = (folder ~= "") and ("Folder: " .. folder) or "Ready to resume into your download folder"

  return {
    icon = "pause",
    title = name,
    sub = sub,
    status = "Saved (paused)",
    dim = true,
    ["end"] = "Saved",
    buttons = {
      {
        icon = "play",
        title = "Resume",
        tip = "Restore and resume torrent",
        pressed = function()
          restore_saved_entry(saved, false)
        end,
      },
      {
        icon = "folder",
        title = "Open Folder",
        tip = "Open download folder",
        pressed = function()
          open_folder_path(folder)
        end,
      },
      {
        icon = "trash",
        title = "Remove",
        tip = "Remove saved torrent",
        confirm = "Remove saved torrent '" .. name .. "' from Downloads?",
        pressed = function()
          remove_saved_torrent(saved.source, saved.info_hash)
          notify("Removed '" .. name .. "' from saved downloads.")
          render_main_view(false)
        end,
      },
    },
  }
end

local function build_downloads_list_block(entries)
  local filtered = {}
  for i = 1, #entries do
    if entry_matches_filter(entries[i], rt.filter) then
      filtered[#filtered + 1] = entries[i]
    end
  end

  if #filtered == 0 then
    local msg = "No downloads yet. Paste a magnet link above or click Open .torrent file… to start."
    if #entries > 0 then
      if rt.filter == FILTER_ACTIVE then
        msg = "No active downloads right now."
      elseif rt.filter == FILTER_COMPLETED then
        msg = "No completed downloads yet."
      elseif rt.filter == FILTER_PAUSED then
        msg = "No paused downloads."
      end
    end
    return {
      id = "downloads_list",
      kind = "note",
      text = msg,
    }
  end

  local items = {}
  for i = 1, #filtered do
    if filtered[i].live then
      items[i] = build_live_torrent_item(filtered[i].info)
    else
      items[i] = build_saved_torrent_item(filtered[i].saved)
    end
  end

  return {
    id = "downloads_list",
    kind = "list",
    look = "rows",
    label = "Downloads",
    items = items,
    open = function(i)
      local picked = filtered[i]
      if not picked then
        return
      end
      if picked.live then
        open_detail_view(picked.info.id)
      else
        restore_saved_entry(picked.saved, false)
      end
    end,
  }
end

local function build_prefs_list_block()
  return {
    id = "prefs_list",
    kind = "list",
    look = "rows",
    label = "Preferences",
    items = {
      {
        icon = "search",
        title = "Auto-watch .torrent folder",
        sub = "Continuously watch your .torrent folder in the background and start new torrents automatically",
        switch = {
          on = rt.prefs.auto_watch,
          tip = "Auto-watch .torrent folder",
          changed = function(on)
            rt.prefs.auto_watch = (on == true)
            persist_prefs()
            if rt.prefs.auto_watch then
              scan_watch_folder(false)
              ensure_watch_loop()
            else
              stop_watch_loop()
            end
            render_main_view(false)
          end,
        },
      },
      {
        icon = "play",
        title = "Sequential streaming",
        sub = "Download media pieces in playback order so videos can stream immediately while downloading",
        switch = {
          on = rt.prefs.sequential,
          tip = "Download pieces sequentially for live streaming",
          changed = function(on)
            rt.prefs.sequential = (on == true)
            persist_prefs()
            if rt.main_view and rt.main_view:is_open() and rt.main_mode == "main" then
              rt.main_view:set("prefs_list", build_prefs_list_block())
            end
          end,
        },
      },
      {
        icon = "film",
        title = "Auto-add download folder to Library",
        sub = "Automatically register your chosen download folder in ReVLC's media library",
        switch = {
          on = rt.prefs.auto_add_library,
          tip = "Auto-add download folder to Library",
          changed = function(on)
            rt.prefs.auto_add_library = (on == true)
            persist_prefs()
            if rt.prefs.auto_add_library and rt.prefs.download_folder and not is_folder_in_library(rt.prefs.download_folder) then
              add_folder_to_library(rt.prefs.download_folder, false)
            end
            render_main_view(false)
          end,
        },
      },
      {
        icon = "refresh",
        title = "Auto-resume downloads on launch",
        sub = "Automatically restore and resume active saved torrents when ReVLC starts",
        switch = {
          on = rt.prefs.auto_resume,
          tip = "Auto-resume downloads on launch",
          changed = function(on)
            rt.prefs.auto_resume = (on == true)
            persist_prefs()
            if rt.main_view and rt.main_view:is_open() and rt.main_mode == "main" then
              rt.main_view:set("prefs_list", build_prefs_list_block())
            end
          end,
        },
      },
    },
  }
end

local function build_main_view_spec(live_torrents)
  if not has_torrent_api() then
    return "unavailable", {
      blocks = {
        {
          id = "unavailable",
          kind = "empty",
          icon = "warning",
          title = "Torrent Downloader Unavailable",
          text = "This version of ReVLC does not provide the torrent download engine. Update ReVLC to use Torrent Downloader.",
        },
      },
    }
  end

  local entries, unrestored = build_entries(live_torrents)
  local has_folder = type(rt.prefs.download_folder) == "string" and rt.prefs.download_folder ~= ""
  local has_watch = type(rt.prefs.watch_folder) == "string" and rt.prefs.watch_folder ~= ""

  if not has_folder and not has_watch and #entries == 0 then
    return "setup", {
      buttons = {
        {
          title = "Choose Watch Folder",
          icon = "search",
          tip = "Select the folder containing incoming .torrent files",
          pressed = function()
            pick_watch_folder(function()
              if not rt.prefs.download_folder then
                pick_download_folder()
              end
            end)
          end,
        },
        {
          title = "Choose Destination Folder",
          icon = "folder",
          tip = "Select where downloaded files will be saved",
          pressed = function()
            pick_download_folder()
          end,
        },
      },
      blocks = {
        {
          id = "setup_empty",
          kind = "empty",
          icon = "folder",
          title = "Set Up Your Torrent Folders",
          text = "Point one folder for incoming .torrent files to watch automatically, and a destination folder where downloaded videos will be saved.",
          button = {
            title = "Choose .torrent Watch Folder",
            icon = "folder",
            pressed = function()
              pick_watch_folder(function()
                if not rt.prefs.download_folder then
                  pick_download_folder()
                end
              end)
            end,
          },
        },
      },
    }
  end

  local counts = count_filters(entries)
  rt.main_fingerprint = make_main_fingerprint(entries, rt.filter)

  return "main", {
    buttons = {
      {
        title = "Open .torrent file…",
        icon = "plus",
        tip = "Pick a local .torrent file to download",
        pressed = pick_torrent_file,
      },
      {
        title = "Refresh",
        icon = "refresh",
        tip = "Refresh torrent status",
        pressed = function()
          local latest = fetch_torrents()
          rt.main_fingerprint = nil
          refresh_live_views(latest, true)
          ensure_polling(latest)
        end,
      },
    },
    blocks = {
      { id = "folder_heading", kind = "heading", small = true, text = "Folders" },
      build_folder_card_block(),
      build_downloads_heading_block(entries, unrestored),
      build_filter_chips_block(counts),
      build_downloads_list_block(entries),
      { id = "add_heading", kind = "heading", small = true, text = "Add Magnet or URL" },
      build_add_form_block(),
      { id = "prefs_heading", kind = "heading", small = true, text = "Preferences" },
      build_prefs_list_block(),
    },
  }
end

render_main_view = function(reset_stack, live_torrents)
  if not rt.active or not rt.page then
    return
  end
  local torrents = live_torrents or fetch_torrents()
  update_saved_from_live(torrents)
  local mode, spec = build_main_view_spec(torrents)
  rt.main_mode = mode

  if reset_stack or not rt.main_view or not rt.main_view:is_open() then
    rt.detail_view = nil
    rt.detail_torrent_id = nil
    rt.detail_play_warn = nil
    rt.main_view = rt.page:reset(spec)
  else
    rt.main_view:show(spec)
  end
end

-- Detail view builders --------------------------------------------------------

local function build_detail_about_block(info)
  local name = torrent_display_name(info)
  local pct = torrent_percent(info)
  local initializing = (info.state == "initializing")
  local finished = (info.finished == true)
  local size_pair = format_size_pair(info.downloaded, info.total, finished, initializing)
  local state_lbl = torrent_state_label(info)

  local tags = { state_lbl }
  if info.sequential == true and not finished then
    tags[#tags + 1] = "Sequential"
  end
  if not finished and info.state == "live" then
    tags[#tags + 1] = format_speed(info.download_speed) .. " ↓"
  end
  if info.state == "live" then
    tags[#tags + 1] = format_speed(info.upload_speed) .. " ↑"
    tags[#tags + 1] = format_peers(info.peers)
  elseif initializing then
    tags[#tags + 1] = format_peers(info.peers)
  end

  local total_str = safe_number(info.total) > 0 and format_bytes(info.total) or (initializing and "Pending metadata…" or "0 B")
  local hash_str = (type(info.info_hash) == "string" and info.info_hash ~= "") and info.info_hash or "Pending metadata…"
  local folder_str = (type(info.folder) == "string" and info.folder ~= "") and info.folder or (rt.prefs.download_folder or "Unknown")

  local block = {
    id = "detail_about",
    kind = "about",
    wide = true,
    title = name,
    facts = tostring(pct) .. "% · " .. size_pair,
    tags = tags,
    lines = {
      { label = "Status", text = state_lbl },
      { label = "Save folder", text = folder_str },
      { label = "Total size", text = total_str },
      { label = "Downloaded", text = format_bytes(info.downloaded) .. " (" .. tostring(pct) .. "%)" },
      { label = "Speeds", text = format_speed(info.download_speed) .. " ↓ · " .. format_speed(info.upload_speed) .. " ↑ (" .. format_peers(info.peers) .. ")" },
      { label = "Info hash", text = hash_str },
    },
  }
  if info.error and tostring(info.error) ~= "" then
    block.text = "Error: " .. tostring(info.error)
  end
  return block
end

local function build_detail_controls_block(info)
  local paused_or_err = (info.state == "paused" or info.state == "error")
  local folder_str = (type(info.folder) == "string" and info.folder ~= "") and info.folder or (rt.prefs.download_folder or "")
  local items = {
    {
      icon = paused_or_err and "play" or "pause",
      title = paused_or_err and "Resume download" or "Pause download",
      sub = paused_or_err and "Continue transferring pieces with peers" or "Temporarily pause this torrent",
      buttons = {
        {
          title = paused_or_err and "Resume" or "Pause",
          pressed = function()
            if paused_or_err then
              resume_torrent(info)
            else
              pause_torrent(info)
            end
          end,
        },
      },
    },
    {
      icon = "folder",
      title = "Open save folder",
      sub = (folder_str ~= "") and folder_str or "No folder path available",
      buttons = {
        {
          title = "Open Folder",
          disabled = (folder_str == ""),
          pressed = function()
            open_folder_path(folder_str)
          end,
        },
      },
    },
  }
  if type(info.info_hash) == "string" and info.info_hash ~= "" then
    items[#items + 1] = {
      icon = "info",
      title = "Info hash",
      sub = info.info_hash,
      buttons = {
        {
          title = "Copy",
          copy = info.info_hash,
        },
      },
    }
  end
  return {
    id = "detail_controls",
    kind = "list",
    look = "rows",
    label = "Torrent controls",
    items = items,
  }
end

local function build_detail_files_heading(info)
  local files = (type(info.files) == "table") and info.files or {}
  local playable_finished = 0
  for i = 1, #files do
    if files[i].finished and media_kind(files[i].name or files[i].path) ~= nil then
      playable_finished = playable_finished + 1
    end
  end
  local ready_stream = (playable_finished == 0) and find_primary_streamable_file(info, true) or nil

  local block = {
    id = "detail_files_heading",
    kind = "heading",
    text = (#files > 0) and ("Files (" .. tostring(#files) .. ")") or "Files",
  }
  if playable_finished > 0 then
    block.button = {
      title = (playable_finished == 1) and "Play Media" or ("Play All (" .. tostring(playable_finished) .. ")"),
      icon = "play",
      tip = "Play finished media files in ReVLC",
      pressed = function()
        play_all_finished_files(files)
      end,
    }
  elseif ready_stream then
    block.button = {
      title = "Stream now",
      icon = "play",
      tip = "Stream '" .. clean_media_title(ready_stream) .. "' while downloading",
      pressed = function()
        play_torrent_stream(info, ready_stream, false)
      end,
    }
  end
  return block
end

local function build_detail_play_warn_block(info)
  local w = rt.detail_play_warn
  if not w then
    return nil
  end
  return {
    id = "detail_play_warn",
    kind = "note",
    error = true,
    text = "'" .. w.name .. "' is only " .. tostring(w.pct) .. "% downloaded and may stop early or fail to seek.",
    button = {
      title = "Play Anyway",
      icon = "play",
      pressed = function()
        local target = { name = w.name, path = w.path, finished = false }
        rt.detail_play_warn = nil
        if rt.detail_view and rt.detail_view:is_open() then
          rt.detail_view:set("detail_play_warn", nil)
        end
        play_local_file(target, false)
      end,
    },
  }
end

local function build_detail_files_block(info)
  local files = (type(info.files) == "table") and info.files or {}
  if #files == 0 then
    return {
      id = "detail_files",
      kind = "note",
      busy = (info.state == "initializing"),
      text = (info.state == "initializing")
        and "Waiting for torrent metadata to list files…"
        or "No files reported for this torrent yet.",
    }
  end

  local items = {}
  for i = 1, #files do
    local f = files[i]
    local fname = (type(f.name) == "string" and f.name ~= "") and f.name or basename(f.path or ("File " .. tostring(i)))
    local kind = media_kind(fname) or media_kind(f.path)
    local pct = file_percent(f)
    local size_str = format_size_pair(f.downloaded, f.size, f.finished == true, info.state == "initializing")
    local has_path = (type(f.path) == "string" and f.path ~= "")

    local icon = "download"
    if kind == "video" then
      icon = "film"
    elseif kind == "audio" then
      icon = "music"
    elseif f.finished then
      icon = "check"
    end

    local can_stream = has_stream_url(f)
    local ready = (f.ready_to_play == true)
    local sub
    local status_text = nil
    local item_busy = false
    if f.finished then
      sub = "Ready · " .. format_bytes(f.size)
    elseif kind ~= nil and can_stream then
      sub = size_str
      if ready then
        status_text = "Ready to stream · " .. tostring(pct) .. "%"
      else
        status_text = "Buffering initial pieces (" .. tostring(pct) .. "%)…"
        item_busy = is_torrent_active(info)
      end
    else
      sub = tostring(pct) .. "% · " .. size_str
    end

    local buttons = {}
    if kind ~= nil then
      if f.finished then
        buttons[#buttons + 1] = {
          icon = "play",
          title = "Play",
          disabled = not has_path,
          pressed = function()
            rt.detail_play_warn = nil
            play_local_file(f, false)
          end,
        }
        buttons[#buttons + 1] = {
          title = "Queue",
          disabled = not has_path,
          pressed = function()
            play_local_file(f, true)
          end,
        }
      elseif can_stream then
        buttons[#buttons + 1] = {
          icon = "play",
          title = ready and "Stream now" or "Play",
          tip = ready
            and "Stream immediately while downloading"
            or "Start streaming now (may buffer while initial pieces download)",
          pressed = function()
            rt.detail_play_warn = nil
            play_torrent_stream(info, f, false)
          end,
        }
        buttons[#buttons + 1] = {
          title = "Queue",
          tip = "Add stream to queue",
          pressed = function()
            play_torrent_stream(info, f, true)
          end,
        }
      else
        buttons[#buttons + 1] = {
          title = "Play",
          disabled = not has_path,
          pressed = function()
            rt.detail_play_warn = { name = fname, path = f.path, pct = pct }
            render_detail_view(info, true)
          end,
        }
        buttons[#buttons + 1] = {
          title = "Queue",
          disabled = not has_path,
          pressed = function()
            play_local_file(f, true)
          end,
        }
      end
    end

    items[i] = {
      icon = icon,
      title = fname,
      sub = sub,
      status = status_text,
      busy = item_busy,
      ["end"] = f.finished and "100%" or (tostring(pct) .. "%"),
      dim = (not f.finished) and (not ready) and (safe_number(f.downloaded) == 0),
      buttons = buttons,
    }
  end

  return {
    id = "detail_files",
    kind = "list",
    look = "rows",
    label = "Files in torrent",
    items = items,
    open = function(i)
      local f = files[i]
      if not f then
        return
      end
      local fname = (type(f.name) == "string" and f.name ~= "") and f.name or basename(f.path or "")
      local kind = media_kind(fname) or media_kind(f.path)
      if kind ~= nil then
        if f.finished then
          rt.detail_play_warn = nil
          play_local_file(f, false)
        elseif has_stream_url(f) then
          rt.detail_play_warn = nil
          play_torrent_stream(info, f, false)
        else
          rt.detail_play_warn = { name = fname, path = f.path, pct = file_percent(f) }
          render_detail_view(info, true)
        end
      else
        local folder = (type(info.folder) == "string" and info.folder ~= "") and info.folder or rt.prefs.download_folder
        open_folder_path(folder)
      end
    end,
  }
end

local function build_detail_danger_block(info)
  local name = torrent_display_name(info)
  return {
    id = "detail_danger",
    kind = "list",
    look = "rows",
    label = "Remove options",
    items = {
      {
        icon = "trash",
        title = "Remove from list",
        sub = "Stop tracking this torrent in Downloads. Downloaded files stay on disk.",
        buttons = {
          {
            title = "Remove",
            confirm = "Remove '" .. name .. "' from Downloads? Files on disk will be kept.",
            pressed = function()
              remove_torrent(info, false, true)
            end,
          },
        },
      },
      {
        icon = "warning",
        title = "Remove & delete files",
        sub = "Remove this torrent and permanently delete all of its downloaded files from disk.",
        bad = true,
        buttons = {
          {
            title = "Delete Files",
            confirm = "Permanently delete '" .. name .. "' and all downloaded files from disk? This cannot be undone.",
            pressed = function()
              remove_torrent(info, true, true)
            end,
          },
        },
      },
    },
  }
end

local function build_detail_view_spec(info)
  local blocks = {
    build_detail_about_block(info),
    { id = "detail_controls_heading", kind = "heading", small = true, text = "Controls" },
    build_detail_controls_block(info),
    build_detail_files_heading(info),
  }
  local warn = build_detail_play_warn_block(info)
  if warn then
    blocks[#blocks + 1] = warn
  end
  blocks[#blocks + 1] = build_detail_files_block(info)
  blocks[#blocks + 1] = { id = "detail_danger_heading", kind = "heading", small = true, text = "Remove Torrent" }
  blocks[#blocks + 1] = build_detail_danger_block(info)

  return {
    back = "Downloads",
    buttons = {
      {
        title = "Refresh",
        icon = "refresh",
        tip = "Refresh torrent details",
        pressed = function()
          local fresh = fetch_torrent_by_id(info.id)
          if fresh then
            rt.detail_fingerprint = nil
            render_detail_view(fresh, false)
          else
            notify("This torrent is no longer in the list.")
            if rt.page then
              rt.page:back()
            end
          end
        end,
      },
    },
    blocks = blocks,
  }
end

local function detail_controls_key(info)
  return tostring(info.state or "") .. "|" .. tostring(info.info_hash or "") .. "|" .. tostring(info.folder or "")
end

render_detail_view = function(info, full_redraw)
  if not rt.active or not rt.detail_view or not rt.detail_view:is_open() then
    return
  end
  local fp = make_detail_fingerprint(info)
  if not full_redraw and fp == rt.detail_fingerprint then
    return
  end
  rt.detail_fingerprint = fp

  -- Dismiss incomplete-file warning if that file has now finished downloading.
  if rt.detail_play_warn and type(info.files) == "table" then
    for i = 1, #info.files do
      local f = info.files[i]
      if f.path == rt.detail_play_warn.path and f.finished then
        rt.detail_play_warn = nil
        if not full_redraw then
          rt.detail_view:set("detail_play_warn", nil)
        end
        break
      end
    end
  end

  local ctrl_key = detail_controls_key(info)
  if full_redraw then
    rt.detail_controls_key = ctrl_key
    rt.detail_view:show(build_detail_view_spec(info))
    return
  end

  -- Incremental update: never overwrite detail_danger or active detail_play_warn so
  -- open confirmations and warnings stay visible while progress ticks.
  rt.detail_view:set("detail_about", build_detail_about_block(info))
  if ctrl_key ~= rt.detail_controls_key then
    rt.detail_controls_key = ctrl_key
    rt.detail_view:set("detail_controls", build_detail_controls_block(info))
  end
  rt.detail_view:set("detail_files_heading", build_detail_files_heading(info))
  rt.detail_view:set("detail_files", build_detail_files_block(info))
end

open_detail_view = function(id)
  if not rt.active or not rt.page then
    return
  end
  local info = fetch_torrent_by_id(id)
  if not info then
    notify("Torrent not found.", true)
    render_main_view(false)
    return
  end
  rt.detail_torrent_id = info.id
  rt.detail_play_warn = nil
  rt.detail_controls_key = detail_controls_key(info)
  rt.detail_fingerprint = make_detail_fingerprint(info)
  rt.detail_view = rt.page:push(build_detail_view_spec(info))
  ensure_polling()
end

-- Live refresh across main and detail views -----------------------------------

refresh_live_views = function(torrents, force)
  if not rt.active then
    return
  end
  local live = torrents or fetch_torrents()
  update_saved_from_live(live)

  -- Update main view blocks incrementally (leaving add_form, folder_card, prefs untouched)
  if rt.main_view and rt.main_view:is_open() then
    if rt.main_mode == "main" then
      local entries, unrestored = build_entries(live)
      local fp = make_main_fingerprint(entries, rt.filter)
      if force or fp ~= rt.main_fingerprint then
        rt.main_fingerprint = fp
        local counts = count_filters(entries)
        rt.main_view:set("downloads_heading", build_downloads_heading_block(entries, unrestored))
        rt.main_view:set("filter_chips", build_filter_chips_block(counts))
        rt.main_view:set("downloads_list", build_downloads_list_block(entries))
      end
    elseif rt.main_mode == "setup" and #live > 0 then
      render_main_view(false, live)
    end
  end

  -- Update detail view if still open
  if rt.detail_view then
    if not rt.detail_view:is_open() then
      rt.detail_view = nil
      rt.detail_torrent_id = nil
      rt.detail_play_warn = nil
      rt.detail_fingerprint = nil
    elseif rt.detail_torrent_id ~= nil then
      local info = fetch_torrent_by_id(rt.detail_torrent_id)
      if info then
        render_detail_view(info, false)
      else
        rt.detail_view = nil
        rt.detail_torrent_id = nil
        rt.detail_play_warn = nil
        rt.detail_fingerprint = nil
        if rt.page then
          rt.page:back()
        end
      end
    end
  end
end

-- Auto-restore saved torrents on launch ---------------------------------------

local function auto_restore_on_launch()
  if not rt.prefs.auto_resume or not has_torrent_api() then
    return
  end
  if #rt.prefs.saved_torrents == 0 then
    return
  end
  local live = fetch_torrents()
  local unrestored = get_unrestored_saved(live)
  for i = 1, #unrestored do
    local entry = unrestored[i]
    if not entry.paused and not entry.finished then
      restore_saved_entry(entry, true)
    end
  end
end

-- Extension lifecycle hooks ---------------------------------------------------

function activate()
  rt.active = true
  rt.poll_token = rt.poll_token + 1
  rt.poll_scheduled = false
  rt.watch_token = rt.watch_token + 1
  rt.watch_scheduled = false
  rt.watch_pending = {}
  rt.watch_in_flight = {}
  rt.watch_error = nil
  rt.main_view = nil
  rt.main_mode = nil
  rt.detail_view = nil
  rt.detail_torrent_id = nil
  rt.detail_play_warn = nil
  rt.main_fingerprint = nil
  rt.detail_fingerprint = nil
  rt.add_busy = false
  rt.add_error = nil
  rt.filter = FILTER_ALL
  rt.id_to_source = {}

  if not revlc or type(revlc.page) ~= "function" then
    log_warn("ReVLC page API is unavailable; cannot register Downloads page.")
    return
  end

  load_prefs()

  rt.page = revlc.page({
    title = "Downloads",
    icon = "download",
    opened = function()
      if not rt.active then
        return
      end
      local live = fetch_torrents()
      if rt.main_view and rt.main_view:is_open() then
        refresh_live_views(live, true)
      else
        render_main_view(true, live)
      end
      ensure_polling(live)
    end,
  })

  auto_restore_on_launch()
  if rt.prefs.auto_watch and rt.prefs.watch_folder and rt.prefs.download_folder then
    scan_watch_folder(false)
    ensure_watch_loop()
  end
  log_info("Activated Torrent Downloader add-on.")
end

function deactivate()
  rt.active = false
  stop_polling()
  stop_watch_loop()
  rt.watch_pending = {}
  rt.watch_in_flight = {}
  if has_torrent_api() and type(revlc.torrent.pause) == "function" then
    local live = fetch_torrents()
    for i = 1, #live do
      if live[i].state == "live" or live[i].state == "initializing" then
        pcall(revlc.torrent.pause, live[i].id, function() end)
      end
    end
  end
  rt.main_view = nil
  rt.main_mode = nil
  rt.detail_view = nil
  rt.detail_torrent_id = nil
  rt.detail_play_warn = nil
  rt.main_fingerprint = nil
  rt.detail_fingerprint = nil
  rt.add_busy = false
  rt.add_error = nil
  rt.id_to_source = {}

  if rt.page then
    local p = rt.page
    rt.page = nil
    pcall(function()
      p:remove()
    end)
  end
  log_info("Deactivated Torrent Downloader add-on.")
end
