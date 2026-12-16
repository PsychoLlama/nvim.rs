//! Placing a mark -- `extmark_set()`.
//!
//! [`Buf::set_extmark`] is the `nvim_buf_set_extmark()` half: it decides whether
//! the id names an existing mark (and therefore a move rather than an insert),
//! whether the mark is paired and needs an end key, and which decoration to
//! attach, then puts the key or keys into the buffer's marktree and updates
//! the sign and conceal counts the decoration layer keeps.
//! [`extmark_setraw`] is the unconditional form that skips all of that.
//!
//! Original: `src/nvim/extmark.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::mcursor::mc_on_extmark_set;
use core::ffi::c_int;

use super::del::del_id;
use super::{
    Buf, current_buf, decor_remove, invalidate_decor_state, ns_counter, ns_set_counter,
    push_savepos, put_decor, redraw_decor, signcols_count_range, tree_clear_tags, tree_del_itr,
    tree_get_alt, tree_lookup, tree_lookup_ns, tree_move, tree_put, tree_revise_meta,
    tree_set_tags,
};
use crate::decoration::SignCountHalf;
use crate::decoration::defs::{DecorHighlightInline, DecorInline};
use crate::decoration::{
    DECOR_HIGHLIGHT_INLINE_INIT, DECOR_INLINE_INIT, SHUI_WATCHED, SHUI_WATCHED_OVERLAY,
};
use crate::extmark::mark::{
    MarkCursor, MarkFlags, MarkKey, MarkPos, mark_tag, mt_decor, mt_decor_any, mt_flags, mt_invalid,
};
use crate::os::libc::{uint32_t, uint64_t};
use crate::types::{ColNr, LineNr, Pos};
use marktree::lookup_id;

impl Buf {
    /// Create or update an extmark.
    ///
    /// `idp` names the mark: `None`, or an id of zero, asks for a fresh one, and
    /// the id the mark gets is written back through it. Must not be used during
    /// iteration -- as with every other edit of the tree, a walk over it starts
    /// again after one.
    pub fn set_extmark(
        self,
        ns_id: uint32_t,
        idp: Option<&mut uint32_t>,
        row: c_int,
        col: ColNr,
        end_row: c_int,
        end_col: ColNr,
        decor: DecorInline,
        decor_flags: MarkFlags,
        right_gravity: bool,
        end_right_gravity: bool,
        no_undo: bool,
        invalidate: bool,
    ) {
        // Registers the namespace at 0 if it had none, which `extmark_clear`
        // reads as "this buffer has marks in it".
        ns_counter(&mut self.extmark_ns(), ns_id);
        let mut id = idp.as_deref().copied().unwrap_or(0);

        let flags = mt_flags(right_gravity, no_undo, invalidate, decor.is_ext()) | decor_flags;
        let mut revised = false;
        // The mark did not exist before this call.
        let mut created = true;
        // Inside an open undo block an explicit placement is recorded:
        // replaying the surrounding splices reproduces only the shifts they
        // caused.
        let recorded = !no_undo && !self.undo().is_closed();
        if id == 0 {
            id = ns_counter(&mut self.extmark_ns(), ns_id) + 1;
            ns_set_counter(&mut self.extmark_ns(), ns_id, id);
        } else {
            let mut iter = MarkCursor::default();
            let old_mark = tree_lookup_ns(&mut self.marktree(), ns_id, id, false, Some(&mut iter));
            if old_mark.id != 0 {
                created = false;
                if recorded && (old_mark.pos.row != row || old_mark.pos.col != col.get()) {
                    // Moved: undo restores the old place, redo the new one.
                    push_savepos(
                        self,
                        old_mark.lookup_id(),
                        (old_mark.pos.row, ColNr::new(old_mark.pos.col)),
                        (row, col),
                    );
                }
                if old_mark.is_paired() || end_row > -1 {
                    del_id(self, ns_id, id);
                } else {
                    debug_assert!(iter.is_positioned(), "marktree_itr_valid(iter)");
                    if old_mark.pos.row == row
                        && old_mark.pos.col == col.get()
                        && old_mark.is_right_gravity() == right_gravity
                    {
                        // Not paired: the key can be revised where it lies.
                        // Not with a new gravity, though: that is part of the
                        // key's place in the tree, so it goes the long way
                        // round. (Upstream OR-ed the bit in here, which never
                        // cleared it and, setting it, left the key out of
                        // order.)
                        if !mt_invalid(old_mark) && mt_decor_any(old_mark) {
                            tree_clear_tags(&mut self.marktree(), &iter, MarkFlags::TAGS);
                            decor_remove(self, row, row, col.get(), mt_decor(old_mark), true);
                        }
                        // The gravity is the key's own already.
                        tree_set_tags(&mut self.marktree(), &iter, flags.masked(MarkFlags::TAGS));
                        self.marktree().set_data(&iter, decor);
                        tree_revise_meta(&mut self.marktree(), &mut iter, old_mark);
                        revised = true;
                    } else {
                        tree_del_itr(&mut self.marktree(), &mut iter, false);
                        if !mt_invalid(old_mark) {
                            decor_remove(
                                self,
                                old_mark.pos.row,
                                old_mark.pos.row,
                                old_mark.pos.col,
                                mt_decor(old_mark),
                                true,
                            );
                        }
                    }
                }
            } else {
                let highest = ns_counter(&mut self.extmark_ns(), ns_id).max(id);
                ns_set_counter(&mut self.extmark_ns(), ns_id, highest);
            }
        }

        if !revised {
            let mark = MarkKey {
                pos: MarkPos {
                    row,
                    col: col.get(),
                },
                ns: ns_id,
                id,
                flags,
                data: decor,
            };
            tree_put(
                &mut self.marktree(),
                mark,
                end_row,
                end_col.get(),
                end_right_gravity,
            );
            invalidate_decor_state(self);

            // Created: undo leaves the mark where the splice replay puts it
            // (it did not exist before the edit), but redo must re-apply the
            // position, else a mark over text that undo deleted never comes
            // back. Each side of a pair gets its own entry.
            if created && recorded {
                let none = (-1, ColNr::new(0));
                push_savepos(self, lookup_id(ns_id, id, false), none, (row, col));
                if end_row > -1 {
                    push_savepos(self, lookup_id(ns_id, id, true), none, (end_row, end_col));
                }
            }
        }

        if !decor_flags.is_empty() || decor.is_ext() {
            let last_row = if end_row > -1 { end_row } else { row };
            put_decor(self, decor, row, last_row);
            redraw_decor(self, row, last_row, col.get(), decor);
        }

        if let Some(idp) = idp {
            *idp = id;
        }

        if created {
            // A new cursor extmark is a new cursor.
            let pos = Pos {
                lnum: LineNr::new(row + 1),
                col,
                coladd: 0,
            };
            mc_on_extmark_set(self, ns_id, id, pos);
        }
    }
}

/// Place (`*mark == 0`) or move the unpaired extmark `mark` of namespace
/// `ns_id` to `pos`, writing a new mark's id back. `ui_watched`: a UI draws
/// the mark and is sent its position with every redraw.
pub(crate) fn extmark_set_pos(
    buffer: Buf,
    ns_id: uint32_t,
    mark: &mut uint32_t,
    pos: Pos,
    right_gravity: bool,
    no_undo: bool,
    ui_watched: bool,
) {
    let (decor, decor_flags) = if ui_watched {
        let hl = DecorHighlightInline {
            flags: SHUI_WATCHED | SHUI_WATCHED_OVERLAY,
            ..DECOR_HIGHLIGHT_INLINE_INIT
        };
        (DecorInline::Hl(hl), mark_tag::DECOR_HL)
    } else {
        (DECOR_INLINE_INIT, MarkFlags::NONE)
    };
    buffer.set_extmark(
        ns_id,
        Some(mark),
        pos.lnum.get() - 1,
        pos.col,
        -1,
        ColNr::ZERO,
        decor,
        decor_flags,
        right_gravity,
        false,
        no_undo,
        false,
    );
}

/// Put the mark `mark` back at (`row`, `col`), as an undo or redo step does.
/// With `revive`, an invalidated mark is made valid again: its text exists
/// again.
///
/// `static` upstream; only [`extmark_apply_undo`](super::extmark_apply_undo)
/// reaches it.
pub(crate) fn extmark_setraw(buffer: Buf, mark: uint64_t, row: c_int, col: ColNr, revive: bool) {
    let mut iter = MarkCursor::default();
    let key = tree_lookup(&mut buffer.marktree(), mark, Some(&mut iter));
    let move_0 = key.pos.row != row || key.pos.col != col.get();
    // Only an invalidated mark is revived; reviving a valid one would
    // count its decoration twice.
    let invalid = revive && mt_invalid(key);
    if key.pos.row < 0 || (!move_0 && !invalid) {
        // The mark was deleted, or nothing has to change.
        return;
    }

    // Only the position before the undo needs redrawing here; the position
    // after it is marked changed anyway.
    if !invalid && mt_decor_any(key) && key.pos.row != row {
        redraw_decor(buffer, key.pos.row, key.pos.row, key.pos.col, mt_decor(key));
    }

    let mut row1 = 0;
    let mut row2 = 0;
    let mut alt_iter = iter.clone();
    let alt = tree_get_alt(&mut buffer.marktree(), key, Some(&mut alt_iter));

    if invalid {
        tree_clear_tags(&mut buffer.marktree(), &iter, mark_tag::INVALID);
        tree_clear_tags(&mut buffer.marktree(), &alt_iter, mark_tag::INVALID);
        let (revised, old) = if key.is_end() {
            (&mut alt_iter, alt)
        } else {
            (&mut iter, key)
        };
        tree_revise_meta(&mut buffer.marktree(), revised, old);
    } else if !mt_invalid(key)
        && key.flags.has(mark_tag::DECOR_SIGNTEXT)
        && buffer.read().b_signcols.autom
    {
        row1 = alt.pos.row.min(key.pos.row.min(row));
        row2 = alt.pos.row.max(key.pos.row.max(row));
        signcols_count_range(
            buffer,
            row1,
            last_line().min(row2),
            0,
            SignCountHalf::Subtract,
        );
    }

    if move_0 {
        tree_move(&mut buffer.marktree(), &mut iter, row, col.get());
    }

    if invalid {
        put_decor(
            buffer,
            mt_decor(key),
            row.min(alt.pos.row),
            row.max(alt.pos.row),
        );
    } else if !mt_invalid(key)
        && key.flags.has(mark_tag::DECOR_SIGNTEXT)
        && buffer.read().b_signcols.autom
    {
        signcols_count_range(buffer, row1, last_line().min(row2), 0, SignCountHalf::Add);
    }
}

/// `CURBUF->b_ml.ml_line_count - 1`, the last row of the *current* buffer --
/// which upstream reads here even though every other line in
/// [`extmark_setraw`] is about `buffer`.
fn last_line() -> c_int {
    (current_buf().line_count() - 1).get()
}
