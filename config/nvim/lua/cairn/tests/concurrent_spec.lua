local parser = require('cairn.diff.parser')
local journey = require('cairn.journey')
local schema = require('cairn.ai.schema')

local SAMPLE = table.concat({
  'diff --git a/src/a.py b/src/a.py',
  'new file mode 100644',
  '--- /dev/null',
  '+++ b/src/a.py',
  '@@ -0,0 +1,1 @@',
  '+x = 1',
  'diff --git a/src/b.py b/src/b.py',
  '--- a/src/b.py',
  '+++ b/src/b.py',
  '@@ -1 +1 @@',
  '-old',
  '+new',
  'diff --git a/c.py b/c.py',
  '--- a/c.py',
  '+++ b/c.py',
  '@@ -1 +1 @@',
  '-p',
  '+q',
  '',
}, '\n')

describe('two-phase (large diff)', function()
  local files
  before_each(function()
    files = parser.parse(SAMPLE)
  end)

  it('parse_plan reads file-referencing stops', function()
    local p = schema.parse_plan('{"title":"T","summary":"S","stops":[{"title":"core","narration":"n","files":["src/a.py","src/b.py"]}]}')
    assert.equals('T', p.title)
    assert.equals(2, #p.stops[1].files)
    assert.equals('src/a.py', p.stops[1].files[1])
  end)

  it('from_plan expands file references to hunks and keeps the invariant', function()
    local p = {
      title = 'T',
      summary = 'S',
      stops = { { title = 'core', narration = 'n', files = { 'src/a.py', 'src/b.py' }, hunk_ids = {} } },
    }
    local j = journey.from_plan(p, files)
    assert.equals('ai', j.source)
    -- stop 1 got a.py + b.py hunks; c.py is swept into Remaining
    assert.is_true(vim.tbl_contains(j.stops[1].hunk_ids, 'src/a.py:1'))
    assert.is_true(vim.tbl_contains(j.stops[1].hunk_ids, 'src/b.py:1'))
    assert.equals('pending', j.stops[1].status)
    assert.equals('Remaining changes', j.stops[#j.stops].title)
    assert.is_true(vim.tbl_contains(j.stops[#j.stops].hunk_ids, 'c.py:1'))
    -- every hunk placed exactly once
    local seen = {}
    for _, st in ipairs(j.stops) do
      for _, id in ipairs(st.hunk_ids) do
        assert.is_nil(seen[id])
        seen[id] = true
      end
    end
    for id in pairs(journey.index_hunks(files)) do
      assert.is_true(seen[id])
    end
  end)

  it('parse_summary + apply_summary patch a stop and mark it done', function()
    local p = { title = '', summary = '', stops = { { files = { 'src/a.py' } } } }
    local j = journey.from_plan(p, files)
    local stop = j.stops[1]
    assert.equals('pending', stop.status)
    local sum = schema.parse_summary('{"narration":"why","what_to_look_for":["a","b"],"context":[{"label":"c"}]}')
    journey.apply_summary(stop, sum)
    assert.equals('why', stop.narration)
    assert.equals(2, #stop.what_to_look)
    assert.equals(1, #stop.context)
    assert.equals('done', stop.status)
  end)
end)
