-- Port-authored cases beside upstream's ex_cmds/quickfix_commands_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each, after_each, finally =
  t.describe, t.it, t.before_each, t.after_each, t.finally
local eq = t.eq
local clear = n.clear
local fn = n.fn
local command = n.command
local write_file = t.write_file

local file_base = 'Xtest-functional-ex_cmds-quickfix_commands'

before_each(clear)

for _, c in ipairs({ 'l', 'c' }) do
  local file = ('%s.%s'):format(file_base, c)
end

describe('quickfix', function()
  it('a %Q whose %r tail is the whole line pops one file, however the line is read', function()
    local files = {}
    for _, name in ipairs({ 'a', 'b', 'c', 'err' }) do
      files[name] = ('%s_tail_%s'):format(file_base, name)
      write_file(files[name], '')
    end
    finally(function()
      for _, file in pairs(files) do
        os.remove(file)
      end
    end)
    write_file(
      files.err,
      ('[%s]\n[%s]\n[%s]\npop\njunk\n5:msg\n'):format(files.a, files.b, files.c)
    )
    command('set errorformat=%P[%f],%l:%m,%Q%rpop')
    local function last_file()
      local list = fn.getqflist()
      return fn.bufname(list[#list].bufnr)
    end
    command('cfile ' .. files.err)
    eq(files.b, last_file())
    command(('cexpr readfile("%s")'):format(files.err))
    eq(files.b, last_file())
  end)
end)
