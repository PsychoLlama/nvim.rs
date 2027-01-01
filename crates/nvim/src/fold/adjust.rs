//! The motions between folds, and keeping the folds, the cursor and the Visual
//! area where they belong when lines come and go.

#![forbid(unsafe_code)]

use crate::mark::setpcmark;
use crate::mark::{Inside, LineShift};
use crate::mbyte::mb_adjust_cursor;
use crate::option::vars::P_SEL;
use crate::pos::ltoreq;
use crate::state::mode::STATE;
use crate::types::ColNr;
use crate::winlayer::Win;
use core::ffi::c_int;

use super::*;
use crate::normal::{visual_active, with_visual_anchor};
use crate::search::FORWARD;
use crate::state::MODE_INSERT;
use ::folds::{Motion, Shift};

/// If "updown" is false: Move to the start or end of the fold.
/// If "updown" is true: move to fold at the same level.
/// Whether the cursor moved.
///
/// `dir` — FORWARD or BACKWARD
pub fn fold_move_to(updown: bool, dir: c_int, count: c_int) -> bool {
    let motion = match (updown, dir == FORWARD as c_int) {
        (true, true) => Motion::Next,
        (true, false) => Motion::Previous,
        (false, true) => Motion::End,
        (false, false) => Motion::Start,
    };
    let mut moved = false;
    checkupdate(Win::current());
    for _ in 0..count {
        let win = Win::current();
        let lnum = win.cursor().lnum();
        let found = win
            .ask_folds(|folds, view, has_few_rows| folds.motion(lnum, motion, view, has_few_rows));
        let Some(found) = found else { break };
        if !moved {
            setpcmark();
        }
        Win::current().cursor().set_lnum(found);
        Win::current().cursor().set_col(ColNr::ZERO);
        moved = true;
    }
    moved
}

/// Adjust the Visual area to include any fold at the start or end completely.
pub fn fold_adjust_visual() {
    let win = Win::current();
    if !visual_active() || has_any_folding(win) == 0 {
        return;
    }
    // The anchor is adjusted as a *copy* and put back: `has_folding` may
    // evaluate 'foldexpr', which is user code that reads the same global, so
    // it must not be held open across the call.
    let stretched = with_visual_anchor(|anchor| {
        let cursor = win.cursor();
        // Which end of the selection is the earlier one; each end is read and
        // written back where it came from, in the order the C writes them.
        let anchor_first = ltoreq(*anchor, cursor.get());

        // The earlier end stretches back to the first line of its fold.
        let mut start = if anchor_first { *anchor } else { cursor.get() };
        if win.has_folding(start.lnum, Some(&mut start.lnum), None) {
            start.col = ColNr::ZERO;
        }
        if anchor_first {
            *anchor = start;
        } else {
            cursor.set(start);
        }

        // The later end stretches forward to the last line of its own.
        let mut end = if anchor_first { cursor.get() } else { *anchor };
        if !win.has_folding(end.lnum, None, Some(&mut end.lnum)) {
            return false;
        }
        end.col = win.buffer().lines().line_len(end.lnum);
        if end.col > ColNr::ZERO && P_SEL.first_byte() == b'o' {
            end.col -= 1;
        }
        if anchor_first {
            cursor.set(end);
        } else {
            *anchor = end;
        }
        true
    });
    if stretched {
        mb_adjust_cursor();
    }
}

/// Move the cursor to the first line of a closed fold.
pub fn fold_adjust_cursor(window: Win) {
    let cursor = window.cursor();
    if let Some(first) = window.fold_first(cursor.lnum()) {
        cursor.set_lnum(first);
    }
}

/// Update line numbers of folds for inserted/deleted lines.
///
/// The range of folds adjusted is never empty, even when that of `shift` is.
pub(crate) fn fold_mark_adjust(window: Win, shift: LineShift) {
    let LineShift {
        first,
        mut last,
        after,
        ..
    } = shift;
    let inside = match shift.inside {
        Inside::Deleted => Shift::Deleted,
        Inside::Moved(amount) => Shift::By(amount),
    };
    if inside == Shift::Deleted && last >= first && last - first >= -after {
        last = first - after - 1;
    }
    let is_typed = STATE.get() & MODE_INSERT != 0 && shift == LineShift::insert_above(first, 1);
    let span = Span {
        first,
        last: last.max(first),
    };
    window.with_folds(|folds| {
        if is_typed {
            folds.add_line(first);
        } else {
            folds.change_lines(span, inside, after);
        }
    });
}
