--- cairn/ui/layout.lua
--- Owns the review tab: a left guidance panel + a right diff panel, both
--- scratch buffers. Stores handles on the session and tears everything down on
--- close.

local M = {}

--- Configure a scratch buffer used as a cairn panel.
local function make_buf(filetype)
  local buf = vim.api.nvim_create_buf(false, true)
  vim.bo[buf].buftype = 'nofile'
  vim.bo[buf].bufhidden = 'wipe'
  vim.bo[buf].swapfile = false
  vim.bo[buf].filetype = filetype
  vim.bo[buf].modifiable = false
  return buf
end

--- Open the review tab and populate session UI handles.
---@param session table
---@param opts table { guide_width }
function M.open(session, opts)
  vim.cmd('tabnew')
  session.tab = vim.api.nvim_get_current_tabpage()

  local diff_win = vim.api.nvim_get_current_win()
  vim.cmd('leftabove vsplit')
  local chat_win = vim.api.nvim_get_current_win()

  local chat_buf = make_buf('cairn-chat')
  local diff_buf = make_buf('cairn-diff')
  vim.api.nvim_win_set_buf(chat_win, chat_buf)
  vim.api.nvim_win_set_buf(diff_win, diff_buf)

  -- Left column is the chat (with a compact stop/progress header); it carries
  -- the overview + "points to review" as its first message.
  vim.api.nvim_win_set_width(chat_win, opts.guide_width or 88)
  vim.wo[chat_win].winfixwidth = true
  vim.wo[chat_win].number = false
  vim.wo[chat_win].relativenumber = false
  vim.wo[chat_win].wrap = true
  vim.wo[chat_win].linebreak = true
  vim.wo[chat_win].breakindent = true
  vim.wo[chat_win].cursorline = false
  vim.wo[chat_win].signcolumn = 'no'

  vim.wo[diff_win].wrap = false
  vim.wo[diff_win].cursorline = true
  -- Real gutter: source line numbers + diff marker live in the statuscolumn (not
  -- baked into the text), so the buffer text stays pure code for treesitter.
  vim.wo[diff_win].number = false
  vim.wo[diff_win].relativenumber = false
  vim.wo[diff_win].signcolumn = 'auto'
  vim.wo[diff_win].statuscolumn = '%!v:lua.require("cairn.ui.statuscol").col()'

  -- Guide window is retired; keep handles nil for the rest of the code.
  session.guide_win = nil
  session.guide_buf = nil
  session.chat_win = chat_win
  session.chat_buf = chat_buf
  session.diff_win = diff_win
  session.diff_buf = diff_buf

  -- Focus the diff panel; that's where the reviewer works.
  vim.api.nvim_set_current_win(diff_win)
end

--- Close the review tab if still open.
---@param session table
function M.close(session)
  if session.tab and vim.api.nvim_tabpage_is_valid(session.tab) then
    -- Closing the tab wipes the scratch buffers (bufhidden=wipe).
    local wins = vim.api.nvim_tabpage_list_wins(session.tab)
    for _, w in ipairs(wins) do
      pcall(vim.api.nvim_win_close, w, true)
    end
  end
  session.tab = nil
  session.guide_win, session.guide_buf = nil, nil
  session.diff_win, session.diff_buf = nil, nil
  session.chat_win, session.chat_buf = nil, nil
end

return M
