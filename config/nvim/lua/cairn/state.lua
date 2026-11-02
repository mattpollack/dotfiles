--- cairn/state.lua
--- Live review session. One review at a time (MVP): a fresh reset() wipes the
--- previous session. Holds the journey, indices for hunk/file lookup, the tab
--- and its buffers/windows, the current stop, reviewed-progress, and the
--- render line-map used by <CR> to jump to the true source location.

local M = {}

---@type table|nil
M.session = nil

--- Start a brand new empty session, replacing any previous one.
---@return table
function M.reset()
  M.session = {
    journey = nil, -- Journey (see journey.lua)
    files = {}, -- File[] from the parser
    file_index = {}, -- [file.id] = File
    hunk_index = {}, -- [hunk.id] = Hunk
    stop_idx = 1,
    reviewed = {}, -- [stop.id] = true
    repo_root = nil,
    source_kind = 'git',
    badge = 'fallback', -- 'ai' | 'fallback' | 'charting'
    -- UI handles
    tab = nil,
    guide_win = nil,
    guide_buf = nil,
    diff_win = nil,
    diff_buf = nil,
    chat_win = nil,
    chat_buf = nil,
    intent = nil, -- change intent (PR body / commit subjects), for chat context
    -- Per-render data (rebuilt every stop)
    line_map = {}, -- [bufrow(1-based)] = { path, old_lnum, new_lnum, kind, file_id }
    prefix_len = {}, -- [bufrow(1-based)] = number of gutter bytes before code
    comment_rows = {}, -- [bufrow(1-based)] = { type='draft'|'thread', ... } for <CR> (diff)
    chat_comment_rows = {}, -- [bufrow] = discussion item/draft for <CR> (chat/overview)
    show_context = true,
    -- Background per-stop summary worker pool (large diffs only)
    pool = nil,
    -- GitHub PR threads (github source only)
    pr = nil, -- { owner, repo, number, head_sha, url, cwd }
    threads = {}, -- Thread[] (all surfaces)
    threads_by_loc = {}, -- [path][line] = Thread[] (inline only)
    discussion = {}, -- conversation + review threads (shown in overview)
    show_threads = true,
    pending = {}, -- draft comments/replies not yet submitted (Stage B)
    -- Finalize/verdict state, shown + chosen on the overview stop (stop 1)
    review_event = 'COMMENT', -- COMMENT | APPROVE | REQUEST_CHANGES
    review_body = '', -- optional overall review summary
    review_rows = {}, -- [bufrow] = pending index (for deleting a draft on the page)
  }
  return M.session
end

--- The current session (may be nil if no review is open).
---@return table|nil
function M.get()
  return M.session
end

--- Is there a live review tab?
---@return boolean
function M.active()
  local s = M.session
  return s ~= nil and s.tab ~= nil and vim.api.nvim_tabpage_is_valid(s.tab)
end

return M
