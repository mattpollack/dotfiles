--- cairn/ui/navigation.lua
--- Buffer-local keymaps for the review tab. Kept decoupled from the
--- orchestrator: the caller passes an `actions` table of closures, so this
--- module never requires the controller (avoids a require cycle).

local M = {}

--- @param buf integer
--- @param actions table { next, prev, jump, mark, toggle_context, quit, help,
---   comment?, reply?, submit?, comment_now?, resolve?, discard? }
--- @param include_comments boolean bind the PR comment keys (diff panel only)
function M.attach(buf, actions, include_comments)
  local function map(lhs, fn, desc)
    vim.keymap.set('n', lhs, fn, { buffer = buf, nowait = true, silent = true, desc = 'cairn: ' .. desc })
  end
  map(']s', actions.next, 'next stop')
  map('[s', actions.prev, 'previous stop')
  map('<CR>', actions.jump, 'open source at cursor')
  map('m', actions.mark, 'mark stop reviewed')
  map('gc', actions.toggle_context, 'toggle injected context')
  if actions.ask then
    map('ga', actions.ask, 'ask AI about this stop')
  end
  if actions.clear_chat then
    map('gx', actions.clear_chat, 'clear this stop\'s chat')
  end
  if actions.refresh then
    map('gr', actions.refresh, 're-pull PR threads from the remote')
  end
  if actions.submit then
    map('cs', actions.submit, 'finalize (go to review page) / submit')
  end
  map('q', actions.quit, 'close review')
  map('?', actions.help, 'help')

  if include_comments then
    local function xmap(lhs, fn, desc)
      vim.keymap.set('x', lhs, fn, { buffer = buf, silent = true, desc = 'cairn: ' .. desc })
    end
    if actions.comment then
      map('ca', actions.comment, 'comment on this line')
    end
    if actions.comment_range then
      xmap('ca', actions.comment_range, 'comment on selected lines')
    end
    if actions.reply then
      map('cr', actions.reply, 'reply to thread under cursor')
    end
    if actions.comment_from_chat then
      map('cf', actions.comment_from_chat, 'file a comment distilled from this stop\'s chat')
    end
    if actions.comment_now then
      map('co', actions.comment_now, 'post a single comment now')
    end
    if actions.comment_now_range then
      xmap('co', actions.comment_now_range, 'post a comment on selected lines')
    end
    if actions.resolve then
      map('cx', actions.resolve, 'resolve thread under cursor')
    end
    if actions.discard then
      map('cd', actions.discard, 'discard pending drafts')
    end
    -- Review-page (overview) actions:
    if actions.verdict then
      map('cv', actions.verdict, 'cycle the review verdict (on the summary page)')
    end
    if actions.review_body then
      map('cb', actions.review_body, 'edit the review summary (on the summary page)')
    end
    if actions.delete_draft then
      map('dd', actions.delete_draft, 'delete the draft under the cursor (on the summary page)')
    end
  end
end

--- A simple floating help window listing the keys.
function M.help()
  local lines = {
    ' cairn — review navigation ',
    '',
    ' Stop 1 is the PR/review summary; stops 2+ are the charted code stops.',
    '',
    ' ]s / [s   next / previous stop',
    ' i a o     start typing here — comment on the line (diff) /',
    '           edit review body (summary) / ask (chat panel)',
    ' <CR>      on a comment line: edit your draft / reply to a thread;',
    '           on a code line: open the real file at that line',
    ' m         mark the current stop reviewed',
    ' gc        toggle injected context blocks',
    ' ga        ask the AI about this stop (chat panel, left)',
    ' gx        clear this stop\'s chat',
    ' gr        re-pull PR threads from the remote (PR reviews)',
    ' cs        finalize → go to the summary page; press again there to submit',
    ' q         close the review tab',
    ' ?         this help',
    '',
    ' PR reviews (on a diff line):',
    ' ca        add a comment on this line (to the pending review)',
    ' cr        reply to the thread under the cursor (pending)',
    ' cf        file a comment distilled from this stop\'s chat',
    ' co        post a single comment right now',
    ' cx        resolve the thread under the cursor',
    ' cd        discard pending drafts',
    '           (in any composer: ⌃a refines your draft with AI)',
    '',
    ' On the summary page (stop 1):',
    ' cv        cycle verdict (Comment / Approve / Request changes)',
    ' cb        edit the overall review summary',
    ' dd        delete the draft under the cursor',
    ' cs        submit the review',
  }
  local width = 0
  for _, l in ipairs(lines) do
    width = math.max(width, #l)
  end
  local buf = vim.api.nvim_create_buf(false, true)
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modifiable = false
  vim.bo[buf].bufhidden = 'wipe'
  local win = vim.api.nvim_open_win(buf, true, {
    relative = 'editor',
    width = width + 2,
    height = #lines,
    row = math.floor((vim.o.lines - #lines) / 2),
    col = math.floor((vim.o.columns - width) / 2),
    style = 'minimal',
    border = 'rounded',
  })
  vim.wo[win].wrap = true
  vim.wo[win].linebreak = true
  vim.keymap.set('n', 'q', function()
    pcall(vim.api.nvim_win_close, win, true)
  end, { buffer = buf, nowait = true })
  vim.keymap.set('n', '<Esc>', function()
    pcall(vim.api.nvim_win_close, win, true)
  end, { buffer = buf, nowait = true })
end

return M
