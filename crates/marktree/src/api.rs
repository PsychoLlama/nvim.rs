//! The tree's public face: everything a user does to a [`MarkTree`].
//!
//! A [`Cursor`] is detached — it names a place by node id and holds no
//! borrow — so every walk is a method on the tree that takes the cursor it
//! moves. That is what lets a caller keep a cursor across edits it makes
//! itself (delete under it, re-tag under it) and across calls that hand the
//! tree to someone else.

use crate::prelude::*;

impl Pos {
    pub const fn new(row: i32, col: i32) -> Pos {
        Pos { row, col }
    }
}

impl Cursor {
    /// A cursor positioned nowhere — what a walk starts from.
    pub const fn new() -> Cursor {
        Cursor::EMPTY
    }
}

/// What a sentinel-answering lookup found, as an `Option`.
fn found<P: Payload>(key: Key<P>) -> Option<Key<P>> {
    (key.pos.row >= 0).then_some(key)
}

impl<P: Payload> MarkTree<P> {
    /// A tree with nothing in it.
    pub const fn new() -> MarkTree<P> {
        MarkTree::EMPTY
    }

    /// How many keys the tree holds: one per mark, two per range.
    pub fn len(&self) -> usize {
        self.n_keys
    }

    pub fn is_empty(&self) -> bool {
        self.n_keys == 0
    }

    /// How many marks of each kind the tree holds ([`Payload::KINDS`]).
    pub fn counts(&self) -> &P::Counts {
        &self.meta_root
    }

    // -- marks ---------------------------------------------------------------

    /// Insert a mark.
    ///
    /// # Panics
    ///
    /// If `key.flags` names anything but tags and [`Flags::RIGHT_GRAVITY`].
    pub fn put(&mut self, key: Key<P>) {
        marktree_put(self, key, -1, -1, false);
    }

    /// Insert a range: `key` is its start, and its end goes at `end`.
    ///
    /// # Panics
    ///
    /// As [`put`](Self::put).
    pub fn put_range(&mut self, key: Key<P>, end: Pos, end_right_gravity: bool) {
        debug_assert!(end.row >= 0, "a range ends at a position");
        marktree_put(self, key, end.row, end.col, end_right_gravity);
    }

    /// Delete the key under `cursor`, leaving the cursor on the key after
    /// it, and answer the [`lookup_id`] of the other half of its range —
    /// which stays in the tree, orphaned, until it is deleted too.
    ///
    /// `rev` says the caller is walking backwards, deleting keys before this
    /// one. Walking forwards is the recommended strategy.
    ///
    /// # Panics
    ///
    /// If the cursor is not positioned.
    pub fn delete(&mut self, cursor: &mut Cursor, rev: bool) -> Option<u64> {
        match marktree_del_itr(self, cursor, rev) {
            0 => None,
            other => Some(other),
        }
    }

    /// Drop every mark and every node. A cursor taken before is stale
    /// afterwards: stepping it panics.
    pub fn clear(&mut self) {
        marktree_clear(self);
    }

    /// Move the key under `cursor` to `to`. The cursor is stale afterwards.
    pub fn move_to(&mut self, cursor: &mut Cursor, to: Pos) {
        marktree_move(self, cursor, to.row, to.col);
    }

    /// The key with this [`lookup_id`], leaving `cursor`, where given, on it
    /// (or nowhere, when there is none).
    pub fn lookup(&self, id: u64, cursor: Option<&mut Cursor>) -> Option<Key<P>> {
        found(marktree_lookup(self, id, cursor))
    }

    /// The mark `(ns, id)`, or the end of that range.
    pub fn lookup_ns(
        &self,
        ns: u32,
        id: u32,
        end: bool,
        cursor: Option<&mut Cursor>,
    ) -> Option<Key<P>> {
        found(marktree_lookup_ns(self, ns, id, end, cursor))
    }

    /// The other half of `mark`'s range, or `mark` itself if it is not half
    /// of one. `cursor`, where given, is left on it.
    pub fn other_half(&self, mark: Key<P>, cursor: Option<&mut Cursor>) -> Key<P> {
        marktree_get_alt(self, mark, cursor)
    }

    /// Where [`other_half`](Self::other_half) is.
    pub fn other_pos(&self, mark: Key<P>, cursor: Option<&mut Cursor>) -> Pos {
        marktree_get_altpos(self, mark, cursor)
    }

    // -- text changes --------------------------------------------------------

    /// Apply a text change to every mark: at `start`, text spanning
    /// `old_extent` was replaced by text spanning `new_extent`. Answers
    /// whether any mark moved.
    ///
    /// An extent is a size, not a position: rows, and the columns of its
    /// last row.
    pub fn splice(&mut self, start: Pos, old_extent: Pos, new_extent: Pos) -> bool {
        marktree_splice(
            self,
            start.row,
            start.col,
            old_extent.row,
            old_extent.col,
            new_extent.row,
            new_extent.col,
        )
    }

    /// Move the marks in the region of size `extent` at `start` to `new`,
    /// shifting everything else as moving the text does.
    pub fn move_region(&mut self, start: Pos, extent: Pos, new: Pos) {
        marktree_move_region(
            self, start.row, start.col, extent.row, extent.col, new.row, new.col,
        );
    }

    // -- walking -------------------------------------------------------------

    /// Put `cursor` on the first key at or after `pos`; false if there is
    /// none.
    pub fn seek(&self, cursor: &mut Cursor, pos: Pos) -> bool {
        marktree_itr_get(self, pos.row, pos.col, cursor)
    }

    /// Put `cursor` on the first key of the tree.
    pub fn first(&self, cursor: &mut Cursor) -> bool {
        marktree_itr_first(self, cursor)
    }

    /// Step to the next key; false once the walk runs off the end.
    pub fn next(&self, cursor: &mut Cursor) -> bool {
        marktree_itr_next(self, cursor)
    }

    /// Step to the previous key; false once the walk runs off the start.
    pub fn prev(&self, cursor: &mut Cursor) -> bool {
        marktree_itr_prev(self, cursor)
    }

    /// The key under `cursor`, at its absolute position; `None` once a walk
    /// has run off the end.
    pub fn key(&self, cursor: &Cursor) -> Option<Key<P>> {
        found(marktree_itr_current(self, cursor))
    }

    /// Put `cursor` on the first key at or after `pos` that `filter` wants,
    /// giving up at `stop`.
    ///
    /// A filter holds [`FILTER_SELECT`] for each kind it wants and zero for
    /// the rest; the walk skips every subtree holding none of them.
    pub fn seek_filtered(
        &self,
        cursor: &mut Cursor,
        pos: Pos,
        stop: Pos,
        filter: &P::Counts,
    ) -> bool {
        marktree_itr_get_filter(self, pos.row, pos.col, stop.row, stop.col, filter, cursor)
    }

    /// Step to the next key `filter` wants, giving up at `stop`.
    pub fn next_filtered(&self, cursor: &mut Cursor, stop: Pos, filter: &P::Counts) -> bool {
        marktree_itr_next_filter(self, cursor, stop.row, stop.col, filter)
    }

    /// Leave the subtrees `filter` has nothing in, and answer whether the
    /// cursor still names a node.
    pub fn step_out_filtered(&self, cursor: &mut Cursor, filter: &P::Counts) -> bool {
        marktree_itr_step_out_filter(self, cursor, filter)
    }

    /// Start enumerating the ranges that cover `pos`; follow it with
    /// [`next_overlap`](Self::next_overlap) until that answers `None`.
    ///
    /// To get everything overlapping a *region* rather than a point: run
    /// that loop for the region's start, then keep calling
    /// [`next`](Self::next) until the cursor passes the region's end, taking
    /// the starts (and unpaired marks) and skipping the ends.
    ///
    /// False when no range can cover `pos`. True is not a promise: the first
    /// `next_overlap` may still answer `None`.
    pub fn seek_overlap(&self, cursor: &mut Cursor, pos: Pos) -> bool {
        marktree_itr_get_overlap(self, pos.row, pos.col, cursor)
    }

    /// The next range covering the position
    /// [`seek_overlap`](Self::seek_overlap) was given. `None` once every one
    /// has been handed back, at which point the cursor is an ordinary one
    /// positioned there.
    pub fn next_overlap(&self, cursor: &mut Cursor) -> Option<Pair<P>> {
        let mut pair = Pair {
            start: Key::INVALID,
            end_pos: Pos::new(0, 0),
            end_right_gravity: false,
        };
        marktree_itr_step_overlap(self, cursor, &mut pair).then_some(pair)
    }

    // -- a key's tags and payload, in place ----------------------------------

    /// Set `tags` on the key under `cursor`.
    ///
    /// The counts are **not** revised: a caller changing several things about
    /// a key does so, then calls [`recount`](Self::recount) once with the key
    /// as it was. Until then a filtered walk may visit a subtree for nothing,
    /// or skip one it should not.
    ///
    /// # Panics
    ///
    /// If `tags` names anything but tags, or the cursor is not positioned.
    pub fn set_tags(&mut self, cursor: &Cursor, tags: Flags) {
        assert!(
            tags.without(Flags::TAGS).is_empty(),
            "only a tag changes in place"
        );
        self.key_mut(cursor).flags |= tags;
    }

    /// Clear `tags` on the key under `cursor`. As
    /// [`set_tags`](Self::set_tags).
    pub fn clear_tags(&mut self, cursor: &Cursor, tags: Flags) {
        assert!(
            tags.without(Flags::TAGS).is_empty(),
            "only a tag changes in place"
        );
        self.key_mut(cursor).flags -= tags;
    }

    /// Replace the payload of the key under `cursor`.
    ///
    /// # Panics
    ///
    /// If the cursor is not positioned.
    pub fn set_data(&mut self, cursor: &Cursor, data: P) {
        self.key_mut(cursor).data = data;
    }

    /// Bring the counts up to date with the key under `cursor`, whose tags
    /// were changed in place from what `old` has.
    pub fn recount(&mut self, cursor: &Cursor, old: Key<P>) {
        marktree_revise_meta(self, cursor, old);
    }

    // -- diagnostics ---------------------------------------------------------

    /// Check every invariant of the whole tree, panicking on the first
    /// violation. Most of the checks are debug assertions.
    pub fn check(&self) {
        marktree_check(self);
    }

    /// Rebuild every node's covering-range record from the ranges themselves
    /// and answer whether they came out as they were. Expensive.
    pub fn check_intersections(&mut self) -> bool {
        marktree_check_intersections(self)
    }

    /// The tree as text: nested brackets, one per node — with each key's id
    /// and each node's covering ranges, if `keys` — or, with `dot`, a
    /// Graphviz digraph. `None` for a tree that has no node.
    pub fn inspect(&self, keys: bool, dot: bool) -> Option<String> {
        mt_inspect(self, keys, dot)
    }
}
