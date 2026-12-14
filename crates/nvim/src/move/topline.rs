//! Deciding which line the window starts at -- `update_topline()` and the
//! validity bookkeeping around it.
//!
//! [`update_topline`] is the entry point every redraw goes through: it decides
//! whether the cursor has left the visible range and, if so, hands off to the
//! `scroll_cursor_*` family to pick a new `w_topline`.  Around it sit
//! `'scrolljump'`, the `'scrolloff'` margin test, the "did the cursor move?"
//! memo that lets a redraw skip the work entirely, and `set_topline`, the
//! explicit form used when something else has already chosen the line.
//!
//! Original: `src/nvim/move.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use super::*;
use crate::buffer::buf_is_empty;
use crate::drawscreen::state::DOLLAR_VCOL;
use crate::drawscreen::{
    UPD_NOT_VALID, UPD_SOME_VALID, UPD_VALID, conceal_check_visual, conceal_reveal_changed,
};
use crate::grid::default_grid_ref;
use crate::mouse::state::MOUSE_DRAGGING;
use crate::option::vars::p_sj;
use crate::option::{ScrollMargin, ScrollOff};
use crate::os::libc::int64_t;
use crate::plines::{getvvcol_disp, has_extconceal};
use crate::types::{LineNr, OptInt};
use crate::window::state::SKIP_UPDATE_TOPLINE;
use crate::winlayer::{Win, tab_windows};

/// [`Win::update_topline`], for the callers still holding a raw window.
pub fn update_topline(window: Win) {
    window.update_topline();
}

impl Win {
    /// Move `w_topline` so that the cursor is on the screen, with 'scrolloff'
    /// lines of context above and below it where the buffer allows.
    pub(crate) fn update_topline(self) {
        update_topline_win(self);
    }
}

fn update_topline_win(win: Win) {
    // With 'splitkeep' the cursor is moved instead.
    if SKIP_UPDATE_TOPLINE.get() {
        return;
    }

    // No screen yet, or a window with no room: just show the cursor line.
    if !default_grid_ref().is_allocated() || win.w_view_height() == 0 {
        win.check_cursor_lnum();
        win.set_w_topline(win.cursor().lnum());
        win.set_w_botline(win.w_topline());
        win.set_w_viewport_invalid(true);
        win.set_w_scbind_pos(1);
        return;
    }

    win.check_cursor_moved();
    // Cursor checks update `w_valid_cursor`; the line the view was chosen
    // for is tracked apart, so those checks do not hide a pending update.
    if win.cursor().lnum() != win.w_topline_cursor_lnum() {
        win.set_w_valid(win.w_valid().without(WinValid::TOPLINE));
    }
    if win.w_valid().has(WinValid::TOPLINE) {
        return;
    }

    let mut check_botline = false;
    let so = ScrollOff::of(win, ScrollMargin::Lines);
    let save_so = so.get();

    // Dragging with the mouse should not scroll that quickly. This writes
    // the option value itself and restores it on the way out, so a window
    // reading `&l:scrolloff` from inside a drag sees the slowed-down one.
    if MOUSE_DRAGGING.get() > 0 {
        so.set(OptInt::from(MOUSE_DRAGGING.get() - 1));
    }
    let eof_pressure = win.scrolloffpad_eof_pressure(win.cursor().lnum(), so.get());

    let old_topline = win.w_topline();
    let old_topfill = win.w_topfill();

    if buf_is_empty(win.buffer()) {
        // Special case: an empty file always starts at line 1.
        if win.w_topline() != LineNr::ONE {
            win.redraw_later(UPD_NOT_VALID);
        }
        win.set_w_topline(LineNr::ONE);
        win.set_w_botline(LineNr::new(2));
        win.set_w_skipcol(ColNr::ZERO);
        win.set_w_valid(win.w_valid() | (WinValid::BOTLINE | WinValid::BOTLINE_AP));
        win.set_w_viewport_invalid(true);
        win.set_w_scbind_pos(1);
    } else if check_topline(win) {
        let halfheight = arith::recentre_threshold(win.w_view_height());
        // How far the cursor is above the top of the window, give or take:
        // an approximation of how much would have to be scrolled.
        let n = if win.lines_concealed() {
            unconcealed_above(win, halfheight, so.get())
        } else {
            (i64::from(win.w_topline()) + so.get() - i64::from(win.cursor().lnum())) as int64_t
        };
        // Far out to begin with: put the cursor in the middle of the window.
        // Close, or a 'scrolljump' of half the window or more: put it near
        // the top, as scrolling down does.
        let min_scroll = arith::scrolljump_lines(p_sj(), win.w_view_height());
        if eof_pressure {
            win.scroll_cursor_halfway(true, true);
        } else if n >= int64_t::from(halfheight) && min_scroll < halfheight {
            win.scroll_cursor_halfway(false, false);
        } else {
            scroll_cursor_top(win, min_scroll, 0);
            check_botline = true;
        }
    } else {
        // Make sure the top line is the first line of a fold.
        win.set_w_topline(win.fold_first(win.w_topline()).unwrap_or(win.w_topline()));
        check_botline = true;
    }

    // The cursor below the bottom of the window: scroll it into view.
    // Recompute `w_botline` first when it is invalid, to avoid a later
    // redraw; when it was only approximated a redraw may still be needed in
    // a few cases, but recomputing it for every small change costs more.
    if check_botline {
        if !win.w_valid().has(WinValid::BOTLINE_AP) {
            win.validate_botline();
        }
        if win.w_botline() <= win.buffer().line_count() || win.use_scrolloffpad() {
            if win.cursor().lnum() < win.w_botline() {
                check_botline = !enough_below(win, so.get(), eof_pressure);
            }
            if check_botline {
                let n = if win.lines_concealed() {
                    unconcealed_below(win, so.get())
                } else {
                    (OptInt::from(win.cursor().lnum() - win.w_botline() + 1) + so.get()) as int64_t
                };
                if n <= int64_t::from(win.w_view_height() + 1) {
                    if eof_pressure {
                        win.scroll_cursor_halfway(true, true);
                    } else {
                        scroll_cursor_bot(
                            win,
                            arith::scrolljump_lines(p_sj(), win.w_view_height()),
                            false,
                        );
                    }
                } else {
                    win.scroll_cursor_halfway(eof_pressure, eof_pressure);
                }
            }
        }
    }

    win.set_topline_valid();
    win.set_w_viewport_invalid(true);
    win.check_anchored_floats();

    // The top line moved, so the window has to be redrawn.
    if win.w_topline() != old_topline || win.w_topfill() != old_topfill {
        DOLLAR_VCOL.set(ColNr::NONE);
        win.redraw_later(UPD_VALID);

        // Without 'smoothscroll' there is nothing for `w_skipcol` to mean.
        if win.wo_sms() == 0 {
            win.reset_skipcol();
        } else if win.w_skipcol() != ColNr::ZERO {
            win.redraw_later(UPD_SOME_VALID);
        }

        // `w_skipcol` may have to be set when the cursor is on the top line.
        if win.cursor().lnum() == win.w_topline() {
            win.validate_cursor();
        }
    }

    so.set(save_so);
}

/// Whether the cursor is above the window, or too close to its top for
/// 'scrolloff', or the window shows more filler lines than there is room for.
fn check_topline(win: Win) -> bool {
    if win.w_topline() > LineNr::ONE || win.w_skipcol() > ColNr::ZERO {
        // Above the top line: scrolling is always needed. Far below it and
        // with no folding: scrolling down never is.
        if win.cursor().lnum() < win.w_topline() {
            return true;
        }
        if check_top_offset(win) {
            return true;
        }
        if win.w_skipcol() > ColNr::ZERO && win.cursor().lnum() == win.w_topline() {
            // Is the cursor's own column visible? Add the columns the
            // top-left marker covers.
            let mut pos = win.cursor().get();
            let vcol = getvvcol_disp(win, &mut pos).0;
            let overlap = sms_marker_overlap(win, -1);
            if win.w_skipcol() + overlap > vcol {
                return true;
            }
        }
    }
    // More filler lines than there is room for.
    win.w_topfill() > win.fill_above(win.w_topline())
}

/// Logical lines between the cursor and `w_topline + 'scrolloff'`, counting
/// only lines a decoration does not hide, and stopping once the answer can no
/// longer matter.
fn unconcealed_above(win: Win, halfheight: c_int, so: OptInt) -> int64_t {
    let mut n: int64_t = 0;
    let mut lnum = win.cursor().lnum();
    while i64::from(lnum) < i64::from(win.w_topline()) + so {
        // Stop at the end of the file, or once we know we are far off.
        if lnum >= win.buffer().line_count() || {
            n += int64_t::from(!win.conceals_line(lnum.get(), false));
            n >= int64_t::from(halfheight)
        } {
            break;
        }
        lnum = win.fold_last(lnum) + 1;
    }
    n
}

/// As [`unconcealed_above`], downwards from the cursor to
/// `w_botline - 'scrolloff'`. Upstream stops this one at *more* than the
/// window height rather than at or above it, so the two walks are not
/// symmetric; kept.
fn unconcealed_below(win: Win, so: OptInt) -> int64_t {
    let mut n: int64_t = 0;
    let mut lnum = win.cursor().lnum();
    while i64::from(lnum) >= i64::from(win.w_botline()) - so {
        if lnum <= LineNr::ZERO || {
            n += int64_t::from(!win.conceals_line((lnum - 1).get(), false));
            n > int64_t::from(win.w_view_height() + 1)
        } {
            break;
        }
        lnum = win.fold_first(lnum).unwrap_or(lnum) - 1;
    }
    n
}

/// Whether there are already 'scrolloff' window lines below the cursor, so
/// that nothing has to be scrolled. Under `eof_pressure` ('scrolloffpad'
/// near the end of the buffer) the empty rows are not context, and the
/// cursor is recentred however much there is.
fn enough_below(win: Win, so: OptInt, eof_pressure: bool) -> bool {
    if i64::from(win.cursor().lnum()) < i64::from(win.w_botline()) - so && !win.lines_concealed() {
        return true;
    }
    let mut loff = LineOff {
        // In a fold, count from its last line.
        lnum: win.fold_last(win.cursor().lnum()),
        fill: 0,
        height: 0,
    };
    let empty_rows = if eof_pressure { 0 } else { win.w_empty_rows() };
    let mut n = empty_rows + win.w_filler_rows();
    while loff.lnum < win.w_botline() && (loff.lnum + 1 < win.w_botline() || loff.fill == 0) {
        n += loff.height;
        if OptInt::from(n) >= so {
            break;
        }
        botline_forw(win, &mut loff);
    }
    OptInt::from(n) >= so && !eof_pressure
}

/// Whether there are fewer than 'scrolloff' visible screen lines above the
/// cursor.
///
/// This asks `get_scrolloff_value()` rather than the [`ScrollOff`] its caller
/// is holding, so during a mouse drag the question "is the cursor too close to
/// the top?" uses the real 'scrolloff' while the scroll it triggers uses the
/// slowed-down one. That is upstream's shape, kept.
fn check_top_offset(win: Win) -> bool {
    let so = win.scrolloff();
    if i64::from(win.cursor().lnum()) < i64::from(win.w_topline()) + so || win.lines_concealed() {
        let mut loff = LineOff {
            lnum: win.cursor().lnum(),
            fill: 0,
            height: 0,
        };
        // The filler lines above the top line are always context.
        let mut n = win.w_topfill();
        while int64_t::from(n) < so {
            topline_back(win, &mut loff);
            // Stop once a line above the window has been counted.
            if loff.lnum < win.w_topline() || (loff.lnum == win.w_topline() && loff.fill > 0) {
                break;
            }
            n += loff.height;
        }
        if int64_t::from(n) < so {
            return true;
        }
    }
    false
}

/// Recompute `w_curswant` from the cursor's virtual column.
pub fn update_curswant_force() {
    let win = Win::current();
    win.validate_virtcol();
    win.set_w_curswant(win.w_virtcol());
    win.set_w_set_curswant(false);
}

/// [`update_curswant_force`], but only when something asked for it.
pub fn update_curswant() {
    if Win::current().w_set_curswant() {
        update_curswant_force();
    }
}

/// [`Win::check_cursor_moved`], for the callers still holding a raw window.
pub fn check_cursor_moved(window: Win) {
    window.check_cursor_moved();
}

impl Win {
    /// Notice that the cursor moved since the last check, and drop the
    /// `w_valid` flags that no longer hold.
    pub(super) fn check_cursor_moved(self) {
        check_cursor_moved_win(self);
    }

    /// A window setting changed in a way that needs the cursor position,
    /// `w_botline` and `w_topline` recomputed and the window redrawn --
    /// 'wrap' or folding, for instance.
    pub(super) fn changed_window_setting(self) {
        self.set_w_lines_valid(0);
        self.invalidate_above_cursor();
        self.set_w_valid(
            self.w_valid()
                .without(WinValid::BOTLINE | WinValid::BOTLINE_AP | WinValid::TOPLINE),
        );
        self.redraw_later(UPD_NOT_VALID);
    }
}

fn check_cursor_moved_win(win: Win) {
    if win.is_current() {
        conceal_check_visual();
    }
    if win.cursor().lnum() != win.w_valid_cursor().lnum {
        win.set_w_valid(win.w_valid().without(
            WinValid::WROW
                | WinValid::WCOL
                | WinValid::VIRTCOL
                | WinValid::CHEIGHT
                | WinValid::CROW,
        ));
        if win.is_current()
            && win.w_valid_cursor().lnum > LineNr::ZERO
            && win.wo_cole() >= 1
            && !win.conceal_cursor_line()
        {
            let old = win.w_valid_cursor().lnum;
            let new = win.cursor().lnum();
            // Concealed-line visibility toggled.
            if win.conceals_line((new - 1).get(), true) || win.conceals_line((old - 1).get(), true)
            {
                win.changed_window_setting();
            } else if has_extconceal(win) {
                conceal_reveal_changed(win, old, old);
                conceal_reveal_changed(win, new, new);
            }
        }
        win.set_w_valid_cursor(win.w_cursor());
        win.set_w_valid_leftcol(win.w_leftcol());
        win.set_w_valid_skipcol(win.w_skipcol());
        win.set_w_viewport_invalid(true);
    } else if win.w_skipcol() != win.w_valid_skipcol() {
        win.set_w_valid(win.w_valid().without(
            WinValid::WROW
                | WinValid::WCOL
                | WinValid::VIRTCOL
                | WinValid::CHEIGHT
                | WinValid::CROW
                | WinValid::BOTLINE
                | WinValid::BOTLINE_AP,
        ));
        win.set_w_valid_cursor(win.w_cursor());
        win.set_w_valid_leftcol(win.w_leftcol());
        win.set_w_valid_skipcol(win.w_skipcol());
    } else if win.cursor().col() != win.w_valid_cursor().col
        || win.w_leftcol() != win.w_valid_leftcol()
        || win.cursor().coladd() != win.w_valid_cursor().coladd
    {
        win.set_w_valid(
            win.w_valid()
                .without(WinValid::WROW | WinValid::WCOL | WinValid::VIRTCOL),
        );
        win.edit().w_valid_cursor.col = win.cursor().col();
        win.set_w_valid_leftcol(win.w_leftcol());
        win.edit().w_valid_cursor.coladd = win.cursor().coladd();
        win.set_w_viewport_invalid(true);
    }
}

/// [`Win::changed_window_setting`], for the callers still holding a raw
/// window.
pub fn changed_window_setting(window: Win) {
    window.changed_window_setting();
}

/// [`changed_window_setting`] for every window of every tab page.
pub fn changed_window_setting_all() {
    for win in tab_windows() {
        win.changed_window_setting();
    }
}

/// Put the window's top line at `lnum`, approximating `w_botline` rather than
/// recomputing it.
pub fn set_topline(win: Win, lnum: LineNr) {
    let prev_topline = win.w_topline();
    // Go to the first line of a closed fold.
    let lnum = win.fold_first(lnum).unwrap_or(lnum);
    let shift = lnum - win.w_topline();
    win.set_w_botline(win.w_botline() + shift);
    let last = win.buffer().line_count() + 1;
    if win.w_botline() > last {
        win.set_w_botline(last);
    }
    win.set_w_topline(lnum);
    win.set_w_topline_was_set(true);
    if lnum != prev_topline {
        // The filler lines are kept when the top line did not change.
        win.set_w_topfill(0);
    }
    win.set_w_valid(
        win.w_valid()
            .without(WinValid::WROW | WinValid::CROW | WinValid::BOTLINE | WinValid::TOPLINE),
    );
    // Not WinValid::TOPLINE: 'scrolloff' still has to be checked.
    win.redraw_later(UPD_VALID);
}
