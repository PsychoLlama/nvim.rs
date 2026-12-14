-- Port-authored :set validation cases, beside upstream's num_options_spec.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each = t.describe, t.it, t.before_each
local clear, command, eval, eq, api = n.clear, n.command, n.eval, t.eq, n.api
local matches, pcall_err = t.matches, t.pcall_err

local function should_fail(opt, value, errmsg)
  matches(errmsg .. ':', pcall_err(command, 'setglobal ' .. opt .. '=' .. value))
  matches(errmsg .. ':', pcall_err(command, 'setlocal ' .. opt .. '=' .. value))
  matches(errmsg .. ':', pcall_err(api.nvim_set_option_value, opt, value, {}))
end

local function should_succeed(opt, value)
  command('setglobal ' .. opt .. '=' .. value)
  command('setlocal ' .. opt .. '=' .. value)
  api.nvim_set_option_value(opt, value, {})
  eq(value, api.nvim_get_option_value(opt, {}))
end

describe(':set validation', function()
  before_each(clear)

  it('numeric options keep to their ranges', function()
    should_succeed('shiftwidth', 9999)
    should_fail('shiftwidth', 10000, 'E474')
    should_succeed('softtabstop', 9999)
    should_fail('softtabstop', 10000, 'E474')
    should_fail('wrapmargin', -1, 'E487')
  end)

  -- The numeric fields inside these string options are read by getdigits(),
  -- whose strict arm used to abort the process on anything outside the
  -- target width -- reachable from a modeline, so a one-line denial of
  -- service. They saturate now; 'cinoptions' refuses an amount past 9999,
  -- and 'breakindentopt' (a dict option) one past an int.
  it('numbers inside string options saturate instead of aborting', function()
    local huge = '2147483648' -- INT_MAX + 1
    local vast = '99999999999999999999999' -- past intmax_t
    for _, value in ipairs({ huge, vast }) do
      matches('E474:', pcall_err(command, 'set cinoptions=>' .. value))
      -- A dict option's schema refuses a number that does not fit.
      matches('E474:', pcall_err(command, 'set breakindentopt=shift:' .. value .. ',min:' .. value))
      command('set spellsuggest=best,' .. value)
      command('set comments=s' .. value .. ':xx')
    end
    command('sign define regress text=xx')
    command('sign place ' .. huge .. ' line=1 name=regress buffer=1')
    command('breakadd file ' .. huge .. ' regress.vim')
    eq(2, eval('1 + 1'))
  end)

  -- 'rulerformat's leading %<n>( is that same number, kept as ru_wid, and
  -- comp_col() adds one to it before subtracting it from &columns.
  it("'rulerformat' with an INT_MAX width still redraws", function()
    command('set ruler rulerformat=%2147483647(x%)')
    command('redraw')
    eq(2, eval('1 + 1'))
  end)
end)
