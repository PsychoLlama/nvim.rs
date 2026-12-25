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

describe('resizing windows fills the screen', function()
  before_each(function()
    clear()
    command('set noequalalways laststatus=2')
  end)

  local function widths()
    return vim.tbl_map(function(info)
      return info.width
    end, fn.getwininfo())
  end

  local function heights()
    return vim.tbl_map(function(info)
      return info.height
    end, fn.getwininfo())
  end

  it('when moving the separator of the last window in a row', function()
    command('split | vsplit')
    fn.win_move_separator(2, -14)
    eq({ 40, 39, 80 }, widths())
    command('redraw')
  end)

  it("with a 'winfixheight' or 'winfixwidth' window at its minimum", function()
    command('set winheight=3 winminheight=3 winwidth=5 winminwidth=5')
    command('split | split | 2wincmd w | setlocal winfixheight | 3wincmd w | resize 13')
    eq({ 4, 3, 13 }, heights())
    command('only | setlocal nowinfixheight')
    command('vsplit | vsplit | 2wincmd w | setlocal winfixwidth | 3wincmd w')
    command('vertical resize 66')
    eq({ 7, 5, 66 }, widths())
  end)

  it("beside a 'winfixwidth' window when 'winminwidth' is 0", function()
    command('set winminwidth=0 winwidth=1')
    command('vsplit | 2wincmd w | setlocal winfixwidth | 1wincmd w | vertical resize 20')
    eq({ 20, 59 }, widths())
    -- The other window takes the columns if there is one.
    command('set winminwidth=1 | 1wincmd w | vsplit | vertical resize 2 | 2wincmd w')
    command('vertical resize 3')
    eq({ 16, 3, 59 }, widths())
  end)

  it("when the last status line can not go up for 'winfixheight'", function()
    command('split | 2wincmd w | resize 20 | setlocal winfixheight')
    t.matches('E36:', t.pcall_err(fn.win_move_statusline, 2, -6))
    eq({ 1, 20 }, heights())
  end)

  it("with a 'winfixheight' window when the screen gets smaller", function()
    command('set lines=30 | split | vsplit | split | 2wincmd w | resize 14')
    command('setlocal winfixheight | set lines=10')
    local ends = vim.tbl_map(function(info)
      return info.winrow + info.height + info.status_height
    end, fn.getwininfo())
    t.ok(vim.iter(ends):fold(0, math.max) <= 10, 'windows above the command line', ends)
    command('redraw')
  end)
end)
