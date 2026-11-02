--- cairn/diff/model.lua
--- Pure constructors + helpers for the parsed-diff data model. No I/O, so this
--- is the unit-testable core. See diff/parser.lua for the tokenizer.
---
--- Types (documented, not enforced):
---   DiffLine = { kind = "context"|"add"|"del", text, old_lnum?, new_lnum? }
---   Hunk = { id, file_id, old_start, old_count, new_start, new_count,
---            header, section?, lines = DiffLine[] }
---   File = { id, old_path?, new_path?, status, language?, is_binary,
---            similarity?, hunks = Hunk[] }

local M = {}

--- Resolve a filetype/treesitter language name from a path.
---@param path string|nil
---@return string|nil
function M.resolve_language(path)
  if not path or path == '' then
    return nil
  end
  local ok, ft = pcall(vim.filetype.match, { filename = path })
  if ok and ft and ft ~= '' then
    return ft
  end
  return nil
end

--- Derive a stable, human-legible hunk id.
--- Prefers the new side (added/changed lines); falls back to the old side for
--- pure deletions. Disambiguates within-file collisions with a #k suffix so the
--- id is unique per file and deterministic from the diff.
---@param file table
---@param hunk table
---@param seen table<string, integer> running count of base ids in this file
---@return string
function M.derive_hunk_id(file, hunk, seen)
  local base
  if (hunk.new_count or 0) > 0 then
    base = (file.new_path or file.old_path or '?') .. ':' .. tostring(hunk.new_start)
  else
    base = (file.old_path or file.new_path or '?') .. ':@' .. tostring(hunk.old_start)
  end
  local n = (seen[base] or 0) + 1
  seen[base] = n
  if n > 1 then
    return base .. '#' .. tostring(n)
  end
  return base
end

--- A short human label for a file's change status.
---@param file table
---@return string
function M.status_label(file)
  return file.status or 'modified'
end

--- The best display path for a file.
---@param file table
---@return string
function M.display_path(file)
  return file.new_path or file.old_path or '?'
end

--- Ranking for the file-order fallback journey: orientation files first
--- (config/schema/types), then implementation, then tests, then
--- generated/lockfiles/binaries last.
---@param file table
---@return integer
function M.fallback_rank(file)
  local p = M.display_path(file):lower()
  if file.is_binary or p:match('lock') or p:match('%.min%.') or p:match('^dist/') or p:match('/dist/') then
    return 5
  end
  if p:match('test') or p:match('spec') or p:match('__tests__') or p:match('%.snap$') then
    return 4
  end
  if
    p:match('%.json$')
    or p:match('%.ya?ml$')
    or p:match('%.toml$')
    or p:match('config')
    or p:match('schema')
    or p:match('types?%.')
    or p:match('%.d%.ts$')
  then
    return 1
  end
  return 3
end

return M
