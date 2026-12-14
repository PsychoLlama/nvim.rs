-- Port-authored cases beside upstream's core/main_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()
local describe, it, before_each, after_each, finally =
  t.describe, t.it, t.before_each, t.after_each, t.finally

local matches = t.matches
local fn = n.fn

describe('command-line option', function()
  it(':version leaves the Lua line out when `jit` and `_VERSION` give no string', function()
    n.clear()
    n.exec_lua('jit = nil; _VERSION = 3')
    matches('Run ":verbose version"', fn.execute(':version'))
    n.exec_lua('jit = setmetatable({}, { __index = function() error("boom") end })')
    matches('Run ":verbose version"', fn.execute(':version'))
  end)
end)
