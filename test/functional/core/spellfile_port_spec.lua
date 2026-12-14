-- Port-authored cases beside upstream's core/spellfile_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each, after_each = t.describe, t.it, t.before_each, t.after_each
local eq = t.eq
local clear = n.clear
local api = n.api
local fn = n.fn
local rmdir = n.rmdir
local write_file = t.write_file
local mkdir = t.mkdir

local testdir = 'Xtest-functional-spell-spellfile.d'

describe('spellfile', function()
  before_each(function()
    clear({ env = { XDG_DATA_HOME = testdir .. '/xdg_data' } })
    rmdir(testdir)
    mkdir(testdir)
    mkdir(testdir .. '/spell')
  end)
  after_each(function()
    rmdir(testdir)
  end)
  --                   ┌ Magic string (#VIMSPELLMAGIC)
  --                   │       ┌ Spell file version (#VIMSPELLVERSION)
  local spellheader = 'VIMspell\050'

  describe('a shared sub-tree', function()
    local function be3(v)
      return string.char(math.floor(v / 65536) % 256, math.floor(v / 256) % 256, v % 256)
    end
    local function be4(v)
      return '\000' .. be3(v)
    end
    -- A case-folded tree whose root has 'a' and 'b'. 'a' leads down a chain
    -- of `depth` nodes on 'c' ending in a word; 'b' leads to one node whose
    -- 'c' names, by index, the chain node `ref` (an index into the tree)
    -- instead of a sub-tree of its own. `after` is the byte the reference
    -- hangs under.
    -- Each tree gets a language of its own: a loaded spell file is kept
    -- by name, so rewriting the same file would not be read again.
    local loaded = 0
    local function load(depth, ref, after)
      loaded = loaded + 1
      local lang = 'x' .. string.char(96 + loaded)
      local nodes = { '\002ab' }
      local starts = {}
      local at = 3
      for _ = 1, depth do
        starts[#starts + 1] = at
        nodes[#nodes + 1] = '\001c'
        at = at + 2
      end
      nodes[#nodes + 1] = '\001\000'
      at = at + 2
      nodes[#nodes + 1] = '\001\001' .. be3(ref(starts)) .. (after or 'c')
      at = at + 2
      write_file(
        testdir .. '/spell/' .. lang .. '.utf-8.spl',
        spellheader .. '\255' .. be4(at) .. table.concat(nodes) .. be4(0) .. be4(0),
        true
      )
      api.nvim_set_option_value('runtimepath', testdir, {})
      api.nvim_set_option_value('spelllang', lang, {})
    end
    local function loads(...)
      load(...)
      n.command('set spell')
    end

    it('is read where a finished node starts', function()
      -- 'b' shares the chain's second node: "acc" and "bcc" are words.
      loads(2, function(s)
        return s[2]
      end)
      eq({ '', '' }, fn.spellbadword('acc bcc'))
      eq('bc', fn.spellbadword('bc')[1])
    end)

    -- Each of these loads, as upstream's do: the walks over the tree are
    -- what is bounded (by index and by MAXWLEN depth), so none of them
    -- indexes past the tree or goes round a cycle for good.
    it('loads anywhere else, and the walks over it stay bounded', function()
      local function walks(dump_error)
        fn.spellbadword('acc bcc abc')
        fn.spellsuggest('acx', 5)
        if dump_error then
          eq(dump_error, t.pcall_err(n.command, 'silent spelldump'))
          n.command('bwipe!')
        else
          n.command('silent spelldump | bwipe!')
        end
        eq(2, n.eval('1 + 1'))
        n.command('set nospell')
      end
      -- Into the middle of a node: its byte 'c' read as a child count would
      -- make :spelldump walk 99 children a level (upstream crashes there),
      -- so it stops with an error instead.
      loads(2, function(s)
        return s[1] + 1
      end)
      walks('Vim(spelldump):E759: Format error in spell file')
      -- The root, still being read: a cycle.
      loads(2, function()
        return 0
      end)
      walks()
      -- Under a NUL, which makes it a word end.
      loads(2, function(s)
        return s[2]
      end, '\000')
      walks()
      -- Hung one level deeper than it was read, the word ending under it
      -- would pass the 254 letters a word may have; one node down it fits.
      loads(253, function(s)
        return s[1]
      end)
      walks()
      loads(253, function(s)
        return s[2]
      end)
      walks()
    end)
  end)

  -- `REP`'s two-byte count goes up to 65535, and so may an item's index
  -- into the list: `:mkspell` writes such lists itself. The per-byte start
  -- index and the suggestion walk's cursor were 16-bit, so the load
  -- refused to believe it (a panic) and upstream's walk wraps negative.
  it('reads and suggests from a REP list of more than 32767 items', function()
    local count = 33000
    local items = {}
    for i = 1, count do
      items[i] = '\006' .. ('a%05d'):format(i) .. '\001z'
    end
    -- The one item for 'x', past index 32767: "xq" is "ab", the only word.
    items[#items + 1] = '\002xq\002ab'
    local rep = string.char(math.floor((count + 1) / 256), (count + 1) % 256) .. table.concat(items)
    local function be4(v)
      return string.char(0, math.floor(v / 65536) % 256, math.floor(v / 256) % 256, v % 256)
    end
    write_file(
      testdir .. '/spell/en.utf-8.spl',
      spellheader
        .. '\004\000'
        .. be4(#rep)
        .. rep
        .. '\255'
        .. be4(6)
        .. '\001a\001b\001\000'
        .. be4(0)
        .. be4(0),
      true
    )
    api.nvim_set_option_value('runtimepath', testdir, {})
    api.nvim_set_option_value('spelllang', 'en', {})
    n.command('set spell')
    eq({ '', '' }, fn.spellbadword('ab'))
    eq('ab', fn.spellsuggest('xq', 5)[1])
  end)
end)
