--- cairn/ui/highlight.lua
--- Highlight groups + helpers for the custom diff/guide buffers. Diff line
--- coloring reuses the colorscheme's Diff* groups so it matches whatever theme
--- is active. Syntax highlighting of code text (Phase 4) is applied by
--- highlighting per-language *strings* with treesitter and mapping the captures
--- back onto our buffer rows, offset by the gutter width.

local M = {}

M.ns = vim.api.nvim_create_namespace('cairn')
M.syntax_ns = vim.api.nvim_create_namespace('cairn-syntax')

--- Define default-linked highlight groups (won't clobber user overrides).
function M.setup_groups()
  local defs = {
    CairnFileHeader = { link = 'Directory' },
    CairnHunkHeader = { link = 'Title' },
    CairnContext = { link = 'Comment' },
    CairnAdd = { link = 'DiffAdd' },
    CairnDelete = { link = 'DiffDelete' },
    CairnGuideTitle = { link = 'Title' },
    CairnGuideSection = { link = 'Special' },
    CairnBadgeAi = { link = 'DiagnosticOk' },
    CairnBadgeFallback = { link = 'WarningMsg' },
    CairnBadgeCharting = { link = 'DiagnosticInfo' },
    CairnProgress = { link = 'Comment' },
    CairnGutter = { link = 'LineNr' },
    CairnThreadOpen = { link = 'WarningMsg' },
    CairnThreadResolved = { link = 'Comment' },
    CairnThreadBody = { link = 'NormalFloat' },
    CairnThreadPending = { link = 'DiagnosticInfo' },
    CairnChatHeader = { link = 'Special' },
    CairnChatUser = { link = 'Identifier' },
    CairnChatAssistant = { link = 'Function' },
    CairnChatHint = { link = 'Comment' },
  }
  for name, spec in pairs(defs) do
    spec.default = true
    vim.api.nvim_set_hl(0, name, spec)
  end
end

--- Apply a whole-line highlight group to a 1-based row.
---@param buf integer
---@param row1 integer 1-based
---@param group string
function M.line(buf, row1, group)
  vim.api.nvim_buf_set_extmark(buf, M.ns, row1 - 1, 0, {
    line_hl_group = group,
    hl_eol = true,
  })
end

--- Highlight just a byte range on a 1-based row.
function M.range(buf, row1, col_start, col_end, group)
  pcall(vim.api.nvim_buf_set_extmark, buf, M.ns, row1 - 1, col_start, {
    end_col = col_end,
    hl_group = group,
  })
end

--- Syntax-highlight a run of diff rows (one language) with treesitter.
--- `rows` is a list of { row1, code, kind } (kind = "add"|"del"|"context").
---
--- A diff mixes two file states, so concatenating add+del+context yields code
--- that doesn't parse (garbage highlights). Instead we parse each side as the
--- coherent code it really is: context+added is a slice of the NEW file,
--- context+deleted is a slice of the OLD file. We highlight added/context from
--- the new-side parse and deleted lines from the old-side parse.
---@param buf integer
---@param lang string
---@param rows table[]
function M.syntax(buf, lang, rows)
  if not lang or #rows == 0 then
    return
  end
  if not pcall(vim.treesitter.language.add, lang) then
    return
  end
  local query = vim.treesitter.query.get(lang, 'highlights')
  if not query then
    return
  end

  -- Parse `subset` (rows in order) as one coherent source and paint captures
  -- back onto the buffer, optionally only onto rows of `only_kind`.
  local function paint(subset, only_kind)
    if #subset == 0 then
      return
    end
    local src = {}
    for _, r in ipairs(subset) do
      src[#src + 1] = r.code
    end
    local ok, parser = pcall(vim.treesitter.get_string_parser, table.concat(src, '\n'), lang)
    if not ok or not parser then
      return
    end
    local tree = parser:parse()[1]
    if not tree then
      return
    end
    for id, node in query:iter_captures(tree:root(), table.concat(src, '\n'), 0, -1) do
      local name = query.captures[id]
      local sr, sc, er, ec = node:range()
      local a, b = subset[sr + 1], subset[er + 1]
      if a and b and (not only_kind or a.kind == only_kind) then
        pcall(vim.api.nvim_buf_set_extmark, buf, M.syntax_ns, a.row1 - 1, sc, {
          end_row = b.row1 - 1,
          end_col = ec,
          hl_group = '@' .. name,
          priority = 90,
        })
      end
    end
  end

  local newside, oldside = {}, {}
  for _, r in ipairs(rows) do
    if r.kind ~= 'del' then
      newside[#newside + 1] = r -- context + added
    end
    if r.kind ~= 'add' then
      oldside[#oldside + 1] = r -- context + deleted
    end
  end
  paint(newside, nil) -- highlight added + context via coherent new-file slice
  paint(oldside, 'del') -- highlight deleted lines via coherent old-file slice
end

return M
