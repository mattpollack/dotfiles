local parser = require('cairn.diff.parser')
local prompt = require('cairn.ai.prompt')

local SAMPLE = table.concat({
  'diff --git a/a.py b/a.py',
  '--- a/a.py',
  '+++ b/a.py',
  '@@ -1 +1 @@',
  '-x',
  '+y',
  '',
}, '\n')

describe('prompt thread influence', function()
  local files, threads
  before_each(function()
    files = parser.parse(SAMPLE)
    threads = {
      { kind = 'inline', path = 'a.py', line = 1, resolved = false, comments = { { author = 'rev', body = 'is this right?' } } },
      { kind = 'inline', path = 'a.py', line = 9, resolved = true, comments = { { author = 'rev', body = 'done' } } },
    }
  end)

  it('plan prompt lists unresolved threads and omits resolved ones', function()
    local p = prompt.build_plan({ kind = 'github', intent = 'i', threads = threads }, files, { max_stops = 8 })
    assert.is_truthy(p:find('Open review threads', 1, true))
    assert.is_truthy(p:find('is this right?', 1, true))
    assert.is_nil(p:find('done', 1, true)) -- resolved thread excluded
  end)

  it('summary prompt includes this stop\'s open threads', function()
    local p = prompt.build_summary('S', files[1].hunks, 'i', { threads = { threads[1] } })
    assert.is_truthy(p:find('Open threads in this stop', 1, true))
    assert.is_truthy(p:find('is this right?', 1, true))
  end)

  it('full prompt keeps brevity + thread guidance', function()
    local p = prompt.build({ kind = 'github', intent = 'i', threads = threads }, files, {})
    assert.is_truthy(p:find('FAST absorption', 1, true))
    assert.is_truthy(p:find('Open review threads', 1, true))
  end)

  it('chat prompt includes the stop diff, intent, and transcript', function()
    local stop = { title = 'The change', narration = 'why', hunk_ids = {} }
    local messages = {
      { role = 'user', text = 'is this safe?' },
      { role = 'assistant', text = 'mostly' },
      { role = 'user', text = 'what about nulls?' },
    }
    local p = prompt.build_chat(stop, files[1].hunks, 'PR intent here', messages)
    assert.is_truthy(p:find('PR intent here', 1, true))
    assert.is_truthy(p:find('The change', 1, true))
    assert.is_truthy(p:find('Reviewer: is this safe?', 1, true))
    assert.is_truthy(p:find('Reviewer: what about nulls?', 1, true))
    assert.is_truthy(p:find('You %(assistant%): mostly'))
  end)

  it('chat prompt budgets a huge hunk (head+tail elision) instead of dumping it', function()
    local lines = {}
    for i = 1, 400 do
      lines[i] = { kind = 'add', new_lnum = i, text = 'line ' .. i }
    end
    local big = { file_id = 'big.py', header = '@@ -0,0 +1,400 @@', lines = lines }
    local stop = { title = 'S', narration = 'n', hunk_ids = {} }
    local p = prompt.build_chat(stop, { big }, 'i', { { role = 'user', text = 'q' } }, {}, {})
    assert.is_truthy(p:find('elided', 1, true)) -- long hunk truncated
    -- head shown, deep-middle line dropped
    assert.is_truthy(p:find('line 1', 1, true))
    assert.is_nil(p:find('line 200', 1, true))
    assert.is_truthy(p:find('line 400', 1, true)) -- tail shown
  end)

  it('chat prompt lists existing threads for reading and reply targeting', function()
    local stop = { title = 'S', narration = 'n', hunk_ids = {} }
    local th = {
      { path = 'a.py', line = 1, resolved = false, comments = { { author = 'rev', body = 'is this safe?' }, { author = 'dev', body = 'yes' } } },
    }
    local p = prompt.build_chat(stop, files[1].hunks, 'i', { { role = 'user', text = 'q' } }, {}, th)
    assert.is_truthy(p:find('Existing review threads', 1, true))
    assert.is_truthy(p:find('Thread 1', 1, true))
    assert.is_truthy(p:find('rev: is this safe?', 1, true))
    assert.is_truthy(p:find('"type": "reply"', 1, true)) -- contract advertises the reply action
  end)

  it('distill prompt includes the diff and the conversation', function()
    local stop = { title = 'S', narration = 'n', hunk_ids = {} }
    local msgs = { { role = 'user', text = 'is null handled?' }, { role = 'assistant', text = 'no' } }
    local p = prompt.build_distill(stop, files[1].hunks, msgs)
    assert.is_truthy(p:find('review comment', 1, true))
    assert.is_truthy(p:find('Reviewer: is null handled?', 1, true))
    assert.is_truthy(p:find('Code %(this stop%)'))
  end)

  it('refine prompt carries the draft and target', function()
    local stop = { title = 'S', narration = 'n', hunk_ids = {} }
    local p = prompt.build_refine(stop, files[1].hunks, 'a.py:1', 'this seems wrong maybe?')
    assert.is_truthy(p:find('polish', 1, true))
    assert.is_truthy(p:find('a.py:1', 1, true))
    assert.is_truthy(p:find('this seems wrong maybe?', 1, true))
  end)
end)
