-- Port-authored cases beside upstream's editor/mode_insert_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

-- Insert-mode tests.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each = t.describe, t.it, t.before_each
local clear, feed, insert = n.clear, n.feed, n.insert
local command = n.command
local eq = t.eq
local eval = n.eval
local curbuf_contents = n.curbuf_contents

describe('insert-mode', function()
  before_each(function()
    clear()
  end)

  it('InsertCharPre does not see a special key as a character', function()
    command('let g:chars = [] | autocmd InsertCharPre * call add(g:chars, v:char)')
    feed('i<F5>a<Esc>')
    eq('<F5>a', curbuf_contents())
    eq({ 'a' }, eval('g:chars'))
  end)

  it('an <expr> abbreviation ended by a special key sees an empty v:char', function()
    command([[iabbrev <expr> foo '[' .. v:char .. ']']])
    feed('ifoo<F5><Esc>')
    eq('[]<F5>', curbuf_contents())
  end)
end)
