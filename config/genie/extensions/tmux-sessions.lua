-- Puts tmux session names in search; enter switches to one and brings the terminal forward.
-- Selecting one previews the panes of its active window.
local TMUX = "/opt/homebrew/bin/tmux"

local function load(state)
  genie.run({ TMUX, "list-sessions", "-F", "#{session_name}" }, function(state, r)
    local names = {}
    for name in string.gmatch(r.ok and r.stdout or "", "[^\n]+") do table.insert(names, name) end
    state.names = names
  end, { latest = "sessions" })
end

local function go(argv, name)
  genie.run(argv, function(state, r)
    if not r.ok then
      local why = string.match(r.stderr or "", "[^\n]+") or "tmux refused"
      genie.notify("Could not switch to " .. name .. ": " .. why)
      return
    end
    for _, app in genie.apps() do
      if app.name == "WezTerm" then genie.open(app.path) end
    end
    genie.hide()
  end)
end

local function switch(state, item)
  go({ TMUX, "switch-client", "-t", "=" .. item.id }, item.id)
end

-- What fits in the preview pane, in 8 point text, at the width search.lua asks for.
local COLS, LINES = 96, 26
local MARK = "@genie-pane-end@"

-- The rows a line takes: broken at spaces, with later rows indented like the first.
-- Rules and tables are cut instead, since they make no sense wrapped.
local function wrap(line)
  line = string.gsub(line, "%s+$", "")
  local length = utf8.len(line)
  if not length or length <= COLS then return { line } end
  if string.find(line, "\226[\148\149]") then -- box drawing, U+2500 to U+257F
    return { string.sub(line, 1, utf8.offset(line, COLS) - 1) .. "…" }
  end
  local indent, rest = string.match(line, "^(%s*)(.*)$")
  indent = string.sub(indent, 1, 12)
  rest = string.gsub(rest, "%s%s%s+", "  ") -- gaps that only align things to the right
  local room, rows = COLS - #indent, {}
  while utf8.len(rest) > room do
    local stop = utf8.offset(rest, room + 1) -- the first byte that does not fit
    local space = string.match(string.sub(rest, 1, stop), "^.*()%s")
    if space and space > 1 then stop = space end
    table.insert(rows, indent .. (string.gsub(string.sub(rest, 1, stop - 1), "%s+$", "")))
    rest = string.gsub(string.sub(rest, stop), "^%s+", "")
  end
  if rest ~= "" then table.insert(rows, indent .. rest) end
  return rows
end

-- The end of a pane's screen, where the latest output is, or the top of an editor's.
local function excerpt(text, limit, top)
  local lines, blank = {}, true
  for line in string.gmatch(text, "([^\n]*)\n") do
    for _, row in wrap(line) do
      -- One blank line at most, and none of vim's filler.
      if not (row == "" and blank) and not (top and row == "~") then table.insert(lines, row) end
      blank = row == ""
    end
  end
  if lines[#lines] == "" then table.remove(lines) end
  local first = top and 1 or math.max(1, #lines - limit + 1)
  return table.concat(lines, "\n", first, math.min(#lines, first + limit - 1))
end

local function capture(state, item)
  local format = "#{pane_id}\t#{pane_active}\t#{window_index}\t#{window_name}\t#{pane_current_command}\t#{pane_title}"
  genie.run({ TMUX, "-u", "list-panes", "-t", "=" .. item.id .. ":", "-F", format }, function(state, r)
    local panes, argv = {}, { TMUX, "-u" }
    for line in string.gmatch(r.ok and r.stdout or "", "[^\n]+") do
      local id, active, index, window, command, title =
        string.match(line, "^(%%%d+)\t(%d)\t(%d+)\t([^\t]*)\t([^\t]*)\t(.*)$")
      if id then
        table.insert(panes, { active = active == "1", window = index .. " " .. window, command = command, title = title })
        if #panes > 1 then table.insert(argv, ";") end
        for _, arg in { "capture-pane", "-p", "-t", id, ";", "display-message", "-p", MARK } do
          table.insert(argv, arg)
        end
      end
    end
    if #panes == 0 then
      state.peek = { id = item.id, panes = {}, failed = true }
      return
    end
    genie.run(argv, function(state, r)
      local limit = math.max(4, math.floor(LINES / #panes) - 2)
      local i, at = 1, 1
      while panes[i] do
        local from, to = string.find(r.stdout or "", MARK .. "\n", at, true)
        if not from then break end
        panes[i].text = excerpt(string.sub(r.stdout, at, from - 1), limit, string.match(panes[i].command, "vim$"))
        i, at = i + 1, to + 1
      end
      state.peek = { id = item.id, panes = panes, failed = not r.ok }
    end, { latest = "peek" })
  end, { latest = "peek" })
end

local function peek(state, item)
  local shown = state.peek
  if not shown or shown.id ~= item.id then return ui.text "" end
  if shown.failed then return ui.text { "Could not read this session's panes", color = "muted", size = 12 } end
  local out = { gap = 6 }
  for i, pane in shown.panes do
    if i == 1 then
      table.insert(out, ui.text { "Window " .. pane.window, size = 11, color = "muted" })
    end
    if i > 1 then table.insert(out, ui.divider {}) end
    -- Claude Code's process is named after its version.
    local name = string.match(pane.command, "^%d+%.%d+%.%d+$") and "claude" or pane.command
    local title = name == "claude" and pane.title ~= "" and name .. "  " .. pane.title or name
    table.insert(out, ui.text {
      (pane.active and "● " or "○ ") .. title, size = 11, bold = pane.active,
      color = pane.active and "green" or "muted",
    })
    if pane.text and pane.text ~= "" then
      table.insert(out, ui.text { pane.text, size = 8, mono = true })
    end
  end
  return ui.column(out)
end

return {
  title = "tmux sessions",
  state = { names = {} },
  on = { shown = load },
  watch = { every = 60, run = load },
  source = {
    items = function(state)
      local items = {}
      for _, name in state.names do
        table.insert(items, { id = name, kind = "tmux-session", title = name, icon = "▣", accessory = "tmux" })
      end
      return items
    end,
  },
  preview = { kinds = { "tmux-session" }, load = capture, view = peek },
  commands = {
    { name = "last-session", title = "Last tmux session", key = "cmd-shift-t",
      run = function() go({ TMUX, "switch-client", "-l" }, "the last session") end },
  },
  actions = {
    { name = "switch", title = "Switch to session", kinds = { "tmux-session" }, run = switch },
  },
}
