# claude-tmux.nvim

Two-way bridge between Neovim and Claude Code running side by side in tmux.

- **Neovim → Claude**: send `@file#L10-20` references and questions to the Claude Code pane in your tmux session.
- **Claude → Neovim**: an MCP server (pure Lua, run by `nvim -l`, no dependencies) lets Claude open files, read your cursor/selection/unsaved buffers/diagnostics, show content in floats, and run TUIs in Neovim terminals.
- **Inline generation**: one-shot prompt → spinner → code injected at the cursor (or replacing a selection), via `claude -p`.

## Install

Lives in this nvim config: `lua/claude-tmux/` (plugin) and `mcp/server.lua` (MCP server).

```lua
require('claude-tmux').setup()
```

Register the MCP server once, then restart Claude Code:

```vim
:ClaudeInstallMcp          " = claude mcp add --scope user nvim -- nvim --clean -l ~/.config/nvim/mcp/server.lua
```

## How it connects

```
 tmux session
 ┌──────────────────────┐  paste-buffer (bracketed)   ┌───────────────────────┐
 │ Neovim               │ ──────────────────────────► │ Claude Code           │
 │  claude-tmux plugin  │                             │                       │
 │  (registers server)  │ ◄── msgpack-RPC ── nvim -l mcp/server.lua (stdio) ◄─┘
 └──────────────────────┘
```

Both sides write a small registry file to `stdpath('state')/claude-tmux/`
(`nvim-<pid>.json`, `claude-<pid>.json`) containing their tmux pane/session. The
MCP server picks the Neovim in the same tmux session (same window first, then most
recently focused); Neovim picks the Claude pane in the same session (registered via
MCP, or detected by process name). Set `CLAUDE_TMUX_NVIM=<servername>` in Claude's
environment to force a specific Neovim.

## Commands & default keymaps

| Keys          | Command                 | What it does |
|---------------|-------------------------|--------------|
| `<leader>ci`  | `:ClaudeInline`         | n: generate code at cursor (replaces a blank line, else inserts below). x / range: rewrite selected lines. |
| `<leader>cx`  | `:ClaudeInlineCancel[!]`| Cancel pending inline requests (buffer, `!` = all). |
| `<leader>ca`  | `:ClaudeAsk [msg]`      | Ask Claude about the file / selection (sends `@ref msg` and submits). |
| `<leader>cs`  | `:ClaudeSend [msg]`     | Paste `@ref` into Claude and focus it (submits if `msg` given). |
| `<leader>cf`  | `:ClaudeFocus`          | Jump to the Claude pane. |
|               | `:ClaudeTarget`         | Choose the Claude pane when there are several. |
|               | `:ClaudeStatus`         | Show connection status. |
|               | `:ClaudeInstallMcp [scope]` | Register the MCP server (`user`/`project`/`local`). |

Buffers with unsaved changes are sent inline as a code block instead of an `@` reference,
since Claude would otherwise read the stale file from disk.

Inline prompt: `<CR>` submits, `<Esc>` (normal mode) / `<C-c>` cancels.

## MCP tools exposed to Claude

| Tool | Purpose |
|------|---------|
| `open_file` | Open a file, jump to and highlight a line range |
| `get_editor_state` | Current file, cursor, visible range, visual selection text, open buffers |
| `get_buffer` | Buffer contents including unsaved edits |
| `get_diagnostics` | LSP diagnostics for a file or all buffers |
| `show` | Markdown/text/ASCII visuals in a float, split or tab |
| `run_tui` | Run any terminal program (lazygit, `git log --graph`, htop…) in a Neovim terminal |
| `notify` | `vim.notify` |
| `exec` | Run an Ex command and return its output |

The tools never steal tmux focus unless `focus=true` (default for `run_tui`), but will switch
tmux windows if Neovim isn't currently visible.

## Options

```lua
require('claude-tmux').setup({
  claude_cmd = 'claude',
  auto_reload = true,            -- :checktime so Claude's edits show up live
  reload_interval_ms = 1000,
  inline = {
    model = 'sonnet',            -- any `claude --model` value
    max_file_lines = 1500,       -- send whole file up to this size, else a window
    context_lines = 250,
    extra_args = {},             -- appended to `claude -p ...`
  },
  send = { submit_delay_ms = 200 },
  ui = { border = 'rounded', width = 0.8, height = 0.8 },
  keymaps = { inline = '<leader>ci', ask = '<leader>ca', send = '<leader>cs',
              focus = '<leader>cf', cancel = '<leader>cx' }, -- false to disable
})
```

Highlights: `ClaudeTmuxPending`, `ClaudeTmuxSpinner`, `ClaudeTmuxInserted`.
