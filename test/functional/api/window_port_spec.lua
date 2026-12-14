-- Port-authored cases beside upstream's api/window_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each, after_each, finally =
  t.describe, t.it, t.before_each, t.after_each, t.finally
local clear, curbuf, curbuf_contents, curwin, eq, neq, matches, ok, feed, insert, eval =
  n.clear,
  n.api.nvim_get_current_buf,
  n.curbuf_contents,
  n.api.nvim_get_current_win,
  t.eq,
  t.neq,
  t.matches,
  t.ok,
  n.feed,
  n.insert,
  n.eval
local exec = n.exec
local api = n.api
local command = n.command
local pcall_err = t.pcall_err
local assert_alive = n.assert_alive

describe('API/win', function()
  before_each(clear)

  it('nvim_set_current_win() when ending Visual mode closes the target', function()
    -- Leaving Visual mode for another buffer fires ModeChanged, and its
    -- autocommand closing the target used to panic.
    exec([[
      call setline(1, ['aaa', 'bbb'])
      vsplit | enew | let g:W = win_getid() | wincmd p
      autocmd ModeChanged *:n ++once call win_execute(g:W, 'close')
      vnoremap x <Cmd>call nvim_set_current_win(g:W)<CR>
    ]])
    local before = api.nvim_get_current_win()
    feed('vx')
    assert_alive()
    eq(before, api.nvim_get_current_win())
    eq(false, api.nvim_win_is_valid(api.nvim_get_var('W')))
  end)

  describe('open_win', function()
    it('answers the split it made even when an autocommand raised', function()
      exec([[
        augroup NvimOpenWinRaise
          autocmd!
          autocmd WinNewPre * throw 'boom'
        augroup END
      ]])
      local wins_before = api.nvim_list_wins()
      eq(
        'WinNewPre Autocommands for "*": boom',
        pcall_err(api.nvim_open_win, 0, false, { split = 'below', height = 5 })
      )
      -- The split both happened and raised: an exception thrown while the
      -- window was being made does not un-make it.
      eq(#wins_before + 1, #api.nvim_list_wins())
    end)
  end)

  describe('set_config', function()
    it('stays put after moving the current float to another tabpage', function()
      local first_tab_win = api.nvim_get_current_win()
      command('tabnew')
      local second_tab = api.nvim_get_current_tabpage()
      local float = api.nvim_open_win(0, true, {
        relative = 'editor',
        row = 1,
        col = 1,
        width = 5,
        height = 5,
      })
      eq(float, api.nvim_get_current_win())
      api.nvim_win_set_config(float, {
        relative = 'win',
        win = first_tab_win,
        row = 1,
        col = 1,
        width = 5,
        height = 5,
      })
      eq(api.nvim_win_get_tabpage(first_tab_win), api.nvim_win_get_tabpage(float))
      -- The window the move stepped off is on the other tabpage now, so the
      -- go-back a *refused* move does must not run on this path.
      neq(float, api.nvim_get_current_win())
      eq(second_tab, api.nvim_get_current_tabpage())
    end)
  end)
end)
