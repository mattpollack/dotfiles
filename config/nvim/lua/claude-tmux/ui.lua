local config = require('claude-tmux.config')

local M = {}

local function close_keys(buf, win)
  for _, lhs in ipairs({ 'q', '<Esc>' }) do
    vim.keymap.set('n', lhs, function()
      if vim.api.nvim_win_is_valid(win) then
        vim.api.nvim_win_close(win, true)
      end
    end, { buffer = buf, nowait = true, desc = 'Close' })
  end
end

--- Open `buf` in a float / split / vsplit / tab and focus it.
---@param buf integer
---@param opts {layout?:string, title?:string, width?:integer, height?:integer}
---@return integer win
function M.open(buf, opts)
  local layout = opts.layout or 'float'
  local win
  if layout == 'float' then
    local cols, rows = vim.o.columns, vim.o.lines - vim.o.cmdheight - 2
    local maxw = math.floor(cols * config.options.ui.width)
    local maxh = math.floor(rows * config.options.ui.height)
    local w = math.max(20, math.min(opts.width or maxw, maxw))
    local h = math.max(1, math.min(opts.height or maxh, maxh))
    win = vim.api.nvim_open_win(buf, true, {
      relative = 'editor',
      width = w,
      height = h,
      row = math.floor((rows - h) / 2),
      col = math.floor((cols - w) / 2),
      border = config.options.ui.border,
      title = opts.title and (' ' .. opts.title .. ' ') or nil,
      title_pos = opts.title and 'center' or nil,
      style = 'minimal',
    })
  else
    local cmd = ({ split = 'botright split', vsplit = 'botright vsplit', tab = 'tabnew' })[layout]
    if not cmd then
      error('invalid layout: ' .. tostring(layout))
    end
    vim.cmd(cmd)
    local scratch = vim.api.nvim_get_current_buf()
    win = vim.api.nvim_get_current_win()
    vim.api.nvim_win_set_buf(win, buf)
    if scratch ~= buf and vim.api.nvim_buf_is_valid(scratch) and vim.api.nvim_buf_get_name(scratch) == '' then
      pcall(vim.api.nvim_buf_delete, scratch, { force = true })
    end
    if layout == 'split' and opts.height then
      vim.api.nvim_win_set_height(win, math.min(opts.height, math.floor(vim.o.lines * 0.5)))
    end
  end
  close_keys(buf, win)
  return win
end

--- Scratch buffer with the given text.
function M.scratch(text, filetype)
  local buf = vim.api.nvim_create_buf(false, true)
  local lines = vim.split(text or '', '\n', { plain = true })
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].bufhidden = 'wipe'
  vim.bo[buf].modifiable = false
  if filetype and filetype ~= '' then
    vim.bo[buf].filetype = filetype
  end
  local width = 0
  for _, l in ipairs(lines) do
    width = math.max(width, vim.fn.strdisplaywidth(l))
  end
  return buf, width, #lines
end

--- Small one-line prompt float anchored at the cursor.
---@param title string
---@param on_submit fun(text:string)
function M.input(title, on_submit)
  local buf = vim.api.nvim_create_buf(false, true)
  vim.bo[buf].bufhidden = 'wipe'
  vim.bo[buf].filetype = 'claude_tmux_input'
  vim.b[buf].completion = false -- blink.cmp / others
  local width = math.max(50, math.floor(vim.api.nvim_win_get_width(0) * 0.6))
  local win = vim.api.nvim_open_win(buf, true, {
    relative = 'cursor',
    row = 1,
    col = 0,
    width = width,
    height = 1,
    border = config.options.ui.border,
    title = ' ' .. title .. ' ',
    title_pos = 'left',
    style = 'minimal',
  })
  vim.wo[win].wrap = false
  vim.cmd.startinsert()

  local done = false
  local function finish(submit)
    if done then
      return
    end
    done = true
    local text = vim.trim(table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), '\n'))
    vim.cmd.stopinsert()
    if vim.api.nvim_win_is_valid(win) then
      vim.api.nvim_win_close(win, true)
    end
    if submit and text ~= '' then
      vim.schedule(function()
        on_submit(text)
      end)
    end
  end

  local o = { buffer = buf, nowait = true }
  vim.keymap.set({ 'i', 'n' }, '<CR>', function() finish(true) end, o)
  vim.keymap.set('n', '<Esc>', function() finish(false) end, o)
  vim.keymap.set('n', 'q', function() finish(false) end, o)
  vim.keymap.set('i', '<C-c>', function() finish(false) end, o)
  vim.api.nvim_create_autocmd('WinLeave', {
    buffer = buf,
    once = true,
    callback = function() finish(false) end,
  })
end

return M
