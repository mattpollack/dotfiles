-- nvim-bridge.lua (WezTerm side)
--
-- Tells Neovim instances when the pane layout of their tab changes, the
-- same job the tmux `set-hook` lines in tmux-base.conf do for tmux. The
-- nvim side is config/nvim/lua/wezterm-bridge.lua.
--
-- WezTerm has no pane-split / pane-closed events, so this polls: a
-- wezterm.time.call_after timer (every poll_ms) builds a signature of each
-- tab's pane geometry across every mux window and, when it changes, runs
-- scripts/nvim-bridge-hook.sh with the tab's tty names. The script finds the
-- nvim processes on those ttys and pokes them over their server sockets.
-- (`update-status` was tried first, but it only fires reliably for the
-- focused window.)
--
-- Usage in wezterm.lua:
--   require('nvim-bridge').apply_to_config(config, { poll_ms = 250 })

local wezterm = require 'wezterm'

local M = {}

M.hook_script = wezterm.config_dir .. '/scripts/nvim-bridge-hook.sh'
M.debug = false

local function log(fmt, ...)
  if M.debug then
    wezterm.log_info('nvim-bridge: ' .. string.format(fmt, ...))
  end
end

-- tab_id -> { sig = string, ids = { [pane_id] = true }, ttys = { ... } }
local layouts = {}

--- Snapshot one tab's pane geometry.
---@param tab MuxTab
---@return table|nil
local function snapshot(tab)
  local ok, infos = pcall(tab.panes_with_info, tab)
  if not ok or type(infos) ~= 'table' then
    log('panes_with_info failed: %s', tostring(infos))
    return nil
  end

  local parts, ids, ttys = {}, {}, {}
  for _, info in ipairs(infos) do
    local id = info.pane:pane_id()
    ids[id] = true
    parts[#parts + 1] = string.format(
      '%d:%d,%d,%d,%d,%s',
      id, info.left, info.top, info.width, info.height, info.is_zoomed and 'z' or '-'
    )
    local ok_tty, tty = pcall(info.pane.get_tty_name, info.pane)
    if ok_tty and tty then
      ttys[#ttys + 1] = tty
    elseif not ok_tty then
      log('get_tty_name failed: %s', tostring(tty))
    end
  end
  table.sort(parts)

  return { sig = table.concat(parts, ';'), ids = ids, ttys = ttys }
end

--- Name the change between two snapshots using tmux-bridge's event names.
---@return string|nil event
local function classify(prev, cur)
  if not prev or cur.sig == prev.sig then
    return nil
  end
  for id in pairs(cur.ids) do
    if not prev.ids[id] then return 'pane:split' end
  end
  for id in pairs(prev.ids) do
    if not cur.ids[id] then return 'pane:killed' end
  end
  return 'window:layout-changed'
end

local function notify(event, ttys)
  log('%s -> %s', event, table.concat(ttys, ' '))
  if #ttys == 0 then return end
  local args = { M.hook_script, event }
  if M.debug then
    args = { '/usr/bin/env', 'NVIM_BRIDGE_DEBUG=1', M.hook_script, event }
  end
  for _, tty in ipairs(ttys) do
    args[#args + 1] = tty
  end
  wezterm.background_child_process(args)
end

--- Diff one mux tab against its last snapshot, notifying nvim on change.
---@param tab MuxTab
local function check_tab(tab)
  local id = tab:tab_id()
  local cur = snapshot(tab)
  if not cur then return end

  if not layouts[id] then
    log('tracking tab %d: %s', id, cur.sig)
  end
  local event = classify(layouts[id], cur)
  layouts[id] = cur
  if event then
    notify(event, cur.ttys)
  end
end

--- Diff every tab in every mux window; forget tabs that are gone.
function M.check_all()
  local live = {}
  for _, mux_window in ipairs(wezterm.mux.all_windows()) do
    for _, tab in ipairs(mux_window:tabs()) do
      live[tab:tab_id()] = true
      check_tab(tab)
    end
  end
  for id in pairs(layouts) do
    if not live[id] then layouts[id] = nil end
  end
end

--- Diff every tab in a GUI window (handy from an event handler).
---@param window Window
function M.check_window(window)
  local ok, mux_window = pcall(window.mux_window, window)
  if not ok or not mux_window then return end
  for _, tab in ipairs(mux_window:tabs()) do
    check_tab(tab)
  end
end

--- Install the watcher.
---@param config table The wezterm config being built
---@param opts table|nil { poll_ms = number, debug = boolean }
---   poll_ms: how often to diff pane layouts (default 250)
---   debug:   log layout events to the wezterm log and run the hook script
---            with NVIM_BRIDGE_DEBUG=1 (writes /tmp/nvim-wezterm-bridge-hook.log)
function M.apply_to_config(config, opts)
  -- wezterm.lua is also evaluated by `wezterm cli` and the mux server; only
  -- the GUI has the event loop and the pane layouts we care about.
  if not wezterm.gui then
    return
  end

  opts = opts or {}
  local poll_ms = opts.poll_ms or 250
  M.debug = opts.debug == true

  -- Start the poll chain lazily from a GUI event rather than at config load:
  -- the config is evaluated more than once per reload and only one of those
  -- Lua states survives to receive events, so this guarantees the timer
  -- lives in the surviving one. wezterm.GLOBAL outlives reloads, so bump a
  -- generation there and let any older chain notice and stop.
  local started = false
  local function ensure_started()
    if started then return end
    started = true

    wezterm.GLOBAL.nvim_bridge_generation = (wezterm.GLOBAL.nvim_bridge_generation or 0) + 1
    local generation = wezterm.GLOBAL.nvim_bridge_generation
    wezterm.log_info(string.format('nvim-bridge: watching pane layouts every %dms (generation %d)', poll_ms, generation))

    local function tick()
      if wezterm.GLOBAL.nvim_bridge_generation ~= generation then
        return
      end
      local ok, err = pcall(M.check_all)
      if not ok then
        log('check_all failed: %s', tostring(err))
      end
      wezterm.time.call_after(poll_ms / 1000, tick)
    end

    tick()
  end

  wezterm.on('window-config-reloaded', ensure_started)
  wezterm.on('update-status', ensure_started)
end

return M
