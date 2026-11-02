--- cairn/enrich/treesitter.lua
--- Best-effort: label each hunk with the name of the enclosing top-level symbol
--- (function/method/class) at its location. Used to enrich the AI prompt and to
--- label stops. Time-boxed and fully guarded — any failure just leaves
--- hunk.section as whatever the diff's `@@ ... @@` hint gave us.

local M = {}

-- Node types that count as a "symbol" whose name we want, across languages.
local NAME_QUERY = [[
  [
    (function_definition)
    (function_declaration)
    (method_definition)
    (method_declaration)
    (class_definition)
    (class_declaration)
    (struct_specifier)
  ] @sym
]]

--- Read a file's contents (new side) so we can parse it. Returns nil if it
--- can't be read (e.g. deleted file, or a PR not checked out locally).
local function read_file(root, path)
  local full = root and (root .. '/' .. path) or path
  local fd = io.open(full, 'r')
  if not fd then
    return nil
  end
  local content = fd:read('*a')
  fd:close()
  return content
end

--- Find the name of the innermost matching symbol containing 0-based `row`.
local function symbol_at(source, lang, row)
  local ok, parser = pcall(vim.treesitter.get_string_parser, source, lang)
  if not ok or not parser then
    return nil
  end
  local tree = parser:parse()[1]
  if not tree then
    return nil
  end
  local ok_q, query = pcall(vim.treesitter.query.parse, lang, NAME_QUERY)
  if not ok_q then
    return nil
  end
  local best
  for _, node in query:iter_captures(tree:root(), source, 0, -1) do
    local sr, _, er = node:range()
    if sr <= row and row <= er then
      -- innermost wins
      if not best or sr >= best.sr then
        local name_node = node:field('name')[1]
        if name_node then
          best = { sr = sr, name = vim.treesitter.get_node_text(name_node, source) }
        end
      end
    end
  end
  return best and best.name or nil
end

--- Annotate hunks in-place with `section` = enclosing symbol name.
---@param files table[]
---@param root string|nil repo root
---@param opts table { budget_ms }
function M.annotate(files, root, opts)
  opts = opts or {}
  local deadline = vim.loop.hrtime() + (opts.budget_ms or 1500) * 1e6
  for _, file in ipairs(files) do
    if vim.loop.hrtime() > deadline then
      return
    end
    local lang = file.language
    if lang and not file.is_binary and #file.hunks > 0 then
      local ok_lang = pcall(vim.treesitter.language.add, lang)
      local source = ok_lang and read_file(root, file.new_path or file.old_path)
      if source then
        for _, hunk in ipairs(file.hunks) do
          -- Use the first changed new-line as the probe point.
          local probe = hunk.new_start
          for _, l in ipairs(hunk.lines) do
            if l.kind == 'add' and l.new_lnum then
              probe = l.new_lnum
              break
            end
          end
          local sym = symbol_at(source, lang, math.max(0, probe - 1))
          if sym then
            hunk.section = sym
          end
        end
      end
    end
  end
end

return M
