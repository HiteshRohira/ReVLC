--[[
Speed Presets: a VLC extension.

One click for common playback speeds, from its menu. Written against VLC 3's
extension API.
--]]

function descriptor()
  return {
    title = "Speed Presets",
    version = "1.0",
    author = "ReVLC",
    shortdesc = "One-click playback speeds",
    description = "Adds playback speeds from half speed to triple speed to the Extensions menu. "
      .. "The speed in use is ticked.",
    capabilities = { "menu" }
  }
end

local presets = { 0.5, 0.75, 1, 1.25, 1.5, 1.75, 2, 3 }

local function name(rate)
  if rate == 1 then return "Normal speed" end
  return rate .. "×"
end

function activate() end
function deactivate() end

function menu()
  local input = vlc.object.input()
  local current = input and vlc.var.get(input, "rate") or 1
  local entries = {}
  for i, rate in ipairs(presets) do
    entries[i] = name(rate)
    if input and math.abs(current - rate) < 0.01 then entries[i] = entries[i] .. "  ✓" end
  end
  return entries
end

function trigger_menu(id)
  local rate = presets[id]
  if not rate then return end
  local input = vlc.object.input()
  if not input then
    vlc.osd.message("Nothing is playing")
    return
  end
  vlc.var.set(input, "rate", rate)
  vlc.osd.message(rate == 1 and "Normal speed" or ("Speed " .. name(rate)))
end
