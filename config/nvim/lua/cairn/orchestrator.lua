--- cairn/orchestrator.lua
--- The pipeline (source → parse → enrich → open UI → AI → re-render) plus the
--- review controller (the navigation action closures). Always renders a
--- fallback journey immediately, then swaps in the AI journey when/if it lands,
--- so the UI is never blocked and the tool works even without claude.

local config = require('cairn.config')
local state = require('cairn.state')
local source = require('cairn.source')
local parser = require('cairn.diff.parser')
local journey = require('cairn.journey')
local layout = require('cairn.ui.layout')
local render = require('cairn.ui.render')
local navigation = require('cairn.ui.navigation')
local persist = require('cairn.persist')

local M = {}

local function notify(msg, level)
  vim.notify('[cairn] ' .. msg, level or vim.log.levels.INFO)
end

--- Debounced persist of the live session (coalesces the summary-stream burst).
local save_timer
local function schedule_save()
  local s = state.get()
  if not s or not s.persist_key then
    return
  end
  save_timer = save_timer or (vim.uv or vim.loop).new_timer()
  save_timer:stop()
  save_timer:start(400, 0, vim.schedule_wrap(function()
    local live = state.get()
    if live then
      persist.save(live)
    end
  end))
end

--- Re-render the current stop with the active syntax setting.
local function rerender()
  local s = state.get()
  if s then
    render.stop(s, { syntax = config.get().syntax_highlight })
    schedule_save()
  end
end

--- Repaint only the chat panel for the current stop.
local function refresh_chat()
  local s = state.get()
  if s then
    render.chat(s)
    schedule_save()
  end
end

--- Scroll the diff (right) panel so a given source line is centered — used after
--- a comment/reply action so the reviewer sees where it landed. Call after a
--- rerender() (which rebuilds line_map for the current stop).
local function scroll_to_line(s, path, line)
  if not line or not s.diff_win or not vim.api.nvim_win_is_valid(s.diff_win) then
    return
  end
  for row, info in pairs(s.line_map or {}) do
    if info.path == path and (info.new_lnum == line or info.old_lnum == line) then
      pcall(vim.api.nvim_win_set_cursor, s.diff_win, { row, 0 })
      pcall(vim.api.nvim_win_call, s.diff_win, function()
        vim.cmd('normal! zz')
      end)
      return
    end
  end
end

local function gh_source()
  return require('cairn.source.github')
end

--- (Re)build the inline-thread index + discussion list from s.threads.
local function index_threads(s)
  s.threads_by_loc = {}
  s.discussion = {}
  for _, t in ipairs(s.threads or {}) do
    if t.kind == 'inline' and t.path and t.line then
      s.threads_by_loc[t.path] = s.threads_by_loc[t.path] or {}
      local bl = s.threads_by_loc[t.path]
      bl[t.line] = bl[t.line] or {}
      table.insert(bl[t.line], t)
    else
      table.insert(s.discussion, t)
    end
  end
end

--- Re-pull PR thread state from the remote and repaint. Called after a mutation
--- lands on GitHub (posting a comment directly, submitting a review, resolving)
--- so the newly-started/updated thread shows without a manual reload. Scheduled
--- and guarded so a stale session can't paint over a newer one; optional `scroll`
--- re-centers on the affected line after the repaint.
local function refresh_threads(s, scroll)
  vim.schedule(function()
    if state.get() ~= s or not state.active() or not s.pr then
      return
    end
    s.threads = gh_source().fetch_threads(s.pr.owner, s.pr.repo, s.pr.number, s.pr.cwd)
    index_threads(s)
    rerender()
    if scroll then
      scroll_to_line(s, scroll.path, scroll.line)
    end
  end)
end

--- Resolve { path, line, side, thread } under the cursor in the diff panel.
local function cursor_loc(s)
  if not s.diff_win or not vim.api.nvim_win_is_valid(s.diff_win) then
    return nil
  end
  local row = vim.api.nvim_win_get_cursor(s.diff_win)[1]
  local info = s.line_map[row]
  if not info then
    return nil
  end
  local side = info.kind == 'del' and 'LEFT' or 'RIGHT'
  local line = (info.kind == 'del') and info.old_lnum or info.new_lnum
  local thread
  local locs = s.threads_by_loc[info.path]
  if locs then
    for _, ln in ipairs({ info.new_lnum, info.old_lnum }) do
      if ln and locs[ln] and locs[ln][1] then
        thread = locs[ln][1]
        break
      end
    end
  end
  return { path = info.path, line = line, side = side, thread = thread }
end

local function require_pr(s)
  if not (s and s.pr) then
    notify('comments are only available for GitHub PR reviews', vim.log.levels.WARN)
    return false
  end
  return true
end

local function side_of(info)
  return info.kind == 'del' and 'LEFT' or 'RIGHT'
end
local function line_of(info)
  return (info.kind == 'del') and info.old_lnum or info.new_lnum
end

--- Resolve a { path, line, side, [start_line, start_side] } target from the
--- current visual selection in the diff panel. Uses the first and last diff
--- lines in the selection; collapses to a single line when only one is picked.
--- Returns nil (and leaves visual mode) if the selection has no diff lines.
local function selection_loc(s)
  local r1, r2 = vim.fn.line('v'), vim.fn.line('.')
  if r1 > r2 then
    r1, r2 = r2, r1
  end
  -- Exit visual mode so the compose float doesn't inherit it.
  vim.api.nvim_feedkeys(vim.api.nvim_replace_termcodes('<Esc>', true, false, true), 'n', false)

  local first, last
  for row = r1, r2 do
    local info = s.line_map[row]
    if info then
      first = first or info
      last = info
    end
  end
  if not first then
    return nil
  end
  -- Keep to a single file; if the selection crosses files, anchor on the first.
  if last.path ~= first.path then
    last = first
  end
  local tgt = { path = last.path, line = line_of(last), side = side_of(last), thread = nil }
  if line_of(first) and line_of(first) ~= tgt.line then
    tgt.start_line = math.min(line_of(first), tgt.line)
    tgt.line = math.max(line_of(first), tgt.line)
    tgt.start_side = side_of(first)
  end
  return tgt
end

--- The current stop and its hunks (context for comment drafting/refining).
local function current_stop_hunks(s)
  local stop = s.journey and s.journey.stops[s.stop_idx]
  local hunks = {}
  if stop then
    for _, id in ipairs(stop.hunk_ids) do
      if s.hunk_index[id] then
        table.insert(hunks, s.hunk_index[id])
      end
    end
  end
  return stop, hunks
end

--- An on_assist handler for the composer: refine the current draft with AI.
local function make_assist(s, target_desc)
  return function(text, replace)
    if vim.trim(text) == '' then
      notify('write a draft first, then ⌃a to refine')
      return
    end
    local opts = config.get()
    if not require('cairn.ai.client').available(opts.claude_cmd) then
      notify('claude CLI not found', vim.log.levels.WARN)
      return
    end
    local stop, hunks = current_stop_hunks(s)
    local prompt = require('cairn.ai.prompt').build_refine(stop or {}, hunks, target_desc, text)
    notify('refining…')
    require('cairn.ai.client').request(prompt, {
      claude_cmd = opts.claude_cmd,
      model = opts.model,
      cwd = s.repo_root,
      timeout_ms = opts.ai_timeout_ms,
    }, function(ok, reply, err)
      if ok and reply and vim.trim(reply) ~= '' then
        replace(vim.trim(reply))
      else
        notify('refine failed: ' .. (err or '?'), vim.log.levels.WARN)
      end
    end)
  end
end

--- Resolve a chat-suggested comment {path?, line, side} to a real diff line in
--- the current stop. Returns a validated target or nil.
local function resolve_target(s, stop, c)
  for _, id in ipairs(stop.hunk_ids) do
    local h = s.hunk_index[id]
    if h then
      local f = s.file_index[h.file_id]
      local path = f and (f.new_path or f.old_path)
      for _, l in ipairs(h.lines) do
        local num = (c.side == 'LEFT') and l.old_lnum or l.new_lnum
        local kind_ok = ((c.side == 'LEFT') and (l.kind == 'del')) or ((c.side ~= 'LEFT') and (l.kind ~= 'del'))
        if num == c.line and kind_ok and (not c.path or c.path == path) then
          return { path = path, line = c.line, side = c.side, start_line = c.start_line }
        end
      end
    end
  end
  return nil
end

--- Compose + append a comment draft for a resolved target.
local function draft_comment(s, tgt)
  local where = tgt.start_line and ('%s:%d-%d'):format(tgt.path, tgt.start_line, tgt.line)
    or ('%s:%d'):format(tgt.path, tgt.line)
  require('cairn.ui.comment').compose({ title = 'comment on ' .. where, on_assist = make_assist(s, where) }, function(body)
    table.insert(s.pending, {
      type = 'comment',
      path = tgt.path,
      line = tgt.line,
      side = tgt.side,
      start_line = tgt.start_line,
      start_side = tgt.start_side,
      body = body,
    })
    rerender()
    scroll_to_line(s, tgt.path, tgt.start_line or tgt.line)
    notify(('draft added — %d pending (cs to submit)'):format(#s.pending))
  end)
end

--- Turn a chat-suggested comment action into a prefilled composer at its line.
local function start_comment_from_action(s, stop, c)
  local tgt = resolve_target(s, stop, c)
  if not tgt then
    notify("couldn't map that suggestion to a diff line — place the cursor and use ca")
    return
  end
  local where = tgt.start_line and ('%s:%d-%d'):format(tgt.path, tgt.start_line, tgt.line)
    or ('%s:%d'):format(tgt.path, tgt.line)
  require('cairn.ui.comment').compose({
    title = 'comment on ' .. where .. ' (from chat)',
    body = c.body,
    on_assist = make_assist(s, where),
  }, function(body)
    table.insert(s.pending, {
      type = 'comment',
      path = tgt.path,
      line = tgt.line,
      side = tgt.side,
      start_line = tgt.start_line,
      body = body,
    })
    rerender()
    scroll_to_line(s, tgt.path, tgt.start_line or tgt.line)
    notify(('draft added — %d pending (cs to submit)'):format(#s.pending))
  end)
end

--- Navigate to a specific 1-based stop index (clamped).
function M.goto_stop(idx)
  local s = state.get()
  if not s or not s.journey then
    return
  end
  local n = #s.journey.stops
  s.stop_idx = math.max(1, math.min(idx, n))
  rerender()
end

function M.next_stop()
  local s = state.get()
  if s then
    M.goto_stop(s.stop_idx + 1)
  end
end

function M.prev_stop()
  local s = state.get()
  if s then
    M.goto_stop(s.stop_idx - 1)
  end
end

--- Draft a reply to a specific thread (used by <CR> on a thread comment line).
local function reply_to(s, thread)
  if not thread or not thread.id then
    notify('cannot reply to this thread')
    return
  end
  local header = {}
  for _, c in ipairs(thread.comments) do
    table.insert(header, c.author .. ': ' .. c.body)
  end
  local where = (thread.path or '?') .. ':' .. tostring(thread.line)
  require('cairn.ui.comment').compose({ title = 'reply to thread @ ' .. where, header = header, on_assist = make_assist(s, where) }, function(body)
    table.insert(s.pending, { type = 'reply', thread_id = thread.id, path = thread.path, line = thread.line, body = body })
    rerender()
    scroll_to_line(s, thread.path, thread.line)
    notify(('reply drafted — %d pending (cs to submit)'):format(#s.pending))
  end)
end

--- Edit a pending draft's body in place (used by <CR> on a draft line).
local function edit_draft(s, draft)
  local where = draft.start_line and ('%s:%d-%d'):format(draft.path, draft.start_line, draft.line)
    or ('%s:%d'):format(draft.path or '?', draft.line or 0)
  require('cairn.ui.comment').compose({
    title = 'edit ' .. (draft.type == 'reply' and 'reply' or 'comment') .. ' @ ' .. where,
    body = draft.body,
    on_assist = make_assist(s, where),
  }, function(body)
    draft.body = body -- draft is a reference into s.pending → edits in place
    rerender()
    scroll_to_line(s, draft.path, draft.line)
    notify('draft updated')
  end)
end

--- Draft a reply to a top-level PR discussion message (a new PR comment).
local function reply_conversation(s, item)
  local header = {}
  for _, c in ipairs(item.comments or {}) do
    table.insert(header, c.author .. ': ' .. c.body)
  end
  require('cairn.ui.comment').compose({ title = 'reply to PR discussion', header = header, on_assist = make_assist(s, 'PR discussion') }, function(body)
    table.insert(s.pending, { type = 'conversation', body = body })
    rerender()
    notify(('discussion reply drafted — %d pending (cs to submit)'):format(#s.pending))
  end)
end

--- Edit a pending discussion reply in place.
local function edit_conversation_draft(s, draft)
  require('cairn.ui.comment').compose({ title = 'edit discussion reply', body = draft.body, on_assist = make_assist(s, 'PR discussion') }, function(body)
    draft.body = body
    rerender()
    notify('draft updated')
  end)
end

--- In the chat panel: on a discussion line reply/edit; otherwise open the chat.
function M.chat_activate()
  local s = state.get()
  if not s then
    return
  end
  if s.chat_win and vim.api.nvim_win_is_valid(s.chat_win) then
    local row = vim.api.nvim_win_get_cursor(s.chat_win)[1]
    local c = s.chat_comment_rows and s.chat_comment_rows[row]
    if c then
      if c.type == 'stop' then
        M.goto_stop(c.idx) -- walkthrough entry → jump to that stop
      elseif c.type == 'conversation' then
        reply_conversation(s, c.item)
      elseif c.type == 'conversation-draft' then
        edit_conversation_draft(s, c.pending)
      elseif c.type == 'review' then
        notify("can't reply to a review summary")
      end
      return
    end
  end
  M.ask()
end

--- <CR>: on a comment line edit a draft / reply to a thread; otherwise open the
--- real source file at the code line under the cursor.
function M.jump()
  local s = state.get()
  if not s or not s.diff_win or not vim.api.nvim_win_is_valid(s.diff_win) then
    return
  end
  local row = vim.api.nvim_win_get_cursor(s.diff_win)[1]
  local c = s.comment_rows and s.comment_rows[row]
  if c then
    if c.type == 'draft' then
      edit_draft(s, c.pending)
    elseif c.type == 'thread' then
      reply_to(s, c.thread)
    end
    return
  end
  local info = s.line_map[row]
  if not info or not info.path then
    notify('no source location on this line')
    return
  end
  local lnum = info.new_lnum or info.old_lnum
  local full = s.repo_root and (s.repo_root .. '/' .. info.path) or info.path
  if vim.fn.filereadable(full) ~= 1 then
    notify('file not available locally: ' .. info.path, vim.log.levels.WARN)
    return
  end
  vim.cmd('tabedit ' .. vim.fn.fnameescape(full))
  if lnum then
    pcall(vim.api.nvim_win_set_cursor, 0, { lnum, 0 })
    vim.cmd('normal! zz')
  end
end

--- Mark the current stop reviewed and advance.
function M.mark()
  local s = state.get()
  if not s or not s.journey then
    return
  end
  local stop = s.journey.stops[s.stop_idx]
  if stop then
    s.reviewed[stop.id] = true
    if s.stop_idx < #s.journey.stops then
      M.next_stop()
    else
      rerender()
    end
  end
end

function M.toggle_context()
  local s = state.get()
  if s then
    s.show_context = not s.show_context
    rerender()
  end
end

--- Draft an inline comment on the current line (added to the pending review).
function M.comment_line()
  local s = state.get()
  if not require_pr(s) then
    return
  end
  local loc = cursor_loc(s)
  if not loc or not loc.line then
    notify('put the cursor on a diff line')
    return
  end
  draft_comment(s, loc)
end

--- Draft an inline comment spanning the visual selection (multi-line range).
function M.comment_selection()
  local s = state.get()
  if not require_pr(s) then
    return
  end
  local loc = selection_loc(s)
  if not loc or not loc.line then
    notify('select one or more diff lines')
    return
  end
  draft_comment(s, loc)
end

--- Draft a reply to the thread under the cursor (added to the pending review).
function M.reply_thread()
  local s = state.get()
  if not require_pr(s) then
    return
  end
  local loc = cursor_loc(s)
  if not loc or not loc.thread then
    notify('no thread on this line')
    return
  end
  local header = {}
  for _, c in ipairs(loc.thread.comments) do
    table.insert(header, c.author .. ': ' .. c.body)
  end
  require('cairn.ui.comment').compose({ title = 'reply', header = header }, function(body)
    table.insert(s.pending, { type = 'reply', thread_id = loc.thread.id, path = loc.path, line = loc.line, body = body })
    rerender()
    scroll_to_line(s, loc.path, loc.line)
    notify(('reply drafted — %d pending (cs to submit)'):format(#s.pending))
  end)
end

--- Inline threads on the stop, in a stable order (their appearance in the diff).
--- Used both to show the chat the threads and to resolve a "reply to thread N".
local function stop_threads(s, stop)
  local seen, out = {}, {}
  for _, id in ipairs(stop.hunk_ids) do
    local h = s.hunk_index[id]
    if h then
      local f = s.file_index[h.file_id]
      local path = f and (f.new_path or f.old_path)
      local locs = path and s.threads_by_loc[path]
      if locs then
        for _, l in ipairs(h.lines) do
          for _, num in ipairs({ l.new_lnum, l.old_lnum }) do
            if num and locs[num] then
              for _, t in ipairs(locs[num]) do
                if not seen[t] then
                  seen[t] = true
                  table.insert(out, t)
                end
              end
            end
          end
        end
      end
    end
  end
  return out
end

--- Turn a chat-suggested reply action into a prefilled reply composer.
local function start_reply_from_action(s, stop, a, threads)
  local t = threads[a.thread]
  if not t or not t.id then
    notify("couldn't find that thread to reply to")
    return
  end
  local header = {}
  for _, c in ipairs(t.comments) do
    table.insert(header, c.author .. ': ' .. c.body)
  end
  local where = (t.path or '?') .. ':' .. tostring(t.line)
  require('cairn.ui.comment').compose({
    title = 'reply to thread @ ' .. where,
    header = header,
    body = a.body,
    on_assist = make_assist(s, where),
  }, function(body)
    table.insert(s.pending, { type = 'reply', thread_id = t.id, path = t.path, line = t.line, body = body })
    rerender()
    scroll_to_line(s, t.path, t.line)
    notify(('reply drafted — %d pending (cs to submit)'):format(#s.pending))
  end)
end

--- Compose + immediately post a single comment for a resolved target.
local function post_now(s, tgt)
  local where = tgt.start_line and ('%s:%d-%d'):format(tgt.path, tgt.start_line, tgt.line)
    or ('%s:%d'):format(tgt.path, tgt.line)
  require('cairn.ui.comment').compose({ title = 'comment now on ' .. where, on_assist = make_assist(s, where) }, function(body)
    if vim.fn.confirm(('Post this comment to PR #%s now?'):format(s.pr.number), '&Yes\n&No', 2) ~= 1 then
      notify('cancelled')
      return
    end
    local ok, err = gh_source().add_comment(s.pr, {
      path = tgt.path,
      line = tgt.line,
      side = tgt.side,
      start_line = tgt.start_line,
      start_side = tgt.start_side,
      body = body,
    })
    if ok then
      notify('comment posted — refreshing thread')
      -- Re-pull so the brand-new thread appears inline (it isn't in local state).
      refresh_threads(s, { path = tgt.path, line = tgt.start_line or tgt.line })
    else
      notify('post failed: ' .. (err or '?'), vim.log.levels.ERROR)
    end
  end)
end

--- Post a single inline comment immediately (current line, with confirm).
function M.comment_now()
  local s = state.get()
  if not require_pr(s) then
    return
  end
  local loc = cursor_loc(s)
  if not loc or not loc.line then
    notify('put the cursor on a diff line')
    return
  end
  post_now(s, loc)
end

--- Post an immediate comment spanning the visual selection (multi-line range).
function M.comment_now_selection()
  local s = state.get()
  if not require_pr(s) then
    return
  end
  local loc = selection_loc(s)
  if not loc or not loc.line then
    notify('select one or more diff lines')
    return
  end
  post_now(s, loc)
end

--- Resolve the thread under the cursor (with confirm).
function M.resolve_under_cursor()
  local s = state.get()
  if not require_pr(s) then
    return
  end
  local loc = cursor_loc(s)
  if not loc or not loc.thread or not loc.thread.id then
    notify('no thread on this line')
    return
  end
  if vim.fn.confirm('Resolve this thread?', '&Yes\n&No', 2) ~= 1 then
    return
  end
  local ok, err = gh_source().resolve_thread(s.pr, loc.thread.id)
  if ok then
    loc.thread.resolved = true -- optimistic; refresh pulls the authoritative state
    rerender()
    notify('thread resolved — refreshing')
    refresh_threads(s)
  else
    notify('resolve failed: ' .. (err or '?'), vim.log.levels.ERROR)
  end
end

--- Manually re-pull PR thread state from the remote (e.g. to pick up comments
--- teammates posted since the review was opened).
function M.refresh()
  local s = state.get()
  if not require_pr(s) then
    return
  end
  notify('refreshing PR threads…')
  refresh_threads(s)
end

--- Discard all pending drafts (with confirm).
function M.discard_pending()
  local s = state.get()
  if not s then
    return
  end
  if #s.pending == 0 then
    notify('no pending drafts')
    return
  end
  if vim.fn.confirm(('Discard %d pending draft(s)?'):format(#s.pending), '&Yes\n&No', 2) ~= 1 then
    return
  end
  s.pending = {}
  rerender()
  notify('drafts discarded')
end

--- Is the current stop the overview / review hub?
local function on_overview(s)
  local stop = s and s.journey and s.journey.stops[s.stop_idx]
  return stop ~= nil and stop.overview == true
end

--- Actually POST the review to GitHub using the chosen verdict + body + drafts.
local function do_submit(s)
  if s.review_event == 'COMMENT' and #s.pending == 0 and vim.trim(s.review_body) == '' then
    notify('nothing to submit — draft a comment, or pick Approve / Request changes (cv)')
    return
  end
  local ok, err = gh_source().submit_review(s.pr, s.pending, s.review_event, s.review_body)
  if not ok then
    notify('submit failed: ' .. (err or '?'), vim.log.levels.ERROR)
    return
  end
  s.pending = {}
  notify('review submitted (' .. s.review_event .. ') — refreshing threads')
  refresh_threads(s)
end

--- Finalize: from a code stop, jump back to the overview/review page; when
--- already on it, submit the review.
function M.submit_review()
  local s = state.get()
  if not s or not s.journey then
    return
  end
  if on_overview(s) then
    if not require_pr(s) then
      return
    end
    do_submit(s)
  else
    M.goto_stop(1)
    notify('review summary — set a verdict (cv) and submit (cs)')
  end
end

--- Cycle the review verdict (overview page only).
function M.cycle_verdict()
  local s = state.get()
  if not s or not on_overview(s) or not require_pr(s) then
    return
  end
  local order = { 'COMMENT', 'APPROVE', 'REQUEST_CHANGES' }
  for i, ev in ipairs(order) do
    if ev == s.review_event then
      s.review_event = order[i % #order + 1]
      break
    end
  end
  rerender()
  notify('verdict: ' .. s.review_event)
end

--- Edit the overall review summary body (overview page only).
function M.edit_review_body()
  local s = state.get()
  if not s or not on_overview(s) or not require_pr(s) then
    return
  end
  require('cairn.ui.comment').compose({ title = 'review summary', body = s.review_body }, function(body)
    s.review_body = body
    rerender()
  end)
end

--- Delete the draft under the cursor on the overview page.
function M.delete_draft()
  local s = state.get()
  if not s or not on_overview(s) then
    return
  end
  if not s.diff_win or not vim.api.nvim_win_is_valid(s.diff_win) then
    return
  end
  local row = vim.api.nvim_win_get_cursor(s.diff_win)[1]
  local idx = s.review_rows and s.review_rows[row]
  if not idx then
    notify('put the cursor on a draft to delete it')
    return
  end
  table.remove(s.pending, idx)
  rerender()
  notify(('deleted draft — %d pending'):format(#s.pending))
end

--- Start / continue the AI conversation for the current stop.
function M.ask()
  local s = state.get()
  if not s or not s.journey then
    return
  end
  local stop = s.journey.stops[s.stop_idx]
  if not stop then
    return
  end
  local opts = config.get()
  if not require('cairn.ai.client').available(opts.claude_cmd) then
    notify('claude CLI not found — chat unavailable', vim.log.levels.WARN)
    return
  end
  stop.chat = stop.chat or { messages = {}, busy = false }
  if stop.chat.busy then
    notify('waiting for the previous reply…')
    return
  end
  require('cairn.ui.comment').compose({ title = 'ask about: ' .. (stop.title or 'this stop') }, function(msg)
    table.insert(stop.chat.messages, { role = 'user', text = msg })
    stop.chat.busy = true
    refresh_chat()

    local hunks = {}
    for _, id in ipairs(stop.hunk_ids) do
      if s.hunk_index[id] then
        table.insert(hunks, s.hunk_index[id])
      end
    end
    local threads = stop_threads(s, stop)
    -- Numbered references in chat ("comment on 1") map to the suggestions shown
    -- in the opening; fall back to the checks if no suggestions were generated.
    local points = (stop.suggestions and #stop.suggestions > 0) and stop.suggestions or stop.what_to_look
    local prompt = require('cairn.ai.prompt').build_chat(stop, hunks, s.intent, stop.chat.messages, points, threads)
    require('cairn.ai.client').request(prompt, {
      claude_cmd = opts.claude_cmd,
      model = opts.model,
      cwd = s.repo_root,
      timeout_ms = opts.ai_timeout_ms,
    }, function(ok, text, err)
      if state.get() ~= s then
        return
      end
      stop.chat.busy = false
      local parsed = ok and require('cairn.ai.schema').parse_chat(text) or { reply = '[error: ' .. (err or '?') .. ']' }
      table.insert(stop.chat.messages, {
        role = 'assistant',
        text = (parsed.reply ~= '' and parsed.reply) or '(no reply)',
      })
      refresh_chat()
      -- If the model proposed an action, start the AI-assisted draft.
      if parsed.action then
        if parsed.action.type == 'reply' then
          start_reply_from_action(s, stop, parsed.action, threads)
        else
          start_comment_from_action(s, stop, parsed.action)
        end
      end
    end)
  end)
end

--- Distill this stop's chat into a review comment, anchored at the cursor line.
--- Opens the composer prefilled with the AI draft for you to edit before filing.
function M.comment_from_chat()
  local s = state.get()
  if not require_pr(s) then
    return
  end
  local loc = cursor_loc(s)
  if not loc or not loc.line then
    notify('put the cursor on a diff line to anchor the comment')
    return
  end
  local stop, hunks = current_stop_hunks(s)
  if not stop or not stop.chat or #stop.chat.messages == 0 then
    notify('no conversation on this stop — press ga to chat first, or ca to comment')
    return
  end
  local opts = config.get()
  if not require('cairn.ai.client').available(opts.claude_cmd) then
    notify('claude CLI not found', vim.log.levels.WARN)
    return
  end
  local where = ('%s:%d'):format(loc.path, loc.line)
  notify('distilling the conversation into a comment…')
  local prompt = require('cairn.ai.prompt').build_distill(stop, hunks, stop.chat.messages)
  require('cairn.ai.client').request(prompt, {
    claude_cmd = opts.claude_cmd,
    model = opts.model,
    cwd = s.repo_root,
    timeout_ms = opts.ai_timeout_ms,
  }, function(ok, draft, err)
    if state.get() ~= s then
      return
    end
    if not ok then
      notify('distill failed: ' .. (err or '?'), vim.log.levels.WARN)
      return
    end
    require('cairn.ui.comment').compose({
      title = 'comment on ' .. where .. ' (from chat)',
      body = vim.trim(draft or ''),
      on_assist = make_assist(s, where),
    }, function(body)
      table.insert(s.pending, { type = 'comment', path = loc.path, line = loc.line, side = loc.side, body = body })
      rerender()
      scroll_to_line(s, loc.path, loc.line)
      notify(('draft added — %d pending (cs to submit)'):format(#s.pending))
    end)
  end)
end

--- Clear the current stop's conversation.
function M.clear_chat()
  local s = state.get()
  if not s or not s.journey then
    return
  end
  local stop = s.journey.stops[s.stop_idx]
  if not stop or not stop.chat or #stop.chat.messages == 0 then
    notify('no chat to clear on this stop')
    return
  end
  if stop.chat.busy then
    notify('wait for the current reply first')
    return
  end
  stop.chat = { messages = {}, busy = false }
  refresh_chat()
  notify('chat cleared for this stop')
end

--- Close the review tab. Flushes the latest state to the cache first, unless
--- `no_save` is set (recompute closes without saving so it can drop the cache).
function M.close(no_save)
  local s = state.get()
  if s then
    if not no_save then
      persist.save(s) -- flush latest state synchronously
    end
    if s.pool then
      require('cairn.ai.pool').cancel(s.pool)
      s.pool = nil
    end
    layout.close(s)
  end
  state.session = nil
end

--- Discard the resume-cache for the current review.
function M.forget_cache()
  local s = state.get()
  if s and s.persist_raw then
    -- Cancel any pending debounced save so it can't immediately re-write the file.
    if save_timer then
      save_timer:stop()
    end
    persist.forget(s.persist_raw)
    notify('cleared the saved state for this review')
  end
end

--- Clear the local cache for the current review and re-run it from scratch
--- (re-charts instead of resuming). Any pending drafts/progress are dropped.
function M.recompute()
  local s = state.get()
  if not s then
    notify('no active review to recompute')
    return
  end
  local spec = s.spec
  if not spec then
    notify('cannot recompute this review (unknown source)', vim.log.levels.WARN)
    return
  end
  local raw = s.persist_raw
  if save_timer then
    save_timer:stop() -- don't let a queued save resurrect the cache we're clearing
  end
  -- Close first WITHOUT flushing (a normal close would re-save the state we're
  -- discarding), then drop the cache, then re-run — start() now finds no cache
  -- and charts fresh instead of resuming.
  M.close(true)
  if raw then
    persist.forget(raw)
  end
  notify('cleared cache — recomputing review…')
  M.start(spec)
end

--- Bind the review keymaps on both panels.
local function attach_nav(s)
  local actions = {
    next = M.next_stop,
    prev = M.prev_stop,
    jump = M.jump,
    mark = M.mark,
    toggle_context = M.toggle_context,
    quit = M.close,
    help = navigation.help,
    ask = M.ask,
    clear_chat = M.clear_chat,
  }
  -- Finalize (cs) works everywhere: it navigates to the overview/review page,
  -- and submits when you're already there.
  actions.submit = M.submit_review
  if s.pr then
    actions.comment = M.comment_line
    actions.comment_range = M.comment_selection
    actions.reply = M.reply_thread
    actions.comment_now = M.comment_now
    actions.comment_now_range = M.comment_now_selection
    actions.comment_from_chat = M.comment_from_chat
    actions.resolve = M.resolve_under_cursor
    actions.discard = M.discard_pending
    actions.refresh = M.refresh
    -- Overview/review-page actions (no-ops off the overview stop).
    actions.verdict = M.cycle_verdict
    actions.review_body = M.edit_review_body
    actions.delete_draft = M.delete_draft
  end
  navigation.attach(s.diff_buf, actions, true)

  -- These panels are read-only; entering insert would just throw E21. Repurpose
  -- the "start typing" keys instead: on the diff panel they start a comment on
  -- the current line (PR reviews), in the chat panel they open the composer.
  local insert_keys = { 'i', 'a', 'o', 'I', 'A', 'O' }
  local diff_start = function()
    if not s.pr then
      return -- read-only; silently swallow so no E21 flash
    end
    local stop = s.journey and s.journey.stops[s.stop_idx]
    if stop and stop.overview then
      M.edit_review_body() -- on the summary page, edit the review body
    else
      M.comment_line() -- on a code stop, comment on the current line
    end
  end
  for _, lhs in ipairs(insert_keys) do
    vim.keymap.set('n', lhs, diff_start, { buffer = s.diff_buf, nowait = true, silent = true, desc = 'cairn: start typing (comment / review body)' })
  end

  if s.chat_buf then
    navigation.attach(s.chat_buf, actions, false)
    -- On a discussion line these reply/edit; otherwise they open the chat.
    for _, lhs in ipairs(insert_keys) do
      vim.keymap.set('n', lhs, M.chat_activate, { buffer = s.chat_buf, nowait = true, silent = true, desc = 'cairn: reply / ask' })
    end
    vim.keymap.set('n', '<CR>', M.chat_activate, { buffer = s.chat_buf, nowait = true, silent = true, desc = 'cairn: reply / ask' })
    -- File the conversation as a comment straight from the chat panel.
    if s.pr then
      vim.keymap.set('n', 'cf', M.comment_from_chat, { buffer = s.chat_buf, nowait = true, silent = true, desc = 'cairn: comment from chat' })
    end
  end
end

--- Is this session still the live one? (Guards async callbacks against a review
--- being closed/replaced while a request was in flight.)
local function still_live(s)
  return state.get() == s and state.active()
end

--- Summarize long PR discussion messages with a fast model, concurrently, and
--- refresh the overview as each lands. Best-effort; cached on the item.
local function summarize_discussion(s, opts)
  local client = require('cairn.ai.client')
  if opts.disable_ai or not client.available(opts.claude_cmd) then
    return
  end
  local pool_mod = require('cairn.ai.pool')
  local pool = pool_mod.new(opts.ai_concurrency)
  for _, item in ipairs(s.discussion or {}) do
    local c = item.comments and item.comments[1]
    if c and c.body and #c.body > (opts.summarize_over or 600) and not item.summary then
      local this = item
      pool_mod.submit(pool, function(finish)
        if not still_live(s) then
          finish()
          return { cancel = function() end }
        end
        local prompt = require('cairn.ai.prompt').build_discussion_summary(c.body)
        return client.request(prompt, {
          claude_cmd = opts.claude_cmd,
          model = opts.discussion_model or 'haiku',
          cwd = s.repo_root,
          timeout_ms = opts.ai_timeout_ms,
        }, function(ok, text, _)
          if still_live(s) and ok and text and vim.trim(text) ~= '' then
            this.summary = vim.trim(text)
            refresh_chat()
          end
          finish()
        end)
      end)
    end
  end
end

--- Fan out one summary request per stop through the worker pool. Each landing
--- patches its stop and refreshes the guide without disturbing the diff cursor.
local function enrich_stops(s, raw, opts)
  local client = require('cairn.ai.client')
  local schema = require('cairn.ai.schema')
  local prompt_mod = require('cairn.ai.prompt')
  local pool_mod = require('cairn.ai.pool')

  s.pool = pool_mod.new(opts.ai_concurrency)
  local pool = s.pool

  -- Enqueue in stop order so the earliest stops (where the reviewer starts)
  -- summarize first. Skip the synthetic overview stop (no hunks to summarize).
  for _, stop in ipairs(s.journey.stops) do
    if not stop.overview and #stop.hunk_ids > 0 then
    stop.status = 'queued'
    local this_stop = stop
    pool_mod.submit(pool, function(finish)
      if not still_live(s) then
        finish()
        return { cancel = function() end }
      end
      this_stop.status = 'summarizing'
      refresh_chat()

      -- Gather this stop's hunks (full bodies — small) and any unresolved
      -- inline threads on the files it touches.
      local hunks = {}
      local stop_threads, seen_path = {}, {}
      for _, id in ipairs(this_stop.hunk_ids) do
        local h = s.hunk_index[id]
        if h then
          table.insert(hunks, h)
          local f = s.file_index[h.file_id]
          local path = f and (f.new_path or f.old_path)
          if path and not seen_path[path] then
            seen_path[path] = true
            for _, list in pairs(s.threads_by_loc[path] or {}) do
              for _, t in ipairs(list) do
                if not t.resolved then
                  table.insert(stop_threads, t)
                end
              end
            end
          end
        end
      end
      local prompt = prompt_mod.build_summary(this_stop.title, hunks, raw.intent, {
        max_prompt_bytes = 60 * 1024,
        threads = stop_threads,
      })

      return client.request(prompt, {
        claude_cmd = opts.claude_cmd,
        model = opts.chart_model or opts.model,
        cwd = s.repo_root,
        timeout_ms = opts.ai_timeout_ms,
      }, function(ok, text, err)
        if still_live(s) then
          if ok then
            local summary = schema.parse_summary(text)
            if summary then
              journey.apply_summary(this_stop, summary)
            else
              this_stop.status = 'done' -- keep the plan's one-liner
            end
          else
            this_stop.status = 'done' -- silent: don't spam on per-stop failure
          end
          refresh_chat()
        end
        finish()
      end)
    end)
    end
  end
end

--- Charting: a fast plan call orders the files into stops (under the overview
--- stop), then per-stop summaries stream in concurrently. The overview stop
--- (already at stops[1]) is preserved at the front of whatever journey results.
local function chart_concurrent(s, raw, opts)
  local client = require('cairn.ai.client')
  local schema = require('cairn.ai.schema')
  local prompt_mod = require('cairn.ai.prompt')

  local overview = s.journey.stops[1] -- the synthetic overview stop
  local function with_overview(j)
    table.insert(j.stops, 1, overview)
    for i, st in ipairs(j.stops) do
      st.rank = i
    end
    return j
  end

  local backend, model = client.describe({ model = opts.chart_model or opts.model })
  local t0 = (vim.uv or vim.loop).hrtime()
  s.badge = 'charting'
  rerender()
  notify(('planning the review [%s · %s] — summaries stream in as you read…'):format(backend, model))

  local prompt = prompt_mod.build_plan(raw, s.files, { max_stops = opts.max_stops })
  client.request(prompt, {
    claude_cmd = opts.claude_cmd,
    model = opts.chart_model or opts.model,
    cwd = s.repo_root,
    timeout_ms = opts.ai_timeout_ms,
  }, function(ok, text, err)
    if not still_live(s) then
      return
    end
    local plan = ok and select(1, schema.parse_plan(text)) or nil
    local skeleton = plan and journey.from_plan(plan, s.files) or nil
    if not skeleton then
      -- Charting failed/unusable — fall back to file-order code stops.
      s.journey = with_overview(journey.fallback(s.files))
      s.badge = 'fallback'
      s.stop_idx = 1
      rerender()
      notify(('charting failed (%s) — showing file order'):format(ok and 'unusable plan' or (err or '?')), vim.log.levels.WARN)
      return
    end
    s.journey = with_overview(skeleton)
    s.badge = 'ai'
    s.stop_idx = 1
    s.reviewed = {}
    rerender()
    notify(('planned %d stops [%s · %.1fs] — start on the summary; summaries generating'):format(#skeleton.stops, backend, ((vim.uv or vim.loop).hrtime() - t0) / 1e9))
    enrich_stops(s, raw, opts)
  end)
end

--- Is a comment's (path, line, side) still a line in the current diff?
local function line_present(s, path, line, side)
  local f = s.file_index[path]
  if not f then
    return false
  end
  for _, h in ipairs(f.hunks) do
    for _, l in ipairs(h.lines) do
      local n = (side == 'LEFT') and l.old_lnum or l.new_lnum
      local kind_ok = ((side == 'LEFT') and l.kind == 'del') or ((side ~= 'LEFT') and l.kind ~= 'del')
      if n == line and kind_ok then
        return true
      end
    end
  end
  return false
end

--- Rebuild the session's journey + drafts from cached state, reconciled against
--- the freshly parsed diff. Returns true if a usable journey was restored.
--- Keeps as much as possible; silently drops what can't re-anchor.
local function restore_cached(s, cached, files, ov_title, ov_summary)
  local used, stops = {}, {}
  for _, st in ipairs(cached.stops or {}) do
    local ids = {}
    for _, id in ipairs(st.hunk_ids or {}) do
      if s.hunk_index[id] and not used[id] then
        used[id] = true
        ids[#ids + 1] = id
      end
    end
    if #ids > 0 then
      st.hunk_ids = ids
      st.status = 'done' -- never resume mid-"summarizing"
      if st.chat then
        st.chat.busy = false
      end
      stops[#stops + 1] = st
    end
  end

  -- Sweep hunks not covered by a surviving stop (new/changed code) into a stop.
  local remaining = {}
  for _, f in ipairs(files) do
    for _, h in ipairs(f.hunks) do
      if not used[h.id] then
        remaining[#remaining + 1] = h.id
      end
    end
  end
  if #remaining > 0 then
    stops[#stops + 1] = {
      id = 'stop-remaining',
      title = 'Remaining changes',
      narration = 'Changes not covered by the resumed plan (new since it was charted).',
      what_to_look = {},
      suggestions = {},
      hunk_ids = remaining,
      context = {},
      status = 'done',
    }
  end

  if #stops == 0 then
    return false -- nothing survived; let the caller chart fresh
  end

  -- Reconcile drafts: replies are thread-anchored (keep); comments need their
  -- line to still be in the diff.
  local kept, dropped = {}, 0
  for _, p in ipairs(cached.pending or {}) do
    if p.type == 'reply' or p.type == 'conversation' or line_present(s, p.path, p.line, p.side) then
      kept[#kept + 1] = p
    else
      dropped = dropped + 1
    end
  end

  s.pending = kept
  s.review_event = cached.review_event or 'COMMENT'
  s.review_body = cached.review_body or ''
  s.reviewed = cached.reviewed or {}

  table.insert(stops, 1, journey.overview_stop(ov_title, ov_summary))
  for i, st in ipairs(stops) do
    st.rank = i
  end
  s.journey = { title = ov_title, summary = ov_summary, source = 'ai', stops = stops }
  s.badge = 'ai'
  s.stop_idx = math.max(1, math.min(cached.stop_idx or 1, #stops))

  local changed = cached.fingerprint ~= s.fingerprint
  local note = ('resumed review — %d stops, %d draft(s)'):format(#stops - 1, #kept)
  if changed then
    note = note .. (dropped > 0 and (', %d draft(s) dropped after changes'):format(dropped) or ' (diff changed, reconciled)')
  end
  notify(note)
  return true
end

--- Start a review for the given spec.
--- @param spec table { kind="git"|"github", mode?, base?, pr? }
function M.start(spec)
  local opts = config.get()

  -- One review at a time.
  if state.active() then
    M.close()
  end

  local raw, err = source.resolve(spec)
  if not raw then
    notify(err or 'could not resolve diff', vim.log.levels.ERROR)
    return
  end
  if vim.trim(raw.text or '') == '' then
    notify('no changes to review')
    return
  end

  local files = parser.parse(raw.text)
  if #files == 0 then
    notify('no changes to review')
    return
  end

  local s = state.reset()
  s.spec = spec -- remembered so M.recompute can restart this same review
  s.files = files
  s.repo_root = raw.repo_root
  s.source_kind = raw.kind
  s.intent = raw.intent
  for _, f in ipairs(files) do
    s.file_index[f.id] = f
    for _, h in ipairs(f.hunks) do
      s.hunk_index[h.id] = h
    end
  end

  -- PR threads (github source): index inline threads for inline rendering;
  -- conversation/review threads go to the overview.
  s.pr = raw.pr
  s.threads = raw.threads or {}
  index_threads(s)
  summarize_discussion(s, opts) -- fast-model summaries of long discussion messages

  -- Enrich (best-effort) before we build any journey.
  if opts.enrich and opts.enrich.treesitter then
    pcall(function()
      require('cairn.enrich.treesitter').annotate(files, raw.repo_root, { budget_ms = opts.enrich.budget_ms })
    end)
  end

  -- Overview stop (stop 1): the PR/change summary + review hub.
  local adds, dels = 0, 0
  for _, f in ipairs(files) do
    for _, h in ipairs(f.hunks) do
      for _, l in ipairs(h.lines) do
        if l.kind == 'add' then
          adds = adds + 1
        elseif l.kind == 'del' then
          dels = dels + 1
        end
      end
    end
  end
  local ov_title = vim.trim((vim.split(raw.intent or '', '\n', { plain = true })[1] or ''))
  if ov_title == '' then
    ov_title = s.pr and ('PR #' .. s.pr.number) or 'Review'
  end
  local ov_summary = ('%d files changed · +%d / -%d'):format(#files, adds, dels)

  s.stop_idx = 1
  layout.open(s, opts.layout)
  attach_nav(s)

  -- Resume from cache when available (skips charting; reconciles against the
  -- current diff).
  if opts.persist then
    s.persist_key = persist.key(raw)
    s.persist_raw = raw
    s.fingerprint = persist.fingerprint(files)
    local cached = persist.load(raw)
    if cached and restore_cached(s, cached, files, ov_title, ov_summary) then
      rerender()
      return
    end
  end

  local can_chart = not opts.disable_ai
    and #files <= opts.max_files
    and require('cairn.ai.client').available(opts.claude_cmd)

  if can_chart then
    -- Show the summary immediately; code stops appear when the plan lands (we no
    -- longer flash a raw file-order journey first — charting is fast).
    s.journey = {
      title = ov_title,
      summary = ov_summary,
      source = 'ai',
      stops = { journey.overview_stop(ov_title, ov_summary) },
    }
    s.badge = 'charting'
    rerender()
    chart_concurrent(s, raw, opts)
  else
    -- No AI: file-order code stops under the overview.
    s.journey = journey.with_overview(journey.fallback(files), ov_title, ov_summary)
    s.badge = 'fallback'
    rerender()
    if opts.disable_ai then
      notify('AI charting disabled — showing file order')
    elseif #files > opts.max_files then
      notify(('%d files — skipping AI, showing file order'):format(#files), vim.log.levels.WARN)
    else
      notify('no AI backend available — showing file order (set an API key or install Claude Code)', vim.log.levels.WARN)
    end
  end
end

return M
