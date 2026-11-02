--- cairn/ui/statuscol.lua
--- A 'statuscolumn' for the diff panel: renders the SOURCE line number + the
--- diff marker (+/-/space) in a real gutter, separate from the buffer text. This
--- keeps the code text pure (so treesitter can highlight it cleanly) while still
--- showing meaningful (source, not buffer) line numbers. `%s` keeps the sign
--- column (used for thread-span brackets).

local M = {}

local GUTTER_BLANK = '        ' -- 8 cols, matches '%5s %s ' width for header rows

function M.col()
  local s = require('cairn.state').get()
  local lm = s and s.line_map and s.line_map[vim.v.lnum]
  if not lm then
    return '%s' .. GUTTER_BLANK
  end
  local num = (lm.kind == 'del') and lm.old_lnum or lm.new_lnum
  local marker = lm.kind == 'add' and '+' or lm.kind == 'del' and '-' or ' '
  local grp = lm.kind == 'add' and 'CairnAdd' or lm.kind == 'del' and 'CairnDelete' or 'CairnGutter'
  local text = ('%5s %s '):format(tostring(num or ''), marker):gsub('%%', '%%%%')
  return '%s%#' .. grp .. '#' .. text .. '%*'
end

return M
