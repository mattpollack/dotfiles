-- File-based discovery registry shared between Neovim instances and the MCP
-- server(s) that Claude Code launches. Each live process writes
--   <state>/claude-tmux/<kind>-<pid>.json
-- and entries whose pid is gone are pruned on read.
local M = {}

M.dir = vim.fn.stdpath('state') .. '/claude-tmux'

local function path(kind, pid)
  return string.format('%s/%s-%d.json', M.dir, kind, pid)
end

local function alive(pid)
  return pid and vim.uv.kill(pid, 0) == 0
end

function M.write(kind, pid, data)
  vim.fn.mkdir(M.dir, 'p')
  local file = path(kind, pid)
  local tmp = file .. '.tmp'
  local fd = io.open(tmp, 'w')
  if not fd then
    return
  end
  fd:write(vim.json.encode(data))
  fd:close()
  os.rename(tmp, file)
end

function M.remove(kind, pid)
  os.remove(path(kind, pid))
end

---@param kind 'nvim'|'claude'
---@return table[]
function M.list(kind)
  local out = {}
  if vim.fn.isdirectory(M.dir) == 0 then
    return out
  end
  for name in vim.fs.dir(M.dir) do
    local pid = tonumber(name:match('^' .. kind .. '%-(%d+)%.json$'))
    if pid then
      local file = M.dir .. '/' .. name
      if not alive(pid) then
        os.remove(file)
      else
        local fd = io.open(file, 'r')
        if fd then
          local ok, data = pcall(vim.json.decode, fd:read('*a'))
          fd:close()
          if ok and type(data) == 'table' then
            data.pid = pid
            out[#out + 1] = data
          end
        end
      end
    end
  end
  return out
end

return M
