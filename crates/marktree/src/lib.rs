//! A B-tree of marks at (row, col) positions that follow text edits.
//!
//! Marks go in with [`MarkTree::put`] and ranges with
//! [`MarkTree::put_range`]; a text change is applied to all of them at once
//! with [`MarkTree::splice`]; everything else — reading, deleting, moving —
//! goes through a [`Cursor`]. Position one with [`MarkTree::seek`], or find a
//! mark by its name with [`MarkTree::lookup_ns`], then read with
//! [`MarkTree::key`] and step with [`MarkTree::next`]. [`MarkTree::delete`]
//! deletes the mark under the cursor and leaves it on the next one.
//!
//! ```
//! use marktree::{Cursor, Flags, Key, MarkTree, Pos};
//!
//! let mut tree: MarkTree<()> = MarkTree::new();
//! tree.put(Key::new(Pos::new(0, 4), 1, 1, Flags::RIGHT_GRAVITY, ()));
//! tree.put_range(Key::new(Pos::new(0, 2), 1, 2, Flags::NONE, ()), Pos::new(1, 0), true);
//!
//! // Two columns typed at the start of the first row push everything on it.
//! tree.splice(Pos::new(0, 0), Pos::new(0, 0), Pos::new(0, 2));
//! assert_eq!(tree.lookup_ns(1, 1, false, None).unwrap().pos, Pos::new(0, 6));
//!
//! // Which ranges cover (0, 5)?
//! let mut cursor = Cursor::new();
//! assert!(tree.seek_overlap(&mut cursor, Pos::new(0, 5)));
//! let range = tree.next_overlap(&mut cursor).unwrap();
//! assert_eq!((range.start.id, range.end_pos), (2, Pos::new(1, 0)));
//! ```
//!
//! # What a mark carries
//!
//! The tree is generic over a [`Payload`]: it stores one with every key and
//! never reads it. Of a key's [`Flags`] it owns six bits; the other ten are
//! **tags**, whose meaning is the payload's. The one thing the tree does with
//! a tag is count it per subtree ([`Payload::KINDS`]), so that a walk wanting
//! one kind of mark ([`MarkTree::seek_filtered`]) skips every subtree that
//! holds none — which is what makes reading a screenful of a buffer cheap
//! when it holds thousands of marks of some other kind.
//!
//! # How it works
//!
//! Three design decisions account for most of the code:
//!
//! * **Positions are relative.** A key's position is stored relative to the key
//!   before it in the same node, and a node's to its parent's. So a change
//!   affecting a whole subtree can be applied to one node instead of to every
//!   mark in it, which is what makes a splice near the top of a large buffer
//!   cheap. Everything that moves a key between nodes has to rebase it.
//! * **Ranges are two keys.** A `(ns, id)` pair with [`Flags::END`] set on
//!   the second. They are ordered like any other key, and the tree keeps them
//!   consistent across splices that would otherwise reverse them.
//! * **Covering ranges are recorded on nodes, not smeared over keys.** A node
//!   carries the ids of the ranges that cover the whole of it. That is what
//!   makes "which ranges cover this position" a walk down the tree.
//!
//! The nodes live in the tree's own slab and name each other by index. A
//! [`Cursor`] names its node the same way and borrows nothing, so one handed
//! alongside the wrong tree, or one a change left stale, reads a wrong key or
//! panics; it never reaches freed memory.
//!
//! A port of Neovim's `marktree.c`, itself a derivative work of kbtree in
//! klib and inspired by the marker tree of the Atom editor.

// Copyright notice for kbtree (included in heavily modified form):
//
// Copyright 1997-1999, 2001, John-Mark Gurney.
//           2008-2009, Attractive Chaos <attractor@live.co.uk>
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions
// are met:
//
// 1. Redistributions of source code must retain the above copyright
//    notice, this list of conditions and the following disclaimer.
// 2. Redistributions in binary form must reproduce the above copyright
//    notice, this list of conditions and the following disclaimer in the
//    documentation and/or other materials provided with the distribution.
//
// THIS SOFTWARE IS PROVIDED BY THE AUTHOR AND CONTRIBUTORS ``AS IS'' AND
// ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
// IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
// ARE DISCLAIMED.  IN NO EVENT SHALL THE AUTHOR OR CONTRIBUTORS BE LIABLE
// FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
// DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS
// OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION)
// HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT
// LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY
// OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF
// SUCH DAMAGE.
//
// Changes done by by the neovim project follow the Apache v2 license available
// at the repo root.
//
// Changes made by the Neovim project, and by this port of it, follow the
// Apache v2 license; see LICENSE.txt at the repo root.

mod api;
mod check;
mod count;
mod hash;
mod inspect;
mod intersect;
mod iter;
mod key;
mod narrow;
mod node;
mod pair;
mod rebalance;
mod splice;
mod tree;

/// Everything the tree's own modules share.
mod prelude {
    pub(crate) use crate::check::*;
    pub(crate) use crate::count::*;
    pub(crate) use crate::hash::{IdMap, id_map};
    pub(crate) use crate::inspect::*;
    pub(crate) use crate::intersect::*;
    pub(crate) use crate::iter::*;
    pub(crate) use crate::key::*;
    pub(crate) use crate::narrow::*;
    pub(crate) use crate::node::*;
    pub(crate) use crate::pair::*;
    pub(crate) use crate::rebalance::*;
    pub(crate) use crate::splice::*;
    pub(crate) use crate::tree::*;
}

pub use count::{Counts, FILTER_SELECT};
pub use key::{BRANCH_FACTOR, Flags, Key, Pair, Payload, Pos, lookup_id};
pub use tree::{Cursor, MarkTree};
