-- Port-authored cases beside upstream's api/highlight_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each = t.describe, t.it, t.before_each
local clear, eq, neq = n.clear, t.eq, t.neq
local command = n.command
local api = n.api
local assert_alive = n.assert_alive

describe('API: get highlight', function()
  before_each(clear)

  it('takes a link to a group id that does not exist as no link', function()
    -- Through msgpack-RPC and through Lua alike: an id past the table names
    -- no group. A Lua number used to be stored as it was, and the dangling
    -- link was then followed past the table.
    api.nvim_set_hl(0, 'Foo', { link = 100000 })
    eq({}, api.nvim_get_hl(0, { name = 'Foo' }))
    n.exec_lua(function()
      vim.api.nvim_set_hl(0, 'Foo', { link = 100000 })
      vim.api.nvim_set_hl(0, 'Foo', { link_global = 100001 })
    end)
    eq({}, api.nvim_get_hl(0, { name = 'Foo' }))
    command('hi Foo')
    n.exec_lua(function()
      vim.api.nvim_set_hl(0, 'Foo', { update = true, fg = '#ff0000' })
    end)
    eq({ fg = tonumber('ff0000', 16) }, api.nvim_get_hl(0, { name = 'Foo' }))
    assert_alive()
  end)
end)
