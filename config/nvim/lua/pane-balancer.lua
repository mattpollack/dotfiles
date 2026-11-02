--- pane-balancer.lua
--- Auto-balance multiplexer panes and nvim windows for equal horizontal spacing
--- Accounts for nested nvim windows within mux panes.
--- Works with tmux (via tmux-bridge) or WezTerm's native multiplexer (via
--- wezterm-bridge); whichever nvim is actually running inside is used.

local M = {}

--- Pick the multiplexer bridge for this nvim instance. tmux wins when both
--- are present (nvim inside tmux inside wezterm) since tmux owns the pane
--- nvim actually lives in; wezterm only sees the tmux client.
local function pick_bridge()
  local tmux = require('tmux-bridge')
  if tmux.in_tmux() then
    return tmux
  end

  local wezterm = require('wezterm-bridge')
  if wezterm.in_wezterm() then
    return wezterm
  end

  return nil
end

local bridge = pick_bridge()
M.bridge = bridge

local function in_mux()
  return bridge ~= nil
end

M.config = {
  enabled = true,
  paused = false, -- temporary pause state
  auto_balance = true,
  min_pane_width = 20, -- minimum width for any pane
  balance_threshold = 5, -- only balance if width difference > this value
  defer_window_events = 10, -- ms to defer window events (reduced from 50)
  defer_pane_events = 10, -- ms to defer pane events (reduced from 100)
  defer_resize_events = 10, -- ms to defer resize events (reduced from 50)
}

--- Cache for mux queries during a single balance operation
local mux_cache = {
  panes = nil,
  pane_info = {},
}

--- Find nvim socket for a given PID
---@param pid number The process ID
---@return string|nil socket_path
local function find_nvim_socket(pid)
  local socket_name = string.format('nvim.%d.0', pid)

  -- Try $TMPDIR first (macOS default)
  local tmpdir = vim.env.TMPDIR or '/tmp'
  local cmd = string.format("find '%s' -maxdepth 3 -name '%s' -type s 2>/dev/null | head -1", tmpdir, socket_name)
  local result = vim.fn.system(cmd)

  if vim.v.shell_error == 0 and result and result ~= '' then
    return vim.trim(result)
  end

  -- Try /tmp as fallback
  if tmpdir ~= '/tmp' then
    cmd = string.format("find /tmp -maxdepth 3 -name '%s' -type s 2>/dev/null | head -1", socket_name)
    result = vim.fn.system(cmd)

    if vim.v.shell_error == 0 and result and result ~= '' then
      return vim.trim(result)
    end
  end

  return nil
end

--- Query window count from another nvim instance via socket
---@param socket_path string The socket path
---@return number|nil window_count
local function query_nvim_window_count(socket_path)
  if not socket_path or socket_path == '' then
    return nil
  end

  -- Use a temporary file to get the result
  local tmp_file = vim.fn.tempname()
  local lua_cmd = string.format(
    "lua local wins = vim.api.nvim_tabpage_list_wins(0); local count = 0; " ..
    "for _, win in ipairs(wins) do " ..
    "local config = vim.api.nvim_win_get_config(win); " ..
    "if config.relative == '' then " ..
    "local pos = vim.api.nvim_win_get_position(win); " ..
    "if pos[1] == 0 then count = count + 1 end end end; " ..
    "local f = io.open('%s', 'w'); f:write(tostring(count)); f:close()",
    tmp_file
  )

  local cmd = string.format(
    "nvim --server '%s' --remote-send '<Cmd>%s<CR>' 2>/dev/null",
    socket_path, lua_cmd
  )

  vim.fn.system(cmd)

  -- Check if file is readable (removed blocking wait for better performance)
  if vim.fn.filereadable(tmp_file) == 1 then
    local content = vim.fn.readfile(tmp_file)[1]
    vim.fn.delete(tmp_file)
    return tonumber(content)
  end

  return nil
end

--- Cached wrapper for bridge.get_panes()
local function get_panes_cached()
  if mux_cache.panes then
    return mux_cache.panes
  end

  local panes = bridge.get_panes()
  mux_cache.panes = panes
  return panes
end

--- Cached wrapper for bridge.get_pane_info()
local function get_pane_info_cached(pane_id)
  if mux_cache.pane_info[pane_id] then
    return mux_cache.pane_info[pane_id]
  end

  local info = bridge.get_pane_info(pane_id)
  mux_cache.pane_info[pane_id] = info
  return info
end

--- Get top-level vertical split windows (non-floating, at the top row)
--- Returns list of window IDs that are top-level vertical splits, and the
--- total width already claimed by excluded fixed windows (quickfix, file
--- panels like diffview's, etc.) so callers can budget the remaining
--- space instead of dividing the full pane width among them.
--- Excludes fixed-size windows: those with 'winfixwidth' (the native "protect my
--- width" option — fixed-width sidebars like cairn's panel, file explorers,
--- diffview) or 'winfixheight' (quickfix, etc.). Their width is reserved so the
--- remaining windows split what's left, instead of being forced to equal shares.
local function get_top_level_vertical_windows()
  -- nvim_list_wins() returns windows across ALL tabpages, not just the
  -- current one; scope to the current tabpage so other tabs (e.g. the tab
  -- Diffview opens) don't pollute the balance calculation.
  local wins = vim.api.nvim_tabpage_list_wins(0)
  local candidates = {}
  local min_row = nil

  -- Collect all non-floating windows and find the top row. This is usually
  -- 0, but shifts down by 1 whenever a tabline is showing (e.g. Neovim's
  -- default 'showtabline=1' renders one as soon as a 2nd tab exists, which
  -- Diffview always creates) - hardcoding row 0 would then match nothing.
  for _, win in ipairs(wins) do
    local config = vim.api.nvim_win_get_config(win)
    if config.relative == '' then
      local pos = vim.api.nvim_win_get_position(win)
      if not min_row or pos[1] < min_row then
        min_row = pos[1]
      end
      table.insert(candidates, {
        id = win,
        row = pos[1],
        col = pos[2],
        width = vim.api.nvim_win_get_width(win),
      })
    end
  end

  local top_level_wins = {}
  local reserved_width = 0

  -- Exclude fixed-size windows: 'winfixwidth' (fixed-width sidebars) or
  -- 'winfixheight' (quickfix, etc.). Reserve their width; balance the rest.
  for _, c in ipairs(candidates) do
    if c.row == min_row then
      if vim.wo[c.id].winfixwidth or vim.wo[c.id].winfixheight then
        reserved_width = reserved_width + c.width
      else
        table.insert(top_level_wins, { id = c.id, col = c.col, width = c.width })
      end
    end
  end

  -- Sort by column position (left to right)
  table.sort(top_level_wins, function(a, b) return a.col < b.col end)

  return top_level_wins, reserved_width
end

--- Count top-level vertical windows
--- Only counts windows that should affect horizontal balancing
local function count_vertical_windows()
  local wins = get_top_level_vertical_windows()
  return #wins
end

--- Get all nvim instances running in mux panes
--- Returns a map of pane_id -> nvim_window_count
local function get_nvim_instances_in_panes()
  if not in_mux() then
    return {}
  end

  local panes = get_panes_cached()
  if not panes then return {} end

  local nvim_panes = {}
  local current_pane = bridge.get_pane_id()

  for _, pane_id in ipairs(panes) do
    local pane_info = get_pane_info_cached(pane_id)

    if pane_info and pane_info.command == 'nvim' then
      if pane_id == current_pane then
        -- For current pane, count vertical non-floating windows
        local win_count = count_vertical_windows()
        nvim_panes[pane_id] = win_count
      else
        -- For other panes, try to query via socket
        local socket = find_nvim_socket(pane_info.pid)
        if socket then
          local win_count = query_nvim_window_count(socket)
          if win_count then
            nvim_panes[pane_id] = win_count
          else
            nvim_panes[pane_id] = 1
          end
        else
          nvim_panes[pane_id] = 1
        end
      end
    end
  end

  return nvim_panes
end

--- Calculate total logical panes
--- Each mux pane with nvim contributes its window count
--- Each mux pane without nvim contributes 1
local function calculate_logical_panes()
  if not in_mux() then
    local vertical_wins = count_vertical_windows()
    return {
      total_logical_panes = vertical_wins,
      mux_panes = {},
      current_pane_windows = vertical_wins,
    }
  end

  local panes = get_panes_cached()

  if not panes or #panes == 0 then
    return {
      total_logical_panes = 1,
      mux_panes = {},
      current_pane_windows = 1,
    }
  end

  local nvim_panes = get_nvim_instances_in_panes()

  local current_pane = bridge.get_pane_id()
  local total_logical = 0
  local mux_pane_info = {}

  for _, pane_id in ipairs(panes) do
    local nvim_windows = nvim_panes[pane_id] or 0
    local logical_count = nvim_windows > 0 and nvim_windows or 1

    mux_pane_info[pane_id] = {
      nvim_windows = nvim_windows,
      logical_panes = logical_count,
      is_current = pane_id == current_pane,
    }

    total_logical = total_logical + logical_count
  end

  return {
    total_logical_panes = total_logical,
    mux_panes = mux_pane_info,
    current_pane_windows = nvim_panes[current_pane] or 1,
    num_mux_panes = #panes,
  }
end

--- Get the total available width for horizontal balancing
local function get_total_width()
  if not in_mux() then
    return vim.o.columns
  end

  local window_size = bridge.get_window_size()
  return window_size and window_size.width or vim.o.columns
end

--- Balance nvim windows within the current pane
--- Only balances top-level vertical splits
local function balance_nvim_windows()
  local top_level_wins, reserved_width = get_top_level_vertical_windows()

  if #top_level_wins <= 1 then
    return
  end

  -- Calculate equal width for each top-level vertical window, after
  -- subtracting space already claimed by fixed-width sidebars/panels
  -- (e.g. diffview's file panel) that were excluded above.
  local total_width = vim.o.columns - reserved_width
  local target_width = math.floor(total_width / #top_level_wins)

  for _, win_info in ipairs(top_level_wins) do
    -- Check if resize is needed based on threshold
    local width_diff = math.abs(win_info.width - target_width)
    if width_diff > M.config.balance_threshold then
      pcall(vim.api.nvim_win_set_width, win_info.id, target_width)
    end
  end
end

--- Resize mux panes based on logical pane distribution
local function balance_mux_panes(layout_info)
  if not in_mux() then
    return
  end

  local total_width = get_total_width()
  if not total_width or total_width < M.config.min_pane_width then
    return
  end

  -- Get pane list (will use cached version)
  local current_panes = get_panes_cached()
  if not current_panes or #current_panes < 2 then
    return
  end

  local total_logical = layout_info.total_logical_panes

  -- Each pane separator takes a column; budget what's left among the panes.
  local usable_width = total_width - (#current_panes - 1)

  -- Target width for each pane is proportional to its logical pane count.
  -- Keep the bridge's pane order (left to right for wezterm) since
  -- resize_panes may need it.
  local targets = {}
  for _, pane_id in ipairs(current_panes) do
    local info = layout_info.mux_panes[pane_id]
    if info then
      local proportion = info.logical_panes / total_logical
      local target_width = math.floor(usable_width * proportion)
      target_width = math.max(target_width, M.config.min_pane_width)
      table.insert(targets, { id = pane_id, width = target_width })
    end
  end

  if #targets > 1 then
    bridge.resize_panes(targets, M.config.balance_threshold)
  end
end

--- Debounce timer
local balance_timer = nil
local balance_due = 0

--- Main balance function
function M.balance()
  if not M.config.enabled or M.config.paused then
    return
  end

  -- Clear cache at start of each balance operation
  mux_cache.panes = nil
  mux_cache.pane_info = {}

  -- Calculate the layout
  local layout_info = calculate_logical_panes()

  -- Balance nvim windows first (within current pane)
  balance_nvim_windows()

  -- Then balance mux panes based on logical distribution
  -- Skip while a pane is zoomed: resizing would kick the mux out of zoom
  if in_mux() and layout_info.num_mux_panes and layout_info.num_mux_panes > 1 and not bridge.is_zoomed() then
    balance_mux_panes(layout_info)
  end
end

--- Debounced balance function. Repeated calls coalesce into one balance;
--- a later call never pulls the pending balance earlier than an existing
--- longer delay asked for (e.g. pane:killed's extra settling time).
---@param delay number|nil Delay in ms (uses config default if nil)
function M.balance_debounced(delay)
  delay = delay or M.config.defer_pane_events

  local now = vim.loop.now()
  if balance_timer then
    vim.fn.timer_stop(balance_timer)
    delay = math.max(delay, balance_due - now)
  end
  balance_due = now + delay

  balance_timer = vim.fn.timer_start(delay, function()
    balance_timer = nil
    M.balance()
  end)
end

--- Get current layout info for debugging
function M.get_layout_info()
  local layout = calculate_logical_panes()
  return {
    mux = bridge and bridge.name or nil,
    in_tmux = bridge ~= nil and bridge.name == 'tmux',
    in_wezterm = bridge ~= nil and bridge.name == 'wezterm',
    total_width = get_total_width(),
    layout = layout,
  }
end

--- Setup event handlers for auto-balancing
local function setup_auto_balance()
  if not M.config.auto_balance then
    return
  end

  -- Track the previous top-level window count
  local prev_top_level_count = count_vertical_windows()

  -- Balance on nvim window splits/closes
  vim.api.nvim_create_autocmd({ 'WinNew', 'WinClosed' }, {
    group = vim.api.nvim_create_augroup('PaneBalancer', { clear = true }),
    callback = function()
      -- Defer to avoid conflicts with window creation
      vim.defer_fn(function()
        local current_top_level_count = count_vertical_windows()

        -- Only balance if the top-level window count changed
        if current_top_level_count ~= prev_top_level_count then
          prev_top_level_count = current_top_level_count
          M.balance()
        end
      end, M.config.defer_window_events)
    end,
  })

  -- Balance whenever the active tab changes, regardless of how it happened
  -- (gt/gT, :tabnext, our <leader>t keymaps, mouse click, etc.) - a
  -- different tab can need rebalancing even when its window count happens
  -- to match the previous tab's, so this isn't gated on count comparison.
  vim.api.nvim_create_autocmd('TabEnter', {
    group = vim.api.nvim_create_augroup('PaneBalancerTab', { clear = true }),
    callback = function()
      vim.defer_fn(M.balance, M.config.defer_window_events)
    end,
  })

  -- Balance on mux pane events (via whichever bridge is active). These go
  -- through the debouncer because a single split typically arrives as a
  -- hook event *and* a VimResized, and a wezterm balance pass costs a few
  -- hundred ms of cli round-trips.
  if in_mux() then
    bridge.on('pane:split', 'pane-balancer', function()
      M.balance_debounced(M.config.defer_pane_events)
    end)

    -- For pane removal, use a longer delay to ensure the mux has updated its state
    bridge.on('pane:killed', 'pane-balancer', function()
      M.balance_debounced(M.config.defer_pane_events + 50)
    end)

    bridge.on('pane:exited', 'pane-balancer', function()
      M.balance_debounced(M.config.defer_pane_events + 50)
    end)

    -- Balance on pane zoom toggle / manual resize (fires as a window layout change)
    bridge.on('window:layout-changed', 'pane-balancer', function()
      M.balance_debounced(M.config.defer_pane_events)
    end)

    -- Balance on window resize
    vim.api.nvim_create_autocmd('VimResized', {
      group = vim.api.nvim_create_augroup('PaneBalancerResize', { clear = true }),
      callback = function()
        M.balance_debounced(M.config.defer_resize_events)
      end,
    })
  end
end

--- Initialize the plugin
function M.setup(opts)
  M.config = vim.tbl_deep_extend('force', M.config, opts or {})

  -- Create user commands
  vim.api.nvim_create_user_command('PaneBalance', function()
    M.balance()
  end, { desc = 'Balance mux panes and nvim windows' })

  vim.api.nvim_create_user_command('PaneBalanceInfo', function()
    local info = M.get_layout_info()
    print(vim.inspect(info))
  end, { desc = 'Show pane balancer layout info' })

  vim.api.nvim_create_user_command('PaneBalanceToggle', function()
    M.config.enabled = not M.config.enabled
    print('Pane balancer:', M.config.enabled and 'enabled' or 'disabled')
  end, { desc = 'Toggle pane balancer' })

  vim.api.nvim_create_user_command('PaneBalancePause', function()
    M.config.paused = not M.config.paused
    print('Pane balancer:', M.config.paused and 'paused' or 'unpaused')
  end, { desc = 'Toggle pause/unpause pane balancer' })

  -- Setup auto-balancing
  setup_auto_balance()
end

return M
