-- Port-authored cases beside upstream's options/tabstop_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()
local t = require('test.testutil')

local describe, it, before_each = t.describe, t.it, t.before_each
local clear = n.clear

describe("'vartabstop' option", function()
  local api = n.api
  local command = n.command
  local eq = t.eq

  before_each(function()
    clear()
  end)

  -- Upstream freed and cleared the buffer's tabstop array before validating
  -- each stop, so a rejected value left 'vartabstop' reading its old text
  -- while the buffer measured tabs with 'tabstop' instead.
  it('keeps the previous stops when a new value is rejected', function()
    command('set tabstop=8 vartabstop=4')
    api.nvim_buf_set_lines(0, 0, -1, true, { '\tx' })
    eq(5, n.fn.virtcol({ 1, 2 }))

    -- 10000 is past TABSTOP_MAX, so this is rejected.
    eq(false, pcall(command, 'set vartabstop=10000'))
    eq('4', api.nvim_get_option_value('vartabstop', {}))
    eq(5, n.fn.virtcol({ 1, 2 }))
  end)
end)
