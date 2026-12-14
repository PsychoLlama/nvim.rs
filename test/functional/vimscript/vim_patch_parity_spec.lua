-- Behaviour carried by Vim patches merged into upstream 0.13 that no upstream
-- test pins in a form this tree runs. Each case names the patch; the
-- expectations are the upstream v0.13.0 binary's.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()
local describe, it, before_each, finally = t.describe, t.it, t.before_each, t.finally

local eq = t.eq
local clear = n.clear
local exec = n.exec
local eval = n.eval
local api = n.api
local command = n.command
local exec_lua = n.exec_lua

describe('vim-patch parity', function()
  before_each(clear)

  -- 8.2.1603: getchar() takes any true value as "only peek".
  it('getchar() peeks for any non-zero argument', function()
    exec([[
      call feedkeys("xy", 't')
      let g:r = [getchar(2), getchar(1), getchar(-1), getchar(3), getcharstr(2)]
    ]])
    eq({ 120, 120, 120, 121, 'y' }, eval('g:r'))
  end)

  -- 9.2.0880: the height up to the cursor is measured to its byte column, so
  -- 'splitkeep' keeps the view behind multibyte text.
  it("'splitkeep' measures the cursor line to the byte column", function()
    api.nvim_set_option_value('lines', 30, {})
    api.nvim_set_option_value('columns', 80, {})
    exec([[
      set splitkeep=cursor
      call setline(1, repeat([repeat(nr2char(0x3042), 200)], 40))
      normal! G0100l
      redraw
      let g:r = [line('w0')]
      split | redraw | call add(g:r, line('w0'))
      close | redraw | call add(g:r, line('w0'))
      set ch=5 | redraw | call add(g:r, line('w0'))
    ]])
    eq({ 36, 39, 36, 37 }, eval('g:r'))
  end)

  -- 9.2.0769 (utf-16be is canonical) and 8.2.4439 ("iso8859" is latin1).
  it('canonicalizes encoding names', function()
    local names =
      { 'utf-16be', 'utf16be', 'UTF_16BE', 'iso8859', 'iso-8859', 'iso8859x', 'iso88592' }
    local got = {}
    for _, name in ipairs(names) do
      api.nvim_set_option_value('fileencoding', name, {})
      got[#got + 1] = api.nvim_get_option_value('fileencoding', {})
    end
    eq({ 'utf-16be', 'utf-16be', 'utf-16be', 'latin1', 'latin1', 'iso-8859x', 'iso-8859-2' }, got)
  end)

  -- 9.2.0581: a window that loses its quickfix buffer loses 'winfixheight'.
  it("deleting the quickfix buffer from a window clears 'winfixheight'", function()
    exec([[
      copen
      let g:r = [&winfixheight]
      enew
      call add(g:r, &winfixheight)
    ]])
    eq({ 1, 0 }, eval('g:r'))
  end)

  -- 9.2.1176: the 'backupcopy'=auto probe is a hidden swap file name.
  it("'backupcopy' auto probes with a hidden swap file name", function()
    local dir = t.tmpname(false)
    vim.uv.fs_mkdir(dir, 493)
    finally(function()
      n.rmdir(dir)
    end)
    local seen = exec_lua(function(d)
      local names = {}
      local fname = d .. '/Xprobe.txt'
      vim.fn.writefile({ 'a' }, fname)
      vim.cmd.edit(fname)
      vim.o.backupcopy = 'auto'
      vim.o.backupskip = ''
      local watcher = assert(vim.uv.new_fs_event())
      watcher:start(d, {}, function(_, name)
        names[name] = true
      end)
      vim.cmd.write()
      vim.wait(1000, function()
        return names['.4913.swp'] or names['4913']
      end)
      watcher:stop()
      return { names['.4913.swp'] == true, names['4913'] == true }
    end, dir)
    eq({ true, false }, seen)
  end)

  -- 8.2.2245: winrestcmd() puts a colon before each count.
  it('winrestcmd() puts a colon before each count', function()
    api.nvim_set_option_value('lines', 20, {})
    api.nvim_set_option_value('columns', 40, {})
    exec('split | resize 5')
    eq(
      ':1resize 5|vert :1resize 40|:2resize 12|vert :2resize 40|'
        .. ':1resize 5|vert :1resize 40|:2resize 12|vert :2resize 40|',
      eval('winrestcmd()')
    )
  end)

  -- 8.2.1888: no buffer, no evaluation of the line arguments.
  it('getbufline() of a missing buffer ignores its line arguments', function()
    eq({}, eval('getbufline(-1, [], 2)'))
    eq('', eval('getbufoneline(-1, [])'))
  end)

  -- 9.2.1227: the shell's vimglob() prints names with printf, not echo.
  it('expands a shell pattern matching a name that starts with a dash', function()
    finally(function()
      os.remove('-n')
    end)
    t.write_file('-n', '')
    command('set shell=sh')
    eq({ '-n', '-n' }, eval([[expand('-[n]{,}', 0, 1)]]))
  end)

  -- 9.2.0445: 'splitkeep' fixes the view after the window positions are
  -- recomputed for a new 'cmdheight'.
  it("'splitkeep' screen keeps a window that 'cmdheight' moves and shrinks", function()
    api.nvim_set_option_value('lines', 40, {})
    api.nvim_set_option_value('columns', 80, {})
    exec([=[
      set splitkeep=screen nowrap
      call setline(1, range(1, 300))
      split | split
      3wincmd w | resize 4 | normal! 150Gzt
      1wincmd w | normal! 100Gzt
      redraw
      let g:r = []
      for ch in [8, 1, 12]
        exe 'set ch=' . ch
        redraw
        call add(g:r, [line('w0', win_getid(3)), winheight(3), win_screenpos(3)[0]])
      endfor
    ]=])
    eq({ { 146, 1, 31 }, { 146, 8, 31 }, { 142, 1, 27 } }, eval('g:r'))
  end)

  -- 9.2.0794: a null second List is checked before the index.
  it('extend() with a null List ignores the index', function()
    eq({ 1 }, eval('extend([1], v:_null_list, 5)'))
    eq({ 1 }, eval('extendnew([1], v:_null_list, 5)'))
  end)

  -- 9.2.1131: the backtracking engine compiles [0-9a-fA-F] and its kin to
  -- the class nodes, which take a character's composing marks along;
  -- [a-z] and [a-zA-Z] stay collections (9.2.1134).
  it('backtracking engine matches spelled-out classes as class atoms', function()
    exec([[
      let s = "e\u0301t1\u0300"
      let g:r = []
      for p in ['[0-9a-fA-F]', '[0-9]', '[^0-7]', '[a-z]', '[a-zA-Z]']
        call add(g:r, matchstr(s, '\%#=1' .. p))
      endfor
    ]])
    eq({ 'e\204\129', '1\204\128', 'e\204\129', 'e', 'e' }, eval('g:r'))
  end)

  -- 9.2.1250: the collector marks the arguments of a pending :defer.
  it('garbage collection keeps the arguments of a pending :defer', function()
    exec([=[
      let v:testing = 1
      let g:r = []
      func Show(l, d)
        call add(g:r, [a:l, a:d])
      endfunc
      func F()
        defer Show([1, [2, 3]], {'a': [4]})
        call test_garbagecollect_now()
      endfunc
      call F()
    ]=])
    eq({ { { 1, { 2, 3 } }, { a = { 4 } } } }, eval('g:r'))
  end)
end)
