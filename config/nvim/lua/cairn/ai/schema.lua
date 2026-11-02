--- cairn/ai/schema.lua
--- Extract and validate the journey JSON returned by Claude. This layer only
--- checks *shape* and coerces types; hunk-id resolution and the no-hunk-lost
--- invariant live in journey.from_ai. Returns a cleaned object ready to hand to
--- journey.from_ai, or an error to signal the fallback.

local M = {}

--- Best-effort extraction of a JSON object from model text. The model is asked
--- for raw JSON, but may wrap it in prose or a ```json fence; peel those off,
--- then as a last resort grab the largest {...} span.
---@param text string
---@return table|nil obj, string|nil err
function M.extract(text)
  if type(text) ~= 'string' or vim.trim(text) == '' then
    return nil, 'empty AI response'
  end
  local candidates = {}
  table.insert(candidates, vim.trim(text))

  -- Strip a fenced block ```json ... ``` (or plain ``` ... ```).
  local fenced = text:match('```%w*%s*(.-)%s*```')
  if fenced then
    table.insert(candidates, vim.trim(fenced))
  end

  -- Largest balanced-looking span from first { to last }.
  local first = text:find('{', 1, true)
  local last = text:reverse():find('}', 1, true)
  if first and last then
    table.insert(candidates, text:sub(first, #text - last + 1))
  end

  for _, c in ipairs(candidates) do
    local ok, obj = pcall(vim.json.decode, c)
    if ok and type(obj) == 'table' then
      return obj, nil
    end
  end
  return nil, 'could not parse JSON from AI response'
end

--- Coerce a value to an array of strings (dropping non-strings).
local function string_array(v)
  local out = {}
  if type(v) == 'table' then
    for _, item in ipairs(v) do
      if type(item) == 'string' then
        table.insert(out, item)
      end
    end
  end
  return out
end

--- Normalize a hunk id the model echoed back: trim and strip a stray leading
--- +/- marker.
local function norm_id(id)
  id = vim.trim(id)
  id = id:gsub('^[%+%- ]+', '')
  return id
end

--- Coerce a value into a list of validated ContextRef tables.
local function context_list(v)
  local out = {}
  if type(v) == 'table' then
    for _, c in ipairs(v) do
      if type(c) == 'table' and type(c.label) == 'string' then
        table.insert(out, {
          kind = type(c.kind) == 'string' and c.kind or 'note',
          label = c.label,
          path = type(c.path) == 'string' and c.path or nil,
          lnum = type(c.lnum) == 'number' and c.lnum or nil,
          snippet = type(c.snippet) == 'string' and c.snippet or nil,
        })
      end
    end
  end
  return out
end

--- Validate/coerce the extracted object into the cleaned schema shape.
---@param obj table
---@return table|nil cleaned, string|nil err
function M.validate(obj)
  if type(obj) ~= 'table' then
    return nil, 'AI response is not an object'
  end
  if type(obj.stops) ~= 'table' or #obj.stops == 0 then
    return nil, 'AI response has no stops'
  end

  local stops = {}
  for _, s in ipairs(obj.stops) do
    if type(s) == 'table' then
      local ids = {}
      for _, id in ipairs(string_array(s.hunk_ids)) do
        table.insert(ids, norm_id(id))
      end
      local context = context_list(s.context)
      table.insert(stops, {
        title = type(s.title) == 'string' and s.title or nil,
        narration = type(s.narration) == 'string' and s.narration or '',
        what_to_look_for = string_array(s.what_to_look_for),
        suggestions = string_array(s.suggestions),
        hunk_ids = ids,
        context = context,
      })
    end
  end

  return {
    title = type(obj.title) == 'string' and obj.title or '',
    summary = type(obj.summary) == 'string' and obj.summary or '',
    stops = stops,
  }, nil
end

--- Convenience: extract + validate in one call.
---@param text string
---@return table|nil cleaned, string|nil err
function M.parse(text)
  local obj, err = M.extract(text)
  if not obj then
    return nil, err
  end
  return M.validate(obj)
end

--- Parse a PLAN response: stops referencing files (and/or hunk_ids), with a
--- title and short narration. Detailed narration/checklist arrive later per stop.
---@param text string
---@return table|nil cleaned, string|nil err
function M.parse_plan(text)
  local obj, err = M.extract(text)
  if not obj then
    return nil, err
  end
  if type(obj.stops) ~= 'table' or #obj.stops == 0 then
    return nil, 'plan has no stops'
  end
  local stops = {}
  for _, s in ipairs(obj.stops) do
    if type(s) == 'table' then
      local files = {}
      for _, p in ipairs(string_array(s.files)) do
        table.insert(files, (vim.trim(p):gsub('^[ab]/', '')))
      end
      local ids = {}
      for _, id in ipairs(string_array(s.hunk_ids)) do
        table.insert(ids, norm_id(id))
      end
      table.insert(stops, {
        title = type(s.title) == 'string' and s.title or nil,
        narration = type(s.narration) == 'string' and s.narration or '',
        files = files,
        hunk_ids = ids,
      })
    end
  end
  return {
    title = type(obj.title) == 'string' and obj.title or '',
    summary = type(obj.summary) == 'string' and obj.summary or '',
    stops = stops,
  }, nil
end

--- Parse a chat turn: { reply, action }. `action` is nil, a "comment" action, or
--- a "reply" action. Degrades to treating the whole text as the reply if it
--- isn't JSON (so chat still works if the model ignores the contract).
---@param text string
---@return table  { reply = string, action = table|nil }
function M.parse_chat(text)
  local obj = M.extract(text)
  if type(obj) ~= 'table' then
    return { reply = vim.trim(text or ''), action = nil }
  end
  local reply = type(obj.reply) == 'string' and obj.reply or ''
  local action
  local a = obj.action or obj.comment -- accept a bare "comment" for compatibility
  if type(a) == 'table' and type(a.body) == 'string' then
    local kind = a.type or (a.line and 'comment') or (a.thread and 'reply')
    if kind == 'reply' and type(a.thread) == 'number' then
      action = { type = 'reply', thread = math.floor(a.thread), body = a.body }
    elseif kind == 'comment' and type(a.line) == 'number' then
      action = {
        type = 'comment',
        path = type(a.path) == 'string' and a.path or nil,
        line = math.floor(a.line),
        side = (a.side == 'LEFT') and 'LEFT' or 'RIGHT',
        start_line = type(a.start_line) == 'number' and math.floor(a.start_line) or nil,
        body = a.body,
      }
    end
  end
  if reply == '' and not action then
    reply = vim.trim(text or '')
  end
  return { reply = reply, action = action }
end

--- Parse a per-stop SUMMARY response.
---@param text string
---@return table|nil summary, string|nil err
function M.parse_summary(text)
  local obj, err = M.extract(text)
  if not obj then
    return nil, err
  end
  return {
    narration = type(obj.narration) == 'string' and obj.narration or nil,
    what_to_look_for = string_array(obj.what_to_look_for),
    suggestions = string_array(obj.suggestions),
    context = context_list(obj.context),
  }, nil
end

return M
