--- cairn/config.lua
--- Default configuration + user-opts merge. No side effects.

local M = {}

--- Active, merged config. Populated by M.merge() from setup().
M.options = nil

M.defaults = {
  -- Backend: "auto" uses the Anthropic API when an API key is set (much lower
  -- latency), else falls back to the CLI. Force with "api" or "cli".
  backend = 'auto',
  -- Log every AI request (backend, model, timing) via vim.notify. The charting
  -- notifications always show the backend regardless of this.
  debug = false,
  -- Env var holding the Anthropic API key (used by the "api"/"auto" backend).
  api_key_env = 'CLAUDE_API_KEY',
  api_url = 'https://api.anthropic.com/v1/messages',
  -- The Claude Code CLI to shell out to (CLI backend). Overridable for testing.
  claude_cmd = 'claude',
  -- Skip the AI step entirely and always use the file-order fallback journey.
  disable_ai = false,
  -- Model for INTERACTIVE work (chat, comment drafting/refining), where quality
  -- matters most. Alias or full name passed to `claude --model`; nil = CLI default.
  model = 'sonnet',
  -- Model for CHARTING (the plan call + per-stop summaries). Falls back to
  -- `model`. Charting latency is inference-bound (not model-"thinking"-bound), so
  -- a faster model barely helps here — default matches `model` for best ordering.
  -- Set to 'haiku' if you want to trade a little ordering quality for cost.
  chart_model = 'sonnet',
  -- Fast model used to summarize long PR discussion messages in the overview.
  discussion_model = 'haiku',
  -- Summarize a discussion message whose body exceeds this many characters.
  summarize_over = 600,
  -- Milliseconds before the claude request is killed and we fall back. Real
  -- projects load CLAUDE.md/context, so allow generous headroom.
  ai_timeout_ms = 120000,
  -- Default base for branch reviews (merge-base is taken against this).
  base_ref = 'origin/main',
  -- Prompt byte budget; hunk bodies are truncated head+tail to stay under it.
  max_prompt_bytes = 120 * 1024,
  -- Guard against absurd diffs: above this many files we skip the AI step.
  max_files = 120,
  -- Max output tokens per AI response. The single full-journey call emits a
  -- hunk id for every hunk plus narration, so this must be generous or the JSON
  -- gets truncated (stop_reason=max_tokens) and can't be parsed. (API backend.)
  max_output_tokens = 16000,
  -- Max stops the planner may produce.
  max_stops = 14,
  -- How many per-stop summary calls run at once.
  ai_concurrency = 4,
  -- Apply treesitter syntax highlighting to code text in the diff panel.
  syntax_highlight = true,
  enrich = {
    -- Label hunks with their enclosing symbol via treesitter.
    treesitter = true,
    -- (Reserved) pull referenced definitions via LSP. Not yet wired.
    lsp = false,
    budget_ms = 1500,
  },
  -- Cache reviews (charted stops, drafts, verdict, progress, chat) to disk so a
  -- review can be resumed without re-charting or losing state. On resume the
  -- cache is reconciled against the current diff.
  persist = true,
  cache_dir = vim.fn.stdpath('state') .. '/cairn',
  -- Register the <leader>c* keymaps. Set false to define your own.
  keymaps = true,
  layout = {
    guide_width = 88, -- width of the left (chat) column
  },
}

--- Merge user opts over defaults and store as the active options.
---@param opts table|nil
---@return table
function M.merge(opts)
  M.options = vim.tbl_deep_extend('force', vim.deepcopy(M.defaults), opts or {})
  return M.options
end

--- The active options, merging defaults if setup() was never called.
---@return table
function M.get()
  if not M.options then
    return M.merge({})
  end
  return M.options
end

return M
