-- Port-authored cases beside upstream's vimscript/vvars_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local describe, it, before_each = t.describe, t.it, t.before_each
local n = require('test.functional.testnvim')()

local clear, eval, eq = n.clear, n.eval, t.eq
local command = n.command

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

describe('v:testing', function()
  before_each(clear)
  -- Written through the scope dictionary, it skips the setter that keeps the
  -- editor's copy of it current; a function call then compared the two.
  it('takes effect when stored through v:[...]', function()
    command("let v:['testing'] = 1")
    command('function! F(a)\nreturn a:a\nendfunction')
    eq(1, eval('F(1)'))
    eq(0, eval('test_garbagecollect_now()'))
    command("let v:['testing'] = 0")
    eq(1, eval('F(1)'))
    t.matches('E1142:', t.pcall_err(command, 'call test_garbagecollect_now()'))
    n.assert_alive()
  end)
end)
