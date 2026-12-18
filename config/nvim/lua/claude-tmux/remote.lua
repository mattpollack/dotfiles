-- Handlers executed *inside the editor* on behalf of Claude Code.
-- The MCP server calls `require('claude-tmux.remote').call(name, args)` over
-- Neovim's msgpack-RPC socket.
local tmux = require('claude-tmux.tmux')
local ui = require('claude-tmux.ui')

local M = {}
local ns = vim.api.nvim_create_namespace('claude-tmux-remote')
local MAX_TEXT_LINES = 400

local function is_float(win)
  return vim.api.nvim_win_get_config(win).relative ~= ''
end

--- A normal (non-float, file) window to show files in.
local function main_win()
  local cur = vim.api.nvim_get_current_win()
  local function ok(w)
    return not is_float(w) and vim.bo[vim.api.nvim_win_get_buf(w)].buftype == ''
  end
  if ok(cur) then
    return cur
  end
  for _, w in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
    if ok(w) then
      return w
    end
  end
  for _, w in ipairs(vim.api.nvim_tabpage_list_wins(0)) do
    if not is_float(w) then
      return w
    end
  end
  return cur
end

--- Make sure the user can actually see Neovim. If `focus`, also move tmux
--- keyboard focus to the Neovim pane. If Neovim lives in a tmux window that is
--- not currently shown, switch to it (otherwise the visual would be invisible).
local function reveal(focus)
  local pane = vim.env.TMUX_PANE
  if not pane then
    return
  end
  local info = tmux.pane_info(pane)
  if focus or (info and not info.window_active) then
    tmux.focus(pane)
  end
  vim.cmd('redraw')
end

local function buf_text(buf, s, e)
  local lines = vim.api.nvim_buf_get_lines(buf, s, e, false)
  local truncated = false
  if #lines > MAX_TEXT_LINES then
    lines = vim.list_slice(lines, 1, MAX_TEXT_LINES)
    truncated = true
  end
  return table.concat(lines, '\n'), truncated
end

local function selection(buf, win)
  local mode = vim.api.nvim_get_mode().mode
  local s, e
  if mode:match('^[vV\22]') and vim.api.nvim_get_current_win() == win then
    s = vim.fn.getpos('v')[2]
    e = vim.fn.getpos('.')[2]
  else
    s = vim.api.nvim_buf_get_mark(buf, '<')[1]
    e = vim.api.nvim_buf_get_mark(buf, '>')[1]
  end
  if not s or s == 0 or e == 0 then
    return nil
  end
  if s > e then
    s, e = e, s
  end
  local text, truncated = buf_text(buf, s - 1, e)
  return {
    active = mode:match('^[vV\22]') ~= nil,
    start_line = s,
    end_line = e,
    text = text,
    truncated = truncated or nil,
  }
end

M.tools = {}

function M.tools.open_file(a)
  local path = vim.fn.fnamemodify(a.path, ':p')
  local win = main_win()
  vim.api.nvim_set_current_win(win)
  vim.cmd('drop ' .. vim.fn.fnameescape(path))
  local buf = vim.api.nvim_get_current_buf()
  local count = vim.api.nvim_buf_line_count(buf)
  if a.line then
    local line = math.max(1, math.min(a.line, count))
    vim.api.nvim_win_set_cursor(0, { line, math.max(0, (a.column or 1) - 1) })
    vim.cmd('normal! zz')
    local last = math.max(line, math.min(a.end_line or line, count))
    vim.api.nvim_buf_clear_namespace(buf, ns, 0, -1)
    vim.api.nvim_buf_set_extmark(buf, ns, line - 1, 0, {
      end_row = last - 1,
      end_col = #(vim.api.nvim_buf_get_lines(buf, last - 1, last, false)[1] or ''),
      hl_group = 'Visual',
      hl_eol = true,
      strict = false,
    })
    vim.defer_fn(function()
      if vim.api.nvim_buf_is_valid(buf) then
        vim.api.nvim_buf_clear_namespace(buf, ns, 0, -1)
      end
    end, 4000)
  end
  reveal(a.focus)
  return { opened = path, line_count = count }
end

function M.tools.get_editor_state()
  local win = main_win()
  local buf = vim.api.nvim_win_get_buf(win)
  local cursor = vim.api.nvim_win_get_cursor(win)
  local visible = vim.api.nvim_win_call(win, function()
    return { vim.fn.line('w0'), vim.fn.line('w$') }
  end)
  local first, last = visible[1], visible[2]
  local buffers = {}
  for _, b in ipairs(vim.api.nvim_list_bufs()) do
    if vim.bo[b].buflisted and vim.api.nvim_buf_get_name(b) ~= '' then
      buffers[#buffers + 1] = {
        path = vim.api.nvim_buf_get_name(b),
        modified = vim.bo[b].modified,
        visible = #vim.fn.win_findbuf(b) > 0,
      }
    end
  end
  return {
    cwd = vim.fn.getcwd(),
    mode = vim.api.nvim_get_mode().mode,
    current_file = {
      path = vim.api.nvim_buf_get_name(buf),
      filetype = vim.bo[buf].filetype,
      modified = vim.bo[buf].modified,
      line_count = vim.api.nvim_buf_line_count(buf),
      cursor = { line = cursor[1], column = cursor[2] + 1 },
      visible_lines = { first = first, last = last },
    },
    selection = selection(buf, win),
    buffers = buffers,
  }
end

function M.tools.get_buffer(a)
  local buf = a.path and vim.fn.bufnr(vim.fn.fnamemodify(a.path, ':p')) or vim.api.nvim_win_get_buf(main_win())
  if buf == -1 or not vim.api.nvim_buf_is_loaded(buf) then
    error('buffer not loaded: ' .. tostring(a.path))
  end
  local s = math.max(1, a.start_line or 1)
  local e = a.end_line or vim.api.nvim_buf_line_count(buf)
  local lines = vim.api.nvim_buf_get_lines(buf, s - 1, e, false)
  for i, l in ipairs(lines) do
    lines[i] = string.format('%6d\t%s', s + i - 1, l)
  end
  return table.concat(lines, '\n')
end

function M.tools.get_diagnostics(a)
  local buf
  if a.path then
    buf = vim.fn.bufnr(vim.fn.fnamemodify(a.path, ':p'))
    if buf == -1 then
      return 'File is not open in Neovim; no diagnostics available.'
    end
  end
  local out = {}
  for _, d in ipairs(vim.diagnostic.get(buf)) do
    if #out >= 200 then
      break
    end
    out[#out + 1] = string.format('%s:%d:%d [%s] %s%s',
      vim.fn.fnamemodify(vim.api.nvim_buf_get_name(d.bufnr), ':.'),
      d.lnum + 1, d.col + 1,
      vim.diagnostic.severity[d.severity] or '?',
      d.message:gsub('\n', ' '),
      d.source and (' (' .. d.source .. ')') or '')
  end
  return #out > 0 and table.concat(out, '\n') or 'No diagnostics.'
end

function M.tools.show(a)
  local ft = a.filetype or 'markdown'
  local buf, w, h = ui.scratch(a.content, ft)
  local win = ui.open(buf, { layout = a.layout, title = a.title or 'Claude', width = w + 2, height = h })
  vim.wo[win].wrap = true
  vim.wo[win].linebreak = true
  if ft == 'markdown' then
    vim.wo[win].conceallevel = 2
  end
  reveal(a.focus)
  return { shown = true, buffer = buf }
end

function M.tools.run_tui(a)
  local buf = vim.api.nvim_create_buf(false, true)
  vim.bo[buf].bufhidden = 'wipe'
  local win = ui.open(buf, { layout = a.layout, title = a.title or a.command })
  local job = vim.fn.jobstart(a.command, {
    term = true,
    cwd = a.cwd,
    on_exit = function(_, code)
      if a.close_on_exit and code == 0 then
        vim.schedule(function()
          if vim.api.nvim_win_is_valid(win) then
            vim.api.nvim_win_close(win, true)
          end
        end)
      end
    end,
  })
  if job <= 0 then
    vim.api.nvim_win_close(win, true)
    error('failed to start: ' .. a.command)
  end
  vim.cmd.startinsert()
  reveal(a.focus ~= false)
  return { started = true, job = job }
end

function M.tools.notify(a)
  local level = vim.log.levels[(a.level or 'info'):upper()] or vim.log.levels.INFO
  vim.notify(a.message, level, { title = 'Claude' })
  return 'ok'
end

function M.tools.exec(a)
  local res = vim.api.nvim_exec2(a.command, { output = true })
  return res.output ~= '' and res.output or 'ok'
end

--- Entry point for the MCP server.
function M.call(name, args)
  local fn = M.tools[name]
  if not fn then
    return { ok = false, error = 'unknown tool: ' .. tostring(name) }
  end
  local ok, res = pcall(fn, args or {})
  if ok then
    return { ok = true, result = res }
  end
  return { ok = false, error = tostring(res) }
end

return M
