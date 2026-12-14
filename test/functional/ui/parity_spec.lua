-- UI behaviour carried by upstream 0.13 fixes that no upstream test pins.
-- Each case names the upstream commit; the expectations are the upstream
-- v0.13.0 binary's.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()
local Screen = require('test.functional.ui.screen')
local describe, it, before_each = t.describe, t.it, t.before_each

local clear = n.clear
local feed = n.feed
local api = n.api
local command = n.command
local write_file = t.write_file
local finally = t.finally

describe('UI parity', function()
  before_each(clear)

  -- 5e5cd87aa6: with ext_messages "match in file" has the whole width,
  -- where the 'showcmd' column leaves it no room at all.
  it("ext_messages: 'match in file' is not cut to the 'showcmd' column", function()
    local screen = Screen.new(40, 5, { ext_messages = true })
    write_file('Xparity_dictionary', 'foobar\n')
    finally(function()
      os.remove('Xparity_dictionary')
    end)
    command('set showcmd ruler dictionary=Xparity_dictionary complete=k')
    feed('ifoo<C-N>')
    screen:expect({
      grid = [[
        foobar^                                  |
        {1:~                                       }|*4
      ]],
      messages = {
        { content = { { 'match in file Xparity_dictionary' } }, kind = '' },
        { content = { { 'match in file Xparity_dictionary' } }, kind = '' },
      },
      showmode = { { '-- Keyword completion (^N^P) The only match', 5, 'ModeMsg' } },
      ruler = { { '0,1            All', 'MsgArea' } },
    })
  end)
end)
