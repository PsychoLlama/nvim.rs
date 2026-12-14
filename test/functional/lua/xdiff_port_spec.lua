-- Port-authored cases beside upstream's lua/xdiff_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each = t.describe, t.it, t.before_each
local clear = n.clear
local exec_lua = n.exec_lua
local eq = t.eq

describe('xdiff bindings', function()
  before_each(function()
    clear()
  end)

  it('linematch keeps unrelated lines in as few hunks as tie', function()
    -- Nothing in common, so every alignment scores the same: the spare line
    -- comes out at one end, not between two changes.
    eq(
      { { 1, 1, 0, 0 }, { 2, 2, 1, 2 } },
      exec_lua(function()
        return vim.text.diff(
          'aa\nbb\ncc\n',
          '11\n22\n',
          { linematch = true, result_type = 'indices' }
        )
      end)
    )
  end)
end)
