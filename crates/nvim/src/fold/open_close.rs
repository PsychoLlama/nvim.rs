//! Creating, deleting, opening and closing folds by hand — everything behind
//! the `z` commands and `:fold`/`:foldopen`/`:foldclose`.
//!
//! The moment the user opens or closes a fold by hand the window becomes
//! `w_fold_manual` and stops following 'foldlevel' until that is set again.

#![forbid(unsafe_code)]

use crate::buffer_updates::buf_updates_send_changes;
use crate::change::changed_lines;
use crate::cursor::check_cursor_col;
use crate::diff::diff_lnum_win;
use crate::drawscreen::{UPD_INVERTED, redraw_buf_later, redraw_curbuf_later};
use crate::message::emsg;
use crate::r#move::changed_window_setting;
use crate::option::vars::p_fcl;
use crate::os::libc::int64_t;
use crate::types::{ColNr, Failed, LineNr, Pos};
use crate::winlayer::{TabPage, Win, windows_in_tab};
use core::ffi::CStr;
use core::ffi::c_int;
use i18n::gettext;

use super::marker::*;
use super::*;

/// Close fold for current window at position "pos".
/// Repeat "count" times.
pub fn close_fold(pos: Pos, count: c_int) {
    set_fold_repeat(pos, count, false);
}

/// Close fold for current window at position `pos` recursively.
pub fn close_fold_recurse(pos: Pos) {
    if set_manual_fold(pos, false, true) == Changed::NoFold {
        emsg_nofold();
    }
}

/// Open or Close folds for current window in lines "first" to "last".
/// Used for "zo", "zO", "zc" and "zC" in Visual mode.
///
/// `opening` — true to open, false to close
/// `recurse` — true to do it recursively
/// `had_visual` — true when Visual selection used
pub fn op_fold_range(
    firstpos: Pos,
    lastpos: Pos,
    opening: c_int,
    recurse: c_int,
    had_visual: bool,
) {
    let mut found = false;
    let last = lastpos.lnum;
    let mut lnum = firstpos.lnum;
    while lnum <= last {
        let at = Pos {
            lnum,
            col: ColNr::ZERO,
            coladd: 0,
        };
        let mut lnum_next = lnum;
        if opening != 0 && recurse == 0 {
            Win::current().has_folding(lnum, None, Some(&mut lnum_next));
        }
        found |= set_manual_fold(at, opening != 0, recurse != 0) != Changed::NoFold;
        if opening == 0 && recurse == 0 {
            Win::current().has_folding(lnum, None, Some(&mut lnum_next));
        }
        lnum = lnum_next + 1;
    }
    if !found {
        emsg_nofold();
    }
    if had_visual {
        redraw_curbuf_later(UPD_INVERTED);
    }
}

/// Open fold for current window at position "pos".
/// Repeat "count" times.
pub fn open_fold(pos: Pos, count: c_int) {
    set_fold_repeat(pos, count, true);
}

/// Open fold for current window at position `pos` recursively.
pub fn open_fold_recurse(pos: Pos) {
    if set_manual_fold(pos, true, true) == Changed::NoFold {
        emsg_nofold();
    }
}

/// Open folds until the cursor line is not in a closed fold.
pub fn fold_open_cursor() {
    checkupdate(Win::current());
    if has_any_folding(Win::current()) == 0 {
        return;
    }
    // Each time the outermost one that is still closed opens.
    while set_manual_fold(Win::current().w_cursor(), true, false) == Changed::Some {}
}

/// Set new foldlevel for current window.
pub fn new_fold_level() {
    new_fold_level_win(Win::current());
    if !(foldmethod_is_diff(Win::current()) && Win::current().wo_scb() != 0) {
        return;
    }
    // 'scrollbind' in a diff: the other diffed windows follow.
    for win in windows_in_tab(TabPage::current()) {
        if !win.is_current() && foldmethod_is_diff(win) && win.wo_scb() != 0 {
            win.set_wo_fdl(Win::current().wo_fdl());
            new_fold_level_win(win);
        }
    }
}

/// Hand `win`'s toplevel folds back to 'foldlevel'.
pub(super) fn new_fold_level_win(win: Win) {
    checkupdate(win);
    if win.w_fold_manual() {
        win.with_folds(Folds::follow_level);
        win.set_w_fold_manual(false);
    }
    changed_window_setting(win);
}

/// Apply 'foldlevel' to all folds that don't contain the cursor.
pub fn fold_check_close() {
    if p_fcl(CStr::is_empty) {
        return;
    }
    let win = Win::current();
    checkupdate(win);
    let (lnum, level) = (win.cursor().lnum(), win.wo_fdl());
    let changed = win.with_folds(|folds| folds.close_others(lnum, level));
    if changed {
        changed_window_setting(win);
    }
}

/// Whether a fold may be created (`create`) or deleted by hand here: E350 or
/// E351, said, when 'foldmethod' is neither "manual" nor "marker".
pub fn fold_manual_allowed(create: bool) -> Result<(), Failed> {
    if foldmethod_is_manual(Win::current()) || foldmethod_is_marker(Win::current()) {
        return Ok(());
    }
    let msg = if create {
        c"E350: Cannot create fold with current 'foldmethod'"
    } else {
        c"E351: Cannot delete fold with current 'foldmethod'"
    };
    emsg(gettext(msg));
    Err(Failed)
}

/// Create a fold from line "start" to line "end" (inclusive) in window `window`.
pub fn fold_create(window: Win, start_pos: Pos, end_pos: Pos) {
    let win = window;
    let (start, end) = if start_pos.lnum > end_pos.lnum {
        (end_pos, start_pos)
    } else {
        (start_pos, end_pos)
    };
    if foldmethod_is_marker(win) {
        // With 'foldmethod' = "marker" the fold lives in the buffer text.
        fold_create_markers(window, start, end);
        return;
    }
    checkupdate(win);
    let foldlevel = win.wo_fdl();
    let span = Span {
        first: start.lnum,
        last: end.lnum,
    };
    if win.with_folds(|folds| folds.create(span, foldlevel)) {
        win.set_w_fold_manual(true);
    }
    changed_window_setting(win);
}

/// `start` — delete all folds from start to end when not 0
/// `end` — delete all folds from start to end when not 0
/// `recursive` — delete recursively if true
/// `had_visual` — true when Visual selection used
pub fn delete_fold(window: Win, start: LineNr, end: LineNr, recursive: c_int, had_visual: bool) {
    let mut lnum = start;
    let mut did_one = false;
    // The lines that lost their markers.
    let mut changed: Option<Span> = None;
    let win = window;
    checkupdate(win);
    while lnum <= end {
        // The innermost one, or the closed one that it is in: that is the one
        // the user is pointing at.
        let found =
            win.ask_folds(|folds, view, has_few_rows| folds.pointed_at(lnum, view, has_few_rows));
        let Some((depth, span)) = found else {
            lnum += 1;
            continue;
        };
        if foldmethod_is_manual(win) {
            win.with_folds(|folds| folds.delete(lnum, depth, recursive != 0));
        } else {
            // The fold only goes away once its markers are gone from the text.
            let spans = win.with_folds(|folds| folds.spans(lnum, depth, recursive != 0));
            if changed.is_none() {
                parse_marker(win);
            }
            changed = Some(Span {
                first: changed.map_or(span.first, |changed| changed.first.min(span.first)),
                last: changed.map_or(span.last, |changed| changed.last.max(span.last)),
            });
            win.delete_fold_markers(&spans);
        }
        lnum = span.last + 1;
        did_one = true;
        changed_window_setting(win);
    }
    if !did_one {
        emsg_nofold();
        if had_visual {
            redraw_buf_later(win.buffer(), UPD_INVERTED);
        }
    } else {
        check_cursor_col(window);
    }
    if let Some(Span { first, last }) = changed {
        let count = int64_t::from(last + 1 - first);
        let buf = win.buffer();
        changed_lines(buf, first, ColNr::ZERO, last + 1, 0, false);
        buf_updates_send_changes(buf, first, count, count);
    }
}

/// Open or close fold for current window at position `pos`.
/// Repeat "count" times.
///
fn set_fold_repeat(pos: Pos, count: c_int, opening: bool) {
    for n in 0..count {
        match set_manual_fold(pos, opening, false) {
            Changed::Some => continue,
            Changed::NoFold if n == 0 => emsg_nofold(),
            Changed::NoFold | Changed::Nothing => {}
        }
        break;
    }
}

/// Open or close the fold in the current window which contains "lnum".
/// Also does this for other windows in diff mode when needed.
///
/// `opening` — true when opening, false when closing
/// `recurse` — true when closing/opening recursive
///
fn set_manual_fold(pos: Pos, opening: bool, recurse: bool) -> Changed {
    if foldmethod_is_diff(Win::current()) && Win::current().wo_scb() != 0 {
        // 'scrollbind' in a diff: the matching fold in the other windows.
        for win in windows_in_tab(TabPage::current()) {
            if win.is_current() || !foldmethod_is_diff(win) || win.wo_scb() == 0 {
                continue;
            }
            let dlnum = diff_lnum_win(Win::current().cursor().lnum(), win);
            if dlnum != LineNr::ZERO {
                win.set_manual_fold(dlnum, opening, recurse);
            }
        }
    }
    Win::current().set_manual_fold(pos.lnum, opening, recurse)
}

impl Win {
    /// Open or close the fold over `lnum`: just that one, or also the ones in
    /// it (to open) or around it (to close) if `recurse`.
    fn set_manual_fold(self, lnum: LineNr, opening: bool, recurse: bool) -> Changed {
        checkupdate(self);
        let foldlevel = self.wo_fdl();
        let changed = self.with_folds(|folds| {
            if opening {
                folds.open(lnum, recurse, foldlevel)
            } else {
                folds.close(lnum, recurse, foldlevel)
            }
        });
        if changed != Changed::NoFold {
            self.set_w_fold_manual(true);
        }
        if changed == Changed::Some {
            changed_window_setting(self);
        }
        changed
    }
}

/// C's `emsg(_(E_NOFOLD))`, which every command that found no fold gives.
fn emsg_nofold() {
    emsg(gettext(E_NOFOLD));
}
