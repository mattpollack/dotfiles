-- Serialise Lua tables into Hyprland's config language (hyprlang).
--
-- A "block" is a Lua table. Its array part is emitted first, in order, as
-- { key, value } pairs; its hash part follows, sorted by key. Use the array
-- part wherever order matters (bezier before animation, exec-once sequence),
-- and the hash part for plain settings where it doesn't.
--
-- A value may be:
--   scalar          -> key = value
--   list of scalars -> key = v1 / key = v2 / ...   (repeated directives)
--   block           -> key { ... }

local M = {}

local function is_pair_list(t)
  return type(t[1]) == "table"
end

local function is_block(t)
  return next(t) ~= nil and (#t == 0 or is_pair_list(t))
end

local function scalar(v)
  if type(v) == "boolean" then
    return v and "true" or "false"
  end
  return tostring(v)
end

local emit_block

local function emit(out, indent, key, value)
  local pad = string.rep("    ", indent)

  if type(value) ~= "table" then
    out[#out + 1] = ("%s%s = %s"):format(pad, key, scalar(value))
  elseif is_block(value) then
    out[#out + 1] = ("%s%s {"):format(pad, key)
    emit_block(out, indent + 1, value)
    out[#out + 1] = ("%s}"):format(pad)
  else
    -- repeated directive: one line per element
    for _, item in ipairs(value) do
      out[#out + 1] = ("%s%s = %s"):format(pad, key, scalar(item))
    end
  end
end

emit_block = function(out, indent, block)
  for _, pair in ipairs(block) do
    emit(out, indent, pair[1], pair[2])
  end

  local keys = {}
  for k in pairs(block) do
    if type(k) == "string" then
      keys[#keys + 1] = k
    end
  end
  table.sort(keys)

  for _, k in ipairs(keys) do
    emit(out, indent, k, block[k])
  end
end

--- Render an ordered pair list as a whole file (no surrounding braces), with a
--- blank line separating each run of same-keyed directives.
function M.render(block)
  local out, previous = {}, nil

  for _, pair in ipairs(block) do
    if previous and pair[1] ~= previous then
      out[#out + 1] = ""
    end
    emit(out, 0, pair[1], pair[2])
    previous = pair[1]
  end

  out[#out + 1] = ""
  return table.concat(out, "\n")
end

--- Flatten several pair-lists into one, so modules can be spliced together.
function M.concat(...)
  local merged = {}
  for _, list in ipairs({ ... }) do
    for _, pair in ipairs(list) do
      merged[#merged + 1] = pair
    end
  end
  return merged
end

return M
