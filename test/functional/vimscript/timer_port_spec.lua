-- Port-authored cases beside upstream's vimscript/timer_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each = t.describe, t.it, t.before_each
local feed, eq, eval, ok = n.feed, t.eq, n.eval, t.ok
local source, async_meths, run = n.source, n.async_meths, n.run
local clear, command, fn = n.clear, n.command, n.fn
local load_adjust = n.load_adjust
local retry = t.retry

describe('timers', function()
  before_each(function()
    clear()
    source([[
      let g:val = 0
      func MyHandler(timer)
        let g:val += 1
      endfunc
    ]])
  end)

  it('counts its time from timer_start(), not from when the loop last woke', function()
    -- A busy stretch with no loop iteration (a Lua loop never polls) leaves
    -- libuv's cached time behind; a timer started from it fired that much
    -- early (upstream: ~20 ms for this 50 ms timer).
    source([[
      lua local t = vim.uv.hrtime() while vim.uv.hrtime() - t < 100e6 do end
      let g:t0 = reltime()
      call timer_start(50, {-> execute('let g:ms = reltimefloat(reltime(g:t0)) * 1000')})
    ]])
    retry(nil, load_adjust(2000), function()
      ok(eval('exists("g:ms")') == 1)
    end)
    local ms = eval('g:ms')
    ok(ms >= 49, '>= 49 ms', ms)
  end)
end)
