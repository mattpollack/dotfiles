-- Puts tmux session names in search; enter switches to one and brings the terminal forward.
local TMUX = "/opt/homebrew/bin/tmux"

local function load(state)
  genie.run({ TMUX, "list-sessions", "-F", "#{session_name}" }, function(state, r)
    local names = {}
    for name in string.gmatch(r.ok and r.stdout or "", "[^\n]+") do table.insert(names, name) end
    state.names = names
  end, { latest = "sessions" })
end

local function switch(state, item)
  genie.run({ TMUX, "switch-client", "-t", "=" .. item.id }, function(state, r)
    if not r.ok then
      local why = string.match(r.stderr or "", "[^\n]+") or "tmux refused"
      genie.notify("Could not switch to " .. item.id .. ": " .. why)
      return
    end
    for _, app in genie.apps() do
      if app.name == "WezTerm" then genie.open(app.path) end
    end
    genie.hide()
  end)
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
  actions = {
    { name = "switch", title = "Switch to session", kinds = { "tmux-session" }, run = switch },
  },
}
