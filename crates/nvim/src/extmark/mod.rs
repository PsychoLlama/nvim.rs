//! Extmarks: positions in a buffer that move with the text.
//!
//! Carved by the stage:
//!
//! | child | what |
//! | --- | --- |
//! | [`set`] | `extmark_set()` -- placing a mark |
//! | [`mod@del`] | removing one mark, or a namespace's worth |
//! | [`get`] | reading marks back, and freeing them all |
//! | [`undo`] | recording and replaying a change's effect on marks |
//! | [`splice`] | moving marks when the text moves |
//!
//! What stays here is the `kExtmark*` operation and undo-object alphabet the
//! five share, the empty-container initialisers the marktree and the
//! namespace id maps are built from, and **the safe forms of everything this
//! family calls out to**.
//!
//! That last block is the whole shape of the rewrite. Every mark this module
//! places lives in a `MarkTree`, reached through the buffer's field; the
//! wrappers name the calls the five children make and fix the arguments they
//! never vary.
//!
//! `buf->b_marktree` and `buf->b_extmark_ns` are *fields of `Buffer`*, so
//! taking `&mut` to either is safe once the pointer is a [`Buf`] -- the same
//! borrow-the-field lever `buffer_updates.rs` uses on its two kvecs. Each
//! borrow is momentary by construction: it lasts for the call that asked for
//! it and no longer, which matters because a decoration provider can re-enter
//! the editor while marks are being read.
//!
//! Original: `src/nvim/extmark.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::os::libc::{ptrdiff_t, uint64_t};
use crate::types::Buffer;
use core::ffi::c_int;
use slot::EditPart;

use crate::buffer_updates::buf_updates_send_splice;
use crate::decoration::defs::DecorInline;
use crate::decoration::{
    SignCountHalf, buf_decor_remove, buf_put_decor, buf_signcols_count_range, decor_free,
    decor_redraw, decor_type_flags,
};
use crate::extmark::mark::{MarkCursor, MarkFlags, MarkKey, MarkPair, MarkPos, MarkTree};
use crate::global_cell::GlobalCell;
use crate::os::libc::{int32_t, uint32_t};
use crate::types::buffer::ExtmarkNs;
use crate::types::{ColNr, LineNr};
use crate::undo::u_force_change;
use crate::winlayer::Buf;
use ::undotree::Link;

// The carve of the transpiled module; see each child's docs.
pub mod cursor;
mod del;
mod get;
pub mod mark;
mod set;
mod splice;
mod undo;

pub use self::del::*;
pub use self::get::*;
pub(crate) use self::set::extmark_set_pos;
pub use self::undo::*;

pub(crate) static CURBUF_SPLICE_PENDING: GlobalCell<c_int> = GlobalCell::new(0 as c_int);

pub const EXTMARK_SAVE_POS: UndoObjectType = 3;
pub const EXTMARK_MOVE: UndoObjectType = 1;
pub const EXTMARK_SPLICE: UndoObjectType = 0;
pub const EXTMARK_NO_UNDO: ExtmarkOp = 2;
pub const EXTMARK_UNDO: ExtmarkOp = 1;
pub const EXTMARK_NOOP: ExtmarkOp = 0;
// ---------------------------------------------------------------------------
// The two containers hanging off a buffer

impl Buf {
    /// `buf->b_marktree`, where this buffer's marks live.
    fn marktree<'a>(self) -> EditPart<'a, Buffer, MarkTree> {
        self.edit().map(|buffer| &mut buffer.b_marktree)
    }

    /// `buf->b_extmark_ns`: namespace id to the highest mark id handed out in
    /// it.
    fn extmark_ns<'a>(self) -> EditPart<'a, Buffer, ExtmarkNs> {
        self.edit().map(|buffer| &mut buffer.b_extmark_ns)
    }
}

/// The buffer the editor is working in -- `CURBUF`.
fn current_buf() -> Buf {
    Buf::current()
}

// ---------------------------------------------------------------------------
// The tree, as this family calls it
//
// The tree answers `Option`s; the code here still reads upstream's sentinels
// (a key with row -1 and id 0, a pair id of zero), so these wrappers are
// where the two meet. An `Option<&mut MarkCursor>` is the C's "or NULL"
// argument.

/// Set `tags` on the key the iterator is on; [`tree_revise_meta`] follows.
fn tree_set_tags(tree: &mut MarkTree, iter: &MarkCursor, tags: MarkFlags) {
    tree.set_tags(iter, tags)
}

/// Clear `tags` on the key the iterator is on; [`tree_revise_meta`] follows.
fn tree_clear_tags(tree: &mut MarkTree, iter: &MarkCursor, tags: MarkFlags) {
    tree.clear_tags(iter, tags)
}

fn tree_put(tree: &mut MarkTree, key: MarkKey, end_row: c_int, end_col: c_int, end_right: bool) {
    if end_row < 0 {
        tree.put(key)
    } else {
        tree.put_range(key, MarkPos::new(end_row, end_col), end_right)
    }
}

/// Delete the key the iterator is on; the other half's lookup id, or zero.
fn tree_del_itr(tree: &mut MarkTree, iter: &mut MarkCursor, rev: bool) -> uint64_t {
    tree.delete(iter, rev).unwrap_or(0)
}

fn tree_lookup(tree: &mut MarkTree, id: uint64_t, iter: Option<&mut MarkCursor>) -> MarkKey {
    tree.lookup(id, iter).unwrap_or(MarkKey::INVALID)
}

fn tree_lookup_ns(
    tree: &mut MarkTree,
    ns: uint32_t,
    id: uint32_t,
    end: bool,
    iter: Option<&mut MarkCursor>,
) -> MarkKey {
    tree.lookup_ns(ns, id, end, iter)
        .unwrap_or(MarkKey::INVALID)
}

fn tree_get_alt(tree: &mut MarkTree, mark: MarkKey, iter: Option<&mut MarkCursor>) -> MarkKey {
    tree.other_half(mark, iter)
}

fn tree_get_altpos(tree: &mut MarkTree, mark: MarkKey, iter: Option<&mut MarkCursor>) -> MarkPos {
    tree.other_pos(mark, iter)
}

fn tree_move(tree: &mut MarkTree, iter: &mut MarkCursor, row: c_int, col: c_int) {
    tree.move_to(iter, MarkPos::new(row, col))
}

fn tree_revise_meta(tree: &mut MarkTree, iter: &MarkCursor, old_key: MarkKey) {
    tree.recount(iter, old_key)
}

fn tree_clear(tree: &mut MarkTree) {
    tree.clear()
}

fn tree_splice(
    tree: &mut MarkTree,
    start: MarkPos,
    old_row: c_int,
    old_col: c_int,
    new_row: c_int,
    new_col: c_int,
) -> bool {
    tree.splice(
        start,
        MarkPos::new(old_row, old_col),
        MarkPos::new(new_row, new_col),
    )
}

fn tree_move_region(
    tree: &mut MarkTree,
    start: MarkPos,
    extent_row: c_int,
    extent_col: ColNr,
    new_row: c_int,
    new_col: ColNr,
) {
    tree.move_region(
        start,
        MarkPos::new(extent_row, extent_col.get()),
        MarkPos::new(new_row, new_col.get()),
    )
}

fn itr_get(tree: &mut MarkTree, row: int32_t, col: c_int, iter: &mut MarkCursor) -> bool {
    tree.seek(iter, MarkPos::new(row, col))
}

fn itr_get_ext(tree: &mut MarkTree, p: MarkPos, iter: &mut MarkCursor) -> bool {
    tree.seek(iter, p)
}

fn itr_get_overlap(tree: &mut MarkTree, row: c_int, col: c_int, iter: &mut MarkCursor) -> bool {
    tree.seek_overlap(iter, MarkPos::new(row, col))
}

/// One more range covering the position [`itr_get_overlap`] was given.
fn itr_step_overlap(tree: &mut MarkTree, iter: &mut MarkCursor) -> Option<MarkPair> {
    tree.next_overlap(iter)
}

/// The key the iterator is on, or `MarkKey::INVALID` (row -1) past the end.
fn itr_current(tree: &MarkTree, iter: &MarkCursor) -> MarkKey {
    tree.key(iter).unwrap_or(MarkKey::INVALID)
}

fn itr_next(tree: &mut MarkTree, iter: &mut MarkCursor) -> bool {
    tree.next(iter)
}

// ---------------------------------------------------------------------------
// The other calls out of the family
//
// Every one of these wants a live buffer, which is [`Buf`]'s promise, so
// these wrappers are safe too.

fn decor_remove(
    buffer: Buf,
    row1: c_int,
    row2: c_int,
    col1: c_int,
    decor: DecorInline,
    free: bool,
) {
    buf_decor_remove(buffer, row1, row2, col1, decor, free)
}

fn put_decor(buffer: Buf, decor: DecorInline, row: c_int, row2: c_int) {
    buf_put_decor(buffer, decor, row, row2)
}

fn redraw_decor(buffer: Buf, row1: c_int, row2: c_int, col1: c_int, decor: DecorInline) {
    decor_redraw(buffer, row1, row2, col1, decor)
}

fn free_decor(decor: DecorInline) {
    decor_free(decor)
}

fn type_flags(decor: DecorInline) -> ExtmarkType {
    decor_type_flags(decor)
}

fn invalidate_decor_state(buffer: Buf) {
    buffer.invalidate_decor_state()
}

fn signcols_count_range(buffer: Buf, row1: c_int, row2: c_int, add: c_int, half: SignCountHalf) {
    buf_signcols_count_range(buffer, row1, row2, add, half)
}

/// The highest extmark id handed out in namespace `key`, registering the
/// namespace at 0 if it was not there -- upstream's `map_put_ref` followed by
/// a read of the slot.
fn ns_counter(map: &mut ExtmarkNs, key: uint32_t) -> uint32_t {
    *map.entry(key).or_insert(0)
}

/// Store `value` as namespace `key`'s highest id.
fn ns_set_counter(map: &mut ExtmarkNs, key: uint32_t, value: uint32_t) {
    map.insert(key, value);
}

/// Whether the buffer holds, or has held, an extmark in namespace `key`.
fn ns_has(map: &ExtmarkNs, key: uint32_t) -> bool {
    map.contains_key(&key)
}

/// `map_del(uint32_t, uint32_t)`.
fn ns_del(map: &mut ExtmarkNs, key: uint32_t) {
    map.remove(&key);
}

/// Forget every namespace. The table is a `Buffer` field, so it keeps its
/// allocation -- which is what upstream's `map_destroy` plus the `MAP_INIT`
/// it always wrote over it amounted to.
fn ns_destroy(map: &mut ExtmarkNs) {
    map.clear();
}

/// `ml_find_line_or_offset(buf, lnum, NULL, true)`: the byte offset of a
/// line, counted with the file format's line endings ignored. Upstream's -1
/// for an offset it cannot answer goes into the splice arithmetic as it did
/// there.
fn line_offset(buffer: Buf, lnum: LineNr) -> c_int {
    buffer.find_line_or_offset(lnum, None, true).unwrap_or(-1)
}

/// The undo change that what happens to `buffer` is recorded against, made if need
/// be (`u_force_change`). `None` when the change is not undoable.
fn undo_header(buffer: Buf) -> Option<Link> {
    u_force_change(buffer)
}

/// Record the raw mark `mark`'s positions in the open undo block, for
/// [`extmark_apply_undo`] to replay. A row of -1 skips that direction.
fn push_savepos(buffer: Buf, mark: uint64_t, undo: (c_int, ColNr), redo: (c_int, ColNr)) {
    let Some(link) = undo_header(buffer) else {
        return;
    };
    buffer.with_undo_marks(link, |list| {
        list.push(ExtmarkUndoObject::SavePos(ExtmarkSavePos {
            mark,
            undo_row: undo.0,
            undo_col: undo.1,
            redo_row: redo.0,
            redo_col: redo.1,
            invalidated: false,
        }));
    });
}

impl Buf {
    /// The extmark list of the change `link` names in `self`, handed to `f`.
    /// The borrow is the closure's: the list is looked up through the buffer
    /// each time.
    fn with_undo_marks<R>(
        self,
        link: Link,
        f: impl FnOnce(&mut Vec<ExtmarkUndoObject>) -> R,
    ) -> Option<R> {
        let mut undo = self.undo_mut();
        let change = undo.change_mut(link);
        let answer = change.map(|change| f(&mut change.data.extmarks));
        drop(undo);
        answer
    }
}

/// `CURBUF_SPLICE_PENDING`: a `:global` or similar is batching its own
/// splices and [`extmark_adjust`] must stay out of the way.
fn splice_pending() -> bool {
    CURBUF_SPLICE_PENDING.get() != 0
}

/// One (row, col, byte) triple of a splice -- its start, the extent removed
/// or the extent inserted, in the order `buf_updates_send_splice` takes them.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Extent {
    pub row: c_int,
    pub col: ColNr,
    pub byte: BCount,
}

/// `buf_updates_send_splice`: the `on_bytes` half of every change.
fn send_splice(buffer: Buf, start: Extent, old: Extent, new: Extent) {
    buf_updates_send_splice(
        buffer, start.row, start.col, start.byte, old.row, old.col, old.byte, new.row, new.col,
        new.byte,
    );
}

/// The `ExtmarkSplice` of the list's last entry, if it has one and it is a
/// splice -- `&kv_A(v, kv_size(v) - 1).data.splice`, guarded as upstream
/// guards it.
fn last_splice(list: &mut [ExtmarkUndoObject]) -> Option<&mut ExtmarkSplice> {
    match list.last_mut()? {
        ExtmarkUndoObject::Splice(splice) => Some(splice),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// The `splice` stage's entry points
//
// Their bodies are in [`splice`], which forbids `unsafe` -- so the one line
// each that turns the caller's `Buffer *` into a [`Buf`] lives here, in the
// file already spending the row.

/// Adjust extmark rows for inserted or deleted rows; columns stay fixed.
pub fn extmark_adjust(
    buffer: Buf,
    line1: LineNr,
    line2: LineNr,
    amount: i32,
    amount_after: i32,
    undo: ExtmarkOp,
) {
    splice::adjust(buffer, line1, line2, amount, amount_after, undo);
}

/// Adjust extmarks after a text edit, and emit the `on_bytes` event
/// (`:h api-buffer-updates`).
///
/// `old_col` and `new_col` encode an offset from `start_col` when the
/// matching row extent is 0, and the end column of the region otherwise.
pub fn extmark_splice(
    buffer: Buf,
    start_row: c_int,
    start_col: ColNr,
    old_row: c_int,
    old_col: ColNr,
    old_byte: BCount,
    new_row: c_int,
    new_col: ColNr,
    new_byte: BCount,
    undo: ExtmarkOp,
) {
    let old = Extent {
        row: old_row,
        col: old_col,
        byte: old_byte,
    };
    let new = Extent {
        row: new_row,
        col: new_col,
        byte: new_byte,
    };
    splice::splice(buffer, start_row, start_col, old, new, undo);
}

/// [`extmark_splice`] on line `lnum`, recorded for undo.
pub(crate) fn splice_at(buffer: Buf, lnum: LineNr, col: ColNr, old: Extent, new: Extent) {
    splice::splice(buffer, lnum.get() - 1, col, old, new, EXTMARK_UNDO);
}

/// The single-line shorthand: the column delta is both the column count and
/// the byte count.
pub fn extmark_splice_cols(
    buffer: Buf,
    start_row: c_int,
    start_col: ColNr,
    old_col: ColNr,
    new_col: ColNr,
    undo: ExtmarkOp,
) {
    let old = Extent {
        row: 0,
        col: old_col,
        byte: old_col.get() as isize,
    };
    let new = Extent {
        row: 0,
        col: new_col,
        byte: new_col.get() as isize,
    };
    splice::splice(buffer, start_row, start_col, old, new, undo);
}

/// Text removed from one place and inserted at another, as `:move` does it.
pub fn extmark_move_region(
    buffer: Buf,
    start_row: c_int,
    start_col: ColNr,
    start_byte: BCount,
    extent_row: c_int,
    extent_col: ColNr,
    extent_byte: BCount,
    new_row: c_int,
    new_col: ColNr,
    new_byte: BCount,
    undo: ExtmarkOp,
) {
    let start = Extent {
        row: start_row,
        col: start_col,
        byte: start_byte,
    };
    let extent = Extent {
        row: extent_row,
        col: extent_col,
        byte: extent_byte,
    };
    let new = Extent {
        row: new_row,
        col: new_col,
        byte: new_byte,
    };
    splice::move_region(buffer, start, extent, new, undo);
}

#[derive(Clone, Debug)]
pub struct ExtmarkMove {
    pub start_row: ::core::ffi::c_int,
    pub start_col: ::core::ffi::c_int,
    pub extent_row: ::core::ffi::c_int,
    pub extent_col: ::core::ffi::c_int,
    pub new_row: ::core::ffi::c_int,
    pub new_col: ::core::ffi::c_int,
    pub start_byte: BCount,
    pub extent_byte: BCount,
    pub new_byte: BCount,
}
pub type ExtmarkOp = ::core::ffi::c_uint;
#[derive(Copy, Clone, Debug)]
pub struct ExtmarkSavePos {
    pub mark: uint64_t,
    /// Where undo puts the mark back; a row of -1 leaves it where replaying
    /// the surrounding splices puts it.
    pub undo_row: ::core::ffi::c_int,
    pub undo_col: ColNr,
    /// Where redo puts it: an explicit `extmark_set()` inside the change,
    /// which the splices alone cannot reproduce. A row of -1: nothing to
    /// redo.
    pub redo_row: ::core::ffi::c_int,
    pub redo_col: ColNr,
    pub invalidated: bool,
}
#[derive(Clone, Debug)]
pub struct ExtmarkSplice {
    pub start_row: ::core::ffi::c_int,
    pub start_col: ColNr,
    pub old_row: ::core::ffi::c_int,
    pub old_col: ColNr,
    pub new_row: ::core::ffi::c_int,
    pub new_col: ColNr,
    pub start_byte: BCount,
    pub old_byte: BCount,
    pub new_byte: BCount,
}
pub type ExtmarkType = u16;
/// `nvim_buf_get_extmarks`' type filter bits, as a decoration's
/// `type_flags` holds them.
pub const EXTMARK_NONE: ExtmarkType = 1;
pub(crate) const EXTMARK_SIGN: ExtmarkType = 2;
pub(crate) const EXTMARK_VIRT_TEXT: ExtmarkType = 8;
pub(crate) const EXTMARK_VIRT_LINES: ExtmarkType = 16;
pub(crate) const EXTMARK_HIGHLIGHT: ExtmarkType = 32;
pub type UndoObjectType = ::core::ffi::c_uint;
pub type BCount = ptrdiff_t;
/// One recorded extmark operation, as a buffer's undo list holds it.
///
/// Upstream is a `type` tag beside an untagged union. The tag's numbers are
/// what the undo *file* writes, so they stay reachable as
/// [`ExtmarkUndoObject::wire_type`]; nothing else needs them.
#[derive(Clone, Debug)]
pub enum ExtmarkUndoObject {
    /// A text change: every operation that moves marks except `:move`.
    Splice(ExtmarkSplice),
    /// A `:move`.
    Move(ExtmarkMove),
    /// Where one mark was before the change deleted it outright. Not
    /// written to an undo file: it names marks of a live buffer.
    SavePos(ExtmarkSavePos),
}

impl ExtmarkUndoObject {
    /// The number the undo file writes for this kind of record --
    /// upstream's `EXTMARK_SPLICE`, `EXTMARK_MOVE` and `EXTMARK_SAVE_POS`.
    /// These are a file format, so they are literals here rather than a
    /// name that could be renumbered.
    pub fn wire_type(&self) -> UndoObjectType {
        match self {
            ExtmarkUndoObject::Splice(_) => 0,
            ExtmarkUndoObject::Move(_) => 1,
            ExtmarkUndoObject::SavePos(_) => 3,
        }
    }
}
