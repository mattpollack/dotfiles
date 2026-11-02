-- Neovim <-> Claude Code MCP bridge socket.
--
-- Starts an RPC server on a socket whose name is derived deterministically from
-- the current tmux session. The Claude Code MCP resolver
-- (config/claude/bin/nvim-mcp-resolve.sh) computes the *same* name from its own
-- tmux session, so Claude attaches to the right nvim without any discovery step.
--
--   /tmp/nvim-<session>.sock   (one canonical socket per tmux session)
--
-- Replaces the old manual <leader>mc toggle. See also autocmds.lua's Godot
-- server block, which follows the same stale-socket-cleanup pattern.

local M = {}

--- Run a tmux display-message query, returning the trimmed value or nil.
---@param fmt string tmux format string, e.g. '#{session_name}'
---@return string|nil
local function tmux_query(fmt)
  local out = vim.fn.system("tmux display-message -p '" .. fmt .. "'")
  if vim.v.shell_error ~= 0 then
    return nil
  end
  local value = vim.trim(out)
  if value == '' then
    return nil
  end
  return value
end

--- Is a live nvim server already listening on `path`?
--- (A stale socket file from a crashed nvim fails to connect and reads as dead.)
---@param path string
---@return boolean
local function socket_alive(path)
  local ok, chan = pcall(vim.fn.sockconnect, 'pipe', path, {})
  if ok and chan ~= 0 then
    pcall(vim.fn.chanclose, chan)
    return true
  end
  return false
end

--- Start the bridge socket for this tmux session.
function M.start()
  -- Only bridge when running inside tmux; the resolver keys off the session.
  if vim.env.TMUX == nil then
    return
  end

  local session = tmux_query('#{session_name}')
  if not session then
    return
  end

  local primary = '/tmp/nvim-' .. session .. '.sock'
  local path = primary

  if socket_alive(primary) then
    -- Another nvim already owns the session socket. Fall back to a pane-scoped
    -- path so we don't clobber it. Claude auto-targets the session socket, so
    -- this second instance won't be auto-attached (documented limitation).
    local pane = (vim.env.TMUX_PANE or 'x'):gsub('%%', '')
    path = '/tmp/nvim-' .. session .. '-' .. pane .. '.sock'
  elseif vim.fn.getftype(primary) == 'socket' then
    -- Reclaim a stale socket left behind by a crashed nvim.
    os.remove(primary)
  end

  local ok, result = pcall(vim.fn.serverstart, path)
  if ok and result ~= '' then
    M.socket = path
  else
    vim.notify('[nvim-mcp] Failed to start socket ' .. path, vim.log.levels.WARN)
  end
end

--- Stop the bridge socket and clean up.
function M.stop()
  if not M.socket then
    return
  end
  pcall(vim.fn.serverstop, M.socket)
  if vim.fn.getftype(M.socket) == 'socket' then
    os.remove(M.socket)
  end
  M.socket = nil
end

function M.setup()
  local group = vim.api.nvim_create_augroup('nvim-mcp-socket', { clear = true })
  vim.api.nvim_create_autocmd('VimEnter', { group = group, callback = M.start })
  vim.api.nvim_create_autocmd('VimLeavePre', { group = group, callback = M.stop })

  vim.api.nvim_create_user_command('NvimMcpSocket', function()
    print(M.socket and ('nvim MCP socket: ' .. M.socket) or 'nvim MCP socket: (not started)')
  end, {})
end

M.setup()

return M
