--- cairn/diff/parser.lua
--- Unified-diff text -> File[]/Hunk[] model with stable hunk ids.
---
--- A line-based state machine. Content lines are always prefixed with one of
--- ` +-\`, so structural markers (`diff --git`, `@@`, `rename ...`) can never
--- be confused with diff content and are matched first. We parse the *whole*
--- diff (size limits live in the prompt layer), so the model and UI are always
--- complete even when the AI only saw a truncated version.
---
--- Edge cases handled: binary files, renames/copies, mode-only changes,
--- new/deleted files (/dev/null sides), count-omitted hunks (`@@ -1 +1 @@`),
--- "\ No newline at end of file", CRLF, quoted paths with spaces, and combined
--- multi-file diffs (e.g. from `gh pr diff`).

local model = require('cairn.diff.model')

local M = {}

--- git wraps paths with unusual characters in double quotes with C-style
--- escapes. Undo that.
---@param p string
---@return string
local function unquote(p)
  if #p >= 2 and p:sub(1, 1) == '"' and p:sub(-1) == '"' then
    p = p:sub(2, -2):gsub('\\(.)', '%1')
  end
  return p
end

--- Normalize a path token from a header line: unquote, treat /dev/null as nil,
--- and strip the leading a/ or b/ prefix.
---@param raw string|nil
---@return string|nil
local function clean_path(raw)
  if not raw then
    return nil
  end
  raw = unquote(vim.trim(raw))
  if raw == '' or raw == '/dev/null' then
    return nil
  end
  raw = raw:gsub('^[ab]/', '')
  return raw
end

--- Strip a single trailing \r (CRLF diffs).
local function strip_cr(s)
  if s:sub(-1) == '\r' then
    return s:sub(1, -2)
  end
  return s
end

--- Finalize files: resolve id/status defaults, language, and derive stable
--- hunk ids (needs final paths, so it runs after the state machine).
---@param files table[]
local function normalize(files)
  for _, file in ipairs(files) do
    file.id = model.display_path(file)
    if not file.status then
      file.status = #file.hunks > 0 and 'modified' or (file.old_path and not file.new_path and 'deleted')
        or (file.new_path and not file.old_path and 'added')
        or 'modified'
    end
    file.language = model.resolve_language(file.new_path or file.old_path)
    local seen = {}
    for _, hunk in ipairs(file.hunks) do
      hunk.file_id = file.id
      hunk.id = model.derive_hunk_id(file, hunk, seen)
    end
  end
end

--- Parse unified diff text into a File[] model.
---@param text string|nil
---@return table[] files
function M.parse(text)
  local files = {}
  local file = nil
  local hunk = nil
  local old_lnum, new_lnum = 0, 0

  local function new_file()
    file = { old_path = nil, new_path = nil, status = nil, is_binary = false, hunks = {} }
    hunk = nil
    table.insert(files, file)
    return file
  end

  local lines = vim.split(text or '', '\n', { plain = true })

  for _, raw in ipairs(lines) do
    local line = strip_cr(raw)

    if line:match('^diff %-%-git ') then
      new_file()
      -- Best-effort path extraction; overridden by ---/+++ for text files.
      local a, b = line:match('^diff %-%-git a/(.-) b/(.+)$')
      if a then
        file.old_path = clean_path(a)
        file.new_path = clean_path(b)
      end
    elseif not file then
      -- Preamble before the first file header (e.g. a commit-range summary):
      -- ignore until we see a `diff --git`.
      goto continue
    elseif line:match('^new file mode') then
      file.status = 'added'
      file.old_path = nil
    elseif line:match('^deleted file mode') then
      file.status = 'deleted'
      file.new_path = nil
    elseif line:match('^rename from ') then
      file.status = 'renamed'
      file.old_path = clean_path(line:match('^rename from (.+)$'))
    elseif line:match('^rename to ') then
      file.status = 'renamed'
      file.new_path = clean_path(line:match('^rename to (.+)$'))
    elseif line:match('^copy from ') then
      file.status = 'copied'
      file.old_path = clean_path(line:match('^copy from (.+)$'))
    elseif line:match('^copy to ') then
      file.status = 'copied'
      file.new_path = clean_path(line:match('^copy to (.+)$'))
    elseif line:match('^similarity index (%d+)') then
      file.similarity = tonumber(line:match('^similarity index (%d+)'))
    elseif line:match('^Binary files ') then
      file.is_binary = true
      file.status = 'binary'
      local a, b = line:match('^Binary files (.+) and (.+) differ$')
      file.old_path = file.old_path or clean_path(a)
      file.new_path = file.new_path or clean_path(b)
    elseif line:match('^GIT binary patch') then
      file.is_binary = true
      file.status = 'binary'
    elseif line:match('^%-%-%- ') then
      file.old_path = clean_path(line:match('^%-%-%- (.+)$')) or file.old_path
      hunk = nil
    elseif line:match('^%+%+%+ ') then
      file.new_path = clean_path(line:match('^%+%+%+ (.+)$')) or file.new_path
      hunk = nil
    elseif line:match('^@@ ') then
      local os_, oc, ns, nc, section = line:match('^@@ %-(%d+),?(%d*) %+(%d+),?(%d*) @@(.*)$')
      if os_ then
        local sec = vim.trim(section)
        hunk = {
          old_start = tonumber(os_),
          old_count = oc ~= '' and tonumber(oc) or 1,
          new_start = tonumber(ns),
          new_count = nc ~= '' and tonumber(nc) or 1,
          header = line,
          section = sec ~= '' and sec or nil,
          lines = {},
        }
        table.insert(file.hunks, hunk)
        old_lnum = hunk.old_start
        new_lnum = hunk.new_start
      end
    elseif hunk then
      local c = line:sub(1, 1)
      if c == '+' then
        table.insert(hunk.lines, { kind = 'add', text = line:sub(2), new_lnum = new_lnum })
        new_lnum = new_lnum + 1
      elseif c == '-' then
        table.insert(hunk.lines, { kind = 'del', text = line:sub(2), old_lnum = old_lnum })
        old_lnum = old_lnum + 1
      elseif c == ' ' then
        table.insert(hunk.lines, { kind = 'context', text = line:sub(2), old_lnum = old_lnum, new_lnum = new_lnum })
        old_lnum = old_lnum + 1
        new_lnum = new_lnum + 1
      elseif c == '\\' then
        -- "\ No newline at end of file" — not a content line.
      else
        -- Anything else (e.g. a stray blank line between hunks) ends the hunk.
        hunk = nil
      end
    end

    ::continue::
  end

  normalize(files)
  return files
end

return M
