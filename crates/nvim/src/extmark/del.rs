//! Removing marks -- `del()` and `extmark_clear()`.
//!
//! [`extmark_del_id`] and [`del`] remove one mark (and its paired end
//! key, if it has one), releasing the decoration it carried and dropping it
//! from the namespace's id map.  [`extmark_clear`] is the range form used by
//! `nvim_buf_clear_namespace()`: walk the marktree between two positions,
//! delete every mark in the given namespace, and pick up the pairs that only
//! overlap the range rather than starting in it.
//!
//! Original: `src/nvim/extmark.c`, Vim/Neovim, Vim license.

#![deny(unsafe_op_in_unsafe_fn)]
#![forbid(unsafe_code)]

use crate::mcursor::{mc_ns_cleared, mc_ns_clearing};
use core::ffi::c_int;
use core::mem;

use super::{
    Buf, decor_remove, free_decor, invalidate_decor_state, itr_current, itr_get, itr_next, ns_del,
    ns_destroy, ns_has, tree_del_itr, tree_lookup, tree_lookup_ns,
};
use crate::extmark::mark::{MarkCursor, MarkKey, mt_decor, mt_decor_any, mt_invalid};
use crate::os::libc::uint32_t;
use crate::types::ColNr;

/// Remove the extmark `id` of namespace `ns_id`.
///
/// Answers false when there is no such mark.
pub fn extmark_del_id(buffer: Buf, ns_id: uint32_t, id: uint32_t) -> bool {
    del_id(buffer, ns_id, id)
}

/// [`extmark_del_id`] for the callers that already hold a [`Buf`].
pub(crate) fn del_id(buffer: Buf, ns_id: uint32_t, id: uint32_t) -> bool {
    let mut iter = MarkCursor::default();
    let key = tree_lookup_ns(&mut buffer.marktree(), ns_id, id, false, Some(&mut iter));
    if key.id != 0 {
        del(buffer, &mut iter, key, false);
    }
    key.id > 0
}

/// Remove the (possibly paired) extmark `key` that `itr` is on.
pub(crate) fn del(buffer: Buf, iter: &mut MarkCursor, mut key: MarkKey, restore: bool) {
    debug_assert!(key.pos.row >= 0, "key.pos.row >= 0");

    let mut key2 = key;
    let other = tree_del_itr(&mut buffer.marktree(), iter, false);
    if other != 0 {
        key2 = tree_lookup(&mut buffer.marktree(), other, Some(iter));
        debug_assert!(key2.pos.row >= 0, "key2.pos.row >= 0");
        tree_del_itr(&mut buffer.marktree(), iter, false);
        if restore {
            itr_get(&mut buffer.marktree(), key.pos.row, key.pos.col, iter);
        }
    }

    if mt_decor_any(key) {
        if mt_invalid(key) {
            free_decor(mt_decor(key));
        } else {
            if key.is_end() {
                mem::swap(&mut key, &mut key2);
            }
            decor_remove(
                buffer,
                key.pos.row,
                key2.pos.row,
                key.pos.col,
                mt_decor(key),
                true,
            );
        }
    }

    invalidate_decor_state(buffer);

    // TODO(bfredl): delete it from the current undo change, opportunistically?
}

/// Free every mark of namespace `ns_id` (or of every namespace, when it is 0)
/// between two positions.
pub fn extmark_clear(
    buffer: Buf,
    ns_id: uint32_t,
    l_row: c_int,
    l_col: ColNr,
    u_row: c_int,
    u_col: ColNr,
) -> bool {
    if buffer.extmark_ns().is_empty() {
        return false;
    }

    // Cursor extmarks are about to die: the cursors snapshot them.
    mc_ns_clearing(buffer, ns_id);

    let all_ns = ns_id == 0;
    if !all_ns && !ns_has(&buffer.extmark_ns(), ns_id) {
        // Nothing to do.
        return false;
    }

    let mut marks_cleared_any = false;
    let mut marks_cleared_all = l_row == 0 && l_col == ColNr::ZERO;

    let mut iter = MarkCursor::default();
    itr_get(&mut buffer.marktree(), l_row, l_col.get(), &mut iter);
    loop {
        let mark = itr_current(&buffer.marktree(), &iter);
        if mark.pos.row < 0
            || mark.pos.row > u_row
            || (mark.pos.row == u_row && mark.pos.col > u_col.get())
        {
            if mark.pos.row >= 0 {
                marks_cleared_all = false;
            }
            break;
        }
        if mark.ns == ns_id || all_ns {
            marks_cleared_any = true;
            del(buffer, &mut iter, mark, true);
        } else {
            itr_next(&mut buffer.marktree(), &mut iter);
        }
    }

    if marks_cleared_all {
        if all_ns {
            ns_destroy(&mut buffer.extmark_ns());
        } else {
            ns_del(&mut buffer.extmark_ns(), ns_id);
        }
    }

    if marks_cleared_any {
        invalidate_decor_state(buffer);
        // Deleting the cursors' namespace deletes the cursors it tracked.
        mc_ns_cleared(buffer, ns_id);
    }

    marks_cleared_any
}
