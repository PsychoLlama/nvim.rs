-- Port-authored cases beside upstream's lua/option_and_var_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each, pending = t.describe, t.it, t.before_each, t.pending
local clear = n.clear
local api = n.api
local eq = t.eq
local eval = n.eval
local exec_lua = n.exec_lua
local fn = n.fn
local matches = t.matches
local pcall_err = t.pcall_err

describe('lua stdlib', function()
  before_each(clear)

  describe('variables', function()
    it('deleting a missing variable is silent, refused v: writes raise', function()
      for _, scope in ipairs({ 'g', 'b', 'w', 't' }) do
        exec_lua(function(s)
          vim[s].nosuchvar = nil
        end, scope)
        eq(0, fn.exists(scope .. ':nosuchvar'))
      end
      matches('Key is read%-only: count$', pcall_err(exec_lua, [[vim.v.count = nil]]))
      matches('Key is read%-only: throwpoint$', pcall_err(api.nvim_set_vvar, 'throwpoint', 'x'))
      matches(
        'Setting v:completed_item to value with wrong type$',
        pcall_err(exec_lua, [[vim.v.completed_item = 1]])
      )
      eq(0, eval('len(v:completed_item)'))
    end)
  end)
end)
