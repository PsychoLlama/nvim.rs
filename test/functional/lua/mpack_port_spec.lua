-- Port-authored cases beside upstream's lua/mpack_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

-- Test suite for testing interactions with API bindings
local t = require('test.testutil')
local n = require('test.functional.testnvim')()

local describe, it, before_each = t.describe, t.it, t.before_each
local clear = n.clear
local eq = t.eq
local exec_lua = n.exec_lua

describe('lua vim.mpack', function()
  before_each(clear)

  it('raises what an ext handler raises, and stays busy after', function()
    eq(
      {
        { false, 'extboom' },
        {
          false,
          'Unpacker instance already working. Use another Unpacker or mpack.decode() if you need to decode from the ext handler',
        },
        { false, 'binboom' },
        { false, 'pboom' },
        { false, 'the first result from ext packer must be an integer between 0 and 127' },
        { false, 'the second result from ext packer must be a string' },
        { false, "can't serialize object of type 6" },
      },
      exec_lua(function()
        local function try(f, ...)
          local ok, err = pcall(f, ...)
          return { ok, (tostring(err):gsub('^[^:]*:%d+: ', '')) }
        end
        local ext = '\212\005\042' -- fixext 1, type 5
        local unpacker = vim.mpack.Unpacker({
          ext = {
            [5] = function()
              error('extboom')
            end,
          },
        })
        local mt = {}
        local function packer(fn)
          return vim.mpack.Packer({ ext = { [mt] = fn } })
        end
        return {
          try(unpacker, ext),
          try(unpacker, ext),
          try(
            vim.mpack.Packer({
              is_bin = function()
                error('binboom')
              end,
            }),
            'abc'
          ),
          try(
            packer(function()
              error('pboom')
            end),
            setmetatable({}, mt)
          ),
          try(
            packer(function()
              return 300, 'x'
            end),
            setmetatable({}, mt)
          ),
          try(
            packer(function()
              return 3, {}
            end),
            setmetatable({}, mt)
          ),
          try(vim.mpack.encode, { print }),
        }
      end)
    )
  end)

  it('reads an ext value as its bytes when the options have no ext table', function()
    -- Upstream dereferenced the missing handler table (a crash).
    eq(
      { '*', 4 },
      exec_lua(function()
        return { vim.mpack.Unpacker({})('\212\005\042') }
      end)
    )
  end)

  it('streams a document one byte at a time', function()
    eq(
      true,
      exec_lua(function()
        local value = { 1, 'two', { three = 3.5 }, vim.NIL, string.rep('x', 300) }
        local packed = vim.mpack.encode(value)
        local unpacker = vim.mpack.Unpacker()
        for i = 1, #packed do
          local got = unpacker(packed:sub(i, i))
          if got ~= nil then
            return i == #packed and vim.deep_equal(got, value)
          end
        end
        return false
      end)
    )
  end)

  -- Plain Lua can call a userdatum's `__gc` by hand; upstream then reads
  -- freed memory (and frees it again on a second call).
  it('refuses an object after its __gc', function()
    eq(
      {
        'mpack.Session has been collected',
        'mpack.Session has been collected',
        'mpack.Session has been collected',
        'mpack.Session has been collected',
        'mpack.Unpacker has been collected',
        'mpack.Packer has been collected',
        'nvim_regex has been collected',
      },
      exec_lua(function()
        local function gc(x)
          getmetatable(x).__gc(x)
          getmetatable(x).__gc(x)
        end
        local function err(make, use)
          local x = make()
          gc(x)
          local ok, e = pcall(use, x)
          return not ok and e:match('%(([^)]*)%)') or 'no error'
        end
        local Session, Unpacker, Packer = vim.mpack.Session, vim.mpack.Unpacker, vim.mpack.Packer
        local function regex()
          return vim.regex('a')
        end
        return {
          err(Session, function(s)
            return s:notify()
          end),
          err(Session, function(s)
            return s:request()
          end),
          err(Session, function(s)
            return s:reply(1)
          end),
          err(Session, function(s)
            return s:receive('\145\1', 1)
          end),
          err(Unpacker, function(u)
            return u('\1')
          end),
          err(Packer, function(p)
            return p(1)
          end),
          err(regex, function(r)
            return r:match_str('a')
          end),
        }
      end)
    )
  end)

  it('survives an ext callback that collects its own Unpacker or Packer', function()
    eq(
      { 1, 'mpack.Unpacker has been collected', 'mpack.Packer has been collected' },
      exec_lua(function()
        local function gc(x)
          getmetatable(x).__gc(x)
        end
        local u
        u = vim.mpack.Unpacker({
          ext = {
            [1] = function()
              gc(u)
              return 1
            end,
          },
        })
        local value = u('\212\1\1')
        local _, e1 = pcall(u, '\1')
        local mt = {}
        local p
        p = vim.mpack.Packer({
          ext = {
            [mt] = function()
              gc(p)
              return 1, ''
            end,
          },
        })
        p(setmetatable({}, mt))
        local _, e2 = pcall(p, 1)
        return { value, e1:match('%(([^)]*)%)'), e2:match('%(([^)]*)%)') }
      end)
    )
  end)

  -- An Unpacker grows its parser when a value nests deeper than it; the
  -- token that did not fit is read again, which upstream does from the wrong
  -- place for a string (it segfaults).
  it('unpacks a string nested as deep as the parser', function()
    eq(
      { 32, 'abc', 37, 64, 'abc' },
      exec_lua(function()
        local function depth(x)
          local d = 0
          while type(x) == 'table' do
            x, d = x[1], d + 1
          end
          return d, x
        end
        local u = vim.mpack.Unpacker()
        local value, pos = u(string.rep('\145', 32) .. '\163abc')
        local d1, s1 = depth(value)
        -- Split inside the header of the string that does not fit.
        local doc = string.rep('\145', 64) .. '\218\0\3abc'
        local u2 = vim.mpack.Unpacker()
        local first = u2(doc:sub(1, 65))
        assert(first == nil)
        local d2, s2 = depth((u2(doc:sub(66))))
        return { d1, s1, pos, d2, s2 }
      end)
    )
  end)

  it('frames msgpack-rpc envelopes', function()
    eq(
      {
        '\148\0\0',
        '\148\0\1',
        '\148\1\7',
        '\147\2',
        { 'response', 'second', 4 },
        { 'request', 300, 6 },
        { 'notification', vim.NIL, 3 },
        false,
      },
      exec_lua(function()
        local s = vim.mpack.Session()
        local r1, r2 = s:request('first'), s:request('second')
        local nothing = pcall(s.receive, vim.mpack.Session(), '\148\1\0')
        return {
          r1,
          r2,
          s:reply(7),
          s:notify(),
          { s:receive('\148\1\1') },
          { s:receive('\148\0\205\1\44') },
          { s:receive('\147\2') },
          nothing,
        }
      end)
    )
  end)
end)
