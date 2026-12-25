//! Setting a window's size explicitly -- `:resize`, and dragging a
//! separator.
//!
//! [`setheight_win`] and [`setwidth_win`] are the `:resize` /
//! `:vertical resize` entry points; [`FrameRef::set_height`] and
//! [`FrameRef::set_width`] take the room from the frames around the one being
//! sized, as [`winlayout`] works it out. [`win_drag_status_line`] and
//! [`win_drag_vsep_line`] are the mouse forms,
//! and [`comp_positions`]/[`FrameRef::compute_position`] recompute every window's screen
//! position afterwards.
//!
//! Original: `src/nvim/window.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use winlayout::{Axis, Favored};

use crate::narrow::number_as_int;
use core::ffi::c_int;

use super::plan::Plan;
use super::*;
use crate::drawscreen::state::REDRAW_CMDLINE;
use crate::drawscreen::{UPD_NOT_VALID, UPD_SOME_VALID, UPD_VALID, showmode};
use crate::option::defs::{OptError, OptSet};
use crate::option::vars::{P_WMH, P_WMW, p_ch, p_wmh, p_wmw};
use crate::types::{FLOAT_RELATIVE_WINDOW, OptInt};
use crate::ui::state::{COLUMNS, ROWS};
use crate::winfloat::win_config_float;
use crate::winlayer::{FrameRef, Win, windows_back};

pub fn win_comp_pos() -> c_int {
    comp_positions()
}

/// Recompute every window's screen position from the frame tree, and answer
/// the row the command line starts on.
pub(crate) fn comp_positions() -> c_int {
    let mut row = tabline_rows();
    let mut col = 0;
    current_topframe().compute_position(&mut row, &mut col);
    // A float anchored to a window may have moved with it. Floats sit at the
    // end of the window list, so the walk back from `lastwin` stops at the
    // first window that is not one.
    for win in windows_back().take_while(|w| w.w_floating()) {
        if win.config_relative() == FLOAT_RELATIVE_WINDOW {
            win.set_w_pos_changed(true);
        }
    }
    row + global_stl_rows()
}

impl FrameRef {
    /// Give this frame and everything in it its screen position, advancing
    /// `row` and `col` past it, from `frame_comp_pos()`.
    pub(crate) fn compute_position(self, row: &mut c_int, col: &mut c_int) {
        if let Some(wp) = self.win() {
            // Avoid an extra redraw when the position has not changed.
            if wp.w_winrow() != *row || wp.w_wincol() != *col {
                wp.set_w_winrow(*row);
                wp.set_w_wincol(*col);
                wp.redraw_later(UPD_NOT_VALID);
                wp.set_w_redr_status(true);
                wp.set_w_pos_changed(true);
            }
            let h = wp.w_height() + wp.w_hsep_height() + wp.w_status_height();
            *row += h.min(self.fr_height());
            *col += wp.w_width() + wp.w_vsep_width();
        } else {
            let startrow = *row;
            let startcol = *col;
            for frp in self.children() {
                if c_int::from(self.fr_layout()) == FR_ROW {
                    // All frames in a row start at the same row.
                    *row = startrow;
                } else {
                    // All frames in a column start at the same column.
                    *col = startcol;
                }
                frp.compute_position(row, col);
            }
        }
    }

    /// Give this frame height `height`, resizing everything around it to fit,
    /// from `frame_setheight()`.
    ///
    /// With `from_top` the top edge stays put: the room comes from the frames
    /// below first, then from those above. Without it the bottom edge stays,
    /// the frames above pay first, and the command line lends nothing.
    pub(super) fn set_height(self, height: c_int, from_top: bool) {
        self.set_size(Axis::Height, height, from_top);
    }

    /// [`FrameRef::set_height`] with the axes exchanged, from `frame_setwidth()`.
    pub(crate) fn set_width(self, width: c_int, from_left: bool) {
        self.set_size(Axis::Width, width, from_left);
    }

    fn set_size(self, axis: Axis, size: c_int, from_start: bool) {
        let mut plan = Plan::around(self);
        let ix = plan.ix(self);
        plan.tree.set_size(axis, ix, size, from_start);
        plan.apply();
    }
}

pub fn win_setheight(height: c_int) {
    setheight_win(height, Win::current());
}

pub fn win_setheight_win(height: c_int, win: Win) {
    setheight_win(height, win);
}

/// Give `win` height `height`, moving the other windows around it to fit,
/// its top edge staying put.
pub(crate) fn setheight_win(height: c_int, win: Win) {
    setheight_win_anchored(height, win, true);
}

/// [`setheight_win`], keeping the top edge put with `from_top` and the
/// bottom one without: see [`FrameRef::set_height`].
pub(crate) fn setheight_win_anchored(height: c_int, win: Win, from_top: bool) {
    // Always keep the current window at least one line high, even when
    // 'winminheight' is zero; two when it has a window bar.
    let floor = number_as_int(if win.is_current() {
        p_wmh().max(1)
    } else {
        p_wmh()
    }) + win.w_winbar_height();
    let height = height.max(floor);

    if win.w_floating() {
        win.set_config_height(height.max(1));
        win_config_float(win, win.config());
        win.redraw_later(UPD_VALID);
    } else {
        let chrome = arith::height_with_chrome(height, win.w_hsep_height(), win.w_status_height());
        win.frame().set_height(chrome, from_top);
        // Recompute the window positions.
        comp_positions();
        fix_scroll(true);
        redraw_all(UPD_NOT_VALID);
        REDRAW_CMDLINE.set(true);
    }
}

pub fn win_setwidth(width: c_int) {
    setwidth_win(width, Win::current());
}

pub fn win_setwidth_win(width: c_int, window: Win) {
    setwidth_win(width, window);
}

/// Give `window` width `width`, moving the other windows around it to fit,
/// its left edge staying put.
pub(crate) fn setwidth_win(width: c_int, window: Win) {
    setwidth_win_anchored(width, window, true);
}

/// [`setwidth_win`], keeping the left edge put with `from_left` and the
/// right one without.
pub(crate) fn setwidth_win_anchored(width: c_int, window: Win, from_left: bool) {
    // Always keep the current window at least one column wide, even when
    // 'winminwidth' is zero.
    let width = if window.is_current() {
        width.max(number_as_int(p_wmw())).max(1)
    } else {
        width.max(0)
    };
    if window.w_floating() {
        window.set_config_width(width);
        win_config_float(window, window.config());
        window.redraw_later(UPD_NOT_VALID);
    } else {
        window.frame().set_width(
            arith::width_with_chrome(width, window.w_vsep_width()),
            from_left,
        );
        // Recompute the window positions.
        comp_positions();
        redraw_all(UPD_NOT_VALID);
    }
}

pub fn did_set_winminheight(_args: &mut OptSet) -> Result<(), OptError> {
    let mut first = true;
    // Loop until there is a 'winminheight' that is possible.
    while p_wmh() > 0 as OptInt {
        let room = ROWS.get() - number_as_int(p_ch());
        if room >= min_rows_all_tabpages() {
            break;
        }
        P_WMH.set(p_wmh() - 1);
        if first {
            err(WinError::NoRoom);
            first = false;
        }
    }
    Ok(())
}

pub fn did_set_winminwidth(_args: &mut OptSet) -> Result<(), OptError> {
    let mut first = true;
    while p_wmw() > 0 as OptInt {
        if COLUMNS.get() >= current_topframe().min_width(Favored::Current) {
            break;
        }
        P_WMW.set(p_wmw() - 1);
        if first {
            err(WinError::NoRoom);
            first = false;
        }
    }
    Ok(())
}

pub fn win_drag_status_line(dragwin: Win, offset: c_int) {
    drag_status_line(dragwin, offset);
}

/// Move the status line below `dragwin` by `offset` rows, taking the room from
/// the frames below it (or above, for a negative offset).
fn drag_status_line(dragwin: Win, offset: c_int) {
    let mut plan = Plan::around(dragwin.frame());
    let ix = plan.ix(dragwin.frame());
    if !plan.tree.drag_status_line(ix, offset) {
        return;
    }
    plan.apply();
    comp_positions();
    fix_scroll(true);
    redraw_all(UPD_SOME_VALID);
    showmode();
}

pub fn win_drag_vsep_line(dragwin: Win, offset: c_int) {
    drag_vsep_line(dragwin, offset);
}

/// [`drag_status_line`] for the separator right of `dragwin`.
fn drag_vsep_line(dragwin: Win, offset: c_int) {
    let mut plan = Plan::around(dragwin.frame());
    let ix = plan.ix(dragwin.frame());
    if !plan.tree.drag_separator(ix, offset) {
        return;
    }
    plan.apply();
    comp_positions();
    redraw_all(UPD_NOT_VALID);
}
