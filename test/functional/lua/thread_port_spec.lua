-- Port-authored cases beside upstream's lua/thread_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()
local Screen = require('test.functional.ui.screen')

local describe, it, before_each = t.describe, t.it, t.before_each
local clear = n.clear
local eq = t.eq
local exec_lua = n.exec_lua
local next_msg = n.next_msg

describe('thread', function()
  local screen

  before_each(function()
    clear()
    screen = Screen.new(50, 10)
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
