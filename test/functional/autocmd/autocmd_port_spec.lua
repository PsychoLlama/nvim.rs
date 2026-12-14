-- Port-authored cases beside upstream's autocmd/autocmd_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()
local Screen = require('test.functional.ui.screen')

local describe, it, before_each = t.describe, t.it, t.before_each
local assert_alive = n.assert_alive
local eq = t.eq
local eval = n.eval
local exec = n.exec
local clear = n.clear
local api = n.api
local fn = n.fn
local command = n.command

describe('autocmd', function()
  before_each(clear)

  it('WinClosed may redraw the closing window and reset its state', function()
    local screen = Screen.new(40, 8)
    command('set laststatus=2')
    exec([=[
      function! Clicked(...)
      endfunction
      let &statusline = '%1@Clicked@%{winnr()}:%{bufnr()}%X'
      let &winbar = '%2@Clicked@bar %{winnr()}%X'
      let g:closed = []
      autocmd WinClosed * call add(g:closed, str2nr(expand('<amatch>')))
            \ | call win_execute(str2nr(expand('<amatch>')),
            \     'setlocal colorcolumn=2,4 winhighlight=Normal:Search statusline=%{winnr()}!')
            \ | redrawstatus! | redraw
    ]=])
    command('vsplit | split')
    local wins = api.nvim_list_wins()
    command('redraw!')
    command('close')
    command('close')
    eq({ wins[1], wins[2] }, eval('g:closed'))
    screen:expect([[
      {5:bar 1                                   }|
      ^                                        |
      {1:~                                       }|*4
      {3:1:1                                     }|
                                              |
    ]])
    assert_alive()
  end)

  -- The group table is insertion-ordered with a swap-remove -- it was a
  -- khash, and `:augroup` walks it directly -- so deleting one from the
  -- middle brings the *last* group into its place.
  it('lists groups in creation order, and deletes by swapping in the last', function()
    local function listed()
      return vim.split(fn.trim(fn.execute('augroup')), '%s+')
    end
    local before = #listed()
    exec([[
      augroup Zebra
      augroup END
      augroup Aardvark
      augroup END
      augroup Mongoose
      augroup END
      augroup Yak
      augroup END
    ]])
    local groups = listed()
    eq(before + 4, #groups)
    eq({ 'Zebra', 'Aardvark', 'Mongoose', 'Yak' }, vim.list_slice(groups, before + 1))

    command('augroup! Aardvark')
    groups = listed()
    eq(before + 3, #groups)
    eq({ 'Zebra', 'Yak', 'Mongoose' }, vim.list_slice(groups, before + 1))
  end)
end)
