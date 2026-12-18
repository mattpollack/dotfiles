--- wezterm-bridge.lua
--- Neovim <-> WezTerm native multiplexer bridge.
---
--- Mirrors the tmux-bridge.lua API (in_mux / get_pane_id / get_panes /
--- get_pane_info / get_window_size / is_zoomed / resize_panes / on / emit) so
--- pane-balancer.lua can drive either multiplexer without caring which.
---
--- Query side:  `wezterm cli list --format json` (pane geometry + tty name).
--- Resize side: `wezterm cli adjust-pane-size`. That command is relative and
---              directional, and it always acts on the tab's *active* pane,
---              moving the nearest enclosing horizontal split. resize_panes()
---              turns that into "make these panes these widths".
--- Event side:  config/wezterm/nvim-bridge.lua polls tab layouts from
---              `update-status` and runs scripts/nvim-bridge-hook.sh, which
---              calls M._emit_from_hook() over the nvim server socket.

local M = {}

M.name = 'wezterm'
M._initialized = false
M.handlers = {}
M._last_resize_at = nil
M.resize_echo_ms = 1000 -- ignore layout-changed this soon after our own resize

--- Register an event handler
---@param event_name string The event to listen for
---@param handler_id string Unique identifier for this handler
---@param handler function The handler function(payload)
function M.on(event_name, handler_id, handler)
  if not M.handlers[event_name] then
    M.handlers[event_name] = {}
  end
  M.handlers[event_name][handler_id] = handler
end

--- Unregister an event handler
---@param event_name string The event name
---@param handler_id string The handler identifier
function M.off(event_name, handler_id)
  if M.handlers[event_name] then
    M.handlers[event_name][handler_id] = nil
  end
end

--- Emit an event to all registered handlers
---@param event_name string The event to emit
---@param payload table|nil Optional event payload
function M.emit(event_name, payload)
  if not M.handlers[event_name] then
    return
  end

  for handler_id, handler in pairs(M.handlers[event_name]) do
    local ok, err = pcall(handler, payload or {})
    if not ok then
      vim.notify(
        string.format('[wezterm-bridge] Handler "%s" for event "%s" failed: %s',
          handler_id, event_name, err),
        vim.log.levels.ERROR
      )
    end
  end
end

local has_cli = nil

--- Check if running directly inside a WezTerm pane (not via tmux).
--- Inside tmux the WEZTERM_* variables are inherited from whichever pane
--- started the tmux server and may be stale; tmux-bridge owns that case.
---@return boolean
function M.in_wezterm()
  if vim.env.WEZTERM_PANE == nil or vim.env.TMUX ~= nil then
    return false
  end
  if has_cli == nil then
    has_cli = vim.fn.executable('wezterm') == 1
  end
  return has_cli
end

M.in_mux = M.in_wezterm

--- Get current WezTerm pane ID (as a string, to match tmux-bridge's ids)
---@return string|nil
function M.get_pane_id()
  return vim.env.WEZTERM_PANE
end

--- Run a `wezterm cli` subcommand and return its stdout, or nil on failure.
---@param args string Arguments after `wezterm cli`
---@return string|nil output
function M.cli(args)
  if not M.in_wezterm() then
    return nil
  end

  local cmd = 'wezterm cli --no-auto-start ' .. args

  -- A stale WEZTERM_UNIX_SOCKET (the GUI was restarted after this shell
  -- started) makes the cli fail hard instead of falling back. Dropping the
  -- variable lets wezterm locate the live GUI socket on its own.
  local sock = vim.env.WEZTERM_UNIX_SOCKET
  if sock and vim.fn.getftype(sock) ~= 'socket' then
    cmd = 'env -u WEZTERM_UNIX_SOCKET ' .. cmd
  end

  local result = vim.fn.system(cmd)
  if vim.v.shell_error ~= 0 then
    return nil
  end

  return result
end

-- `wezterm cli list` costs ~40ms and the balancer asks for pane info several
-- times per pass, so reuse one listing for a short window. resize_panes()
-- bypasses this because it needs to see each adjustment land.
local list_cache = { data = nil, at = 0 }
local LIST_CACHE_MS = 100

--- Raw `wezterm cli list` output: every pane in every window.
---@param fresh boolean|nil Bypass the short-lived cache
---@return table|nil
function M.list(fresh)
  local now = vim.loop.now()
  if not fresh and list_cache.data and (now - list_cache.at) < LIST_CACHE_MS then
    return list_cache.data
  end

  local output = M.cli('list --format json')
  if not output then return nil end

  local ok, data = pcall(vim.json.decode, output)
  if not ok or type(data) ~= 'table' then
    return nil
  end

  list_cache = { data = data, at = now }
  return data
end

--- Drop the cached listing (used after hook events and resizes)
function M.invalidate()
  list_cache.data = nil
end

local function normalize(p)
  return {
    id = tostring(p.pane_id),
    tab_id = p.tab_id,
    window_id = p.window_id,
    width = p.size and p.size.cols or 0,
    height = p.size and p.size.rows or 0,
    left = p.left_col or 0,
    top = p.top_row or 0,
    is_active = p.is_active == true,
    is_zoomed = p.is_zoomed == true,
    tty = p.tty_name,
    title = p.title,
  }
end

--- All panes in the tab containing the current pane, sorted top-left first.
---@param fresh boolean|nil Bypass the listing cache
---@return table|nil panes
function M.get_tab_panes(fresh)
  local data = M.list(fresh)
  if not data then return nil end

  local me = M.get_pane_id()
  local tab_id
  for _, p in ipairs(data) do
    if tostring(p.pane_id) == me then
      tab_id = p.tab_id
      break
    end
  end
  if tab_id == nil then return nil end

  local panes = {}
  for _, p in ipairs(data) do
    if p.tab_id == tab_id then
      table.insert(panes, normalize(p))
    end
  end

  table.sort(panes, function(a, b)
    if a.top ~= b.top then return a.top < b.top end
    return a.left < b.left
  end)

  return panes
end

--- Panes along the top edge of the tab, left to right. These are the
--- side-by-side panes whose widths can be balanced independently; a pane
--- stacked below another shares its column and is governed by it.
---@param fresh boolean|nil Bypass the listing cache
---@return table|nil panes
function M.get_top_row_panes(fresh)
  local panes = M.get_tab_panes(fresh)
  if not panes then return nil end

  local min_top
  for _, p in ipairs(panes) do
    if not min_top or p.top < min_top then min_top = p.top end
  end

  local top = {}
  for _, p in ipairs(panes) do
    if p.top == min_top then table.insert(top, p) end
  end
  return top
end

--- Get the IDs of the top-row panes in the current tab, left to right.
--- Unlike tmux-bridge (which lists every pane in the window) this only
--- returns the panes that take part in horizontal balancing.
---@return table|nil
function M.get_panes()
  local top = M.get_top_row_panes()
  if not top then return nil end

  local ids = {}
  for _, p in ipairs(top) do
    table.insert(ids, p.id)
  end
  return ids
end

--- Follow nvim's process chain down to the server process. Since nvim 0.11
--- the process on the tty is a thin TUI client; the server that owns the
--- `nvim.<pid>.0` socket is its child and has no controlling tty.
---@param pid number
---@return number server_pid
local function nvim_server_pid(pid)
  for _ = 1, 4 do
    local out = vim.fn.system(string.format('pgrep -x nvim -P %d', pid))
    local child = vim.v.shell_error == 0 and tonumber(out:match('%d+')) or nil
    if not child then break end
    pid = child
  end
  return pid
end

--- Work out which process to report for a pane: nvim if one is attached to
--- the pane's tty, otherwise the first process `ps` lists there.
--- `wezterm cli list` exposes the tty but no pids, hence the detour. For
--- nvim the pid returned is the server's, so its socket can be found.
---@param tty string|nil e.g. "/dev/ttys042"
---@return number|nil pid
---@return string command
local function tty_process(tty)
  if not tty or tty == '' then
    return nil, ''
  end

  local dev = tty:gsub('^/dev/', '')
  local output = vim.fn.system(string.format("ps -t '%s' -o pid=,comm=", dev))
  if vim.v.shell_error ~= 0 then
    return nil, ''
  end

  local first_pid, first_cmd
  for line in output:gmatch('[^\r\n]+') do
    local pid, comm = line:match('^%s*(%d+)%s+(.+)$')
    if pid then
      comm = vim.trim(comm):match('[^/]+$') or comm
      if comm == 'nvim' then
        return nvim_server_pid(tonumber(pid)), 'nvim'
      end
      if not first_pid then
        first_pid, first_cmd = tonumber(pid), comm
      end
    end
  end

  return first_pid, first_cmd or ''
end

--- Get information about a specific pane in the current tab.
--- Shape matches tmux-bridge.get_pane_info(): id, width, height, pid, command
--- (pid is the nvim pid when nvim is running in the pane, so the balancer can
--- find its server socket), plus left/top/is_active/is_zoomed.
---@param pane_id string|number|nil The pane ID (defaults to current)
---@return table|nil
function M.get_pane_info(pane_id)
  pane_id = pane_id and tostring(pane_id) or M.get_pane_id()
  if not pane_id then return nil end

  local panes = M.get_tab_panes()
  if not panes then return nil end

  for _, p in ipairs(panes) do
    if p.id == pane_id then
      if p.id == M.get_pane_id() then
        p.pid, p.command = vim.fn.getpid(), 'nvim'
      else
        p.pid, p.command = tty_process(p.tty)
      end
      p.pid = p.pid or 0
      return p
    end
  end

  return nil
end

--- Check if any pane in the current tab is zoomed
---@return boolean
function M.is_zoomed()
  local panes = M.get_tab_panes()
  if not panes then return false end

  for _, p in ipairs(panes) do
    if p.is_zoomed then return true end
  end
  return false
end

--- Get the current tab's dimensions (derived from pane geometry, since the
--- cli doesn't report tab size directly)
---@return table|nil
function M.get_window_size()
  local panes = M.get_tab_panes()
  if not panes or #panes == 0 then return nil end

  local width, height = 0, 0
  for _, p in ipairs(panes) do
    width = math.max(width, p.left + p.width)
    height = math.max(height, p.top + p.height)
  end
  return { width = width, height = height }
end

--- Resize the top-row panes toward the requested widths.
---
--- `adjust-pane-size` has three quirks this has to work around:
---   1. `--pane-id` only picks the tab; the resize applies to the tab's
---      active pane, so we activate panes as we go and restore focus after.
---   2. It moves the nearest horizontal split *enclosing* the active pane,
---      which may be that pane's left edge, right edge, or (for a pane deep
---      in one subtree) a boundary we can't reach from it at all.
---   3. It's relative, so each step needs a fresh listing to see where
---      things landed.
--- So we walk the boundaries left to right. For boundary k (between pane k
--- and k+1) we try pane k, then pane k+1, checking after each attempt that
--- pane k's left edge stayed put and its width moved the right way. A wrong
--- move is reverted; a boundary neither pane controls is skipped.
---
---@param targets table Ordered list of { id = pane_id, width = cols }
---@param threshold number|nil Skip boundaries whose error is <= this (default 0)
---@return number moved Number of boundaries adjusted
function M.resize_panes(targets, threshold)
  threshold = threshold or 0

  local want = {}
  for _, t in ipairs(targets) do
    want[tostring(t.id)] = t.width
  end

  local panes = M.get_top_row_panes(true)
  if not panes or #panes < 2 then return 0 end

  local original_active
  for _, p in ipairs(M.get_tab_panes() or {}) do
    if p.is_active then original_active = p.id end
  end

  local active = original_active
  local function activate(id)
    if id and active ~= id then
      M.cli('activate-pane --pane-id ' .. id)
      active = id
    end
  end

  local function adjust(id, dir, amount)
    activate(id)
    M.cli(string.format('adjust-pane-size --pane-id %s %s --amount %d', id, dir, amount))
    return M.get_top_row_panes(true)
  end

  local function same_layout(a, b)
    if not a or not b or #a ~= #b then return false end
    for i = 1, #a do
      if a[i].id ~= b[i].id or a[i].left ~= b[i].left or a[i].width ~= b[i].width then
        return false
      end
    end
    return true
  end

  local moved = 0
  for k = 1, #panes - 1 do
    local before = M.get_top_row_panes(true) or panes
    local pk, pk1 = before[k], before[k + 1]
    local target = pk and want[pk.id]

    if target and pk1 then
      local diff = target - pk.width
      if math.abs(diff) > threshold then
        local dir = diff > 0 and 'Right' or 'Left'
        local undo = diff > 0 and 'Left' or 'Right'
        local amount = math.abs(diff)

        for _, candidate in ipairs({ pk.id, pk1.id }) do
          local after = adjust(candidate, dir, amount)
          local ak = after and after[k]
          local landed = ak and ak.id == pk.id and ak.left == pk.left
            and ((diff > 0 and ak.width > pk.width) or (diff < 0 and ak.width < pk.width))

          if landed then
            moved = moved + 1
            break
          elseif after and not same_layout(before, after) then
            -- Moved the wrong boundary: put it back before trying the other side
            adjust(candidate, undo, amount)
          end
        end
      end
    end
  end

  activate(original_active)
  M.invalidate()
  if moved > 0 then
    M._last_resize_at = vim.loop.now()
  end
  return moved
end

-- Event names. The wezterm side emits the first three; the rest exist so
-- handlers written against tmux-bridge's names keep working.
M.events = {
  PANE_SPLIT = 'pane:split',
  PANE_KILLED = 'pane:killed',
  WINDOW_LAYOUT_CHANGED = 'window:layout-changed',

  PANE_EXITED = 'pane:exited',
  PANE_SELECTED = 'pane:selected',
  PANE_RESIZED = 'pane:resized',
  WINDOW_RESIZED = 'window:resized',
}

--- Create standard payload for wezterm events
---@return table
local function create_payload()
  return {
    pane_info = M.get_pane_info(),
    window_size = M.get_window_size(),
    all_panes = M.get_panes(),
    timestamp = os.time(),
    timestamp_ms = vim.loop.now(),
  }
end

--- Initialize the bridge
local function initialize()
  if M._initialized or not M.in_wezterm() then
    return
  end

  M._initialized = true

  vim.api.nvim_create_user_command('WeztermBridgeInfo', function()
    local info = {
      in_wezterm = M.in_wezterm(),
      pane_id = M.get_pane_id(),
      panes = M.get_top_row_panes(true),
      window_size = M.get_window_size(),
      handlers = vim.tbl_keys(M.handlers),
    }
    print(vim.inspect(info))
  end, {})
end

--- Single entry point for wezterm hook events
---@param event_type string The event type from the hook script (e.g., "pane:split")
function M._emit_from_hook(event_type)
  vim.schedule(function()
    -- Our own resize_panes() shows up as a layout change a poll later;
    -- re-balancing on that would just burn a few cli round-trips.
    if event_type == 'window:layout-changed' and M._last_resize_at
        and (vim.loop.now() - M._last_resize_at) < M.resize_echo_ms then
      return
    end
    M.invalidate()
    M.emit(event_type, create_payload())
  end)
end

initialize()

return M
