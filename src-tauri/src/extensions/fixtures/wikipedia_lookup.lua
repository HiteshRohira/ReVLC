--[[
Wikipedia Lookup: a VLC extension.

Looks up what is playing (the show, the artist or the title) on Wikipedia
and shows the start of the article. Uses the network: Wikipedia's public
page summary API. Written against VLC 3's extension API.
--]]

function descriptor()
  return {
    title = "Wikipedia Lookup",
    version = "1.0",
    author = "ReVLC",
    shortdesc = "Read about what is playing",
    description = "Looks up the show, the artist or the title of what is playing on Wikipedia and shows a summary. "
      .. "It sends what you look up to wikipedia.org.",
    capabilities = { "menu" }
  }
end

local LANGUAGES = { { "en", "English" }, { "de", "Deutsch" }, { "fr", "Français" }, { "es", "Español" }, { "it", "Italiano" }, { "ja", "日本語" } }
local dialog, query, language, spinner, result

-- A guess at what to look up: the show, else the artist, else the title
-- without the file's extension and the usual release tags.
local function guess()
  local item = vlc.input.item()
  if not item then return "" end
  local metas = item:metas() or {}
  if metas.show_name and metas.show_name ~= "" then return metas.show_name end
  if metas.artist and metas.artist ~= "" then return metas.artist end
  local title = metas.title
  if not title or title == "" then title = item:name() or "" end
  title = title:gsub("%.%w%w%w?%w?$", "")
  title = title:gsub("[%._]", " ")
  title = title:gsub("%s*[%[%(].-[%]%)]", "")
  return (title:match("^%s*(.-)%s*$"))
end

local function fetch(url)
  local stream, err = vlc.stream(url)
  if not stream then return nil, err end
  local parts = {}
  while true do
    local piece = stream:read(65536)
    if not piece or piece == "" then break end
    parts[#parts + 1] = piece
  end
  return table.concat(parts)
end

-- UTF-8 for a Unicode code point.
local function utf8(code)
  if code < 0x80 then return string.char(code) end
  if code < 0x800 then return string.char(0xC0 + math.floor(code / 0x40), 0x80 + code % 0x40) end
  if code < 0x10000 then
    return string.char(0xE0 + math.floor(code / 0x1000), 0x80 + math.floor(code / 0x40) % 0x40, 0x80 + code % 0x40)
  end
  return string.char(0xF0 + math.floor(code / 0x40000), 0x80 + math.floor(code / 0x1000) % 0x40,
    0x80 + math.floor(code / 0x40) % 0x40, 0x80 + code % 0x40)
end

-- The string value of `key` in a JSON text, decoded. Enough for the API's
-- flat fields; not a general JSON reader.
local function json_string(text, key)
  local start = text:find('"' .. key .. '"%s*:%s*"')
  if not start then return nil end
  local i = text:find('"', text:find(":", start) + 1) + 1
  local out = {}
  while i <= #text do
    local c = text:sub(i, i)
    if c == '"' then break end
    if c == "\\" then
      local e = text:sub(i + 1, i + 1)
      if e == "u" then
        local code = tonumber(text:sub(i + 2, i + 5), 16) or 63
        i = i + 6
        -- A surrogate pair stands for one character.
        if code >= 0xD800 and code < 0xDC00 and text:sub(i, i + 1) == "\\u" then
          local low = tonumber(text:sub(i + 2, i + 5), 16) or 0xDC00
          code = 0x10000 + (code - 0xD800) * 0x400 + (low - 0xDC00)
          i = i + 6
        end
        out[#out + 1] = utf8(code)
      else
        local escapes = { n = "\n", t = "\t", r = "", b = "", f = "", ['"'] = '"', ["\\"] = "\\", ["/"] = "/" }
        out[#out + 1] = escapes[e] or e
        i = i + 2
      end
    else
      out[#out + 1] = c
      i = i + 1
    end
  end
  return table.concat(out)
end

local function escape(text) return vlc.strings.convert_xml_special_chars(text) end

local function look_up()
  local text = (query:get_text() or ""):match("^%s*(.-)%s*$")
  if text == "" then
    result:set_text("<p>Type something to look up.</p>")
    return
  end
  local lang = LANGUAGES[language:get_value() or 1][1]
  spinner:animate()
  result:set_text("<p>Looking up “" .. escape(text) .. "”…</p>")
  dialog:update()
  local base = "https://" .. lang .. ".wikipedia.org"
  -- The closest article title first, then its summary.
  local found = fetch(base .. "/w/api.php?action=opensearch&limit=1&namespace=0&format=json&search=" .. vlc.strings.encode_uri_component(text))
  local title = found and found:match('^%[%s*".-"%s*,%s*%[%s*"(.-)"')
  local summary, err
  if title then
    summary, err = fetch(base .. "/api/rest_v1/page/summary/" .. vlc.strings.encode_uri_component((title:gsub(" ", "_"))))
  end
  spinner:stop()
  if not title then
    result:set_text("<p>No article found for “" .. escape(text) .. "”.</p>")
  elseif not summary then
    result:set_text("<p>Wikipedia couldn't be reached: " .. escape(tostring(err)) .. "</p>")
  else
    local heading = json_string(summary, "title") or title
    local extract = json_string(summary, "extract") or "This article has no summary."
    result:set_text("<h3>" .. escape(heading) .. "</h3><p>" .. escape(extract) .. "</p><p><small>"
      .. escape(base .. "/wiki/" .. title:gsub(" ", "_")) .. "</small></p>")
  end
end

local function close_dialog()
  if dialog then dialog:delete() end
  dialog = nil
end

local function open_dialog()
  if dialog then
    query:set_text(guess())
    dialog:show()
    return
  end
  dialog = vlc.dialog("Wikipedia Lookup")
  query = dialog:add_text_input(guess(), 1, 1, 2, 1)
  language = dialog:add_dropdown(3, 1)
  for i, l in ipairs(LANGUAGES) do language:add_value(l[2], i) end
  dialog:add_button("Look up", look_up, 4, 1)
  spinner = dialog:add_spin_icon(5, 1)
  result = dialog:add_html("<p>Look up the show, artist or title of what is playing.</p>", 1, 2, 5, 1)
  dialog:add_button("Close", close_dialog, 5, 3)
end

function activate() end
function deactivate() close_dialog() end
function close() close_dialog() end
function menu() return { "Look up what's playing…" } end
function trigger_menu(id) if id == 1 then open_dialog() end end
