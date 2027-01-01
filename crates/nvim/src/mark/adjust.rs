//! Rewriting every mark store when the buffer's lines move.
//!
//! `mark_adjust_buf` is on the path of every `:d`, `:m`, `:put`, undo and API
//! line splice, and it has to visit *every* store the editor keeps: the
//! buffer's own marks, the global table, the change list, the visual range,
//! the quickfix and location lists, every window's jump list, tag stack,
//! topline and cursor, the folds, the diffs, and the remembered per-window
//! positions. What it does to each is one of three rules — [`LineShift`]'s
//! `line`, `line_nodel` and `cursor`, upstream's `ONE_ADJUST`,
//! `ONE_ADJUST_NODEL` and `ONE_ADJUST_CURSOR` — and *which* rule a store gets
//! is a per-store decision that nothing but a differential can check. It is
//! written out one store per line here for that reason.
//!
//! [`mark_col_adjust`] is the same shape one dimension over: when text on a
//! line moves sideways, every mark at or after a column moves with it. Its
//! three callers are `ops/join.rs`, `textformat/`'s wrap and
//! `textformat/lines.rs`. Note that it carries a `:lockmarks` short-circuit of
//! its **own**, separate from `mark_adjust_buf`'s — the two guard different
//! functions and a rewrite that merges the line half must not drop the column
//! half.

#![forbid(unsafe_code)]

use crate::buffer::buf_is_prompt;
use crate::diff::diff_mark_adjust;
use crate::ex_docmd::cmdmod_has;
use crate::extmark::EXTMARK_NOOP;
use crate::extmark::ExtmarkOp;
use crate::extmark::extmark_adjust;
use crate::fold::fold_mark_adjust;
use crate::mark::defs::MarkAdjustMode;
use crate::pos::equalpos;
use crate::state::mode::SAVED_CURSOR;
use crate::types::{Buffer, ColNr, Handle};
use crate::winlayer::{Buf, Win, tab_windows, windows};
use core::ffi::{c_int, c_uint};

use super::shift::{Inside, LineShift};
use super::store::slot;
use super::*;
use crate::types::CmdModFlags;

/// Where `clrallmarks` leaves `b_last_cursor`, and therefore what
/// "`'"` has never really been set" looks like to the adjuster.
const INIT_POS: Pos = Pos {
    lnum: LineNr::ONE,
    col: ColNr::ZERO,
    coladd: 0,
};

/// `mark.c`'s `ONE_ADJUST` family: the line-number rewrite every mark store
/// gets when lines are inserted, deleted or moved.
impl LineShift {
    /// `ONE_ADJUST`: a deleted mark is invalidated.
    #[inline(always)]
    fn line(self, lnum: &mut LineNr) {
        *lnum = self.apply(*lnum).unwrap_or(LineNr::ZERO);
    }

    /// `ONE_ADJUST_NODEL`: a deleted mark lands on the first deleted line
    /// rather than being invalidated.
    #[inline(always)]
    fn line_nodel(self, lnum: &mut LineNr) {
        *lnum = self.apply(*lnum).unwrap_or(self.first);
    }

    /// `ONE_ADJUST_CURSOR`: a cursor inside the deleted range moves to the
    /// start of the line before it.
    #[inline(always)]
    fn cursor(self, posp: &mut Pos) {
        if let Some(lnum) = self.apply(posp.lnum) {
            posp.lnum = lnum;
        } else {
            posp.lnum = (self.first - 1).max(LineNr::ONE);
            posp.col = ColNr::ZERO;
        }
    }

    /// [`LineShift::line`] applied to a mark store.
    #[inline(always)]
    fn mark(self, fm: &mut FileMark) {
        self.line(&mut fm.mark.lnum);
    }

    /// [`LineShift::line_nodel`] applied to a mark store.
    #[inline(always)]
    fn mark_nodel(self, fm: &mut FileMark) {
        self.line_nodel(&mut fm.mark.lnum);
    }

    /// [`LineShift::line_nodel`], but only for a mark that names buffer
    /// `fnum`. The global table, every jump list and every tag stack hold
    /// marks in other buffers, which this adjustment must not touch.
    #[inline(always)]
    fn mark_nodel_in(self, fm: &mut FileMark, fnum: Handle) {
        if fm.is_in(fnum) {
            self.mark_nodel(fm);
        }
    }
}

/// `mark_col_adjust`'s `COL_ADJUST`: the column rewrite a mark on line
/// `lnum` at or after `mincol` gets when text on that line moves.
#[derive(Copy, Clone, Debug)]
struct ColShift {
    lnum: LineNr,
    mincol: ColNr,
    lnum_amount: i32,
    col_amount: i32,
    spaces_removed: c_int,
}

impl ColShift {
    #[inline(always)]
    fn col(self, posp: &mut Pos) {
        if posp.lnum != self.lnum || posp.col < self.mincol {
            return;
        }
        posp.lnum += self.lnum_amount;
        if self.col_amount < 0 && posp.col <= ColNr::new(-self.col_amount) {
            posp.col = ColNr::ZERO;
        } else if posp.col < ColNr::new(self.spaces_removed) {
            posp.col = ColNr::new(self.col_amount + self.spaces_removed);
        } else {
            posp.col += self.col_amount;
        }
    }

    /// [`ColShift::col`] applied to a mark store.
    #[inline(always)]
    fn mark(self, fm: &mut FileMark) {
        self.col(&mut fm.mark);
    }

    /// [`ColShift::col`], but only for a mark that names buffer `fnum`.
    #[inline(always)]
    fn mark_in(self, fm: &mut FileMark, fnum: Handle) {
        if fm.is_in(fnum) {
            self.mark(fm);
        }
    }
}

/// Move the marks of the current buffer as `shift` says its lines moved.
/// Must be called before changed_*(), appended_lines() or deleted_lines().
/// May be called before or after changing the text.
pub(crate) fn mark_adjust(shift: LineShift, op: ExtmarkOp) {
    mark_adjust_buf(Buf::current(), shift, true, MARK_ADJUST_NORMAL, op);
}

/// mark_adjust_nofold() does the same as mark_adjust() but without adjusting
/// folds in any way. Folds must be adjusted manually by the caller.
/// This is only useful when folds need to be moved in a way different to
/// calling fold_mark_adjust() with the same `shift`, for an example of why
/// this may be necessary, see do_move().
pub(crate) fn mark_adjust_nofold(shift: LineShift, op: ExtmarkOp) {
    mark_adjust_buf(Buf::current(), shift, false, MARK_ADJUST_NORMAL, op);
}

pub(crate) fn mark_adjust_buf(
    buffer: Buf,
    shift: LineShift,
    adjust_folds: bool,
    mode: MarkAdjustMode,
    op: ExtmarkOp,
) {
    // Every unchanged splice reaches here with an empty range.
    if shift.is_noop() {
        return;
    }

    let fnum = buffer.handle();
    let by_api = mode as c_uint == MARK_ADJUST_API as c_uint;
    let by_term = mode as c_uint == MARK_ADJUST_TERM as c_uint;

    if !cmdmod_has(CmdModFlags::LOCKMARKS) {
        // `'a`-`'z` are invalidated when their line goes; the global table's
        // `'A`-`'Z0`-`'9` land on the first deleted line instead, because a
        // global mark is the user's bookmark and losing it outright is worse
        // than moving it. Both halves of the table are walked, but only the
        // slots naming *this* buffer are touched.
        NAMEDFM.with_mut(|table| {
            for mark in table.iter_mut() {
                shift.mark_nodel_in(&mut mark.fmark, fnum);
            }
        });
        let prompt = buf_is_prompt(Some(buffer));
        let mut edit = buffer.edit();
        let b: &mut Buffer = &mut edit;
        for mark in &mut b.b_namedm {
            shift.mark(mark);
        }
        shift.mark(&mut b.b_last_insert);
        shift.mark(&mut b.b_last_change);
        // `'"` is skipped while it still sits where `clrallmarks` left it —
        // shifting that would invent a position the user never visited — and,
        // for a terminal buffer, while it names the last line, which the
        // terminal is about to rewrite anyway.
        let line_count = b.memline().line_count();
        if !equalpos(b.b_last_cursor.mark, INIT_POS)
            && (!by_term || b.b_last_cursor.mark.lnum < line_count)
        {
            shift.mark(&mut b.b_last_cursor);
        }
        if prompt {
            shift.mark_nodel(&mut b.b_prompt_start);
        }
        let len = slot(b.b_changelistlen);
        for change in &mut b.b_changelist[..len] {
            shift.mark_nodel(change);
        }
        shift.line_nodel(&mut b.b_visual.vi_start.lnum);
        shift.line_nodel(&mut b.b_visual.vi_end.lnum);
        drop(edit);

        // The quickfix list is asked once for the buffer and then once per
        // window for that window's location list; a buffer with no surviving
        // entry in either loses the corresponding flag.
        if !buffer.adjust_quickfix_entries(None, shift) {
            buffer.set_b_has_qf_entry(buffer.b_has_qf_entry() & !BUF_HAS_QF_ENTRY);
        }
        let mut found_one = false;
        for win in tab_windows() {
            found_one |= buffer.adjust_quickfix_entries(Some(win), shift);
        }
        if !found_one {
            buffer.set_b_has_qf_entry(buffer.b_has_qf_entry() & !BUF_HAS_LL_ENTRY);
        }
    }

    if op as c_uint != EXTMARK_NOOP as c_uint {
        extmark_adjust(buffer, shift, op);
    }

    // The context marks and the saved cursor belong to the current window
    // rather than to `buffer`, so they only move when the two agree. They are
    // NOT under the `:lockmarks` guard above — upstream leaves them out, and
    // `:lockmarks` is documented as being about the *named* marks.
    let curwin_handle = Win::current();
    if curwin_handle.w_buffer() == buffer {
        shift.line(&mut curwin_handle.edit().w_pcmark.lnum);
        shift.line(&mut curwin_handle.edit().w_prev_pcmark.lnum);
        let mut saved = SAVED_CURSOR.get();
        if saved.lnum != LineNr::ZERO {
            shift.line_nodel(&mut saved.lnum);
            SAVED_CURSOR.set(saved);
        }
    }

    for win in tab_windows() {
        if !cmdmod_has(CmdModFlags::LOCKMARKS) {
            let len = slot(win.w_jumplistlen());
            for jump in &mut win.edit().w_jumplist[..len] {
                shift.mark_nodel_in(&mut jump.fmark, fnum);
            }
        }
        if win.w_buffer() != buffer {
            continue;
        }
        if !cmdmod_has(CmdModFlags::LOCKMARKS) {
            let len = slot(win.w_tagstacklen());
            for tag in &mut win.edit().w_tagstack[..len] {
                shift.mark_nodel_in(&mut tag.fmark, fnum);
            }
        }
        // The remembered Visual range of a window that is not the current
        // one; the two move together or not at all.
        if win.w_old_cursor_lnum() != LineNr::ZERO {
            shift.line_nodel(&mut win.edit().w_old_cursor_lnum);
            shift.line_nodel(&mut win.edit().w_old_visual_lnum);
        }

        // Which windows follow the change with their view: an API splice
        // moves every window's, a terminal one moves those not already
        // parked on the last line, and an ordinary edit moves every window
        // except the one the user is typing in — whose topline
        // `update_topline` will work out for itself.
        // `ml_line_count` is re-read here rather than hoisted: the walk above
        // this one calls out to `qf_mark_adjust`, `extmark_adjust` and
        // `fold_mark_adjust`, and upstream reads the field afresh at each of
        // these three tests.
        if by_api || follows(win, by_term, buffer) {
            let LineShift { first, last, .. } = shift;
            if shift.covers(win.w_topline()) {
                match shift.inside {
                    // An API splice that *replaces* the topline's range with
                    // at least as many lines leaves the topline where it is.
                    Inside::Deleted if by_api && shift.after > first - last - 1 => {}
                    Inside::Deleted => win.set_w_topline((first - 1).max(LineNr::ONE)),
                    Inside::Moved(amount) => {
                        if win.w_topline() > first {
                            win.set_w_topline(win.w_topline() + amount);
                        }
                    }
                }
                win.set_w_topfill(0);
            } else if shift.after != 0
                && win.w_topline() > last + c_int::from(by_api && last < first)
            {
                win.set_w_topline(win.w_topline() + shift.after);
                win.set_w_topfill(0);
            }
        }
        // The cursor is the one store an API splice leaves alone: the API
        // contract is that a splice does not move the user's cursor.
        if !by_api && follows(win, by_term, buffer) {
            let mut cursor = win.w_cursor();
            shift.cursor(&mut cursor);
            win.set_w_cursor(cursor);
        }
        if adjust_folds {
            fold_mark_adjust(win, shift);
        }
    }

    diff_mark_adjust(buffer, shift);

    // The per-window remembered cursor of every window that has ever shown
    // this buffer, including ones that no longer exist.
    let line_count = buffer.line_count();
    for info in &mut buffer.edit().b_wininfo {
        let pos = &mut info.wi_mark.mark;
        if !by_term || pos.lnum < line_count {
            shift.cursor(pos);
        }
    }
}

/// Whether `win`'s view follows a splice.
///
/// An ordinary edit moves every window's view except the current one's; a
/// terminal splice instead moves the views of the windows whose cursor is not
/// already on `buffer`'s last line.
fn follows(win: Win, by_term: bool, buffer: Buf) -> bool {
    if by_term {
        win.cursor().lnum() < buffer.line_count()
    } else {
        !win.is_current()
    }
}

/// Adjust marks in line "lnum" at column "mincol" and further: add
/// "lnum_amount" to the line number and add "col_amount" to the column
/// position.
/// "spaces_removed" is the number of spaces that were removed, matters when the
/// cursor is inside them.
pub fn mark_col_adjust(
    lnum: LineNr,
    mincol: ColNr,
    lnum_amount: i32,
    col_amount: i32,
    spaces_removed: c_int,
) {
    // Upstream asserts this once per adjusted mark; `col_amount` does not
    // change, and the upper half is vacuous for a `ColNr`. What it really
    // guards is `-col_amount` below.
    debug_assert!(col_amount > i32::MIN, "col_amount > INT_MIN");
    // `mark_adjust_buf`'s `:lockmarks` guard is a DIFFERENT one, in a
    // different function: a line operation never reaches here and a column
    // one never reaches that. `1787242636-jmarkmutate.py`'s
    // `mark-col-lockmarks` is the anchor on this line specifically.
    if col_amount == 0 && lnum_amount == 0 || cmdmod_has(CmdModFlags::LOCKMARKS) {
        return;
    }

    let (buf, cur) = (Buf::current(), Win::current());
    let fnum = buf.handle();
    let shift = ColShift {
        lnum,
        mincol,
        lnum_amount,
        col_amount,
        spaces_removed,
    };

    NAMEDFM.with_mut(|table| {
        for mark in table.iter_mut() {
            shift.mark_in(&mut mark.fmark, fnum);
        }
    });
    let prompt = buf_is_prompt(Some(buf));
    let mut edit = buf.edit();
    let b: &mut Buffer = &mut edit;
    for mark in &mut b.b_namedm {
        shift.mark(mark);
    }
    shift.mark(&mut b.b_last_insert);
    shift.mark(&mut b.b_last_change);
    if prompt {
        shift.mark(&mut b.b_prompt_start);
    }
    let len = slot(b.b_changelistlen);
    for change in &mut b.b_changelist[..len] {
        shift.mark(change);
    }
    shift.col(&mut b.b_visual.vi_start);
    shift.col(&mut b.b_visual.vi_end);
    drop(edit);
    shift.col(&mut cur.edit().w_pcmark);
    shift.col(&mut cur.edit().w_prev_pcmark);
    let mut saved = SAVED_CURSOR.get();
    shift.col(&mut saved);
    SAVED_CURSOR.set(saved);

    // The current tab page's windows only. Upstream spells the head
    // `CURTAB == CURTAB ? FIRSTWIN : CURTAB->tp_firstwin`, a transpiler
    // tautology that always takes `FIRSTWIN`.
    for win in windows() {
        let len = slot(win.w_jumplistlen());
        for jump in &mut win.edit().w_jumplist[..len] {
            shift.mark_in(&mut jump.fmark, fnum);
        }
        if win.w_buffer() != buf {
            continue;
        }
        let len = slot(win.w_tagstacklen());
        for tag in &mut win.edit().w_tagstack[..len] {
            shift.mark_in(&mut tag.fmark, fnum);
        }
        if !win.is_current() {
            let mut cursor = win.w_cursor();
            shift.col(&mut cursor);
            win.set_w_cursor(cursor);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `:56,57d` — delete two lines, shifting everything after them up.
    fn delete_56_57() -> LineShift {
        LineShift::delete(LineNr::new(56), 2)
    }

    /// Two lines below line 55, as a range of no lines with `after` to do the
    /// work.
    fn insert_two_below_55() -> LineShift {
        LineShift::replace(LineNr::new(56), 0, 2)
    }

    fn at(lnum: LineNr) -> Pos {
        Pos {
            lnum,
            col: ColNr::new(7),
            coladd: 0,
        }
    }

    #[test]
    fn a_deleted_mark_is_invalidated() {
        let mut lnum = LineNr::new(57);
        delete_56_57().line(&mut lnum);
        assert_eq!(lnum.get(), 0);
    }

    #[test]
    fn a_deleted_mark_can_instead_land_on_the_first_deleted_line() {
        let mut lnum = LineNr::new(57);
        delete_56_57().line_nodel(&mut lnum);
        assert_eq!(lnum.get(), 56);
    }

    #[test]
    fn a_deleted_cursor_moves_to_the_line_above_the_range() {
        let mut pos = at(LineNr::new(57));
        delete_56_57().cursor(&mut pos);
        assert_eq!((pos.lnum.get(), pos.col.get()), (55, 0));
    }

    /// Deleting from line 1 leaves the cursor on line 1, not line 0.
    #[test]
    fn a_cursor_in_a_range_starting_at_line_one_stays_on_line_one() {
        let shift = LineShift::delete(LineNr::ONE, 3);
        let mut pos = at(LineNr::new(2));
        shift.cursor(&mut pos);
        assert_eq!((pos.lnum.get(), pos.col.get()), (1, 0));
    }

    #[test]
    fn marks_past_the_range_shift_by_after() {
        for shift in [delete_56_57(), insert_two_below_55()] {
            let mut lnum = LineNr::new(100);
            shift.line(&mut lnum);
            assert_eq!(lnum.get(), 100 + shift.after);

            let mut pos = at(LineNr::new(100));
            shift.cursor(&mut pos);
            assert_eq!((pos.lnum.get(), pos.col.get()), (100 + shift.after, 7));
        }
    }

    #[test]
    fn marks_before_the_range_are_untouched() {
        for shift in [delete_56_57(), insert_two_below_55()] {
            let mut lnum = LineNr::new(10);
            shift.line(&mut lnum);
            assert_eq!(lnum.get(), 10);
        }
    }

    /// An insertion moves the lines in its range, not those after it.
    #[test]
    fn an_insertion_moves_the_marks_it_covers() {
        let shift = LineShift::insert_above(LineNr::new(56), 2);
        let mut lnum = LineNr::new(60);
        shift.line(&mut lnum);
        assert_eq!(lnum.get(), 62);
    }

    /// The three rules over one deletion, side by side — which is the whole
    /// per-store decision `mark_adjust_buf` makes forty times.
    #[test]
    fn the_three_rules_disagree_only_inside_the_deleted_range() {
        let mut invalidated = LineNr::new(57);
        let mut landed = LineNr::new(57);
        let mut cursor = at(LineNr::new(57));
        delete_56_57().line(&mut invalidated);
        delete_56_57().line_nodel(&mut landed);
        delete_56_57().cursor(&mut cursor);
        assert_eq!(
            (invalidated.get(), landed.get(), cursor.lnum.get()),
            (0, 56, 55)
        );

        // Outside it they agree.
        for lnum in [10, 100] {
            let (mut a, mut b, mut c) =
                (LineNr::new(lnum), LineNr::new(lnum), at(LineNr::new(lnum)));
            delete_56_57().line(&mut a);
            delete_56_57().line_nodel(&mut b);
            delete_56_57().cursor(&mut c);
            assert_eq!((a, b), (c.lnum, c.lnum));
        }
    }

    fn col_shift(col_amount: i32, spaces_removed: c_int) -> ColShift {
        ColShift {
            lnum: LineNr::new(5),
            mincol: ColNr::new(4),
            lnum_amount: 0,
            col_amount,
            spaces_removed,
        }
    }

    #[test]
    fn a_column_before_mincol_is_untouched() {
        let mut pos = Pos {
            lnum: LineNr::new(5),
            col: ColNr::new(3),
            coladd: 0,
        };
        col_shift(10, 0).col(&mut pos);
        assert_eq!(pos.col, ColNr::new(3));
    }

    #[test]
    fn a_column_on_another_line_is_untouched() {
        let mut pos = Pos {
            lnum: LineNr::new(6),
            col: ColNr::new(40),
            coladd: 0,
        };
        col_shift(10, 0).col(&mut pos);
        assert_eq!(pos.col, ColNr::new(40));
    }

    #[test]
    fn a_column_shifted_off_the_start_of_the_line_lands_on_column_zero() {
        let mut pos = at(LineNr::new(5));
        col_shift(-9, 0).col(&mut pos);
        assert_eq!(pos.col, ColNr::ZERO);
    }

    /// A mark inside the run of removed whitespace lands where that run
    /// started, which is `col_amount + spaces_removed` measured from the
    /// change rather than from the mark.
    #[test]
    fn a_column_inside_removed_whitespace_is_rebased_on_the_change() {
        let mut pos = at(LineNr::new(5));
        col_shift(-3, 9).col(&mut pos);
        assert_eq!(pos.col, ColNr::new(6));
    }

    #[test]
    fn an_ordinary_column_shifts_and_the_line_moves_with_it() {
        let mut pos = at(LineNr::new(5));
        ColShift {
            lnum: LineNr::new(5),
            mincol: ColNr::new(4),
            lnum_amount: 3,
            col_amount: 11,
            spaces_removed: 0,
        }
        .col(&mut pos);
        assert_eq!((pos.lnum.get(), pos.col.get()), (8, 18));
    }
}
