-- Port-authored cases beside upstream's terminal/buffer_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each, finally = t.describe, t.it, t.before_each, t.finally
local assert_alive = n.assert_alive
local feed, clear = n.feed, n.clear
local eq, neq = t.eq, t.neq
local exec_lua = n.exec_lua

describe(':terminal buffer', function()
  before_each(clear)

  describe('TermRequest', function()
    it('queued by a terminal closed and reopened on the same buffer', function()
      -- The request counts the first terminal's evicted scrollback rows; the
      -- second terminal on the buffer has evicted none.
      local cursor = exec_lua(function()
        vim.api.nvim_create_autocmd('TermRequest', {
          callback = function(ev)
            _G.cursor = ev.data.cursor
          end,
        })
        local buf = vim.api.nvim_create_buf(false, true)
        vim.api.nvim_set_current_buf(buf)
        vim.bo[buf].scrollback = 1
        local chan = vim.api.nvim_open_term(buf, {})
        vim.bo[buf].scrollback = 1
        vim.api.nvim_chan_send(chan, string.rep('x\r\n', 300) .. '\027]7;foo\027\\')
        vim.fn.chanclose(chan)
        vim.api.nvim_open_term(buf, {})
        vim.wait(1000, function()
          return _G.cursor ~= nil
        end)
        return _G.cursor
      end)
      eq('table', type(cursor))
      assert_alive()
    end)
  end)
end)
