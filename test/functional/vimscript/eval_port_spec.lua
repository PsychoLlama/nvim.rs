-- Port-authored cases beside upstream's vimscript/eval_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

-- Tests for core Vimscript "eval" behavior.
--
-- See also:
--    let_spec.lua
--    null_spec.lua
--    operators_spec.lua
--
-- Tests for the Vimscript |vimscript-functions| library should live in:
--    test/functional/vimscript/<funcname>_spec.lua
--    test/functional/vimscript/functions_spec.lua

local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each, setup, teardown, pending, finally =
  t.describe, t.it, t.before_each, t.setup, t.teardown, t.pending, t.finally
local pcall_err = t.pcall_err
local clear = n.clear
local eq = t.eq
local exec = n.exec
local eval = n.eval
local command = n.command
local assert_alive = n.assert_alive

describe(':lockvar! over a self-referencing container', function()
  before_each(clear)
  -- Each item's lock is written under an edit of its container, and the
  -- item may be that container.
  it('stops at the nesting limit', function()
    command('let g:L = [1, 2] | call add(g:L, g:L)')
    command("let g:D = {'a': 1} | let g:D.self = g:D")
    for _, name in ipairs({ 'g:L', 'g:D' }) do
      t.matches('E743:', pcall_err(command, 'lockvar! ' .. name))
      t.matches('E743:', pcall_err(command, 'unlockvar! ' .. name))
    end
    assert_alive()
  end)
end)

describe('a Funcref added to a scope dictionary by key', function()
  before_each(clear)
  -- The name check looks variables up in the very dictionary being added to.
  it('is checked against the function names', function()
    command("let g:['A'] = function('len')")
    t.matches('E704:', pcall_err(command, "let g:['lower'] = function('len')"))
    t.matches('E704:', pcall_err(command, "call extend(g:, {'fy': function('len')})"))
    exec([[
      func! T()
        let l:['F'] = function('len')
        silent! let l:['h'] = function('len')
        return [l:F, exists('l:h')]
      endfunc
    ]])
    eq({ 'len', 0 }, eval("map(T(), {_, v -> type(v) == v:t_func ? get(v, 'name') : v})"))
    eq(0, eval("exists('g:lower')"))
    assert_alive()
  end)
end)
