--- cairn/persist.lua
--- Cache a review's derived + drafted state to disk so it can be resumed without
--- re-charting or losing comments. We persist only what's expensive or
--- user-authored (the charted stops incl. per-stop chat, drafted comments,
--- verdict/body, reviewed-progress, position) — never the raw diff, which is
--- re-derived on resume and reconciled against the cached state.

local M = {}

local function dir()
  local cfg = require('cairn.config').get()
  return cfg.cache_dir or (vim.fn.stdpath('state') .. '/cairn')
end

--- Stable identity for a review (survives new commits / rebased lines).
---@param raw table  RawDiff (+ .pr / .branch / .mode)
---@return string
function M.key(raw)
  if raw.pr then
    return ('gh:%s/%s#%s'):format(raw.pr.owner, raw.pr.repo, raw.pr.number)
  elseif raw.branch then
    return ('git:%s:%s:%s'):format(raw.repo_root or '?', raw.branch, raw.mode or 'branch')
  end
  return ('git:%s'):format(raw.repo_root or '?')
end

local function file_for(key)
  return dir() .. '/' .. vim.fn.sha256(key) .. '.json'
end

--- A hash of the current set of hunk ids — changes when the diff changes.
---@param files table[]
---@return string
function M.fingerprint(files)
  local ids = {}
  for _, f in ipairs(files) do
    for _, h in ipairs(f.hunks) do
      ids[#ids + 1] = h.id
    end
  end
  table.sort(ids)
  return vim.fn.sha256(table.concat(ids, '\n'))
end

--- Persist the live session (best-effort; silent on failure).
---@param session table  needs session.persist_key set
function M.save(session)
  local cfg = require('cairn.config').get()
  if not cfg.persist or not session or not session.persist_key then
    return
  end
  local stops = {}
  for _, st in ipairs(session.journey and session.journey.stops or {}) do
    if not st.overview then -- the overview is rebuilt from the fresh diff
      stops[#stops + 1] = st
    end
  end
  local data = {
    version = 1,
    key = session.persist_key,
    fingerprint = session.fingerprint,
    stops = stops,
    pending = session.pending,
    review_event = session.review_event,
    review_body = session.review_body,
    reviewed = session.reviewed,
    stop_idx = session.stop_idx,
    saved_at = os.time(),
  }
  local ok, encoded = pcall(vim.json.encode, data)
  if not ok then
    return
  end
  pcall(vim.fn.mkdir, dir(), 'p')
  local fd = io.open(file_for(session.persist_key), 'w')
  if fd then
    fd:write(encoded)
    fd:close()
  end
end

--- Load cached state for a review, or nil.
---@param raw table
---@return table|nil
function M.load(raw)
  local cfg = require('cairn.config').get()
  if not cfg.persist then
    return nil
  end
  local fd = io.open(file_for(M.key(raw)), 'r')
  if not fd then
    return nil
  end
  local txt = fd:read('*a')
  fd:close()
  local ok, obj = pcall(vim.json.decode, txt, { luanil = { object = true, array = true } })
  if ok and type(obj) == 'table' and obj.version == 1 then
    return obj
  end
  return nil
end

--- Delete the cache for a review.
---@param raw table
function M.forget(raw)
  os.remove(file_for(M.key(raw)))
end

return M
