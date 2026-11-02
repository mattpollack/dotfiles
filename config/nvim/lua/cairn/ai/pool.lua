--- cairn/ai/pool.lua
--- A tiny bounded-concurrency runner over async work. Used to fan out per-stop
--- summary calls without spawning one `claude` process per stop at once.
---
--- A task is a function `run(finish)` that kicks off async work and returns a
--- cancelable handle (`{ cancel = fun() }`); it must call `finish()` exactly
--- once when the work settles. The pool keeps at most `limit` tasks active.

local M = {}

--- @param limit integer max concurrent tasks
--- @return table pool
function M.new(limit)
  return { limit = math.max(1, limit or 4), active = 0, queue = {}, handles = {}, cancelled = false }
end

local function pump(pool)
  while not pool.cancelled and pool.active < pool.limit and #pool.queue > 0 do
    local run = table.remove(pool.queue, 1)
    pool.active = pool.active + 1
    local id = {}
    local settled = false
    local function finish()
      if settled then
        return
      end
      settled = true
      pool.active = pool.active - 1
      pool.handles[id] = nil
      pump(pool)
    end
    local ok, handle = pcall(run, finish)
    if not ok then
      finish()
    else
      pool.handles[id] = handle
    end
  end
end

--- Enqueue a task. No-op if the pool was cancelled.
--- @param pool table
--- @param run fun(finish: fun()): table|nil
function M.submit(pool, run)
  if pool.cancelled then
    return
  end
  table.insert(pool.queue, run)
  pump(pool)
end

--- Cancel everything: drop the queue and cancel in-flight handles.
--- @param pool table
function M.cancel(pool)
  if not pool then
    return
  end
  pool.cancelled = true
  pool.queue = {}
  for id, h in pairs(pool.handles) do
    if h and h.cancel then
      pcall(h.cancel)
    end
    pool.handles[id] = nil
  end
end

return M
