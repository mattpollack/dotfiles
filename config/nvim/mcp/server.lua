-- MCP (stdio) server bridging Claude Code -> Neovim.
--
-- Run by Claude Code as:  nvim --clean -l /path/to/claude-tmux.nvim/mcp/server.lua
--
-- * Registers the Claude Code pane in the shared registry so Neovim can find
--   (and paste into) it.
-- * Finds the Neovim instance in the same tmux session and forwards tool calls
--   to it over msgpack-RPC.

local root = vim.fs.dirname(vim.fs.dirname(vim.fn.fnamemodify(arg[0], ':p')))
vim.opt.rtp:prepend(root)

local registry = require('claude-tmux.registry')
local tmux = require('claude-tmux.tmux')

local VERSION = '0.1.0'
local cwd = vim.uv.cwd()
local self_pid = vim.uv.os_getpid()
local claude_pid = vim.uv.os_getppid()

local function log(msg)
  io.stderr:write('[claude-tmux] ' .. msg .. '\n')
end

---------------------------------------------------------------------------
-- tmux discovery / registration
---------------------------------------------------------------------------
local me = { pane = tmux.current_pane() }
if me.pane then
  local info = tmux.pane_info(me.pane)
  if info then
    me.session, me.window = info.session, info.window
  end
  registry.write('claude', self_pid, {
    claude_pid = claude_pid,
    pane = me.pane,
    session = me.session,
    window = me.window,
    cwd = cwd,
    started_at = os.time(),
  })
end

local function cleanup()
  registry.remove('claude', self_pid)
end

---------------------------------------------------------------------------
-- Neovim connection
---------------------------------------------------------------------------
local channels = {}

local function candidates()
  if vim.env.CLAUDE_TMUX_NVIM and vim.env.CLAUDE_TMUX_NVIM ~= '' then
    return { { server = vim.env.CLAUDE_TMUX_NVIM } }
  end
  local all = registry.list('nvim')
  local list = {}
  for _, n in ipairs(all) do
    if me.session and n.session == me.session then
      list[#list + 1] = n
    end
  end
  if #list == 0 then
    -- Not in tmux (or no nvim in this session): fall back to cwd match.
    for _, n in ipairs(all) do
      if n.cwd == cwd then
        list[#list + 1] = n
      end
    end
  end
  table.sort(list, function(a, b)
    local aw, bw = a.window == me.window, b.window == me.window
    if aw ~= bw then
      return aw
    end
    return (a.focused_at or 0) > (b.focused_at or 0)
  end)
  return list
end

local function connect(server)
  if channels[server] then
    return channels[server]
  end
  local ok, ch = pcall(vim.fn.sockconnect, 'pipe', server, { rpc = true })
  if ok and ch and ch > 0 then
    channels[server] = ch
    return ch
  end
end

local function call_nvim(name, args)
  local list = candidates()
  if #list == 0 then
    return nil,
      'No Neovim instance with claude-tmux found in this tmux session. '
        .. 'Ask the user to open Neovim (with the claude-tmux plugin loaded) in this tmux session.'
  end
  local last_err
  for _, n in ipairs(list) do
    local ch = connect(n.server)
    if ch then
      local ok, res = pcall(vim.rpcrequest, ch, 'nvim_exec_lua',
        'return require("claude-tmux.remote").call(...)', { name, args })
      if ok and type(res) == 'table' then
        if res.ok then
          return res.result
        end
        return nil, res.error
      end
      channels[n.server] = nil
      last_err = tostring(res)
    end
  end
  return nil, 'Failed to reach Neovim: ' .. tostring(last_err)
end

---------------------------------------------------------------------------
-- Tools
---------------------------------------------------------------------------
local E = vim.empty_dict

local function schema(props, required)
  return { type = 'object', properties = props or E(), required = required }
end

local LAYOUT = {
  type = 'string',
  enum = { 'float', 'split', 'vsplit', 'tab' },
  description = 'Where to display it. Default: float.',
}
local FOCUS = {
  type = 'boolean',
  description = "Move the user's keyboard focus to the Neovim pane. Only set when the user should interact "
    .. 'with Neovim right away; leave false when just showing them something while the conversation continues.',
}

local tools = {
  {
    name = 'open_file',
    description = "Open a file in the user's Neovim editor, optionally jumping to and briefly highlighting a "
      .. 'line range. Use it to show the user code you are discussing or have just changed.',
    inputSchema = schema({
      path = { type = 'string', description = 'File path (absolute, or relative to your working directory).' },
      line = { type = 'integer', description = '1-based line to jump to.' },
      end_line = { type = 'integer', description = 'Last line of the range to highlight.' },
      column = { type = 'integer', description = '1-based column.' },
      focus = FOCUS,
    }, { 'path' }),
  },
  {
    name = 'get_editor_state',
    description = "Get what the user is looking at in Neovim: current file, cursor, visible lines, current or "
      .. "last visual selection (with text), and open buffers. Use it when the user says 'this', 'here', "
      .. "'the selected code', 'this function', etc.",
    inputSchema = schema(),
  },
  {
    name = 'get_buffer',
    description = 'Read buffer contents from Neovim, including unsaved changes. Defaults to the current buffer.',
    inputSchema = schema({
      path = { type = 'string' },
      start_line = { type = 'integer' },
      end_line = { type = 'integer' },
    }),
  },
  {
    name = 'get_diagnostics',
    description = 'Get LSP/linter diagnostics from Neovim for one file, or all open buffers when path is omitted.',
    inputSchema = schema({ path = { type = 'string' } }),
  },
  {
    name = 'show',
    description = 'Display content in a Neovim window (scratch buffer, q to close). Good for diagrams, ASCII '
      .. 'charts, tables, plans, summaries, or generated code the user should review. Markdown is rendered with '
      .. 'conceal; set filetype for syntax highlighting.',
    inputSchema = schema({
      content = { type = 'string' },
      title = { type = 'string' },
      filetype = { type = 'string', description = 'Default: markdown.' },
      layout = LAYOUT,
      focus = FOCUS,
    }, { 'content' }),
  },
  {
    name = 'run_tui',
    description = 'Run a terminal program inside a Neovim terminal window (float by default), e.g. lazygit, '
      .. "'git log --graph --oneline', htop, a test watcher, or any CLI that draws a TUI or chart. The command "
      .. 'runs through the shell. Output is not returned to you.',
    inputSchema = schema({
      command = { type = 'string' },
      title = { type = 'string' },
      cwd = { type = 'string', description = 'Default: your working directory.' },
      layout = LAYOUT,
      close_on_exit = { type = 'boolean', description = 'Close the window when the program exits successfully.' },
      focus = { type = 'boolean', description = 'Move keyboard focus to Neovim. Default: true (TUIs are interactive).' },
    }, { 'command' }),
  },
  {
    name = 'notify',
    description = "Show a short notification in Neovim.",
    inputSchema = schema({
      message = { type = 'string' },
      level = { type = 'string', enum = { 'info', 'warn', 'error' } },
    }, { 'message' }),
  },
  {
    name = 'exec',
    description = "Run an Ex command in the user's Neovim and return its output (e.g. 'checktime', "
      .. "'DiffviewOpen', 'Git blame', 'vsplit foo.lua'). Prefer the dedicated tools when they fit.",
    inputSchema = schema({ command = { type = 'string' } }, { 'command' }),
  },
}

local INSTRUCTIONS = [[
These tools control the user's Neovim editor running next to you in the same tmux session.
- When the user refers to "this", "here", "the selection", or "this function", call get_editor_state first.
- After editing files, use open_file to show the user the changed region when it helps them review.
- Use show to display diagrams, ASCII charts, tables, or long explanations in the editor instead of the chat.
- Use run_tui for interactive or visual terminal programs (lazygit, git log --graph, test watchers).
- Do not steal focus (focus=true) unless the user needs to interact with Neovim right away.]]

local function abs(p)
  if not p or p == '' then
    return p
  end
  p = vim.fs.normalize(p)
  if p:sub(1, 1) ~= '/' then
    p = vim.fs.joinpath(cwd, p)
  end
  return p
end

local function call_tool(name, args)
  args = args or {}
  if args.path then
    args.path = abs(args.path)
  end
  if name == 'run_tui' then
    args.cwd = abs(args.cwd) or cwd
  end
  local res, err = call_nvim(name, args)
  if err then
    return { content = { { type = 'text', text = err } }, isError = true }
  end
  local text = type(res) == 'string' and res or vim.json.encode(res)
  return { content = { { type = 'text', text = text } } }
end

---------------------------------------------------------------------------
-- JSON-RPC over stdio
---------------------------------------------------------------------------
local function send(msg)
  msg.jsonrpc = '2.0'
  io.stdout:write(vim.json.encode(msg), '\n')
  io.stdout:flush()
end

local function handle(msg)
  local method, id = msg.method, msg.id
  if method == 'initialize' then
    return {
      protocolVersion = (msg.params or {}).protocolVersion or '2025-06-18',
      capabilities = { tools = E() },
      serverInfo = { name = 'claude-tmux-nvim', version = VERSION },
      instructions = INSTRUCTIONS,
    }
  elseif method == 'ping' then
    return E()
  elseif method == 'tools/list' then
    return { tools = tools }
  elseif method == 'tools/call' then
    local p = msg.params or {}
    return call_tool(p.name, p.arguments)
  elseif id ~= nil then
    error({ code = -32601, message = 'Method not found: ' .. tostring(method) })
  end
end

while true do
  local line = io.read('l')
  if not line then
    break
  end
  if line ~= '' then
    local ok, msg = pcall(vim.json.decode, line, { luanil = { object = true, array = true } })
    if ok and type(msg) == 'table' then
      local hok, res = pcall(handle, msg)
      if msg.id ~= nil then
        if hok then
          if res ~= nil then
            send({ id = msg.id, result = res })
          end
        else
          local e = type(res) == 'table' and res or { code = -32603, message = tostring(res) }
          send({ id = msg.id, error = e })
        end
      end
    else
      log('bad message: ' .. line)
    end
  end
end

cleanup()
