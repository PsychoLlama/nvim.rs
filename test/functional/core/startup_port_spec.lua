-- Port-authored cases beside upstream's core/startup_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each, after_each, setup, teardown, finally =
  t.describe, t.it, t.before_each, t.after_each, t.setup, t.teardown, t.finally
local clear = n.clear
local ok = t.ok
local eq = t.eq
local matches = t.matches
local mkdir_p = n.mkdir_p
local read_file = t.read_file
local retry = t.retry
local rmdir = n.rmdir
local write_file = t.write_file
local is_os = t.is_os

describe('startup', function()
  it('--startuptime report layout', function()
    local testfile = 'Xtest_startuptime_layout'
    finally(function()
      os.remove(testfile)
    end)
    clear({ args = { '--startuptime', testfile } })
    local log
    retry(nil, nil, function()
      log = read_file(testfile)
      matches('%-%-%- NVIM STARTED %-%-%-\n\n$', log)
    end)
    local head = table.concat({
      '--- Startup times for process: Embedded ---',
      '',
      'times in msec',
      ' clock   self+sourced   self:  sourced script',
      ' clock   elapsed:              other lines',
      '',
      '',
    }, '\n')
    eq(head, log:sub(1, #head))
    local lines = vim.split(log:sub(#head + 1), '\n')
    local ms = '%d%d%d+%.%d%d%d'
    matches('^' .. ms .. '  ' .. ms .. ': %-%-%- NVIM STARTING %-%-%-$', lines[1])
    local sourced = 0
    for i = 1, #lines - 3 do
      local line = lines[i]
      if line:find('^' .. ms .. '  ' .. ms .. '  ' .. ms .. ': ') then
        sourced = sourced + 1
      else
        matches('^' .. ms .. '  ' .. ms .. ': ', line)
      end
    end
    ok(sourced > 0)
    matches('^' .. ms .. '  ' .. ms .. ': %-%-%- NVIM STARTED %-%-%-$', lines[#lines - 2])
    eq({ '', '' }, { lines[#lines - 1], lines[#lines] })
  end)
end)

describe('user config init', function()
  local xhome = 'Xhome'
  local xconfig = ('%s/Xconfig'):format(xhome)
  local xdata = ('%s/Xdata'):format(xhome)
  local init_lua_path = ('%s/nvim/init.lua'):format(xconfig)

  before_each(function()
    rmdir(xhome)

    mkdir_p(('%s/nvim'):format(xconfig))
    mkdir_p(xdata)

    write_file(init_lua_path, [[vim.g.lua_rc = 1]])
  end)

  after_each(function()
    rmdir(xhome)
  end)

  describe('loads existing', function()
    local xstate = 'Xstate'

    before_each(function()
      for _, file in ipairs({ '.exrc', '.nvimrc', '.nvim.lua' }) do
        os.remove('../' .. file)
        os.remove(file)
      end
      write_file(
        init_lua_path,
        [[
          vim.o.exrc = true
          vim.g.exrc_file = '---'
        ]]
      )
      mkdir_p(('%s/%s'):format(xstate, is_os('win') and 'nvim-data' or 'nvim'))
    end)

    after_each(function()
      for _, file in ipairs({ '.exrc', '.nvimrc', '.nvim.lua' }) do
        os.remove('../' .. file)
        os.remove(file)
      end
      rmdir(xstate)
    end)

    for _, filename in ipairs({ '.exrc', '.nvimrc', '.nvim.lua', '../.nvim.lua', '../.nvimrc' }) do
    end
  end)
end)
