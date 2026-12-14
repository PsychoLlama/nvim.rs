-- Port-authored cases beside upstream's api/vim_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()
local describe, it, before_each, after_each, setup, teardown, finally =
  t.describe, t.it, t.before_each, t.after_each, t.setup, t.teardown, t.finally

local assert_alive = n.assert_alive
local NIL = vim.NIL
local clear, eq, neq = n.clear, t.eq, t.neq
local api = n.api
local request = n.request
local exec_lua = n.exec_lua

local format_string = require('test.format_string').format_string
local intchar2lua = t.intchar2lua
local mergedicts_copy = t.mergedicts_copy

describe('API', function()
  before_each(clear)

  describe('set/get/del variables', function() end)

  describe('nvim_parse_expression', function()
    before_each(function()
      api.nvim_set_option_value('isident', '', {})
    end)

    local function simplify_east_api_node(line, east_api_node)
      if east_api_node == NIL then
        return nil
      end
      if east_api_node.children then
        for k, v in pairs(east_api_node.children) do
          east_api_node.children[k] = simplify_east_api_node(line, v)
        end
      end
      local typ = east_api_node.type
      if typ == 'Register' then
        typ = typ .. ('(name=%s)'):format(tostring(intchar2lua(east_api_node.name)))
        east_api_node.name = nil
      elseif typ == 'PlainIdentifier' then
        typ = typ
          .. ('(scope=%s,ident=%s)'):format(
            tostring(intchar2lua(east_api_node.scope)),
            east_api_node.ident
          )
        east_api_node.scope = nil
        east_api_node.ident = nil
      elseif typ == 'PlainKey' then
        typ = typ .. ('(key=%s)'):format(east_api_node.ident)
        east_api_node.ident = nil
      elseif typ == 'Comparison' then
        typ = typ
          .. ('(type=%s,inv=%u,ccs=%s)'):format(
            east_api_node.cmp_type,
            east_api_node.invert and 1 or 0,
            east_api_node.ccs_strategy
          )
        east_api_node.ccs_strategy = nil
        east_api_node.cmp_type = nil
        east_api_node.invert = nil
      elseif typ == 'Integer' then
        typ = typ .. ('(val=%u)'):format(east_api_node.ivalue)
        east_api_node.ivalue = nil
      elseif typ == 'Float' then
        typ = typ .. format_string('(val=%e)', east_api_node.fvalue)
        east_api_node.fvalue = nil
      elseif typ == 'SingleQuotedString' or typ == 'DoubleQuotedString' then
        typ = format_string('%s(val=%q)', typ, east_api_node.svalue)
        east_api_node.svalue = nil
      elseif typ == 'Option' then
        typ = ('%s(scope=%s,ident=%s)'):format(
          typ,
          tostring(intchar2lua(east_api_node.scope)),
          east_api_node.ident
        )
        east_api_node.ident = nil
        east_api_node.scope = nil
      elseif typ == 'Environment' then
        typ = ('%s(ident=%s)'):format(typ, east_api_node.ident)
        east_api_node.ident = nil
      elseif typ == 'Assignment' then
        local aug = east_api_node.augmentation
        if aug == '' then
          aug = 'Plain'
        end
        typ = ('%s(%s)'):format(typ, aug)
        east_api_node.augmentation = nil
      end
      typ = ('%s:%u:%u:%s'):format(
        typ,
        east_api_node.start[1],
        east_api_node.start[2],
        line:sub(east_api_node.start[2] + 1, east_api_node.start[2] + 1 + east_api_node.len - 1)
      )
      assert(east_api_node.start[2] + east_api_node.len - 1 <= #line)
      for k, _ in pairs(east_api_node.start) do
        assert(({ true, true })[k])
      end
      east_api_node.start = nil
      east_api_node.type = nil
      east_api_node.len = nil
      local can_simplify = true
      for _, _ in pairs(east_api_node) do
        if can_simplify then
          can_simplify = false
        end
      end
      if can_simplify then
        return typ
      else
        east_api_node[1] = typ
        return east_api_node
      end
    end
    local function simplify_east_api(line, east_api)
      if east_api.error then
        east_api.err = east_api.error
        east_api.error = nil
        east_api.err.msg = east_api.err.message
        east_api.err.message = nil
      end
      if east_api.ast then
        east_api.ast = { simplify_east_api_node(line, east_api.ast) }
        if #east_api.ast == 0 then
          east_api.ast = nil
        end
      end
      if east_api.len == #line then
        east_api.len = nil
      end
      return east_api
    end
    local function simplify_east_hl(line, east_hl)
      for i, v in ipairs(east_hl) do
        east_hl[i] = ('%s:%u:%u:%s'):format(v[4], v[1], v[2], line:sub(v[2] + 1, v[3]))
      end
      return east_hl
    end
    local FLAGS_TO_STR = {
      [0] = '',
      [1] = 'm',
      [2] = 'E',
      [3] = 'mE',
      [4] = 'l',
      [5] = 'lm',
      [6] = 'lE',
      [7] = 'lmE',
    }
    local function _check_parsing(opts, str, exp_ast, exp_highlighting_fs, nz_flags_exps)
      if type(str) ~= 'string' then
        return
      end
      local zflags = opts.flags[1]
      nz_flags_exps = nz_flags_exps or {}
      for _, flags in ipairs(opts.flags) do
        local err, msg = pcall(function()
          local east_api = api.nvim_parse_expression(str, FLAGS_TO_STR[flags], true)
          local east_hl = east_api.highlight
          east_api.highlight = nil
          local ast = simplify_east_api(str, east_api)
          local hls = simplify_east_hl(str, east_hl)
          local exps = {
            ast = exp_ast,
            hl_fs = exp_highlighting_fs,
          }
          local add_exps = nz_flags_exps[flags]
          if not add_exps and flags == 3 + zflags then
            add_exps = nz_flags_exps[1 + zflags] or nz_flags_exps[2 + zflags]
          end
          if add_exps then
            if add_exps.ast then
              exps.ast = mergedicts_copy(exps.ast, add_exps.ast)
            end
            if add_exps.hl_fs then
              exps.hl_fs = mergedicts_copy(exps.hl_fs, add_exps.hl_fs)
            end
          end
          eq(exps.ast, ast)
          if exp_highlighting_fs then
            local exp_highlighting = {}
            local next_col = 0
            for i, h in ipairs(exps.hl_fs) do
              exp_highlighting[i], next_col = h(next_col)
            end
            eq(exp_highlighting, hls)
          end
        end)
        if not err then
          if type(msg) == 'table' then
            local merr, new_msg = pcall(format_string, 'table error:\n%s\n\n(%r)', msg.message, msg)
            if merr then
              msg = new_msg
            else
              msg = format_string('table error without .message:\n(%r)', msg)
            end
          elseif type(msg) ~= 'string' then
            msg = format_string('non-string non-table error:\n%r', msg)
          end
          error(
            format_string(
              'Error while processing test (%r, %s):\n%s',
              str,
              FLAGS_TO_STR[flags],
              msg
            )
          )
        end
      end
    end
    local function hl(group, str, shift)
      return function(next_col)
        local col = next_col + (shift or 0)
        return (('%s:%u:%u:%s'):format('Nvim' .. group, 0, col, str)), (col + #str)
      end
    end
    local function fmtn(typ, args, rest)
      if
        typ == 'UnknownFigure'
        or typ == 'DictLiteral'
        or typ == 'CurlyBracesIdentifier'
        or typ == 'Lambda'
      then
        return ('%s%s'):format(typ, rest)
      elseif typ == 'DoubleQuotedString' or typ == 'SingleQuotedString' then
        if args:sub(-4) == 'NULL' then
          args = args:sub(1, -5) .. '""'
        end
        return ('%s(%s)%s'):format(typ, args, rest)
      end
    end

    it('reports an unmatched closer after a finished or unfinished operand', function()
      -- Upstream segfaults on these: the next operator spliced itself into
      -- the operand the closer left on the stack as if it were still open.
      local function err(expr, flags)
        local e = api.nvim_parse_expression(expr, flags or '', true).error
        return e and { e.message, e.arg }
      end
      eq({ 'E15: Missing operator: %.*s', '2]3' }, err('1 2]3'))
      eq({ 'E15: Missing operator: %.*s', '2}3' }, err('1 2}3'))
      eq({ 'E15: Missing operator: %.*s', 'x]1' }, err('0x]1'))
      eq({ 'E15: Expected value, got closing bracket: %.*s', ']!=b' }, err('a is]!=b'))
      eq({ 'E15: Missing operator: %.*s', '2]3 is]4' }, err('1 2]3 is]4'))
      -- A lambda argument list that already failed, then a nested brace or a
      -- closer that unwinds past it.
      local lambda = 'E15: Expected lambda arguments list or arrow: %.*s'
      eq({ lambda, ',' }, err('{a,,'))
      eq({ lambda, '=' }, err('{a,='))
      eq({ lambda, '{,1' }, err('{a,{,1'))
      eq({ lambda, ']->' }, err('{a,]->'))
      eq({ 'E15: Environment variable name missing', '${]b' }, err('${]b', 'l'))
      eq({ 'E15: Missing operator: %.*s', 'c' }, err('[a{b]c', 'l'))
      -- Typed at the expression register, the prompt colours as it goes.
      api.nvim_input(':<C-r>=1 2]3<C-u>a is]!=b<C-u>{a,{,1<Esc><Esc>')
      assert_alive()
    end)

    require('test.unit.viml.expressions.parser_tests')(it, _check_parsing, hl, fmtn)
  end)

  describe('nvim_cmd', function()
    describe('first argument as count', function() end)
  end)
end)

describe('API vars', function()
  before_each(n.clear)

  it('nvim_set_var cuts a dict key at a NUL, as C read it', function()
    n.exec_lua([[vim.api.nvim_set_var('dict_nul_key', { ['a\0b'] = 1 })]])
    t.eq({ a = 1 }, n.api.nvim_get_var('dict_nul_key'))
  end)
end)

describe('API over a raw channel', function()
  before_each(clear)

  it('nvim_set_client_info after the request closed its own channel', function()
    -- The child closes its stdio channel, then is asked to describe it.
    local status = exec_lua(function(prog)
      local chan = vim.fn.jobstart({ prog, '--clean', '--embed', '--headless' }, { rpc = true })
      pcall(vim.rpcrequest, chan, 'nvim_call_atomic', {
        { 'nvim_command', { 'call chanclose(1)' } },
        { 'nvim_set_client_info', { 'x', {}, 'remote', {}, {} } },
      })
      return vim.fn.jobwait({ chan }, 10000)[1]
    end, n.nvim_prog)
    -- 1 is how an embedded Nvim leaves when its channel closes (not 134).
    eq(1, status)
    n.assert_alive()
  end)

  it('echoes a handle outside the editor range as its 32 bits', function()
    t.skip(t.is_os('win'), 'raw stdio')
    -- [0, 1, "nvim__id", [Buffer(0xffffff9c)]]: no client library sends
    -- such a handle, so the request is spelled out byte by byte.
    local out = exec_lua(function(prog)
      local request = '\148\000\001\168nvim__id\145\199\005\000\206\255\255\255\156'
      local reply = ''
      local job = vim.fn.jobstart({ prog, '--clean', '--embed', '--headless' }, {
        stdout_buffered = false,
        on_stdout = function(_, data)
          -- A job's lines carry each NUL byte as a "\n".
          for i, line in ipairs(data) do
            reply = reply .. (i > 1 and '\n' or '') .. line:gsub('\n', '\0')
          end
        end,
      })
      vim.fn.chansend(job, request)
      vim.wait(10000, function()
        return #reply >= 12
      end)
      vim.fn.jobstop(job)
      return reply
    end, n.nvim_prog)
    eq('\148\001\001\192\199\005\000\206\255\255\255\156', out)
  end)
end)
