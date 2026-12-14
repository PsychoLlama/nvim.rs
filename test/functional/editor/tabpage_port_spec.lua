-- Port-authored cases beside upstream's editor/tabpage_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each = t.describe, t.it, t.before_each
local clear = n.clear
local command = n.command
local eq = t.eq
local exec = n.exec
local fn = n.fn
local api = n.api
local assert_alive = n.assert_alive

describe('tabpage', function()
  before_each(clear)

  it('no crash if :tabnew is abandoned because WinLeave changed tabpage', function()
    exec([[
      tabnew
      tabfirst
      autocmd WinLeave * ++once tabnext
      tabnew
    ]])
    -- The page :tabnew allocated was never linked in, and freeing it must
    -- also forget its handle: the next handle names nothing.
    eq(2, fn.tabpagenr('$'))
    eq(2, #api.nvim_list_tabpages())
    eq(false, api.nvim_tabpage_is_valid(3))
    command('tabnew')
    eq(3, fn.tabpagenr('$'))
    eq(false, api.nvim_tabpage_is_valid(3))
    assert_alive()
  end)
end)
