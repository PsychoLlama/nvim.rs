//! A window's configuration -- which buffer it shows, and where the UI is
//! told it sits.
//!
//! [`win_set_buf`] is the `nvim_win_set_buf()` half: switch to the window,
//! switch its buffer, and switch back, with the autocommands that implies.
//! [`ui_ext_win_position`] and [`ui_ext_win_viewport`] are the outbound half --
//! they tell an external UI where a floating window's grid is anchored and
//! which part of the buffer each window currently shows.
//! [`clear_float_config`] and [`merge_win_config`] normalise a `WinConfig`,
//! and the `check_split_disallowed` pair is the guard every layout change
//! asks first.
//!
//! Original: `src/nvim/window.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::buffer::{DOBUF_FIRST, DOBUF_GOTO, do_buffer};
use crate::narrow::{as_index, float_as_int, len_as_int, number_as_int, number_as_lnum};
use crate::types::api::ERROR_TYPE_EXCEPTION;
use core::ffi::{c_int, c_uint};

use super::*;
use crate::api::private::helpers::TryState;
use crate::api::private::helpers::{find_window_by_handle, try_enter, try_leave};
use crate::context::{CtxSwitch, CtxSwitchFlags};
use crate::drawscreen::UPD_NOT_VALID;
use crate::fold::deepest_fold_nesting;
use crate::grid::GridRef;
use crate::grid::{default_grid_ref, grid_adjust, win_grid_alloc};
use crate::guard::Suppress;
use crate::r#move::textpos2screenpos;
use crate::option::vars::{P_ACD, p_acd, p_ch};
use crate::os::cshim::gettext_owned;
use crate::os::libc::{int64_t, size_t};
use crate::pos::MAXCOL;
use crate::search::FORWARD;
use crate::types::{
    ApiString, Boolean, Error, FLOAT_ANCHOR_EAST, FLOAT_ANCHOR_SOUTH, FLOAT_RELATIVE_LASTSTATUS,
    FLOAT_RELATIVE_TABLINE, FLOAT_RELATIVE_WINDOW, Failed, Float, Integer, LineNr, Pos, WinConfig,
    WinStyle, WindowHandle,
};
use crate::ui::state::UI_MULTIGRID;
use crate::ui::state::{COLUMNS, ROWS};
use crate::ui::{
    ui_call_win_external_pos, ui_call_win_float_pos, ui_call_win_hide, ui_call_win_pos,
    ui_call_win_viewport, ui_check_cursor_grid, ui_has,
};
use crate::ui_compositor::{
    ui_comp_compose_grid, ui_comp_layers_adjust, ui_comp_put_grid, ui_comp_remove_grid,
};
use crate::window::state::FLOAT_ANCHOR_STR;
use crate::winfloat::WIN_CONFIG_INIT;
use crate::winlayer::{Buf, Win};

/// The zeroed `TryState` `try_enter()` fills in.
const TRY_STATE: TryState = TryState::INIT;
use crate::api_error;
use crate::optionstr::OptStringRef;

pub fn win_set_buf(win: Win, buffer: Buf) -> Result<(), Error> {
    set_buf(win, buffer)
}

/// Show `buffer` in `win`: switch to the window, switch its buffer with the
/// autocommands that implies, and switch back.
fn set_buf(win: Win, buffer: Buf) -> Result<(), Error> {
    let tab = win_find_tabpage(win.id());
    let _redraw_off = Suppress::redraw();

    let mut tstate = TRY_STATE;
    try_enter(&mut tstate);
    // KEEP_CWD: the buffer may bring its own directory (`:bcd`), and
    // entering `win` its window's; neither may leak into the caller's.
    let flags = CtxSwitchFlags::NO_DISPLAY | CtxSwitchFlags::KEEP_CWD;
    let (switch, entered) = CtxSwitch::to_win(win, tab, flags);
    if entered {
        // Do not trigger 'autochdir' in the window we switched to.
        let save_acd = p_acd();
        if !switch.same_win() {
            P_ACD.set(false);
        }
        let (goto, first, fwd) = (DOBUF_GOTO, DOBUF_FIRST, FORWARD as c_int);
        let nr = buffer.handle();
        let _ = do_buffer(goto, first, fwd, nr.get(), 0);
        if !switch.same_win() {
            P_ACD.set(save_acd);
        }
    }
    let mut caught = try_leave(&tstate);
    if !entered && caught.is_ok() {
        let handle = win.id().handle();
        caught = Err(api_error!(
            ERROR_TYPE_EXCEPTION,
            "Failed to switch to window {handle}"
        ));
    }
    Win::current().validate_cursor();
    switch.restore();
    caught
}

pub fn win_fdccol_count(window: Win) -> c_int {
    fdccol_count(window)
}

/// The columns `'foldcolumn'` asks for in `window`, `auto[:N]` resolved against how
/// deeply its folds are nested.
fn fdccol_count(window: Win) -> c_int {
    let held = window.read();
    let fdc = held.w_onebuf_opt.wo_fdc.bytes();
    // `'foldcolumn'` is vetted by its own `did_set_*`, so the first four
    // bytes and -- once they read `auto` -- the two after them are there.
    let digit = |n: usize| c_int::from(fdc.get(n).copied().unwrap_or(0)) - c_int::from(b'0');
    if !fdc.starts_with(b"auto") {
        return digit(0);
    }
    let fdccol = if fdc.get(4) == Some(&b':') {
        digit(5)
    } else {
        1
    };
    drop(held);
    fdccol.min(deepest_fold_nesting(window))
}

/// Overwrite `dst` with `src`, dropping the title and footer text `dst`
/// owned: `src` owns its own.
pub fn merge_win_config(dst: &mut WinConfig, src: WinConfig) {
    *dst = src;
}

/// Put `fconfig` back to the defaults, keeping the two fields a window carries
/// across becoming an ordinary window.
pub fn clear_float_config(fconfig: &mut WinConfig, free_fields: bool) {
    let saved_style: WinStyle = fconfig.style;
    let saved_cmdline_offset = fconfig._cmdline_offset;
    if free_fields {
        merge_win_config(fconfig, WIN_CONFIG_INIT);
    } else {
        *fconfig = WIN_CONFIG_INIT;
    }
    fconfig.style = saved_style;
    fconfig._cmdline_offset = saved_cmdline_offset;
}

// ---------------------------------------------------------------------------
// Telling the UI where a window sits

pub fn ui_ext_win_position(window: Win, validate: bool) {
    ext_win_position(window, validate);
}

/// Tell the UI where `wp` is: its position on the screen for an ordinary
/// window, and where its own grid is anchored for a float.
fn ext_win_position(window: Win, validate: bool) {
    let wp = window;
    wp.set_w_pos_changed(false);
    if !wp.w_floating() {
        if ui_has(UI_MULTIGRID) {
            wp.grid_alloc().set_comp_col(wp.w_wincol());
            wp.grid_alloc().set_comp_row(wp.w_winrow());
        }
        // Tell the UI where the window is.
        {
            ui_call_win_pos(
                Integer::from(wp.grid_alloc().handle()),
                wp.handle() as WindowHandle,
                Integer::from(wp.w_winrow()),
                Integer::from(wp.w_wincol()),
                Integer::from(wp.w_width()),
                Integer::from(wp.w_height()),
            );
        }
        return;
    }
    let c = wp.config();
    if c.external {
        ui_call_win_external_pos(
            Integer::from(wp.grid_alloc().handle()),
            wp.handle() as WindowHandle,
        );
        return;
    }

    let mut grid = default_grid_ref();
    let mut row = c.row as Float;
    let mut col = c.col as Float;
    if c.relative as c_uint == FLOAT_RELATIVE_WINDOW as c_uint {
        if let Some(parent) = parent_window(c.window) {
            anchor_to_window(parent, &c, validate, &mut grid, &mut row, &mut col);
        }
    } else if c.relative as c_uint == FLOAT_RELATIVE_LASTSTATUS as c_uint {
        row += Float::from(ROWS.get() - number_as_int(p_ch()) - last_stl_rows(false));
    } else if c.relative as c_uint == FLOAT_RELATIVE_TABLINE as c_uint {
        row += Float::from(tabline_rows());
    }

    // A changed 'zindex' means the float has to move within the compositor's
    // stack of layers.
    let resort = wp.grid_alloc().comp_index() != 0 as size_t
        && wp.grid_alloc().zindex() != wp.config_zindex();
    let raise = resort && wp.grid_alloc().zindex() < wp.config_zindex();
    wp.grid_alloc().set_zindex(wp.config_zindex());
    if resort {
        ui_comp_layers_adjust(wp.grid_alloc().comp_index(), raise);
    }

    let valid = wp.w_redr_type() == 0 || ui_has(UI_MULTIGRID);
    if !valid && !validate {
        wp.set_w_pos_changed(true);
        return;
    }

    let east = c.anchor as c_int & FLOAT_ANCHOR_EAST as c_int != 0;
    let south = c.anchor as c_int & FLOAT_ANCHOR_SOUTH as c_int != 0;
    let mut comp_row = float_as_int(row) - if south { wp.w_height_outer() } else { 0 };
    let mut comp_col = float_as_int(col) - if east { wp.w_width_outer() } else { 0 };
    // Don't cover the command line unless the float sits above the messages.
    let above_ch = if wp.config_zindex() < Z_INDEX_MESSAGES {
        number_as_int(p_ch())
    } else {
        0
    };
    comp_row += grid.comp_row();
    comp_col += grid.comp_col();
    comp_row = comp_row
        .min(ROWS.get() - wp.w_height_outer() - above_ch)
        .max(0);
    if !c.fixed || east {
        comp_col = comp_col.min(COLUMNS.get() - wp.w_width_outer()).max(0);
    }
    wp.set_w_winrow(comp_row);
    wp.set_w_wincol(comp_col);

    if c.hide {
        if ui_has(UI_MULTIGRID) {
            ui_call_win_hide(Integer::from(wp.grid_alloc().handle()));
        }
        ui_comp_remove_grid(wp.grid_alloc());
        return;
    }
    let (h, w) = (wp.w_height_outer(), wp.w_width_outer());
    ui_comp_put_grid(wp.grid_alloc(), comp_row, comp_col, h, w, valid, false);
    if resort {
        // Only the stacking changed: what shows through has to be composed
        // again (bf4b0ea764).
        ui_comp_compose_grid(wp.grid_alloc());
    }
    if ui_has(UI_MULTIGRID) {
        let anchor = ApiString::from_cstr(FLOAT_ANCHOR_STR[as_index(c.anchor)]);
        let anchor_grid = grid.handle();
        ui_call_win_float_pos(
            Integer::from(wp.grid_alloc().handle()),
            wp.handle() as WindowHandle,
            anchor,
            Integer::from(anchor_grid),
            row,
            col,
            c.mouse as Boolean,
            Integer::from(wp.grid_alloc().zindex()),
            Integer::from(len_as_int(wp.grid_alloc().comp_index())),
            Integer::from(wp.w_winrow()),
            Integer::from(wp.w_wincol()),
        );
    }
    ui_check_cursor_grid(wp.grid_alloc().handle());
    wp.grid_alloc().set_mouse_enabled(wp.config_mouse());
    if !valid {
        wp.grid_alloc().set_valid(false);
        wp.redraw_later(UPD_NOT_VALID);
    }
}

/// The window a `relative='win'` float is anchored to, if it is still there.
fn parent_window(handle: WindowHandle) -> Option<Win> {
    // A parent that has gone away is not an error here, only a `None`.
    find_window_by_handle(handle).unwrap_or_default()
}

/// Move `row`/`col` from the parent window's grid onto the screen, resolving
/// `bufpos` to a screen position when it is set.
fn anchor_to_window(
    parent: Win,
    c: &WinConfig,
    validate: bool,
    grid: &mut GridRef,
    row: &mut Float,
    col: &mut Float,
) {
    if parent.w_pos_changed() && parent.grid_alloc().is_allocated() && win_valid(parent.id()) {
        ext_win_position(parent, validate);
    }
    let (mut row_off, mut col_off) = (0, 0);
    win_grid_alloc(parent);
    let own = parent.w_grid();
    *grid = grid_adjust(own, &mut row_off, &mut col_off);
    *row += Float::from(row_off);
    *col += Float::from(col_off);
    if c.bufpos.lnum < LineNr::ZERO {
        return;
    }
    // The line after the one `bufpos` names, clamped to the buffer. Widened:
    // `bufpos={INT_MAX, ...}` reaches here, and the C's `lnum + 1` wraps.
    let lnum = (i64::from(c.bufpos.lnum) + 1).min(i64::from(parent.buffer().line_count()));
    let mut pos = Pos {
        lnum: number_as_lnum(lnum),
        col: c.bufpos.col,
        coladd: 0,
    };
    let (trow, tcol, _, _) = textpos2screenpos(parent, &mut pos, true);
    *row += Float::from(trow - 1);
    *col += Float::from(tcol - 1);
}

pub fn ui_ext_win_viewport(window: Win) {
    ext_win_viewport(window);
}

/// Tell the UI which part of its buffer `window` shows, and how far the text
/// scrolled since the last time it was told.
fn ext_win_viewport(window: Win) {
    if !((window.is_current() || ui_has(UI_MULTIGRID))
        && window.w_viewport_invalid()
        && window.w_redr_type() == 0)
    {
        return;
    }
    let line_count = window.buffer().line_count();
    let delta = win_viewport_scroll_delta(window, line_count);

    // `w_botline` is one past the last line, except when the last line is not
    // fully visible.
    let mut ev_botline = window.w_botline();
    if ev_botline == line_count + 1 && window.w_empty_rows() == 0 {
        ev_botline = line_count;
    }
    {
        ui_call_win_viewport(
            Integer::from(window.grid_alloc().handle()),
            window.handle() as WindowHandle,
            i64::from(window.w_topline() - 1),
            i64::from(ev_botline),
            i64::from(window.cursor().lnum() - 1),
            i64::from(window.cursor().col()),
            i64::from(line_count),
            delta as Integer,
        );
    }
    window.set_w_viewport_invalid(false);
    window.set_w_viewport_last_topline(window.w_topline());
    window.set_w_viewport_last_botline(window.w_botline());
    window.set_w_viewport_last_topfill(window.w_topfill());
    window.set_w_viewport_last_skipcol(window.w_skipcol());
}

/// The UI's "scroll_delta": the rows `w_topline` moved since the last
/// viewport event. Beyond the viewport it counts buffer lines, which bounds
/// what measuring costs (with 'conceallevel' and treesitter, a parse and
/// queries per line).
fn win_viewport_scroll_delta(window: Win, line_count: LineNr) -> int64_t {
    // Avoid reading lines past the end.
    let cur_topline = window.w_topline().min(line_count);
    let cur_botline = window.w_botline().min(line_count);
    // Measure within the viewport; beyond it, only count lines.
    let max = int64_t::from(window.w_view_height());
    let mut delta: int64_t = 0;
    let mut last_topline = window.w_viewport_last_topline();
    let mut last_botline = window.w_viewport_last_botline();
    let mut last_topfill = window.w_viewport_last_topfill();
    let mut last_skipcol = i64::from(window.w_viewport_last_skipcol());
    // Lines were removed below the last known top line.
    if last_topline > line_count {
        delta -= int64_t::from(last_topline - line_count);
        last_topline = line_count;
        last_topfill = 0;
        last_skipcol = int64_t::from(MAXCOL);
    }
    last_botline = last_botline.min(line_count);

    let skipcol = i64::from(window.w_skipcol());
    // The rows from `(lnum, vcol)` to `(lnume, vcole)`, measured up to a
    // screen and counted as buffer lines past it.
    let measure = |lnum: LineNr, vcol: int64_t, mut lnume: LineNr, mut vcole: int64_t| {
        let lnum_end = lnume;
        let (height, _) = window.text_height(lnum, vcol, &mut lnume, &mut vcole, max, true);
        let rest = if height >= max {
            int64_t::from(lnum_end - lnume - 1).max(0)
        } else {
            0
        };
        height + rest
    };
    if cur_topline < last_topline || (cur_topline == last_topline && skipcol < last_skipcol) {
        // Scrolled up: measure the text between the two positions.
        let (mut lnume, mut vcole) = (last_topline, last_skipcol);
        if last_topline > LineNr::ZERO && cur_botline < last_topline {
            // Scrolling too many lines: only an approximate "scroll_delta".
            delta -= int64_t::from(last_topline - cur_botline);
            lnume = cur_botline;
            vcole = 0;
        }
        delta -= measure(cur_topline, skipcol, lnume, vcole);
    } else if cur_topline > last_topline || (cur_topline == last_topline && skipcol > last_skipcol)
    {
        // Scrolled down.
        let (mut lnume, mut vcole) = (cur_topline, skipcol);
        if last_botline > LineNr::ZERO && cur_topline > last_botline {
            delta += int64_t::from(cur_topline - last_botline);
            lnume = last_botline;
            vcole = 0;
        }
        delta += measure(last_topline, last_skipcol, lnume, vcole);
    }
    delta + int64_t::from(last_topfill) - int64_t::from(window.w_topfill())
}

// ---------------------------------------------------------------------------
// May the layout change at all?

/// [`check_split_disallowed_err`], its refusal said.
pub fn check_split_disallowed(window: Win) -> Result<(), Failed> {
    check_split_disallowed_err(window).map_err(|e| {
        emsg(&gettext_owned(e.message_or_empty()));
        Failed
    })
}

pub fn check_split_disallowed_err(window: Win) -> Result<(), Error> {
    if SPLIT_DISALLOWED.get() > 0 {
        return Err(Error::exception(
            c"E242: Can't split a window while closing another",
        ));
    }
    if window.buffer().b_locked_split() != 0 {
        return Err(Error::exception(E_CANNOT_SPLIT_WINDOW_WHEN_CLOSING_BUFFER));
    }
    Ok(())
}
