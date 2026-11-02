--- cairn/init.lua
--- AI-guided code review. The AI acts as a docent: it charts an ordered,
--- narrated "journey" through a diff so a human reviewer builds understanding
--- incrementally and can focus on catching real problems. Falls back to a
--- file-order journey whenever the AI is unavailable.
---
--- Wire from init.lua/plugins.lua:  require('cairn').setup({})

local config = require('cairn.config')

local M = {}

--- Public API — thin wrappers over the orchestrator.
function M.review(spec)
  require('cairn.orchestrator').start(spec)
end

function M.review_branch(base)
  M.review({ kind = 'git', mode = 'branch', base = base ~= '' and base or nil })
end

function M.review_working()
  M.review({ kind = 'git', mode = 'working' })
end

function M.review_staged()
  M.review({ kind = 'git', mode = 'staged' })
end

function M.review_pr(pr)
  M.review({ kind = 'github', pr = pr ~= '' and pr or nil })
end

function M.next()
  require('cairn.orchestrator').next_stop()
end

function M.prev()
  require('cairn.orchestrator').prev_stop()
end

function M.close()
  require('cairn.orchestrator').close()
end

--- Clear the local cache for the current review and re-chart from scratch.
function M.recompute()
  require('cairn.orchestrator').recompute()
end

local function commands()
  local cmd = vim.api.nvim_create_user_command
  cmd('CairnReview', function(o)
    M.review_branch(o.args)
  end, { nargs = '?', desc = 'Cairn: review branch vs base (merge-base)' })
  cmd('CairnReviewWorking', function()
    M.review_working()
  end, { desc = 'Cairn: review working-tree changes' })
  cmd('CairnReviewStaged', function()
    M.review_staged()
  end, { desc = 'Cairn: review staged changes' })
  cmd('CairnReviewPR', function(o)
    M.review_pr(o.args)
  end, { nargs = '?', desc = 'Cairn: review a GitHub PR (number, or infer from branch)' })
  cmd('CairnNext', M.next, { desc = 'Cairn: next stop' })
  cmd('CairnPrev', M.prev, { desc = 'Cairn: previous stop' })
  cmd('CairnClose', M.close, { desc = 'Cairn: close the review tab' })
  cmd('CairnForget', function()
    require('cairn.orchestrator').forget_cache()
  end, { desc = 'Cairn: discard the saved/resumable state for this review' })
  cmd('CairnRecompute', M.recompute, { desc = 'Cairn: clear the cache and re-chart this review from scratch' })
end

local function keymaps()
  local map = vim.keymap.set
  map('n', '<leader>cr', function()
    M.review_branch('')
  end, { desc = '[C]ode-review: [R]eview branch vs base' })
  map('n', '<leader>cw', M.review_working, { desc = '[C]ode-review: [W]orking tree' })
  map('n', '<leader>cs', M.review_staged, { desc = '[C]ode-review: [S]taged' })
  map('n', '<leader>cp', function()
    M.review_pr('')
  end, { desc = '[C]ode-review: [P]R' })
  map('n', '<leader>cn', M.next, { desc = '[C]ode-review: [N]ext stop' })
  map('n', '<leader>cN', M.prev, { desc = '[C]ode-review: previous stop' })
  map('n', '<leader>cq', M.close, { desc = '[C]ode-review: [Q]uit review' })
end

--- @param opts table|nil see config.defaults
function M.setup(opts)
  config.merge(opts)
  require('cairn.ui.highlight').setup_groups()
  commands()
  if config.get().keymaps then
    keymaps()
  end
end

return M
