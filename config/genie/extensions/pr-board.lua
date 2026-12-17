-- PRs waiting on me and PRs I have open, on a full board.
-- Review placement mirrors tools/pr-tour/src/triage.rs (auto_place, place, signature) and reads
-- its board.json, so opened tours, manual moves and snoozes count here too.
-- A bell marks PRs with news since they were last opened from here (see `news`).
local GH = "/opt/homebrew/bin/gh"
local CAT = "/bin/cat"
local STORE = genie.home .. "/.local/state/pr-tour/board.json"
local BELL = "🔔"
local FORGET = 30 * 24 * 3600 -- how long to remember a PR that is no longer listed

local QUERY = [[
query($requested: String!, $reviewed: String!, $authored: String!) {
  viewer { login }
  requested: search(query: $requested, type: ISSUE, first: 50) { nodes { ... on PullRequest { ...pr } } }
  reviewed: search(query: $reviewed, type: ISSUE, first: 50) { nodes { ... on PullRequest { ...pr } } }
  authored: search(query: $authored, type: ISSUE, first: 50) { nodes { ... on PullRequest { ...pr } } }
}
fragment pr on PullRequest {
  number title url isDraft state createdAt headRefOid reviewDecision mergeable
  repository { nameWithOwner }
  author { login }
  commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
  latestReviews(first: 40) { nodes { author { login } state submittedAt commit { oid } } }
  comments(last: 20) { nodes { author { __typename login } createdAt } }
  pending: reviews(states: PENDING, first: 1) { totalCount }
}]]

-- In order of urgency.
local LANES = {
  { id = "ReReview", title = "Re-review", color = "orange", icon = "🟠", group = "review", todo = true },
  { id = "Inbox", title = "Inbox", color = "accent", icon = "🔵", group = "review", todo = true },
  { id = "InReview", title = "In review", color = "violet", icon = "🟣", group = "review", todo = true },
  { id = "Waiting", title = "Waiting on author", color = "muted", icon = "⚪", group = "review" },
  { id = "Fix", title = "Needs a fix", color = "red", icon = "🔴", group = "mine" },
  { id = "Ready", title = "Ready to merge", color = "green", icon = "🟢", group = "mine" },
  { id = "Reviewers", title = "With reviewers", color = "yellow", icon = "🟡", group = "mine" },
  { id = "MyDraft", title = "Drafts", color = "muted", icon = "⚪", group = "mine" },
}

-- Follows keys, giving nil for anything missing or null.
local function get(t, ...)
  for _, key in { ... } do
    if type(t) ~= "table" then return nil end
    t = t[key]
  end
  return t
end

local function str(v) return type(v) == "string" and v or "" end

local function epoch(iso)
  local y, mo, d, h, mi, s = string.match(iso, "^(%d+)-(%d+)-(%d+)T(%d+):(%d+):(%d+)")
  if not y then return 0 end
  return os.time({
    year = tonumber(y), month = tonumber(mo), day = tonumber(d),
    hour = tonumber(h), min = tonumber(mi), sec = tonumber(s),
  }) or 0
end

local function parse(node, login, requested)
  local slug = str(get(node, "repository", "nameWithOwner"))
  if slug == "" then return nil end
  local review, approved = nil, false
  -- `events` is what others did; `acted` is when I last commented or reviewed. Bot comments are noise.
  local events, acted = {}, 0
  for _, c in get(node, "comments", "nodes") or {} do
    local at, who = epoch(str(c.createdAt)), str(get(c, "author", "login"))
    if who == login then acted = math.max(acted, at)
    elseif get(c, "author", "__typename") ~= "Bot" then table.insert(events, { at = at, who = who, what = "comment" }) end
  end
  for _, r in get(node, "latestReviews", "nodes") or {} do
    if r.state == "APPROVED" then approved = true end
    local at, who = epoch(str(r.submittedAt)), str(get(r, "author", "login"))
    if who == login then acted = math.max(acted, at)
    elseif r.state ~= "PENDING" then table.insert(events, { at = at, who = who, what = str(r.state) }) end
    if get(r, "author", "login") == login and r.state ~= "PENDING" and (not review or at > review.at) then
      review = { state = str(r.state), at = at, commit = str(get(r, "commit", "oid")) }
    end
  end
  local decision = str(node.reviewDecision)
  return {
    key = string.format("%s#%d", slug, node.number),
    number = node.number,
    title = str(node.title),
    url = str(node.url),
    author = str(get(node, "author", "login")),
    mine = get(node, "author", "login") == login,
    draft = node.isDraft == true,
    state = str(node.state),
    created = epoch(str(node.createdAt)),
    head = str(node.headRefOid),
    ci = str(get(node, "commits", "nodes", 1, "commit", "statusCheckRollup", "state")),
    decision = decision,
    approved = decision == "APPROVED" or (decision == "" and approved),
    conflict = node.mergeable == "CONFLICTING",
    requested = requested,
    review = review,
    events = events,
    acted = acted,
    pending = (tonumber(get(node, "pending", "totalCount")) or 0) > 0,
  }
end

local function ci_failed(card) return card.ci == "FAILURE" or card.ci == "ERROR" end
local function ci_running(card) return card.ci == "PENDING" or card.ci == "EXPECTED" end

local function ci_result(card)
  if ci_failed(card) then return "failed" end
  return card.ci == "SUCCESS" and "passed" or ""
end

-- Remembers how a PR looked at time `at`, which is what `news` compares with.
local function mark(state, card, at)
  state.seen[card.key] = {
    at = at, listed = os.time(), head = card.head, ci = ci_result(card),
    conflict = card.conflict, draft = card.draft, requested = card.requested,
  }
end

local VERDICTS = { APPROVED = "approved", CHANGES_REQUESTED = "requested changes", DISMISSED = "review dismissed" }

-- What changed since the PR was last seen, or nil. My own pushes are not news.
local function news(state, card)
  local seen = state.seen[card.key]
  if not seen then return state.primed and "New" or nil end
  local out, comments = {}, 0
  if not card.mine then
    if seen.head ~= card.head then table.insert(out, "new commits") end
    if seen.draft and not card.draft then table.insert(out, "ready for review") end
    if card.requested and not seen.requested then table.insert(out, "review requested") end
  else
    local ci = ci_result(card)
    if ci ~= "" and ci ~= seen.ci then table.insert(out, "CI " .. ci) end
    if card.conflict and not seen.conflict then table.insert(out, "merge conflict") end
  end
  for _, e in card.events or {} do
    if e.at > seen.at then
      if e.what == "comment" then comments += 1
      else table.insert(out, e.who .. " " .. (VERDICTS[e.what] or "reviewed")) end
    end
  end
  if comments > 0 then table.insert(out, comments == 1 and "1 new comment" or comments .. " new comments") end
  return #out > 0 and table.concat(out, ", ") or nil
end

-- After a refresh: the first one ever is the baseline, PRs I open are not new to me, and
-- commenting or reviewing on GitHub counts as having seen everything up to then.
local function settle(state)
  local now = os.time()
  for _, card in state.cards do
    local seen = state.seen[card.key]
    if not seen then
      if card.mine or not state.primed then mark(state, card, now) end
    elseif card.acted > seen.at then
      mark(state, card, card.acted)
    else
      seen.listed = now
    end
  end
  for key, seen in state.seen do
    if now - seen.listed > FORGET then state.seen[key] = nil end
  end
  state.primed = true
end

local function open_pr(state, card)
  mark(state, card, os.time())
  genie.open(card.url)
end

local function place_mine(card)
  if card.draft then return "MyDraft", ci_failed(card) and "Draft, CI failing" or "Draft" end
  local why = {}
  if ci_failed(card) then table.insert(why, "CI failing") end
  if card.decision == "CHANGES_REQUESTED" then table.insert(why, "changes requested") end
  if card.conflict then table.insert(why, "merge conflict") end
  if #why > 0 then return "Fix", table.concat(why, ", ") end
  if card.approved then
    if ci_running(card) then return "Reviewers", "Approved, CI running" end
    return "Ready", "Approved"
  end
  return "Reviewers", ci_running(card) and "Awaiting review, CI running" or "Awaiting review"
end

local function place_review(card, entry)
  local review, started = card.review, get(entry, "started")
  if card.pending then return "InReview", "Unsubmitted review on GitHub" end
  if card.draft then return "Draft", "Draft" end
  if not review then
    if type(started) == "table" then return "InReview", "Tour opened, no review yet" end
    return "Inbox", "Review requested"
  end
  local stale
  if review.state == "DISMISSED" then stale = "Your review was dismissed"
  elseif card.requested then stale = "Review re-requested"
  elseif review.state ~= "APPROVED" and review.commit ~= card.head then stale = "New commits since your review" end
  if stale then
    if type(started) == "table" and started.sha == card.head and (tonumber(started.at) or 0) > review.at then
      return "InReview", stale .. ", re-review started"
    end
    return "ReReview", stale
  end
  if review.state == "APPROVED" then return "Done", "You approved" end
  return "Waiting", review.state == "CHANGES_REQUESTED" and "You requested changes" or "You left comments"
end

local function signature(card)
  return string.format("%s|%s|%s|%s|%s%s", card.head, card.review and card.review.state or "-",
    tostring(card.requested), card.state, tostring(card.pending), card.draft and "|draft" or "")
end

-- Lane id to its cards. Approved reviews and other people's drafts have no lane.
local function board(state)
  local lanes = {}
  for _, lane in LANES do lanes[lane.id] = {} end
  for _, card in state.cards do
    local lane, why, snoozed
    if card.mine then
      lane, why = place_mine(card)
    else
      local entry = get(state.store, "entries", card.key)
      local sig = signature(card)
      local snooze = get(entry, "snooze")
      snoozed = type(snooze) == "table" and snooze.signature == sig and (tonumber(snooze["until"]) or 0) > os.time()
      if get(entry, "manual", "signature") == sig then
        lane, why = get(entry, "manual", "column"), "You moved it here"
      else
        lane, why = place_review(card, entry)
      end
    end
    if lanes[lane] and not snoozed then
      table.insert(lanes[lane], { card = card, why = why, news = news(state, card) })
    end
  end
  for _, rows in lanes do
    table.sort(rows, function(a, b)
      if a.card.created ~= b.card.created then return a.card.created < b.card.created end
      return a.card.key < b.card.key
    end)
  end
  return lanes
end

local function changed(lanes)
  local n = 0
  for _, rows in lanes do
    for _, row in rows do
      if row.news then n += 1 end
    end
  end
  return n
end

local function mark_all(state)
  for _, rows in board(state) do
    for _, row in rows do
      if row.news then mark(state, row.card, state.loaded) end
    end
  end
end

local function load(state)
  genie.run({ CAT, STORE }, function(state, r)
    local ok, store = pcall(genie.json, r.ok and r.stdout or "{}")
    if ok then state.store = store end
  end, { latest = "store" })
  genie.run({
    GH, "api", "graphql", "-f", "query=" .. QUERY,
    "-f", "requested=is:pr is:open review-requested:@me archived:false",
    "-f", "reviewed=is:pr is:open reviewed-by:@me -author:@me archived:false",
    "-f", "authored=is:pr is:open author:@me archived:false",
  }, function(state, r)
    local ok, json = pcall(genie.json, r.stdout or "")
    local login = ok and get(json, "data", "viewer", "login")
    if not r.ok or not login then
      -- The last good cards stay; the board says they are old.
      state.error = string.match(r.stderr or "", "[^\n]+") or "GitHub did not answer"
      return
    end
    local cards, seen = {}, {}
    for _, set in { "requested", "reviewed", "authored" } do
      for _, node in get(json, "data", set, "nodes") or {} do
        local card = parse(node, login, set == "requested")
        if card and not seen[card.key] then
          seen[card.key] = true
          table.insert(cards, card)
        end
      end
    end
    state.cards, state.error, state.loaded = cards, false, os.time()
    settle(state)
  end, { latest = "prs" })
end

local function clip(text, max)
  if (utf8.len(text) or #text) <= max then return text end
  local at = utf8.offset(text, max)
  return string.sub(text, 1, (at or max) - 1) .. "…"
end

local function pr_button(card, label)
  return ui.button { label, on_click = function(state) open_pr(state, card) end }
end

local function open_board() genie.open_extension("pr-board") end

local function lane_card(lane, rows)
  local card = { title = lane.title, note = tostring(#rows) }
  for _, row in rows do
    table.insert(card, ui.column { gap = 2,
      pr_button(row.card, (row.news and BELL .. " " or "") .. clip(row.card.title, 60)),
      ui.text { "#" .. row.card.number .. (row.card.mine and "" or " · " .. row.card.author), size = 11, color = "muted" },
      ui.text { row.why, size = 11, color = lane.color },
      row.news and ui.text { row.news, size = 11, bold = true, color = "orange" },
    })
  end
  if #rows == 0 then table.insert(card, ui.text { "None", size = 12, color = "muted" }) end
  return ui.card(card)
end

local function full(state)
  if state.loaded == 0 then
    return ui.text { state.error and "Could not load PRs: " .. state.error or "Loading PRs…", color = state.error and "red" or "muted" }
  end
  local lanes = board(state)
  local review, mine = { cols = 4 }, { cols = 4 }
  local fresh = changed(lanes)
  for _, lane in LANES do
    table.insert(lane.group == "mine" and mine or review, lane_card(lane, lanes[lane.id]))
  end
  return ui.column { gap = 12,
    state.error and ui.text { "Could not refresh: " .. state.error, color = "red" },
    fresh > 0 and ui.row { gap = 8,
      ui.text { BELL .. " " .. fresh .. " changed since you last looked", bold = true, color = "orange" },
      ui.button { "Mark all seen ⌘M", on_click = mark_all },
    },
    ui.text { "To review", bold = true },
    ui.grid(review),
    ui.text { "My pull requests", bold = true },
    ui.grid(mine),
  }, { width = 1200, height = "fit" }
end

-- The most urgent PR waiting on me, or nil.
local function next_review(state)
  local lanes = board(state)
  for _, lane in LANES do
    if lane.todo and lanes[lane.id][1] then return lanes[lane.id][1].card end
  end
  return nil
end

return {
  title = "PR board",
  state = { cards = {}, store = {}, error = false, loaded = 0, seen = {}, primed = false },
  persist = { "seen", "primed" },
  on = { shown = load },
  on_open = load,
  view = full,
  commands = {
    { name = "board", title = "PR board", key = "cmd-shift-b", run = open_board },
    { name = "mark-seen", title = "Mark PRs seen", key = "cmd-m", run = function(state) mark_all(state) end },
  },
  keys = {
    { key = "cmd-o", title = "Open next review",
      when = function(state) return next_review(state) ~= nil end,
      run = function(state)
        local card = next_review(state)
        if card then open_pr(state, card) end
      end },
    { key = "cmd-r", title = "Refresh", run = load },
    { key = "cmd-m", title = "Mark all seen",
      when = function(state) return changed(board(state)) > 0 end,
      run = mark_all },
  },
  input = {
    context = function(state)
      local lines = {}
      local lanes = board(state)
      for _, lane in LANES do
        for _, row in lanes[lane.id] do
          table.insert(lines, string.format("%s / %s: %s %s (%s)%s", lane.group, lane.title, row.card.key,
            row.card.title, row.why, row.news and " [changed: " .. row.news .. "]" or ""))
        end
      end
      return table.concat(lines, "\n")
    end,
  },
}
