//! The per-line answers the drawer and the fold code ask.
//!
//! [`diff_status`] says what a line's diff status is --
//! changed, added, filler, or unchanged -- which is what both the
//! highlighting and [`diff_check_fill`]'s filler count are read off.
//! [`diff_infold`] decides whether a line belongs inside a closed diff fold,
//! and [`diff_redraw`] is what marks the diffed windows dirty after the block
//! list moves.

#![forbid(unsafe_code)]

use super::*;
use crate::winlayer::{TabPage, Win, windows};
use ::diffblocks::{Span, Status};
use core::ffi::c_int;

/// Mark every diffed window dirty, and re-settle the filler lines at the top.
///
/// `dofold` also rebuilds the folds, which is what a block-list change needs
/// and a mere scroll does not.
pub fn diff_redraw(dofold: bool) {
    NEED_DIFF_REDRAW.set(false);
    let mut wp_other: Option<Win> = None;
    let mut used_max_fill_curwin = false;
    let mut used_max_fill_other = false;

    // `FOR_ALL_WINDOWS_IN_TAB(wp, CURTAB)`: the current tabpage's windows
    // are always the `FIRSTWIN` list.
    for wp in windows() {
        // The window is live but its buffer may already have been wiped, so
        // the pointer is compared, never read. The short circuit is upstream's.
        if wp.wo_diff() == 0 || wp.surviving_buffer().is_none() {
            continue;
        }
        wp.redraw_later(UPD_SOME_VALID);
        if !wp.is_current() {
            wp_other = Some(wp);
        }
        if dofold && foldmethod_is_diff(wp) {
            fold_update_all(wp);
        }
        // Only the current window's topfill may *grow*, and only up
        // to what the block at its topline needs. Both the fold update
        // and the check can run user code (a `'foldexpr'`, `DiffUpdated`
        // when the diff is brought up to date) that closes the window.
        let n = if wp.is_live() {
            diff_check_fill(wp, wp.w_topline())
        } else {
            0
        };
        if !wp.is_live() {
            continue;
        }
        if !wp.is_current() && wp.w_topfill() > 0 || n > 0 {
            if wp.w_topfill() > n {
                wp.set_w_topfill(n.max(0));
            } else if n > 0 && n > wp.w_topfill() {
                wp.set_w_topfill(n);
                if wp.is_current() {
                    used_max_fill_curwin = true;
                } else if wp_other.is_some() {
                    used_max_fill_other = true;
                }
            }
            wp.check_topfill(false);
        }
    }

    // Whichever window took the larger filler count drives the other.
    if let Some(other) = wp_other.filter(|w| w.is_live())
        && Win::current().wo_scb() != 0
    {
        let pair = if used_max_fill_curwin {
            Some((other, Win::current()))
        } else if used_max_fill_other {
            Some((Win::current(), other))
        } else {
            None
        };
        if let Some((from, to)) = pair {
            diff_set_topline(from, to);
        }
    }
}

/// How many filler lines belong above `lnum`, and what its diff status is.
/// The two are independent: a line can have filler *and* be changed.
pub fn diff_status(window: Win, lnum: LineNr) -> Status {
    if TabPage::current().tp_diff_invalid() != 0 {
        diff_update(None);
        // `DiffUpdated` runs user code, which may have closed the window
        // (or its tab page) being asked about: it has no status left.
        if !window.is_live() {
            return Status::default();
        }
    }
    let tp = TabPage::current();
    // A live window's buffer is live; a diffed window always has one.
    let buf = window.buffer();
    if tp.diff_len() == 0 || window.wo_diff() == 0 {
        return Status::default();
    }
    // One past the last line is legal: that is where the filler for a
    // deletion at end of buffer goes.
    if lnum < LineNr::ONE || lnum > buf.line_count() + 1 {
        return Status::default();
    }
    let idx = tp.diff_index(buf);
    if idx == DB_COUNT {
        return Status::default();
    }
    let idx = usize::try_from(idx).expect("a diff-buffer index is never negative");
    // A line inside a closed fold or concealed away has no status of its
    // own to report.
    //
    if window.fold_span(lnum).0 || decor_conceal_line(window, (lnum - 1).get(), false) {
        return Status::default();
    }

    // Line matching is deferred until a block is actually on screen.
    let on_screen = lnum >= window.w_topline() && lnum < window.w_botline();
    let has_budget = on_screen && DIFF_FLAGS.get() & DIFF_LINEMATCH != 0;
    let align_up_to = has_budget.then(|| LINEMATCH_LINES.get());
    let texts = tp.diff_texts();
    let mut status =
        tp.with_diff(|blocks| blocks.status(&texts, diff_rules(), align_up_to, idx, lnum));
    if !diffopt_filler() {
        status.filler = 0;
    }
    status
}

/// The number of filler lines above `lnum`, or 0 when `'diffopt'` has no
/// `filler`.
pub fn diff_check_fill(window: Win, lnum: LineNr) -> c_int {
    if DIFF_FLAGS.get() & DIFF_FILLER == 0 {
        return 0;
    }
    diff_status(window, lnum).filler.max(0)
}

/// Whether `lnum` belongs inside a closed diff fold.
///
/// Unchanged, and further than `'diffopt'`'s `context:` from any change.  A
/// window whose buffer is the only one in the diff folds nothing.
pub fn diff_infold(window: Win, lnum: LineNr) -> bool {
    if window.wo_diff() == 0 {
        return false;
    }
    // `window` may be in another tab page.
    let tp = if win_valid(window.id()) {
        TabPage::current()
    } else {
        crate::window::win_find_tabpage(window.id()).unwrap_or_else(TabPage::current)
    };
    let mut idx = None;
    let mut other = false;
    for i in 0..DB_COUNT as usize {
        if tp.diff_slot_holds(i, window.w_buffer()) {
            idx = Some(i);
        } else if tp.tp_diffbuf()[i].is_some() {
            other = true;
        }
    }
    let (Some(idx), true) = (idx, other) else {
        return false;
    };

    if tp.is_current() && tp.tp_diff_invalid() != 0 {
        diff_update(None);
    }
    tp.read().tp_diff.is_far_from(idx, lnum, DIFF_CONTEXT.get())
}

/// Rebuild the folds covering a block's ranges in every window but the one
/// that just changed.
///
/// Takes the ranges, not the block: the one caller reads them off a block it
/// has already taken out of the list.
pub(crate) fn diff_fold_update(lines: &[Span; DB_COUNT as usize], skip_idx: c_int) {
    let tp = TabPage::current();
    // A negative `skip_idx` names no slot, which `usize::MAX` reproduces.
    let skip = usize::try_from(skip_idx).unwrap_or(usize::MAX);
    for wp in windows() {
        for (i, lines) in lines.iter().enumerate() {
            if tp.diff_slot_holds(i, wp.w_buffer()) && i != skip {
                fold_update(wp, lines.first, lines.end());
            }
        }
    }
}

/// `diff_filler(lnum)`.
pub fn f_diff_filler(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    // c2rust expanded `MAX(0, ..)` into two calls of an argument that is
    // not free: `diff_check_fill` can trigger a whole recompute, and it
    // already clamps at zero.
    //
    let fill = diff_check_fill(Win::current(), tv_get_lnum(&args[0]));
    result.write_number(VarNumber::from(fill));
}
