-- Port-authored cases beside upstream's ui/decorations_spec.lua, which stays
-- verbatim; the setup they share is repeated here.

local t = require('test.testutil')
local n = require('test.functional.testnvim')()
local Screen = require('test.functional.ui.screen')

local describe, it, before_each, pending = t.describe, t.it, t.before_each, t.pending
local clear = n.clear
local feed = n.feed
local insert = n.insert
local exec_lua = n.exec_lua
local api = n.api
local command = n.command
local eq = t.eq

--- @return integer
local function setup_provider(code)
  return exec_lua([[
    local api = vim.api
    _G.ns1 = api.nvim_create_namespace "ns1"
  ]] .. (code or [[
    beamtrace = {}
    local function on_do(kind, ...)
      table.insert(beamtrace, {kind, ...})
    end
  ]]) .. [[
    api.nvim_set_decoration_provider(_G.ns1, {
      on_start = on_do; on_buf = on_do;
      on_win = on_do; on_line = on_do; on_range = on_do;
      on_end = on_do; _on_spell_nav = on_do;
    })
    return _G.ns1
  ]])
end

local function setup_screen(screen)
  screen:set_default_attr_ids {
    [1] = { bold = true, foreground = Screen.colors.Blue },
    [2] = { foreground = Screen.colors.Grey100, background = Screen.colors.Red },
    [3] = { foreground = Screen.colors.Brown },
    [4] = { foreground = Screen.colors.Blue1 },
    [5] = { foreground = Screen.colors.Magenta },
    [6] = { bold = true, foreground = Screen.colors.Brown },
    [7] = { background = Screen.colors.Gray90 },
    [8] = { bold = true, reverse = true },
    [9] = { reverse = true },
    [10] = { italic = true, background = Screen.colors.Magenta },
    [11] = { foreground = Screen.colors.Red, background = tonumber('0x005028') },
    [12] = { foreground = tonumber('0x990000') },
    [13] = { background = Screen.colors.LightBlue },
    [14] = { background = Screen.colors.WebGray, foreground = Screen.colors.DarkBlue },
    [15] = { special = Screen.colors.Blue, undercurl = true },
    [16] = { special = Screen.colors.Red, undercurl = true },
    [17] = { foreground = Screen.colors.Red },
    [18] = { bold = true, foreground = Screen.colors.SeaGreen },
    [19] = { bold = true },
    [20] = { foreground = Screen.colors.Grey0, background = Screen.colors.LightGrey },
  }
end

describe('decorations providers', function()
  local screen ---@type test.functional.ui.screen
  before_each(function()
    clear()
    screen = Screen.new(40, 8)
    setup_screen(screen)
  end)

  local mulholland = [[
    // just to see if there was an accident
    // on Mulholland Drive
    try_start();
    bufref_T save_buf;
    switch_buffer(&save_buf, buf);
    posp = getmark(mark, false);
    restore_buffer(&save_buf); ]]

  it('keeps drawing a mark that on_line deletes while its range is live', function()
    insert(mulholland)
    feed('gg')
    screen:add_extra_attr_ids {
      u = {
        url = 'https://example.com',
        foreground = Screen.colors.Grey100,
        background = Screen.colors.Red,
      },
      us = {
        url = 'https://example.com',
        foreground = Screen.colors.Grey100,
        background = Screen.colors.Yellow1,
      },
    }
    exec_lua([[
      local api = vim.api
      _G.ns2 = api.nvim_create_namespace('ns2')
      api.nvim_buf_set_extmark(0, _G.ns2, 0, 3, {
        end_row = 3,
        end_col = 4,
        hl_group = 'ErrorMsg',
        url = 'https://example.com',
        virt_text = { { 'EOL', 'Comment' }, { '!', 'ErrorMsg' } },
        virt_text_pos = 'eol',
      })
      api.nvim_buf_set_extmark(0, _G.ns2, 1, 2, {
        virt_text = { { 'IN', 'Comment' } },
        virt_text_pos = 'inline',
        end_row = 2,
        hl_group = 'Search',
      })
      api.nvim_buf_set_extmark(0, _G.ns2, 4, 0, {
        virt_lines = { { { 'below', 'Comment' } } },
        sign_text = 'S',
      })
      _G.deleted = 0
    ]])
    setup_provider([[
      local function on_do(kind, winid, bufnr, row)
        if kind == 'line' and row == 2 and _G.deleted == 0 then
          _G.deleted = 1
          api.nvim_buf_clear_namespace(bufnr, _G.ns2, 0, -1)
        end
      end
    ]])
    -- The marks starting above row 2 were already being drawn when it was
    -- deleted, so this redraw still shows them; the sign and the virtual
    -- line below row 4 had not been reached yet.
    screen:expect([[
      {7:  }^// {u:just to see if there was an acciden}|
      {7:  }{u:t} {18:EOL}{9:!}                                |
      {7:  }{u://}{18:IN}{us: on Mulholland Drive}              |
      {7:  }{u:try_start();}                          |
      {7:  }{u:bufr}ef_T save_buf;                    |
      {7:  }switch_buffer(&save_buf, buf);        |
      {7:  }posp = getmark(mark, false);          |
                                              |
    ]])
    eq(1, exec_lua('return _G.deleted'))
    command('redraw!')
    screen:expect([[
      ^// just to see if there was an accident |
      // on Mulholland Drive                  |
      try_start();                            |
      bufref_T save_buf;                      |
      switch_buffer(&save_buf, buf);          |
      posp = getmark(mark, false);            |
      restore_buffer(&save_buf);              |
                                              |
    ]])
    eq({}, api.nvim_buf_get_extmarks(0, exec_lua('return _G.ns2'), 0, -1, {}))
  end)

  it('frees ephemeral urls and virtual text a redraw drops', function()
    insert(mulholland)
    screen:add_extra_attr_ids {
      u = { url = 'https://example.com/x' },
    }
    setup_provider([[
      local function on_do(kind, winid, bufnr, row)
        if kind == 'line' then
          api.nvim_buf_set_extmark(bufnr, ns1, row, 0, {
            end_row = row + 1,
            url = 'https://example.com/x',
            ephemeral = true,
          })
          api.nvim_buf_set_extmark(bufnr, ns1, row, 3, {
            virt_text = { { '<', 'Comment' }, { '>', 'ErrorMsg' } },
            virt_text_pos = 'inline',
            ephemeral = true,
          })
          api.nvim_buf_set_extmark(bufnr, ns1, row, 0, {
            virt_text = { { '#' .. row, 'Comment' } },
            virt_text_pos = 'right_align',
            ephemeral = true,
          })
        end
      end
    ]])
    -- An ephemeral inline virtual text is never drawn: the line's
    -- inline-text flag comes from the marktree, which an ephemeral mark
    -- never enters.
    screen:expect([[
      {u:// just to see if there was an acciden}{18:#0}|
      {u:// on Mulholland Drive}                {18:#1}|
      {u:try_start();}                          {18:#2}|
      {u:bufref_T save_buf;}                    {18:#3}|
      {u:switch_buffer(&save_buf, buf);}        {18:#4}|
      {u:posp = getmark(mark, false);}          {18:#5}|
      {u:restore_buffer(&save_buf);^ }           {18:#6}|
                                              |
    ]])
    feed('gg')
    screen:expect([[
      {u:^// just to see if there was an acciden}{18:#0}|
      {u:// on Mulholland Drive}                {18:#1}|
      {u:try_start();}                          {18:#2}|
      {u:bufref_T save_buf;}                    {18:#3}|
      {u:switch_buffer(&save_buf, buf);}        {18:#4}|
      {u:posp = getmark(mark, false);}          {18:#5}|
      {u:restore_buffer(&save_buf); }           {18:#6}|
                                              |
    ]])
  end)
end)
