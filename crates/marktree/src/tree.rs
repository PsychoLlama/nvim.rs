//! The tree itself, its cursor, and the operations that change it: put,
//! delete, move, lookup.

use crate::prelude::*;

/// Insert `key`, and — where `end_row` is non-negative — the end key that makes
/// it a range.
pub(crate) fn marktree_put<P: Payload>(
    tree: &mut MarkTree<P>,
    mut key: Key<P>,
    end_row: i32,
    end_col: i32,
    end_right: bool,
) {
    assert!(
        key.flags
            .without(Flags::TAGS | Flags::RIGHT_GRAVITY)
            .is_empty(),
        "key.flags names only externally settable bits"
    );
    if end_row >= 0 {
        key.flags |= Flags::PAIRED;
    }
    marktree_put_key(tree, key);
    if end_row < 0 {
        return;
    }

    let mut end_key = key;
    end_key.flags =
        key.flags.without(Flags::RIGHT_GRAVITY) | Flags::END | Flags::RIGHT_GRAVITY.when(end_right);
    end_key.pos = Pos {
        row: end_row,
        col: end_col,
    };
    marktree_put_key(tree, end_key);

    let mut iter = Cursor::default();
    let mut end_iter = Cursor::default();
    marktree_lookup(tree, mt_lookup_key(key), Some(&mut iter));
    marktree_lookup(tree, mt_lookup_key(end_key), Some(&mut end_iter));
    marktree_intersect_pair(tree, mt_lookup_key(key), &mut iter, &end_iter, false);
}

/// Insert one already-built key, splitting a full node on the way down.
///
/// Upstream allocated the first root at the internal node's size even though it
/// starts at level zero; here a level-zero node is a leaf, and the tree's
/// first internal node is the root a split creates above it.
pub(crate) fn marktree_put_key<P: Payload>(tree: &mut MarkTree<P>, mut k: Key<P>) {
    k.flags |= Flags::REAL; // let's be real.
    let mut r = match tree.root {
        Some(root) => root,
        None => {
            let root = tree.alloc_node(0);
            tree.root = Some(root);
            root
        }
    };
    if tree[r].key_count() == MAX_KEYS {
        // The root is full: grow the tree by one level and split into the new
        // root, which is where every level the tree ever gains comes from.
        let s = tree.alloc_node(tree[r].level() + 1);
        tree.root = Some(s);
        let meta_root = tree.meta_root;
        let top = &mut tree[s];
        top.set_key_count(0);
        top.set_child(0, r);
        *top.child_meta_mut(0) = meta_root;
        tree[r].set_parent(Some(s));
        tree[r].set_parent_index(0);
        split_node(tree, s, 0, k);
        r = s;
    }

    let meta_inc = meta_describe_key(k);
    marktree_putp_aux(tree, r, k, &meta_inc);
    meta_add(&mut tree.meta_root, &meta_inc);
    tree.n_keys = tree.n_keys.wrapping_add(1);
}

/// Which iterator index the repair walk is currently adjusting.
///
/// The C holds an `int *` that alternates between `&itr->i` and
/// `&itr->s[rlvl].i`, and compares it *by address* to decide whether the node
/// it just merged is the one the iterator stands on. Naming the two cases says
/// the same thing without the pointer.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum Lasti {
    /// The key index within the node the iterator is on.
    Cur,
    /// The descent index the iterator took at this level.
    Level(usize),
}

impl Lasti {
    fn bump(self, iter: &mut Cursor, by: i32) {
        match self {
            Lasti::Cur => iter.index += by,
            Lasti::Level(depth) => iter.path[depth].index += by,
        }
    }
}

/// Delete the mark the iterator names, and answer the id of the other half of
/// its pair (zero for an unpaired mark).
///
/// The protocol, which is why this is as long as it is:
///
/// 1. The caller hands us a valid iterator.
/// 2. If it names a key in an internal node, step one place left or right to
///    reach a leaf key — the *auxiliary* key.
/// 3. Delete that leaf key. The leaf may now be undersized.
/// 4. If step 2 happened, write the auxiliary key over the one the caller
///    actually wanted gone, rebasing its position.
/// 5. Repair upward from the leaf: if the node is big enough, stop; else steal
///    from the left sibling, else from the right; else merge with a sibling,
///    which may leave the parent undersized, so repeat for the parent.
/// 6. If step 5 reached the root and left it with no keys, drop it and promote
///    its only child.
///
/// The iterator stays valid and points at the key *after* the deleted one.
///
/// `rev` says the caller intends to keep iterating backwards and deleting keys
/// before this one. Iterating forward is the recommended strategy and passes
/// false.
pub(crate) fn marktree_del_itr<P: Payload>(
    tree: &mut MarkTree<P>,
    iter: &mut Cursor,
    rev: bool,
) -> u64 {
    let cur = iter.node.expect("a positioned iterator");
    let curi = as_index(iter.index);
    let raw = tree[cur].key(curi);
    let id = mt_lookup_key(raw);

    // 1. Orphan the other half of the pair.
    let other = orphan_other_half(tree, iter, raw, id);

    // 2. An internal key cannot be removed in place; steal the previous key,
    //    which is in a leaf, and put it here instead.
    let internal = !tree[cur].is_leaf();
    if internal {
        if rev {
            ::std::process::abort();
        }
        marktree_itr_prev(tree, iter);
    }

    // 3. Delete the leaf key.
    let x = iter.node.expect("a leaf key before an internal one");
    debug_assert!(tree[x].is_leaf(), "x->level == 0");
    let intkey = tree[x].key(as_index(iter.index));
    let leaf_meta = meta_describe_key(intkey);
    let hole = as_index(iter.index);
    let leaf = &mut tree[x];
    if leaf.key_count() > hole + 1 {
        leaf.copy_keys_within(hole + 1..leaf.key_count(), hole);
    }
    leaf.set_key_count(leaf.key_count() - 1);
    tree.n_keys = tree.n_keys.wrapping_sub(1);
    tree.id2node.remove(&id);

    // 4. Write the stolen key over the one the caller wanted gone.
    let meta_inc = if internal {
        replace_internal_key(tree, iter, cur, curi, x, intkey, &leaf_meta)
    } else {
        leaf_meta
    };

    let mut lnode = cur;
    while let Some(p) = tree[lnode].parent() {
        let at = tree[lnode].parent_index();
        meta_sub(tree[p].child_meta_mut(at), &meta_inc);
        lnode = p;
    }
    for (&total, &inc) in tree.meta_root.as_slice().iter().zip(meta_inc.as_slice()) {
        debug_assert!(total >= inc, "b->meta_root[m] >= meta_inc[m]");
    }
    meta_sub(&mut tree.meta_root, &meta_inc);

    // 5. Repair upward from the leaf.
    let iter_dirty = repair_upward(tree, iter, x);

    // 6. The root may have run out of keys.
    drop_empty_root(tree, iter);

    if iter.is_positioned() && iter_dirty {
        marktree_itr_fix_pos(tree, iter);
    }

    // BONUS STEP: leave the iterator on the key after the deleted one.
    if internal {
        // Tricky: we stand at the hole in the previous leaf, and the internal
        // key is now the one we stole, so skip that one as well.
        marktree_itr_next(tree, iter);
        marktree_itr_next(tree, iter);
    } else if let Some(node) = iter.node
        && as_index(iter.index) >= tree[node].key_count()
    {
        // We deleted the last key of a leaf node; go to the internal key
        // after it.
        debug_assert!(tree[node].is_leaf(), "itr->x->level == 0");
        marktree_itr_next(tree, iter);
    }

    other
}

/// Step 1 of [`marktree_del_itr`]: orphan the other half of `raw`'s pair, and
/// retract the records of what the range covered. NB: the retraction must
/// name exactly the pair the records were made for. Answers the other half's
/// id: zero for an unpaired mark, or one already orphaned.
fn orphan_other_half<P: Payload>(
    tree: &mut MarkTree<P>,
    iter: &Cursor,
    raw: Key<P>,
    id: u64,
) -> u64 {
    if !mt_paired(raw) || raw.flags.has(Flags::ORPHANED) {
        return 0;
    }
    let other = mt_lookup_key_side(raw, !mt_end(raw));
    let mut other_iter = Cursor::default();
    marktree_lookup(tree, other, Some(&mut other_iter));
    tree.key_mut(&other_iter).flags |= Flags::ORPHANED;
    if mt_start(raw) {
        let mut this_iter = iter.clone(); // a copy: the walk moves the one it is handed
        marktree_intersect_pair(tree, id, &mut this_iter, &other_iter, true);
    } else {
        marktree_intersect_pair(tree, other, &mut other_iter, iter, true);
    }
    other
}

/// Step 4 of [`marktree_del_itr`]: write `intkey`, the key just deleted from
/// leaf `x`, over key `curi` of internal node `cur` (the one the caller
/// wanted gone), rebasing it onto every node between the two, and repair the
/// covering records the move disturbed. Takes `meta_inc` (the leaf key's
/// counts) off every node on the way up; answers the counts of the key that
/// leaves the tree. The iterator ends on the hole in the leaf.
fn replace_internal_key<P: Payload>(
    tree: &mut MarkTree<P>,
    iter: &mut Cursor,
    cur: NodeId,
    curi: usize,
    x: NodeId,
    mut intkey: Key<P>,
    meta_inc: &P::Counts,
) -> P::Counts {
    let mut depth = iter.depth - 1;
    let mut lnode = x;
    let mut start_id = 0;
    let mut did_bubble = false;
    if mt_end(intkey) {
        start_id = mt_lookup_key_side(intkey, false);
    }
    loop {
        if depth < 0 {
            ::std::process::abort();
        }
        let p = tree[lnode]
            .parent()
            .expect("a node below `cur` has a parent");
        let i = as_index(iter.path[as_index(depth)].index);
        debug_assert!(tree[p].child(i) == lnode, "p->ptr[i] == lnode");
        if i > 0 {
            unrelative(tree[p].key(i - 1).pos, &mut intkey.pos);
        }
        if p != cur && start_id != 0 && tree[tree[p].child(0)].intersection().contains(start_id) {
            // After the first time round, this also undoes the addition the
            // previous round made just below.
            let last = usize::from(lnode != x);
            // One less than the children, because `ptr[n]` is the last.
            for k in 0..tree[p].key_count() + last {
                let child = tree[p].child(k);
                unintersect_node(tree, child, start_id, true);
            }
            intersect_node(tree, p, start_id);
            did_bubble = true;
        }
        let at = tree[lnode].parent_index();
        meta_sub(tree[p].child_meta_mut(at), meta_inc);
        lnode = p;
        depth -= 1;
        if lnode == cur {
            break;
        }
    }

    let mut deleted = tree[cur].key(curi);
    let deleted_meta = meta_describe_key(deleted);
    tree[cur].set_key(curi, intkey);
    tree.refkey(cur, curi);
    // Where we bubbled `start_id` up to a parent, its record is already
    // there; otherwise the leaf may need one of its own.
    if mt_end(tree[cur].key(curi)) && !did_bubble {
        let pi = tree.pseudo_index(x, 0); // note: sloppy pseudo-index
        let pi_start = pseudo_index_for_id(tree, start_id, true);
        if pi_start > 0 && pi_start < pi {
            intersect_node(tree, x, start_id);
        }
    }

    // The subtree that hung off the replaced key is now based on a
    // different key, so rebase its leftmost spine onto the difference.
    relative(intkey.pos, &mut deleted.pos);
    if deleted.pos.row != 0 || deleted.pos.col != 0 {
        let mut y = Some(tree[cur].child(curi + 1));
        while let Some(node) = y {
            let node = &mut tree[node];
            for k in 0..node.key_count() {
                unrelative(deleted.pos, &mut node.key_mut(k).pos);
            }
            y = if node.is_leaf() {
                None
            } else {
                Some(node.child(0))
            };
        }
    }
    iter.index -= 1;
    deleted_meta
}

/// Step 5 of [`marktree_del_itr`]: repair upward from leaf `x`. If the node is
/// big enough, stop; else steal from the left sibling, else from the right;
/// else merge with a sibling, which may leave the parent undersized, so repeat
/// for the parent. Answers whether the iterator's position needs fixing.
fn repair_upward<P: Payload>(tree: &mut MarkTree<P>, iter: &mut Cursor, mut x: NodeId) -> bool {
    let mut iter_dirty = false;
    let mut rdepth = iter.depth - 1;
    let mut lasti = Lasti::Cur;
    let mut ppos = iter.pos;
    let min_keys = MT_BRANCH_FACTOR as usize - 1;
    while Some(x) != tree.root {
        debug_assert!(rdepth >= 0, "rlvl >= 0");
        let p = tree[x]
            .parent()
            .expect("a node below the root has a parent");
        if tree[x].key_count() >= min_keys {
            // This node is fine, so the rest of the tree is.
            break;
        }
        let pi = iter.path[as_index(rdepth)].index;
        debug_assert!(tree[p].child(as_index(pi)) == x, "p->ptr[pi] == x");
        if pi > 0 {
            ppos.row -= tree[p].key(as_index(pi) - 1).pos.row;
            ppos.col = iter.path[as_index(rdepth)].old_col;
        }
        // `ppos` is now the position of `p`.

        if pi > 0 && tree[tree[p].child(as_index(pi) - 1)].key_count() > min_keys {
            lasti.bump(iter, 1);
            iter_dirty = true;
            // Steal one key from the left neighbour.
            pivot_right(tree, ppos, p, as_index(pi) - 1);
            break;
        } else if pi < count_as_int(tree[p].key_count())
            && tree[tree[p].child(as_index(pi) + 1)].key_count() > min_keys
        {
            // Steal one key from the right neighbour.
            pivot_left(tree, ppos, p, as_index(pi));
            break;
        } else if pi > 0 {
            assert!(
                tree[tree[p].child(as_index(pi) - 1)].key_count() == min_keys,
                "p->ptr[pi - 1]->n == T - 1"
            );
            // Merge with the left neighbour.
            lasti.bump(iter, MT_BRANCH_FACTOR.cast_signed());
            x = merge_node(tree, p, as_index(pi) - 1);
            if lasti == Lasti::Cur {
                // TRICKY: we merged the node the iterator was on.
                iter.node = Some(x);
            }
            iter.path[as_index(rdepth)].index -= 1;
            iter_dirty = true;
        } else {
            assert!(
                pi < count_as_int(tree[p].key_count())
                    && tree[tree[p].child(as_index(pi) + 1)].key_count() == min_keys,
                "pi < p->n && p->ptr[pi + 1]->n == T - 1"
            );
            // No iterator adjustment is needed.
            merge_node(tree, p, as_index(pi));
        }
        lasti = Lasti::Level(as_index(rdepth));
        rdepth -= 1;
        x = p;
    }
    iter_dirty
}

/// Step 6 of [`marktree_del_itr`]: when the root has run out of keys, drop it
/// and promote its only child.
fn drop_empty_root<P: Payload>(tree: &mut MarkTree<P>, iter: &mut Cursor) {
    let root = tree
        .root
        .expect("a tree that held the deleted key has a root");
    if tree[root].key_count() == 0 {
        if iter.depth > 0 {
            iter.path.copy_within(1..as_index(iter.depth), 0);
            iter.depth -= 1;
        }
        if !tree[root].is_leaf() {
            let promoted = tree[root].child(0);
            debug_assert!(
                tree.meta_root == *tree[root].child_meta(0),
                "b->meta_root[m] == oldroot->meta[0][m]"
            );
            tree.root = Some(promoted);
            tree[promoted].set_parent(None);
            // The old root is detached from the tree now.
            tree.free_node(root);
        } else {
            // No items left; nothing for the iterator to point at. Not strictly
            // needed — deleting the right-most mark would be handled anyway.
            iter.node = None;
        }
    }
}

/// Re-count the meta kinds of the key under the iterator, up to the root, after
/// a consumer edited its flags in place.
pub(crate) fn marktree_revise_meta<P: Payload>(
    tree: &mut MarkTree<P>,
    iter: &Cursor,
    old_key: Key<P>,
) {
    let x = iter.node.expect("a positioned iterator");
    let meta_old = meta_describe_key(old_key);
    let meta_new = meta_describe_key(tree[x].key(as_index(iter.index)));
    if meta_new == meta_old {
        return;
    }

    let mut lnode = x;
    while let Some(p) = tree[lnode].parent() {
        let at = tree[lnode].parent_index();
        meta_apply_delta(tree[p].child_meta_mut(at), &meta_new, &meta_old);
        lnode = p;
    }
    meta_apply_delta(&mut tree.meta_root, &meta_new, &meta_old);
}

/// Drop every mark and every node, leaving the tree as it was born.
///
/// An iterator taken out of the tree before is stale afterwards: stepping it
/// panics on its node id.
pub(crate) fn marktree_clear<P: Payload>(tree: &mut MarkTree<P>) {
    tree.root = None;
    tree.free_all_nodes();

    // Upstream's `map_destroy(uint64_t, b->id2node)`. The table keeps its
    // allocation, which is what a cleared tree wants: it is about to be
    // filled again, or it is a buffer's field on its way out.
    tree.id2node.clear();

    tree.n_keys = 0;
    tree.meta_root = P::Counts::ZERO;
    debug_assert!(tree.node_count() == 0, "b->n_nodes == 0");
}

/// Try to move `key` to `newpos` without it leaving the leaf `x` it sits in.
///
/// Answers false when the new position is outside the span `x` covers, which is
/// when the caller has to delete and re-insert the mark instead. Nothing is
/// written in that case.
fn move_within_leaf<P: Payload>(
    tree: &mut MarkTree<P>,
    x: NodeId,
    iter: &Cursor,
    mut key: Key<P>,
    mut newpos: Pos,
) -> bool {
    let leaf = &mut tree[x];
    if leaf.parent().is_some() {
        // Strictly *after* the key before `x` — not optimal when `x` is the
        // very first leaf of the entire tree, but that is fine.
        if !pos_less(iter.pos, newpos) {
            return false;
        }
        relative(iter.pos, &mut newpos);
        // Strictly before the end of `x`. (This could be made sharper by
        // finding the internal key just after `x`, but meh.)
        if !pos_less(newpos, leaf.key(leaf.key_count() - 1).pos) {
            return false;
        }
    }
    // Otherwise the tree is one node, so `newpos` is already relative to
    // `iter.pos`.
    if key.pos.row == newpos.row && key.pos.col == newpos.col {
        return true;
    }
    key.pos = newpos;

    // Tricky: movement could be minimised better in either direction.
    let (mut new_i, matched) = find_key(leaf.keys(), key);
    if !matched {
        new_i += 1;
    }
    let (i, new_i) = (as_index(iter.index), as_index(new_i));
    if new_i == i {
        leaf.key_mut(i).pos = newpos;
    } else if new_i < i {
        leaf.copy_keys_within(new_i..i, new_i + 1);
        leaf.set_key(new_i, key);
    } else {
        leaf.copy_keys_within(i + 1..new_i, i);
        leaf.set_key(new_i - 1, key);
    }
    true
}

/// Move the mark the iterator names to `(row, col)`.
///
/// The iterator is invalid after the call unless the mark stayed put within its
/// own leaf.
pub(crate) fn marktree_move<P: Payload>(
    tree: &mut MarkTree<P>,
    iter: &mut Cursor,
    row: i32,
    col: i32,
) {
    let x = iter.node.expect("a positioned iterator");
    let mut key = tree[x].key(as_index(iter.index));
    let newpos = Pos { row, col };
    if tree[x].is_leaf() && move_within_leaf(tree, x, iter, key, newpos) {
        return;
    }

    let other = marktree_del_itr(tree, iter, false);
    key.pos = newpos;
    marktree_put_key(tree, key);
    if other != 0 {
        marktree_restore_pair(tree, key);
    }
    iter.node = None; // the put may have invalidated it
}

/// The key with this `(ns, id, end)`, or [`Key::INVALID`].
pub(crate) fn marktree_lookup_ns<P: Payload>(
    tree: &MarkTree<P>,
    ns: u32,
    id: u32,
    end: bool,
    iter: Option<&mut Cursor>,
) -> Key<P> {
    marktree_lookup(tree, lookup_id(ns, id, end), iter)
}

/// The key with this lookup handle, or [`Key::INVALID`]. `iter`, where given,
/// is left on the key — or emptied when there is none.
pub(crate) fn marktree_lookup<P: Payload>(
    tree: &MarkTree<P>,
    id: u64,
    iter: Option<&mut Cursor>,
) -> Key<P> {
    let Some(n) = tree.id2node(id) else {
        if let Some(iter) = iter {
            iter.node = None;
        }
        return Key::INVALID;
    };
    let Some(i) = tree[n].keys().iter().position(|&k| mt_lookup_key(k) == id) else {
        // The id map named a node that does not hold the key, so the tree is
        // corrupt and there is nothing sensible to answer.
        ::std::process::abort()
    };
    marktree_itr_set_node(tree, iter, n, count_as_int(i))
}

/// A B-tree of marks; see the [crate] documentation.
///
/// Its nodes live in [`NodeSlab`], addressed by [`NodeId`]: a node names its
/// parent and children by id, and so does an iterator, so nothing outside the
/// slab holds a node's address.
#[derive(Debug)]
pub struct MarkTree<P: Payload> {
    /// The top node, or `None` for a tree that has never held a key or has
    /// been emptied by `marktree_clear`.
    pub(crate) root: Option<NodeId>,
    pub(crate) meta_root: P::Counts,
    pub(crate) n_keys: usize,
    pub(crate) nodes: NodeSlab<P>,
    /// Every key's lookup handle to the node it lives in, so a mark can be
    /// found without a walk. Asked, never iterated.
    pub(crate) id2node: IdMap<u64, NodeId>,
}

impl<P: Payload> MarkTree<P> {
    /// A tree with nothing in it.
    pub const EMPTY: MarkTree<P> = MarkTree {
        root: None,
        meta_root: P::Counts::ZERO,
        n_keys: 0,
        nodes: NodeSlab::new(),
        id2node: id_map(),
    };
}

impl<P: Payload> Default for MarkTree<P> {
    fn default() -> Self {
        MarkTree::EMPTY
    }
}
/// A cursor into a [`MarkTree`].
///
/// `Copy`, and deliberately: forking an iterator to look ahead is what the
/// marktree code does with it. It names its node by [`NodeId`] and the path
/// down to it by child index, so it holds nothing a tree change can leave
/// dangling: a stale iterator reads a wrong key, never freed memory.
#[derive(Clone, Default, Debug)]
pub struct Cursor {
    /// The absolute position the keys of `node` are relative to.
    pub(crate) pos: Pos,
    /// How far below the root `node` is.
    pub(crate) depth: i32,
    /// The node the iterator stands in, or `None` once a walk has run off the
    /// end (or before one has started).
    pub(crate) node: Option<NodeId>,
    /// The key within `node`.
    pub(crate) index: i32,
    /// The child index taken at each level above `node`.
    pub(crate) path: [PathStep; 20],
    pub(crate) intersect_idx: usize,
    pub(crate) intersect_pos: Pos,
    pub(crate) intersect_pos_x: Pos,
}

impl Cursor {
    /// An iterator positioned nowhere — what a walk starts from.
    pub const EMPTY: Cursor = Cursor {
        pos: Pos { row: 0, col: 0 },
        depth: 0,
        node: None,
        index: 0,
        path: [PathStep {
            old_col: 0,
            index: 0,
        }; 20],
        intersect_idx: 0,
        intersect_pos: Pos { row: 0, col: 0 },
        intersect_pos_x: Pos { row: 0, col: 0 },
    };

    /// Whether the iterator names a key at all.
    pub fn is_positioned(&self) -> bool {
        self.node.is_some()
    }
}

/// One level of a [`Cursor`]'s path: which child it descended into, and
/// the column its position had before it did.
#[derive(Copy, Clone, Default, Debug)]
pub(crate) struct PathStep {
    pub(crate) old_col: i32,
    pub(crate) index: i32,
}
