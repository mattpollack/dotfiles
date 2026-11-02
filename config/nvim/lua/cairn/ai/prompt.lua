--- cairn/ai/prompt.lua
--- Build the prompt for `claude -p`. Sections: (1) fixed role/task preamble +
--- the JSON schema; (2) change intent; (3) the hunk inventory (the load-bearing
--- part — every hunk tagged with its stable id so the model can reorder by id);
--- (4) [reserved] enrichment appendix. A byte budget truncates large hunk
--- bodies head+tail so all ids/headers always survive.

local M = {}

local PREAMBLE = [[
You are guiding a HUMAN code reviewer through a diff. You do NOT review the code
yourself and you do NOT judge correctness. Your job is to design a review
"journey": order and group the hunks so the human builds understanding
incrementally, minimizing the number of unfamiliar abstractions they must hold
in their head at any one moment. Start where the change makes most sense to
enter (usually the core new/changed behavior or the definition a reader needs
first), then move outward to callers, tests, and incidental changes.

For each stop, write for FAST absorption — the reader should get the gist in a
few seconds and feel oriented, NOT feel they must become an expert:
- narration: 1-2 short, plain sentences (aim ≤ 40 words) on what it is and why it
  exists. Plain words over precise ones. Do NOT restate the code or explain
  what's obvious from the diff.
- what_to_look_for: 0-3 items, each ONE short plain phrase (aim ≤ 12 words)
  naming a single thing to check — not a multi-clause sentence. Keep only the
  checks most likely to catch a real bug; skip generic advice; return none if
  nothing specific stands out.
- suggestions: 0-3 concrete review COMMENTS worth raising with the author on this
  stop (actual issues/improvements you'd flag, each a short actionable phrase) —
  distinct from what_to_look_for. Return an EMPTY list when there is nothing worth
  commenting on; do not invent filler.
Reference hunks ONLY by their exact `id`. Use every hunk id at least once. Group
tightly-related hunks into the same stop.

Return ONLY a JSON object (no prose, no markdown fences) matching exactly:

{
  "title": "one-line summary of the whole change",
  "summary": "2-4 sentence orientation shown before the first stop",
  "stops": [
    {
      "title": "short label for this stop",
      "narration": "what this is and why it exists",
      "what_to_look_for": ["concrete correctness question", "..."],
      "suggestions": ["short actionable review point", "..."],
      "hunk_ids": ["exact-hunk-id", "..."],
      "context": [
        {"kind":"definition|caller|note|prior_code","label":"human label",
         "path":"file/path or null","lnum":123,"snippet":"short code or null"}
      ]
    }
  ]
}
]]

--- Reconstruct a hunk body with +/-/space markers, truncated to a byte budget.
---@param hunk table
---@param budget integer approximate byte budget for this body
---@return string
local function hunk_body(hunk, budget)
  local lines = {}
  local markers = { add = '+', del = '-', context = ' ' }
  for _, l in ipairs(hunk.lines) do
    table.insert(lines, (markers[l.kind] or ' ') .. l.text)
  end
  local joined = table.concat(lines, '\n')
  if #joined <= budget or #lines <= 30 then
    return joined
  end
  -- Keep head + tail, elide the middle.
  local head = {}
  for i = 1, 20 do
    head[i] = lines[i]
  end
  local tail = {}
  local n = #lines
  for i = n - 9, n do
    table.insert(tail, lines[i])
  end
  return table.concat(head, '\n')
    .. ('\n… %d lines elided …\n'):format(n - 30)
    .. table.concat(tail, '\n')
end

--- One line per unresolved thread: "[loc] author: snippet".
local function unresolved_lines(threads, limit)
  local out = {}
  for _, t in ipairs(threads or {}) do
    if not t.resolved then
      local first = t.comments and t.comments[1]
      local who = first and first.author or '?'
      local body = ((first and first.body) or ''):gsub('%s+', ' '):sub(1, 100)
      local loc = t.path and (t.path .. ':' .. tostring(t.line)) or (t.kind or 'thread')
      table.insert(out, ('- [%s] %s: %s'):format(loc, who, body))
      if #out >= (limit or 30) then
        break
      end
    end
  end
  return out
end

--- Append an "open review threads" section to `parts` (charting influence).
local function add_threads_section(parts, threads, header, hint, limit)
  local lines = unresolved_lines(threads, limit)
  if #lines > 0 then
    table.insert(parts, '## ' .. header .. '\n' .. hint .. '\n' .. table.concat(lines, '\n'))
  end
end

--- @param raw table   RawDiff
--- @param files table[]
--- @param opts table  { max_prompt_bytes }
--- @return string prompt
function M.build(raw, files, opts)
  opts = opts or {}
  local max = opts.max_prompt_bytes or (120 * 1024)

  local parts = { PREAMBLE }
  if raw.intent and vim.trim(raw.intent) ~= '' then
    table.insert(parts, '## Change intent\n' .. raw.intent)
  end
  add_threads_section(
    parts,
    raw.threads,
    'Open review threads (unresolved)',
    'Order stops covering these earlier, and note them in narration.',
    40
  )
  table.insert(parts, '## Hunk inventory')

  -- Bytes already committed to preamble/intent/headers; the remainder is the
  -- body budget shared across hunks.
  local used = 0
  for _, p in ipairs(parts) do
    used = used + #p + 2
  end

  -- Pre-compute header lines so their (cheap, mandatory) cost is reserved.
  local file_count = #files
  local hunk_count = 0
  for _, f in ipairs(files) do
    hunk_count = hunk_count + math.max(#f.hunks, 0)
  end
  local body_budget = math.max(max - used - hunk_count * 120 - file_count * 60, 4 * 1024)
  local per_hunk = hunk_count > 0 and math.floor(body_budget / hunk_count) or body_budget

  for _, file in ipairs(files) do
    local path = file.new_path or file.old_path or '?'
    if #file.hunks == 0 then
      -- Binary/rename/mode-only files still need to be placeable by the model.
      table.insert(
        parts,
        ('### FILE file=%s status=%s (no text hunks — no id to place)'):format(path, file.status or 'modified')
      )
    end
    for _, hunk in ipairs(file.hunks) do
      local header = ('### HUNK id=%s file=%s status=%s symbol=%s\n%s'):format(
        hunk.id,
        path,
        file.status or 'modified',
        hunk.section or '-',
        hunk.header
      )
      table.insert(parts, header .. '\n' .. hunk_body(hunk, per_hunk))
    end
  end

  return table.concat(parts, '\n\n')
end

-- ── Large-diff, two-phase prompts ──────────────────────────────────────────

local PLAN_PREAMBLE = [[
You are guiding a HUMAN reviewer through a LARGE change. You do NOT review the
code. Produce a review PLAN: order and group the files into a sequence of stops
that builds understanding incrementally — the core change first, then its
callers/consumers, then tests, then config/generated/incidental files last.
Group tightly-related files into the same stop.

Rules:
- Produce AT MOST %d stops.
- Each stop lists related file paths in "files", using paths EXACTLY as written
  in the inventory below.
- Give each stop a short "title" ONLY. Do NOT write per-stop narration — a
  detailed summary is generated separately for each stop afterwards. Keeping this
  response small makes the review load faster.
- Reference every file at least once.

Return ONLY a JSON object (no prose, no fences) — keep it terse:
{
  "title": "one-line summary of the whole change",
  "stops": [ { "title": "...", "files": ["path/from/inventory"] } ]
}
]]

--- Count add/del lines and collect symbols for a file.
local function file_stats(file)
  local adds, dels = 0, 0
  local syms = {}
  for _, hunk in ipairs(file.hunks) do
    if hunk.section then
      syms[hunk.section] = true
    end
    for _, l in ipairs(hunk.lines) do
      if l.kind == 'add' then
        adds = adds + 1
      elseif l.kind == 'del' then
        dels = dels + 1
      end
    end
  end
  local names = vim.tbl_keys(syms)
  table.sort(names)
  return adds, dels, names
end

--- Build the compact PLAN prompt: a one-line-per-file inventory (no bodies) plus
--- ordering instructions. Small in, small out.
--- @param raw table RawDiff
--- @param files table[]
--- @param opts table { max_stops }
--- @return string
function M.build_plan(raw, files, opts)
  opts = opts or {}
  local parts = { PLAN_PREAMBLE:format(opts.max_stops or 14) }
  if raw.intent and vim.trim(raw.intent) ~= '' then
    -- Cap intent so a huge PR body can't dominate the prompt.
    local intent = raw.intent
    if #intent > 4000 then
      intent = intent:sub(1, 4000) .. '\n…(intent truncated)…'
    end
    table.insert(parts, '## Change intent\n' .. intent)
  end
  add_threads_section(
    parts,
    raw.threads,
    'Open review threads (unresolved)',
    'Prioritise stops covering these files earlier; note the discussion in the stop narration.',
    40
  )

  local inv = { '## File inventory (' .. #files .. ' files)' }
  for _, file in ipairs(files) do
    local path = file.new_path or file.old_path or '?'
    local adds, dels, names = file_stats(file)
    local sym = #names > 0 and ('  symbols: ' .. table.concat(names, ', ')) or ''
    table.insert(inv, ('- %s [%s, +%d/-%d]%s'):format(path, file.status or 'modified', adds, dels, sym))
  end
  table.insert(parts, table.concat(inv, '\n'))

  return table.concat(parts, '\n\n')
end

local SUMMARY_PREAMBLE = [[
You are orienting a human reviewer for ONE stop of a larger review: a group of
related diff hunks titled "%s". You do NOT review the code yourself.

Write for FAST absorption. The reader should get the gist in a few seconds and
feel oriented — NOT feel they must become an expert. Rules:
- narration: 1-2 short, plain sentences (aim for ≤ 40 words total). Say what this
  group does and why it's here. Plain words over precise ones. Do NOT restate the
  code, walk through it line by line, or explain what's obvious from the diff.
- what_to_look_for: 0-3 items. Each is ONE short, plain phrase (aim ≤ 12 words)
  naming a single thing to check — not a multi-clause sentence and not a code
  walkthrough. Keep only the checks most likely to catch a real bug; skip generic
  advice ("check for edge cases"). If nothing specific stands out, return none.
- suggestions: 0-3 concrete review COMMENTS worth raising with the author on this
  stop — actual issues or improvements you'd flag, each a short actionable phrase.
  These differ from what_to_look_for (things to verify): only include a suggestion
  if you'd genuinely leave it as a comment. Return an EMPTY list if there is
  nothing worth commenting on for this stop — do not invent filler.
- context: include only if a definition/caller outside this stop is genuinely
  needed to understand it; otherwise leave it empty.

Return ONLY a JSON object (no prose, no fences):
{
  "narration": "1-2 plain sentences",
  "what_to_look_for": ["short concrete check", "..."],
  "suggestions": ["short actionable review point", "..."],
  "context": [ {"kind":"definition|caller|note|prior_code","label":"...","path":"...|null","lnum":null,"snippet":"...|null"} ]
}
]]

--- Build a per-stop SUMMARY prompt from that stop's hunks (full bodies — small,
--- since it is a single stop).
--- @param title string
--- @param hunks table[]  the hunks belonging to this stop
--- @param intent string|nil
--- @param opts table { max_prompt_bytes }
--- @return string
function M.build_summary(title, hunks, intent, opts)
  opts = opts or {}
  local budget = opts.max_prompt_bytes or (60 * 1024)
  local parts = { SUMMARY_PREAMBLE:format(title or 'this group') }
  if intent and vim.trim(intent) ~= '' then
    local i = intent
    if #i > 2000 then
      i = i:sub(1, 2000) .. '\n…(truncated)…'
    end
    table.insert(parts, '## Change intent\n' .. i)
  end
  add_threads_section(
    parts,
    opts.threads,
    'Open threads in this stop',
    'If relevant, add ONE short what_to_look item to respond to or resolve these.',
    10
  )
  table.insert(parts, '## Hunks in this stop')
  local per_hunk = #hunks > 0 and math.floor(budget / #hunks) or budget
  for _, hunk in ipairs(hunks) do
    local header = ('### %s (%s)\n%s'):format(hunk.file_id or '?', hunk.section or '-', hunk.header)
    table.insert(parts, header .. '\n' .. hunk_body(hunk, per_hunk))
  end
  return table.concat(parts, '\n\n')
end

--- Prompt to summarize one long PR discussion message into a short line.
--- @param body string
--- @return string
function M.build_discussion_summary(body)
  return table.concat({
    'Summarize this PR discussion comment in ONE short, plain sentence (aim ≤ 20'
      .. ' words) so a reviewer can skim it. Keep the key ask/point. Return ONLY'
      .. ' the summary, no preamble.',
    '## Comment',
    body:sub(1, 6000),
  }, '\n\n')
end

local CHAT_PREAMBLE = [[
You are helping a human REVIEWER at ONE stop of a code review. You: answer their
questions about this stop (including about existing review threads), start new
review comments, and reply to existing threads.

Respond with ONLY a JSON object (no prose outside it, no fences):
{
  "reply": "your concise, plain-language answer to the reviewer",
  "action": null
    OR { "type": "comment", "path": "<file from the diff>", "line": <int>,
         "side": "RIGHT" | "LEFT", "start_line": <int or null>,
         "body": "<first-person draft comment to the author>" }
    OR { "type": "reply", "thread": <thread number from the list>,
         "body": "<first-person reply to that thread>" }
}

Always fill "reply". Set "action" to null unless the reviewer asks to act:
- start a comment ("comment on point 2", "let's comment here") → type "comment",
  pick the line from the diff ([R n] = new line, side RIGHT; [L n] = old line,
  side LEFT).
- reply to a thread ("reply to thread 1 agreeing", "respond to that comment") →
  type "reply", use the Thread number from the threads list.
Write bodies in the reviewer's first-person voice ("I'd suggest…") and briefly
acknowledge the action in "reply". Keep answers short.
]]

--- Render the stop's existing review threads, numbered for reply targeting.
local function threads_section(threads)
  if not threads or #threads == 0 then
    return nil
  end
  local out = { '## Existing review threads on this stop (reply to these by Thread number)' }
  for i, t in ipairs(threads) do
    table.insert(out, ('Thread %d — %s:%s [%s]:'):format(i, t.path or '?', tostring(t.line), t.resolved and 'resolved' or 'open'))
    for _, c in ipairs(t.comments) do
      table.insert(out, ('  %s: %s'):format(c.author, (c.body or ''):gsub('%s+', ' '):sub(1, 300)))
    end
  end
  return table.concat(out, '\n')
end

--- Annotate the stop's diff with per-line comment targets ([R n] / [L n]).
--- Budgeted: a very long single hunk is shown head+tail, and once the total line
--- budget is hit the remaining hunks are listed header-only. This keeps the chat
--- prompt small so a big stop (many hunks) doesn't blow past the request timeout.
--- The reviewer can only reference visible line numbers, and those still resolve
--- against the full hunk model on our side.
local function annotate_diff(hunks, max_lines)
  max_lines = max_lines or 500
  local out = { '## Diff for this stop  (comment targets: [R n]=new line, side RIGHT · [L n]=old line, side LEFT)' }
  local last, total = nil, 0
  local function emit(l)
    local tag = (l.kind == 'del') and ('[L ' .. tostring(l.old_lnum or '?') .. ']')
      or ('[R ' .. tostring(l.new_lnum or '?') .. ']')
    local marker = l.kind == 'add' and '+' or l.kind == 'del' and '-' or ' '
    table.insert(out, ('%s %s%s'):format(tag, marker, l.text))
    total = total + 1
  end
  for _, h in ipairs(hunks) do
    if h.file_id ~= last then
      last = h.file_id
      table.insert(out, '### ' .. (h.file_id or '?'))
    end
    table.insert(out, h.header)
    if total >= max_lines then
      table.insert(out, ('(%d more lines — ask to expand)'):format(#h.lines))
    elseif #h.lines > 60 then
      -- head + tail for a pathologically long hunk
      for i = 1, 40 do
        emit(h.lines[i])
      end
      table.insert(out, ('[… %d lines elided …]'):format(#h.lines - 55))
      for i = #h.lines - 14, #h.lines do
        emit(h.lines[i])
      end
    else
      for _, l in ipairs(h.lines) do
        emit(l)
      end
    end
  end
  return table.concat(out, '\n')
end

--- Build a chat prompt for one stop: stop context + numbered review points +
--- line-annotated diff + the transcript. The reply is a JSON {reply, comment}
--- object (see ai/schema.parse_chat).
--- @param stop table
--- @param hunks table[]
--- @param intent string|nil
--- @param messages table[]  { role='user'|'assistant', text }
--- @param points string[]|nil  numbered "points to review" (what_to_look_for)
--- @param threads table[]|nil  the stop's inline threads, in a stable order
--- @return string
function M.build_chat(stop, hunks, intent, messages, points, threads)
  local parts = { CHAT_PREAMBLE }
  if intent and vim.trim(intent) ~= '' then
    table.insert(parts, '## Change intent\n' .. intent:sub(1, 2000))
  end
  table.insert(parts, ('## This stop: %s\n%s'):format(stop.title or '', stop.narration or ''))

  if points and #points > 0 then
    local pl = { '## Points to review (the reviewer may refer to these by number)' }
    for i, p in ipairs(points) do
      table.insert(pl, ('%d. %s'):format(i, p))
    end
    table.insert(parts, table.concat(pl, '\n'))
  end

  local ts = threads_section(threads)
  if ts then
    table.insert(parts, ts)
  end

  table.insert(parts, annotate_diff(hunks))

  local convo = { '## Conversation so far' }
  for _, m in ipairs(messages) do
    table.insert(convo, (m.role == 'user' and 'Reviewer: ' or 'You (assistant): ') .. m.text)
  end
  table.insert(convo, '\nRespond with the JSON object for the latest Reviewer message.')
  table.insert(parts, table.concat(convo, '\n\n'))

  return table.concat(parts, '\n\n')
end

--- Serialize a stop's hunks compactly for comment-drafting prompts.
local function stop_diff(hunks)
  local out = { '## Code (this stop)' }
  local per = #hunks > 0 and math.floor((30 * 1024) / #hunks) or (30 * 1024)
  for _, h in ipairs(hunks) do
    table.insert(out, ('### %s\n%s\n%s'):format(h.file_id or '?', h.header, hunk_body(h, per)))
  end
  return table.concat(out, '\n')
end

--- Distill a stop's chat into a review comment addressed to the author.
--- @return string
function M.build_distill(stop, hunks, messages)
  local parts = {
    [[You are drafting a PR review comment ON BEHALF OF the reviewer — write it in the
FIRST PERSON as them (use "I", e.g. "I'd suggest…", "I think…", "Could you…"),
addressed to the author. Capture the actionable conclusion — what to change or
clarify — in 1-3 plain, direct sentences, no preamble. If the discussion reached
no actionable point, write a short question instead. Return ONLY the comment text.]],
    stop_diff(hunks),
  }
  local convo = { '## Conversation' }
  for _, m in ipairs(messages) do
    table.insert(convo, (m.role == 'user' and 'Reviewer: ' or 'Assistant: ') .. m.text)
  end
  table.insert(parts, table.concat(convo, '\n\n'))
  return table.concat(parts, '\n\n')
end

--- Refine a reviewer's draft comment: concise, specific, professional, keeping
--- their intent and technical specifics.
--- @return string
function M.build_refine(stop, hunks, target_desc, draft)
  local parts = {
    [[You are polishing a PR review comment written by the reviewer. Return an improved
version in their FIRST-PERSON voice (use "I"; keep it their message to the
author): concise, specific, professional, actionable. Keep their intent and any
technical specifics; don't invent new claims. Return ONLY the comment text.]],
    stop_diff(hunks),
    '## Commenting on\n' .. (target_desc or '(this stop)'),
    '## Draft\n' .. draft,
  }
  return table.concat(parts, '\n\n')
end

return M
