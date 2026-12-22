//! The keyword hash tables.
//!
//! Keywords are not patterns: they live in one of two tables (case sensitive
//! and not) keyed by the keyword text, so a lookup is a hash rather than a
//! scan of every item.

#![forbid(unsafe_code)]

use crate::syntax::IdList;
use crate::syntax::SynFlags;
use crate::syntax::SynGroup;
use core::ffi::c_int;
use hashtab::HashTab;
use hashtab::{SlotEntry, hash_bytes};

/// One `:syntax keyword` definition of one keyword text.
///
/// A text can have several, with different groups or options; they hang off
/// one [`KeyChain`] in the table, newest first.
#[derive(Debug)]
pub(crate) struct KeyEntry {
    /// The group, and the `:syntax include` level it was defined at.
    pub(crate) syn: SynGroup,
    /// `containedin=`: this entry's own copy.
    pub(crate) cont_in_list: IdList,
    /// `nextgroup=`: this entry's own copy.
    pub(crate) next_list: IdList,
    pub(crate) flags: SynFlags,
    /// `cchar=`, or NUL.
    pub(crate) conceal_char: c_int,
}

/// Every entry for one keyword text.
///
/// Upstream chains the entries through `ke_next` from the hash slot, adding
/// each new one at the head; `entries` is that chain oldest first, so a walk
/// from the head is `entries.iter().rev()`.
#[derive(Debug)]
struct KeyChain {
    keyword: Box<[u8]>,
    entries: Vec<KeyEntry>,
}

/// What a slot of a keyword table holds: the index of its [`KeyChain`].
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
struct ChainId(u32);

impl SlotEntry for ChainId {
    const EMPTY: Self = ChainId(u32::MAX);

    fn is_empty(self) -> bool {
        self == Self::EMPTY
    }

    fn is_removed(self) -> bool {
        self == Self::removed()
    }

    fn removed() -> Self {
        ChainId(u32::MAX - 1)
    }
}

/// One of a syntax block's two keyword tables (case sensitive, and folded).
///
/// The slots are a [`HashTab`] because its slot order is what `:syntax list`
/// shows: the hash, probe sequence and resize points are upstream's, so each
/// keyword lands in the slot it did there. What the slots hold is an index
/// into `chains`, which owns the text and the entries; a chain that empties
/// goes on the free list and its slot becomes a tombstone, as upstream's
/// `hash_remove` left one.
#[derive(Debug)]
pub(crate) struct KeywordTable {
    slots: HashTab<ChainId>,
    chains: Vec<KeyChain>,
    /// Indexes into `chains` whose chain was removed, for reuse.
    free: Vec<u32>,
}

impl KeywordTable {
    /// An empty table, which allocates nothing until the first keyword.
    pub(crate) const fn new() -> Self {
        KeywordTable {
            slots: HashTab::new(),
            chains: Vec::new(),
            free: Vec::new(),
        }
    }

    /// Whether the table holds no keyword at all.
    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.slots.ht_used == 0
    }

    /// Drop every keyword, releasing the storage.
    pub(crate) fn clear(&mut self) {
        *self = KeywordTable::new();
    }

    /// The slot `keyword` occupies, or the one it belongs in.
    fn probe(&self, keyword: &[u8], hash: usize) -> hashtab::Slot<ChainId> {
        self.slots
            .probe(hash, |id| &*self.chains[id.0 as usize].keyword == keyword)
    }

    /// The entries for `keyword`, newest first; none when it is not in the
    /// table.
    #[inline]
    pub(crate) fn lookup(&self, keyword: &[u8]) -> impl Iterator<Item = &KeyEntry> {
        let entries: &[KeyEntry] = if self.is_empty() {
            &[]
        } else {
            let hi = self.probe(keyword, hash_bytes(keyword));
            if hi.is_kept() {
                &self.chains[hi.hi_key.0 as usize].entries
            } else {
                &[]
            }
        };
        entries.iter().rev()
    }

    /// Add `entry` for `keyword`, ahead of any it already has.
    pub(crate) fn add(&mut self, keyword: &[u8], entry: KeyEntry) {
        if self.slots.size() == 0 {
            self.slots = HashTab::init();
        }
        let hash = hash_bytes(keyword);
        let hi = self.probe(keyword, hash);
        if hi.is_kept() {
            self.chains[hi.hi_key.0 as usize].entries.push(entry);
            return;
        }
        let chain = KeyChain {
            keyword: keyword.into(),
            entries: vec![entry],
        };
        let id = match self.free.pop() {
            Some(id) => {
                self.chains[id as usize] = chain;
                id
            }
            None => {
                self.chains.push(chain);
                u32::try_from(self.chains.len() - 1).expect("fewer keywords than u32::MAX")
            }
        };
        self.slots.insert_at(hi, ChainId(id), hash);
    }

    /// Drop every keyword entry of group `id`.
    ///
    /// The table is locked for the walk, as upstream's was: a removal may
    /// not resize it under the slot index, and the resize the removals call
    /// for happens once, at the unlock.
    pub(crate) fn remove_group(&mut self, id: c_int) {
        self.slots.lock();
        for idx in 0..self.slots.size() {
            let hi = self.slots.slot(idx);
            if !hi.is_kept() {
                continue;
            }
            let chain_id = hi.hi_key.0;
            let chain = &mut self.chains[chain_id as usize];
            chain
                .entries
                .retain(|entry| c_int::from(entry.syn.id) != id);
            if chain.entries.is_empty() {
                *chain = KeyChain {
                    keyword: Box::default(),
                    entries: Vec::new(),
                };
                self.free.push(chain_id);
                self.slots.remove_at(hi);
            }
        }
        self.slots.unlock();
    }

    /// Every keyword and entry, in slot order and newest first within a
    /// keyword: the order `:syntax list` prints them in.
    pub(crate) fn entries(&self) -> impl Iterator<Item = (&[u8], &KeyEntry)> {
        self.slots.items().flat_map(|hi| {
            let chain = &self.chains[hi.hi_key.0 as usize];
            chain
                .entries
                .iter()
                .rev()
                .map(|entry| (&*chain.keyword, entry))
        })
    }
}

impl Default for KeywordTable {
    fn default() -> Self {
        KeywordTable::new()
    }
}
