-- Torrent Downloader add-on for ReVLC.
-- Point a folder and download torrent files (magnet links, .torrent URLs,
-- or local .torrent files) directly into ReVLC with live progress and playback.
-- It can also watch a folder and download the .torrent files put there.

function descriptor()
  return {
    title = "Torrent Downloader",
    version = "1.3.0",
    author = "ReVLC",
    shortdesc = "Downloads magnets and .torrent files",
    description = "Downloads magnet links and .torrent files into the folder you choose. You can start watching before they're finished. It can also look for new .torrent files in a folder and download them by itself.",
    capabilities = {},
  }
end

-- Constants -------------------------------------------------------------------

local POLL_INTERVAL = 1.5

-- Seconds until the watch folder is looked at again: usually, when something in
-- it may still be being written, and when a folder can't be opened.
local WATCH_INTERVAL = 5
local WATCH_SOON = 2
local WATCH_LOST = 15
-- Past this many names, those of files that are gone are forgotten.
local WATCH_NAMES = 1000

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
  folders_key = nil,

  filter = FILTER_ALL,
  add_busy = false,
  add_error = nil,

  poll_token = 0,
  poll_scheduled = false,

  -- What's known of the watch folder since it was last started. See start_watching().
  watch = nil,

  -- Maps live torrent id -> original source string
  id_to_source = {},
  -- Live torrent id -> its error, once that's in the log
  logged_errors = {},
  -- Info hash -> the files that are left of a finished download that isn't
  -- running, or false. Looked up again when the page opens.
  kept_files = {},
  -- Persisted settings and saved torrent sources
  prefs = {
    download_folder = nil,
    watch_folder = nil,
    -- The .torrent files in it that were dealt with: name -> size and date,
    -- after a "!" if it couldn't be downloaded. nil until it was looked at once.
    watch_seen = nil,
    auto_add_library = false,
    auto_resume = true,
    sequential = true,
    library_folders = {},
    saved_torrents = {},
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

-- Says `text` to the user, and why it happened only in the log.
local function notify_problem(text, why)
  log_warn(text .. " (" .. tostring(why or "no reason given") .. ")")
  notify(text, true)
end

-- What ReVLC says about a problem, if that's meant to be read: a whole
-- sentence. Otherwise it's one for the log.
local function own_words(why)
  why = tostring(why or "")
  return string.find(why, "^%u.*%.$") and why or nil
end

-- What to tell the user when a download couldn't be added.
local function add_problem(source, why)
  if own_words(why) then
    return own_words(why)
  end
  local lower = string.lower(tostring(why or ""))
  local function about(words)
    return string.find(lower, words, 1, true) ~= nil
  end
  if about("timed out") then
    return "Nobody who has these files answered. Check that you're online, or try again later."
  elseif about("read torrent file") then
    return "That .torrent file can't be opened. Check that it's still there."
  elseif about("create download folder") or about("create torrent folder") or about("download path collides") then
    return "Nothing can be saved in your download folder. Check that it's still there, or choose another one."
  elseif about("torrent session") or about("stream server") or about("engine is not available") or about("is quitting") then
    return "Downloads couldn't be started. Close ReVLC, open it again and try once more."
  elseif string.find(string.lower(source), "^magnet:") then
    return "That magnet link didn't work. Copy it again, or try another one."
  elseif string.find(string.lower(source), "^https?://") then
    return "There's no .torrent file at that address, or it can't be reached. Check the address and that you're online."
  end
  return "That .torrent file couldn't be used. It may be damaged, so download it again."
end

local STOPPED_TEXT = "It stopped because of a problem. Check that the disk isn't full and its folder is still there, then choose Resume."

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
    return "New download"
  end
  return "New download"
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
    return "Stopped"
  end
  if info.finished then
    return "Finished"
  end
  if info.state == "paused" then
    return "Paused"
  end
  if info.state == "initializing" then
    return "Starting"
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

-- Uploading to others what it has finished.
local function is_torrent_shared(info)
  return info.finished == true and info.state == "live"
end

local function is_torrent_paused(info)
  return info.state == "error" or (info.state == "paused" and not info.finished)
end

local function validate_source(raw)
  local s = trim(raw)
  if s == "" then
    return nil, "Paste a link first."
  end
  local lower = string.lower(s)

  -- Magnet URI validation
  if string.sub(lower, 1, 7) == "magnet:" then
    if string.sub(lower, 1, 8) ~= "magnet:?" then
      return nil, "That magnet link isn't complete. Copy it again."
    end
    local btih = string.match(lower, "[%?&]xt=urn:btih:([%w]+)")
    local btmh = string.match(lower, "[%?&]xt=urn:btmh:([%w]+)")
    if btih then
      local len = string.len(btih)
      if len ~= 40 and len ~= 32 then
        return nil, "That magnet link isn't complete. Copy it again."
      end
      return s, nil
    end
    if btmh and string.len(btmh) >= 32 then
      return s, nil
    end
    return nil, "That magnet link isn't complete. Copy it again."
  end

  -- HTTP(S) URL validation
  if string.sub(lower, 1, 7) == "http://" or string.sub(lower, 1, 8) == "https://" then
    if string.find(s, "%s") then
      return nil, "An address can't have spaces in it. Copy it again."
    end
    local host = string.match(lower, "^https?://(%[[%x:%.]+%])") or string.match(lower, "^https?://([^/%?#:%[%]]+)")
    if not host then
      return nil, "That address isn't complete. Copy it again."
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
    return nil, "For a file on this computer, choose Open .torrent file…"
  end

  return nil, "That isn't a magnet link or the address of a .torrent file."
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

-- Says in the list of add-ons that the download folder is still to be chosen.
local function update_setup()
  if revlc and revlc.setup then
    revlc.setup(not rt.prefs.download_folder and "choose where your downloads go" or nil)
  end
end

local function persist_prefs()
  update_setup()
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
        own_folder = entry.own_folder,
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

  local payload = {
    download_folder = rt.prefs.download_folder or "",
    watch_folder = rt.prefs.watch_folder,
    watch_seen = rt.prefs.watch_seen,
    auto_add_library = rt.prefs.auto_add_library == true,
    auto_resume = rt.prefs.auto_resume == true,
    sequential = rt.prefs.sequential == true,
    library_folders = lib_list,
    saved_torrents = saved_list,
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
  if type(data.download_folder) == "string" and trim(data.download_folder) ~= "" then
    rt.prefs.download_folder = data.download_folder
  else
    rt.prefs.download_folder = nil
  end
  rt.prefs.watch_folder = nil
  rt.prefs.watch_seen = nil
  if type(data.watch_folder) == "string" and trim(data.watch_folder) ~= "" then
    rt.prefs.watch_folder = data.watch_folder
    if type(data.watch_seen) == "table" then
      rt.prefs.watch_seen = data.watch_seen
    end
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
          -- The folder made for it in `folder`.
          own_folder = type(item.own_folder) == "string" and item.own_folder ~= "" and item.own_folder or nil,
          paused = item.paused == true,
          finished = item.finished == true,
        }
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
  local idx = find_saved_index(source, hash)
  -- One that finished before has its files looked over first.
  local finished = info ~= nil
    and (info.finished == true or (info.state == "initializing" and idx ~= nil and rt.prefs.saved_torrents[idx].finished))
  local entry = {
    source = source,
    folder = folder or rt.prefs.download_folder or (info and info.folder) or "",
    name = name,
    info_hash = hash,
    own_folder = info and type(info.folder) == "string" and info.folder ~= "" and info.folder or nil,
    paused = false,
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
    entry.own_folder = entry.own_folder or prev.own_folder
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
      if type(t.folder) == "string" and t.folder ~= "" and e.own_folder ~= t.folder then
        e.own_folder = t.folder
        dirty = true
      end
      -- Not whether it's paused: turning the add-on off pauses everything, and
      -- `paused` is what the user chose.
      local now_finished = (t.finished == true)
      if e.finished ~= now_finished and t.state ~= "initializing" then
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
  for i = 1, #list do
    local id, why = tostring(list[i].id), tostring(list[i].error or "")
    if why ~= "" and rt.logged_errors[id] ~= why then
      rt.logged_errors[id] = why
      log_warn("'" .. tostring(list[i].name) .. "' stopped: " .. why)
    end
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
    if tostring(all[i].id) == key or all[i].info_hash == key then
      return all[i]
    end
  end
  return nil
end

-- A finished download that isn't running, as it was when it was, without
-- starting it for that. nil if its files aren't there any more.
local function kept_info(saved)
  local hash = saved.info_hash
  if not saved.finished or not saved.own_folder or hash == "" or not has_torrent_api() or type(revlc.torrent.files) ~= "function" then
    return nil
  end
  local files = rt.kept_files[hash]
  if files == nil then
    local ok, there = pcall(revlc.torrent.files, hash, saved.own_folder)
    files = ok and type(there) == "table" and #there > 0 and there or false
    rt.kept_files[hash] = files
  end
  if not files then
    return nil
  end
  local info = { saved = saved, info_hash = hash, name = saved.name, folder = saved.own_folder, state = "off", finished = true, files = {}, total = 0 }
  for i = 1, #files do
    local f = files[i]
    info.files[i] = { index = i - 1, name = f.name, path = f.path, size = f.size, downloaded = f.size, finished = true }
    info.total = info.total + safe_number(f.size)
  end
  info.downloaded = info.total
  return info
end

-- What a download goes by while the page shows it, running or not.
local function download_key(info)
  return type(info.info_hash) == "string" and info.info_hash ~= "" and info.info_hash or info.id
end

local function fetch_download(key)
  local info = fetch_torrent_by_id(key)
  if info then
    return info
  end
  local idx = find_saved_index(nil, key)
  return idx and kept_info(rt.prefs.saved_torrents[idx]) or nil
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
  if info.finished then
    return 4
  end
  if info.state == "paused" then
    return 3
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
    entries[#entries + 1] = { info = sorted[i] }
    rt.kept_files[tostring(sorted[i].info_hash)] = nil
  end
  local saved = get_unrestored_saved(live_torrents)
  local unrestored = {}
  for i = 1, #saved do
    local info = kept_info(saved[i])
    entries[#entries + 1] = info and { info = info } or { saved = saved[i] }
    if not saved[i].finished then
      unrestored[#unrestored + 1] = saved[i]
    end
  end
  return entries, unrestored
end

local function entry_matches_filter(entry, filter)
  if filter == FILTER_ALL then
    return true
  end
  if not entry.info then
    return filter == (entry.saved.finished and FILTER_COMPLETED or FILTER_PAUSED)
  end
  local info = entry.info
  if filter == FILTER_ACTIVE then
    return is_torrent_active(info)
  end
  if filter == FILTER_COMPLETED then
    return info.finished == true
  end
  if filter == FILTER_PAUSED then
    return is_torrent_paused(info)
  end
  return true
end

local function count_filters(entries)
  local counts = { 0, 0, 0, 0 }
  counts[FILTER_ALL] = #entries
  for i = 1, #entries do
    local e = entries[i]
    if not e.info then
      local kind = e.saved.finished and FILTER_COMPLETED or FILTER_PAUSED
      counts[kind] = counts[kind] + 1
    else
      local info = e.info
      if is_torrent_active(info) then
        counts[FILTER_ACTIVE] = counts[FILTER_ACTIVE] + 1
      end
      if info.finished == true then
        counts[FILTER_COMPLETED] = counts[FILTER_COMPLETED] + 1
      end
      if is_torrent_paused(info) then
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
    if e.info then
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
        tostring(download_key(t) or ""),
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
      parts[#parts + 1] = "S|" .. tostring(s.source or "") .. "|" .. tostring(s.name or "") .. "|" .. tostring(s.finished)
    end
  end
  return table.concat(parts, ";")
end

local function make_detail_fingerprint(info)
  local files = (type(info.files) == "table") and info.files or {}
  local parts = {
    tostring(download_key(info) or ""),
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
local show_folders
local start_watching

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

-- Whether something about them changes by itself.
local function has_any_active(torrents)
  for i = 1, #torrents do
    if is_torrent_active(torrents[i]) or is_torrent_shared(torrents[i]) then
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
    notify("This needs a newer version of ReVLC.", true)
    return
  end
  local ok, err = revlc.open_path(path)
  if not ok then
    notify_problem("That folder can't be opened. Check that it's still there.", err)
  end
end

local function add_folder_to_library(path, silent_success)
  if type(path) ~= "string" or trim(path) == "" then
    notify("Choose a download folder first.", true)
    return false
  end
  if not revlc or type(revlc.add_library_folder) ~= "function" then
    notify("This needs a newer version of ReVLC.", true)
    return false
  end
  local ok, err = revlc.add_library_folder(path)
  if not ok then
    notify_problem("The folder couldn't be added to your library. Check that it's still there.", err)
    return false
  end
  mark_folder_in_library(path)
  persist_prefs()
  if not silent_success then
    notify("Added '" .. basename(path) .. "' to your library.")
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
    notify("This file can't be played yet. Try again in a moment.", true)
    return
  end
  local fn = queue_only and (revlc and revlc.queue) or (revlc and revlc.play)
  if type(fn) ~= "function" then
    notify("This needs a newer version of ReVLC.", true)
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
    notify_problem("'" .. title .. "' couldn't be " .. (queue_only and "added to the queue" or "played") .. ". Try again in a moment.", err)
    return
  end
  if queue_only then
    notify("Added '" .. title .. "' to the queue.")
  else
    notify("Playing '" .. title .. "'.")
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
    if kind ~= nil and (f.finished or has_stream_url(f)) and (not ready_only or f.finished or f.ready_to_play == true) then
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
    notify("This file can't be played yet. Try again in a moment.", true)
    return
  end
  if not vlc or not vlc.playlist or not vlc.strings or type(vlc.strings.make_uri) ~= "function" then
    notify("This needs a newer version of ReVLC.", true)
    return
  end
  local uri = vlc.strings.make_uri(file.path)
  if not uri or uri == "" then
    notify("This file can't be played.", true)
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
    notify_problem("'" .. display .. "' couldn't be " .. (queue_only and "added to the queue" or "played") .. ". Check that the file is still there.", err)
    return
  end
  if queue_only then
    if not file.finished then
      notify("Added '" .. display .. "' to the queue. Only " .. tostring(file_percent(file)) .. "% of it is downloaded, so it may stop early.")
    else
      notify("Added '" .. display .. "' to the queue.")
    end
  else
    notify("Playing '" .. display .. "'.")
  end
end

local function play_all_finished_files(files)
  if not vlc or not vlc.playlist or not vlc.strings or type(vlc.strings.make_uri) ~= "function" then
    notify("This needs a newer version of ReVLC.", true)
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
    notify_problem("The files couldn't be played. Check that they're still there.", err)
    return
  end
  if #items == 1 then
    notify("Playing '" .. items[1].name .. "'.")
  else
    notify("Playing " .. tostring(#items) .. " media files.")
  end
end

-- Torrent actions -------------------------------------------------------------

-- `opts`: `from_form`; `silent`; `said`, for when it's going; `info_hash`, for
-- one saved earlier; and
-- `done(info, err, already)`, which is told instead of the user.
local start_torrent_download
start_torrent_download = function(source, folder, opts)
  opts = opts or {}
  if not has_torrent_api() then
    notify("This needs a newer version of ReVLC.", true)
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
        label = "Magnet link or address of a .torrent file",
        placeholder = "magnet:?… or https://…",
        button = "Adding…",
        busy = true,
        submit = function() end,
      })
    end
  end

  local before = {}
  for _, t in ipairs(fetch_torrents()) do
    before[tostring(t.id)] = true
  end

  revlc.torrent.add({
    source = source,
    folder = target_folder,
    sequential = rt.prefs.sequential == true,
  }, function(info, err)
    if not rt.active then
      return
    end
    if opts.from_form then
      rt.add_busy = false
    end
    if not info then
      local why = tostring(err or "no reason given")
      if opts.done then
        opts.done(nil, why)
      elseif opts.info_hash and not string.find(source, "^magnet:") then
        -- Its .torrent file may have been cleaned up: go on without it.
        log_warn("Failed to restore from '" .. source .. "', trying its magnet link: " .. why)
        if not opts.silent then
          notify("Couldn't resume from the .torrent file, so trying its magnet link instead. This may take a moment.")
        end
        start_torrent_download("magnet:?xt=urn:btih:" .. opts.info_hash, target_folder, { silent = opts.silent, said = opts.said })
      else
        log_warn("Failed to add a download: " .. why)
        if opts.from_form then
          rt.add_error = add_problem(source, why)
          render_main_view(false)
        elseif not opts.silent then
          notify(add_problem(source, why), true)
        end
      end
      return
    end

    if opts.from_form then
      rt.add_error = nil
    end
    -- One that's here already stays as it is, in the folder it's in.
    local already = before[tostring(info.id)] == true
    if not already then
      record_saved_torrent(source, target_folder, info)
    end

    if opts.done then
      opts.done(info, nil, already)
      return
    end
    if already and not opts.silent then
      notify("'" .. torrent_display_name(info) .. "' is already in your downloads.")
    elseif not opts.silent then
      notify(opts.said or "Downloading '" .. torrent_display_name(info) .. "'.")
    end
    local latest = fetch_torrents()
    render_main_view(false, latest)
    ensure_polling(latest)
  end)
end

local function pick_download_folder(after_pick)
  if not revlc or type(revlc.pick_folder) ~= "function" then
    notify("This needs a newer version of ReVLC.", true)
    return
  end
  revlc.pick_folder("Choose download folder", function(path)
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
      notify("Download folder set to '" .. basename(path) .. "' and added to your library.")
    else
      notify("Download folder set to '" .. basename(path) .. "'.")
    end

    if rt.prefs.watch_folder then
      start_watching(nil, rt.watch and rt.watch.old)
    end
    render_main_view(false)
    if type(after_pick) == "function" then
      after_pick(path)
    end
  end)
end

-- Watch folder ----------------------------------------------------------------

local function can_watch()
  return has_torrent_api() and type(revlc.list_dir) == "function" and type(revlc.later) == "function"
end

-- Sorts out what's in the watch folder: gives what's to be downloaded now, and
-- whether to look again soon. A new file waits until it's the same twice, so
-- one that's still being written is left alone.
local function look_through(watch, files)
  local first = rt.prefs.watch_seen == nil
  local seen = rt.prefs.watch_seen or {}
  local pending, found, soon, here = {}, {}, false, {}
  watch.failed = {}
  for _, f in ipairs(files) do
    local name = f.name
    local mark = string.format("%.0f:%.0f", safe_number(f.size), safe_number(f.modified))
    here[name] = true
    if string.sub(name, 1, 1) == "." or seen[name] == mark then
      -- A hidden file, or nothing new.
    elseif first then
      seen[name] = mark
      watch.old[#watch.old + 1] = name
    elseif seen[name] == "!" .. mark and watch.tried[name] == mark then
      watch.failed[#watch.failed + 1] = name
    elseif safe_number(f.size) > 0 then
      pending[name] = mark
      if watch.pending[name] == mark then
        found[#found + 1] = { name = name, path = f.path, mark = mark }
      else
        soon = true
      end
    end
  end
  watch.pending = pending
  for i = #watch.old, 1, -1 do
    if not here[watch.old[i]] then
      table.remove(watch.old, i)
    end
  end

  local names = 0
  for _ in pairs(seen) do
    names = names + 1
  end
  if names > WATCH_NAMES and #files > 0 then
    for name in pairs(seen) do
      if not here[name] then
        seen[name] = nil
      end
    end
  end
  if first then
    rt.prefs.watch_seen = seen
    persist_prefs()
  end
  return found, soon
end

-- Says once what came of the new files, however many there were.
local function tell_watched(started, already, failed)
  local said = {}
  if #started == 1 then
    said[1] = "Downloading '" .. started[1] .. "'."
  elseif #started > 1 then
    said[1] = "Downloading " .. tostring(#started) .. " new torrents."
  end
  if #already == 1 then
    said[#said + 1] = "'" .. already[1] .. "' is already in your downloads."
  elseif #already > 1 then
    said[#said + 1] = tostring(#already) .. " torrents are already in your downloads."
  end
  if #failed == 1 then
    said[#said + 1] = "'" .. failed[1] .. "' couldn't be downloaded. It may be damaged."
  elseif #failed > 1 then
    said[#said + 1] = tostring(#failed) .. " .torrent files couldn't be downloaded. They may be damaged."
  end
  if #said > 0 then
    notify(table.concat(said, " "), #failed > 0)
  end
end

-- Downloads the `found` files one after the other, then calls `finished()`.
local function download_found(watch, found, finished)
  local started, already, failed = {}, {}, {}
  local function step(i)
    local f = found[i]
    if not f then
      if #started > 0 or #already > 0 then
        local latest = fetch_torrents()
        render_main_view(false, latest)
        ensure_polling(latest)
      end
      tell_watched(started, already, failed)
      finished()
      return
    end
    local function dealt_with(mark)
      rt.prefs.watch_seen[f.name] = mark
      persist_prefs()
      step(i + 1)
    end
    start_torrent_download(f.path, rt.prefs.download_folder, { done = function(info, err, known)
      if rt.watch ~= watch then
        if info then
          render_main_view(false)
        end
        return
      end
      if info then
        watch.no_downloads = false
        local list = known and already or started
        list[#list + 1] = torrent_display_name(info)
        dealt_with(f.mark)
        return
      end
      if not watch.no_downloads then
        log_warn("Failed to download '" .. f.path .. "' from the watch folder: " .. err)
      end
      -- With the download folder gone, the file isn't to blame: it waits.
      revlc.list_dir({ path = rt.prefs.download_folder, extensions = { "torrent" } }, function(ok)
        if not rt.active or rt.watch ~= watch then
          return
        end
        if not ok then
          watch.no_downloads = true
          step(#found + 1)
          return
        end
        watch.no_downloads = false
        -- It's tried again when ReVLC next starts, without another message.
        if rt.prefs.watch_seen[f.name] ~= "!" .. f.mark then
          failed[#failed + 1] = f.name
        end
        watch.tried[f.name] = f.mark
        watch.failed[#watch.failed + 1] = f.name
        dealt_with("!" .. f.mark)
      end)
    end })
  end
  step(1)
end

local function look_in_watch_folder(watch)
  local function again(seconds)
    show_folders()
    revlc.later(seconds, function()
      if rt.active and rt.watch == watch then
        look_in_watch_folder(watch)
      end
    end)
  end
  revlc.list_dir({ path = rt.prefs.watch_folder, extensions = { "torrent" } }, function(files, why)
    if not rt.active or rt.watch ~= watch then
      return
    end
    if not files then
      if not watch.lost then
        log_warn("Can't open the watch folder: " .. tostring(why))
      end
      watch.lost = true
      again(WATCH_LOST)
      return
    end
    watch.lost = false
    local found, soon = look_through(watch, files)
    if #found == 0 then
      watch.no_downloads = false
    end
    download_found(watch, found, function()
      again(watch.no_downloads and WATCH_LOST or soon and WATCH_SOON or WATCH_INTERVAL)
    end)
  end)
end

-- Starts looking for new files, from the beginning: what was still going on for
-- an earlier start sees that `rt.watch` is another, and ends. `pending` are
-- files to download without waiting, `old` those that were there from before.
start_watching = function(pending, old)
  rt.watch = nil
  if not rt.prefs.watch_folder or not rt.prefs.download_folder or not can_watch() then
    return
  end
  rt.watch = {
    pending = pending or {}, -- name -> size and date when last looked at
    tried = {}, -- the same, of those that failed since this start
    failed = {}, -- names of those in the folder now that failed
    old = old or {}, -- names of those that were there when it was chosen
    lost = false, -- whether the folder can't be opened
    no_downloads = false, -- whether the download folder can't be
  }
  look_in_watch_folder(rt.watch)
end

local function pick_watch_folder()
  if type(rt.prefs.download_folder) ~= "string" then
    pick_download_folder(pick_watch_folder)
    return
  end
  revlc.pick_folder("Choose a folder to watch for .torrent files", function(path)
    if not rt.active or type(path) ~= "string" or trim(path) == "" or path == rt.prefs.watch_folder then
      return
    end
    rt.prefs.watch_folder = path
    rt.prefs.watch_seen = nil
    persist_prefs()
    start_watching()
    notify("Watching '" .. basename(path) .. "' for new .torrent files.")
    show_folders()
  end)
end

local function stop_watching()
  rt.prefs.watch_folder = nil
  rt.prefs.watch_seen = nil
  rt.watch = nil
  persist_prefs()
  show_folders()
end

local function download_old_ones()
  local pending = {}
  for _, name in ipairs(rt.watch and rt.watch.old or {}) do
    pending[name] = rt.prefs.watch_seen[name]
    rt.prefs.watch_seen[name] = nil
  end
  persist_prefs()
  start_watching(pending)
  show_folders()
end

local function pick_torrent_file()
  if not has_torrent_api() then
    notify("This needs a newer version of ReVLC.", true)
    return
  end
  if not revlc or type(revlc.pick_file) ~= "function" then
    notify("This needs a newer version of ReVLC.", true)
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
    notify("This needs a newer version of ReVLC.", true)
    return
  end
  revlc.torrent.pause(info.id, function(ok, err)
    if not rt.active then
      return
    end
    if not ok then
      notify_problem(own_words(err) or "It couldn't be paused. Try again in a moment.", err)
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

local function remove_torrent(info, delete_files, from_detail)
  if not has_torrent_api() or type(revlc.torrent.remove) ~= "function" then
    notify("This needs a newer version of ReVLC.", true)
    return
  end
  local name = torrent_display_name(info)
  local id_key = tostring(info.id)
  local mapped_source = rt.id_to_source[id_key]
  local hash = info.info_hash

  local function removed(ok, err)
    if not rt.active then
      return
    end
    rt.kept_files = {}
    if not ok then
      notify_problem(own_words(err) or "It couldn't be removed. Try again in a moment.", err)
      refresh_live_views(nil, true)
      return
    end
    rt.id_to_source[id_key] = nil
    remove_saved_torrent(mapped_source, hash)

    if delete_files then
      notify("Deleted '" .. name .. "' and its files.")
    else
      notify("Removed '" .. name .. "'.")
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
  end

  if not info.saved then
    revlc.torrent.remove(info.id, delete_files == true, removed)
  elseif delete_files then
    revlc.torrent.delete_files(hash, info.folder, removed)
  else
    removed(true)
  end
end

local function restore_saved_entry(entry, silent, said)
  local info_hash = entry.info_hash ~= "" and entry.info_hash or nil
  local folder = (type(entry.folder) == "string" and entry.folder ~= "") and entry.folder or rt.prefs.download_folder
  if type(folder) ~= "string" or trim(folder) == "" then
    if not silent then
      pick_download_folder(function(picked)
        start_torrent_download(entry.source, picked, { silent = silent, said = said, info_hash = info_hash })
      end)
    end
    return
  end
  start_torrent_download(entry.source, folder, { silent = silent, said = said, info_hash = info_hash })
end

local function resume_torrent(info)
  if info.saved then
    restore_saved_entry(info.saved, false, "Sharing '" .. torrent_display_name(info) .. "' again.")
    return
  end
  if not has_torrent_api() or type(revlc.torrent.resume) ~= "function" then
    notify("This needs a newer version of ReVLC.", true)
    return
  end
  revlc.torrent.resume(info.id, function(ok, err)
    if not rt.active then
      return
    end
    if not ok then
      notify_problem(own_words(err) or "It couldn't go on. Check that its folder is still there and the disk isn't full, then try again.", err)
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
    notify("Going on with 1 download.")
  else
    notify("Going on with " .. tostring(#unrestored) .. " downloads.")
  end
end

-- Main view block builders ----------------------------------------------------

local function build_add_form_block()
  local block = {
    id = "add_form",
    kind = "form",
    label = "Magnet link or address of a .torrent file",
    placeholder = "magnet:?… or https://…",
    button = rt.add_busy and "Adding…" or "Download",
    busy = rt.add_busy,
    submit = on_submit_source,
  }
  if rt.add_error and rt.add_error ~= "" then
    block.error = rt.add_error
  end
  return block
end

local function build_watch_folder_item()
  local folder = rt.prefs.watch_folder
  if not folder then
    return {
      icon = "search",
      title = "Watch folder",
      sub = "New .torrent files you put there download by themselves",
      buttons = { { title = "Choose folder", tip = "Choose a folder to watch for .torrent files", pressed = pick_watch_folder } },
    }
  end
  local item = {
    icon = "search",
    title = "Watch folder",
    sub = folder,
    buttons = {
      {
        icon = "folder",
        title = "Open folder",
        tip = "Open the watch folder",
        pressed = function()
          open_folder_path(folder)
        end,
      },
      { title = "Change", tip = "Choose another folder to watch", pressed = pick_watch_folder },
      { title = "Stop", tip = "Stop watching this folder", pressed = stop_watching },
    },
  }
  local watch = rt.watch
  if not watch then
    return item
  end
  if watch.lost then
    item.status = "This folder can't be opened right now. ReVLC keeps trying."
    item.bad = true
  elseif #watch.failed > 0 then
    item.status = (#watch.failed == 1)
      and ("'" .. watch.failed[1] .. "' couldn't be downloaded. It may be damaged.")
      or (tostring(#watch.failed) .. " .torrent files couldn't be downloaded. They may be damaged.")
    item.bad = true
  elseif #watch.old > 0 then
    item.status = (#watch.old == 1) and "1 .torrent file was already there."
      or (tostring(#watch.old) .. " .torrent files were already there.")
  end
  if #watch.old > 0 and not watch.lost then
    table.insert(item.buttons, 1, {
      title = (#watch.old == 1) and "Download it" or "Download them",
      tip = "Download what was already there",
      pressed = download_old_ones,
    })
  end
  return item
end

local function build_folder_card_block()
  local folder = rt.prefs.download_folder
  local has_folder = type(folder) == "string" and folder ~= ""
  local buttons = {}
  if has_folder then
    buttons[1] = {
      icon = "folder",
      title = "Open folder",
      tip = "Open the download folder",
      pressed = function()
        open_folder_path(folder)
      end,
    }
  end
  buttons[#buttons + 1] = {
    title = has_folder and "Change" or "Choose folder",
    tip = "Choose where downloads go",
    pressed = function()
      pick_download_folder()
    end,
  }

  local item = {
    icon = "folder",
    title = "Download folder",
    sub = has_folder and folder or "Choose where your downloads go",
    buttons = buttons,
  }
  if has_folder and is_folder_in_library(folder) then
    item["end"] = "In your library"
  end
  if rt.watch and rt.watch.no_downloads then
    item.status = "This folder can't be opened right now. New downloads wait until it can."
    item.bad = true
  end

  return {
    id = "folder_card",
    kind = "list",
    look = "rows",
    label = "Folders",
    items = can_watch() and { item, build_watch_folder_item() } or { item },
  }
end

-- What the folders' rows say that can change by itself.
local function folders_key()
  local w = rt.watch
  if not w then
    return tostring(rt.prefs.watch_folder)
  end
  return table.concat({ rt.prefs.watch_folder, tostring(w.lost), tostring(w.no_downloads), tostring(#w.old), table.concat(w.failed, "|") }, "|")
end

show_folders = function()
  if rt.main_view and rt.main_view:is_open() and rt.main_mode == "main" and folders_key() ~= rt.folders_key then
    rt.folders_key = folders_key()
    rt.main_view:set("folder_card", build_folder_card_block())
  end
end

local function build_downloads_heading_block(entries, unrestored)
  local active_count = 0
  local total_down_speed = 0
  for i = 1, #entries do
    if entries[i].info then
      local t = entries[i].info
      if is_torrent_active(t) then
        active_count = active_count + 1
        total_down_speed = total_down_speed + safe_number(t.download_speed)
      end
    end
  end

  local title = "Your downloads"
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
      title = "Resume all saved (" .. tostring(#unrestored) .. ")",
      icon = "play",
      tip = "Go on with the downloads from last time",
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
      label("Downloading", counts[FILTER_ACTIVE]),
      label("Finished", counts[FILTER_COMPLETED]),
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
  local shared = is_torrent_shared(info)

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
    sub_parts[#sub_parts + 1] = "Finding out what's in it…"
    sub_parts[#sub_parts + 1] = format_peers(info.peers)
  elseif finished and not is_err then
    sub_parts[#sub_parts + 1] = "Finished"
    sub_parts[#sub_parts + 1] = size_str
    if shared then
      sub_parts[#sub_parts + 1] = "Sharing"
    end
    if shared and safe_number(info.upload_speed) > 0 then
      sub_parts[#sub_parts + 1] = format_speed(info.upload_speed) .. " ↑"
      sub_parts[#sub_parts + 1] = format_peers(info.peers)
    end
  elseif paused or is_err then
    sub_parts[#sub_parts + 1] = paused and "Paused" or "Stopped"
    sub_parts[#sub_parts + 1] = size_str
  else
    sub_parts[#sub_parts + 1] = size_str
    sub_parts[#sub_parts + 1] = format_speed(info.download_speed) .. " ↓ · " .. format_speed(info.upload_speed) .. " ↑"
    sub_parts[#sub_parts + 1] = format_peers(info.peers)
  end

  local status_text = ""
  if is_err then
    status_text = STOPPED_TEXT
  end

  local end_text = tostring(pct) .. "%"
  if finished or initializing then
    end_text = ""
  end

  local target_folder = (type(info.folder) == "string" and info.folder ~= "") and info.folder or rt.prefs.download_folder

  local buttons = {}
  local ready_media = find_primary_streamable_file(info, true)
  if ready_media then
    buttons[#buttons + 1] = {
      icon = "play",
      title = finished and "Play" or "Stream",
      tip = finished and "Play" or "Play it while it downloads",
      pressed = function()
        if finished then
          play_local_file(ready_media, false)
        else
          play_torrent_stream(info, ready_media, false)
        end
      end,
    }
  end

  if finished and not is_err then
    buttons[#buttons + 1] = {
      icon = shared and "pause" or "sync",
      title = shared and "Stop sharing" or "Share again",
      tip = shared and "Stop sharing" or "Share again",
      pressed = function()
        if shared then
          pause_torrent(info)
        else
          resume_torrent(info)
        end
      end,
    }
  elseif paused or is_err then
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
    tip = "Files and details",
    pressed = function()
      open_detail_view(download_key(info))
    end,
  }

  buttons[#buttons + 1] = {
    icon = "folder",
    title = "Open folder",
    tip = "Open its folder",
    pressed = function()
      open_folder_path(target_folder)
    end,
  }

  buttons[#buttons + 1] = {
    icon = "trash",
    title = "Remove",
    tip = "Remove from the list",
    confirm = "Remove '" .. name .. "' from the list? Its files stay on your disk.",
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
    dim = paused and not finished,
    ["end"] = end_text,
    buttons = buttons,
  }
end

local function build_saved_torrent_item(saved)
  local name = (type(saved.name) == "string" and saved.name ~= "") and saved.name
    or ((type(saved.info_hash) == "string" and saved.info_hash ~= "") and ("Torrent " .. short_hash(saved.info_hash)) or "Saved torrent")
  local folder = (type(saved.folder) == "string" and saved.folder ~= "") and saved.folder or (rt.prefs.download_folder or "")
  local state = saved.finished and "Finished" or "Paused"
  local sub = (folder ~= "") and (state .. " · " .. folder) or state
  if saved.finished and saved.own_folder then
    sub = "Finished · Its files were moved or deleted"
  end

  local item = {
    icon = saved.finished and "check" or "pause",
    title = name,
    sub = sub,
    dim = not saved.finished,
    buttons = {
      {
        icon = "folder",
        title = "Open folder",
        tip = "Open the download folder",
        pressed = function()
          open_folder_path(folder)
        end,
      },
      {
        icon = "trash",
        title = "Remove",
        tip = "Remove from the list",
        confirm = "Remove '" .. name .. "' from the list? Its files stay on your disk.",
        pressed = function()
          remove_saved_torrent(saved.source, saved.info_hash)
          notify("Removed '" .. name .. "'.")
          render_main_view(false)
        end,
      },
    },
  }
  if not saved.finished then
    table.insert(item.buttons, 1, {
      icon = "play",
      title = "Resume",
      tip = "Go on downloading it",
      pressed = function()
        restore_saved_entry(saved, false)
      end,
    })
  end
  return item
end

local function build_downloads_list_block(entries)
  local filtered = {}
  for i = 1, #entries do
    if entry_matches_filter(entries[i], rt.filter) then
      filtered[#filtered + 1] = entries[i]
    end
  end

  if #filtered == 0 then
    local msg = "No downloads yet. Paste a link above, or open a .torrent file."
    if #entries > 0 then
      if rt.filter == FILTER_ACTIVE then
        msg = "Nothing is downloading right now."
      elseif rt.filter == FILTER_COMPLETED then
        msg = "Nothing has finished yet."
      elseif rt.filter == FILTER_PAUSED then
        msg = "Nothing is paused."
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
    if filtered[i].info then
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
      if picked.info then
        open_detail_view(download_key(picked.info))
      elseif picked.saved.finished then
        open_folder_path(picked.saved.folder)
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
    label = "Options",
    items = {
      {
        icon = "play",
        title = "Download in playing order",
        sub = "So you can start watching before it's finished",
        switch = {
          on = rt.prefs.sequential,
          tip = "Download in playing order",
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
        title = "Add the download folder to your library",
        sub = "What you download then shows up there by itself",
        switch = {
          on = rt.prefs.auto_add_library,
          tip = "Add the download folder to your library",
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
        title = "Go on when ReVLC starts",
        sub = "Unfinished downloads resume automatically when ReVLC starts, unless you paused them",
        switch = {
          on = rt.prefs.auto_resume,
          tip = "Go on when ReVLC starts",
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
          title = "Downloads need a newer ReVLC",
          text = "This version can't download torrents. Update ReVLC to use this add-on.",
        },
      },
    }
  end

  local entries, unrestored = build_entries(live_torrents)
  local has_folder = type(rt.prefs.download_folder) == "string" and rt.prefs.download_folder ~= ""

  if not has_folder and #entries == 0 then
    return "setup", {
      blocks = {
        {
          id = "setup_empty",
          kind = "empty",
          icon = "folder",
          title = "Where should downloads go?",
          text = "Choose a folder for them. You can change it later.",
          button = {
            title = "Choose folder",
            icon = "folder",
            pressed = function()
              pick_download_folder()
            end,
          },
        },
      },
    }
  end

  rt.main_fingerprint = make_main_fingerprint(entries, rt.filter)
  rt.folders_key = folders_key()

  local blocks = { build_add_form_block(), build_downloads_heading_block(entries, unrestored) }
  if #entries > 0 then
    blocks[#blocks + 1] = build_filter_chips_block(count_filters(entries))
  end
  blocks[#blocks + 1] = build_downloads_list_block(entries)
  blocks[#blocks + 1] = { id = "folder_heading", kind = "heading", small = true, text = "Folders" }
  blocks[#blocks + 1] = build_folder_card_block()
  blocks[#blocks + 1] = { id = "prefs_heading", kind = "heading", small = true, text = "Options" }
  blocks[#blocks + 1] = build_prefs_list_block()

  return "main", {
    buttons = {
      {
        title = "Open .torrent file…",
        icon = "plus",
        tip = "Download from a .torrent file on this computer",
        pressed = pick_torrent_file,
      },
    },
    blocks = blocks,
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
  if is_torrent_shared(info) then
    tags[#tags + 1] = "Sharing"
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

  local block = {
    id = "detail_about",
    kind = "about",
    wide = true,
    title = name,
    facts = tostring(pct) .. "% · " .. size_pair,
    tags = tags,
  }
  if info.state == "error" then
    block.text = STOPPED_TEXT
  end
  return block
end

-- What can be done with the whole download.
local function build_detail_controls_block(info)
  local name = torrent_display_name(info)
  local paused_or_err = is_torrent_paused(info)
  local folder_str = (type(info.folder) == "string" and info.folder ~= "") and info.folder or (rt.prefs.download_folder or "")
  local items = {}
  if paused_or_err or not info.finished then
    items[1] = {
      icon = paused_or_err and "pause" or "download",
      title = (info.state == "error") and "Stopped" or (paused_or_err and "Paused" or "Downloading"),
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
    }
  else
    local shared = is_torrent_shared(info)
    items[1] = {
      icon = "sync",
      title = shared and "Sharing" or "Not sharing",
      sub = shared and "Others can download it from you" or "",
      buttons = {
        {
          title = shared and "Stop sharing" or "Share again",
          pressed = function()
            if shared then
              pause_torrent(info)
            else
              resume_torrent(info)
            end
          end,
        },
      },
    }
  end
  items[#items + 1] = {
    icon = "folder",
    title = "Its folder",
    sub = folder_str,
    buttons = {
      {
        title = "Open",
        tip = "Open its folder",
        disabled = (folder_str == ""),
        pressed = function()
          open_folder_path(folder_str)
        end,
      },
    },
  }
  items[#items + 1] = {
    icon = "trash",
    title = "Remove it",
    sub = "From the list only, or with its files",
    buttons = {
      {
        title = "Remove",
        confirm = "Remove '" .. name .. "' from the list? Its files stay on your disk.",
        pressed = function()
          remove_torrent(info, false, true)
        end,
      },
      {
        title = "Delete files too",
        confirm = "Delete '" .. name .. "' and everything it downloaded? This can't be undone.",
        pressed = function()
          remove_torrent(info, true, true)
        end,
      },
    },
  }
  return {
    id = "detail_controls",
    kind = "list",
    look = "rows",
    label = "This download",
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
      title = (playable_finished == 1) and "Play" or ("Play all (" .. tostring(playable_finished) .. ")"),
      icon = "play",
      tip = "Play what has finished",
      pressed = function()
        play_all_finished_files(files)
      end,
    }
  elseif ready_stream then
    block.button = {
      title = "Play now",
      icon = "play",
      tip = "Play it while it downloads",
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
    text = "'" .. w.name .. "' is only " .. tostring(w.pct) .. "% downloaded, so it may stop early.",
    button = {
      title = "Play anyway",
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
        and "Finding out what's in it…"
        or "No files yet.",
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
    local item_busy = false
    if f.finished then
      sub = format_bytes(f.size)
    elseif kind ~= nil and can_stream then
      sub = size_str
      if ready then
        sub = size_str .. " · Ready to play"
      else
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
          title = "Add to queue",
          disabled = not has_path,
          pressed = function()
            play_local_file(f, true)
          end,
        }
      elseif can_stream then
        buttons[#buttons + 1] = {
          icon = "play",
          title = "Play",
          tip = ready
            and "Play it while it downloads"
            or "Play it now. It may have to wait for the beginning first.",
          pressed = function()
            rt.detail_play_warn = nil
            play_torrent_stream(info, f, false)
          end,
        }
        buttons[#buttons + 1] = {
          title = "Add to queue",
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
          title = "Add to queue",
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
      busy = item_busy,
      ["end"] = f.finished and "" or (tostring(pct) .. "%"),
      dim = (not f.finished) and (not ready) and (safe_number(f.downloaded) == 0),
      buttons = buttons,
    }
  end

  return {
    id = "detail_files",
    kind = "list",
    look = "rows",
    label = "Files",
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

local function build_detail_view_spec(info)
  local blocks = {
    build_detail_about_block(info),
    build_detail_controls_block(info),
    build_detail_files_heading(info),
  }
  local warn = build_detail_play_warn_block(info)
  if warn then
    blocks[#blocks + 1] = warn
  end
  blocks[#blocks + 1] = build_detail_files_block(info)

  return {
    back = "Downloads",
    blocks = blocks,
  }
end

local function detail_controls_key(info)
  return tostring(info.state or "") .. "|" .. tostring(info.finished == true) .. "|" .. tostring(info.folder or "")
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

  -- Incremental update: the controls only when they changed, so an open question
  -- or warning stays while progress ticks.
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
  local info = fetch_download(id)
  if not info then
    notify("That download isn't in the list any more.", true)
    render_main_view(false)
    return
  end
  rt.detail_torrent_id = download_key(info)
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
        rt.main_view:set("downloads_heading", build_downloads_heading_block(entries, unrestored))
        if #entries > 0 then
          rt.main_view:set("filter_chips", build_filter_chips_block(count_filters(entries)))
        end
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
      local info = fetch_download(rt.detail_torrent_id)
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
  -- Turned off and on again: what was going on is still here, but paused.
  for i = 1, #live do
    local t = live[i]
    local idx = find_saved_index(nil, t.info_hash)
    local entry = idx and rt.prefs.saved_torrents[idx]
    if entry and not entry.paused and not entry.finished and t.state == "paused" and type(revlc.torrent.resume) == "function" then
      revlc.torrent.resume(t.id, function(ok, why)
        if not ok then
          log_warn("Failed to go on with '" .. tostring(t.name) .. "': " .. tostring(why))
        elseif rt.active then
          local latest = fetch_torrents()
          refresh_live_views(latest, true)
          ensure_polling(latest)
        end
      end)
    end
  end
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
  rt.logged_errors = {}
  rt.kept_files = {}

  if not revlc or type(revlc.page) ~= "function" then
    log_warn("ReVLC page API is unavailable; cannot register Downloads page.")
    return
  end

  load_prefs()
  update_setup()

  rt.page = revlc.page({
    title = "Downloads",
    icon = "download",
    opened = function()
      if not rt.active then
        return
      end
      local live = fetch_torrents()
      rt.kept_files = {}
      if rt.main_view and rt.main_view:is_open() then
        refresh_live_views(live, true)
      else
        render_main_view(true, live)
      end
      ensure_polling(live)
    end,
  })

  auto_restore_on_launch()
  start_watching()
  log_info("Activated Torrent Downloader add-on.")
end

function deactivate()
  rt.active = false
  stop_polling()
  rt.watch = nil
  if has_torrent_api() and type(revlc.torrent.pause) == "function" then
    local live = fetch_torrents()
    -- What finished with the page closed isn't gone on with next time.
    update_saved_from_live(live)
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
