local parser = require('cairn.diff.parser')
local journey = require('cairn.journey')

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
  '',
}, '\n')

describe('journey', function()
  local files
  before_each(function()
    files = parser.parse(SAMPLE)
  end)

  it('fallback places every hunk in exactly one stop', function()
    local j = journey.fallback(files)
    assert.equals('fallback', j.source)
    local seen = {}
    for _, s in ipairs(j.stops) do
      for _, id in ipairs(s.hunk_ids) do
        assert.is_nil(seen[id])
        seen[id] = true
      end
    end
    for id in pairs(journey.index_hunks(files)) do
      assert.is_true(seen[id])
    end
  end)

  it('from_ai keeps known ids and sweeps orphans into a Remaining stop', function()
    local cleaned = {
      title = 'T',
      summary = 'S',
      stops = { { title = 'first', narration = 'n', what_to_look_for = {}, hunk_ids = { 'src/a.py:1' }, context = {} } },
    }
    local j = journey.from_ai(cleaned, files)
    assert.equals('ai', j.source)
    assert.equals('Remaining changes', j.stops[#j.stops].title)
    assert.is_true(vim.tbl_contains(j.stops[#j.stops].hunk_ids, 'src/b.py:1'))
  end)

  it('from_ai drops unknown ids', function()
    local cleaned = {
      title = 'T',
      summary = 'S',
      stops = { { hunk_ids = { 'src/a.py:1', 'ghost:99' }, what_to_look_for = {}, context = {} } },
    }
    local j = journey.from_ai(cleaned, files)
    assert.equals(1, #j.stops[1].hunk_ids)
    assert.equals('src/a.py:1', j.stops[1].hunk_ids[1])
  end)

  it('from_ai returns nil when no id resolves (signals fallback)', function()
    local cleaned = { title = '', summary = '', stops = { { hunk_ids = { 'ghost:1' } } } }
    assert.is_nil(journey.from_ai(cleaned, files))
  end)
end)
