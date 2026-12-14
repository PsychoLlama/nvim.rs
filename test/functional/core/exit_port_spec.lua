-- Port-authored cases beside upstream's core/exit_spec.lua, which stays
-- verbatim.
--
-- During exit without a UI nobody can answer a prompt, so a *waiting* read
-- is interrupted as if CTRL-C was typed (upstream 1cfebe93d5). A
-- non-blocking poll does not wait, so it is not interrupted: `getchar(0)`
-- answers 0 and the autocommand carries on. Every value below was read off
-- upstream's v0.13.0 binary.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, finally = t.describe, t.it, t.finally
local eq = t.eq

describe('exit without a UI', function()
  it('does not interrupt a non-blocking getchar(0) in VimLeave', function()
    finally(function()
      os.remove('Xexit_getchar')
    end)
    local p = n.spawn_wait(
      '--cmd',
      'au VimLeave * let g:c = getchar(0) | call writefile([g:c, "after"], "Xexit_getchar")',
      '+qa!'
    )
    eq(0, p.status)
    eq({ '0', 'after' }, t.read_file_list('Xexit_getchar'))
  end)
end)
