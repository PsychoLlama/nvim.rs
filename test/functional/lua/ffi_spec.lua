local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each, pending = t.describe, t.it, t.before_each, t.pending
local eq = t.eq
local exec_lua = n.exec_lua
local clear = n.clear

before_each(clear)

describe('ffi.cdef', function()
  it('can use Neovim core functions', function()
    if not exec_lua("return pcall(require, 'ffi')") then
      pending('N/A: missing LuaJIT FFI')
    end

    eq(
      12,
      exec_lua(function()
        local ffi = require('ffi')

        ffi.cdef [[
        typedef struct window_S win_T;
        int win_col_off(win_T *wp);
        extern win_T *curwin;
      ]]

        vim.cmd('set number numberwidth=4 signcolumn=yes:4')

        return ffi.C.win_col_off(ffi.C.curwin)
      end)
    )

    -- Check that extern symbols are exported and accessible
    eq(
      true,
      exec_lua(function()
        local ffi = require('ffi')

        ffi.cdef('uint64_t display_tick;')

        return ffi.C.display_tick >= 0
      end)
    )
  end)
end)
