//! Reading marks back -- `extmark_get()`, and freeing them all.
//!
//! [`extmark_get`] is `nvim_buf_get_extmarks()`: walk the buffer's marktree
//! between two positions, in either direction, optionally including marks
//! that merely overlap the range, and push each one onto the answer array
//! with [`push_mark`] -- with its end position and its decoration if the
//! caller asked for them.  [`extmark_from_id`] is the single-mark lookup and
//! [`extmark_free_all`] the teardown when a buffer is freed.
//!
//! Original: `src/nvim/extmark.c`, Vim/Neovim, Vim license.
#![forbid(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

use core::ffi::c_int;

use super::{
    Buf, EXTMARK_NONE, free_decor, itr_current, itr_get, itr_get_ext, itr_get_overlap, itr_next,
    itr_step_overlap, ns_destroy, tree_clear, tree_get_alt, tree_lookup_ns, type_flags,
};
use crate::extmark::ExtmarkType;
use crate::extmark::mark::{MarkCursor, MarkPair, MarkPos, mt_decor, mt_decor_any};
use crate::os::libc::{int64_t, uint32_t};
use crate::types::{ColNr, LineNr, Pos};

/// Every mark between two positions, the ones at either end included.
///
/// `amount` is the caller's limit, `INT64_MAX` for "all of them".
pub fn extmark_get(
    buffer: Buf,
    ns_id: uint32_t,
    l_row: c_int,
    l_col: ColNr,
    u_row: c_int,
    u_col: ColNr,
    amount: int64_t,
    type_filter: ExtmarkType,
    overlap: bool,
) -> Vec<MarkPair> {
    let mut array: Vec<MarkPair> = Vec::new();
    let mut iter = MarkCursor::default();
    let under_limit = |array: &Vec<MarkPair>| {
        int64_t::try_from(array.len()).expect("a mark answer never outgrows an i64") < amount
    };

    if overlap {
        // Every mark overlapping the start position.
        if !itr_get_overlap(&mut buffer.marktree(), l_row, l_col.get(), &mut iter) {
            return array;
        }

        while under_limit(&array) {
            let Some(pair) = itr_step_overlap(&mut buffer.marktree(), &mut iter) else {
                break;
            };
            push_mark(&mut array, ns_id, type_filter, pair);
        }
    } else {
        // Every mark beginning at or after the start position.
        let start = MarkPos {
            row: l_row,
            col: l_col.get(),
        };
        itr_get_ext(&mut buffer.marktree(), start, &mut iter);
    }

    while under_limit(&array) {
        let mark = itr_current(&buffer.marktree(), &iter);
        if mark.pos.row < 0
            || mark.pos.row > u_row
            || (mark.pos.row == u_row && mark.pos.col > u_col.get())
        {
            break;
        }
        if !mark.is_end() {
            let end = tree_get_alt(&mut buffer.marktree(), mark, None);
            push_mark(&mut array, ns_id, type_filter, MarkPair::new(mark, end));
        }
        itr_next(&mut buffer.marktree(), &mut iter);
    }
    array
}

/// Add `mark` to the answer, unless a namespace or decoration-type filter
/// rules it out. `ns_id` is `UINT32_MAX` for "any namespace".
fn push_mark(array: &mut Vec<MarkPair>, ns_id: uint32_t, type_filter: ExtmarkType, mark: MarkPair) {
    if !(ns_id == uint32_t::MAX || mark.start.ns == ns_id) {
        return;
    }
    if type_filter != EXTMARK_NONE {
        if !mt_decor_any(mark.start) {
            return;
        }
        if type_flags(mt_decor(mark.start)) & type_filter == 0 {
            return;
        }
    }

    array.push(mark);
}

/// The extmark `id` of namespace `ns_id`, paired with its end position.
pub fn extmark_from_id(buffer: Buf, ns_id: uint32_t, id: uint32_t) -> MarkPair {
    let mark = tree_lookup_ns(&mut buffer.marktree(), ns_id, id, false, None);
    if mark.id == 0 {
        // Invalid.
        return MarkPair::new(mark, mark);
    }
    debug_assert!(mark.pos.row >= 0, "mark.pos.row >= 0");
    let end = tree_get_alt(&mut buffer.marktree(), mark, None);

    MarkPair::new(mark, end)
}

/// Where the extmark `id` of namespace `ns_id` is now, shifted by every
/// edit since it was set: `pos`'s line and column are overwritten, its
/// `coladd` kept. Answers false, `pos` untouched, when the mark is gone.
pub(crate) fn extmark_get_pos(buffer: Buf, ns_id: uint32_t, id: uint32_t, pos: &mut Pos) -> bool {
    let mark = tree_lookup_ns(&mut buffer.marktree(), ns_id, id, false, None);
    if mark.id == 0 {
        return false;
    }
    pos.lnum = LineNr::new(mark.pos.row + 1);
    pos.col = ColNr::new(mark.pos.col);
    true
}

/// Release every mark of a buffer, as it is freed.
pub fn extmark_free_all(buffer: Buf) {
    let mut iter = MarkCursor::default();
    itr_get(&mut buffer.marktree(), 0, 0, &mut iter);
    loop {
        let mark = itr_current(&buffer.marktree(), &iter);
        if mark.pos.row < 0 {
            break;
        }

        // Don't free mark.decor twice for a paired mark.
        if !(mark.is_paired() && mark.is_end()) {
            free_decor(mt_decor(mark));
        }

        itr_next(&mut buffer.marktree(), &mut iter);
    }

    tree_clear(&mut buffer.marktree());

    buffer.edit().b_signcols.max = 0;
    buffer.edit().b_signcols.count = [0; 9];

    ns_destroy(&mut buffer.extmark_ns());
}
