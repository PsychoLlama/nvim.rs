local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each, after_each = t.describe, t.it, t.before_each, t.after_each
local api = n.api
local clear = n.clear
local command = n.command
local eq = t.eq
local feed = n.feed
local fn = n.fn
local write_file = t.write_file

describe('the window a tag jump lands in', function()
  local function preview_windows()
    return vim.tbl_filter(function(win)
      return api.nvim_get_option_value('previewwindow', { win = win })
    end, api.nvim_list_wins())
  end

  before_each(function()
    clear()
    write_file('Xtagtarget.txt', 'one\ntwo foo\n')
    write_file(
      'Xtagtarget_tags',
      table.concat({
        'bar\tXtagtarget_missing.txt\t1',
        'bar\tXtagtarget.txt\t2',
        'foo\tXtagtarget.txt\t/^two foo$/',
        '',
      }, '\n')
    )
    command('set tags=Xtagtarget_tags hidden')
    api.nvim_buf_set_lines(0, 0, -1, false, { '', 'foo' })
  end)

  after_each(function()
    os.remove('Xtagtarget.txt')
    os.remove('Xtagtarget_tags')
  end)

  it('is not the preview window after a CTRL-W } that found no identifier', function()
    feed('gg<C-W>}')
    feed('j0<C-]>')
    eq('Xtagtarget.txt', fn.bufname('%'))
    eq(1, #api.nvim_list_wins())
    eq({}, preview_windows())
  end)

  it('is the preview window for CTRL-W }, its height the count', function()
    local start = api.nvim_get_current_win()
    feed('G03<C-W>}')
    eq(start, api.nvim_get_current_win())
    local preview = preview_windows()
    eq(1, #preview)
    eq(3, api.nvim_win_get_height(preview[1]))
    eq('Xtagtarget.txt', vim.fs.basename(fn.bufname(api.nvim_win_get_buf(preview[1]))))
  end)

  it('stays the preview window when the first match names a missing file', function()
    local start = api.nvim_get_current_buf()
    command('silent ptag bar')
    eq(start, api.nvim_get_current_buf())
    local preview = preview_windows()
    eq(1, #preview)
    eq('Xtagtarget.txt', vim.fs.basename(fn.bufname(api.nvim_win_get_buf(preview[1]))))
  end)

  it("may be the preview window when 'winfixbuf' pins the current one", function()
    command('set winfixbuf')
    local start = api.nvim_get_current_buf()
    command('ptag foo')
    eq(start, api.nvim_get_current_buf())
    eq(1, #preview_windows())
  end)

  it('is a split or a tab page, as the modifiers of :wincmd say', function()
    command('normal! G0')
    command('vertical wincmd ]')
    eq('Xtagtarget.txt', fn.bufname('%'))
    eq('row', fn.winlayout()[1])

    command('only | enew')
    api.nvim_buf_set_lines(0, 0, -1, false, { 'foo' })
    command('tab wincmd ]')
    eq('Xtagtarget.txt', fn.bufname('%'))
    eq(2, #api.nvim_list_tabpages())
    eq(1, #api.nvim_tabpage_list_wins(0))

    command('tab wincmd n')
    eq(3, #api.nvim_list_tabpages())
    eq('', fn.bufname('%'))
  end)
end)
