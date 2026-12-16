//! Which buffers are in a tab page's diff, and what [`diffblocks`] is told of
//! them.
//!
//! [`diff_buf_add`]/[`diff_buf_delete`]/[`TabPage::diff_index`] are the
//! registry, the slots of `tp_diffbuf`. A slot is a side of the tab page's
//! list of blocks, `tp_diff`, and [`DiffTexts`] lends the list the lines of
//! the buffers in them.
//!
//! [`diff_mark_adjust_tp`] is the one that keeps the list correct across an
//! edit without recomputing it -- and it is only ever *read* under the
//! external diff, because `diff_internal()` makes the tabpage invalid
//! instead.  It still runs, because `:%diffput` needs the marks.

#![forbid(unsafe_code)]

use super::*;
use crate::mbyte::WordSet;
use crate::semsg;
use crate::winlayer::{Buf, BufId, TabPage, Win, tabs, windows};

/// A copy of a tab page's `tp_diffbuf`, for code holding the block list on
/// loan: which slots are in use, and their buffers' ids.
pub(crate) type DiffSlots = [Option<BufId>; DB_COUNT as usize];
use ::diffblocks::{Blocks, Edit, Sides, Texts};
use core::ffi::c_int;

impl TabPage {
    /// The buffer in diff slot `idx`, `None` for an empty slot -- or for
    /// one whose buffer has gone, which `diff_buf_delete` should have
    /// emptied but which an id answers for safely either way.
    ///
    /// # Panics
    ///
    /// When `idx` is not a diff slot.
    #[inline]
    pub(crate) fn diffbuf(self, idx: usize) -> Option<Buf> {
        self.tp_diffbuf()[idx].and_then(BufId::get)
    }

    /// [`TabPage::diffbuf`] for a slot the caller has already found in
    /// use.
    ///
    /// # Panics
    ///
    /// When the slot is empty.
    #[inline]
    pub(crate) fn used_diffbuf(self, idx: usize) -> Buf {
        self.diffbuf(idx)
            .expect("a diff slot the caller found in use")
    }

    /// `buffer`'s slot in this tab page's diff, or `DB_COUNT` if it has
    /// none. Compares ids only, so it is safe to ask about a buffer the
    /// caller is not otherwise sure of.
    ///
    /// The id is taken once and the slots compared as plain words:
    /// `mark_adjust` asks this of every tab page on every edit.
    pub(crate) fn diff_index(self, buffer: Buf) -> c_int {
        let Some(id) = buffer.try_id() else {
            return DB_COUNT;
        };
        self.tp_diffbuf()
            .iter()
            .position(|&slot| slot == Some(id))
            .map_or(DB_COUNT, |i| c_int::try_from(i).expect("eight slots"))
    }

    /// Whether diff slot `idx` holds `buffer`. A buffer without a number
    /// is in no slot.
    #[inline]
    pub(crate) fn diff_slot_holds(self, idx: usize, buffer: Buf) -> bool {
        buffer
            .try_id()
            .is_some_and(|id| self.tp_diffbuf()[idx] == Some(id))
    }

    /// Lend the tab page's block list to `f`.
    ///
    /// The loan is an [`edit`](TabPage::edit) of the tab page: `f` reaching
    /// that through any handle panics rather than aliasing the list. So the
    /// closures handed to this only read buffers, and the slot table they need
    /// is copied out before the call.
    #[inline(always)]
    pub(crate) fn with_diff<R>(self, f: impl FnOnce(&mut Blocks) -> R) -> R {
        f(&mut self.edit().tp_diff)
    }

    /// The buffers of this tab page's diff, for its block list.
    pub(crate) fn diff_texts(self) -> DiffTexts {
        DiffTexts(self.tp_diffbuf())
    }

    /// A number that changes when blocks are added or taken away.
    pub(crate) fn diff_shape(self) -> u32 {
        self.read().tp_diff.shape()
    }

    /// How many blocks the diff has.
    #[inline]
    pub(crate) fn diff_len(self) -> usize {
        self.read().tp_diff.len()
    }

    /// Put `buffer` in diff slot `idx`, or empty it.
    ///
    /// # Panics
    ///
    /// When `idx` is not a diff slot.
    #[inline]
    pub(crate) fn set_diffbuf(self, idx: usize, buffer: Option<BufId>) {
        self.edit().tp_diffbuf[idx] = buffer;
    }
}

/// The buffers in the slots of a tab page. One that is not loaded has no
/// lines to compare, and is left out.
#[derive(Debug)]
pub(crate) struct DiffTexts(DiffSlots);

impl DiffTexts {
    /// The buffer in a slot that is one of the [`sides`](Texts::sides).
    ///
    /// # Panics
    ///
    /// When it is not.
    fn buffer(&self, side: usize) -> Buf {
        self.0[side]
            .and_then(BufId::get)
            .expect("a diff slot in use")
    }
}

impl Texts for DiffTexts {
    fn sides(&self) -> Sides {
        let has_lines = |buf: Buf| buf.ml().is_open();
        Sides::from_fn(|side| self.0[side].and_then(BufId::get).is_some_and(has_lines))
    }

    fn line_count(&self, side: usize) -> LineNr {
        self.buffer(side).line_count()
    }

    fn with_line<R>(&self, side: usize, lnum: LineNr, f: impl FnOnce(&[u8]) -> R) -> R {
        f(&Lines::in_buffer(self.buffer(side)).line(lnum))
    }

    fn words(&self, side: usize) -> WordSet {
        WordSet(self.buffer(side).b_chartab())
    }
}

/// Take `buffer` out of every tabpage's diff.
pub fn diff_buf_delete(buffer: Buf) {
    for tp in tabs() {
        let i = tp.diff_index(buffer);
        if i != DB_COUNT {
            let i = usize::try_from(i).expect("a diff-buffer index is never negative");
            tp.set_diffbuf(i, None);
            tp.set_tp_diff_invalid(1);
            if tp.is_current() {
                NEED_DIFF_REDRAW.set(true);
                redraw_later(Win::current(), UPD_VALID);
            }
        }
    }
}

/// Add or remove `win`'s buffer from the current tabpage's diff, following
/// the window's `'diff'`.
///
/// A buffer stays in the diff while *any* window still shows it in diff mode.
pub fn diff_buf_adjust(win: Win) {
    if win.wo_diff() != 0 {
        diff_buf_add(win.buffer());
        return;
    }
    if windows().any(|wp| wp.w_buffer() == win.w_buffer() && wp.wo_diff() != 0) {
        return;
    }
    let tp = TabPage::current();
    let i = tp.diff_index(win.buffer());
    if i != DB_COUNT {
        let i = usize::try_from(i).expect("a diff-buffer index is never negative");
        tp.set_diffbuf(i, None);
        tp.set_tp_diff_invalid(1);
        diff_redraw(true);
    }
}

/// Put `buffer` in the current tabpage's diff, if there is a slot free.
pub fn diff_buf_add(buffer: Buf) {
    let tp = TabPage::current();
    if tp.diff_index(buffer) != DB_COUNT {
        return;
    }
    for i in 0..DB_COUNT as usize {
        if tp.tp_diffbuf()[i].is_none() {
            tp.set_diffbuf(i, Some(buffer.id()));
            tp.set_tp_diff_invalid(1);
            diff_redraw(true);
            return;
        }
    }
    semsg!("E96: Cannot diff more than {} buffers", DB_COUNT);
}

/// Empty the current tabpage's diff.
pub(crate) fn diff_buf_clear() {
    let tp = TabPage::current();
    for i in 0..DB_COUNT as usize {
        if tp.tp_diffbuf()[i].is_some() {
            tp.set_diffbuf(i, None);
            tp.set_tp_diff_invalid(1);
            diff_redraw(true);
        }
    }
}

/// Mark every tabpage `buffer` is diffed in as needing a recompute.
pub fn diff_invalidate(buffer: Buf) {
    for tp in tabs() {
        if tp.diff_index(buffer) != DB_COUNT {
            tp.set_tp_diff_invalid(1);
            if tp.is_current() {
                diff_redraw(true);
            }
        }
    }
}

/// Adjust every tabpage's block list for an edit in `buffer`.
///
/// The parameters are `mark_adjust`'s: lines `line1`..`line2` moved by
/// `amount`, everything below by `amount_after`.
pub fn diff_mark_adjust(buffer: Buf, line1: LineNr, line2: LineNr, amount: i32, amount_after: i32) {
    for tp in tabs() {
        let idx = tp.diff_index(buffer);
        if idx != DB_COUNT {
            diff_mark_adjust_tp(tp, idx, line1, line2, amount, amount_after);
        }
    }
}

/// Keep one tabpage's block list correct across an edit, without recomputing.
fn diff_mark_adjust_tp(
    tabpage: TabPage,
    idx: c_int,
    line1: LineNr,
    line2: LineNr,
    amount: i32,
    amount_after: i32,
) {
    if diff_internal() != 0 {
        // The blocks will be recomputed before the next redraw, so
        // nothing below survives; `_update` also gets the folds redone.
        // The *marks* are still adjusted here, which `:%diffput` needs.
        tabpage.set_tp_diff_invalid(1);
        tabpage.set_tp_diff_update(1);
    }
    let edit = Edit {
        first: line1,
        last: line2,
        amount,
        amount_after,
    };
    let (texts, side) = (tabpage.diff_texts(), slot_index(idx));
    // `:diffget`/`:diffput` is walking the list and does the rest itself.
    let is_busy = DIFF_BUSY.get();
    tabpage.with_diff(|blocks| {
        if is_busy {
            blocks.move_lines(&texts, side, edit);
        } else {
            blocks.change_lines(&texts, diff_rules(), side, edit);
        }
    });

    if tabpage.is_current() {
        // Not right away: this runs per edit, and redrawing is slow.
        NEED_DIFF_REDRAW.set(true);
        // The filler lines may have moved, so the scroll binding has to
        // be recomputed -- also postponed until the redraw.
        DIFF_NEED_SCROLLBIND.set(true);
    }
}

/// A slot number [`TabPage::diff_index`] answered, once the caller has
/// ruled out `DB_COUNT`.
///
/// # Panics
///
/// When `idx` is negative, which no slot number is.
pub(crate) fn slot_index(idx: c_int) -> usize {
    usize::try_from(idx).expect("a diff-buffer index is never negative")
}

/// Empty `tabpage`'s block list.
pub fn diff_clear(tabpage: TabPage) {
    tabpage.with_diff(Blocks::clear);
}

/// Whether `buffer` is in any tabpage's diff.
pub fn diff_mode_buf(buffer: Buf) -> bool {
    tabs().any(|tp| tp.diff_index(buffer) != DB_COUNT)
}
