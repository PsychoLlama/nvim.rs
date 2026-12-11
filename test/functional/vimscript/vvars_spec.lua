local t = require('test.testutil')
local describe, it, before_each = t.describe, t.it, t.before_each
local pcall_err = t.pcall_err
local n = require('test.functional.testnvim')()

local clear, eval, eq = n.clear, n.eval, t.eq
local command = n.command

describe('v:event', function()
  before_each(clear)
  it('is empty before any autocommand', function()
    eq({}, eval('v:event'))
  end)

  it('is immutable', function()
    eq(false, pcall(command, 'let v:event = {}'))
    eq(false, pcall(command, 'let v:event.mykey = {}'))
  end)
end)

describe('v:argf', function()
  it('is read-only', function()
    n.clear()
    t.matches('E46', t.pcall_err(command, "let v:argf = ['foo']"))
  end)

  it('gets file args, ignores :argadd, handles "--"', function()
    local file1, file2, file3 = 'Xargf_sep1', 'Xargf_sep2', 'Xargf_sep3'

    n.clear {
      args_rm = { '--cmd', '-c' },
      args = {
        '--clean',
        '--cmd',
        'argadd extrafile.txt', -- :argadd should not affect v:argf.
        file1,
        file2,
        '-c',
        'let a = 1 + 3',
        '--',
        file3,
      },
    }

    local abs1 = n.fn.fnamemodify(file1, ':p')
    local abs2 = n.fn.fnamemodify(file2, ':p')
    local abs3 = n.fn.fnamemodify(file3, ':p')

    eq({ abs1, abs2, abs3 }, n.eval('v:argf'))
  end)
end)

describe('v:startreason', function()
  it('is read-only and starts as "normal"', function()
    n.clear { args = { '--cmd', 'let g:early_startreason = v:startreason' } }
    eq('normal', eval('g:early_startreason'))
    t.matches('E46', t.pcall_err(command, "let v:startreason = 'restart'"))
  end)
end)

describe('v: as an argument', function()
  before_each(clear)
  -- Each reads `v:` while its error message writes `v:errmsg` into it, or
  -- walks `v:` while setting `v:key`/`v:val`.
  it('can be read while a message writes v:errmsg', function()
    local cases = {
      { 'call json_encode([v:, 1])', 'E474:' },
      { 'call msgpackdump([v:])', 'E5004:' },
      { 'call mapset(v:)', 'E460:' },
      { 'call sign_place(1, "", "x", "", v:)', 'E474:' },
      { 'call has_key(v:, v:)', 'E731:' },
      { 'call setmatches([v:])', 'E474:' },
      { 'call max(v:)', 'E7' },
      { 'call min(v:)', 'E7' },
    }
    for _, case in ipairs(cases) do
      command('let v:errmsg = ""')
      command('silent! ' .. case[1])
      t.matches(case[2], eval('v:errmsg'))
    end
    command('call jobstart(["true"], v:)')
    command('call foreach(v:, "let g:last = v:key")')
    eq('string', eval('type(g:last) == v:t_string ? "string" : "other"'))
    n.assert_alive()
  end)

  -- A plain read of a dictionary argument held across a message: the row
  -- waits until `v:` is free, then lands before anything reads it.
  it('lets a message row wait while v: is read', function()
    command('let v:errmsg = ""')
    command("silent! call extend({'count': 1}, v:, 'error')")
    t.matches('E737: Key already exists: count', eval('v:errmsg'))
    -- A later write wins over the waiting row.
    command("silent! call extend({'count': 1}, v:, 'error') | let v:errmsg = 'mine'")
    eq('mine', eval('v:errmsg'))
    eq(
      'E737: Key already exists: count',
      t.pcall_err(command, "call extend({'count': 1}, v:, 'error')"):match('E737:.*$')
    )
    n.assert_alive()
  end)
end)
