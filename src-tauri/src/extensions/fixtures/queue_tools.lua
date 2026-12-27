--[[
Queue Tools: a VLC extension.

A dialog that lists the queue, plays the item you pick, adds a URL or a file
path, and sets shuffle and repeat. Written against VLC 3's extension API.
--]]

function descriptor()
  return {
    title = "Queue Tools",
    version = "1.0",
    author = "ReVLC",
    shortdesc = "See and change the queue",
    description = "Opens a dialog listing what is queued. Play any item, add a web address or a file to the end "
      .. "(or play it at once), and set shuffle and repeat.",
    capabilities = { "menu" }
  }
end

local dialog, list, location, summary, loop_box, repeat_box, shuffle_box

local function refresh()
  local queue = vlc.playlist.get("playlist")
  local items = (queue and queue.children) or {}
  local current = vlc.playlist.current()
  list:clear()
  for _, item in ipairs(items) do
    local name = item.name or item.path
    if item.id == current then name = "▶ " .. name end
    list:add_value(name, item.id)
  end
  summary:set_text(#items == 1 and "1 item in the queue" or (#items .. " items in the queue"))
end

local function play_selected()
  for id in pairs(list:get_selection()) do
    vlc.playlist.goto(id)
    refresh()
    return
  end
  summary:set_text("Pick an item in the list first.")
end

local function add(play)
  local text = (location:get_text() or ""):match("^%s*(.-)%s*$")
  if text == "" then
    summary:set_text("Type a web address or a file path first.")
    return
  end
  if play then vlc.playlist.add({ { path = text } }) else vlc.playlist.enqueue({ { path = text } }) end
  location:set_text("")
  refresh()
end

local function apply_modes()
  local playlist = vlc.object.playlist()
  vlc.var.set(playlist, "random", shuffle_box:get_checked())
  vlc.var.set(playlist, "loop", loop_box:get_checked())
  -- Repeating one item and repeating the queue are exclusive.
  vlc.var.set(playlist, "repeat", repeat_box:get_checked() and not loop_box:get_checked())
  repeat_box:set_checked(vlc.var.get(playlist, "repeat"))
  vlc.osd.message("Queue settings applied")
end

local function close_dialog()
  if dialog then dialog:delete() end
  dialog = nil
end

local function open_dialog()
  if dialog then
    refresh()
    dialog:show()
    return
  end
  local playlist = vlc.object.playlist()
  dialog = vlc.dialog("Queue Tools")
  summary = dialog:add_label("", 1, 1, 3, 1)
  list = dialog:add_list(1, 2, 3, 1)
  dialog:add_button("Play selected", play_selected, 1, 3)
  dialog:add_button("Refresh", refresh, 2, 3)
  location = dialog:add_text_input("", 1, 4, 3, 1)
  dialog:add_button("Add to queue", function() add(false) end, 1, 5)
  dialog:add_button("Play now", function() add(true) end, 2, 5)
  shuffle_box = dialog:add_check_box("Shuffle", vlc.var.get(playlist, "random"), 1, 6)
  loop_box = dialog:add_check_box("Repeat the queue", vlc.var.get(playlist, "loop"), 2, 6)
  repeat_box = dialog:add_check_box("Repeat one item", vlc.var.get(playlist, "repeat"), 3, 6)
  dialog:add_button("Apply", apply_modes, 1, 7)
  dialog:add_button("Close", close_dialog, 3, 7)
  refresh()
end

function activate() end
function deactivate() close_dialog() end
function close() close_dialog() end
function menu() return { "Open Queue Tools…" } end
function trigger_menu(id) if id == 1 then open_dialog() end end
