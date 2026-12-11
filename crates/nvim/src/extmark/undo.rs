//! Undoing and redoing a change's effect on marks.
//!
//! A change records what it did to the marks in an
//! `ExtmarkUndoObject`, and [`extmark_apply_undo`] plays that back in either
//! direction: a splice is inverted, a region move is moved back, and a
//! `EXTMARK_SAVE_POS` entry restores a mark that the change deleted outright,
//! or re-applies (on redo) one that an `extmark_set()` inside the change put
//! explicitly.
//! [`Buf::splice_delete_extmarks`] is the recording side -- it walks the marks
//! inside a range being deleted and decides, per mark, whether it is
//! invalidated, moved to the edge or saved for restoration.
//!
//! Original: `src/nvim/extmark.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use super::del::del;
use super::set::extmark_setraw;
use super::splice::{move_region, splice_impl};
use super::{
    Buf, EXTMARK_NO_UNDO, EXTMARK_UNDO, Extent, current_buf, decor_remove, itr_current, itr_get,
    itr_next, tree_get_altpos, tree_revise_meta, tree_set_tags,
};
use crate::extmark::mark::{
    MarkCursor, MarkPos, mark_tag, mt_decor, mt_invalid, mt_invalidate, mt_no_undo,
};
use crate::extmark::{ExtmarkOp, ExtmarkSavePos, ExtmarkUndoObject};
use crate::types::ColNr;

impl Buf {
    /// Invalidate the marks inside a range being deleted, and copy the ones the
    /// change cannot simply be reversed for into `saved`.
    ///
    /// Copying does nothing on redo; it enforces the right position on undo.
    pub fn splice_delete_extmarks(
        self,
        l_row: c_int,
        l_col: ColNr,
        u_row: c_int,
        u_col: ColNr,
        saved: Option<&mut Vec<ExtmarkUndoObject>>,
        only_copy: bool,
        op: ExtmarkOp,
    ) {
        let lo = MarkPos {
            row: l_row,
            col: l_col.get(),
        };
        let hi = MarkPos {
            row: u_row,
            col: u_col.get(),
        };
        self.splice_delete(lo, hi, saved, only_copy, op);
    }

    /// [`Buf::splice_delete_extmarks`] for the callers that already hold a [`Buf`].
    pub(crate) fn splice_delete(
        self,
        lo: MarkPos,
        hi: MarkPos,
        mut saved: Option<&mut Vec<ExtmarkUndoObject>>,
        only_copy: bool,
        op: ExtmarkOp,
    ) {
        let mut iter = MarkCursor::default();

        itr_get(&mut self.marktree(), lo.row, lo.col, &mut iter);
        loop {
            let mark = itr_current(&self.marktree(), &iter);
            if mark.pos.row < 0 || mark.pos.row > hi.row {
                break;
            }

            // Left gravity marks at the start of the range and right gravity
            // marks at its end need no copy, unless they are invalidated.
            let mut copy = true;
            if mark.pos.row == lo.row
                && mark.pos.col - c_int::from(!mark.is_right_gravity()) < lo.col
            {
                copy = false;
            } else if mark.pos.row == hi.row {
                if mark.pos.col > hi.col + 1 {
                    break;
                }
                if mark.pos.col + c_int::from(mark.is_right_gravity()) > hi.col {
                    copy = false;
                }
            }

            let mut invalidated = false;
            if !only_copy && !mt_invalid(mark) && mt_invalidate(mark) && !mark.is_end() {
                let mut end_iter = iter.clone();
                let endpos = tree_get_altpos(&mut self.marktree(), mark, Some(&mut end_iter));
                // Invalidate unpaired marks in deleted lines, and paired marks
                // whose entire range has been deleted.
                let unpaired_gone = !mark.is_paired() && mark.pos.row < hi.row;
                let pair_gone = mark.is_paired()
                    && (mark.pos.row > lo.row
                        || (mark.pos.row == lo.row && mark.pos.col >= lo.col))
                    && (endpos.row < hi.row || (endpos.row == hi.row && endpos.col <= hi.col));
                if unpaired_gone || pair_gone {
                    if mt_no_undo(mark) {
                        del(self, &mut iter, mark, true);
                        continue;
                    }
                    copy = true;
                    invalidated = true;
                    tree_set_tags(&mut self.marktree(), &iter, mark_tag::INVALID);
                    tree_set_tags(&mut self.marktree(), &end_iter, mark_tag::INVALID);
                    tree_revise_meta(&mut self.marktree(), &mut iter, mark);
                    decor_remove(
                        self,
                        mark.pos.row,
                        endpos.row,
                        mark.pos.col,
                        mt_decor(mark),
                        false,
                    );
                }
            }

            // Push the mark to the undo list. Upstream dereferences the list for
            // the `only_copy` half without testing it -- the one caller that
            // passes `only_copy` (`save_orig_extmarks`) always passes its own
            // list, so the missing case is unreachable rather than guarded.
            if copy
                && (only_copy || (op == EXTMARK_UNDO && !mt_no_undo(mark)))
                && let Some(saved) = saved.as_deref_mut()
            {
                let pos = ExtmarkSavePos {
                    mark: mark.lookup_id(),
                    undo_row: mark.pos.row,
                    undo_col: ColNr::new(mark.pos.col),
                    redo_row: -1,
                    redo_col: ColNr::new(-1),
                    invalidated,
                };
                saved.push(ExtmarkUndoObject::SavePos(pos));
            }

            itr_next(&mut self.marktree(), &mut iter);
        }
    }
}

/// Undo or redo one recorded extmark operation.
pub fn extmark_apply_undo(undo_info: &ExtmarkUndoObject, undo: bool) {
    let buf = current_buf();
    if let ExtmarkUndoObject::Splice(splice) = undo_info {
        // A splice: any text operation that changes position except `:move`.
        let start = Extent {
            row: splice.start_row,
            col: splice.start_col,
            byte: splice.start_byte,
        };
        let old = Extent {
            row: splice.old_row,
            col: splice.old_col,
            byte: splice.old_byte,
        };
        let new = Extent {
            row: splice.new_row,
            col: splice.new_col,
            byte: splice.new_byte,
        };
        if undo {
            splice_impl(buf, start, new, old, EXTMARK_NO_UNDO);
        } else {
            splice_impl(buf, start, old, new, EXTMARK_NO_UNDO);
        }
    } else if let ExtmarkUndoObject::SavePos(pos) = undo_info {
        if undo && pos.undo_row >= 0 {
            extmark_setraw(buf, pos.mark, pos.undo_row, pos.undo_col, pos.invalidated);
        } else if !undo && pos.redo_row >= 0 {
            // Redo an explicit extmark_set(): the splices redo only the
            // shifts. The mark was valid when set; revive it if undo
            // invalidated it.
            extmark_setraw(buf, pos.mark, pos.redo_row, pos.redo_col, true);
        }
    } else if let ExtmarkUndoObject::Move(move_0) = undo_info {
        let start = Extent {
            row: move_0.start_row,
            col: ColNr::new(move_0.start_col),
            byte: move_0.start_byte,
        };
        let extent = Extent {
            row: move_0.extent_row,
            col: ColNr::new(move_0.extent_col),
            byte: move_0.extent_byte,
        };
        let new = Extent {
            row: move_0.new_row,
            col: ColNr::new(move_0.new_col),
            byte: move_0.new_byte,
        };
        if undo {
            move_region(buf, new, extent, start, EXTMARK_NO_UNDO);
        } else {
            move_region(buf, start, extent, new, EXTMARK_NO_UNDO);
        }
    }
}
