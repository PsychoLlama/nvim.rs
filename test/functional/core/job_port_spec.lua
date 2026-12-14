-- Port-authored cases beside upstream's core/job_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each, pending, finally =
  t.describe, t.it, t.before_each, t.pending, t.finally
local clear = n.clear
local eq = t.eq
local eval = n.eval
local ok = t.ok
local source = n.source
local assert_alive = n.assert_alive
local api = n.api
local is_os = t.is_os

describe('jobs', function()
  local channel

  before_each(function()
    clear()

    channel = api.nvim_get_chan_info(0).id
    api.nvim_set_var('channel', channel)
    source([[
    function! Normalize(data) abort
      " Windows: remove ^M and term escape sequences
      return type([]) == type(a:data)
        \ ? mapnew(a:data, 'substitute(substitute(v:val, "\r", "", "g"), "\x1b\\%(\\]\\d\\+;.\\{-}\x07\\|\\[.\\{-}[\x40-\x7E]\\)", "", "g")')
        \ : a:data
    endfunction
    function! OnEvent(id, data, event) dict
      let userdata = get(self, 'user')
      let data     = Normalize(a:data)
      " If Normalize() made non-empty data empty, doesn't send a notification.
      if type([]) == type(data) && len(data) == 1 && !empty(a:data[0]) && empty(data[0])
        return
      endif
      call rpcnotify(g:channel, a:event, userdata, data)
    endfunction
    let g:job_opts = {
    \ 'on_stdout': function('OnEvent'),
    \ 'on_exit': function('OnEvent'),
    \ 'user': 0
    \ }
    ]])
  end)

  it('treats v:_null_dict options as no options', function()
    -- A job that waits on its stdin, so it is still there to be asked
    -- about: one that exits at once can be gone before `jobwait()` (-3).
    local cmd = is_os('win') and "['cmd.exe']" or "['cat', '-']"
    local id = eval('jobstart(' .. cmd .. ', v:_null_dict)')
    ok(id > 0)
    eq({ -1 }, eval('jobwait([' .. id .. '], 0)'))
    eq(1, eval('jobstop(' .. id .. ')'))
    local tid = eval('termopen(' .. cmd .. ', v:_null_dict)')
    ok(tid > 0)
    eq({ -1 }, eval('jobwait([' .. tid .. '], 0)'))
    eq(1, eval('jobstop(' .. tid .. ')'))
    assert_alive()
  end)
end)
