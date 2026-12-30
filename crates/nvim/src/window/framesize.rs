//! Frame sizes: what [`winlayout`] works out, asked of one frame.
//!
//! [`new_height`] and [`new_width`] give a frame another size;
//! [`FrameRef::min_height`] and [`FrameRef::min_width`] answer how small it may
//! become.  The `add_statusline`/`add_hsep`/`set_vsep` trio adjusts the non-text
//! rows and columns when the layout changes around them.
//!
//! Original: `src/nvim/window.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use winlayout::{Axis, Favored};

use super::plan::Plan;
use super::*;
use crate::winlayer::{FrameRef, Win};

impl FrameRef {
    /// The rows this frame can not do without.
    pub(crate) fn min_height(self, favored: Favored) -> c_int {
        min_size(self, Axis::Height, favored)
    }

    /// The columns this frame can not do without.
    pub(crate) fn min_width(self, favored: Favored) -> c_int {
        min_size(self, Axis::Width, favored)
    }

    /// Whether `'winfixheight'` keeps `self` at its height: a window that has
    /// it, a row with any such frame in it, or a column of them.
    pub(crate) fn fixed_height(self) -> bool {
        let plan = Plan::of(self);
        plan.tree.is_fixed(Axis::Height, plan.tree.top())
    }

    /// [`FrameRef::fixed_height`] with the axes exchanged: `'winfixwidth'`, and
    /// it is a *column* that is fixed as soon as one child is.
    pub(crate) fn fixed_width(self) -> bool {
        let plan = Plan::of(self);
        plan.tree.is_fixed(Axis::Width, plan.tree.top())
    }

    /// Give the windows along the bottom of `self` a status line, without changing
    /// any height: the caller has already made room.
    pub(crate) fn add_statusline(self) {
        if let Some(win) = self.win() {
            win.set_w_status_height(STATUS_HEIGHT);
        } else if c_int::from(self.fr_layout()) == FR_ROW {
            // Handle all the frames in the row.
            self.children().for_each(FrameRef::add_statusline);
        } else {
            debug_assert!(
                c_int::from(self.fr_layout()) == FR_COL,
                "frp->fr_layout == FR_COL"
            );
            // Only the last frame in the column needs a status line.
            if let Some(last) = self.children().last() {
                last.add_statusline();
            }
        }
    }

    /// [`FrameRef::add_statusline`] for the horizontal separator `'laststatus'` = 3 draws in
    /// a status line's place.
    pub(crate) fn add_hsep(self) {
        if let Some(win) = self.win() {
            win.set_w_hsep_height(1 as c_int);
        } else if c_int::from(self.fr_layout()) == FR_ROW {
            self.children().for_each(FrameRef::add_hsep);
        } else {
            debug_assert!(
                c_int::from(self.fr_layout()) == FR_COL,
                "frp->fr_layout == FR_COL"
            );
            if let Some(last) = self.children().last() {
                last.add_hsep();
            }
        }
    }

    /// Add or remove the separator column along the right edge of `self`, taking
    /// the column it needs out of the windows' text.
    pub(crate) fn set_vsep(self, add: bool) {
        if let Some(win) = self.win() {
            if add && win.w_vsep_width() == 0 {
                if win.w_width() > 0 {
                    win_new_width(win, win.w_width() - 1);
                }
                win.set_w_vsep_width(1 as c_int);
            } else if !add && win.w_vsep_width() == 1 {
                win_new_width(win, win.w_width() + 1);
                win.set_w_vsep_width(0 as c_int);
            }
        } else if c_int::from(self.fr_layout()) == FR_COL {
            // Handle all the frames in the column.
            self.children().for_each(|child| child.set_vsep(add));
        } else {
            debug_assert!(
                c_int::from(self.fr_layout()) == FR_ROW,
                "frp->fr_layout == FR_ROW"
            );
            // Only the last frame in the row needs a separator.
            if let Some(last) = self.children().last() {
                last.set_vsep(add);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// New sizes

fn min_size(frame: FrameRef, axis: Axis, favored: Favored) -> c_int {
    let plan = Plan::of(frame);
    plan.tree.min_size(axis, plan.tree.top(), favored)
}

/// Give `frame` and what is in it height `height`, from `frame_new_height()`.
///
/// `topfirst` starts at the top of a column rather than at the bottom, and `wfh`
/// skips `'winfixheight'` windows.
pub(crate) fn new_height(frame: FrameRef, height: c_int, topfirst: bool, wfh: bool) {
    resize(frame, Axis::Height, height, topfirst, wfh);
}

/// [`new_height`] with the axes exchanged, from `frame_new_width()`.
pub(crate) fn new_width(frame: FrameRef, width: c_int, leftfirst: bool, wfw: bool) {
    resize(frame, Axis::Width, width, leftfirst, wfw);
}

fn resize(frame: FrameRef, axis: Axis, size: c_int, from_start: bool, keep_fixed: bool) {
    let mut plan = Plan::around(frame);
    let ix = plan.ix(frame);
    plan.tree.resize(axis, ix, size, from_start, keep_fixed);
    plan.apply();
}

/// Set a leaf frame's width from the window it contains.
pub(crate) fn frame_fix_width(window: Win) {
    let frame = window.frame();
    frame.set_fr_width(window.w_width() + window.w_vsep_width());
}

/// Set a leaf frame's height from the window it contains.
pub(crate) fn frame_fix_height(window: Win) {
    let frame = window.frame();
    frame.set_fr_height(window.w_height() + window.w_hsep_height() + window.w_status_height());
}
