--[[
Skip Intro: a VLC extension.

Jumps past the opening of each long item as it starts playing. The number of
seconds, and how long an item must be, are set in its Settings dialog and
saved in the extensions' data folder. Written against VLC 3's extension API.
--]]

function descriptor()
  return {
    title = "Skip Intro",
    version = "1.0",
    author = "ReVLC",
    shortdesc = "Skip the opening of every episode",
    description = "Jumps past the first seconds of each item that is long enough to be an episode or a film, "
      .. "as it starts playing. Choose how many seconds in its Settings dialog.",
    capabilities = { "menu", "input-listener", "playing-listener" }
  }
end

-- `minimum` is in seconds: shorter items (songs, clips) are left alone.
local settings = { seconds = 90, minimum = 600, enabled = true }
-- The item already dealt with, so pausing and resuming doesn't skip again.
local handled = nil
local dialog, seconds_field, minimum_field, enabled_box, status

local function settings_path()
  return vlc.config.userdatadir() .. "/skip_intro.conf"
end

local function load_settings()
  local file = io.open(settings_path(), "r")
  if not file then return end
  for line in file:lines() do
    local key, value = line:match("^(%w+)=(.*)$")
    if key == "seconds" or key == "minimum" then
      settings[key] = tonumber(value) or settings[key]
    elseif key == "enabled" then
      settings.enabled = value == "true"
    end
  end
  file:close()
end

local function save_settings()
  local file, err = io.open(settings_path(), "w")
  if not file then
    vlc.msg.err("Skip Intro could not save its settings: " .. tostring(err))
    return false
  end
  file:write("seconds=", settings.seconds, "\n", "minimum=", settings.minimum, "\n", "enabled=", tostring(settings.enabled), "\n")
  file:close()
  return true
end

local function skip()
  if not settings.enabled or settings.seconds <= 0 then return end
  local item, input = vlc.input.item(), vlc.object.input()
  if not item or not input then return end
  local uri = item:uri()
  if handled == uri then return end
  handled = uri
  -- In microseconds; 0 while not known yet, which counts as long enough.
  local length = vlc.var.get(input, "length") or 0
  if length > 0 and length < settings.minimum * 1000000 then return end
  local target = settings.seconds * 1000000
  if (vlc.var.get(input, "time") or 0) < target and (length == 0 or target < length) then
    vlc.var.set(input, "time", target)
    vlc.osd.message("Skipped the intro (" .. settings.seconds .. " s)")
  end
end

function activate()
  load_settings()
  skip()
end

function deactivate()
  if dialog then dialog:delete() end
end

function input_changed() handled = nil end

-- 2 is "playing".
function playing_changed(status) if status == 2 then skip() end end

local function close_settings()
  if dialog then dialog:delete() end
  dialog = nil
end

function close() close_settings() end

local function save_clicked()
  local seconds, minutes = tonumber(seconds_field:get_text()), tonumber(minimum_field:get_text())
  if not seconds or seconds < 0 or not minutes or minutes < 0 then
    status:set_text("Enter a number of seconds and a number of minutes.")
    return
  end
  settings.seconds = math.floor(seconds)
  settings.minimum = math.floor(minutes * 60)
  settings.enabled = enabled_box:get_checked()
  if save_settings() then status:set_text("Saved.") end
end

local function open_settings()
  if dialog then dialog:show() return end
  dialog = vlc.dialog("Skip Intro")
  dialog:add_label("Skip the first", 1, 1)
  seconds_field = dialog:add_text_input(tostring(settings.seconds), 2, 1)
  dialog:add_label("seconds", 3, 1)
  dialog:add_label("of items longer than", 1, 2)
  minimum_field = dialog:add_text_input(tostring(settings.minimum / 60), 2, 2)
  dialog:add_label("minutes", 3, 2)
  enabled_box = dialog:add_check_box("Skip automatically", settings.enabled, 1, 3, 3, 1)
  status = dialog:add_label("", 1, 4, 3, 1)
  dialog:add_button("Save", save_clicked, 2, 5)
  dialog:add_button("Close", close_settings, 3, 5)
end

function menu()
  return { "Settings…", settings.enabled and "Pause skipping" or "Resume skipping" }
end

function trigger_menu(id)
  if id == 1 then
    open_settings()
  elseif id == 2 then
    settings.enabled = not settings.enabled
    save_settings()
    vlc.osd.message(settings.enabled and "Skip Intro is on" or "Skip Intro is paused")
  end
end
