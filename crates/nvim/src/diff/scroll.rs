//! Keeping the windows lined up, and moving between changes.
//!
//! [`diff_set_topline`] is what `'scrollbind'` calls in diff mode: given the
//! partner window's topline and topfill, it computes this one's so that the
//! same change is on the same screen row.  [`diff_move_to`] is `]c`/`[c`, and
//! [`diff_get_corresponding_line`] the line-number mapping the two share.

#![forbid(unsafe_code)]

use super::*;
use crate::types::Failed;
use crate::winlayer::{Buf, TabPage, Win};
use ::diffblocks::{Direction, Texts, Top};
use core::ffi::c_int;

/// Set `towin`'s topline and topfill from `fromwin`'s.
///
/// Safe: two [`Win`]s carry the whole of the promise this needs.
pub fn diff_set_topline(fromwin: Win, towin: Win) {
    let tp = TabPage::current();
    let frombuf = fromwin.buffer();
    let fromidx = tp.diff_index(frombuf);
    if fromidx == DB_COUNT {
        return;
    }
    if tp.tp_diff_invalid() != 0 {
        diff_update(None);
    }
    let fromidx = slot_index(fromidx);
    // Read after the recompute, which runs `DiffUpdated` autocommands.
    //
    let tobuf = towin.buffer();

    let lnum = fromwin.w_topline();
    towin.set_w_topfill(0);
    let top = Top {
        line: lnum,
        filler: fromwin.w_topfill(),
    };
    let toidx = tp.diff_index(tobuf);
    let sides = tp.diff_texts().sides();
    let tpr = tp.read();
    let blocks = &tpr.tp_diff;
    let is_below_all = blocks.is_below_all(fromidx, lnum);
    let found = (toidx != DB_COUNT)
        .then(|| blocks.top_beside(sides, fromidx, slot_index(toidx), top))
        .flatten();
    drop(tpr);
    if let Some(top) = found {
        if diffopt_filler() {
            towin.set_w_topfill(top.filler);
        }
        towin.set_w_topline(top.line);
    } else if is_below_all {
        // The two buffers' tails line up by counting back from the end.
        towin.set_w_topline(tobuf.line_count() - (frombuf.line_count() - lnum));
    } else {
        return;
    }

    towin.set_w_botfill(false);
    if towin.w_topline() > tobuf.line_count() {
        towin.set_w_topline(tobuf.line_count());
        towin.set_w_botfill(true);
    }
    if towin.w_topline() < LineNr::ONE {
        towin.set_w_topline(LineNr::ONE);
        towin.set_w_topfill(0);
    }
    invalidate_botline_win(towin);
    changed_line_abv_curs_win(towin);
    towin.check_topfill(false);
    // `has_folding` writes the first line of the fold only when there is one.
    if let Some(first) = towin.fold_first(towin.w_topline()) {
        towin.set_w_topline(first);
    }
    towin.set_topline_valid();
}

/// `]c` / `[c`: move the cursor to the start of the `count`th next or
/// previous change.
pub fn diff_move_to(dir: c_int, count: c_int) -> Result<(), Failed> {
    let tp = TabPage::current();
    let mut lnum = Win::current().cursor().lnum();
    let idx = tp.diff_index(Buf::current());
    if idx == DB_COUNT || tp.diff_len() == 0 {
        return Err(Failed);
    }
    if tp.tp_diff_invalid() != 0 {
        diff_update(None);
    }
    if tp.diff_len() == 0 {
        return Err(Failed);
    }
    let direction = if dir == BACKWARD as c_int {
        Direction::Up
    } else {
        Direction::Down
    };
    let count = usize::try_from(count).unwrap_or(0);
    lnum = tp
        .read()
        .tp_diff
        .jump(slot_index(idx), lnum, direction, count);
    lnum = lnum.min(Buf::current().line_count());
    if lnum == Win::current().cursor().lnum() {
        return Err(Failed);
    }
    setpcmark();
    Win::current().cursor().set_lnum(lnum);
    Win::current().cursor().set_col(ColNr::ZERO);
    Ok(())
}

/// The line of the current buffer matching `lnum1` of `buf1`.
fn diff_get_corresponding_line_int(buf1: Buf, lnum1: LineNr) -> LineNr {
    let tp = TabPage::current();
    let idx1 = tp.diff_index(buf1);
    let idx2 = tp.diff_index(Buf::current());
    if idx1 == DB_COUNT || idx2 == DB_COUNT || tp.diff_len() == 0 {
        return lnum1;
    }
    if tp.tp_diff_invalid() != 0 {
        diff_update(None);
    }
    if tp.diff_len() == 0 {
        return lnum1;
    }
    let (idx1, idx2) = (slot_index(idx1), slot_index(idx2));
    let cursor = Win::current().cursor().lnum();

    tp.read().tp_diff.counterpart(idx1, idx2, lnum1, cursor)
}

/// [`diff_get_corresponding_line_int`], clamped to the buffer.
///
/// Safe: a [`Buf`] carries the whole of the promise this needs.
pub fn diff_get_corresponding_line(buf1: Buf, lnum1: LineNr) -> LineNr {
    diff_get_corresponding_line_int(buf1, lnum1).min(Buf::current().line_count())
}

/// The line of `window`'s buffer matching `lnum` of the current one.
///
/// Unlike [`diff_get_corresponding_line`] this clamps to the *block*, not the
/// buffer: it is used to decide what a window shows beside a given line, and
/// running past the block would point at the next change.
///
/// Safe: a [`Win`] carries the whole of the promise this needs.
pub fn diff_lnum_win(lnum: LineNr, window: Win) -> LineNr {
    let tp = TabPage::current();
    let idx = tp.diff_index(Buf::current());
    if idx == DB_COUNT {
        return LineNr::ZERO;
    }
    if tp.tp_diff_invalid() != 0 {
        diff_update(None);
    }
    let idx = slot_index(idx);

    let buf = window.buffer();
    let tpr = tp.read();
    let blocks = &tpr.tp_diff;
    if blocks.is_below_all(idx, lnum) {
        return buf.line_count() - (Buf::current().line_count() - lnum);
    }
    let i = tp.diff_index(buf);
    if i == DB_COUNT {
        return LineNr::ZERO;
    }
    let beside = blocks.beside(idx, slot_index(i), lnum);
    drop(tpr);
    beside.expect("a block at the line or below it")
}
