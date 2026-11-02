--- cairn/ui/comment.lua
--- A small floating compose buffer for writing a comment/reply. `<C-s>` (or
--- `:w`) submits, `q`/`<Esc>` (normal mode) cancels. Authoring is fully manual;
--- AI never runs on its own. When an on_assist handler is given, `<C-a>` in
--- NORMAL mode (Esc out of insert first) refines the draft with AI — a
--- deliberate, opt-in action so a stray Ctrl-A while typing can't trigger it.
--- Optional `header` lines (e.g. the thread being replied to) show read-only
--- above the input; optional `body` prefills the editable draft.

local M = {}

--- @param opts table { title?, header?: string[], body?: string, on_assist?: fun(text, replace) }
--- @param on_submit fun(text: string)
function M.compose(opts, on_submit)
  opts = opts or {}
  local buf = vim.api.nvim_create_buf(false, true)
  vim.bo[buf].bufhidden = 'wipe'
  vim.bo[buf].filetype = 'markdown'

  -- Quoted, non-submitted header context.
  local prefill = {}
  for _, h in ipairs(opts.header or {}) do
    for _, line in ipairs(vim.split(h, '\n', { plain = true })) do
      table.insert(prefill, '> ' .. line)
    end
  end
  if #prefill > 0 then
    table.insert(prefill, '')
  end
  local header_len = #prefill
  if opts.body and opts.body ~= '' then
    for _, line in ipairs(vim.split(opts.body, '\n', { plain = true })) do
      table.insert(prefill, line)
    end
  end
  if #prefill == 0 then
    prefill = { '' }
  end
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, prefill)

  local width = math.min(80, math.floor(vim.o.columns * 0.6))
  local height = math.min(16, math.floor(vim.o.lines * 0.4))
  local assist_hint = opts.on_assist and ' · ⌃a refine (normal-mode)' or ''
  local win = vim.api.nvim_open_win(buf, true, {
    relative = 'editor',
    width = width,
    height = height,
    row = math.floor((vim.o.lines - height) / 2),
    col = math.floor((vim.o.columns - width) / 2),
    style = 'minimal',
    border = 'rounded',
    title = ' ' .. (opts.title or 'comment') .. '  (⌃s submit · q cancel' .. assist_hint .. ') ',
  })
  vim.wo[win].wrap = true
  vim.wo[win].linebreak = true
  vim.wo[win].breakindent = true
  vim.api.nvim_win_set_cursor(win, { #prefill, 0 })
  vim.cmd('startinsert')

  --- The current editable body (excludes quoted header lines).
  local function current_body()
    local text = {}
    for _, line in ipairs(vim.api.nvim_buf_get_lines(buf, 0, -1, false)) do
      if not line:match('^>') then
        table.insert(text, line)
      end
    end
    return vim.trim(table.concat(text, '\n'))
  end

  --- Replace the editable body, keeping the header region intact.
  local function replace(new_text)
    if not vim.api.nvim_buf_is_valid(buf) then
      return
    end
    local lines = vim.api.nvim_buf_get_lines(buf, 0, header_len, false)
    for _, l in ipairs(vim.split(new_text, '\n', { plain = true })) do
      table.insert(lines, l)
    end
    vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
    if vim.api.nvim_win_is_valid(win) then
      pcall(vim.api.nvim_win_set_cursor, win, { #lines, 0 })
    end
  end

  local submitted = false
  local function close()
    if vim.api.nvim_win_is_valid(win) then
      pcall(vim.api.nvim_win_close, win, true)
    end
  end
  local function submit()
    if submitted then
      return
    end
    local body = current_body()
    submitted = true
    close()
    if body ~= '' then
      on_submit(body)
    else
      vim.notify('[cairn] empty comment discarded')
    end
  end

  vim.keymap.set({ 'n', 'i' }, '<C-s>', submit, { buffer = buf, desc = 'cairn: submit comment' })
  vim.keymap.set('n', 'q', close, { buffer = buf, nowait = true, desc = 'cairn: cancel comment' })
  vim.keymap.set('n', '<Esc>', close, { buffer = buf, nowait = true })
  vim.api.nvim_create_autocmd('BufWriteCmd', { buffer = buf, callback = submit })

  -- Normal-mode only: AI is opt-in and can't fire from a stray Ctrl-A while typing.
  if opts.on_assist then
    vim.keymap.set('n', '<C-a>', function()
      opts.on_assist(current_body(), replace)
    end, { buffer = buf, desc = 'cairn: refine with AI' })
  end
end

return M
