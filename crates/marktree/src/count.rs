//! Per-subtree counts of the kinds of mark a filtered walk cares about.
//!
//! Every node carries, for each of its children, how many keys of each kind
//! live in that child's subtree; the whole tree's count is
//! [`MarkTree::count`](crate::MarkTree::count). A walk that only wants one
//! kind can then skip a whole subtree whose count for that kind is zero,
//! which is what makes reading a screenful of text cheap when a buffer holds
//! thousands of marks of some other kind.
//!
//! What a kind *is* belongs to the payload ([`Payload::KINDS`]): each kind
//! counts the keys carrying its tag. The counts describe *start* keys only.
//! An end key adds nothing (the range hangs off its start), and neither does
//! a key with an [`Payload::UNCOUNTED`] tag.

use core::fmt::Debug;

use crate::key::{Flags, Key, Payload};

/// A filter slot set to this selects that kind; zero skips it.
pub const FILTER_SELECT: u32 = u32::MAX;

/// A fixed number of counts, one per kind: `[u32; N]`, the only
/// implementation.
///
/// A trait rather than a const parameter on the tree so that a tree is
/// `MarkTree<P>` and the payload alone says how many kinds it has.
pub trait Counts: Copy + PartialEq + Debug {
    /// The same number of [`Flags`]: `[Flags; N]`.
    type Kinds: AsRef<[Flags]> + Copy;
    /// No mark of any kind.
    const ZERO: Self;
    fn as_slice(&self) -> &[u32];
    fn as_mut_slice(&mut self) -> &mut [u32];
}

impl<const N: usize> Counts for [u32; N] {
    type Kinds = [Flags; N];
    const ZERO: Self = [0; N];

    #[inline(always)]
    fn as_slice(&self) -> &[u32] {
        self
    }

    #[inline(always)]
    fn as_mut_slice(&mut self) -> &mut [u32] {
        self
    }
}

/// Add what `k` contributes to `meta`. An end key and an uncounted key
/// contribute nothing.
#[inline]
pub(crate) fn meta_add_key<P: Payload>(meta: &mut P::Counts, k: Key<P>) {
    if k.flags.has(Flags::END.or(P::UNCOUNTED)) {
        return;
    }
    for (count, &kind) in meta.as_mut_slice().iter_mut().zip(P::KINDS.as_ref()) {
        *count = count.wrapping_add(u32::from(k.flags.has(kind)));
    }
}

/// What one key contributes, on its own.
#[inline]
pub(crate) fn meta_describe_key<P: Payload>(k: Key<P>) -> P::Counts {
    let mut meta = P::Counts::ZERO;
    meta_add_key(&mut meta, k);
    meta
}

#[inline]
pub(crate) fn meta_add<C: Counts>(dst: &mut C, src: &C) {
    for (d, &s) in dst.as_mut_slice().iter_mut().zip(src.as_slice()) {
        *d = d.wrapping_add(s);
    }
}

#[inline]
pub(crate) fn meta_sub<C: Counts>(dst: &mut C, src: &C) {
    for (d, &s) in dst.as_mut_slice().iter_mut().zip(src.as_slice()) {
        *d = d.wrapping_sub(s);
    }
}

/// Apply the change from `old` to `new`. The counts are unsigned and the
/// difference is signed, so this wraps deliberately: a decrease shows up as a
/// large addend that wraps back round, exactly as the C's `+= new - old` did.
#[inline]
pub(crate) fn meta_apply_delta<C: Counts>(dst: &mut C, new: &C, old: &C) {
    let delta = new.as_slice().iter().zip(old.as_slice());
    for (d, (&new, &old)) in dst.as_mut_slice().iter_mut().zip(delta) {
        *d = d.wrapping_add(new.wrapping_sub(old));
    }
}

/// Does this count hold anything the filter selects?
///
/// A filter slot is [`FILTER_SELECT`] for a selected kind and zero
/// otherwise, so the mask-and-sum is exact rather than a heuristic.
#[inline]
pub(crate) fn meta_has<C: Counts>(count: &C, filter: &C) -> bool {
    let mut total: u32 = 0;
    for (&c, &f) in count.as_slice().iter().zip(filter.as_slice()) {
        total = total.wrapping_add(c & f);
    }
    total > 0
}

/// The key flags a filtered walk is looking for: the union of the tags the
/// filter's selected kinds count.
#[inline]
pub(crate) fn filtered_key_flags<P: Payload>(filter: &P::Counts) -> Flags {
    let mut flags = Flags::NONE;
    for (&f, &kind) in filter.as_slice().iter().zip(P::KINDS.as_ref()) {
        flags |= kind.when(f != 0);
    }
    flags
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::key::Pos;

    /// Three kinds, and a tag that hides a mark from all of them.
    #[derive(Copy, Clone, Debug)]
    struct Tagged;
    const A: Flags = Flags::tag(0);
    const B: Flags = Flags::tag(1);
    const C: Flags = Flags::tag(2);
    const HIDDEN: Flags = Flags::tag(9);

    impl Payload for Tagged {
        type Counts = [u32; 3];
        const KINDS: [Flags; 3] = [A, B, C];
        const UNCOUNTED: Flags = HIDDEN;
        const VACANT: Tagged = Tagged;
    }

    fn key(flags: Flags) -> Key<Tagged> {
        Key::new(Pos::default(), 0, 0, flags, Tagged)
    }

    #[test]
    fn counts_one_per_kind_the_key_carries() {
        assert_eq!(meta_describe_key(key(A | C)), [1, 0, 1]);
        assert_eq!(meta_describe_key(key(Flags::NONE)), [0, 0, 0]);
    }

    #[test]
    fn an_end_key_or_an_uncounted_key_counts_for_nothing() {
        assert_eq!(meta_describe_key(key(A | B | Flags::END)), [0; 3]);
        assert_eq!(meta_describe_key(key(A | B | HIDDEN)), [0; 3]);
        // ... but the start of the same pair does count.
        assert_eq!(meta_describe_key(key(A | B | Flags::PAIRED)), [1, 1, 0]);
    }

    #[test]
    fn a_filter_selects_only_its_own_kinds() {
        let filter = [0, FILTER_SELECT, 0];
        assert!(meta_has(&meta_describe_key(key(B)), &filter));
        assert!(!meta_has(&meta_describe_key(key(A | C)), &filter));
        assert_eq!(filtered_key_flags::<Tagged>(&filter), B);
    }

    #[test]
    fn adding_and_subtracting_a_key_cancel() {
        let mut meta = [3, 4, 5];
        let k = meta_describe_key(key(A));
        meta_add(&mut meta, &k);
        assert_eq!(meta, [4, 4, 5]);
        meta_sub(&mut meta, &k);
        assert_eq!(meta, [3, 4, 5]);
        meta_apply_delta(&mut meta, &[0; 3], &k);
        assert_eq!(meta, [2, 4, 5]);
    }
}
