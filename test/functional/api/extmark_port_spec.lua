-- Port-authored cases beside upstream's api/extmark_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each = t.describe, t.it, t.before_each
local request = n.request
local eq = t.eq
local insert = n.insert
local feed = n.feed
local clear = n.clear
local api = n.api

local function get_extmark_by_id(ns_id, id, opts)
  if opts == nil then
    opts = {}
  end
  return api.nvim_buf_get_extmark_by_id(0, ns_id, id, opts)
end

describe('API/extmarks', function()
  local screen
  local marks, positions, init_text, row, col
  local ns, ns2 ---@type integer, integer

  before_each(function()
    -- Initialize some namespaces and insert 12345 into a buffer
    marks = { 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12 }
    positions = { { 0, 0 }, { 0, 2 }, { 0, 3 } }

    init_text = '12345'
    row = 0
    col = 2

    clear()

    insert(init_text)
    ns = request('nvim_create_namespace', 'my-fancy-plugin')
    ns2 = request('nvim_create_namespace', 'my-fancy-plugin2')
  end)

  it('changes the gravity of a mark re-set at its own position', function()
    api.nvim_buf_set_lines(0, 0, -1, false, { 'abc' })
    local right = api.nvim_buf_set_extmark(0, ns, 0, 1, { right_gravity = true })
    api.nvim_buf_set_extmark(0, ns, 0, 1, { id = right, right_gravity = false })
    local left = api.nvim_buf_set_extmark(0, ns, 0, 1, { right_gravity = false })
    local other = api.nvim_buf_set_extmark(0, ns, 0, 1, { right_gravity = false })
    api.nvim_buf_set_extmark(0, ns, 0, 1, { id = left, right_gravity = true })
    api.nvim_buf_set_text(0, 0, 1, 0, 1, { 'XX' })
    eq({ 0, 1 }, get_extmark_by_id(ns, right))
    eq({ 0, 3 }, get_extmark_by_id(ns, left))
    eq({ 0, 1 }, get_extmark_by_id(ns, other))
  end)
end)
