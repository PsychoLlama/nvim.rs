-- Port-authored cases beside upstream's shada/registers_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

-- ShaDa registers saving/reading support
local t = require('test.testutil')
local n = require('test.functional.testnvim')()
local t_shada = require('test.functional.shada.testutil')

local describe, it, before_each, after_each = t.describe, t.it, t.before_each, t.after_each
local nvim_command, fn, eq = n.command, n.fn, t.eq
local reset, clear = t_shada.reset, t_shada.clear
local expect_exit = n.expect_exit

local setreg = function(name, contents, typ)
  if type(contents) == 'string' then
    contents = { contents }
  end
  fn.setreg(name, contents, typ)
end

local getreg = function(name)
  return {
    fn.getreg(name, 1, 1),
    fn.getregtype(name),
  }
end

describe('ShaDa support code', function()
  before_each(reset)
  after_each(clear)

  it('dumps and restores an empty blockwise register', function()
    -- Its width is -1 (one less than the block's): it used to end the
    -- editor on the way out, while writing the ShaDa file.
    setreg('e', { '' }, 'b')
    expect_exit(nvim_command, 'qall')
    reset()
    eq({ { '' }, '\0220' }, getreg('e'))
  end)

  it('reads a register width that does not fit as C does', function()
    local fname = t.tmpname()
    local entry = vim.mpack.encode({ n = ('w'):byte(), rc = { 'abc' }, rt = 2, rw = -1 })
    t.write_file(
      fname,
      vim.mpack.encode(5) .. vim.mpack.encode(0) .. vim.mpack.encode(#entry) .. entry,
      true
    )
    nvim_command('rshada! ' .. fname)
    os.remove(fname)
    eq({ { 'abc' }, '\0220' }, getreg('w'))
  end)
end)
