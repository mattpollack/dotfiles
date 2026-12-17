-- Quick shells, split side by side or one above the other. What you type runs in the
-- current one on enter. They keep running while genie is hidden.
local MOST = 12 -- as many as genie allows

local function start(id) genie.terminal.start(id, nil, { cwd = genie.home }) end

-- `state.tree` is a pane, { id }, or a split, { dir = "row" or "column", kids }, whose
-- kids share its room equally.

-- Every pane and where it is, taking the whole as 1 by 1.
local function panes(node, x, y, w, h, out)
  x, y, w, h, out = x or 0, y or 0, w or 1, h or 1, out or {}
  if node.id then
    table.insert(out, { id = node.id, x = x, y = y, w = w, h = h })
    return out
  end
  local n = #node.kids
  for i, kid in node.kids do
    if node.dir == "row" then panes(kid, x + w * (i - 1) / n, y, w / n, h, out)
    else panes(kid, x, y + h * (i - 1) / n, w, h / n, out) end
  end
  return out
end

local function has(node, dir)
  if node.id then return false end
  if node.dir == dir then return true end
  for _, kid in node.kids do
    if has(kid, dir) then return true end
  end
  return false
end

-- The tree with `new` after the pane `id`.
local function insert(node, id, dir, new)
  if node.id == id then return { dir = dir, kids = { node, { id = new } } } end
  if node.id then return node end
  local kids = {}
  for _, kid in node.kids do
    if kid.id == id and node.dir == dir then
      table.insert(kids, kid)
      table.insert(kids, { id = new })
    else
      table.insert(kids, insert(kid, id, dir, new))
    end
  end
  return { dir = node.dir, kids = kids }
end

-- The tree without the pane `id`, or nil if that was all of it.
local function remove(node, id)
  if node.id then return node.id ~= id and node or nil end
  local kids = {}
  for _, kid in node.kids do
    local left = remove(kid, id)
    if left and left.dir == node.dir then
      for _, k in left.kids do table.insert(kids, k) end
    elseif left then
      table.insert(kids, left)
    end
  end
  if #kids < 2 then return kids[1] end
  return { dir = node.dir, kids = kids }
end

-- The pane that typing goes to, and whether its shell is running.
local function target(state)
  local running, current = {}, nil
  for _, t in genie.terminal.list() do
    running[t.id] = t.running
    if t.current then current = t.id end
  end
  local all = panes(state.tree)
  local found
  for _, p in all do
    if running[p.id] and (not found or p.id == current) then found = p.id end
  end
  return found or all[1].id, found ~= nil
end

-- The nearest pane that way, preferring the one most in line with this one.
local function neighbour(state, way)
  local all, from, best, near, most = panes(state.tree), nil, nil, nil, nil
  if #all < 2 then return nil end
  local id = target(state)
  for _, p in all do
    if p.id == id then from = p end
  end
  local across = way == "left" or way == "right"
  for _, p in all do
    local gap
    if way == "left" then gap = from.x - (p.x + p.w)
    elseif way == "right" then gap = p.x - (from.x + from.w)
    elseif way == "up" then gap = from.y - (p.y + p.h)
    else gap = p.y - (from.y + from.h) end
    local shared = across and math.min(from.y + from.h, p.y + p.h) - math.max(from.y, p.y)
      or not across and math.min(from.x + from.w, p.x + p.w) - math.max(from.x, p.x)
    if p.id ~= id and gap > -1e-6 and shared > 1e-6 then
      if not best or gap < near - 1e-6 or (gap < near + 1e-6 and shared > most + 1e-6) then
        best, near, most = p.id, gap, shared
      end
    end
  end
  return best
end

local function split(state, dir)
  local used = {}
  for _, p in panes(state.tree) do used[p.id] = true end
  for i = 1, MOST do
    local id = i == 1 and "shell" or "shell-" .. i
    if not used[id] then
      state.tree = insert(state.tree, (target(state)), dir, id)
      start(id)
      genie.terminal.select(id)
      return
    end
  end
end

local function is_split(state) return state.tree.id == nil end
local function has_room(state) return #panes(state.tree) < MOST end

local function close(state)
  local id = target(state)
  local all, after = panes(state.tree), nil
  for i, p in all do
    if p.id == id then after = (all[i - 1] or all[i + 1]).id end
  end
  state.tree = remove(state.tree, id)
  genie.terminal.select(after)
  genie.terminal.stop(id)
end

local function send(state, text)
  local id, running = target(state)
  if running then genie.terminal.send(id, text) else start(id) end
  return running
end

local function draw(node)
  if node.id then return ui.terminal(node.id) end
  local out = { gap = 6, grow = true }
  for _, kid in node.kids do table.insert(out, draw(kid)) end
  return node.dir == "row" and ui.row(out) or ui.column(out)
end

local function move(way)
  return {
    key = "cmd-" .. way, title = "Go " .. way,
    when = function(state) return neighbour(state, way) ~= nil end,
    run = function(state)
      local id = neighbour(state, way)
      if id then genie.terminal.select(id) end
    end,
  }
end

return {
  title = "Terminal",
  state = { tree = { id = "shell" } },
  on_open = function(state)
    for _, p in panes(state.tree) do start(p.id) end
  end,
  view = function(state)
    return ui.column { grow = true, draw(state.tree) }, {
      width = has(state.tree, "row") and 1300 or 900,
      height = has(state.tree, "column") and 800 or 600,
      input = "bottom",
    }
  end,
  input = {
    label = "Shell", icon = "❯", color = "green",
    placeholder = "Run a command…",
    submit_label = "Run",
    on_submit = function(state, text)
      -- If the shell had ended, this starts it again and leaves the text to be sent next.
      if send(state, text .. "\n") then genie.set_input("") end
      return true
    end,
  },
  keys = {
    { key = "ctrl-c", title = "Interrupt", run = function(state) send(state, "\x03") end },
    { key = "ctrl-l", title = "Clear", run = function(state) send(state, "\x0c") end },
    { key = "cmd-d", title = "Split right", when = has_room, run = function(state) split(state, "row") end },
    { key = "cmd-shift-d", title = "Split down", when = has_room, run = function(state) split(state, "column") end },
    { key = "cmd-w", title = "Close pane", when = is_split, run = close },
    move("left"), move("right"), move("up"), move("down"),
    { key = "cmd-e", title = "Explain output", run = function(state)
      local text = genie.terminal.read((target(state)), 60)
      if text and string.match(text, "%S") then
        genie.ask("Explain this terminal output, and how to fix any error in it:\n\n" .. text)
      end
    end },
  },
  on = {
    -- Its pane goes too, unless it is the only one.
    terminal_ended = function(state, e)
      if is_split(state) then state.tree = remove(state.tree, e.id) or state.tree end
    end,
  },
  commands = {
    { name = "terminal", title = "Terminal", key = "cmd-shift-j",
      run = function() genie.open_extension("terminal") end },
  },
}
