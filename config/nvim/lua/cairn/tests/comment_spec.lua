local comment = require('cairn.ui.comment')

describe('compose buffer', function()
  it('prefills the editable body and submits it (dropping header lines)', function()
    local captured
    comment.compose({ title = 't', header = { 'ctx line' }, body = 'AI draft here' }, function(b)
      captured = b
    end)
    local buf = vim.api.nvim_get_current_buf()
    local content = table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), '\n')
    assert.is_truthy(content:find('> ctx line', 1, true)) -- header quoted
    assert.is_truthy(content:find('AI draft here', 1, true)) -- body prefilled

    -- Invoke the <C-s> submit mapping; body excludes the quoted header.
    local submit
    for _, mp in ipairs(vim.api.nvim_buf_get_keymap(buf, 'n')) do
      if mp.lhs == '<C-S>' or mp.lhs == '<C-s>' then
        submit = mp.callback
      end
    end
    assert.is_function(submit)
    submit()
    assert.equals('AI draft here', captured)
  end)

  it('invokes on_assist with the current body and replaces it', function()
    local seen
    comment.compose({ title = 't', body = 'rough draft', on_assist = function(text, replace)
      seen = text
      replace('polished draft')
    end }, function() end)
    local buf = vim.api.nvim_get_current_buf()
    -- trigger the <C-a> mapping's callback directly
    local maps = vim.api.nvim_buf_get_keymap(buf, 'n')
    local assist
    for _, mp in ipairs(maps) do
      if mp.lhs == '<C-A>' or mp.lhs == '<C-a>' then
        assist = mp.callback
      end
    end
    assert.is_function(assist)
    assist()
    assert.equals('rough draft', seen)
    local content = table.concat(vim.api.nvim_buf_get_lines(buf, 0, -1, false), '\n')
    assert.is_truthy(content:find('polished draft', 1, true))
  end)
end)
