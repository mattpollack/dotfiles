--- cairn/source/init.lua
--- Source abstraction: turn a review spec into a RawDiff, dispatching by kind.

local M = {}

--- @param spec table { kind = "git"|"github", ... }
--- @return table|nil raw, string|nil err
function M.resolve(spec)
  spec = spec or {}
  if spec.kind == 'github' then
    return require('cairn.source.github').resolve(spec)
  end
  return require('cairn.source.git').resolve(spec)
end

return M
