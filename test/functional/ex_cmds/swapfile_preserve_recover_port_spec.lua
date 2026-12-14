-- Port-authored cases beside upstream's ex_cmds/swapfile_preserve_recover_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()
local Screen = require('test.functional.ui.screen')

local describe, it, before_each, after_each, finally =
  t.describe, t.it, t.before_each, t.after_each, t.finally
local uv = vim.uv
local eq, eval, expect, exec = t.eq, n.eval, n.expect, n.exec
local clear = n.clear
local command = n.command
local feed = n.feed
local fn = n.fn
local neq = t.neq
local nvim_prog = n.nvim_prog
local ok = t.ok
local rmdir = n.rmdir
local new_pipename = n.new_pipename
local pesc = vim.pesc
local skip = t.skip
local set_session = n.set_session
local mkdir = t.mkdir
local poke_eventloop = n.poke_eventloop
local api = n.api
local retry = t.retry
local write_file = t.write_file

describe("preserve and (R)ecover with custom 'directory'", function()
  local swapdir = uv.cwd() .. '/Xtest_recover_dir'
  local testfile = 'Xtest_recover_file1'
  -- Put swapdir at the start of the 'directory' list. #1836
  -- Note: `set swapfile` *must* go after `set directory`: otherwise it may
  -- attempt to create a swapfile in different directory.
  local init = [[
    set directory^=]] .. swapdir:gsub([[\]], [[\\]]) .. [[//
    set swapfile fileformat=unix undolevels=-1
  ]]

  local nvim0 --- @type test.Session
  before_each(function()
    nvim0 = n.new_session(false)
    set_session(nvim0)
    rmdir(swapdir)
    mkdir(swapdir)
  end)
  after_each(function()
    command('%bwipeout!')
    rmdir(swapdir)
  end)

  --- @return string
  local function setup_swapname()
    exec(init)
    command('edit! ' .. testfile)
    feed('isometext<esc>')
    exec('redir => g:swapname | silent swapname | redir END')
    return eval('g:swapname'):match('[^\n]*$')
  end

  local function test_recover(swappath1)
    -- Start another Nvim instance.
    local nvim2 =
      n.new_session(false, { args = { '-u', 'NONE', '-i', 'NONE', '--embed' }, merge = false })
    set_session(nvim2)

    exec(init)

    -- Use the "SwapExists" event to choose the (R)ecover choice at the dialog.
    command('autocmd SwapExists * let v:swapchoice = "r"')
    command('silent edit! ' .. testfile)
    exec('redir => g:swapname | silent swapname | redir END')

    local swappath2 = eval('g:swapname')

    expect('sometext')
    -- swapfile from session 1 should end in .swp
    eq(testfile .. '.swp', string.match(swappath1, '[^%%]+$'))
    -- swapfile from session 2 should end in .swo
    eq(testfile .. '.swo', string.match(swappath2, '[^%%]+$'))
    -- Verify that :swapname was not truncated (:help 'shortmess').
    ok(nil == string.find(swappath1, '%.%.%.'))
    ok(nil == string.find(swappath2, '%.%.%.'))
  end

  -- The round trip the swap file exists for, over a line set rather than
  -- over one word: what `:preserve` wrote is what `(R)ecover` reads back.
  -- The unit suite (`crates/nvim/tests/unit/memline.rs`) asserts the fields
  -- of block zero as they are *written*; this is the other half — the blocks
  -- after it — and it is the only place a whole buffer makes the trip.
  it('recovers every line, and block zero describes the crash', function()
    -- Its own file, because the cases around it assume theirs does not
    -- exist on disk, and block zero's inode and mtime are only worth
    -- asserting when it does.
    local recfile = 'Xtest_recover_file_lines'
    local lines = { 'one', 'two', '', 'a somewhat longer fourth line', 'five' }
    finally(function()
      os.remove(recfile)
    end)
    write_file(recfile, 'the version on disk\n')

    exec(init)
    command('edit! ' .. recfile)
    api.nvim_buf_set_lines(0, 0, -1, true, lines)
    exec('redir => g:swapname | silent swapname | redir END')
    local swappath1 = eval('g:swapname'):match('[^\n]*$')
    local pid1 = eval('getpid()')
    command('preserve')
    neq(nil, uv.fs_stat(swappath1))

    -- Block zero, read back by the editor's own reader while the process
    -- that wrote it is still alive. `swapinfo()` reports the string fields
    -- at their full field width, so each is cut at its terminator here.
    local info = eval(('swapinfo(%s)'):format(vim.inspect(swappath1)))
    local function upto_nul(text)
      return (text:gsub('%z.*$', ''))
    end
    eq(nil, info.error)
    eq('VIM 8.1', upto_nul(info.version))
    eq(pid1, info.pid)
    -- `dirty` is what makes the swap file worth offering: the buffer holds
    -- work that never reached the file.
    eq(1, info.dirty)
    local stat = uv.fs_stat(uv.cwd() .. '/' .. recfile)
    eq(stat.ino, info.inode)
    eq(math.floor(stat.mtime.sec), info.mtime)
    -- The name is stored absolute, but with the home directory folded to
    -- `~user/` — so that the same file reached from another machine over a
    -- network share is still recognised as the same file. The user name is
    -- spliced in after the tilde, which is the one place block zero shifts
    -- a string right inside its own field.
    local full = uv.cwd() .. '/' .. recfile
    local home = uv.os_homedir()
    local expected = full
    if home and vim.startswith(full, home .. '/') then
      expected = '~' .. uv.os_get_passwd().username .. full:sub(#home + 1)
    end
    eq(expected, upto_nul(info.fname))

    eq(0, vim.uv.kill(pid1, 'sigkill'))

    -- A second Nvim opens the same file and takes the (R)ecover choice.
    local nvim2 =
      n.new_session(false, { args = { '-u', 'NONE', '-i', 'NONE', '--embed' }, merge = false })
    set_session(nvim2)
    exec(init)
    command('autocmd SwapExists * let v:swapchoice = "r"')
    command('silent edit! ' .. recfile)
    eq(lines, api.nvim_buf_get_lines(0, 0, -1, true))
    -- Recovered rather than read: what came out of the swap file differs
    -- from what is on disk, so the buffer is modified.
    eq(1, eval('&modified'))
  end)

  -- A panic ends the process the way a deadly signal does
  -- (docs/panic-policy.md): the server writes its swap files out and aborts,
  -- the TUI client gives the terminal back and exits with the server's
  -- status, and the log has the panic's message. A panic on another thread
  -- hands the cleanup to the main thread, with the same result. A panic
  -- while a guard on the buffer is held (an edit, a memline walk, a match's
  -- pin on the memfile) leaves that guard held forever: the hook abandons
  -- it, or the sync would panic again on it and abort with nothing written.
  for _, case in ipairs({
    { at = 'main', name = 'main', where = 'in the server' },
    { at = 'thread', name = 'nvim__panic', where = 'off the main thread' },
    { at = 'edit', name = 'main', where = 'under a buffer edit' },
    { at = 'memline', name = 'main', where = 'under a memline walk' },
    { at = 'match', name = 'main', where = "under a match's memfile pin" },
  }) do
    local where = case.where
    it('panic ' .. where .. ' preserves the swap file and logs the message', function()
      local testlog = uv.cwd() .. '/Xtest_panic_log'
      finally(function()
        os.remove(testlog)
      end)
      local screen0 = Screen.new()
      local child_server = new_pipename()
      -- No core file: the abort is the point, and writing one (systemd-coredump)
      -- holds the exit for seconds under load.
      local job = fn.jobstart({
        'prlimit',
        '--core=0',
        nvim_prog,
        '-u',
        'NONE',
        '-i',
        'NONE',
        '--listen',
        child_server,
      }, {
        term = true,
        env = { VIMRUNTIME = os.getenv('VIMRUNTIME'), NVIM_LOG_FILE = testlog },
      })
      screen0:expect({ any = pesc('[No Name]') }) -- Wait for the child process to start.
      local child_session = n.connect(child_server)
      set_session(child_session)
      local swappath1 = setup_swapname()
      -- The insert is below 'updatecount', so only the hook's sync can have
      -- put it in the swap file.
      n.async_meths.nvim__panic('on purpose', case.at)
      set_session(nvim0)
      -- 128 + SIGABRT: the server aborted, and the client passes its status on.
      -- Wait on the exit itself, not a screen timeout.
      eq({ 134 }, fn.jobwait({ job }, 120000))
      screen0:expect({ any = '%[Process exited 134%]' })
      t.assert_log(
        'panic: thread .' .. case.name .. '. panicked at .*\nnvim__panic: on purpose',
        testlog,
        1000
      )
      neq(nil, uv.fs_stat(swappath1))
      test_recover(swappath1)
    end)
  end

  -- A Rust allocation that fails takes upstream's E41 way out, not the
  -- standard library's bare abort: swap files written, terminal given
  -- back, exit 1, a line in the log (docs/panic-policy.md).
  it('allocation failure in the server preserves the swap file', function()
    -- Under ASan the child reserves terabytes of shadow up front, which the
    -- cap refuses before the editor starts.
    skip(t.is_asan(), 'the address-space cap does not fit ASan')
    local testlog = uv.cwd() .. '/Xtest_oom_log'
    finally(function()
      os.remove(testlog)
    end)
    local screen0 = Screen.new()
    local child_server = new_pipename()
    -- The client is capped, and its server inherits the cap.
    fn.jobstart({
      'prlimit',
      '--as=' .. 1024 * 1024 * 1024,
      nvim_prog,
      '-u',
      'NONE',
      '-i',
      'NONE',
      '--listen',
      child_server,
    }, {
      term = true,
      env = { VIMRUNTIME = os.getenv('VIMRUNTIME'), NVIM_LOG_FILE = testlog },
    })
    screen0:expect({ any = pesc('[No Name]') }) -- Wait for the child process to start.
    local child_session = n.connect(child_server)
    set_session(child_session)
    local swappath1 = setup_swapname()
    -- A 2 GB Blob, past the cap: one Rust allocation the allocator refuses.
    n.async_meths.nvim_command('let g:big = repeat(0z01, 2000000000)')
    set_session(nvim0)
    screen0:expect({ any = '%[Process exited 1%]' })
    t.assert_log('out of memory: thread .main. failed to allocate 2000000000 bytes', testlog, 100)
    neq(nil, uv.fs_stat(swappath1))
    test_recover(swappath1)
  end)

  for _, ext in ipairs({ false, true }) do
  end
end)

describe('quitting swapfile dialog on startup stops TUI properly', function()
  local swapdir = uv.cwd() .. '/Xtest_swapquit_dir'
  local testfile = 'Xtest_swapquit_file1'
  local otherfile = 'Xtest_swapquit_file2'
  -- Put swapdir at the start of the 'directory' list. #1836
  -- Note: `set swapfile` *must* go after `set directory`: otherwise it may
  -- attempt to create a swapfile in different directory.
  local init_dir = [[set directory^=]] .. swapdir:gsub([[\]], [[\\]]) .. [[//]]
  local init_set = [[set swapfile fileformat=unix nomodified undolevels=-1 nohidden]]

  before_each(function()
    clear({ args = { '--cmd', init_dir, '--cmd', init_set } })
    rmdir(swapdir)
    mkdir(swapdir)
    write_file(
      testfile,
      [[
      first
      second
      third

    ]]
    )
    command('edit! ' .. testfile)
    feed('Gisometext<esc>')
    poke_eventloop()
    clear() -- Leaves a swap file behind
    -- Tall enough that the E325 dialog never pages: it names the swap file
    -- (cwd twice over, with `//`) three times, so its height grows with
    -- the length of the run directory, and a "-- More --" hides the prompt.
    api.nvim_ui_attach(80, 50, {})
  end)
  after_each(function()
    rmdir(swapdir)
    os.remove(testfile)
    os.remove(otherfile)
  end)

  it('server exits when its client dies at a "-- More --" prompt', function()
    -- Short enough that the dialog pages.
    api.nvim_ui_detach()
    api.nvim_ui_attach(80, 10, {})
    local chan = fn.jobstart(
      { nvim_prog, '-u', 'NONE', '-i', 'NONE', '--cmd', init_dir, '--cmd', init_set, testfile },
      {
        term = true,
        env = { VIMRUNTIME = os.getenv('VIMRUNTIME') },
      }
    )
    retry(nil, nil, function()
      eq('-- More --', eval("getline('$')->trim(' ', 2)"))
    end)
    local client_pid = fn.jobpid(chan)
    local server_pid = api.nvim_get_proc_children(client_pid)[1]
    -- The client goes without a word, as when its terminal is closed. The
    -- server must not wait at its exit for a key to dismiss the E325 error
    -- nobody can see.
    uv.kill(client_pid, 'sigkill')
    retry(nil, 5000, function()
      eq(nil, (uv.kill(server_pid, 0)))
    end)
  end)
end)
