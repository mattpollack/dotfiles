-- Neovim -> Claude Code: locate the Claude pane in this tmux session and
-- paste prompts / @file references into it.
local config = require('claude-tmux.config')
local registry = require('claude-tmux.registry')
local tmux = require('claude-tmux.tmux')

local M = {}
M.target = nil -- last chosen pane

local function looks_like_claude(cmd)
  -- Claude Code's native binary sets its process title to its version.
  return cmd == 'claude' or cmd:match('^%d+%.%d+%.%d+$') ~= nil
end

--- Find Claude Code panes in the current tmux session.
---@return {pane:string, cwd?:string, window:string, source:string}[]
function M.find()
  local mine = vim.env.TMUX_PANE
  if not mine then
    return {}
  end
  local info = tmux.pane_info(mine)
  if not info then
    return {}
  end
  local panes = {}
  for _, p in ipairs(tmux.list_panes(info.session)) do
    panes[p.pane] = p
  end

  local found, seen = {}, {}
  -- 1. Panes registered by our MCP server (exact).
  for _, c in ipairs(registry.list('claude')) do
    local p = panes[c.pane]
    if p and c.pane ~= mine and not seen[c.pane] then
      seen[c.pane] = true
      found[#found + 1] = { pane = c.pane, cwd = c.cwd, window = p.window, source = 'mcp' }
    end
  end
  -- 2. Heuristic: process name.
  for id, p in pairs(panes) do
    if id ~= mine and not seen[id] and looks_like_claude(p.cmd) then
      seen[id] = true
      found[#found + 1] = { pane = id, cwd = p.path, window = p.window, source = 'process' }
    end
  end
  table.sort(found, function(a, b)
    local aw, bw = a.window == info.window, b.window == info.window
    if aw ~= bw then
      return aw
    end
    return a.pane < b.pane
  end)
  return found
end

--- Resolve the Claude pane, prompting if ambiguous.
---@param cb fun(target:{pane:string, cwd?:string})
function M.with_target(cb)
  if not vim.env.TMUX then
    return vim.notify('claude-tmux: not running inside tmux', vim.log.levels.ERROR)
  end
  local found = M.find()
  if #found == 0 then
    return vim.notify('claude-tmux: no Claude Code pane found in this tmux session', vim.log.levels.WARN)
  end
  if M.target then
    for _, f in ipairs(found) do
      if f.pane == M.target then
        return cb(f)
      end
    end
  end
  -- Unambiguous picks: the only candidate, the only one in this tmux window,
  -- or the only one registered through the MCP server.
  local function only(pred)
    local hit
    for _, f in ipairs(found) do
      if pred(f) then
        if hit then
          return nil
        end
        hit = f
      end
    end
    return hit
  end
  local my_window = (tmux.pane_info(vim.env.TMUX_PANE) or {}).window
  local pick = (#found == 1 and found[1])
    or only(function(f) return f.window == my_window end)
    or only(function(f) return f.source == 'mcp' end)
  if pick then
    M.target = pick.pane
    return cb(pick)
  end
  vim.ui.select(found, {
    prompt = 'Claude Code pane',
    format_item = function(f)
      return string.format('%s  %s  (%s)', f.pane, f.cwd or '', f.source)
    end,
  }, function(choice)
    if choice then
      M.target = choice.pane
      cb(choice)
    end
  end)
end

--- Build an @-reference (or inline code block for unsaved/unnamed buffers).
---@param buf integer
---@param range {[1]:integer,[2]:integer}|nil 1-based inclusive
---@param claude_cwd string|nil
function M.reference(buf, range, claude_cwd)
  local name = vim.api.nvim_buf_get_name(buf)
  if name ~= '' and not vim.bo[buf].modified then
    -- Resolve symlinks on both sides (e.g. ~/.config/nvim -> dotfiles repo).
    local real = vim.uv.fs_realpath(name) or name
    local base = claude_cwd and (vim.uv.fs_realpath(claude_cwd) or claude_cwd)
    local rel = real
    if base and vim.startswith(real, base .. '/') then
      rel = real:sub(#base + 2)
    end
    if range then
      local suffix = range[1] == range[2] and ('#L' .. range[1]) or ('#L' .. range[1] .. '-' .. range[2])
      return '@' .. rel .. suffix
    end
    return '@' .. rel
  end
  -- Unsaved changes: Claude would read the stale file on disk, so inline it.
  local s, e = range and range[1] or 1, range and range[2] or vim.api.nvim_buf_line_count(buf)
  local lines = vim.api.nvim_buf_get_lines(buf, s - 1, e, false)
  local label = name ~= '' and vim.fn.fnamemodify(name, ':.') or '[unnamed buffer]'
  return string.format('From %s (lines %d-%d, unsaved):\n```%s\n%s\n```\n',
    label, s, e, vim.bo[buf].filetype, table.concat(lines, '\n'))
end

--- Paste text into Claude. If `submit`, press Enter afterwards.
function M.paste(target, text, submit)
  local ok, err = tmux.paste(target.pane, text)
  if not ok then
    return vim.notify('claude-tmux: paste failed: ' .. tostring(err), vim.log.levels.ERROR)
  end
  if submit then
    vim.defer_fn(function()
      tmux.send_keys(target.pane, 'Enter')
    end, config.options.send.submit_delay_ms)
  end
end

--- Paste a reference into Claude (optionally with a message) and either
--- submit it or focus Claude so the user can keep typing.
function M.send(buf, range, message)
  M.with_target(function(t)
    local ref = M.reference(buf, range, t.cwd)
    if message and message ~= '' then
      M.paste(t, ref .. ' ' .. message, true)
    else
      M.paste(t, ref .. ' ', false)
      tmux.focus(t.pane)
    end
  end)
end

function M.focus()
  M.with_target(function(t)
    tmux.focus(t.pane)
  end)
end

return M
