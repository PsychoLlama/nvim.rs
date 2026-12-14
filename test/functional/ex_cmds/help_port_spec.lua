-- Port-authored cases beside upstream's ex_cmds/help_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each, after_each, finally =
  t.describe, t.it, t.before_each, t.after_each, t.finally
local clear = n.clear
local command = n.command
local eq = t.eq
local pcall_err = t.pcall_err

describe(':help', function()
  before_each(clear)

  -- Nvim.rs: $VIMRUNTIME/doc/tags (++t) is generated once by
  -- scripts/prep-test-tree.sh, before any suite runs; these cases used to
  -- regenerate it in place, under the :help of the suites running beside.

  it('refuses a subject escaper that answers something other than a string', function()
    n.exec_lua(function()
      require('vim._core.help').escape_subject = function()
        return 1
      end
    end)
    eq(
      'Vim(help):vim._core.help.escape_subject() must return a string',
      pcall_err(command, 'help foo')
    )
    n.assert_alive()
  end)
end)
