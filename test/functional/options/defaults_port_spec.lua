-- Port-authored cases beside upstream's options/defaults_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

--
-- Tests for default options and environment decisions.
--
-- See editor/defaults_spec.lua for default autocmds, mappings, commands, and menus.
--

local t = require('test.testutil')
local n = require('test.functional.testnvim')()
local ProcStream = require('test.client.uv_stream').ProcStream

local describe, it, before_each, after_each, finally =
  t.describe, t.it, t.before_each, t.after_each, t.finally
local clear = n.clear
local eq = t.eq
local fn = n.fn
local mkdir = t.mkdir
local rmdir = n.rmdir
local check_close = n.check_close
local is_os = t.is_os

local testlog = 'Xtest-defaults-log'

describe('startup defaults', function()
  describe('$VIMRUNTIME', function()
    -- A binary installed as <prefix>/bin/nvim finds <prefix>/share/nvim/runtime
    -- before the directory baked in at build time. 'helpfile' is still unset
    -- when $VIMRUNTIME is first resolved, and must not be taken for an empty
    -- value that rules the exe-relative path out.
    local prefix = n.nvim_dir .. '/../Xtest-exe-relative'

    after_each(function()
      rmdir(prefix)
    end)

    it('is found relative to the executable when unset', function()
      t.skip(is_os('win'), 'hard link and symlink setup is POSIX-only')
      mkdir(prefix)
      mkdir(prefix .. '/bin')
      mkdir(prefix .. '/share')
      mkdir(prefix .. '/share/nvim')
      -- A hard link, not a symlink: v:progpath is the resolved executable.
      assert(vim.uv.fs_link(n.nvim_prog, prefix .. '/bin/nvim'))
      local runtime = assert(vim.uv.fs_realpath('runtime'))
      assert(vim.uv.fs_symlink(runtime, prefix .. '/share/nvim/runtime'))

      local env = {} --- @type string[]
      for k, v in pairs(vim.uv.os_environ()) do
        if k ~= 'VIMRUNTIME' and k ~= 'VIM' then
          env[#env + 1] = k .. '=' .. v
        end
      end
      local proc = ProcStream.spawn({
        prefix .. '/bin/nvim',
        '--clean',
        '--headless',
        '-c',
        [[lua io.stdout:write(vim.fn.expand('$VIMRUNTIME'))]],
        '-c',
        'qa!',
      }, env)
      proc.collect_text = true
      proc:read_start()
      proc:wait()
      proc:close()
      eq(0, proc.status, proc.stderr)
      eq(assert(vim.uv.fs_realpath(prefix)) .. '/share/nvim/runtime', proc.stdout)
    end)
  end)
end)

describe('stdpath()', function()
  after_each(function()
    check_close()
    os.remove(testlog)
  end)

  -- Upstream builds the directory in a 1 KiB scratch buffer and asserts the
  -- name leaves room; nothing here is a fixed buffer.
  it('$NVIM_APPNAME longer than a scratch buffer', function()
    local appname = ('abcdefgh/'):rep(150) .. 'x'
    clear({ args_rm = { '--listen' }, env = { NVIM_APPNAME = appname, XDG_DATA_HOME = '/x' } })
    eq('/x/' .. appname, t.fix_slashes(fn.stdpath('data')))
  end)
end)
