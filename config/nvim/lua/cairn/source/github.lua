--- cairn/source/github.lua
--- GitHub pull requests as a review source, via the `gh` CLI. Produces the diff
--- plus PR identity and the three comment surfaces:
---   inline review-comment threads (GraphQL reviewThreads — gives resolved state
---   and a reply/resolve handle), the top-level PR conversation, and prior
---   review summaries. Threads drive both inline display and charting.

local M = {}

---@param args string[]
---@param cwd string|nil
---@return integer, string, string
local function gh(args, cwd)
  local cmd = { 'gh' }
  vim.list_extend(cmd, args)
  local res = vim.system(cmd, { cwd = cwd, text = true }):wait()
  return res.code, res.stdout or '', res.stderr or ''
end

--- Run a gh command and JSON-decode stdout, or return nil. Decodes with luanil
--- so JSON `null` becomes real `nil` (not vim.NIL, which is truthy and would
--- break `x or default` fallbacks and numeric comparisons downstream).
local function gh_json(args, cwd)
  local code, out = gh(args, cwd)
  if code ~= 0 then
    return nil
  end
  local ok, obj = pcall(vim.json.decode, out, { luanil = { object = true, array = true } })
  return ok and obj or nil
end

local function repo_root(cwd)
  local res = vim.system({ 'git', 'rev-parse', '--show-toplevel' }, { cwd = cwd, text = true }):wait()
  if res.code ~= 0 then
    return nil
  end
  return vim.trim(res.stdout or '')
end

local REVIEW_THREADS_QUERY = [[
query($owner:String!,$repo:String!,$num:Int!){
  repository(owner:$owner,name:$repo){
    pullRequest(number:$num){
      reviewThreads(first:100){ nodes {
        id isResolved isOutdated
        comments(first:50){ nodes { author{login} body path line originalLine startLine originalStartLine } }
      } }
    }
  }
}]]

--- Fetch inline review-comment threads with resolved state + reply handles.
---@return table[] threads
local function fetch_inline_threads(owner, repo, num, cwd)
  local obj = gh_json({
    'api',
    'graphql',
    '-f',
    'query=' .. REVIEW_THREADS_QUERY,
    '-F',
    'owner=' .. owner,
    '-F',
    'repo=' .. repo,
    '-F',
    'num=' .. num,
  }, cwd)
  local nodes = obj
    and obj.data
    and obj.data.repository
    and obj.data.repository.pullRequest
    and obj.data.repository.pullRequest.reviewThreads
    and obj.data.repository.pullRequest.reviewThreads.nodes
  if not nodes then
    return {}
  end
  local threads = {}
  for _, t in ipairs(nodes) do
    local cnodes = (t.comments and t.comments.nodes) or {}
    local comments = {}
    local path, line, start_line
    for _, c in ipairs(cnodes) do
      table.insert(comments, { author = (c.author and c.author.login) or '?', body = c.body or '' })
      path = path or c.path
      line = line or c.line or c.originalLine
      start_line = start_line or c.startLine or c.originalStartLine
    end
    if #comments > 0 then
      table.insert(threads, {
        kind = 'inline',
        id = t.id,
        path = path,
        line = line,
        start_line = start_line, -- nil for a single-line thread
        resolved = t.isResolved == true,
        outdated = t.isOutdated == true,
        comments = comments,
      })
    end
  end
  return threads
end

--- Top-level PR conversation comments.
local function fetch_conversation(owner, repo, num, cwd)
  local arr = gh_json({ 'api', ('repos/%s/%s/issues/%s/comments'):format(owner, repo, num), '--paginate' }, cwd)
  local threads = {}
  if type(arr) == 'table' then
    for _, c in ipairs(arr) do
      table.insert(threads, {
        kind = 'conversation',
        resolved = false,
        comments = { { author = (c.user and c.user.login) or '?', body = c.body or '' } },
      })
    end
  end
  return threads
end

--- Prior review summaries (approve / request-changes / commented-with-body).
local function fetch_reviews(owner, repo, num, cwd)
  local arr = gh_json({ 'api', ('repos/%s/%s/pulls/%s/reviews'):format(owner, repo, num), '--paginate' }, cwd)
  local threads = {}
  if type(arr) == 'table' then
    for _, r in ipairs(arr) do
      local body = r.body or ''
      -- Skip empty COMMENTED/PENDING reviews (no summary text).
      if vim.trim(body) ~= '' or (r.state and r.state ~= 'COMMENTED' and r.state ~= 'PENDING') then
        table.insert(threads, {
          kind = 'review',
          state = r.state,
          resolved = false,
          comments = { { author = (r.user and r.user.login) or '?', body = ('[%s] %s'):format(r.state or '?', body) } },
        })
      end
    end
  end
  return threads
end

--- Fetch all thread surfaces. Exposed so Stage-B refresh can reuse it.
---@return table[] threads
function M.fetch_threads(owner, repo, num, cwd)
  local threads = {}
  vim.list_extend(threads, fetch_inline_threads(owner, repo, num, cwd))
  vim.list_extend(threads, fetch_conversation(owner, repo, num, cwd))
  vim.list_extend(threads, fetch_reviews(owner, repo, num, cwd))
  return threads
end

-- ── Posting (Stage B) ──────────────────────────────────────────────────────

--- POST/PATCH a REST endpoint with a JSON body fed on stdin (avoids arg
--- quoting). Returns ok, decoded|raw, err.
local function gh_api(path, method, payload, cwd)
  local res = vim.system(
    { 'gh', 'api', path, '-X', method, '--input', '-' },
    { cwd = cwd, text = true, stdin = vim.json.encode(payload) }
  ):wait()
  if res.code ~= 0 then
    return false, nil, vim.trim(res.stderr or 'gh api failed')
  end
  local ok, obj = pcall(vim.json.decode, res.stdout or '')
  return true, ok and obj or (res.stdout or ''), nil
end

--- Run a GraphQL mutation with variables via stdin. Returns ok, data, err.
local function gh_graphql(query, variables, cwd)
  local res = vim.system(
    { 'gh', 'api', 'graphql', '--input', '-' },
    { cwd = cwd, text = true, stdin = vim.json.encode({ query = query, variables = variables }) }
  ):wait()
  if res.code ~= 0 then
    return false, nil, vim.trim(res.stderr or 'graphql failed')
  end
  local ok, obj = pcall(vim.json.decode, res.stdout or '')
  if not ok then
    return false, nil, 'bad graphql response'
  end
  if obj.errors then
    return false, nil, (obj.errors[1] and obj.errors[1].message) or 'graphql error'
  end
  return true, obj.data, nil
end

--- Build the REST review payload from pending items. Pure (unit-testable).
--- @param pending table[]  items with type='comment' → { path, line, side, body }
--- @param event string  COMMENT|APPROVE|REQUEST_CHANGES
--- @param body string|nil  overall review body
--- @return table payload
function M.build_review_payload(pending, event, body)
  local comments = {}
  for _, p in ipairs(pending) do
    if p.type == 'comment' then
      local c = { path = p.path, line = p.line, side = p.side, body = p.body }
      if p.start_line and p.start_line ~= p.line then
        c.start_line = p.start_line
        c.start_side = p.start_side or p.side
      end
      table.insert(comments, c)
    end
  end
  return { event = event, body = body or '', comments = comments }
end

--- Submit a batched review (event + inline comments), then fire any replies and
--- resolves in `pending`. Returns ok, err.
--- @param pr table  { owner, repo, number, cwd }
--- @param pending table[]
--- @param event string
--- @param body string|nil
function M.submit_review(pr, pending, event, body)
  local path = ('repos/%s/%s/pulls/%s/reviews'):format(pr.owner, pr.repo, pr.number)
  local payload = M.build_review_payload(pending, event, body)
  -- A review with zero comments and no body still posts the event (approve etc.).
  local ok, _, err = gh_api(path, 'POST', payload, pr.cwd)
  if not ok then
    return false, err
  end
  -- Replies to threads and top-level conversation comments aren't part of the
  -- reviews API — fire each.
  for _, p in ipairs(pending) do
    if p.type == 'reply' and p.thread_id then
      M.reply(pr, p.thread_id, p.body)
    elseif p.type == 'resolve' and p.thread_id then
      M.resolve_thread(pr, p.thread_id)
    elseif p.type == 'conversation' then
      M.comment_conversation(pr, p.body)
    end
  end
  return true, nil
end

--- Post a single inline comment immediately. `c` = { path, line, side, body,
--- start_line?, start_side? } (start_* make it a multi-line range comment).
--- @return boolean ok, string|nil err
function M.add_comment(pr, c)
  if not pr.head_sha then
    return false, 'missing head commit sha'
  end
  local payload = { body = c.body, commit_id = pr.head_sha, path = c.path, line = c.line, side = c.side }
  if c.start_line and c.start_line ~= c.line then
    payload.start_line = c.start_line
    payload.start_side = c.start_side or c.side
  end
  local ok, _, err = gh_api(
    ('repos/%s/%s/pulls/%s/comments'):format(pr.owner, pr.repo, pr.number),
    'POST',
    payload,
    pr.cwd
  )
  return ok, err
end

--- Post a top-level conversation comment immediately.
function M.comment_conversation(pr, body)
  local ok, _, err = gh_api(
    ('repos/%s/%s/issues/%s/comments'):format(pr.owner, pr.repo, pr.number),
    'POST',
    { body = body },
    pr.cwd
  )
  return ok, err
end

--- Reply to an existing inline thread (immediate).
function M.reply(pr, thread_id, body)
  local mut = 'mutation($tid:ID!,$body:String!){ addPullRequestReviewThreadReply(input:{pullRequestReviewThreadId:$tid, body:$body}){ comment{ id } } }'
  local ok, _, err = gh_graphql(mut, { tid = thread_id, body = body }, pr.cwd)
  return ok, err
end

--- Mark an inline thread resolved.
function M.resolve_thread(pr, thread_id)
  local mut = 'mutation($tid:ID!){ resolveReviewThread(input:{threadId:$tid}){ thread{ isResolved } } }'
  local ok, _, err = gh_graphql(mut, { tid = thread_id }, pr.cwd)
  return ok, err
end

--- @param spec table { kind="github", pr?, cwd? }
--- @return table|nil raw, string|nil err
function M.resolve(spec)
  spec = spec or {}
  local cwd = spec.cwd or vim.fn.getcwd()
  if vim.fn.executable('gh') ~= 1 then
    return nil, 'gh CLI not found on PATH'
  end

  -- owner/repo for the current checkout.
  local nwo = gh_json({ 'repo', 'view', '--json', 'nameWithOwner' }, cwd)
  local owner, repo
  if nwo and nwo.nameWithOwner then
    owner, repo = nwo.nameWithOwner:match('^([^/]+)/(.+)$')
  end
  if not owner then
    return nil, 'could not determine owner/repo (run inside the PR\'s repo)'
  end

  -- PR number (explicit, or inferred from the current branch).
  local pr = spec.pr
  if not pr then
    local meta = gh_json({ 'pr', 'view', '--json', 'number' }, cwd)
    if not meta or not meta.number then
      return nil, 'no PR for the current branch (pass a number)'
    end
    pr = meta.number
  end
  pr = tostring(pr)

  local dcode, dout, derr = gh({ 'pr', 'diff', pr }, cwd)
  if dcode ~= 0 then
    return nil, 'gh pr diff failed: ' .. vim.trim(derr)
  end

  local meta = gh_json({ 'pr', 'view', pr, '--json', 'title,body,baseRefName,headRefName,headRefOid,url' }, cwd) or {}
  local intent = ('PR #%s: %s'):format(pr, meta.title or '')
  if meta.body and vim.trim(meta.body) ~= '' then
    intent = intent .. '\n\n' .. meta.body
  end

  return {
    kind = 'github',
    text = dout,
    repo_root = repo_root(cwd),
    base_ref = meta.baseRefName or 'PR base',
    head_ref = meta.headRefName or 'PR head',
    intent = intent,
    pr = {
      owner = owner,
      repo = repo,
      number = pr,
      head_sha = meta.headRefOid,
      url = meta.url,
      cwd = cwd,
    },
    threads = M.fetch_threads(owner, repo, pr, cwd),
  }
end

return M
