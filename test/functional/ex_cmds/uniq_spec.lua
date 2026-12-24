local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each = t.describe, t.it, t.before_each
local api = n.api
local command = n.command
local eq = t.eq

describe(':uniq', function()
  before_each(n.clear)

  it('keeps marks on the lines that stay and drops them from those that go', function()
    api.nvim_buf_set_lines(0, 0, -1, true, { 'a', 'a', 'b', 'c', 'c', 'd', 'end' })
    local ns = api.nvim_create_namespace('')
    local b = api.nvim_buf_set_extmark(0, ns, 2, 1, {})
    local d = api.nvim_buf_set_extmark(0, ns, 5, 1, {})
    command('2mark a | 3mark b | 6mark d | 7mark e')

    command('1,6uniq')
    eq({ 'a', 'b', 'c', 'd', 'end' }, api.nvim_buf_get_lines(0, 0, -1, true))
    eq({ 1, 1 }, api.nvim_buf_get_extmark_by_id(0, ns, b, {}))
    eq({ 3, 1 }, api.nvim_buf_get_extmark_by_id(0, ns, d, {}))
    eq(0, api.nvim_buf_get_mark(0, 'a')[1])
    eq(2, api.nvim_buf_get_mark(0, 'b')[1])
    eq(4, api.nvim_buf_get_mark(0, 'd')[1])
    eq(5, api.nvim_buf_get_mark(0, 'e')[1])

    command('undo')
    eq({ 2, 1 }, api.nvim_buf_get_extmark_by_id(0, ns, b, {}))
    eq({ 5, 1 }, api.nvim_buf_get_extmark_by_id(0, ns, d, {}))
  end)
end)
