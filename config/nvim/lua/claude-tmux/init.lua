local config = require('claude-tmux.config')

local M = {}

M.root = vim.fs.dirname(vim.fs.dirname(vim.fs.dirname(debug.getinfo(1, 'S').source:sub(2))))

---------------------------------------------------------------------------
-- Registration: advertise this Neovim to the MCP server(s)
---------------------------------------------------------------------------
local function register()
  local pane = vim.env.TMUX_PANE
  if not pane then
    return
  end
  if vim.v.servername == '' then
    vim.fn.serverstart()
  end
  local info = require('claude-tmux.tmux').pane_info(pane) or {}
  require('claude-tmux.registry').write('nvim', vim.fn.getpid(), {
    server = vim.v.servername,
    pane = pane,
    session = info.session,
    window = info.window,
    cwd = vim.fn.getcwd(),
    focused_at = os.time(),
  })
end

local function setup_registration()
  if not vim.env.TMUX_PANE then
    return
  end
  register()
  local g = vim.api.nvim_create_augroup('ClaudeTmuxRegistry', { clear = true })
  local pending = false
  vim.api.nvim_create_autocmd({ 'FocusGained', 'DirChanged', 'VimResume' }, {
    group = g,
    callback = function()
      if pending then
        return
      end
      pending = true
      vim.defer_fn(function()
        pending = false
        register()
      end, 50)
    end,
  })
  vim.api.nvim_create_autocmd('VimLeavePre', {
    group = g,
    callback = function()
      require('claude-tmux.registry').remove('nvim', vim.fn.getpid())
    end,
  })
end

---------------------------------------------------------------------------
-- Auto reload of files edited by Claude
---------------------------------------------------------------------------
local reload_timer
local function setup_reload()
  if not config.options.auto_reload then
    return
  end
  vim.o.autoread = true
  local function check()
    local mode = vim.api.nvim_get_mode().mode
    if mode:sub(1, 1) == 'c' or vim.fn.getcmdwintype() ~= '' then
      return
    end
    pcall(vim.cmd, 'silent! checktime')
  end
  vim.api.nvim_create_autocmd({ 'FocusGained', 'BufEnter', 'CursorHold' }, {
    group = vim.api.nvim_create_augroup('ClaudeTmuxReload', { clear = true }),
    callback = check,
  })
  if reload_timer then
    reload_timer:stop()
  end
  reload_timer = vim.uv.new_timer()
  reload_timer:start(config.options.reload_interval_ms, config.options.reload_interval_ms, vim.schedule_wrap(check))
end

---------------------------------------------------------------------------
-- Commands & keymaps
---------------------------------------------------------------------------
local function range_of(opts)
  if opts.range and opts.range > 0 then
    return { opts.line1, opts.line2 }
  end
end

--- Current visual selection as a line range (call while in visual mode).
local function visual_range()
  local a, b = vim.fn.line('v'), vim.fn.line('.')
  vim.api.nvim_feedkeys(vim.keycode('<Esc>'), 'nx', false)
  return { math.min(a, b), math.max(a, b) }
end

local function install_mcp(scope)
  local server = M.root .. '/mcp/server.lua'
  local nvim = vim.v.progpath
  local cmd = { config.options.claude_cmd, 'mcp', 'add', '--scope', scope or 'user', 'nvim', '--', nvim, '--clean', '-l', server }
  local res = vim.system(cmd, { text = true }):wait()
  local msg = vim.trim((res.stdout or '') .. (res.stderr or ''))
  vim.notify(table.concat(cmd, ' ') .. '\n' .. msg, res.code == 0 and vim.log.levels.INFO or vim.log.levels.ERROR)
end

local function status()
  local send = require('claude-tmux.send')
  local lines = {
    '# claude-tmux',
    '',
    '- tmux pane: ' .. tostring(vim.env.TMUX_PANE),
    '- nvim server: ' .. vim.v.servername,
    '- MCP server: `' .. M.root .. '/mcp/server.lua`',
    '- pending inline requests: ' .. require('claude-tmux.inline').pending(),
    '',
    '## Claude Code panes in this session',
  }
  local found = send.find()
  if #found == 0 then
    lines[#lines + 1] = '- none found'
  end
  for _, f in ipairs(found) do
    lines[#lines + 1] = string.format('- %s (%s)%s %s', f.pane, f.source, f.pane == send.target and ' [target]' or '', f.cwd or '')
  end
  lines[#lines + 1] = ''
  lines[#lines + 1] = '_source = mcp means Claude can also control this editor; source = process means only Neovim -> Claude works (run :ClaudeInstallMcp and restart Claude)._'
  local ui = require('claude-tmux.ui')
  local buf, w, h = ui.scratch(table.concat(lines, '\n'), 'markdown')
  ui.open(buf, { title = 'claude-tmux', width = w + 2, height = h })
end

local function create_commands()
  local cmd = vim.api.nvim_create_user_command
  cmd('ClaudeInline', function(o)
    require('claude-tmux.inline').prompt(range_of(o))
  end, { range = true, desc = 'Claude: generate at cursor / rewrite range' })
  cmd('ClaudeInlineCancel', function(o)
    require('claude-tmux.inline').cancel(not o.bang and vim.api.nvim_get_current_buf() or nil)
  end, { bang = true, desc = 'Claude: cancel inline requests (! = all buffers)' })
  cmd('ClaudeSend', function(o)
    require('claude-tmux.send').send(vim.api.nvim_get_current_buf(), range_of(o), o.args)
  end, { range = true, nargs = '*', desc = 'Claude: send @file reference (+ message) to Claude Code' })
  cmd('ClaudeAsk', function(o)
    local buf, range = vim.api.nvim_get_current_buf(), range_of(o)
    if o.args ~= '' then
      return require('claude-tmux.send').send(buf, range, o.args)
    end
    require('claude-tmux.ui').input('Ask Claude', function(text)
      require('claude-tmux.send').send(buf, range, text)
    end)
  end, { range = true, nargs = '*', desc = 'Claude: ask about file/selection' })
  cmd('ClaudeFocus', function()
    require('claude-tmux.send').focus()
  end, { desc = 'Claude: focus Claude Code pane' })
  cmd('ClaudeTarget', function()
    require('claude-tmux.send').target = nil
    require('claude-tmux.send').with_target(function(t)
      vim.notify('claude-tmux: target ' .. t.pane)
    end)
  end, { desc = 'Claude: choose Claude Code pane' })
  cmd('ClaudeStatus', status, { desc = 'Claude: show connection status' })
  cmd('ClaudeInstallMcp', function(o)
    install_mcp(o.args ~= '' and o.args or 'user')
  end, { nargs = '?', complete = function() return { 'user', 'project', 'local' } end, desc = 'Claude: register MCP server' })
end

local function create_keymaps()
  local km = config.options.keymaps
  if not km then
    return
  end
  local map = function(mode, lhs, rhs, desc)
    if lhs then
      vim.keymap.set(mode, lhs, rhs, { desc = desc })
    end
  end
  map('n', km.inline, function() require('claude-tmux.inline').prompt() end, 'Claude: inline generate')
  map('x', km.inline, function() require('claude-tmux.inline').prompt(visual_range()) end, 'Claude: inline rewrite')
  map('n', km.ask, '<cmd>ClaudeAsk<cr>', 'Claude: ask about file')
  map('x', km.ask, function()
    local r, buf = visual_range(), vim.api.nvim_get_current_buf()
    require('claude-tmux.ui').input('Ask Claude', function(text)
      require('claude-tmux.send').send(buf, r, text)
    end)
  end, 'Claude: ask about selection')
  map('n', km.send, '<cmd>ClaudeSend<cr>', 'Claude: send file reference')
  map('x', km.send, function()
    require('claude-tmux.send').send(vim.api.nvim_get_current_buf(), visual_range())
  end, 'Claude: send selection reference')
  map('n', km.focus, '<cmd>ClaudeFocus<cr>', 'Claude: focus pane')
  map('n', km.cancel, '<cmd>ClaudeInlineCancel<cr>', 'Claude: cancel inline')
end

function M.setup(opts)
  config.set(opts)
  create_commands()
  create_keymaps()
  setup_registration()
  setup_reload()
end

return M
