local gh = require('cairn.source.github')

describe('github review payload', function()
  it('includes only comment-type pendings, with path/line/side/body', function()
    local pending = {
      { type = 'comment', path = 'a.py', line = 10, side = 'RIGHT', body = 'x' },
      { type = 'reply', thread_id = 'T', body = 'y' },
      { type = 'comment', path = 'b.py', line = 3, side = 'LEFT', body = 'z' },
    }
    local p = gh.build_review_payload(pending, 'APPROVE', 'lgtm')
    assert.equals('APPROVE', p.event)
    assert.equals('lgtm', p.body)
    assert.equals(2, #p.comments)
    assert.equals('a.py', p.comments[1].path)
    assert.equals('RIGHT', p.comments[1].side)
    assert.equals(3, p.comments[2].line)
  end)

  it('carries a multi-line range (start_line/start_side) into the payload', function()
    local pending = {
      { type = 'comment', path = 'a.py', line = 20, side = 'RIGHT', start_line = 15, start_side = 'RIGHT', body = 'range' },
      -- start_line == line should NOT emit range fields
      { type = 'comment', path = 'b.py', line = 5, side = 'RIGHT', start_line = 5, body = 'single' },
    }
    local p = gh.build_review_payload(pending, 'COMMENT', nil)
    assert.equals(15, p.comments[1].start_line)
    assert.equals('RIGHT', p.comments[1].start_side)
    assert.is_nil(p.comments[2].start_line)
  end)

  it('handles an empty pending list (event-only review)', function()
    local p = gh.build_review_payload({}, 'COMMENT', nil)
    assert.equals('COMMENT', p.event)
    assert.equals('', p.body)
    assert.equals(0, #p.comments)
  end)
end)
