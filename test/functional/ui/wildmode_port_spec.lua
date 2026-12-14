-- Port-authored cases beside upstream's ui/wildmode_spec.lua, which stays
-- verbatim.
--
-- With "tagfile" in 'wildoptions' (the default) a tag match packs the tag's
-- name, kind and file, each after a NUL. Upstream's C strings stop at the
-- first NUL, so the popup menu and the command line show the name only.
-- Every value below was read off upstream's v0.13.0 binary.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()
local Screen = require('test.functional.ui.screen')

local describe, it, before_each, finally = t.describe, t.it, t.before_each, t.finally
local clear = n.clear
local command = n.command
local feed = n.feed
local fn = n.fn
local eq = t.eq

describe('tag completion with wildoptions=tagfile', function()
  before_each(clear)

  it('shows each tag by name in the popup menu', function()
    t.write_file(
      'Xwildtags',
      '!_TAG_FILE_ENCODING\tutf-8\t//\n'
        .. 'bar\tXwildfile\t/^bar$/;"\tк\n'
        .. 'foo\tXwildfile\t/^foo$/;"\tf\n'
    )
    finally(function()
      os.remove('Xwildtags')
    end)
    local screen = Screen.new(40, 6)
    command('set tags=Xwildtags wildoptions=pum,tagfile')
    feed(':tag <Tab>')
    screen:expect([[
                                              |
      {1:~                                       }|*2
      {1:~   }{12: bar            }{1:                    }|
      {1:~   }{4: foo            }{1:                    }|
      :tag bar^                                |
    ]])
    feed('<Tab>')
    eq('tag foo', fn.getcmdline())
    feed('<Esc>')
    eq('n', fn.mode())
  end)
end)
