-- Port-authored cases beside upstream's ui/multibyte_spec.lua, which stays
-- verbatim.
--
-- A SpacingMark (UAX #29 GB9a) stays in its base's cluster but has advance
-- width of its own, so the cluster takes two cells (upstream 4397aad1d3);
-- so do the halfwidth katakana sound marks U+FF9E/U+FF9F. The cluster is
-- still one unit for the cursor. Every value below was read off upstream's
-- v0.13.0 binary.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()
local Screen = require('test.functional.ui.screen')

local describe, it, before_each = t.describe, t.it, t.before_each
local clear = n.clear
local command = n.command
local feed = n.feed
local fn = n.fn
local api = n.api
local exec_lua = n.exec_lua
local eq = t.eq

local deva = '\u{915}\u{93f}' -- क + ि
local kana = '\u{ff76}\u{ff9e}' -- ｶ + ﾞ
local thai = '\u{e17}\u{e33}' -- ท + ำ
local thai_tone = '\u{e17}\u{e48}' -- ท + ่ (a non-spacing mark)
local khmer = '\u{1780}\u{17b6}'
local lone = '\u{93f}\u{93f}' -- a cluster that starts with a mark

describe('spacing marks', function()
  before_each(clear)

  it('take a cell of their own in every width count', function()
    local widths = {
      { deva, 2 },
      { kana, 2 },
      { '\u{ff8a}\u{ff9f}', 2 },
      { thai, 2 },
      { thai .. '\u{e33}', 2 },
      { khmer, 2 },
      { '\u{995}\u{9bf}', 2 },
      { '\u{b95}\u{bbf}', 2 },
      { thai_tone, 1 },
      { 'e\u{301}', 1 },
      { 'a\u{93f}', 1 },
      { '\u{93f}', 1 },
      { lone, 2 },
      { '\u{6f22}\u{93f}', 2 },
      { '\u{1100}\u{1161}\u{11a8}', 2 },
      { '\u{2764}\u{fe0f}', 2 },
      { 'x' .. deva .. 'y' .. kana .. 'z', 7 },
    }
    for _, case in ipairs(widths) do
      local s, want = case[1], case[2]
      eq(want, fn.strdisplaywidth(s), s)
      eq(want, fn.strwidth(s), s)
      eq(want, api.nvim_strwidth(s), s)
    end
    -- A mark past what a screen cell holds of the cluster does not count.
    eq(1, fn.strdisplaywidth('\u{915}' .. ('\u{301}'):rep(13) .. '\u{93f}'))
    eq(2, fn.strdisplaywidth('\u{915}' .. ('\u{301}'):rep(12) .. '\u{93f}'))
  end)

  it('leave the cluster one unit for the cursor', function()
    api.nvim_buf_set_lines(0, 0, -1, true, { 'ab' .. deva .. 'cd' .. deva .. deva .. 'ef' })
    local seen = {}
    for _ = 1, 6 do
      table.insert(seen, { fn.col('.'), fn.virtcol('.'), fn.charcol('.') })
      feed('l')
    end
    eq({ { 1, 1, 1 }, { 2, 2, 2 }, { 3, 4, 3 }, { 9, 5, 4 }, { 10, 6, 5 }, { 11, 8, 6 } }, seen)
    eq(
      { 1, 2, 3, 3, 9, 10, 11, 11, 17, 17 },
      exec_lua(function()
        local out = {}
        for vcol = 1, 10 do
          out[vcol] = vim.fn.virtcol2col(0, 1, vcol)
        end
        return out
      end)
    )
    eq(13, fn.virtcol('$'))
  end)

  it('measure a Visual block and a block register', function()
    api.nvim_buf_set_lines(0, 0, -1, true, { 'ab' .. deva .. 'cd', 'abcdef' })
    feed('0l<C-V>j3ly')
    eq({ 'b' .. deva .. 'c', 'bcde' }, fn.getreg('"', 1, 1))
    eq('\0224', fn.getregtype('"'))
    fn.setreg('a', { kana, kana .. kana, 'x' }, 'b')
    eq('\0224', fn.getregtype('a'))
    api.nvim_buf_set_lines(0, 0, -1, true, { 'abcdef', 'abcdef', 'abcdef' })
    feed('gg0ll"aP')
    eq(
      { 'ab' .. kana .. '  cdef', 'ab' .. kana .. kana .. 'cdef', 'abx   cdef' },
      api.nvim_buf_get_lines(0, 0, -1, true)
    )
  end)

  it('are drawn two cells wide', function()
    local screen = Screen.new(20, 6)
    command('set nowrap')
    api.nvim_buf_set_lines(0, 0, -1, true, {
      'x' .. deva .. 'y' .. kana .. 'z' .. thai .. '|',
      thai_tone .. '|' .. khmer .. '|',
      lone .. '|',
      ('a'):rep(19) .. deva .. 'b',
    })
    screen:expect([[
      ^x]] .. deva .. [[y]] .. kana .. [[z]] .. thai .. [[|          |
      ]] .. thai_tone .. [[|]] .. khmer .. [[|               |
      ]] .. ' ' .. lone .. [[|                 |
      aaaaaaaaaaaaaaaaaaa{1:>}|
      {1:~                   }|
                          |
    ]])
    -- The cell a cluster leaves empty is a real one.
    eq(
      { deva, '', 'y', kana, '', 'z', thai, '', '|' },
      exec_lua(function()
        local out = {}
        for col = 2, 10 do
          out[#out + 1] = vim.fn.screenstring(1, col)
        end
        return out
      end)
    )
    command('set wrap')
    screen:expect([[
      ^x]] .. deva .. [[y]] .. kana .. [[z]] .. thai .. [[|          |
      ]] .. thai_tone .. [[|]] .. khmer .. [[|               |
      ]] .. ' ' .. lone .. [[|                 |
      aaaaaaaaaaaaaaaaaaa{1:>}|
      ]] .. deva .. [[b                 |
                          |
    ]])
  end)

  it('size virtual text, the statusline and the popup menu', function()
    local screen = Screen.new(20, 8)
    command('set laststatus=2 completeopt=menuone')
    command([[set statusline=%{'किｶﾞ'}%=R]])
    api.nvim_buf_set_lines(0, 0, -1, true, { 'abc' })
    local ns = api.nvim_create_namespace('t')
    api.nvim_buf_set_extmark(
      0,
      ns,
      0,
      1,
      { virt_text = { { deva .. kana } }, virt_text_pos = 'inline' }
    )
    api.nvim_buf_set_extmark(
      0,
      ns,
      0,
      0,
      { virt_text = { { thai .. '|' } }, virt_text_pos = 'eol' }
    )
    api.nvim_buf_set_extmark(
      0,
      ns,
      0,
      0,
      { virt_text = { { thai .. '|' } }, virt_text_pos = 'right_align' }
    )
    screen:expect([[
      ^a]] .. deva .. kana .. [[bc ]] .. thai .. [[|]] .. '      ' .. thai .. [[||
      {1:~                   }|*5
      {3:]] .. deva .. kana .. [[               R}|
                          |
    ]])
    eq(
      { str = deva .. kana .. '     R', width = 10 },
      api.nvim_eval_statusline(deva .. kana .. '%=R', { maxwidth = 10 })
    )

    exec_lua(function()
      _G.complete = function(findstart)
        return findstart == 1 and 0 or { deva .. deva, kana .. 'ab' }
      end
      vim.bo.completefunc = 'v:lua.complete'
    end)
    api.nvim_buf_clear_namespace(0, ns, 0, -1)
    api.nvim_buf_set_lines(0, 0, -1, true, { '' })
    feed('i<C-X><C-U>')
    screen:expect([[
      ]] .. deva .. deva .. [[^                |
      {12:]] .. deva .. deva .. [[           }{1:     }|
      {4:]] .. kana .. [[ab           }{1:     }|
      {1:~                   }|*3
      {3:]] .. deva .. kana .. [[               R}|
      {5:-- }{6:match 1 of 2}     |
    ]])
  end)
end)
