//! Applying a new size to a window, and the rows that are not text.
//!
//! [`set_inner_size`] is where a height or width finally lands on a `Window`: it
//! resizes the grid, re-wraps the text, and keeps the view stable by
//! remembering the cursor's [`save_fraction`] of the window and restoring it
//! with [`to_fraction`] ([`fix_scroll`] and [`fix_cursor`] are the
//! `'splitkeep'` half of the same problem).  The rest is the non-text
//! bookkeeping: [`command_height`] for `'cmdheight'`, [`last_status`] and
//! [`FrameRef::set_last_status`] for `'laststatus'`, [`set_winbar`] for `'winbar'`,
//! [`tabline_rows`] for `'showtabline'`, and [`min_rows_of`], which says how
//! few rows the layout can survive in.
//!
//! Original: `src/nvim/window.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::narrow::number_as_int;
use core::ffi::c_int;

use super::arith::NextCurwin;
use super::*;
use crate::buffer::{buf_is_help, current_buf};
use crate::context::{CtxSwitch, CtxSwitchFlags};
use crate::decoration::decor_conceal_line;
use crate::drawscreen::NO_SCREEN;
use crate::drawscreen::state::{CMDLINE_ROW, REDRAW_CMDLINE, UPDATING_SCREEN};
use crate::drawscreen::{UPD_NOT_VALID, UPD_SOME_VALID, comp_col};
use crate::grid::{default_gridview, grid_clear, win_grid_alloc};
use crate::insert::{cursor_down_inner, cursor_up_inner};
use crate::mark::setmark;
use crate::message::state::{MSG_ROW, MSG_SCROLLED};
use crate::message::{msg_grid_validate, msg_grid_view};
use crate::r#move::{
    WinValid, changed_line_abv_curs_win, curs_columns, invalidate_botline_win, set_topline,
    validate_botline_win, win_col_off2,
};
use crate::option::get_scrolloff_value;
use crate::option::vars::{P_CH, P_SPK, P_WBR, p_ch, p_ls, p_stal, p_wbr};
use crate::options::WIN_OPT_SCROLL;
use crate::optionstr::OptString;
use crate::plines::{plines_win, plines_win_col, plines_win_nofill};
use crate::startup::{EXITING, starting};
use crate::state::{MODE_CMDLINE, MODE_NORMAL, MODE_TERMINAL, get_real_state};
use crate::statusline::defs::ClickLine;
use crate::terminal::buf_terminal_check_size;
use crate::types::{ColNr, Integer, LineNr, OptInt, ScriptId, WindowHandle};
use crate::ui::state::{COLUMNS, ROWS};
use crate::ui::state::{UI_MESSAGES, UI_MULTIGRID, UI_TABLINE};
use crate::ui::{ui_call_win_viewport_margins, ui_has};
use crate::window::state::SKIP_UPDATE_TOPLINE;
use crate::winfloat::{win_border_height, win_border_width, win_float_anchor_laststatus};
use crate::winlayer::{FrameRef, TabPage, Win, tabs, windows};

// ---------------------------------------------------------------------------
// The neighbours only this file reaches

/// How many screen lines line `lnum` takes in `window`.
fn plines(window: Win, lnum: LineNr, limit_winheight: bool) -> c_int {
    plines_win(window, lnum, limit_winheight)
}

/// [`plines`] up to and including column `col` of the line.
fn plines_to_col(window: Win, lnum: LineNr, col: ::core::ffi::c_long) -> c_int {
    plines_win_col(window, lnum, col)
}

/// [`plines`] without the virtual lines a diff fills the window with.
fn plines_nofill(window: Win, lnum: LineNr, limit_winheight: bool) -> c_int {
    plines_win_nofill(window, lnum, limit_winheight)
}

/// Columns of `window` the text does not start in: `'number'`, signs and folds.
fn col_off(window: Win) -> c_int {
    window.col_off()
}

/// The extra indent a wrapped line gets from `'cpoptions'`'s `n` flag.
fn col_off2(window: Win) -> c_int {
    win_col_off2(window)
}

/// Forget everything cached below the window's last drawn line.
fn invalidate_botline(window: Win) {
    invalidate_botline_win(window);
}

/// Recompute the window's last drawn line.
fn validate_botline(window: Win) {
    validate_botline_win(window);
}

/// Move the cursor `n` lines down (or up, for [`cursor_up`]) without touching
/// the view, as `'splitkeep'` needs to measure it.
fn cursor_down(window: Win, n: c_int) {
    cursor_down_inner(window, n, false);
}

fn cursor_up(window: Win, n: i32) {
    cursor_up_inner(window, n, false);
}

/// The effective `'scrolloff'` for `window`.
fn scrolloff(window: Win) -> ::core::ffi::c_long {
    get_scrolloff_value(window) as ::core::ffi::c_long
}

// ---------------------------------------------------------------------------
// The cursor's place in the window

pub fn set_fraction(window: Win) {
    save_fraction(window);
}

/// Remember where the cursor is as a fraction of the window's height, so a
/// resize can put it back in the same relative place.
pub(crate) fn save_fraction(window: Win) {
    if window.w_view_height() > 1 {
        window.set_w_fraction(arith::cursor_fraction(
            window.w_wrow(),
            window.w_view_height(),
        ));
    }
}

pub fn win_fix_scroll(resize: bool) {
    fix_scroll(resize);
}

/// Keep every window's scroll position across a layout change, the way
/// `'splitkeep'` asks for -- "screen" holds the text still on the screen,
/// "topline" holds the top line, and "cursor" (the default) does nothing here.
pub(crate) fn fix_scroll(resize: bool) {
    if P_SPK.first_byte() == b'c' {
        return;
    }
    SKIP_UPDATE_TOPLINE.set(true);
    for wp in windows() {
        if !wp.w_floating() && wp.w_height() != wp.w_prev_height() {
            wp.set_w_do_win_fix_cursor(true);
            let screen = P_SPK.first_byte() == b's';
            if screen
                && wp.w_winrow() != wp.w_prev_winrow()
                && wp.w_botline() - 1 <= wp.buffer().line_count()
            {
                // Scroll `wp` so that the same text stays on the screen.
                let diff =
                    wp.w_winrow() - wp.w_prev_winrow() + (wp.w_height() - wp.w_prev_height());
                let cursor = wp.w_cursor();
                wp.cursor().set_lnum(wp.w_botline() - 1);
                if diff > 0 {
                    cursor_down(wp, diff);
                } else {
                    cursor_up(wp, -diff);
                }
                wp.set_w_fraction(FRACTION_MULT);
                to_fraction(wp, wp.w_prev_height());
                wp.set_w_cursor(cursor);
                wp.set_w_valid(wp.w_valid().without(WinValid::WCOL));
            } else if wp.is_current() {
                wp.set_w_valid(wp.w_valid().without(WinValid::CROW));
            }
            invalidate_botline(wp);
            validate_botline(wp);
        }
        wp.set_w_prev_height(wp.w_height());
        wp.set_w_prev_winrow(wp.w_winrow());
    }
    SKIP_UPDATE_TOPLINE.set(false);
    let state = get_real_state();
    if state & (MODE_NORMAL | MODE_CMDLINE | MODE_TERMINAL) == 0 {
        fix_cursor(false);
    } else if resize {
        fix_cursor(true);
    }
}

/// Move the cursor into the visible part of the window when a resize left it
/// outside `'scrolloff'`.
pub(crate) fn fix_cursor(normal: bool) {
    let wp = Win::current();
    if !wp.w_do_win_fix_cursor()
        || wp.buffer().line_count() < LineNr::new(wp.w_view_height())
        // On the command line it waits for the next resize, so a temporary
        // 'cmdheight' (ui2) does not move the cursor.
        || get_real_state() & MODE_CMDLINE != 0
    {
        return;
    }
    wp.set_w_do_win_fix_cursor(false);
    // Determine the first and last line of the window, `'scrolloff'` included.
    let so = number_as_int(scrolloff(wp).min(::core::ffi::c_long::from(wp.w_view_height() / 2)));
    let lnum = wp.cursor().lnum();
    wp.cursor().set_lnum(wp.w_topline());
    cursor_down(wp, so);
    let top = wp.cursor().lnum();
    wp.cursor().set_lnum(wp.w_botline() - 1);
    cursor_up(wp, so);
    let bot = wp.cursor().lnum();
    wp.cursor().set_lnum(lnum);

    let mut nlnum = LineNr::ZERO;
    if lnum > bot && wp.w_botline() - wp.buffer().line_count() != 1 {
        nlnum = bot;
    } else if lnum < top && wp.w_topline() != LineNr::ONE {
        nlnum = if so == wp.w_view_height() / 2 {
            bot
        } else {
            top
        };
    }
    if nlnum != LineNr::ZERO {
        if normal {
            // Save the position for the `''` mark.
            let _ = setmark(b'\'');
            wp.cursor().set_lnum(nlnum);
        } else {
            wp.set_w_fraction(if nlnum == bot { FRACTION_MULT } else { 0 });
            to_fraction(wp, wp.w_prev_height());
            validate_botline(Win::current());
        }
    }
}

pub fn win_new_height(window: Win, height: c_int) {
    new_win_height(window, height);
}

/// Give window `window` height `height`.
pub(crate) fn new_win_height(window: Win, height: c_int) {
    // Don't want a negative height: happens when splitting a tiny window, and
    // is equalized away soon after.
    let height = height.max(0);
    if window.w_height() == height {
        return;
    }
    window.set_w_height(height);
    window.set_w_pos_changed(true);
    set_inner_size(window, true);
}

pub fn scroll_to_fraction(window: Win, prev_height: c_int) {
    to_fraction(window, prev_height);
}

/// Put the cursor back at the [`save_fraction`] of the window it was at before
/// the resize, scrolling the view to suit.
pub(crate) fn to_fraction(window: Win, prev_height: c_int) {
    let height = window.w_view_height();
    // Don't change `w_topline` when the window has no height, when
    // `'scrollbind'` is set on a window that is not current, or when the whole
    // buffer fits and its first line is visible.
    if height > 0
        && (window.wo_scb() == 0 || window.is_current())
        && (LineNr::new(height) < window.buffer().line_count() || window.w_topline() > LineNr::ONE)
    {
        // Find a `w_topline` that shows the cursor at the same relative
        // position in the window as before (more or less).
        let mut lnum = window.cursor().lnum().max(LineNr::ONE); // can be 0 during startup
        window.set_w_wrow(arith::fraction_row(window.w_fraction(), height));
        let mut line_size = plines_to_col(window, lnum, i64::from(window.cursor().col())) - 1;
        let mut sline = window.w_wrow() - line_size;

        if sline >= 0 {
            // Make sure the whole cursor line is visible, if possible.
            let rows = plines(window, lnum, false);
            if sline > window.w_view_height() - rows {
                sline = window.w_view_height() - rows;
                window.set_w_wrow(window.w_wrow() - (rows - line_size));
            }
        }
        if sline < 0 {
            // The cursor line would go off the top of the screen: make it the
            // first line in the window, and use `w_skipcol` when it does not
            // fit whole.
            window.set_w_wrow(line_size);
            if window.w_wrow() >= window.w_view_height()
                && window.w_view_width() - col_off(window) > 0
            {
                // The cursor must be visible: this overrides the scroll
                // position.
                let width1 = window.w_view_width() - col_off(window);
                let mut skipcol = ColNr::new(width1);
                window.set_w_wrow(window.w_wrow() - 1);
                while window.w_wrow() >= window.w_view_height() {
                    let width2 = window.w_view_width() - col_off(window) + col_off2(window);
                    skipcol += width2;
                    window.set_w_wrow(window.w_wrow() - 1);
                }
                window.set_w_skipcol(skipcol);
            }
        } else if sline > 0 {
            while sline > 0 && lnum > LineNr::ONE {
                if let Some(first) = window.fold_first(lnum) {
                    lnum = first;
                }
                if lnum == LineNr::ONE {
                    // The first line in the buffer is folded.
                    line_size = c_int::from(!decor_conceal_line(window, 0, false));
                    sline -= 1;
                    break;
                }
                lnum -= 1;
                line_size = if lnum == window.w_topline() {
                    plines_nofill(window, lnum, true) + window.w_topfill()
                } else {
                    plines(window, lnum, true)
                };
                sline -= line_size;
            }
            if sline < 0 {
                // The line we want at the top would go off the top of the
                // screen: use the next one instead.
                lnum = window.fold_last(lnum) + 1;
                window.set_w_wrow(window.w_wrow() - (line_size + sline));
            } else if sline > 0 {
                // The first line of the file was reached: use that as topline.
                lnum = LineNr::ONE;
                window.set_w_wrow(window.w_wrow() - sline);
            }
        }
        set_topline(window, lnum);
    }

    if window.is_current() {
        curs_columns(window, 0);
    }
    if prev_height > 0 {
        window.set_w_prev_fraction_row(window.w_wrow());
    }
    window.redraw_later(UPD_SOME_VALID);
    invalidate_botline(window);
}

pub fn win_set_inner_size(window: Win, valid_cursor: bool) {
    set_inner_size(window, valid_cursor);
}

/// Give the window's *text area* the size its frame now implies, and tell the
/// UI, the terminal and the view about it.
pub(crate) fn set_inner_size(window: Win, valid_cursor: bool) {
    let mut width = window.w_width_request();
    if width == 0 {
        width = window.w_width();
    }
    let prev_height = window.w_view_height();
    let mut height = window.w_height_request();
    if height == 0 {
        height = (window.w_height() - window.w_winbar_height()).max(0);
    }
    let keeps_cursor = P_SPK.first_byte() == b'c';

    if height != prev_height {
        if height > 0 && valid_cursor {
            if window.is_current() && (keeps_cursor || window.w_floating()) {
                Win::current().validate_cursor();
            }
            if window.w_view_height() != prev_height {
                // Recursive call: the cursor validation resized this window.
                return;
            }
            if window.w_wrow() != window.w_prev_fraction_row() {
                save_fraction(window);
            }
        }
        window.set_w_view_height(height);
        comp_scroll(window);
        if valid_cursor && !EXITING.get() && (keeps_cursor || window.w_floating()) {
            // With 'smoothscroll' `w_skipcol` is the scroll position: keep
            // it. Otherwise it only keeps the cursor visible and is computed
            // again.
            if window.wo_sms() == 0 {
                window.set_w_skipcol(ColNr::ZERO);
            }
            to_fraction(window, prev_height);
        }
        window.redraw_later(UPD_SOME_VALID);
    }
    if width != window.w_view_width() {
        window.set_w_view_width(width);
        window.set_w_lines_valid(0);
        if valid_cursor {
            changed_line_abv_curs_win(window);
            invalidate_botline(window);
            if window.is_current() && (keeps_cursor || window.w_floating()) {
                curs_columns(window, 1);
            }
        }
        window.redraw_later(UPD_NOT_VALID);
    }
    buf_terminal_check_size(window.buffer());

    let (border_height, border_width) = (win_border_height(window), win_border_width(window));
    let float_stl = if window.w_floating() && window.w_status_height() != 0 {
        STATUS_HEIGHT
    } else {
        0
    };
    window.set_w_height_outer(
        window.w_view_height() + border_height + window.w_winbar_height() + float_stl,
    );
    window.set_w_width_outer(window.w_view_width() + border_width);
    window.set_w_winrow_off(window.w_border_adj()[0] + window.w_winbar_height());
    window.set_w_wincol_off(window.w_border_adj()[3]);
    if ui_has(UI_MULTIGRID) {
        {
            ui_call_win_viewport_margins(
                Integer::from(window.grid_alloc().handle()),
                window.handle() as WindowHandle,
                Integer::from(window.w_winrow_off()),
                Integer::from(window.w_border_adj()[2]),
                Integer::from(window.w_wincol_off()),
                Integer::from(window.w_border_adj()[1]),
            );
        }
    }
    window.set_w_redr_status(true);

    // A resize in the middle of a redraw (a decoration provider printing a
    // message that grows the message window) must not leave the grid the
    // redraw goes on drawing into at its old size.
    if UPDATING_SCREEN.get() {
        win_grid_alloc(window);
    }
}

pub fn win_new_width(window: Win, width: c_int) {
    new_win_width(window, width);
}

/// Give window `window` width `width`.
pub(crate) fn new_win_width(window: Win, width: c_int) {
    window.set_w_width(width.max(0));
    window.set_w_pos_changed(true);
    set_inner_size(window, true);
}

pub fn win_default_scroll(window: Win) -> OptInt {
    default_scroll(window)
}

/// The `'scroll'` a window gets when the option is not set by hand: half its
/// height, and never less than one.
pub(crate) fn default_scroll(window: Win) -> OptInt {
    OptInt::from((window.w_view_height() / 2).max(1))
}

pub fn win_comp_scroll(window: Win) {
    comp_scroll(window);
}

/// Recompute `'scroll'` after a resize, marking it as set by the layout rather
/// than by the user.
pub(crate) fn comp_scroll(window: Win) {
    let old = window.wo_scr();
    window.set_wo_scr(default_scroll(window));
    if window.wo_scr() != old {
        let ctx = &mut window.edit().w_onebuf_opt.wo_script_ctx[WIN_OPT_SCROLL as usize];
        ctx.sc_sid = SID_WINLAYOUT as ScriptId;
        ctx.sc_lnum = LineNr::ZERO;
    }
}

// ---------------------------------------------------------------------------
// The rows that are not text

/// Give the command line the rows 'cmdheight' asks for, taking them from (or
/// giving them back to) the frame at the bottom, from `command_height()`.
pub fn command_height() {
    let mut old_p_ch = number_as_int(TabPage::current().tp_ch_used());

    // Find bottom frame with width of screen.
    let mut frp = lastwin_nofloating(None).frame();
    while frp.fr_width() != COLUMNS.get()
        && let Some(parent) = frp.parent()
    {
        frp = parent;
    }

    // Avoid changing the height of a window with 'winfixheight' set.
    while let Some(prev) = frp.prev()
        && c_int::from(frp.fr_layout()) == FR_LEAF
        && frp.win().is_some_and(|w| w.wo_wfh() != 0)
    {
        frp = prev;
    }

    let mut frp = Some(frp);
    while p_ch() > OptInt::from(old_p_ch) && COMMAND_FRAME_HEIGHT.get() {
        let Some(fr) = frp else {
            err(WinError::NoRoom);
            P_CH.set(OptInt::from(old_p_ch));
            break;
        };
        let spare = fr.fr_height() - fr.min_height(NextCurwin::Unset);
        let h = number_as_int(p_ch() - OptInt::from(old_p_ch)).min(spare);
        fr.add_height(-h);
        old_p_ch += h;
        frp = fr.prev();
    }
    if p_ch() < OptInt::from(old_p_ch)
        && COMMAND_FRAME_HEIGHT.get()
        && let Some(fr) = frp
    {
        fr.add_height(number_as_int(OptInt::from(old_p_ch) - p_ch()));
    }

    // Recompute window positions, then let 'splitkeep' put the text back
    // where it was in a window the command line grew over or gave back to.
    comp_positions();
    win_fix_scroll(true);
    CMDLINE_ROW.set(ROWS.get() - number_as_int(p_ch()));
    REDRAW_CMDLINE.set(true);

    // Clear the cmdheight area.
    if MSG_SCROLLED.get() == 0 && starting.get() != NO_SCREEN {
        let mut grid = default_gridview();
        if !ui_has(UI_MESSAGES) {
            msg_grid_validate();
            grid = msg_grid_view();
        }
        grid_clear(grid, CMDLINE_ROW.get(), ROWS.get(), 0, COLUMNS.get(), 0);
        MSG_ROW.set(CMDLINE_ROW.get());
    }

    // Use the value of p_ch that we remembered: it may have been changed in
    // another tab page.
    TabPage::current().set_tp_ch_used(p_ch());
    MIN_SET_CH.set(p_ch());
}

impl FrameRef {
    /// Add `n` rows to this frame and to every frame above it, from
    /// `frame_add_height()`. Negative `n` takes them away.
    fn add_height(self, n: c_int) {
        new_height(self, self.fr_height() + n, false, false, false);
        for fr in self.ancestors() {
            fr.set_fr_height(fr.fr_height() + n);
        }
    }

    /// The nearest frame at or above `self` that has a row to spare, from
    /// `find_horizontally_resizable_frame()`. `None` when the layout is full.
    fn resizable_ancestor(self) -> Option<FrameRef> {
        let mut fp = self;
        let top = current_topframe();
        while fp.fr_height() <= fp.min_height(NextCurwin::Unset) {
            if fp == top {
                return None;
            }
            let parent = fp.parent().expect("not the top frame");
            fp = match fp.prev() {
                Some(prev) if c_int::from(parent.fr_layout()) == FR_COL => prev,
                _ => parent,
            };
        }
        Some(fp)
    }

    /// Make room for the status line `self`'s window has just been given.
    ///
    /// When the row comes from another frame, this frame is grown back with
    /// `frame_setheight()`, which keeps every frame between the two
    /// consistent (3a39646693).
    fn resize_for_status(self) -> Result<(), WinError> {
        let wp = self.win().expect("a leaf frame holds a window");
        let Some(fp) = self.resizable_ancestor() else {
            return Err(err(WinError::NoRoom));
        };
        if fp != self {
            let old_height = self.fr_height();
            self.set_height(old_height + 1, false);
            if self.fr_height() == old_height {
                return Err(err(WinError::NoRoom));
            }
            comp_positions();
        } else {
            new_win_height(wp, wp.w_height() - 1);
        }
        Ok(())
    }

    /// Make room for the window bar `self`'s window has just been given, which --
    /// unlike a status line -- cannot come out of the window's own text: the
    /// frame grows by a row, from wherever `frame_setheight()` finds one
    /// (bc9d27b0bc).
    fn resize_for_winbar(self) -> Result<(), WinError> {
        let old_height = self.fr_height();
        self.set_height(old_height + 1, false);
        if self.fr_height() == old_height {
            return Err(err(WinError::NoRoom));
        }
        comp_positions();
        Ok(())
    }

    /// Add or remove the status lines `'laststatus'` asks for, over every window in
    /// this frame.
    fn set_last_status(self, statusline: bool, is_stl_global: bool) {
        let Some(wp) = self.win() else {
            for fp in self.children() {
                fp.set_last_status(statusline, is_stl_global);
            }
            return;
        };
        if is_bottom_window(wp) {
            if wp.w_status_height() != 0 && (!statusline || is_stl_global) {
                remove_status_line(wp, false);
            } else if wp.w_status_height() == 0 && !is_stl_global && statusline {
                // Add a status line, taking a row from wherever there is one.
                wp.set_w_status_height(STATUS_HEIGHT);
                if self.resize_for_status().is_err() {
                    return;
                }
                comp_col();
            }
            if (wp.w_height() - wp.w_prev_height()).abs() == 1 {
                wp.set_w_prev_height(wp.w_height());
            }
        } else if wp.w_status_height() != 0 && is_stl_global {
            remove_status_line(wp, true);
        } else if wp.w_status_height() == 0 && !is_stl_global {
            wp.set_w_status_height(STATUS_HEIGHT);
            wp.set_w_hsep_height(0);
            comp_col();
        }
    }
}

pub fn last_status(morewin: bool) {
    update_last_status(morewin);
}

/// Add or remove the last window's status line, whichever `'laststatus'` and
/// the number of windows now call for.
pub(crate) fn update_last_status(morewin: bool) {
    // If the window has a status line and it is not needed, or the other way
    // round, add or remove one.
    current_topframe().set_last_status(last_stl_rows(morewin) > 0, global_stl_rows() > 0);
    win_float_anchor_laststatus();
}

pub fn win_remove_status_line(window: Win, add_hsep: bool) {
    remove_status_line(window, add_hsep);
}

/// Take `window`'s status line away, giving its row either to a horizontal
/// separator or back to the window's text.
pub(crate) fn remove_status_line(window: Win, add_hsep: bool) {
    window.set_w_status_height(0);
    if add_hsep {
        window.set_w_hsep_height(1);
    } else {
        let text = if window.w_floating() {
            window.w_view_height()
        } else {
            window.w_height()
        };
        new_win_height(window, text + STATUS_HEIGHT);
    }
    comp_col();
    window.edit().w_click_defs.status = ClickLine::default();
}

/// Why a window did not get the window bar `'winbar'` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WinbarRefused {
    /// A floating window one line high: E36 is said, and the other windows
    /// may still take theirs.
    FloatTooSmall,
    /// The layout had no line to give (said), or the caller gave no leave to
    /// make room (silent): the windows after this one get none either.
    NoRoom,
}

/// Give `window` the window bar `'winbar'` asks for, or take it away.
pub(crate) fn set_winbar_win(
    window: Win,
    make_room: bool,
    valid_cursor: bool,
) -> Result<(), WinbarRefused> {
    let global = p_wbr(|value| c_int::from(value.to_bytes().first().copied().unwrap_or(0)));
    let local = c_int::from(window.read().w_onebuf_opt.wo_wbr.first_byte());
    let winbar_height = if window.w_floating() {
        c_int::from(local != 0)
    } else {
        c_int::from(global != 0 || local != 0)
    };
    if window.w_winbar_height() != winbar_height {
        if winbar_height == 1 && window.w_view_height() <= 1 {
            if window.w_floating() {
                err(WinError::NoRoom);
                return Err(WinbarRefused::FloatTooSmall);
            } else if !make_room || window.frame().resize_for_winbar().is_err() {
                return Err(WinbarRefused::NoRoom);
            }
        }
        window.set_w_winbar_height(winbar_height);
        set_inner_size(window, valid_cursor);
        if winbar_height == 0 {
            window.edit().w_click_defs.winbar = ClickLine::default();
        }
    }
    Ok(())
}

pub fn set_winbar(make_room: bool) {
    set_winbar_curtab(make_room, true);
}

/// Add or remove the window bars of the current tab page's windows; stops
/// at the first window that cannot make room for one.
fn set_winbar_curtab(make_room: bool, valid_cursor: bool) {
    for wp in windows() {
        if set_winbar_win(wp, make_room, valid_cursor) == Err(WinbarRefused::NoRoom) {
            break;
        }
    }
}

/// [`set_winbar`] for every tab page: the global 'winbar' changed, and a
/// hidden tab page must not keep a stale winbar height.
pub(crate) fn set_winbar_all(make_room: bool) {
    set_winbar_curtab(make_room, true);
    let current = TabPage::current();
    for tab in tabs().filter(|&tab| tab != current).collect::<Vec<_>>() {
        let Some(win) = tab.current_window() else {
            continue;
        };
        // A no-display switch makes the hidden tab's frame and windows the
        // current ones without drawing or firing anything.
        let flags = CtxSwitchFlags::NO_EVENTS | CtxSwitchFlags::NO_DISPLAY;
        let (switch, entered) = CtxSwitch::to_win(win, Some(tab), flags);
        if entered {
            set_winbar_curtab(make_room, false);
        }
        switch.restore();
    }
}

pub fn tabline_height() -> c_int {
    tabline_rows()
}

/// The rows `'showtabline'` takes off the top of the screen.
pub(crate) fn tabline_rows() -> c_int {
    // Tabline is always 0 when the UI draws it itself.
    if ui_has(UI_TABLINE) {
        return 0;
    }
    debug_assert!(tabs().next().is_some(), "first_tabpage");
    match p_stal() {
        // Only draw the tab line for a second tab page.
        1 => tabs().nth(1).map_or(0, |_| 1),
        0 => 0,
        _ => 1,
    }
}

pub fn global_winbar_height() -> c_int {
    global_winbar_rows()
}

/// The rows a global `'winbar'` takes off every window.
pub(crate) fn global_winbar_rows() -> c_int {
    c_int::from(P_WBR.first_byte() != 0)
}

pub(crate) fn global_stl_height() -> c_int {
    global_stl_rows()
}

/// The rows a global status line (`'laststatus'` = 3) takes.
pub(crate) fn global_stl_rows() -> c_int {
    if p_ls() == 3 as OptInt {
        STATUS_HEIGHT
    } else {
        0
    }
}

pub fn last_stl_height(morewin: bool) -> c_int {
    last_stl_rows(morewin)
}

/// Whether the last window gets a status line, given `'laststatus'` and
/// whether a window is about to be added.
pub(crate) fn last_stl_rows(morewin: bool) -> c_int {
    let alone = is_only_window(first_window(), None);
    if p_ls() > 1 as OptInt || (p_ls() == 1 as OptInt && (morewin || !alone)) {
        STATUS_HEIGHT
    } else {
        0
    }
}

/// The first window of the current tab page.
fn first_window() -> Win {
    windows().next().expect("a tab page has a window")
}

pub fn min_rows(tabpage: TabPage) -> c_int {
    min_rows_of(tabpage)
}

/// The fewest rows tab page `tabpage` can be drawn in.
pub(crate) fn min_rows_of(tabpage: TabPage) -> c_int {
    if windows().next().is_none() {
        return MIN_LINES;
    }
    let mut total = tabpage.topframe().min_height(NextCurwin::Unset);
    total += tabline_rows() + global_stl_rows();
    if cmdheight_of(tabpage) > 0 as OptInt {
        total += 1; // Include the last statusline.
    }
    total
}

/// The `'cmdheight'` in force on tab page `tabpage`, which for the current one is
/// the global option rather than the saved copy.
fn cmdheight_of(tabpage: TabPage) -> OptInt {
    if tabpage.is_current() {
        p_ch()
    } else {
        tabpage.tp_ch_used()
    }
}

pub fn min_rows_for_all_tabpages() -> c_int {
    min_rows_all_tabpages()
}

/// The fewest rows every tab page can be drawn in at once.
pub(crate) fn min_rows_all_tabpages() -> c_int {
    if windows().next().is_none() {
        return MIN_LINES;
    }
    let mut total = 0;
    for tp in tabs() {
        let mut n = tp.topframe().min_height(NextCurwin::Unset);
        if cmdheight_of(tp) > 0 as OptInt {
            n += 1;
        }
        total = total.max(n);
    }
    total + tabline_rows() + global_stl_rows()
}

/// The fewest columns every tab page can be drawn in at once.
pub(crate) fn min_cols_for_all_tabpages() -> c_int {
    if windows().next().is_none() {
        return crate::option::MIN_COLUMNS;
    }
    tabs()
        .map(|tp| tp.topframe().min_width(NextCurwin::Unset))
        .max()
        .unwrap_or(0)
}

pub fn only_one_window() -> bool {
    // If there is another tab page there always is another window.
    if tabs().nth(1).is_some() {
        return false;
    }
    let count = windows()
        .filter(|wp| {
            if wp.w_buffer().is_null() || is_autocmd_window(Some(*wp)) {
                return false;
            }
            let (help, cur_help) = (buf_is_help(wp.buffer_or_none()), buf_is_help(current_buf()));
            let skip = (help && !cur_help) || wp.w_floating() || wp.wo_pvw() != 0;
            !skip || wp.is_current()
        })
        .count();
    count <= 1
}
