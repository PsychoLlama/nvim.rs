local t = require('test.testutil')
local n = require('test.functional.testnvim')()
local Screen = require('test.functional.ui.screen')

local describe, it, before_each = t.describe, t.it, t.before_each
local assert_alive = n.assert_alive
local clear = n.clear
local feed = n.feed
local eq = t.eq
local exec_lua = n.exec_lua
local next_msg = n.next_msg
local NIL = vim.NIL
local pcall_err = t.pcall_err

--- Calls `vim.*` functions in a thread. Returns the results as an mpack-encoded table.
local vim_fns = [[
  return vim.mpack.encode({
    diff = vim.diff('Hello\n', 'Helli\n'),
    is_thread = vim.is_thread(),
    json = vim.json.decode(vim.json.encode({ 33, vim.NIL, 'text' })),
    mpack = vim.mpack.decode(vim.mpack.encode({ 33, vim.NIL, 'text' })),
    path_is_url = vim._core.path_is_url('deno:/a'),
    uri = vim.uri.to_fname('file:///a') .. vim.uri_to_fname('file:///b'),
    uv = vim.uv.version() >= 72961,
  })
]]
local vim_fns_expected = {
  diff = '@@ -1 +1 @@\n-Hello\n+Helli\n',
  is_thread = true,
  json = { 33, NIL, 'text' },
  mpack = { 33, NIL, 'text' },
  path_is_url = true,
  uri = '/a/b',
  uv = true,
}

describe('thread', function()
  local screen

  before_each(function()
    clear()
    screen = Screen.new(50, 10)
  end)

  it('non-string error()', function()
    exec_lua [[
      local thread = vim.uv.new_thread(function()
        error()
      end)
      vim.uv.thread_join(thread)
    ]]

    screen:expect([[
                                                        |
      {1:~                                                 }|*5
      {3:                                                  }|
      {9:Luv thread:}                                       |
      {9:nil}                                               |
      {6:Press ENTER or type command to continue}^           |
    ]])
    assert_alive()
  end)

  it('entry func is executed in protected mode', function()
    exec_lua [[
      local thread = vim.uv.new_thread(function()
        error('Error in thread entry func')
      end)
      vim.uv.thread_join(thread)
    ]]

    screen:expect([[
                                                        |
      {1:~                                                 }|*5
      {3:                                                  }|
      {9:Luv thread:}                                       |
      {9:[string "<nvim>"]:2: Error in thread entry func}   |
      {6:Press ENTER or type command to continue}^           |
    ]])
    assert_alive()
  end)

  it('callback is executed in protected mode', function()
    exec_lua [[
      local thread = vim.uv.new_thread(function()
        local timer = vim.uv.new_timer()
        local function ontimeout()
          timer:stop()
          timer:close()
          error('Error in thread callback')
        end
        timer:start(10, 0, ontimeout)
        vim.uv.run()
      end)
      vim.uv.thread_join(thread)
    ]]

    screen:expect([[
                                                        |
      {1:~                                                 }|*5
      {3:                                                  }|
      {9:Luv callback, thread:}                             |
      {9:[string "<nvim>"]:6: Error in thread callback}     |
      {6:Press ENTER or type command to continue}^           |
    ]])
    assert_alive()
  end)

  describe('print', function()
    it('works', function()
      exec_lua [[
        local thread = vim.uv.new_thread(function()
          print('print in thread')
        end)
        vim.uv.thread_join(thread)
      ]]

      screen:expect([[
        ^                                                  |
        {1:~                                                 }|*8
        print in thread                                   |
      ]])
    end)

    it('vim.inspect', function()
      exec_lua [[
        local thread = vim.uv.new_thread(function()
          print(vim.inspect({1,2}))
        end)
        vim.uv.thread_join(thread)
      ]]

      screen:expect([[
        ^                                                  |
        {1:~                                                 }|*8
        { 1, 2 }                                          |
      ]])
    end)
  end)

  it('vim.* functions', function()
    eq(
      vim_fns_expected,
      exec_lua(function()
        local result --- @type table?
        local async = assert(vim.uv.new_async(function(ret)
          result = vim.mpack.decode(ret)
        end))
        local thread = assert(vim.uv.new_thread(function(async_, code)
          async_:send(assert(loadstring(code))())
        end, async, vim_fns))
        vim.uv.thread_join(thread)
        vim.wait(2000, function()
          return result ~= nil
        end)
        async:close()
        return result
      end)
    )
  end)

  describe('vim.* (port)', function()
    before_each(function()
      clear()
      exec_lua [[
        Thread_Test = {}

        Thread_Test.entry_func = function(async, entry_str, args)
          local decoded_args = vim.mpack.decode(args)
          assert(loadstring(entry_str))(async, decoded_args)
        end

        function Thread_Test:do_test()
          local async
          local on_async = self.on_async
          async = vim.uv.new_async(function(ret)
            on_async(ret)
            async:close()
          end)
          local thread =
            vim.uv.new_thread(self.entry_func, async, self.entry_str, self.args)
          vim.uv.thread_join(thread)
        end

        Thread_Test.new = function(entry, on_async, ...)
          self = {}
          setmetatable(self, {__index = Thread_Test})
          self.args = vim.mpack.encode({...})
          self.entry_str = string.dump(entry)
          self.on_async = on_async
          return self
        end
      ]]
    end)

    -- A debug build checks every editor-state access for the main thread,
    -- so these fail there if the thread's functions reach editor state.
    it('diff with options and on_hunk', function()
      local refcount = exec_lua('return vim.api.nvim__stats().lua_refcount')
      exec_lua [[
        local entry = function(async)
          local hunks = {}
          local indices = vim.diff('a\nb\n', 'b\nc\n', { result_type = 'indices' })
          vim.diff('a\n', 'b\n', {
            on_hunk = function(...)
              hunks[#hunks + 1] = { ... }
            end,
          })
          local ok, err = pcall(vim.diff, 'a\n', 'b\n', { bogus = 1 })
          async:send(vim.mpack.encode({ indices, hunks, ok, err }))
        end
        local on_async = function(ret)
          vim.rpcnotify(1, 'result', vim.mpack.decode(ret))
        end
        local thread_test = Thread_Test.new(entry, on_async)
        thread_test:do_test()
      ]]

      eq({
        'notification',
        'result',
        { { { { 1, 1, 0, 0 }, { 2, 0, 2, 1 } }, { { 1, 1, 1, 1 } }, false, 'invalid key: bogus' } },
      }, next_msg())
      -- The callback's reference was the thread's, given back there.
      eq(refcount, exec_lua('return vim.api.nvim__stats().lua_refcount'))
    end)

    it('require of a module not preloaded', function()
      exec_lua [[
        local entry = function(async)
          local ok = pcall(require, 'no_such_module_anywhere')
          local found = vim.api.nvim__get_runtime({ 'lua/no_such_module_anywhere.lua' }, false, { is_lua = true })
          async:send(vim.mpack.encode({ ok, #found }))
        end
        local on_async = function(ret)
          vim.rpcnotify(1, 'result', vim.mpack.decode(ret))
        end
        local thread_test = Thread_Test.new(entry, on_async)
        thread_test:do_test()
      ]]

      eq({ 'notification', 'result', { { false, 0 } } }, next_msg())
    end)

    it('nvim__get_runtime reads the main search path', function()
      local main = exec_lua [[
        return vim.api.nvim__get_runtime({ 'lua/vim/_core/shared.lua' }, false, { is_lua = true })
      ]]
      eq(1, #main)
      exec_lua [[
        local entry = function(async)
          local found = vim.api.nvim__get_runtime({ 'lua/vim/_core/shared.lua' }, false, { is_lua = true })
          async:send(vim.mpack.encode(found))
        end
        local on_async = function(ret)
          vim.rpcnotify(1, 'result', vim.mpack.decode(ret))
        end
        local thread_test = Thread_Test.new(entry, on_async)
        thread_test:do_test()
      ]]

      eq({ 'notification', 'result', { main } }, next_msg())
    end)
  end)
end)

describe('threadpool', function()
  before_each(clear)

  it('with invalid argument', function()
    local status = pcall_err(
      exec_lua,
      [[
      local work = vim.uv.new_thread(function() end, function() end)
      work:queue({})
    ]]
    )

    eq([[Error: thread arg not support type 'function' at 1]], status)
  end)

  it('with invalid return value', function()
    local screen = Screen.new(50, 10)

    exec_lua [[
      local work = vim.uv.new_work(function() return {} end, function() end)
      work:queue()
    ]]

    screen:expect([[
                                                        |
      {1:~                                                 }|*5
      {3:                                                  }|
      {9:Luv thread:}                                       |
      {9:Error: thread arg not support type 'table' at 1}   |
      {6:Press ENTER or type command to continue}^           |
    ]])
  end)

  it('vim.* functions', function()
    eq(false, exec_lua('return vim.is_thread()'))
    eq(
      vim_fns_expected,
      exec_lua(function()
        local result --- @type table?
        local work = vim.uv.new_work(function(code)
          return assert(loadstring(code))()
        end, function(ret)
          result = vim.mpack.decode(ret)
        end)
        work:queue(vim_fns)
        vim.wait(2000, function()
          return result ~= nil
        end)
        return result
      end)
    )
  end)
end)
