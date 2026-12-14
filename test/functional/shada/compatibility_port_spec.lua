-- Port-authored cases beside upstream's shada/compatibility_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

-- ShaDa compatibility support
local t = require('test.testutil')
local n = require('test.functional.testnvim')()
local t_shada = require('test.functional.shada.testutil')

local describe, it, before_each, after_each = t.describe, t.it, t.before_each, t.after_each
local nvim_command, fn, eq = n.command, n.fn, t.eq
local reset, clear, get_shada_rw = t_shada.reset, t_shada.clear, t_shada.get_shada_rw
local read_shada_file = t_shada.read_shada_file

local wshada, sdrcmd, shada_fname = get_shada_rw('Xtest-functional-shada-compatibility.shada')

local mock_file_path = '/a/b/'
local mock_file_path2 = '/d/e/'
if t.is_os('win') then
  mock_file_path = 'C:/a/'
  mock_file_path2 = 'C:/d/'
end

describe('ShaDa forward compatibility support code', function()
  before_each(reset)
  after_each(function()
    clear()
    os.remove(shada_fname)
  end)

  -- Upstream's restore_search_patterns() frees a pattern's unknown keys and
  -- puts the freed pointer back, so the second function call freed it again.
  it('keeps search pattern unknown keys across function calls', function()
    wshada('\002\001\011\130\162sX\194\162sp\196\001-')
    nvim_command(sdrcmd())
    os.remove(shada_fname)
    nvim_command('function! Noop()\nendfunction')
    nvim_command('call Noop()')
    nvim_command('call Noop()')
    nvim_command('call Noop()')
    nvim_command('wshada ' .. shada_fname)
    local found = false
    for _, v in ipairs(read_shada_file(shada_fname)) do
      if v.type == 2 and not v.value.ss then
        eq(false, v.value.sX)
        found = true
      end
    end
    eq(true, found)
  end)

  for _, v in ipairs({
    {
      name = 'global mark',
      mpack = '\007\001\018\131\162mX\195\161f\196\006' .. mock_file_path .. 'c\161nA',
    },
    {
      name = 'jump',
      mpack = '\008\001\018\131\162mX\195\161f\196\006' .. mock_file_path .. 'c\161l\002',
    },
    {
      name = 'local mark',
      mpack = '\010\001\018\131\162mX\195\161f\196\006' .. mock_file_path .. 'c\161na',
    },
    { name = 'change', mpack = '\011\001\015\130\162mX\195\161f\196\006' .. mock_file_path .. 'c' },
  }) do
  end
end)
