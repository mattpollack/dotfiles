--- cairn/ai/client.lua
--- Talk to Claude and hand back the model's text. Two backends:
---   * API  — POST the Anthropic Messages API directly (via curl). Much lower
---            latency than the CLI (no per-call process/scaffolding overhead).
---   * CLI  — `claude -p --output-format json` via plenary.job. Fallback when no
---            API key is available; reuses the user's Claude Code auth, no key.
--- Backend is chosen by config.backend ("auto" uses the API when a key is set).
--- Same signature/return for both so callers don't care which is used.

local M = {}

-- Aliases → full API model ids (the CLI accepts the aliases directly).
local API_MODELS = {
  sonnet = 'claude-sonnet-5',
  haiku = 'claude-haiku-4-5-20251001',
  opus = 'claude-opus-4-8',
  fable = 'claude-fable-5',
}

local function cfg()
  return require('cairn.config').get()
end

local function api_key()
  local name = cfg().api_key_env or 'CLAUDE_API_KEY'
  local k = vim.env[name]
  if k and k ~= '' then
    return k
  end
  return nil
end

-- ── API backend ─────────────────────────────────────────────────────────────

local function api_request(prompt, opts, key, on_done)
  local c = cfg()
  local finished = false
  local model = API_MODELS[opts.model] or opts.model or 'claude-sonnet-5'
  local body = vim.json.encode({
    model = model,
    max_tokens = opts.max_tokens or c.max_output_tokens or 8192,
    messages = { { role = 'user', content = prompt } },
  })
  local secs = math.max(5, math.floor((opts.timeout_ms or 120000) / 1000))
  -- The key rides in a header argument (this is the user's own machine); the
  -- prompt body goes in on stdin.
  local sys = vim.system({
    'curl', '-sS', '--max-time', tostring(secs),
    '-X', 'POST', c.api_url or 'https://api.anthropic.com/v1/messages',
    '-H', 'x-api-key: ' .. key,
    '-H', 'anthropic-version: 2023-06-01',
    '-H', 'content-type: application/json',
    '--data-binary', '@-',
  }, { stdin = body, text = true }, vim.schedule_wrap(function(res)
    if finished then
      return
    end
    finished = true
    if res.code == 28 then
      on_done(false, nil, 'timed out after ' .. tostring(opts.timeout_ms or 120000) .. 'ms')
      return
    end
    if res.code ~= 0 then
      on_done(false, nil, 'curl failed (' .. tostring(res.code) .. '): ' .. vim.trim(res.stderr or ''))
      return
    end
    local ok, data = pcall(vim.json.decode, res.stdout or '')
    if not ok or type(data) ~= 'table' then
      on_done(false, nil, 'bad API response')
      return
    end
    if data.type == 'error' or data.error then
      on_done(false, nil, (data.error and data.error.message) or 'API error')
      return
    end
    local txt = {}
    for _, block in ipairs(data.content or {}) do
      if block.type == 'text' and block.text then
        table.insert(txt, block.text)
      end
    end
    on_done(true, table.concat(txt, '\n'), nil)
  end))

  return {
    cancel = function()
      if finished then
        return
      end
      finished = true
      pcall(function()
        sys:kill(15)
      end)
    end,
  }
end

-- ── CLI backend ───────────────────────────────────────────────────────────

local function cli_request(prompt, opts, on_done)
  local ok, Job = pcall(require, 'plenary.job')
  if not ok then
    on_done(false, nil, 'plenary.nvim is required for the CLI backend')
    return { cancel = function() end }
  end

  local finished = false
  local timer = (vim.uv or vim.loop).new_timer()
  local function settle(success, result, err)
    if finished then
      return
    end
    finished = true
    if timer then
      timer:stop()
      timer:close()
    end
    on_done(success, result, err)
  end

  -- --strict-mcp-config loads NO MCP servers; otherwise this call would spin up
  -- the user's nvim MCP server and stall. Charting needs no tools.
  local args = { '-p', '--output-format', 'json', '--strict-mcp-config' }
  if opts.model and opts.model ~= '' then
    table.insert(args, '--model')
    table.insert(args, opts.model)
  end

  local job = Job:new({
    command = opts.claude_cmd or 'claude',
    args = args,
    cwd = opts.cwd,
    writer = prompt,
    enable_recording = true,
    on_exit = vim.schedule_wrap(function(j, code)
      if finished then
        return
      end
      if code ~= 0 then
        settle(false, nil, ('claude exited %s: %s'):format(tostring(code), table.concat(j:stderr_result() or {}, '\n')))
        return
      end
      local out = table.concat(j:result() or {}, '\n')
      local decoded, env = pcall(vim.json.decode, out)
      if decoded and type(env) == 'table' then
        if env.is_error then
          settle(false, nil, tostring(env.result or env.error or 'claude reported an error'))
          return
        end
        settle(true, env.result or out, nil)
      else
        settle(true, out, nil)
      end
    end),
  })

  local started = pcall(function()
    job:start()
  end)
  if not started then
    settle(false, nil, 'failed to spawn ' .. (opts.claude_cmd or 'claude'))
    return { cancel = function() end }
  end

  timer:start(opts.timeout_ms or 120000, 0, vim.schedule_wrap(function()
    if finished then
      return
    end
    pcall(function()
      job:shutdown()
    end)
    settle(false, nil, 'timed out after ' .. tostring(opts.timeout_ms or 120000) .. 'ms')
  end))

  return {
    cancel = function()
      if finished then
        return
      end
      finished = true
      if timer then
        timer:stop()
        timer:close()
      end
      pcall(function()
        job:shutdown()
      end)
    end,
  }
end

-- ── Dispatch ────────────────────────────────────────────────────────────────

--- The backend ("api"/"cli") and resolved model a request with `opts` would use.
---@param opts table|nil
---@return string backend, string model
function M.describe(opts)
  opts = opts or {}
  local backend = cfg().backend or 'auto'
  local use_api = backend == 'api' or (backend == 'auto' and api_key() ~= nil)
  if use_api then
    return 'api', API_MODELS[opts.model] or opts.model or 'claude-sonnet-5'
  end
  return 'cli', opts.model or 'default'
end

--- @param prompt string
--- @param opts table  { model, max_tokens?, cwd, timeout_ms, claude_cmd? }
--- @param on_done fun(ok: boolean, result_text: string|nil, err: string|nil)
--- @return table handle  { cancel = fun() }
function M.request(prompt, opts, on_done)
  opts = opts or {}
  local backend, model = M.describe(opts)
  local debug = cfg().debug
  local t0 = (vim.uv or vim.loop).hrtime()
  if debug then
    vim.schedule(function()
      vim.notify(('[cairn] → %s (%s), %d byte prompt'):format(backend, model, #prompt), vim.log.levels.INFO)
    end)
  end

  -- Wrap the callback to log backend + timing when debugging.
  local function done(ok, text, err)
    if debug then
      local secs = ((vim.uv or vim.loop).hrtime() - t0) / 1e9
      vim.schedule(function()
        vim.notify(
          ('[cairn] ← %s (%s) %s in %.1fs%s'):format(backend, model, ok and 'ok' or 'failed', secs, ok and '' or (' — ' .. tostring(err))),
          ok and vim.log.levels.INFO or vim.log.levels.WARN
        )
      end)
    end
    on_done(ok, text, err)
  end

  if backend == 'api' then
    local key = api_key()
    if not key then
      done(false, nil, 'backend=api but no API key (' .. (cfg().api_key_env or 'CLAUDE_API_KEY') .. ')')
      return { cancel = function() end }
    end
    return api_request(prompt, opts, key, done)
  end
  return cli_request(prompt, opts, done)
end

--- Is a working backend available (API key set, or the CLI on PATH)?
---@param cmd string|nil
---@return boolean
function M.available(cmd)
  local backend = cfg().backend or 'auto'
  if (backend == 'auto' or backend == 'api') and api_key() then
    return true
  end
  if backend == 'api' then
    return false
  end
  return vim.fn.executable(cmd or 'claude') == 1
end

return M
