--- cairn/ui/render.lua
--- Render the current stop into the two panels. Rebuilds the diff buffer (its
--- hunks in the stop's order, real line-number gutter, injected context as
--- virtual lines) plus the session line-map that <CR> uses to jump to source,
--- and the guidance buffer (narration + checklist + context + progress).

local model = require('cairn.diff.model')
local hl = require('cairn.ui.highlight')

local M = {}

local MARKERS = { add = '+', del = '-', context = ' ' }
local BADGE = { ai = '[ai-charted]', fallback = '[file-order]', charting = '[charting…]' }
local BADGE_HL = { ai = 'CairnBadgeAi', fallback = 'CairnBadgeFallback', charting = 'CairnBadgeCharting' }

local REVIEW_LABEL = { COMMENT = 'Comment', APPROVE = 'Approve', REQUEST_CHANGES = 'Request changes' }
local REVIEW_ORDER = { 'COMMENT', 'APPROVE', 'REQUEST_CHANGES' }


local function set_lines(buf, lines)
  vim.bo[buf].modifiable = true
  vim.api.nvim_buf_set_lines(buf, 0, -1, false, lines)
  vim.bo[buf].modifiable = false
end

local function clear(buf)
  vim.api.nvim_buf_clear_namespace(buf, hl.ns, 0, -1)
  vim.api.nvim_buf_clear_namespace(buf, hl.syntax_ns, 0, -1)
end

--- Word-wrap a (possibly multi-paragraph) string to a width, with an optional
--- hanging indent applied to every produced line.
local function wrap(text, width, indent)
  indent = indent or ''
  local out = {}
  for _, para in ipairs(vim.split(text or '', '\n', { plain = true })) do
    if para == '' then
      table.insert(out, '')
    else
      local line = indent
      for word in para:gmatch('%S+') do
        if #line > #indent and (#line + 1 + #word) > width then
          table.insert(out, line)
          line = indent .. word
        elseif #line > #indent then
          line = line .. ' ' .. word
        else
          line = line .. word
        end
      end
      if #line > #indent then
        table.insert(out, line)
      end
    end
  end
  return out
end


--- Build and paint the diff panel for a stop. Populates line_map/prefix_len on
--- the session.
local function render_diff(session, stop, opts)
  local buf = session.diff_buf
  local lines, diff_hl, runs = {}, {}, {}
  local line_map, prefix_len = {}, {}
  local placed = {}
  local comment_rows = {} -- [row] = { type='draft', pending } | { type='thread', thread }
  local placed_threads = {} -- inline threads shown in this stop (for span brackets)
  local right_rows, left_rows = {}, {} -- [path][lnum] = buffer row, for span mapping
  local last_file_id, run = nil, nil

  -- Wrap width for inline comment bodies.
  local twidth = 74
  if session.diff_win and vim.api.nvim_win_is_valid(session.diff_win) then
    twidth = math.max(30, vim.api.nvim_win_get_width(session.diff_win) - 8)
  end

  local function push(s)
    table.insert(lines, s)
    return #lines
  end

  -- Comments/threads render as REAL, navigable lines (below their code line, in
  -- their own styled region) so the cursor can land on them and <CR> edits a
  -- draft / replies to a thread. Each pushed row is recorded in comment_rows.
  local function push_comment(marker, mhl, first_text, rest_text)
    local body = wrap(first_text, twidth - 6, '')
    if #body == 0 then
      body = { '' }
    end
    local rows = {}
    for i, wl in ipairs(body) do
      local prefix = (i == 1) and ('  ┃ ' .. marker .. ' ') or '  ┃     '
      local r = push(prefix .. wl)
      table.insert(diff_hl, { r, i == 1 and mhl or 'CairnThreadBody' })
      rows[#rows + 1] = r
    end
    return rows
  end

  local function push_comments(threads, drafts)
    for _, t in ipairs(threads) do
      for ci, c in ipairs(t.comments) do
        local marker = (ci == 1) and (t.resolved and '✓' or '●') or ' '
        local mhl = t.resolved and 'CairnThreadResolved' or 'CairnThreadOpen'
        for _, r in ipairs(push_comment(marker, mhl, (c.author or '?') .. ': ' .. (c.body or ''))) do
          comment_rows[r] = { type = 'thread', thread = t }
        end
      end
    end
    for _, d in ipairs(drafts) do
      for _, r in ipairs(push_comment('✎', 'CairnThreadPending', 'you: ' .. (d.body or ''))) do
        comment_rows[r] = { type = 'draft', pending = d }
      end
    end
  end

  for _, id in ipairs(stop.hunk_ids) do
    local hunk = session.hunk_index[id]
    if hunk then
      local file = session.file_index[hunk.file_id]
      if file and file.id ~= last_file_id then
        last_file_id = file.id
        if #lines > 0 then
          push('')
        end
        local label = model.display_path(file)
        if file.status == 'renamed' and file.old_path then
          label = file.old_path .. ' → ' .. (file.new_path or '?')
        end
        local hdr = ('── %s  (%s) '):format(label, file.status or 'modified')
        hdr = hdr .. string.rep('─', math.max(0, 64 - vim.fn.strdisplaywidth(hdr)))
        table.insert(diff_hl, { push(hdr), 'CairnFileHeader' })
        run = nil
      end
      table.insert(diff_hl, { push(hunk.header), 'CairnHunkHeader' })
      run = nil
      for _, l in ipairs(hunk.lines) do
        -- Pure code text; the source line number + diff marker are drawn in the
        -- statuscolumn gutter (see ui/statuscol.lua), so treesitter highlights
        -- the code cleanly.
        local row1 = push(l.text)
        local dpath = model.display_path(file)
        line_map[row1] = {
          path = dpath,
          file_id = file.id,
          old_lnum = l.old_lnum,
          new_lnum = l.new_lnum,
          kind = l.kind,
        }
        right_rows[dpath] = right_rows[dpath] or {}
        left_rows[dpath] = left_rows[dpath] or {}
        if l.new_lnum then
          right_rows[dpath][l.new_lnum] = row1
        end
        if l.old_lnum then
          left_rows[dpath][l.old_lnum] = row1
        end
        if l.kind == 'add' then
          table.insert(diff_hl, { row1, 'CairnAdd' })
        elseif l.kind == 'del' then
          table.insert(diff_hl, { row1, 'CairnDelete' })
        end
        if opts.syntax and file.language then
          if not run or run.lang ~= file.language then
            run = { lang = file.language, rows = {} }
            table.insert(runs, run)
          end
          table.insert(run.rows, { row1 = row1, code = l.text, kind = l.kind })
        end

        -- Anchor any inline threads / pending drafts to this line, as REAL lines.
        if session.show_threads then
          local locs = session.threads_by_loc and session.threads_by_loc[model.display_path(file)]
          local ts = {}
          if locs then
            for _, ln in ipairs({ l.new_lnum, l.old_lnum }) do
              if ln and locs[ln] then
                for _, t in ipairs(locs[ln]) do
                  if not placed[t] then
                    placed[t] = true
                    table.insert(ts, t)
                    table.insert(placed_threads, t)
                  end
                end
              end
            end
          end
          local drafts = {}
          for _, d in ipairs(session.pending or {}) do
            -- Match the draft's side only: the same number can be one line's
            -- new_lnum and another line's old_lnum, so a side-agnostic match
            -- would render the draft twice.
            local side = d.side or 'RIGHT'
            local hit = (side == 'LEFT' and d.line == l.old_lnum)
              or (side ~= 'LEFT' and d.line == l.new_lnum)
            if d.path == dpath and hit then
              table.insert(drafts, d)
            end
          end
          if #ts > 0 or #drafts > 0 then
            push_comments(ts, drafts)
          end
        end
      end
    end
  end

  if #lines == 0 then
    lines = { '(no textual changes in this stop)' }
  end

  set_lines(buf, lines)
  clear(buf)
  for _, h in ipairs(diff_hl) do
    hl.line(buf, h[1], h[2])
  end
  if opts.syntax then
    for _, r in ipairs(runs) do
      hl.syntax(buf, r.lang, r.rows)
    end
  end

  -- Draw a left-margin bracket in the sign column spanning each thread's lines.
  for _, t in ipairs(placed_threads) do
    local b = type(t.line) == 'number' and t.line or nil
    local a = type(t.start_line) == 'number' and t.start_line or b
    if a and b then
      if a > b then
        a, b = b, a
      end
      local on_right = right_rows[t.path] and right_rows[t.path][b] ~= nil
      local rows_map = (on_right and right_rows[t.path]) or left_rows[t.path] or {}
      local rows = {}
      for ln = a, b do
        if rows_map[ln] then
          table.insert(rows, rows_map[ln])
        end
      end
      table.sort(rows)
      local group = t.resolved and 'CairnThreadResolved' or 'CairnThreadOpen'
      local function sign(row1, ch)
        pcall(vim.api.nvim_buf_set_extmark, buf, hl.ns, row1 - 1, 0, { sign_text = ch, sign_hl_group = group })
      end
      if #rows == 1 then
        sign(rows[1], '▶')
      elseif #rows > 1 then
        for i, r in ipairs(rows) do
          sign(r, (i == 1 and '╭') or (i == #rows and '╰') or '│')
        end
      end
    end
  end

  -- Inject context snippets as virtual lines at the end of the panel.
  if session.show_context and stop.context and #stop.context > 0 then
    local vlines = { { { '', 'CairnContext' } }, { { '  ── context ──', 'CairnContext' } } }
    for _, c in ipairs(stop.context) do
      table.insert(vlines, { { '  • ' .. c.label, 'CairnContext' } })
      if c.snippet then
        for _, sl in ipairs(vim.split(c.snippet, '\n', { plain = true })) do
          table.insert(vlines, { { '      ' .. sl, 'CairnContext' } })
        end
      end
    end
    pcall(vim.api.nvim_buf_set_extmark, buf, hl.ns, #lines - 1, 0, { virt_lines = vlines })
  end

  session.line_map = line_map
  session.prefix_len = prefix_len
  session.comment_rows = comment_rows

  if session.diff_win and vim.api.nvim_win_is_valid(session.diff_win) then
    pcall(vim.api.nvim_win_set_cursor, session.diff_win, { 1, 0 })
  end
end

--- Build and paint the guidance panel for a stop.
local function render_guide(session, stop)
  local buf = session.guide_buf
  local journey = session.journey
  local n = #journey.stops
  local idx = session.stop_idx
  local width = 42
  if session.guide_win and vim.api.nvim_win_is_valid(session.guide_win) then
    width = math.max(20, vim.api.nvim_win_get_width(session.guide_win) - 2)
  end

  local lines, ghl = {}, {}
  local function push(s)
    table.insert(lines, s)
    return #lines
  end

  table.insert(ghl, { push(journey.title or 'Review'), 'CairnGuideTitle' })
  local badge = session.badge or journey.source or 'fallback'
  table.insert(ghl, { push('  ' .. (BADGE[badge] or '')), BADGE_HL[badge] or 'CairnProgress' })
  push('')
  push(('▸ Stop %d/%d'):format(idx, n))
  table.insert(ghl, { push(stop.title or ''), 'CairnGuideTitle' })
  if stop.status and stop.status ~= 'done' then
    local label = stop.status == 'summarizing' and '⏳ summarizing…' or '⏳ queued for summary'
    table.insert(ghl, { push('  ' .. label), 'CairnBadgeCharting' })
  end
  push('')

  for _, wl in ipairs(wrap(stop.narration, width)) do
    push(wl)
  end
  push('')

  if idx == 1 and journey.summary and journey.summary ~= '' then
    table.insert(ghl, { push('Overview:'), 'CairnGuideSection' })
    for _, wl in ipairs(wrap(journey.summary, width)) do
      push(wl)
    end
    push('')
  end

  if idx == 1 and session.discussion and #session.discussion > 0 then
    table.insert(ghl, { push(('PR discussion (%d):'):format(#session.discussion)), 'CairnGuideSection' })
    local shown = 0
    for _, t in ipairs(session.discussion) do
      if shown < 4 then
        shown = shown + 1
        local c = t.comments[1]
        local body = (c.body or ''):gsub('%s+', ' '):sub(1, 160)
        for _, wl in ipairs(wrap(('• %s: %s'):format(c.author, body), width, '  ')) do
          push(wl)
        end
      end
    end
    if #session.discussion > shown then
      table.insert(ghl, { push(('  …and %d more'):format(#session.discussion - shown)), 'CairnProgress' })
    end
    push('')
  end

  if stop.what_to_look and #stop.what_to_look > 0 then
    table.insert(ghl, { push('What to look for:'), 'CairnGuideSection' })
    for _, w in ipairs(stop.what_to_look) do
      for _, wl in ipairs(wrap('• ' .. w, width, '  ')) do
        push(wl)
      end
    end
    push('')
  end

  if stop.context and #stop.context > 0 then
    table.insert(ghl, { push('Context:'), 'CairnGuideSection' })
    for _, c in ipairs(stop.context) do
      for _, wl in ipairs(wrap('• ' .. c.label, width, '  ')) do
        push(wl)
      end
    end
    push('')
  end

  push(string.rep('─', width))
  local summarized = 0
  for _, st in ipairs(journey.stops) do
    if not st.status or st.status == 'done' then
      summarized = summarized + 1
    end
  end
  if summarized < n then
    table.insert(ghl, { push(('summaries %d/%d…'):format(summarized, n)), 'CairnBadgeCharting' })
  end
  local reviewed = vim.tbl_count(session.reviewed)
  local mark = session.reviewed[stop.id] and '   ✓ reviewed' or ''
  table.insert(ghl, { push(('%d/%d stops reviewed%s'):format(reviewed, n, mark)), 'CairnProgress' })
  table.insert(ghl, { push(']s/[s next·prev   <CR> open   m mark   gc context   q quit   ? help'), 'CairnProgress' })

  set_lines(buf, lines)
  clear(buf)
  for _, h in ipairs(ghl) do
    hl.line(buf, h[1], h[2])
  end
end

--- Paint the primary left panel: a compact stop/progress header, the auto-seeded
--- opening message (overview + numbered "points to review"), the PR discussion
--- (stop 1), then the interactive transcript.
local function render_chat(session, stop)
  local buf = session.chat_buf
  if not buf or not vim.api.nvim_buf_is_valid(buf) then
    return
  end
  local width = 48
  if session.chat_win and vim.api.nvim_win_is_valid(session.chat_win) then
    width = math.max(24, vim.api.nvim_win_get_width(session.chat_win) - 2)
  end
  local journey = session.journey
  local n = journey and #journey.stops or 0
  local idx = session.stop_idx
  local badge = session.badge or (journey and journey.source) or 'fallback'

  local lines, ghl = {}, {}
  local chat_comment_rows = {} -- [row] = discussion item/draft, for <CR> in the chat panel
  local function push(s)
    table.insert(lines, s)
    return #lines
  end
  local function push_wrapped(text, w, prefix, cont)
    local wrapped = wrap(text, w)
    if #wrapped == 0 then
      wrapped = { '' }
    end
    push((prefix or '') .. wrapped[1])
    for i = 2, #wrapped do
      push((cont or '') .. wrapped[i])
    end
  end

  -- Status header lives in the window's winbar so it stays visible even when the
  -- transcript scrolls to the bottom (otherwise it'd scroll off on first load).
  local reviewed = vim.tbl_count(session.reviewed)
  local summarized = 0
  for _, st in ipairs(journey and journey.stops or {}) do
    if not st.status or st.status == 'done' then
      summarized = summarized + 1
    end
  end
  local prog = ('%d/%d reviewed'):format(reviewed, n)
  if summarized < n then
    prog = prog .. (' · summaries %d/%d'):format(summarized, n)
  end
  if session.chat_win and vim.api.nvim_win_is_valid(session.chat_win) then
    local wb = ('▸ Stop %d/%d  %s  ·  %s'):format(idx, n, BADGE[badge] or '', prog)
    vim.wo[session.chat_win].winbar = '%#CairnChatHeader#' .. wb:gsub('%%', '%%%%') .. '%*'
  end

  -- Title heading
  if stop.title and stop.title ~= '' then
    table.insert(ghl, { push(stop.title), 'CairnChatHeader' })
    push('')
  end

  if stop.overview then
    -- Overview stop: the PR/change summary + description + discussion.
    push_wrapped(stop.narration ~= '' and stop.narration or 'Change summary.', width)
    if session.intent and vim.trim(session.intent) ~= '' then
      push('')
      table.insert(ghl, { push('Description:'), 'CairnGuideSection' })
      push_wrapped(session.intent:sub(1, 2000), width)
    end

    -- Walkthrough: a plain, complete explanation of the whole change, one entry
    -- per stop, so the reader can absorb the shape of it before diving in. Every
    -- line jumps to that stop on <CR>.
    local code_stops = {}
    for si, st in ipairs(journey.stops) do
      if not st.overview then
        table.insert(code_stops, { idx = si, st = st })
      end
    end
    if #code_stops > 0 then
      push('')
      table.insert(ghl, { push('Walkthrough:'), 'CairnGuideSection' })
      table.insert(ghl, { push('  (cursor here, <CR> to jump to a stop)'), 'CairnChatHint' })
      for k, e in ipairs(code_stops) do
        local st = e.st
        local mark = session.reviewed[st.id] and '  ✓' or ''
        local head = ('%d. %s%s'):format(k, (st.title and st.title ~= '') and st.title or 'Untitled', mark)
        for i, wl in ipairs(wrap(head, width - 2)) do
          local r = push((i == 1 and '  ' or '     ') .. wl)
          chat_comment_rows[r] = { type = 'stop', idx = e.idx }
          table.insert(ghl, { r, i == 1 and 'CairnChatUser' or 'CairnChatHint' })
        end
        local expl
        if st.status and st.status ~= 'done' then
          expl = '(summarizing…)'
        else
          expl = (st.narration and vim.trim(st.narration) ~= '' and st.narration) or 'Reviewing this change.'
        end
        for _, wl in ipairs(wrap(expl, width - 4)) do
          local r = push('     ' .. wl)
          chat_comment_rows[r] = { type = 'stop', idx = e.idx }
          if st.status and st.status ~= 'done' then
            table.insert(ghl, { r, 'CairnChatHint' })
          end
        end
      end
    end

    local conv_drafts = {}
    for _, d in ipairs(session.pending or {}) do
      if d.type == 'conversation' then
        conv_drafts[#conv_drafts + 1] = d
      end
    end
    if (session.discussion and #session.discussion > 0) or #conv_drafts > 0 then
      push('')
      table.insert(ghl, { push('Discussion:'), 'CairnGuideSection' })
      table.insert(ghl, { push('  (cursor here, <CR> to reply)'), 'CairnChatHint' })
      -- Each message is a navigable line; ● conversation, ★ review, ✎ your draft.
      for _, item in ipairs(session.discussion or {}) do
        local c = item.comments[1]
        local marker = item.kind == 'review' and '★' or '●'
        local text = item.summary or (c.body or ''):gsub('%s+', ' ')
        local head = ('%s %s: %s'):format(marker, c.author or '?', text) .. (item.summary and '  ⟨summary⟩' or '')
        local rtype = item.kind == 'conversation' and 'conversation' or 'review'
        local wrapped = wrap(head, width - 2)
        if #wrapped == 0 then
          wrapped = { '' }
        end
        for i, wl in ipairs(wrapped) do
          local r = push((i == 1 and '  ' or '    ') .. wl)
          chat_comment_rows[r] = { type = rtype, item = item }
          table.insert(ghl, { r, (i == 1) and (item.kind == 'review' and 'CairnBadgeFallback' or 'CairnChatUser') or 'CairnChatHint' })
        end
      end
      for _, d in ipairs(conv_drafts) do
        for i, wl in ipairs(wrap('✎ you: ' .. (d.body or ''), width - 2)) do
          local r = push((i == 1 and '  ' or '    ') .. wl)
          chat_comment_rows[r] = { type = 'conversation-draft', pending = d }
          table.insert(ghl, { r, 'CairnThreadPending' })
        end
      end
    end
  else
    -- Code stop: AI narration + what to look for + suggested comments.
    table.insert(ghl, { push('Claude:'), 'CairnChatAssistant' })
    if stop.status and stop.status ~= 'done' then
      table.insert(ghl, { push('  (summarizing…)'), 'CairnChatHint' })
    end
    push_wrapped(stop.narration ~= '' and stop.narration or 'Reviewing this stop.', width)

    if stop.what_to_look and #stop.what_to_look > 0 then
      push('')
      table.insert(ghl, { push('What to look for:'), 'CairnGuideSection' })
      for _, w in ipairs(stop.what_to_look) do
        push_wrapped(w, width - 2, '• ', '  ')
      end
    end

    local sugg = stop.suggestions
    if sugg and #sugg > 0 then
      push('')
      table.insert(ghl, { push('Suggested review comments:'), 'CairnGuideSection' })
      for i, sline in ipairs(sugg) do
        push_wrapped(sline, width - 3, ('%d. '):format(i), '   ')
      end
      push('')
      table.insert(ghl, { push('Say “comment on 1” to draft one, or ask a question.'), 'CairnChatHint' })
    elseif sugg then
      push('')
      table.insert(ghl, { push('Nothing jumps out to flag here — ask me anything, or comment on a line yourself.'), 'CairnChatHint' })
    elseif not (stop.status and stop.status ~= 'done') then
      push('')
      table.insert(ghl, { push('Ask “anything to review here?” for suggestions, or ask a question.'), 'CairnChatHint' })
    end
  end

  -- Interactive transcript
  local chat = stop.chat
  if chat and #chat.messages > 0 then
    push('')
    push(string.rep('─', width))
    for _, m in ipairs(chat.messages) do
      local who = m.role == 'user' and 'You' or 'Claude'
      local hlg = m.role == 'user' and 'CairnChatUser' or 'CairnChatAssistant'
      local wrapped = wrap(who .. ': ' .. m.text, width)
      for i, wl in ipairs(wrapped) do
        local row = push(wl)
        if i == 1 then
          table.insert(ghl, { row, hlg })
        end
      end
      push('')
    end
  end
  if chat and chat.busy then
    table.insert(ghl, { push('  Claude is thinking…'), 'CairnChatHint' })
  end

  push(string.rep('─', width))
  table.insert(ghl, { push('ga ask · gx clear · ]s/[s stop · cs finalize'), 'CairnProgress' })

  session.chat_comment_rows = chat_comment_rows
  set_lines(buf, lines)
  clear(buf)
  for _, h in ipairs(ghl) do
    hl.line(buf, h[1], h[2])
  end
  if session.chat_win and vim.api.nvim_win_is_valid(session.chat_win) and #lines > 0 then
    pcall(vim.api.nvim_win_set_cursor, session.chat_win, { #lines, 0 })
  end
end

--- Render the overview/review page into the right (diff) panel: for a PR, the
--- verdict + drafted comments + submit; for a local diff, a change summary.
--- Populates session.review_rows (buffer row → pending index) for draft deletion.
local function render_review(session)
  local buf = session.diff_buf
  if not buf or not vim.api.nvim_buf_is_valid(buf) then
    return
  end
  local width = 76
  if session.diff_win and vim.api.nvim_win_is_valid(session.diff_win) then
    width = math.max(30, vim.api.nvim_win_get_width(session.diff_win) - 2)
  end
  local lines, dhl, rows = {}, {}, {}
  local function push(s)
    table.insert(lines, s)
    return #lines
  end
  local function pushw(text, pfx, cont)
    local w = wrap(text, width - #(pfx or ''))
    if #w == 0 then
      w = { '' }
    end
    push((pfx or '') .. w[1])
    for i = 2, #w do
      push((cont or '') .. w[i])
    end
  end

  local pr = session.pr
  if pr then
    table.insert(dhl, { push(('Review — PR #%s · %s/%s'):format(pr.number, pr.owner, pr.repo)), 'CairnGuideTitle' })
    push('')
    local seg = {}
    for _, ev in ipairs(REVIEW_ORDER) do
      seg[#seg + 1] = (ev == session.review_event) and ('[' .. REVIEW_LABEL[ev] .. ']') or (' ' .. REVIEW_LABEL[ev] .. ' ')
    end
    local vhl = session.review_event == 'APPROVE' and 'CairnBadgeAi'
      or session.review_event == 'REQUEST_CHANGES' and 'CairnBadgeFallback'
      or 'CairnBadgeCharting'
    table.insert(dhl, { push('Verdict:  ' .. table.concat(seg, '  ') .. '   (cv)'), vhl })
    push('')
    table.insert(dhl, { push('Summary (cb to edit):'), 'CairnGuideSection' })
    if vim.trim(session.review_body) == '' then
      table.insert(dhl, { push('  (none)'), 'CairnProgress' })
    else
      pushw(session.review_body, '  ', '  ')
    end
    push('')
    local nc, nr, nv = 0, 0, 0
    for _, p in ipairs(session.pending) do
      if p.type == 'reply' then
        nr = nr + 1
      elseif p.type == 'conversation' then
        nv = nv + 1
      else
        nc = nc + 1
      end
    end
    table.insert(dhl, { push(('Drafts: %d comment(s), %d repl(y/ies), %d discussion   (dd to delete)'):format(nc, nr, nv)), 'CairnGuideSection' })
    if #session.pending == 0 then
      table.insert(dhl, { push('  (none yet — draft comments from the code stops with ca/cr/cf)'), 'CairnProgress' })
    end
    for i, p in ipairs(session.pending) do
      local loc = p.start_line and ('%s:%d-%d'):format(p.path, p.start_line, p.line)
        or ('%s:%d'):format(p.path or '?', p.line or 0)
      local head = (p.type == 'reply') and ('  ↩ reply @ ' .. loc)
        or (p.type == 'conversation') and '  💬 discussion reply'
        or ('  📝 ' .. loc)
      local r = push(head)
      rows[r] = i
      table.insert(dhl, { r, p.type == 'reply' and 'CairnChatUser' or 'CairnThreadPending' })
      for _, wl in ipairs(wrap(p.body or '', width - 6)) do
        local br = push('     ' .. wl)
        rows[br] = i
      end
    end
    push('')
    table.insert(dhl, { push('cs submit review · cv verdict · cb summary · dd delete draft · ]s next stop'), 'CairnProgress' })
  else
    table.insert(dhl, { push('Change summary'), 'CairnGuideTitle' })
    push('')
    for _, f in ipairs(session.files) do
      local a, d = 0, 0
      for _, h in ipairs(f.hunks) do
        for _, l in ipairs(h.lines) do
          if l.kind == 'add' then
            a = a + 1
          elseif l.kind == 'del' then
            d = d + 1
          end
        end
      end
      push(('  %-8s %s  (+%d/-%d)'):format((f.status or 'modified'), model.display_path(f), a, d))
    end
    push('')
    table.insert(dhl, { push('Review submission is only for GitHub PRs. Press ]s to start the walkthrough.'), 'CairnProgress' })
  end

  set_lines(buf, lines)
  clear(buf)
  for _, h in ipairs(dhl) do
    hl.line(buf, h[1], h[2])
  end
  session.review_rows = rows
  session.line_map = {} -- no source lines on the review page (so <CR> is inert)
  if session.diff_win and vim.api.nvim_win_is_valid(session.diff_win) then
    pcall(vim.api.nvim_win_set_cursor, session.diff_win, { 1, 0 })
  end
end

--- Render the current stop (session.stop_idx) into all panels.
---@param session table
---@param opts table { syntax }
function M.stop(session, opts)
  opts = opts or {}
  local stop = session.journey and session.journey.stops[session.stop_idx]
  if not stop then
    return
  end
  if stop.overview then
    render_review(session)
  else
    render_diff(session, stop, opts)
  end
  render_chat(session, stop)
end

--- Repaint only the left/chat panel for the current stop.
---@param session table
function M.chat(session)
  local stop = session.journey and session.journey.stops[session.stop_idx]
  if stop then
    render_chat(session, stop)
  end
end

--- Backwards-compatible alias (the guide panel is now the chat panel).
M.guide = M.chat

--- Repaint only the guidance panel for the current stop (leaves the diff panel
--- and the reviewer's cursor untouched). Used when a background summary lands.
---@param session table
function M.guide(session)
  local stop = session.journey and session.journey.stops[session.stop_idx]
  if stop then
    render_guide(session, stop)
  end
end

return M
