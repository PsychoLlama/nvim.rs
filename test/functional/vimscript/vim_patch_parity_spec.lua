-- Behaviour carried by Vim patches merged into upstream 0.13 that no upstream
-- test pins in a form this tree runs. Each case names the patch; the
-- expectations are the upstream v0.13.0 binary's.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()
local describe, it, before_each = t.describe, t.it, t.before_each

local eq = t.eq
local clear = n.clear
local exec = n.exec
local eval = n.eval

describe('vim-patch parity', function()
  before_each(clear)

  -- 8.2.1603: getchar() takes any true value as "only peek".
  it('getchar() peeks for any non-zero argument', function()
    exec([[
      call feedkeys("xy", 't')
      let g:r = [getchar(2), getchar(1), getchar(-1), getchar(3), getcharstr(2)]
    ]])
    eq({ 120, 120, 120, 121, 'y' }, eval('g:r'))
  end)
end)
