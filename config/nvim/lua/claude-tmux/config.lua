local M = {}

M.defaults = {
  -- Executable used for inline completion (`claude -p`).
  claude_cmd = 'claude',
  -- Reload buffers changed on disk (e.g. by Claude's Edit tool).
  auto_reload = true,
  reload_interval_ms = 1000,
  inline = {
    model = 'sonnet',
    -- Files up to this many lines are sent whole; larger files are windowed.
    max_file_lines = 1500,
    context_lines = 250,
    -- Extra args appended to the `claude -p` invocation.
    extra_args = {},
    spinner = { '⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏' },
  },
  send = {
    -- Delay between pasting text and pressing Enter in the Claude pane.
    submit_delay_ms = 200,
  },
  ui = {
    border = 'rounded',
    width = 0.8,
    height = 0.8,
  },
  -- Set any to false to disable. Set the table to false to disable all.
  keymaps = {
    inline = '<leader>ci', -- n: generate at cursor, x: rewrite selection
    ask = '<leader>ca', -- n/x: ask Claude about file/selection
    send = '<leader>cs', -- n/x: paste @file reference into Claude and focus it
    focus = '<leader>cf', -- jump to the Claude pane
    cancel = '<leader>cx', -- cancel pending inline requests in buffer
  },
}

M.options = vim.deepcopy(M.defaults)

function M.set(opts)
  M.options = vim.tbl_deep_extend('force', vim.deepcopy(M.defaults), opts or {})
end

return M
