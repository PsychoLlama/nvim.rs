-- Port-authored cases beside upstream's ui/messages_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()
local Screen = require('test.functional.ui.screen')

local describe, it, before_each, after_each, pending, finally =
  t.describe, t.it, t.before_each, t.after_each, t.pending, t.finally
local clear, feed = n.clear, n.feed
local command = n.command

describe('ui/builtin messages', function()
  local screen
  before_each(function()
    clear()
    screen = Screen.new(60, 7, { rgb = true, ext_popupmenu = true })
    screen:add_extra_attr_ids {
      [100] = { background = Screen.colors.LightRed },
      [101] = { background = Screen.colors.Grey20 },
      [102] = { foreground = Screen.colors.Magenta1, bold = true },
    }
  end)
end)

describe('ui/ext_messages', function()
  local screen

  before_each(function()
    clear { args_rm = { '--headless' }, args = { '--cmd', 'set shortmess-=I' } }
    screen = Screen.new(80, 24, { rgb = true, ext_messages = true, ext_popupmenu = true })
  end)
end)

-- msg_may_trunc() drops the *head* of a message that does not fit the message
-- area, replacing the last dropped character with '<'.  Nothing reaches it but
-- msg_trunc() (":file" and friends) and one fileio.c site, and it does nothing
-- below `room` = (Rows - cmdline_row - 1) * Columns + sc_col - 1 -- 39 cells on
-- the 40x8 screen below.  No differential sweep can drive it, so these cases
-- are the only cover its four decisions have.
describe('msg_may_trunc', function()
  local screen

  before_each(function()
    clear()
    screen = Screen.new(40, 8)
    -- 'T' would let msg_strtrunc() truncate the middle first and hide which of
    -- the two truncations ran.
    command('set shortmess+=t shortmess-=T')
  end)

  local function file_msg(name)
    command('edit! ' .. name)
    command('file')
  end

  it('truncates only once the message outgrows the message area', function()
    -- 39 bytes: exactly `room`, kept whole.
    file_msg(('b'):rep(8))
    screen:expect([[
      ^                                        |
      {1:~                                       }|*6
      "bbbbbbbb" [New] --No lines in buffer-- |
    ]])
    -- 40 bytes: one over, so the head goes and '<' takes its place.
    file_msg(('b'):rep(9))
    screen:expect([[
      ^                                        |
      {1:~                                       }|*6
      <bbbbbbbb" [New] --No lines in buffer-- |
    ]])
  end)

  it("does not truncate the head without 'shortmess' t", function()
    -- 'T' back on, because a message this long has to be truncated somehow to
    -- stay off the hit-enter prompt -- `room` is one short of a screen line.
    -- msg_strtrunc() takes it out of the middle, which is exactly the answer
    -- that says msg_may_trunc() did nothing.
    command('set shortmess-=t shortmess+=T')
    file_msg(('b'):rep(9))
    screen:expect([[
      ^                                        |
      {1:~                                       }|*6
      "bbbbbbbbb" [New] ... lines in buffer-- |
    ]])
  end)

  it('measures cells, not bytes', function()
    -- 43 bytes but 39 cells: over `room` by strlen() and inside it by width,
    -- which is the early return the byte test alone would miss.
    file_msg(('\228\184\128'):rep(4))
    screen:expect([[
      ^                                        |
      {1:~                                       }|*6
      "一一一一" [New] --No lines in buffer-- |
    ]])
    -- 41 cells: genuinely too wide, and the head goes a whole character at a
    -- time.
    file_msg(('\228\184\128'):rep(5))
    screen:expect([[
      ^                                        |
      {1:~                                       }|*6
      <一一一一" [New] --No lines in buffer-- |
    ]])
  end)

  it('keeps the whole message under ext_messages', function()
    clear()
    screen = Screen.new(40, 8, { ext_messages = true })
    command('set shortmess+=t')
    command('edit! ' .. ('b'):rep(9))
    command('file')
    screen:expect({
      grid = [[
        ^                                        |
        {1:~                                       }|*7
      ]],
      messages = {
        {
          content = { { '"bbbbbbbbb" [New] --No lines in buffer--' } },
          history = true,
          kind = '',
        },
      },
    })
  end)
end)

-- wait_return()'s tail treats ':', '?' and '/' specially: the key is put back
-- in the typeahead, and because the command line it opens is about to draw
-- over the prompt anyway, cmdline_row moves down to msg_row and skip_redraw
-- suppresses the one redraw_later() the tail would otherwise queue.  Nothing
-- else in the suite snapshots the screen while that command line is open, so
-- these cases are the only cover the arm has.
describe('wait_return', function()
  local screen

  before_each(function()
    clear()
    screen = Screen.new(40, 8)
  end)

  -- The prompt itself takes a line (hit_return_msg() starts a new one when
  -- anything was output), so msg_row has moved past the cmdline_row set on the
  -- way in.  Without the arm the command line would be drawn a line higher,
  -- over the last line of the message.
  for _, key in ipairs({ ':', '/', '?' }) do
    it("opens a command line below the prompt for '" .. key .. "'", function()
      feed(':echo "one\\ntwo"<CR>')
      feed(key)
      screen:expect(([[
                                                |
        {1:~                                       }|*3
        {3:                                        }|
        one                                     |
        two                                     |
        %s^                                       |
      ]]):format(key))
    end)
  end
end)
