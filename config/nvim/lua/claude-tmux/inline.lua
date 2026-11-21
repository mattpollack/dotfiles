-- Single-shot inline code generation via `claude -p`.
--   normal mode: generate at cursor (replaces a blank line, else inserts below)
--   visual mode: rewrite the selected lines
local config = require('claude-tmux.config')

local M = {}
local ns = vim.api.nvim_create_namespace('claude-tmux-inline')
local jobs = {} ---@type table<integer, {buf:integer, mark:integer, proc:vim.SystemObj, timer:uv.uv_timer_t}>
local next_id = 0

local MARK = '<<<CLAUDE_INSERT_HERE>>>'
local SEL_START, SEL_END = '<<<CLAUDE_SELECTION_START>>>', '<<<CLAUDE_SELECTION_END>>>'

local SYSTEM = [[You are an inline code generation engine embedded in the Neovim editor.
You receive a source file containing markers and an instruction from the user.
Respond with ONLY the raw code to place at the marker (or to replace the marked selection).
Rules:
- No explanations, no prose, no markdown code fences.
- Never include the markers themselves.
- Never repeat code that is outside the marked region.
- Match the file's language, indentation (use the absolute indentation the code needs at that position), naming and style.
- Include leading/trailing blank lines when the surrounding code style calls for separation (e.g. between functions).
- If the instruction is a question or cannot be satisfied with code, answer in a comment in the file's language.]]

vim.api.nvim_set_hl(0, 'ClaudeTmuxPending', { default = true, link = 'DiffChange' })
vim.api.nvim_set_hl(0, 'ClaudeTmuxSpinner', { default = true, link = 'DiagnosticInfo' })
vim.api.nvim_set_hl(0, 'ClaudeTmuxInserted', { default = true, link = 'IncSearch' })

local function strip_fences(text)
  text = text:gsub('\r', '')
  local body = text:match('^%s*```[%w_+%-.]*\n(.-)\n```%s*$')
  if body then
    text = body
  end
  text = text:gsub('\n+$', '')
  return text
end

--- Build the prompt with markers around the target region.
local function build_prompt(buf, s, e, mode, instruction)
  local opts = config.options.inline
  local lines = vim.api.nvim_buf_get_lines(buf, 0, -1, false)
  local out = {}
  local from, to = 1, #lines
  if #lines > opts.max_file_lines then
    from = math.max(1, s - opts.context_lines)
    to = math.min(#lines, e + opts.context_lines)
  end
  for i = from, to do
    if mode == 'replace' and i == s then
      out[#out + 1] = SEL_START
    end
    if mode == 'blank' and i == s then
      out[#out + 1] = MARK
    else
      out[#out + 1] = lines[i]
    end
    if mode == 'replace' and i == e then
      out[#out + 1] = SEL_END
    end
    if mode == 'after' and i == s then
      out[#out + 1] = MARK
    end
  end

  local name = vim.api.nvim_buf_get_name(buf)
  local task = mode == 'replace'
      and string.format('Rewrite the code between %s and %s according to the instruction. Output the complete replacement for that region only.', SEL_START, SEL_END)
    or string.format('Write the code that should replace the %s line, according to the instruction.', MARK)
  return table.concat({
    string.format('File: %s', name ~= '' and vim.fn.fnamemodify(name, ':.') or '[unnamed]'),
    string.format('Language/filetype: %s', vim.bo[buf].filetype),
    from > 1 and string.format('(Showing lines %d-%d of %d)', from, to, #lines) or '',
    '',
    '<file>',
    table.concat(out, '\n'),
    '</file>',
    '',
    task,
    '',
    'Instruction: ' .. instruction,
  }, '\n')
end

local function finish(id)
  local job = jobs[id]
  if not job then
    return
  end
  jobs[id] = nil
  if job.timer and not job.timer:is_closing() then
    job.timer:stop()
    job.timer:close()
  end
  return job
end

local function apply(id, mode, result)
  local job = finish(id)
  if not job or not vim.api.nvim_buf_is_valid(job.buf) then
    return
  end
  local buf = job.buf
  local pos = vim.api.nvim_buf_get_extmark_by_id(buf, ns, job.mark, { details = true })
  pcall(vim.api.nvim_buf_del_extmark, buf, ns, job.mark)
  if not pos[1] then
    return
  end

  if result.code ~= 0 then
    local err = vim.trim((result.stderr ~= '' and result.stderr) or result.stdout or '')
    return vim.notify('Claude inline failed: ' .. err, vim.log.levels.ERROR)
  end
  local text = strip_fences(result.stdout or '')
  if text == '' then
    return vim.notify('Claude returned nothing', vim.log.levels.WARN)
  end
  local lines = vim.split(text, '\n', { plain = true })

  local srow = pos[1]
  local erow = pos[3].end_row or srow
  local start, stop
  if mode == 'after' then
    start, stop = srow + 1, srow + 1
  else -- replace / blank
    start, stop = srow, erow + 1
  end
  vim.api.nvim_buf_set_lines(buf, start, stop, false, lines)
  pcall(vim.hl.range, buf, ns, 'ClaudeTmuxInserted', { start, 0 }, { start + #lines - 1, -1 },
    { regtype = 'V', timeout = 700 })
end

---@param buf integer
---@param s integer 1-based first line
---@param e integer 1-based last line
---@param mode 'replace'|'blank'|'after'
---@param instruction string
function M.start(buf, s, e, mode, instruction)
  local opts = config.options.inline
  next_id = next_id + 1
  local id = next_id

  local prompt = build_prompt(buf, s, e, mode, instruction)
  local last_len = #(vim.api.nvim_buf_get_lines(buf, e - 1, e, false)[1] or '')
  local mark = vim.api.nvim_buf_set_extmark(buf, ns, s - 1, 0, {
    end_row = e - 1,
    end_col = last_len,
    hl_group = mode == 'replace' and 'ClaudeTmuxPending' or nil,
    hl_eol = mode == 'replace',
    strict = false,
  })

  local label = instruction:gsub('\n', ' ')
  if #label > 50 then
    label = label:sub(1, 47) .. '...'
  end
  local frame = 0
  local timer = vim.uv.new_timer()
  local function tick()
    if not jobs[id] or not vim.api.nvim_buf_is_valid(buf) then
      return
    end
    frame = frame % #opts.spinner + 1
    local p = vim.api.nvim_buf_get_extmark_by_id(buf, ns, mark, { details = true })
    if not p[1] then
      return
    end
    local d = p[3]
    vim.api.nvim_buf_set_extmark(buf, ns, p[1], p[2], {
      id = mark,
      end_row = d.end_row,
      end_col = d.end_col,
      hl_group = d.hl_group,
      hl_eol = d.hl_eol,
      virt_text = { { ' ' .. opts.spinner[frame] .. ' Claude: ' .. label, 'ClaudeTmuxSpinner' } },
      virt_text_pos = 'eol',
      strict = false,
    })
  end

  local cmd = {
    config.options.claude_cmd, '-p',
    '--model', opts.model,
    '--tools', '',
    '--strict-mcp-config', -- skip MCP servers: faster, and avoids registering this as a Claude pane
    '--no-session-persistence',
    '--system-prompt', SYSTEM,
    '--output-format', 'text',
  }
  vim.list_extend(cmd, opts.extra_args or {})

  local ok, proc = pcall(vim.system, cmd, { stdin = prompt, text = true, cwd = vim.fn.getcwd() }, function(res)
    vim.schedule(function()
      if jobs[id] then
        apply(id, mode, res)
      end
    end)
  end)
  if not ok then
    vim.api.nvim_buf_del_extmark(buf, ns, mark)
    timer:close()
    return vim.notify('claude-tmux: failed to run claude: ' .. tostring(proc), vim.log.levels.ERROR)
  end
  jobs[id] = { buf = buf, mark = mark, proc = proc, timer = timer }
  tick()
  timer:start(80, 80, vim.schedule_wrap(tick))
end

--- Prompt for an instruction and run.
---@param range {[1]:integer,[2]:integer}|nil 1-based inclusive line range (visual)
function M.prompt(range)
  local buf = vim.api.nvim_get_current_buf()
  local s, e, mode
  if range then
    s, e, mode = range[1], range[2], 'replace'
  else
    s = vim.api.nvim_win_get_cursor(0)[1]
    e = s
    local line = vim.api.nvim_get_current_line()
    mode = line:match('^%s*$') and 'blank' or 'after'
  end
  local title = mode == 'replace' and string.format('Claude: rewrite lines %d-%d', s, e) or 'Claude: generate'
  require('claude-tmux.ui').input(title, function(text)
    M.start(buf, s, e, mode, text)
  end)
end

--- Cancel pending requests (in `buf`, or all).
function M.cancel(buf)
  local n = 0
  for id, job in pairs(jobs) do
    if not buf or job.buf == buf then
      finish(id)
      pcall(function()
        job.proc:kill(15)
      end)
      pcall(vim.api.nvim_buf_del_extmark, job.buf, ns, job.mark)
      n = n + 1
    end
  end
  if n > 0 then
    vim.notify(string.format('Cancelled %d Claude request(s)', n))
  end
end

function M.pending()
  return vim.tbl_count(jobs)
end

return M
