//! A scope's mapping table, and the walks that change it.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use crate::{Definition, MAX_MAPHASH, MapBlock, MapStr, MapTwin, Payload, agrees, map_hash};

/// One scope's mappings: [`MAX_MAPHASH`] hash buckets and the abbreviation
/// list.
///
/// Each list keeps its entries oldest first, so a new mapping is a `push`
/// and upstream's head-first walk -- newest first, which is the order
/// `:map` lists in -- is a reverse iteration. The entries are boxed so that
/// deleting one from a long bucket shifts pointers, not mappings. The
/// buckets are allocated on the first mapping, so a scope without any
/// costs two empty vectors.
#[derive(Debug)]
pub struct MapTables<P: Payload> {
    /// The buckets: empty until the first mapping, then [`MAX_MAPHASH`].
    pub hash: Vec<Vec<Box<MapBlock<P>>>>,
    /// The abbreviations.
    pub abbr: Vec<Box<MapBlock<P>>>,
    /// The id the next mapping gets. The editor keeps it in its global
    /// table for every table: ids are never reused, so one kept across
    /// user code can only find the mapping it was taken from.
    pub next_id: u64,
    /// The last Lua mapping id, kept by the global table the same way.
    pub last_lua_id: c_int,
}

impl<P: Payload> MapTables<P> {
    /// No mappings at all.
    pub const fn new() -> Self {
        Self {
            hash: Vec::new(),
            abbr: Vec::new(),
            next_id: 1,
            last_lua_id: 0,
        }
    }

    /// One list in storage order -- oldest first. `hash` is ignored for
    /// the abbreviation list.
    #[inline]
    pub fn list(&self, hash: usize, abbr: bool) -> &[Box<MapBlock<P>>] {
        if abbr {
            &self.abbr
        } else {
            self.hash.get(hash).map_or(&[], Vec::as_slice)
        }
    }

    /// [`MapTables::list`] for writing, allocating the buckets on the first
    /// mapping.
    pub fn list_mut(&mut self, hash: usize, abbr: bool) -> &mut Vec<Box<MapBlock<P>>> {
        if abbr {
            return &mut self.abbr;
        }
        if self.hash.is_empty() {
            self.hash.resize_with(MAX_MAPHASH, Vec::new);
        }
        &mut self.hash[hash]
    }

    /// Every entry of the mappings or the abbreviations in upstream's
    /// order: the buckets in turn, each newest first.
    pub fn walk(&self, abbr: bool) -> impl Iterator<Item = &MapBlock<P>> {
        let lists = if abbr { 1 } else { MAX_MAPHASH };
        (0..lists).flat_map(move |hash| self.list(hash, abbr).iter().rev().map(|mp| &**mp))
    }

    /// Put `mp` at the front of its list -- the abbreviations, or the
    /// bucket its modes and first byte hash to -- and answer how its twin
    /// will name it.
    pub fn insert(&mut self, mp: MapBlock<P>, abbr: bool) -> MapTwin {
        let twin = mp.as_twin();
        let hash = map_hash::<P>(mp.m_mode, twin.first);
        self.list_mut(hash, abbr).push(Box::new(mp));
        twin
    }

    /// Where `twin` is: its list and index. The twin of a pair lives in
    /// the same table and the same kind of list, in one of the two buckets
    /// its first byte can hash to.
    fn locate(&self, abbr: bool, twin: MapTwin) -> Option<(usize, usize)> {
        let first = usize::from(twin.first);
        let buckets = [first, first ^ 0x80];
        let buckets = if abbr { &buckets[..1] } else { &buckets[..] };
        buckets.iter().copied().find_map(|hash| {
            let at = self
                .list(hash, abbr)
                .iter()
                .position(|mp| mp.m_id == twin.id)?;
            Some((hash, at))
        })
    }

    /// The entry `twin` names, if it is still there.
    pub fn find(&self, abbr: bool, twin: MapTwin) -> Option<&MapBlock<P>> {
        let (hash, at) = self.locate(abbr, twin)?;
        self.list(hash, abbr).get(at).map(|mp| &**mp)
    }

    /// The left-hand side of `mp`'s twin, if it has one.
    pub fn twin_keys(&self, abbr: bool, mp: &MapBlock<P>) -> Option<&MapStr> {
        Some(&self.find(abbr, mp.m_alt?)?.m_keys)
    }

    /// Clear the back-link of the twin `twin` names, which is losing its
    /// other half.
    fn unlink_twin(&mut self, abbr: bool, twin: MapTwin) {
        if let Some((hash, at)) = self.locate(abbr, twin) {
            self.list_mut(hash, abbr)[at].m_alt = None;
        }
    }

    /// Delete one entry, cutting its twin's link to it.
    ///
    /// The entry's strings go with it; its callback is released only when
    /// its twin has let go too.
    pub fn remove_at(&mut self, hash: usize, abbr: bool, at: usize) {
        let mp = self.list_mut(hash, abbr).remove(at);
        if let Some(twin) = mp.m_alt {
            self.unlink_twin(abbr, twin);
        }
    }

    /// Move one entry to the front of bucket `to` (the back of its list).
    ///
    /// The re-hash a removal of some of an entry's modes forces; pushing to
    /// the front is what upstream does, and `:map`'s listing order is
    /// Vim-visible.
    pub fn relink(&mut self, from: usize, at: usize, to: usize) {
        let mp = self.list_mut(from, false).remove(at);
        self.list_mut(to, false).push(mp);
    }

    /// Cut the pair the entry at `at` is half of, on both halves.
    pub fn cut_pair(&mut self, hash: usize, abbr: bool, at: usize) {
        if let Some(twin) = self.list_mut(hash, abbr)[at].m_alt.take() {
            self.unlink_twin(abbr, twin);
        }
    }

    /// Make the two entries `a` and `b` name each other as twins.
    pub fn pair(&mut self, abbr: bool, a: MapTwin, b: MapTwin) {
        for (this, other) in [(a, b), (b, a)] {
            if let Some((hash, at)) = self.locate(abbr, this) {
                self.list_mut(hash, abbr)[at].m_alt = Some(other);
            }
        }
    }

    /// After the entry at `at` of bucket `hash` lost some modes: delete it
    /// if it has none left, or move it to the bucket its remaining modes
    /// hash to.
    fn settle(&mut self, hash: usize, abbr: bool, at: usize) {
        let mp = &self.list(hash, abbr)[at];
        if mp.m_mode == 0 {
            self.remove_at(hash, abbr, at);
            return;
        }
        let first = mp.keys().first().copied().unwrap_or(0);
        let new_hash = map_hash::<P>(mp.m_mode, first);
        if !abbr && new_hash != hash {
            self.relink(hash, at, new_hash);
        }
    }

    /// Take the modes `mode` from every mapping (or abbreviation). An entry
    /// with none left is deleted, one whose remaining modes hash elsewhere
    /// moves there.
    pub fn clear_mode(&mut self, mode: c_int, abbr: bool) {
        for hash in 0..if abbr { 1 } else { MAX_MAPHASH } {
            // Newest first, as upstream walks; an index below the one being
            // looked at is unmoved by a removal or a re-hash at it.
            let mut at = self.list(hash, abbr).len();
            while at > 0 {
                at -= 1;
                let mp = &mut self.list_mut(hash, abbr)[at];
                if mp.m_mode & mode == 0 {
                    continue;
                }
                mp.m_mode &= !mode;
                self.settle(hash, abbr, at);
            }
        }
    }
}

impl<P: Payload> Default for MapTables<P> {
    fn default() -> Self {
        Self::new()
    }
}

/// How a walk of one bucket for a definition or a removal ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Walked {
    /// Every entry was looked at.
    Done,
    /// A `<unique>` definition found its left-hand side taken.
    Clash,
}

/// One bucket walk of a `:map` or `:unmap`: the left-hand side, how to
/// match it, and what to do with a match.
#[derive(Debug)]
pub struct Request<'a, P: Payload> {
    /// The left-hand side (or, on an `:unmap`'s second round, the
    /// right-hand side) to match.
    pub lhs: &'a [u8],
    /// The modes the command is for.
    pub mode: c_int,
    /// Whether it is about abbreviations.
    pub abbr: bool,
    /// What a definition gives an entry it reuses; `None` for a removal.
    pub def: Option<&'a Definition<'a, P>>,
    /// `<unique>`: a definition over an existing entry is refused.
    pub unique: bool,
    /// The round for the simplified spelling of a pair, which leaves
    /// entries without the simplified flag alone.
    pub simplified_round: bool,
    /// 0, or 1 for an `:unmap`'s second round, which matches the
    /// right-hand side so that `:ab foo bar` is undone by `:unab foo`
    /// after "foo" became "bar".
    pub round: c_int,
}

impl<P: Payload> Request<'_, P> {
    /// Walk bucket `hash` newest first, removing modes from (or redefining)
    /// whatever matches; answer how it ended and the entry a definition
    /// reused. `did_it` is set when anything matched. `interrupted` is
    /// polled per entry: the user can stop a long walk.
    ///
    /// Upstream's two `break`s leave *this* walk and resume at the next
    /// bucket, not at the next round.
    // Out of line, measured: inlined into the caller the scan loop lost its
    // registers and a `:map` into a 5,000-entry bucket cost ~2,100 more
    // instructions.
    #[inline(never)]
    pub fn bucket(
        &self,
        tables: &mut MapTables<P>,
        hash: usize,
        did_it: &mut bool,
        interrupted: &impl Fn() -> bool,
    ) -> (Walked, Option<MapTwin>) {
        let abbr = self.abbr;
        let lhs = self.lhs;
        let is_unmap = self.def.is_none();
        let mut reused = None;
        // An index below the one being looked at is unmoved by a removal or
        // a re-hash at it, so the walk can go on from there.
        let mut at = tables.list(hash, abbr).len();
        while at > 0 {
            // Find the next entry, newest first, in the mode whose keys
            // agree: the scan reads the list once, so a long bucket that
            // holds no match costs one pass.
            let list = tables.list(hash, abbr);
            let found = list[..at].iter().rposition(|entry| {
                // 'q' typed at a `--More--` prompt stops the walk where it
                // is, as upstream tests it per entry.
                interrupted()
                    || (entry.m_mode & self.mode != 0
                        && agrees(
                            if self.round != 0 {
                                entry.rhs()
                            } else {
                                entry.keys()
                            },
                            lhs,
                        ))
            });
            let Some(found) = found else {
                break;
            };
            at = found;
            if interrupted() {
                break;
            }
            let entry = &mut tables.list_mut(hash, abbr)[at];
            // On the second round, the right-hand side is what matches.
            let keys = if self.round != 0 {
                entry.rhs()
            } else {
                entry.keys()
            };
            let n = keys.len();

            if is_unmap {
                // Remove only on a full match. For abbreviations trailing
                // white space in the left-hand side is ignored, since an
                // abbreviation cannot have any.
                let trailing =
                    n <= lhs.len() && lhs[n..].iter().all(|&b| matches!(b, b' ' | b'\t'));
                if n != lhs.len() && !(abbr && self.round == 0 && trailing) {
                    continue;
                }
                // In the round for simplified keys, leave a mapping without
                // the simplified flag alone.
                if self.simplified_round && !entry.m_simplified {
                    break;
                }
                // Take the modes; an entry with none left goes below.
                entry.m_mode &= !self.mode;
                *did_it = true;
            } else if n != lhs.len() {
                continue; // the new entry is ambiguous
            } else if self.simplified_round && !entry.m_simplified {
                // In the round for simplified keys, don't replace a mapping
                // without the simplified flag.
                *did_it = true;
                break;
            } else if self.unique {
                return (Walked::Clash, reused);
            } else {
                // A new right-hand side for an existing entry.
                entry.m_mode &= !self.mode;
                if entry.m_mode == 0 && !*did_it {
                    let def = self.def.expect("a definition has what it defines");
                    tables.cut_pair(hash, abbr, at);
                    let entry = &mut tables.list_mut(hash, abbr)[at];
                    entry.redefine(def, self.mode, self.simplified_round);
                    reused = Some(entry.as_twin());
                    *did_it = true;
                }
            }
            tables.settle(hash, abbr, at);
        }
        (Walked::Done, reused)
    }
}
