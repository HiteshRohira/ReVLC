--[[
Note Timestamp: a VLC extension.

Runs once each time you choose it: adds a line with the date, the position
and the item's name to timestamps.txt in the extensions' data folder, to come
back to a moment later. Written against VLC 3's extension API.
--]]

function descriptor()
  return {
    title = "Note Timestamp",
    version = "1.0",
    author = "ReVLC",
    shortdesc = "Write down where you are",
    description = "Each time you run it, adds the current position and the item's name to timestamps.txt "
      .. "in the extensions data folder.",
    capabilities = { "trigger" }
  }
end

local function clock(seconds)
  local s = math.floor(seconds)
  return string.format("%d:%02d:%02d", math.floor(s / 3600), math.floor(s % 3600 / 60), s % 60)
end

function trigger()
  local item, input = vlc.input.item(), vlc.object.input()
  if not item or not input then
    vlc.osd.message("Nothing is playing")
    return
  end
  local at = clock((vlc.var.get(input, "time") or 0) / 1000000)
  local path = vlc.config.userdatadir() .. "/timestamps.txt"
  local file, err = io.open(path, "a")
  if not file then
    vlc.msg.err("Note Timestamp could not open " .. path .. ": " .. tostring(err))
    return
  end
  file:write(os.date("%Y-%m-%d %H:%M"), "\t", at, "\t", item:name(), "\t", vlc.strings.decode_uri(item:uri()), "\n")
  file:close()
  vlc.msg.info("Noted " .. at .. " in " .. path)
  vlc.osd.message("Noted " .. at)
end
