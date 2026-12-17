-- The default text mode. Every extension with a `source` contributes results;
-- this ranks them, and adds files, sums, the web and Claude.
local FILES = 30

-- Lower is better; nil is no match.
local function score(text, query)
  text = string.lower(text)
  local at = string.find(text, query, 1, true)
  if at == 1 then return 0 end
  if at and not string.match(string.sub(text, at - 1, at - 1), "%w") then return 1 end
  local initials = ""
  for word in string.gmatch(text, "%w+") do initials ..= string.sub(word, 1, 1) end
  if string.sub(initials, 1, #query) == query then return 2 end
  return at and 3 or nil
end

local function ranked(rows, query, limit)
  local found = {}
  for i, row in rows do
    local s = score(row.title, query)
    if not s and row.subtitle and score(row.subtitle, query) then s = 4 end
    if s then table.insert(found, { row = row, score = s, i = i }) end
  end
  table.sort(found, function(a, b)
    if a.score ~= b.score then return a.score < b.score end
    if #a.row.title ~= #b.row.title then return #a.row.title < #b.row.title end
    return a.i < b.i
  end)
  local out = {}
  for i = 1, math.min(limit, #found) do out[i] = found[i].row end
  return out
end

local function calculate(text)
  if not string.match(text, "^[%d%.%s%+%-%*/%%%^%(%)]+$") then return nil end
  if not string.match(text, "%d%s*[%+%-%*/%%%^]") then return nil end
  local f = loadstring("return " .. text)
  local ok, value = pcall(f or error)
  if ok and type(value) == "number" then return string.format("%.12g", value) end
  return nil
end

local function skip(path)
  return string.find(path, "/Library/", 1, true)
    or string.find(path, "/node_modules/", 1, true)
    or string.find(path, "/target/", 1, true)
    or string.find(path, "/.", 1, true)
    or string.match(path, "%.app$")
end

local function find_files(state, query)
  state.files, state.wanted = {}, query
  if #query < 3 then
    genie.cancel("files")
    return
  end
  genie.run({ "/usr/bin/mdfind", "-onlyin", genie.home, "-name", query }, function(state, r)
    if state.wanted ~= query or not r.ok then return end
    local rows = {}
    for path in string.gmatch(r.stdout, "[^\n]+") do
      local dir, name = string.match(path, "^(.*)/([^/]+)$")
      if name and not skip(path) then
        if string.sub(dir, 1, #genie.home) == genie.home then
          dir = "~" .. string.sub(dir, #genie.home + 1)
        end
        table.insert(rows, {
          id = path, kind = "file", title = name, subtitle = dir, icon = path, accessory = "File",
        })
      end
    end
    state.files = ranked(rows, string.lower(query), FILES)
  end, { latest = "files", max_lines = 3000 })
end

local function results(state)
  local query = string.lower(state.query)
  if query == "" then return {} end
  local items, loose, kept = {}, {}, {}
  local sum = calculate(query)
  if sum then
    table.insert(items, {
      id = "sum", kind = "text", value = sum, title = "= " .. sum, icon = "=", accessory = "Copy",
    })
  end
  for _, item in genie.results() do
    table.insert(item.filtered and kept or loose, item)
  end
  for _, item in ranked(loose, query, 40) do table.insert(items, item) end
  for _, item in kept do table.insert(items, item) end
  table.insert(items, { id = "ask", title = "Ask Claude", icon = "✦", subtitle = state.query, accessory = "AI" })
  table.insert(items, { id = "web", title = "Search the web", icon = "⌕", subtitle = state.query, accessory = "Web" })
  return items
end

local function encode(text)
  return (string.gsub(text, "[^%w%-_%.~]", function(c) return string.format("%%%02X", string.byte(c)) end))
end

-- set_input does not call on_change, so empty the results here too.
local function clear(state)
  state.query = ""
  genie.set_input("")
  genie.query("")
end

local function pick(state, id, item)
  if id == "ask" then
    genie.ask(state.query)
  elseif id == "web" then
    genie.open("https://www.google.com/search?q=" .. encode(state.query))
    clear(state)
    genie.hide()
  else
    genie.act(item)
    clear(state)
  end
end

return {
  title = "Search",
  mode = true,
  state = { query = "", files = {}, wanted = "" },
  source = {
    filtered = true, -- mdfind matched these, and find_files ranked them
    on_query = find_files,
    items = function(state) return state.files end,
  },
  keys = {
    { key = "cmd-g", title = "Search the web",
      when = function(state) return state.query ~= "" end,
      run = function(state) pick(state, "web") end },
  },
  input = {
    label = "Search",
    icon = "⌕",
    placeholder = "Search apps, files and extensions…",
    submit_label = "Open",
    on_change = function(state, text)
      text = string.match(text, "^%s*(.-)%s*$")
      if text == state.query then return end
      state.query = text
      genie.query(text)
    end,
    on_submit = function(state, _, selected, item)
      if not selected then return false end
      pick(state, selected, item)
      return true
    end,
  },
  view = function(state)
    -- Wide enough for a preview beside the list to hold about 98 columns of small text.
    return ui.list { items = results(state), on_select = pick }, { width = 1100 }
  end,
}
