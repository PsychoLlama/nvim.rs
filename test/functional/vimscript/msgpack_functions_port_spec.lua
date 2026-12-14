-- Port-authored cases beside upstream's vimscript/msgpack_functions_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local describe, it, setup = t.describe, t.it, t.setup
local pcall_err = t.pcall_err
local n = require('test.functional.testnvim')()

local clear = n.clear
local eval, eq = n.eval, t.eq
local command = n.command

local blobstr = function(list)
  local l = {}
  for i, v in ipairs(list) do
    l[i] = v:gsub('\n', '\000')
  end
  return table.concat(l, '\n')
end

-- Test msgpackparse() with a readfile()-style list and a blob argument

describe('msgpackparse() function', function()
  setup(clear)

  it('reports a truncated string inside an array as incomplete only', function()
    -- Upstream appends the element empty and clears the half-built list,
    -- which reports E685 (an internal error) before the E475.
    eq(
      'Vim(call):E475: Invalid argument: Incomplete msgpack string',
      pcall_err(command, 'call msgpackparse(0z93C401)')
    )
    eq(
      'Vim(call):E475: Invalid argument: Incomplete msgpack string',
      pcall_err(command, 'call msgpackparse(["\\x92\\xa2a"])')
    )
  end)
end)

describe('msgpackdump() function', function()
  setup(clear)

  local dump_eq = function(exp_list, arg_expr)
    eq(exp_list, eval('msgpackdump(' .. arg_expr .. ')'))
    eq(blobstr(exp_list), eval('msgpackdump(' .. arg_expr .. ', "B")'))
  end

  it('dumps a special array over a NULL list as an empty array', function()
    -- Upstream reads the copyID of the NULL list and crashes.
    command('let todump = {"_TYPE": v:msgpack_types.array, "_VAL": v:_null_list}')
    dump_eq({ '\144' }, '[todump]')
  end)
end)
