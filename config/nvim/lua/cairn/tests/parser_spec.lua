local parser = require('cairn.diff.parser')

local function index(files)
  local by = {}
  for _, f in ipairs(files) do
    by[f.id] = f
  end
  return by
end

describe('diff parser', function()
  it('parses an added file with a stable new-side id', function()
    local files = parser.parse(table.concat({
      'diff --git a/src/retry.py b/src/retry.py',
      'new file mode 100644',
      '--- /dev/null',
      '+++ b/src/retry.py',
      '@@ -0,0 +1,2 @@',
      '+def f():',
      '+    return 1',
      '',
    }, '\n'))
    assert.equals(1, #files)
    local f = files[1]
    assert.equals('added', f.status)
    assert.equals('python', f.language)
    assert.equals(1, #f.hunks)
    assert.equals('src/retry.py:1', f.hunks[1].id)
  end)

  it('tracks old/new line numbers through a hunk', function()
    local files = parser.parse(table.concat({
      'diff --git a/w.py b/w.py',
      '--- a/w.py',
      '+++ b/w.py',
      '@@ -85,4 +85,4 @@ def run(job):',
      ' def run(job):',
      '     setup()',
      '-    result = fn()',
      '+    result = with_retry(fn)',
      '',
    }, '\n'))
    local h = files[1].hunks[1]
    assert.equals('def run(job):', h.section)
    local add, del
    for _, l in ipairs(h.lines) do
      if l.kind == 'add' then
        add = l
      elseif l.kind == 'del' then
        del = l
      end
    end
    assert.equals(87, add.new_lnum)
    assert.equals(87, del.old_lnum)
  end)

  it('handles renames, binaries, and count-omitted hunks', function()
    local by = index(parser.parse(table.concat({
      'diff --git a/old.txt b/new.txt',
      'similarity index 100%',
      'rename from old.txt',
      'rename to new.txt',
      'diff --git a/logo.png b/logo.png',
      'Binary files a/logo.png and b/logo.png differ',
      'diff --git a/one.txt b/one.txt',
      '--- a/one.txt',
      '+++ b/one.txt',
      '@@ -1 +1 @@',
      '-old',
      '+new',
      '',
    }, '\n')))
    assert.equals('renamed', by['new.txt'].status)
    assert.equals('old.txt', by['new.txt'].old_path)
    assert.is_true(by['logo.png'].is_binary)
    assert.equals(0, #by['logo.png'].hunks)
    local h = by['one.txt'].hunks[1]
    assert.equals(1, h.old_count)
    assert.equals(1, h.new_count)
  end)

  it('disambiguates duplicate hunk ids within a file', function()
    -- Two hunks that would derive the same base id get a #k suffix.
    local files = parser.parse(table.concat({
      'diff --git a/x.txt b/x.txt',
      '--- a/x.txt',
      '+++ b/x.txt',
      '@@ -1,0 +1,1 @@',
      '+a',
      '@@ -1,0 +1,1 @@',
      '+b',
      '',
    }, '\n'))
    assert.equals('x.txt:1', files[1].hunks[1].id)
    assert.equals('x.txt:1#2', files[1].hunks[2].id)
  end)

  it('tolerates CRLF line endings', function()
    local files = parser.parse(
      'diff --git a/c.txt b/c.txt\r\n--- a/c.txt\r\n+++ b/c.txt\r\n@@ -1 +1 @@\r\n-x\r\n+y\r\n'
    )
    assert.equals('y', files[1].hunks[1].lines[2].text)
  end)
end)
