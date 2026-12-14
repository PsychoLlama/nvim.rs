-- Port-authored cases beside upstream's core/server_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each, after_each, finally =
  t.describe, t.it, t.before_each, t.after_each, t.finally
local eq, neq, eval = t.eq, t.neq, n.eval
local clear, fn, api = n.clear, n.fn, n.api
local check_close = n.check_close

local testlog = 'Xtest-server-log'

after_each(function()
  check_close()
  os.remove(testlog)
end)

before_each(function()
  os.remove(testlog)
end)

describe('server', function()
  it('serverlist({peer=true}) answers whatever a replaced peer helper answers', function()
    clear()
    for _, answer in ipairs({ '5', '{ 1 }', '{ "ok", {} }' }) do
      n.exec_lua(
        "package.loaded['vim._core.server'] = { serverlist = function() return "
          .. answer
          .. ' end }'
      )
      eq(n.exec_lua('return ' .. answer), fn.serverlist({ peer = true }))
    end
    n.assert_alive()
  end)
end)
