-- Terminal behaviour carried by upstream 0.13 fixes that no upstream test
-- pins. Each case names the upstream commit; the expectations are the
-- upstream v0.13.0 binary's.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()
local describe, it, before_each = t.describe, t.it, t.before_each

local eq = t.eq
local clear = n.clear
local exec_lua = n.exec_lua
local command = n.command

describe(':terminal parity', function()
  before_each(clear)

  -- 9bf85e1903: the theme-update notification is a DEC-private report.
  it("reports a 'background' change as CSI ? 997 ; Ps n", function()
    exec_lua(function()
      _G.input = {}
      local chan = vim.api.nvim_open_term(0, {
        on_input = function(_, _, _, data)
          table.insert(_G.input, data)
        end,
      })
      vim.api.nvim_chan_send(chan, '\027[?2031h')
      -- The terminal takes in its output on a timer.
      vim.wait(100)
    end)
    eq('light', n.eval('&background'))
    command('set background=dark')
    command('set background=light')
    t.retry(nil, 1000, function()
      eq({ '\027[?997;1n', '\027[?997;2n' }, exec_lua('return _G.input'))
    end)
  end)
end)
