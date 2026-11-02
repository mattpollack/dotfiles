--- cairn/journey.lua
--- The Journey model and its two constructors:
---   fallback(files)          -> deterministic file-order journey (no AI)
---   from_ai(validated, files) -> AI-charted journey, or nil to signal fallback
---
--- Invariant enforced by from_ai: every parsed hunk lands in exactly one stop.
--- Unknown ids from the AI are dropped (logged); any hunk the AI never
--- referenced is swept into a final "Remaining changes" stop. The reviewer can
--- never miss a change even if the model forgets one.
---
--- Journey = { title, summary, stops = Stop[], source = "ai"|"fallback" }
--- Stop = { id, title, narration, what_to_look = string[],
---          hunk_ids = string[], context = ContextRef[], rank }

local model = require('cairn.diff.model')

local M = {}

--- Build an [id]=hunk lookup over all files.
---@param files table[]
---@return table<string, table>
function M.index_hunks(files)
  local idx = {}
  for _, file in ipairs(files) do
    for _, hunk in ipairs(file.hunks) do
      idx[hunk.id] = hunk
    end
  end
  return idx
end

--- Count total hunks (files with none — binary/rename/mode — count as 1 so the
--- summary is honest about touched files).
local function summarize(files)
  local adds, dels = 0, 0
  for _, file in ipairs(files) do
    for _, hunk in ipairs(file.hunks) do
      for _, l in ipairs(hunk.lines) do
        if l.kind == 'add' then
          adds = adds + 1
        elseif l.kind == 'del' then
          dels = dels + 1
        end
      end
    end
  end
  return string.format('%d file(s) changed, +%d / -%d lines.', #files, adds, dels)
end

--- A one-paragraph description of a file for the fallback narration.
local function describe_file(file)
  local parts = { ('%s (%s)'):format(model.display_path(file), model.status_label(file)) }
  if file.status == 'renamed' and file.old_path then
    parts[1] = ('%s -> %s (renamed)'):format(file.old_path, file.new_path or '?')
  end
  local syms = {}
  for _, hunk in ipairs(file.hunks) do
    if hunk.section then
      syms[hunk.section] = true
    end
  end
  local names = vim.tbl_keys(syms)
  if #names > 0 then
    table.sort(names)
    table.insert(parts, 'Touches: ' .. table.concat(names, ', '))
  end
  return table.concat(parts, '\n')
end

--- File-order fallback journey. Also the Phase-1 target before AI exists, and
--- the graceful-degrade target whenever the AI step is skipped or fails.
---@param files table[]
---@return table journey
function M.fallback(files)
  local ordered = {}
  for _, f in ipairs(files) do
    table.insert(ordered, f)
  end
  table.sort(ordered, function(a, b)
    local ra, rb = model.fallback_rank(a), model.fallback_rank(b)
    if ra ~= rb then
      return ra < rb
    end
    return model.display_path(a) < model.display_path(b)
  end)

  local stops = {}
  for i, file in ipairs(ordered) do
    local hunk_ids = {}
    for _, hunk in ipairs(file.hunks) do
      table.insert(hunk_ids, hunk.id)
    end
    table.insert(stops, {
      id = 'stop-' .. i,
      title = model.display_path(file),
      narration = describe_file(file),
      what_to_look = {
        'Does this change match the stated intent?',
        'Any edge cases, error paths, or off-by-ones missed?',
      },
      hunk_ids = hunk_ids,
      context = {},
      rank = i,
      status = 'done',
    })
  end

  return {
    title = 'Review (file order)',
    summary = summarize(files),
    stops = stops,
    source = 'fallback',
  }
end

--- Build an AI journey from validated JSON. Returns nil when the model failed
--- to reference any real hunk (the orchestrator then falls back).
---@param validated table  cleaned schema output (see ai/schema.lua)
---@param files table[]
---@return table|nil journey
function M.from_ai(validated, files)
  local index = M.index_hunks(files)
  local used = {}
  local stops = {}
  local resolved_any = false

  for _, s in ipairs(validated.stops or {}) do
    local ids = {}
    for _, id in ipairs(s.hunk_ids or {}) do
      local hunk = index[id]
      if hunk and not used[id] then
        used[id] = true
        table.insert(ids, id)
        resolved_any = true
      end
    end
    -- Drop stops that resolved to nothing rather than showing an empty stop.
    if #ids > 0 then
      table.insert(stops, {
        id = 'stop-' .. (#stops + 1),
        title = s.title or 'Untitled stop',
        narration = s.narration or '',
        what_to_look = s.what_to_look_for or {},
        suggestions = s.suggestions or {},
        hunk_ids = ids,
        context = s.context or {},
        rank = #stops + 1,
        status = 'done',
      })
    end
  end

  if not resolved_any then
    return nil
  end

  -- Sweep any hunk the AI never placed into a final stop, in file order, so
  -- nothing is lost.
  local remaining = {}
  for _, file in ipairs(files) do
    for _, hunk in ipairs(file.hunks) do
      if not used[hunk.id] then
        table.insert(remaining, hunk.id)
      end
    end
  end
  if #remaining > 0 then
    table.insert(stops, {
      id = 'stop-' .. (#stops + 1),
      title = 'Remaining changes',
      narration = 'Changes the guide did not group elsewhere. Review them last.',
      what_to_look = { 'Anything surprising the guide skipped?' },
      hunk_ids = remaining,
      context = {},
      rank = #stops + 1,
      status = 'done',
    })
  end

  return {
    title = validated.title ~= '' and validated.title or 'Review journey',
    summary = validated.summary or summarize(files),
    stops = stops,
    source = 'ai',
  }
end

--- The synthetic first stop: the PR/change summary + review hub. Carries no
--- hunks; the UI renders it specially (overview + discussion + drafted comments
--- + verdict). `title` is the PR title / change headline; `summary` the overview.
---@param title string
---@param summary string
---@return table stop
function M.overview_stop(title, summary)
  return {
    id = 'overview',
    overview = true,
    title = title ~= '' and title or 'Review summary',
    narration = summary or '',
    what_to_look = {},
    suggestions = {},
    hunk_ids = {},
    context = {},
    rank = 0,
    status = 'done',
  }
end

--- Prepend the overview stop to a journey (in place) and return it.
---@param j table
---@param title string
---@param summary string
---@return table
function M.with_overview(j, title, summary)
  table.insert(j.stops, 1, M.overview_stop(title, summary))
  for i, s in ipairs(j.stops) do
    s.rank = i
  end
  return j
end

--- Index files by every name they can be referenced by (id, new_path, old_path).
---@param files table[]
---@return table<string, table>
local function index_files(files)
  local by = {}
  for _, f in ipairs(files) do
    by[f.id] = f
    if f.new_path then
      by[f.new_path] = f
    end
    if f.old_path then
      by[f.old_path] = f
    end
  end
  return by
end

--- Build a journey SKELETON from a plan: ordered/grouped stops whose detailed
--- narration + checklist arrive later (status = "pending"). Stops reference
--- files (expanded to their hunks) and/or explicit hunk_ids. Same no-hunk-lost
--- invariant as from_ai. Returns nil if nothing resolved.
---@param plan table  cleaned plan (see ai/schema.parse_plan)
---@param files table[]
---@return table|nil journey
function M.from_plan(plan, files)
  local hidx = M.index_hunks(files)
  local fidx = index_files(files)
  local used = {}
  local stops = {}
  local resolved_any = false

  local function add_hunk(ids, id)
    if hidx[id] and not used[id] then
      used[id] = true
      table.insert(ids, id)
      resolved_any = true
    end
  end

  for _, s in ipairs(plan.stops or {}) do
    local ids = {}
    for _, id in ipairs(s.hunk_ids or {}) do
      add_hunk(ids, id)
    end
    for _, path in ipairs(s.files or {}) do
      local file = fidx[path] or fidx[(path:gsub('^[ab]/', ''))]
      if file then
        for _, hunk in ipairs(file.hunks) do
          add_hunk(ids, hunk.id)
        end
      end
    end
    if #ids > 0 then
      table.insert(stops, {
        id = 'stop-' .. (#stops + 1),
        title = s.title or 'Untitled stop',
        narration = s.narration or '',
        what_to_look = {},
        hunk_ids = ids,
        context = {},
        rank = #stops + 1,
        status = 'pending',
      })
    end
  end

  if not resolved_any then
    return nil
  end

  local remaining = {}
  for _, file in ipairs(files) do
    for _, hunk in ipairs(file.hunks) do
      if not used[hunk.id] then
        table.insert(remaining, hunk.id)
      end
    end
  end
  if #remaining > 0 then
    table.insert(stops, {
      id = 'stop-' .. (#stops + 1),
      title = 'Remaining changes',
      narration = 'Changes the plan did not group elsewhere. Review them last.',
      what_to_look = {},
      hunk_ids = remaining,
      context = {},
      rank = #stops + 1,
      status = 'pending',
    })
  end

  return {
    title = plan.title ~= '' and plan.title or 'Review journey',
    summary = plan.summary or summarize(files),
    stops = stops,
    source = 'ai',
  }
end

--- Merge a per-stop summary into a stop (in place) and mark it done.
---@param stop table
---@param summary table  { narration?, what_to_look_for?, context? }
function M.apply_summary(stop, summary)
  if summary.narration and summary.narration ~= '' then
    stop.narration = summary.narration
  end
  if summary.what_to_look_for and #summary.what_to_look_for > 0 then
    stop.what_to_look = summary.what_to_look_for
  end
  if summary.context and #summary.context > 0 then
    stop.context = summary.context
  end
  -- Always set suggestions (an empty list means "nothing to flag", which the
  -- opening surfaces explicitly).
  stop.suggestions = summary.suggestions or {}
  stop.status = 'done'
end

return M
