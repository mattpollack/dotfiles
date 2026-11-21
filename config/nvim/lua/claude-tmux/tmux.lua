-- Thin wrapper around the tmux CLI. Used both inside the editor and by the
-- MCP server (which runs as `nvim -l`), so it must not depend on editor state.
local M = {}

---@param args string[]
---@param stdin string|nil
---@return string|nil out, string|nil err
function M.run(args, stdin)
  local ok, res = pcall(function()
    return vim.system(vim.list_extend({ 'tmux' }, args), { text = true, stdin = stdin }):wait(3000)
  end)
  if not ok then
    return nil, tostring(res)
  end
  if res.code ~= 0 then
    return nil, vim.trim(res.stderr or '')
  end
  return vim.trim(res.stdout or ''), nil
end

---@return string|nil
function M.display(target, fmt)
  return M.run({ 'display-message', '-p', '-t', target, fmt })
end

--- Session/window ids of a pane.
---@return {pane:string, session:string, window:string, window_active:boolean}|nil
function M.pane_info(pane)
  local out = M.display(pane, '#{pane_id}\t#{session_id}\t#{window_id}\t#{window_active}')
  if not out or out == '' then
    return nil
  end
  local p = vim.split(out, '\t')
  return { pane = p[1], session = p[2], window = p[3], window_active = p[4] == '1' }
end

--- All panes in a session.
---@return {pane:string, pid:integer, cmd:string, window:string, active:boolean}[]
function M.list_panes(session)
  local out = M.run({
    'list-panes', '-s', '-t', session,
    '-F', '#{pane_id}\t#{pane_pid}\t#{pane_current_command}\t#{window_id}\t#{pane_active}\t#{pane_current_path}',
  })
  local panes = {}
  for line in (out or ''):gmatch('[^\n]+') do
    local p = vim.split(line, '\t')
    panes[#panes + 1] = { pane = p[1], pid = tonumber(p[2]), cmd = p[3], window = p[4], active = p[5] == '1', path = p[6] }
  end
  return panes
end

local function ppid_of(pid)
  local r = vim.system({ 'ps', '-o', 'ppid=', '-p', tostring(pid) }, { text = true }):wait()
  return tonumber(vim.trim(r.stdout or ''))
end

--- Pane the current process lives in. Uses $TMUX_PANE, falling back to
--- walking the process tree (in case the env var was not inherited).
---@return string|nil
function M.current_pane()
  if vim.env.TMUX_PANE and vim.env.TMUX_PANE ~= '' then
    return vim.env.TMUX_PANE
  end
  local out = M.run({ 'list-panes', '-a', '-F', '#{pane_pid} #{pane_id}' })
  if not out then
    return nil
  end
  local by_pid = {}
  for pid, pane in out:gmatch('(%d+) (%%%d+)') do
    by_pid[tonumber(pid)] = pane
  end
  local pid = vim.uv.os_getpid()
  for _ = 1, 32 do
    if not pid or pid <= 1 then
      break
    end
    if by_pid[pid] then
      return by_pid[pid]
    end
    pid = ppid_of(pid)
  end
  return nil
end

--- Paste text into a pane using bracketed paste (multi-line safe).
function M.paste(pane, text)
  local _, err = M.run({ 'load-buffer', '-b', 'claude-tmux', '-' }, text)
  if err then
    return false, err
  end
  _, err = M.run({ 'paste-buffer', '-d', '-p', '-b', 'claude-tmux', '-t', pane })
  return err == nil, err
end

function M.send_keys(pane, ...)
  return M.run(vim.list_extend({ 'send-keys', '-t', pane }, { ... }))
end

--- Bring a pane's window to the front and focus the pane.
function M.focus(pane)
  M.run({ 'select-window', '-t', pane })
  M.run({ 'select-pane', '-t', pane })
end

return M
