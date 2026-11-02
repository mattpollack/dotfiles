--- cairn/source/git.lua
--- Local git as a review source. Produces a RawDiff for:
---   mode = "branch"  -> merge-base(base_ref, HEAD)..HEAD  (default)
---   mode = "working" -> unstaged working-tree changes
---   mode = "staged"  -> staged (index) changes
---
--- RawDiff = { kind, text, repo_root, base_ref, head_ref, intent? }

local M = {}

--- Run git synchronously (local diffs are fast). Returns code, stdout, stderr.
---@param args string[]
---@param cwd string|nil
---@return integer, string, string
local function git(args, cwd)
  local cmd = { 'git' }
  vim.list_extend(cmd, args)
  local res = vim.system(cmd, { cwd = cwd, text = true }):wait()
  return res.code, res.stdout or '', res.stderr or ''
end

--- Repo root for the given (or current) directory, or nil if not a repo.
---@param cwd string|nil
---@return string|nil
local function repo_root(cwd)
  local code, out = git({ 'rev-parse', '--show-toplevel' }, cwd)
  if code ~= 0 then
    return nil
  end
  return vim.trim(out)
end

--- @param spec table { kind="git", mode?, base? }
--- @return table|nil raw, string|nil err
function M.resolve(spec)
  spec = spec or {}
  local cwd = spec.cwd or vim.fn.getcwd()
  local root = repo_root(cwd)
  if not root then
    return nil, 'not inside a git repository'
  end

  local mode = spec.mode or 'branch'
  local base_ref = spec.base or require('cairn.config').get().base_ref

  local diff_args = { 'diff', '--no-color', '-M', '-C' }
  local head_ref, intent

  if mode == 'working' then
    head_ref = 'WORKTREE'
  elseif mode == 'staged' then
    vim.list_extend(diff_args, { '--cached' })
    head_ref = 'INDEX'
  else -- branch
    local code, out = git({ 'merge-base', base_ref, 'HEAD' }, root)
    local base_sha
    if code == 0 then
      base_sha = vim.trim(out)
    else
      -- base_ref may be a bare local branch with no merge-base resolution;
      -- fall back to diffing against the ref directly.
      base_sha = base_ref
    end
    vim.list_extend(diff_args, { base_sha, 'HEAD' })
    head_ref = 'HEAD'
    base_ref = base_sha
    local lc, lout = git({ 'log', '--no-color', '--format=%s', base_sha .. '..HEAD' }, root)
    if lc == 0 and vim.trim(lout) ~= '' then
      intent = 'Commits in this change:\n' .. vim.trim(lout)
    end
  end

  local code, out, err = git(diff_args, root)
  if code ~= 0 then
    return nil, 'git diff failed: ' .. vim.trim(err)
  end

  -- Branch name (stable across new commits) for the resume-cache key.
  local bc, bout = git({ 'rev-parse', '--abbrev-ref', 'HEAD' }, root)
  local branch = bc == 0 and vim.trim(bout) or nil

  return {
    kind = 'git',
    text = out,
    repo_root = root,
    base_ref = base_ref,
    head_ref = head_ref,
    branch = branch,
    mode = mode,
    intent = intent,
  }
end

return M
