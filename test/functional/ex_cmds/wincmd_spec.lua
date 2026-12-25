local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each = t.describe, t.it, t.before_each
local clear = n.clear
local eq = t.eq
local fn = n.fn
local command = n.command

it(':wincmd accepts a count', function()
  clear()
  command('vsplit')
  eq(1, fn.winnr())
  command('wincmd 2 w')
  eq(2, fn.winnr())
end)

describe(':wincmd =', function()
  before_each(clear)

  local function sizes()
    return vim.tbl_map(function(info)
      return { info.width, info.wincol, info.height, info.winrow }
    end, fn.getwininfo())
  end

  it("gives 'winfixwidth' windows their minimum without room for 'winwidth'", function()
    command('vsplit | setlocal winfixwidth | wincmd w | set winwidth=999 | wincmd =')
    eq({ { 1, 1, 22, 1 }, { 78, 3, 22, 1 } }, sizes())
  end)

  it("gives 'winfixheight' windows their minimum without room for 'winheight'", function()
    command('split | setlocal winfixheight | wincmd w | set winheight=999 | wincmd =')
    eq({ { 80, 1, 1, 1 }, { 80, 1, 20, 3 } }, sizes())
  end)
end)
