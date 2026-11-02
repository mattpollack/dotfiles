--- cairn/health.lua
--- :checkhealth cairn — reports the tools cairn leans on.

local M = {}

function M.check()
  local health = vim.health
  health.start('cairn')

  if vim.fn.executable('git') == 1 then
    health.ok('git found')
  else
    health.error('git not found — local reviews will not work')
  end

  local cfg = require('cairn.config').get()
  local key = vim.env[cfg.api_key_env or 'CLAUDE_API_KEY']
  local using_api = cfg.backend == 'api' or (cfg.backend == 'auto' and key and key ~= '')
  if using_api then
    health.ok(('backend: API (key %s set) — low-latency charting/chat'):format(cfg.api_key_env or 'CLAUDE_API_KEY'))
    if vim.fn.executable('curl') ~= 1 then
      health.error('curl not found — the API backend needs it')
    end
  elseif cfg.backend == 'api' then
    health.error(('backend=api but %s is not set'):format(cfg.api_key_env or 'CLAUDE_API_KEY'))
  end
  if vim.fn.executable(cfg.claude_cmd) == 1 then
    health.ok('claude CLI found (' .. cfg.claude_cmd .. ')' .. (using_api and ' — available as fallback' or ' — AI charting enabled'))
  elseif not using_api then
    health.warn('claude CLI not found (' .. cfg.claude_cmd .. ') and no API key — reviews fall back to file order')
  end

  if vim.fn.executable('gh') == 1 then
    health.ok('gh found — GitHub PR reviews enabled')
  else
    health.warn('gh not found — :CairnReviewPR will not work')
  end

  if pcall(require, 'plenary.job') then
    health.ok('plenary.nvim found')
  else
    health.error('plenary.nvim not found — the AI client requires it')
  end

  if vim.treesitter and vim.treesitter.get_string_parser then
    health.ok('treesitter available — syntax highlighting + symbol labels enabled')
  else
    health.warn('treesitter unavailable — plain diff highlighting only')
  end
end

return M
