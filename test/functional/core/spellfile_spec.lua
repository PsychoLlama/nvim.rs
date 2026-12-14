local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each, after_each = t.describe, t.it, t.before_each, t.after_each
local eq = t.eq
local pcall_err = t.pcall_err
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
  it('errors out when prefcond section is truncated', function()
    api.nvim_set_option_value('runtimepath', testdir, {})
    -- stylua: ignore
    write_file(testdir .. '/spell/en.ascii.spl',
    --                         ┌ Section identifier (#SN_PREFCOND)
    --                         │   ┌ Section flags (#SNF_REQUIRED or zero)
    --                         │   │   ┌ Section length (4 bytes, MSB first)
               spellheader .. '\003\001\000\000\000\003'
    --             ┌ Number of regexes in section (2 bytes, MSB first)
    --             │       ┌ Condition length (1 byte)
    --             │       │   ┌ Condition regex (missing!)
               .. '\000\001\001')
    api.nvim_set_option_value('spelllang', 'en', {})
    t.matches('Vim%(set%):E758: Truncated spell file', pcall_err(n.command, 'set spell'))
  end)
  it('errors out when prefcond regexp contains NUL byte', function()
    api.nvim_set_option_value('runtimepath', testdir, {})
    -- stylua: ignore
    write_file(testdir .. '/spell/en.ascii.spl',
    --                         ┌ Section identifier (#SN_PREFCOND)
    --                         │   ┌ Section flags (#SNF_REQUIRED or zero)
    --                         │   │   ┌ Section length (4 bytes, MSB first)
               spellheader .. '\003\001\000\000\000\008'
    --             ┌ Number of regexes in section (2 bytes, MSB first)
    --             │       ┌ Condition length (1 byte)
    --             │       │   ┌ Condition regex
    --             │       │   │       ┌ End of sections marker
               .. '\000\001\005ab\000cd\255'
    --             ┌ LWORDTREE tree length (4 bytes)
    --             │               ┌ KWORDTREE tree length (4 bytes)
    --             │               │               ┌ PREFIXTREE tree length
               .. '\000\000\000\000\000\000\000\000\000\000\000\000')
    api.nvim_set_option_value('spelllang', 'en', {})
    t.matches('Vim%(set%):E759: Format error in spell file', pcall_err(n.command, 'set spell'))
  end)
  it('errors out when region contains NUL byte', function()
    api.nvim_set_option_value('runtimepath', testdir, {})
    -- stylua: ignore
    write_file(testdir .. '/spell/en.ascii.spl',
    --                         ┌ Section identifier (#SN_REGION)
    --                         │   ┌ Section flags (#SNF_REQUIRED or zero)
    --                         │   │   ┌ Section length (4 bytes, MSB first)
               spellheader .. '\000\001\000\000\000\008'
    --             ┌ Regions  ┌ End of sections marker
               .. '01234\00067\255'
    --             ┌ LWORDTREE tree length (4 bytes)
    --             │               ┌ KWORDTREE tree length (4 bytes)
    --             │               │               ┌ PREFIXTREE tree length
               .. '\000\000\000\000\000\000\000\000\000\000\000\000')
    api.nvim_set_option_value('spelllang', 'en', {})
    t.matches('Vim%(set%):E759: Format error in spell file', pcall_err(n.command, 'set spell'))
  end)
  it('errors out when SAL section contains NUL byte', function()
    api.nvim_set_option_value('runtimepath', testdir, {})
    -- stylua: ignore
    write_file(testdir .. '/spell/en.ascii.spl',
    --                         ┌ Section identifier (#SN_SAL)
    --                         │   ┌ Section flags (#SNF_REQUIRED or zero)
    --                         │   │   ┌ Section length (4 bytes, MSB first)
               spellheader .. '\005\001\000\000\000\008'
    --             ┌ salflags
    --             │   ┌ salcount (2 bytes, MSB first)
    --             │   │       ┌ salfromlen (1 byte)
    --             │   │       │   ┌ Special character
    --             │   │       │   │┌ salfrom (should not contain NUL)
    --             │   │       │   ││   ┌ saltolen
    --             │   │       │   ││   │   ┌ salto
    --             │   │       │   ││   │   │┌ End of sections marker
               .. '\000\000\001\0024\000\0017\255'
    --             ┌ LWORDTREE tree length (4 bytes)
    --             │               ┌ KWORDTREE tree length (4 bytes)
    --             │               │               ┌ PREFIXTREE tree length
               .. '\000\000\000\000\000\000\000\000\000\000\000\000')
    api.nvim_set_option_value('spelllang', 'en', {})
    t.matches('Vim%(set%):E759: Format error in spell file', pcall_err(n.command, 'set spell'))
  end)
  it('errors out when spell header contains NUL bytes', function()
    api.nvim_set_option_value('runtimepath', testdir, {})
    write_file(testdir .. '/spell/en.ascii.spl', spellheader:sub(1, -3) .. '\000\000')
    api.nvim_set_option_value('spelllang', 'en', {})
    t.matches(
      'Vim%(set%):E757: This does not look like a spell file',
      pcall_err(n.command, 'set spell')
    )
  end)

  it('can be set to a relative path', function()
    local fname = testdir .. '/spell/spell.add'
    api.nvim_set_option_value('spellfile', fname, {})
  end)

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

  it('can be set to an absolute path', function()
    local fname = fn.fnamemodify(testdir .. '/spell/spell.add', ':p')
    api.nvim_set_option_value('spellfile', fname, {})
  end)

  it('uses the current mkspellmem limits for each build', function()
    local words = testdir .. '/words'
    write_file(words, 'one\ntwo\nthree\n')
    for _, case in ipairs({
      { '16,16,1', 2 }, -- Compress while reading and at the end.
      { '1000,50,10', 1 }, -- Compress only at the end.
    }) do
      api.nvim_set_option_value('mkspellmem', case[1], {})
      local output = n.exec_capture('mkspell! ' .. testdir .. '/spell/test.spl ' .. words)
      local _, count = output:gsub('Compressed case%-folded:', '')
      eq(case[2], count)
    end
  end)

  describe('default location', function()
    it("is stdpath('data')/site/spell/en.utf-8.add", function()
      n.command('set spell')
      n.insert('abc')
      n.feed('zg')
      eq(
        ('%s/site/spell/en.utf-8.add'):format(fn.stdpath('data')),
        api.nvim_get_option_value('spellfile', {})
      )
    end)

    it("is not set if stdpath('data') is not writable", function()
      n.command('set spell')
      fn.writefile({ '' }, testdir .. '/xdg_data')
      n.insert('abc')
      eq("Vim(normal):E764: Option 'spellfile' is not set", pcall_err(n.command, 'normal! zg'))
    end)

    it("is not set if 'spelllang' is not set", function()
      n.command('set spell spelllang=')
      n.insert('abc')
      eq("Vim(normal):E764: Option 'spellfile' is not set", pcall_err(n.command, 'normal! zg'))
    end)

    it('accepts overwrites on midword and syllable section, errors on memory leak', function()
      api.nvim_set_option_value('runtimepath', testdir, {})
      -- stylua: ignore

      -- Set SN_MIDWORD and SN_SYLLABLE twice so the loader overwrites lp->sl_midword. Should
      -- not leak memory.
      write_file(testdir .. '/spell/en.ascii.spl',
                 spellheader
    --            ┌ Section identifier (#SN_MIDWORD)
    --            │   ┌ Section flags (#SNF_REQUIRED or zero)
    --            │   │   ┌ Section length (4 bytes, MSB first)
              .. '\002\001\000\000\000\003abc'  -- SN_MIDWORD (midword = "abc")
              .. '\002\001\000\000\000\003def'  -- Overwrites SN_MIDWORD (midword = "def")
    --            ┌ Section identifier (#SN_SYLLABLE)
    --            │   ┌ Section flags (#SNF_REQUIRED or zero)
    --            │   │   ┌ Section length (4 bytes, MSB first)
              .. '\009\001\000\000\000\003ghi'  -- SN_SYLLABLE (syllable = "ghi")
              .. '\009\001\000\000\000\003jib'  -- Overwrites SN_SYLLABLE (syllable = "jib")
              .. '\255'                         -- End of sections marker
              .. '\000\000\000\000'             -- LWORDTREE len
              .. '\000\000\000\000'             -- KWORDTREE len
              .. '\000\000\000\000'             -- PREFIXTREE len
      )

      api.nvim_set_option_value('spelllang', 'en', {})
      n.command('set spell') -- Should not error
      eq(true, api.nvim_get_option_value('spell', {}))
    end)
  end)
end)
