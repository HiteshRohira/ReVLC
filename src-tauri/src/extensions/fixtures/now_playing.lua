--[[
Now Playing: a VLC extension.

Shows the title (and artist, for music) over the video each time something
new starts, and a Details dialog with everything the player knows about the
item. Written against VLC 3's extension API, so it runs in VLC and ReVLC.
--]]

function descriptor()
  return {
    title = "Now Playing",
    version = "1.0",
    author = "ReVLC",
    shortdesc = "Show what started playing",
    description = "Shows the title, and the artist for music, over the video each time a new item starts. "
      .. "Its menu opens a Details dialog with the item's tags, length and location.",
    capabilities = { "menu", "input-listener", "meta-listener" }
  }
end

local dialog, details = nil, nil
-- What was announced last, so a tag update doesn't announce it twice.
local last = nil

local function headline()
  local item = vlc.input.item()
  if not item then return nil end
  local metas = item:metas() or {}
  local title = metas.title
  if not title or title == "" then title = item:name() or "Unknown" end
  if metas.artist and metas.artist ~= "" then return title .. " — " .. metas.artist end
  return title
end

local function announce()
  local text = headline()
  if text and text ~= last then
    last = text
    vlc.osd.message("▶ " .. text, vlc.osd.channel_register(), "top-left", 3000000)
  end
end

local function length_text(seconds)
  if not seconds or seconds < 0 then return "Unknown" end
  local s = math.floor(seconds)
  local h, m = math.floor(s / 3600), math.floor(s % 3600 / 60)
  if h > 0 then return string.format("%d:%02d:%02d", h, m, s % 60) end
  return string.format("%d:%02d", m, s % 60)
end

local function escape(text)
  return vlc.strings.convert_xml_special_chars(tostring(text))
end

local function details_html()
  local item = vlc.input.item()
  if not item then return "<p>Nothing is playing.</p>" end
  local rows = { "<table>" }
  local function row(name, value)
    if value and value ~= "" then
      rows[#rows + 1] = "<tr><td><b>" .. escape(name) .. "</b></td><td>" .. escape(value) .. "</td></tr>"
    end
  end
  row("Name", item:name())
  row("Length", length_text(item:duration()))
  local metas = item:metas() or {}
  local keys = {}
  for key in pairs(metas) do keys[#keys + 1] = key end
  table.sort(keys)
  for _, key in ipairs(keys) do
    local name = key:gsub("_", " ")
    row(name:sub(1, 1):upper() .. name:sub(2), metas[key])
  end
  row("Location", vlc.strings.decode_uri(item:uri()))
  rows[#rows + 1] = "</table>"
  return table.concat(rows)
end

local function close_details()
  if dialog then dialog:delete() end
  dialog, details = nil, nil
end

local function show_details()
  if dialog then
    details:set_text(details_html())
    dialog:show()
    return
  end
  dialog = vlc.dialog("Now Playing")
  details = dialog:add_html(details_html(), 1, 1, 2, 1)
  dialog:add_button("Refresh", function() details:set_text(details_html()) end, 1, 2)
  dialog:add_button("Close", close_details, 2, 2)
end

function activate() announce() end
function deactivate() close_details() end
function close() close_details() end

function input_changed()
  last = nil
  announce()
  if dialog then details:set_text(details_html()) end
end

function meta_changed() announce() end

function menu() return { "Details…", "Show title again" } end

function trigger_menu(id)
  if id == 1 then
    show_details()
  elseif id == 2 then
    last = nil
    announce()
  end
end
