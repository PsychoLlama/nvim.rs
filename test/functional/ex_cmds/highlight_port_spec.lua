-- Port-authored cases beside upstream's ex_cmds/highlight_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local describe, it, before_each = t.describe, t.it, t.before_each
local n = require('test.functional.testnvim')()

local eq, command = t.eq, n.command
local clear = n.clear
local command = n.command

describe(':highlight', function()
  before_each(function()
    clear()
  end)

  it('takes a cterm colour past 16 bits', function()
    -- Used to panic: the attribute keeps the low 16 bits, as upstream's
    -- (int16_t) does, and `:highlight` shows the number as given.
    command('hi Foo ctermfg=32767 ctermbg=40000')
    eq('Foo            xxx ctermfg=32767 ctermbg=40000', n.exec_capture('hi Foo'))
    n.assert_alive()
  end)
end)
