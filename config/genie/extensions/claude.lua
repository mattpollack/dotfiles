-- /claude: search the Claude Code sessions that need input, are working or have finished,
-- and the dev-envs they belong to. Enter or a click opens the session in a terminal here,
-- attached to tmux with only its pane showing.
local TMUX = "/opt/homebrew/bin/tmux"
local GREP = "/usr/bin/grep"
local DEV_ENV = genie.home .. "/.local/bin/dev-env"
local SESSIONS = genie.home .. "/.claude/sessions"
local TERM = "session"
local RECENT = 24 * 3600 -- a session idle for longer than this only shows when searched for
local ENV_EVERY = 20

local ICONS = { waiting = "🟡", busy = "🟢", idle = "⚪", env = "▣", old = "💤" }

local function ago(at)
  local s = math.max(0, os.time() - at)
  if s < 60 then return "now" end
  if s < 3600 then return math.floor(s / 60) .. "m" end
  if s < 86400 then return math.floor(s / 3600) .. "h" end
  return math.floor(s / 86400) .. "d"
end

-- Claude Code puts a status glyph before the title of its pane.
local function clean(title)
  local glyph, rest = string.match(title, "^(%S+)%s+(.+)$")
  if glyph and not string.find(glyph, "%w") then return rest end
  return title
end

local function load_envs(state)
  genie.run({ DEV_ENV, "list" }, function(state, r)
    state.env_error = not r.ok
    if not r.ok then return end
    local envs = {}
    for line in string.gmatch(r.stdout, "[^\n]+") do
      local name, middle, clone = string.match(line, "^(%S+)%s+%S+%s(.-)(/.*)$")
      if name then
        local up, down = {}, {}
        for service, mark in string.gmatch(middle, "([%w_-]+):(%S+)") do
          table.insert(mark == "✓" and up or down, service)
        end
        table.insert(envs, { name = name, clone = clone, up = up, down = down })
      end
    end
    state.envs = envs
  end, { latest = "envs" })
end

local function load_sessions(state)
  local format = "#{pane_id}\t#{session_name}\t#{pane_current_command}\t#{pane_title}"
  genie.run({ TMUX, "-u", "list-panes", "-a", "-F", format }, function(state, r)
    local panes = {}
    for line in string.gmatch(r.ok and r.stdout or "", "[^\n]+") do
      local id, session, command, title = string.match(line, "^(%%%d+)\t([^\t]*)\t([^\t]*)\t(.*)$")
      -- Claude Code's process is named after its version. Anything else in the pane means
      -- that the session file was left behind.
      if id and (string.match(command, "^%d+%.%d+%.%d+") or command == "claude" or command == "node") then
        panes[id] = { session = session, title = clean(title) }
      end
    end
    -- Only the .json files: the .key files beside them are secret.
    genie.run({ GREP, "-rh", "--include=*.json", ".", SESSIONS }, function(state, r)
      state.session_error = not r.ok
      if not r.ok then return end
      local newest = {}
      for line in string.gmatch(r.stdout, "[^\n]+") do
        local ok, s = pcall(genie.json, line)
        if ok and type(s) == "table" and type(s.tmux) == "string" and s.entrypoint ~= "sdk-cli" then
          local id = string.match(s.tmux, "(%%%d+)$")
          local pane = id and panes[id]
          local began = s.startedAt or 0
          if pane and not (newest[id] and newest[id].began > began) then
            local status = s.status == "waiting" and "waiting"
              or (s.status == "busy" or s.status == "shell") and "busy" or "idle"
            newest[id] = {
              id = id, began = began, status = status,
              title = s.nameSource == "derived" and pane.title ~= "" and pane.title or s.name or pane.session,
              session = pane.session, cwd = s.cwd or "",
              reason = type(s.waitingFor) == "string" and s.waitingFor or false,
              at = math.floor((s.statusUpdatedAt or s.updatedAt or began) / 1000),
            }
          end
        end
      end
      local sessions = {}
      for _, s in newest do table.insert(sessions, s) end
      state.sessions = sessions
      state.loaded = true
    end, { latest = "sessions" })
  end, { latest = "sessions" })
end

local function refresh(state)
  if state.away then return end
  load_sessions(state)
  if os.time() - state.envs_at >= ENV_EVERY then
    state.envs_at = os.time()
    load_envs(state)
  end
end

-- What to show, the latest activity first, and the counts for the header.
local function gather(state)
  local rows, count = {}, { waiting = 0, busy = 0, idle = 0, old = 0, envs = 0, up = 0 }
  local covered = {}
  for _, s in state.sessions do
    local row = table.clone(s)
    if s.status == "idle" and os.time() - s.at > RECENT then row.status = "old" end
    count[row.status] += 1
    for _, env in state.envs do
      if s.cwd == env.clone or string.sub(s.cwd, 1, #env.clone + 1) == env.clone .. "/" then
        row.env = env
        if row.status ~= "old" then covered[env.name] = true end
      end
    end
    table.insert(rows, row)
  end
  for _, env in state.envs do
    if #env.up > 0 then count.up += 1 end
    if #env.up > 0 and not covered[env.name] then
      table.insert(rows, { id = "env:" .. env.name, status = "env", title = env.name, env = env, at = 0 })
    end
    if #env.up > 0 or covered[env.name] then count.envs += 1 end
  end
  table.sort(rows, function(a, b)
    if a.at ~= b.at then return a.at > b.at end -- dev-envs without a session have 0
    return a.id < b.id
  end)
  return rows, count
end

local WORDS = { waiting = "waiting needs input", busy = "working busy", idle = "done idle", old = "done idle old", env = "dev-env" }

-- The rows that have every word typed, in their title, session, folder, dev-env or status.
local function matching(rows, query)
  local found = {}
  for _, row in rows do
    local text = string.lower(table.concat({ row.title, row.session or "", row.cwd or "",
      row.env and row.env.name or "", WORDS[row.status] }, " "))
    local fits = row.status ~= "old" or string.find(query, "%S") ~= nil
    for word in string.gmatch(string.lower(query), "%S+") do
      fits = fits and string.find(text, word, 1, true) ~= nil
    end
    if fits then table.insert(found, row) end
  end
  return found
end

local function describe(row, when)
  local parts = { when }
  if row.status == "waiting" then table.insert(parts, row.reason or "needs input") end
  if row.env then
    table.insert(parts, row.env.name == row.title and "dev-env" or "dev-env " .. row.env.name)
    if #row.env.up > 0 then table.insert(parts, table.concat(row.env.up, ", ") .. " up") end
    if #row.env.down > 0 then table.insert(parts, table.concat(row.env.down, ", ") .. " crashed") end
  end
  return table.concat(parts, " · ")
end

-- A pane's id, or the session of a dev-env without Claude.
local function tmux_target(id)
  local env = string.match(id, "^env:(.+)$")
  return env and "=dev-" .. env or id
end

local function open(state, id)
  local argv = { TMUX, "-u", "attach-session", "-t", tmux_target(id) }
  if not string.find(id, "^env:") then
    -- Zoom its pane, unless it already is: resize-pane -Z would undo that.
    for _, arg in { ";", "select-pane", "-t", id, ";", "if-shell", "-F", "-t", id,
      "#{window_zoomed_flag}", "", "resize-pane -Z -t " .. id } do
      table.insert(argv, arg)
    end
  end
  state.open = id
  state.going = true -- tells on_open to show this session, not the search
  genie.open_extension("claude")
  genie.terminal.stop(TERM)
  genie.terminal.start(TERM, argv)
  genie.terminal.focus(TERM)
end

local function jump(state, id)
  genie.run({ TMUX, "switch-client", "-t", tmux_target(id) }, function(state, r)
    if not r.ok then
      genie.notify("Could not switch: " .. (string.match(r.stderr or "", "[^\n]+") or "tmux refused"))
      return
    end
    for _, app in genie.apps() do
      if app.name == "WezTerm" then genie.open(app.path) end
    end
    genie.hide()
  end)
end

local function list(rows)
  local items = {}
  for _, row in rows do
    local when = row.status == "env" and "running"
      or (row.status == "busy" and "working " or row.status == "waiting" and "waiting " or "done ") .. ago(row.at)
    -- The tmux session goes first, unless the title already is its name.
    local title = row.session and row.session ~= row.title and row.session .. "  ·  " .. row.title or row.title
    table.insert(items, {
      id = row.id, title = title, subtitle = describe(row, when), icon = ICONS[row.status],
    })
  end
  return ui.list { items = items, on_select = open }
end

local function search_view(state)
  if state.session_error then
    return ui.text { "Could not read Claude Code sessions", color = "muted", size = 12 }
  end
  if not state.loaded then return ui.text { "Looking for sessions…", color = "muted", size = 12 } end
  local rows, count = gather(state)
  local found = matching(rows, state.query)

  local envs = state.env_error and "dev-envs unavailable"
    or count.envs .. " of " .. #state.envs .. " dev-envs active, " .. count.up .. " serving"
  return ui.column {
    gap = 6, grow = true,
    ui.row {
      gap = 12,
      ui.text { count.waiting .. " need input", size = 12, bold = count.waiting > 0,
        color = count.waiting > 0 and "yellow" or "muted" },
      ui.text { count.busy .. " working", size = 12, color = count.busy > 0 and "green" or "muted" },
      ui.text { count.idle .. " done, your turn", size = 12, color = "muted" },
      count.old > 0 and ui.text { count.old .. " idle over a day", size = 12, color = "muted" },
      ui.text { envs, size = 12, color = "muted" },
    },
    #found > 0 and list(found)
      or ui.text { state.query == "" and "No active Claude sessions" or "No session matches", color = "muted" },
  }
end

return {
  title = "Claude sessions",
  state = { sessions = {}, envs = {}, envs_at = 0, loaded = false, away = false, open = false, going = false, query = "" },
  on_open = function(state)
    if not state.going then
      state.open = false
      genie.terminal.stop(TERM)
    end
    state.going = false
    state.away = false
    refresh(state)
  end,
  view = function(state)
    if state.open then return ui.terminal(TERM), { width = 1300, height = 800, input = "bottom" } end
    return search_view(state)
  end,
  input = {
    label = "Sessions", icon = "⌕", color = "green",
    placeholder = "Search sessions, or message the open one…",
    submit_label = "Open",
    on_change = function(state, text) state.query = text end,
    on_submit = function(state, text, selected)
      if not state.open then
        if not selected then return false end
        open(state, selected)
      elseif text ~= "" then
        genie.terminal.send(TERM, text .. "\n")
        genie.set_input("")
        state.query = ""
      end
      return true
    end,
  },
  keys = {
    { key = "cmd-o", title = "Open in WezTerm",
      when = function(state, item) return state.open or item ~= nil end,
      run = function(state, item) jump(state, state.open or item.id) end },
    { key = "cmd-l", title = "Back to search", when = function(state) return state.open end,
      run = function(state)
        state.open = false
        state.query = ""
        genie.set_input("")
        genie.terminal.stop(TERM)
      end },
    { key = "cmd-r", title = "Refresh", when = function(state) return not state.open end,
      run = function(state)
        state.envs_at = 0
        refresh(state)
      end },
  },
  on = {
    -- Detached, or the session is gone. A failure stays up, to be read.
    terminal_ended = function(state, e)
      if e.code == 0 then state.open = false end
    end,
    shown = function(state)
      state.away = false
      refresh(state)
    end,
    hidden = function(state) state.away = true end,
  },
  watch = { every = 15, run = refresh },
  commands = {
    { name = "next-waiting", title = "Next waiting Claude", key = "cmd-shift-i",
      run = function(state)
        local rows = gather(state)
        -- The longest wait, else the latest to finish.
        for i = #rows, 1, -1 do
          if rows[i].status == "waiting" then return open(state, rows[i].id) end
        end
        for _, row in rows do
          if row.status == "idle" then return open(state, row.id) end
        end
        genie.notify("No Claude session is waiting for you")
      end },
  },
}
