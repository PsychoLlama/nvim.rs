//! What the tree stores: a [`Key`] is a position, the `(ns, id)` pair that
//! names the mark, a word of [`Flags`] and the user's payload.
//!
//! A range is two keys sharing one `(ns, id)`; [`Flags::END`] tells them
//! apart, and the pair folds with the end bit into the 64-bit handle the
//! tree's id-to-node map is keyed by.
//!
//! Positions inside the tree are stored *relative* to the enclosing node's
//! position, which is what `relative`/`unrelative`/`compose` translate between.

use core::fmt;
use core::ops::{BitOr, BitOrAssign, SubAssign};

use crate::count::Counts;

/// Minimum fill of a node. The maximum branch is twice this.
pub const BRANCH_FACTOR: u32 = 10;
/// `ceil(log2(2 * BRANCH_FACTOR + 1))` — one extra index encodes
/// "right before this node", which is what `pseudo_index` needs.
pub(crate) const MT_LOG2_BRANCH: u32 = 5;
pub(crate) const MT_BRANCH_FACTOR: u32 = BRANCH_FACTOR;

/// A position in the text: a zero-based row and a byte column in it.
#[derive(Copy, Clone, Default, PartialEq, Eq, Debug)]
pub struct Pos {
    pub row: i32,
    pub col: i32,
}

/// What a [`Key`] is, plus eleven bits that are the user's to define.
///
/// The tree owns six bits of the word and reads nothing else in it: the
/// other eleven are **tags** ([`Flags::tag`]). A tag means whatever the
/// [`Payload`] says it means; the only thing the tree does with one is count
/// it (see [`Payload::KINDS`]), which is how a walk that wants one kind of
/// mark skips every subtree holding none.
///
/// One 32-bit word rather than two fields because a node is an array of
/// keys the tree walks by the million, and the filtered walk tests a key
/// with one `and`.
#[derive(Copy, Clone, Default, PartialEq, Eq, Hash)]
pub struct Flags(u32);

impl Flags {
    /// No flag at all.
    pub const NONE: Flags = Flags(0);
    /// Set on every key that is a real mark, as opposed to the
    /// `(row, col)` pseudo-key that means "the space before (row, col)".
    pub const REAL: Flags = Flags(1 << 0);
    /// This key is the end of a range; the matching start shares its
    /// `(ns, id)`.
    pub const END: Flags = Flags(1 << 1);
    /// This key is one half of a range.
    pub const PAIRED: Flags = Flags(1 << 2);
    /// The other half of the pair is gone.
    pub const ORPHANED: Flags = Flags(1 << 3);
    /// Text inserted at the mark's position goes before it.
    pub const RIGHT_GRAVITY: Flags = Flags(1 << 15);
    /// Set on the pseudo-key that sorts after every real key at a position.
    pub const LAST: Flags = Flags(1 << 16);

    /// Every tag bit: what a user may set on a key it puts, and change on a
    /// key in place.
    pub const TAGS: Flags = Flags(0x7ff0);
    /// How many tags there are.
    pub const TAG_COUNT: u32 = 11;

    /// The bits `key_cmp` looks at: everything else about two marks at one
    /// position leaves them equal, and the tree keeps those in insertion
    /// order.
    pub(crate) const ORDER_MASK: Flags =
        Flags(Self::RIGHT_GRAVITY.0 | Self::END.0 | Self::REAL.0 | Self::LAST.0);

    /// The `n`th tag, `n` below [`Flags::TAG_COUNT`].
    ///
    /// # Panics
    ///
    /// On an `n` out of range — at compile time, for a tag declared as a
    /// `const`.
    pub const fn tag(n: u32) -> Flags {
        assert!(n < Self::TAG_COUNT, "a key has eleven tags");
        Flags(1 << (4 + n))
    }

    /// The word itself.
    #[inline]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Whether *any* of `flags`' bits are set.
    #[inline]
    pub const fn has(self, flags: Flags) -> bool {
        self.0 & flags.0 != 0
    }

    /// Whether no bit is set.
    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Both sets; `|` in a `const`.
    #[inline]
    #[must_use]
    pub const fn or(self, flags: Flags) -> Flags {
        Flags(self.0 | flags.0)
    }

    /// Only the bits also in `mask`.
    #[inline]
    #[must_use]
    pub const fn masked(self, mask: Flags) -> Flags {
        Flags(self.0 & mask.0)
    }

    /// Everything but `flags`.
    #[inline]
    #[must_use]
    pub const fn without(self, flags: Flags) -> Flags {
        Flags(self.0 & !flags.0)
    }

    /// These flags where `condition` holds, none otherwise.
    #[inline]
    #[must_use]
    pub const fn when(self, condition: bool) -> Flags {
        if condition { self } else { Flags::NONE }
    }
}

impl BitOr for Flags {
    type Output = Flags;

    #[inline]
    fn bitor(self, rhs: Flags) -> Flags {
        self.or(rhs)
    }
}

impl BitOrAssign for Flags {
    #[inline]
    fn bitor_assign(&mut self, rhs: Flags) {
        *self = self.or(rhs);
    }
}

/// `flags -= other` clears `other`'s bits.
impl SubAssign for Flags {
    #[inline]
    fn sub_assign(&mut self, rhs: Flags) {
        *self = self.without(rhs);
    }
}

impl fmt::Debug for Flags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Flags({:#06x})", self.0)
    }
}

/// What a mark carries besides its position and name, and what its tags
/// mean to the tree.
///
/// The tree never reads a payload: it stores it, hands it back, and moves it
/// with its key. What it does read is the key's tags, through the constants
/// here.
pub trait Payload: Copy + fmt::Debug {
    /// One count per kind of mark the tree keeps count of: a `[u32; N]`.
    type Counts: Counts;

    /// The tag (or tags) that put a mark in each kind. A mark counts once in
    /// every kind it has a tag of; the end key of a range counts in none,
    /// its start standing for both.
    const KINDS: <Self::Counts as Counts>::Kinds;

    /// Tags that keep a mark out of every count while set: a mark that is
    /// stored but hidden.
    const UNCOUNTED: Flags;

    /// What a key that names no mark carries: [`Key::INVALID`], and the
    /// probes the tree searches with. Never read by the tree.
    const VACANT: Self;
}

/// A mark that carries nothing, in a tree that counts nothing.
impl Payload for () {
    type Counts = [u32; 0];
    const KINDS: [Flags; 0] = [];
    const UNCOUNTED: Flags = Flags::NONE;
    const VACANT: () = ();
}

/// One mark, or one end of a range.
#[derive(Copy, Clone, Debug)]
pub struct Key<P> {
    pub pos: Pos,
    /// The namespace half of the mark's name.
    pub ns: u32,
    /// The id half; unique within `ns`.
    pub id: u32,
    pub flags: Flags,
    pub data: P,
}

impl<P: Payload> Key<P> {
    /// What reading an exhausted cursor answers, and what a failed lookup
    /// returns. Not a valid position, so callers can test `pos.row`.
    pub const INVALID: Key<P> = Key {
        pos: Pos { row: -1, col: -1 },
        ns: 0,
        id: 0,
        flags: Flags::NONE,
        data: P::VACANT,
    };

    /// A mark to [`put`](crate::MarkTree::put): `flags` may name tags and
    /// [`Flags::RIGHT_GRAVITY`]; the tree sets the rest.
    pub const fn new(pos: Pos, ns: u32, id: u32, flags: Flags, data: P) -> Key<P> {
        Key {
            pos,
            ns,
            id,
            flags,
            data,
        }
    }

    /// Whether this is one half of a range.
    pub fn is_paired(&self) -> bool {
        self.flags.has(Flags::PAIRED)
    }

    /// Whether this is the end of a range.
    pub fn is_end(&self) -> bool {
        self.flags.has(Flags::END)
    }

    /// Whether this is the start of a range.
    pub fn is_start(&self) -> bool {
        self.is_paired() && !self.is_end()
    }

    /// Whether text inserted at the mark goes before it.
    pub fn is_right_gravity(&self) -> bool {
        self.flags.has(Flags::RIGHT_GRAVITY)
    }

    /// The handle [`MarkTree::lookup`](crate::MarkTree::lookup) finds this
    /// key by.
    pub fn lookup_id(&self) -> u64 {
        mt_lookup_key(*self)
    }
}

/// A range: its start key, and where it ends.
#[derive(Copy, Clone, Debug)]
pub struct Pair<P> {
    pub start: Key<P>,
    pub end_pos: Pos,
    pub end_right_gravity: bool,
}

impl<P: Payload> Pair<P> {
    /// The range whose two keys these are.
    pub fn new(start: Key<P>, end: Key<P>) -> Pair<P> {
        mtpair_from(start, end)
    }
}

/// Low bit of a lookup handle: set for the end half of a pair.
pub(crate) const MARKTREE_END_FLAG: u64 = 1;

/// The 64-bit handle the `id2node` map is keyed by. The namespace occupies the
/// high bits, the mark id the middle, and the end flag the low bit — so the two
/// halves of a pair are adjacent and the start sorts first.
pub fn lookup_id(ns: u32, id: u32, enda: bool) -> u64 {
    u64::from(ns) << 33 | u64::from(id << 1) | if enda { MARKTREE_END_FLAG } else { 0 }
}

/// The handle for the named side of `key`'s pair, whichever side `key` is.
pub(crate) fn mt_lookup_key_side<P: Payload>(key: Key<P>, end: bool) -> u64 {
    lookup_id(key.ns, key.id, end)
}

pub(crate) fn mt_lookup_key<P: Payload>(key: Key<P>) -> u64 {
    lookup_id(key.ns, key.id, mt_end(key))
}

pub(crate) fn mt_paired<P: Payload>(key: Key<P>) -> bool {
    key.flags.has(Flags::PAIRED)
}

pub(crate) fn mt_end<P: Payload>(key: Key<P>) -> bool {
    key.flags.has(Flags::END)
}

pub(crate) fn mt_start<P: Payload>(key: Key<P>) -> bool {
    mt_paired(key) && !mt_end(key)
}

pub(crate) fn mt_right<P: Payload>(key: Key<P>) -> bool {
    key.flags.has(Flags::RIGHT_GRAVITY)
}

pub(crate) fn mtpair_from<P: Payload>(start: Key<P>, end: Key<P>) -> Pair<P> {
    Pair {
        start,
        end_pos: end.pos,
        end_right_gravity: mt_right(end),
    }
}

pub(crate) fn pos_leq(a: Pos, b: Pos) -> bool {
    a.row < b.row || (a.row == b.row && a.col <= b.col)
}

pub(crate) fn pos_less(a: Pos, b: Pos) -> bool {
    !pos_leq(b, a)
}

/// Rebase `val` onto `base`, i.e. make it relative to it. A position on the
/// same row keeps a column delta and drops to row zero; a later row keeps its
/// absolute column, because a row delta already says the column restarts.
pub(crate) fn relative(base: Pos, val: &mut Pos) {
    debug_assert!(pos_leq(base, *val), "pos_leq(base, *val)");
    if val.row == base.row {
        val.row = 0;
        val.col -= base.col;
    } else {
        val.row -= base.row;
    }
}

/// Inverse of [`relative`].
pub(crate) fn unrelative(base: Pos, val: &mut Pos) {
    if val.row == 0 {
        val.row = base.row;
        val.col += base.col;
    } else {
        val.row += base.row;
    }
}

/// Advance `base` by the relative position `val`, in place.
pub(crate) fn compose(base: &mut Pos, val: Pos) {
    if val.row == 0 {
        base.col += val.col;
    } else {
        base.row += val.row;
        base.col = val.col;
    }
}

/// Total order over keys: position first, then the flags that decide which of
/// several marks at one position comes first. Only gravity, end-ness, realness
/// and the "sorts last" pseudo-key flag participate — two real marks that agree
/// on those compare equal and the tree keeps them in insertion order.
pub(crate) fn key_cmp<P: Payload>(a: Key<P>, b: Key<P>) -> i32 {
    let cmp = i32::from(b.pos.row < a.pos.row) - i32::from(a.pos.row < b.pos.row);
    if cmp != 0 {
        return cmp;
    }
    let cmp = i32::from(b.pos.col < a.pos.col) - i32::from(a.pos.col < b.pos.col);
    if cmp != 0 {
        return cmp;
    }
    let a = a.flags.masked(Flags::ORDER_MASK).bits();
    let b = b.flags.masked(Flags::ORDER_MASK).bits();
    i32::from(b < a) - i32::from(a < b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(row: i32, col: i32) -> Pos {
        Pos { row, col }
    }

    fn key(row: i32, col: i32, flags: Flags) -> Key<()> {
        Key {
            pos: pos(row, col),
            ns: 0,
            id: 0,
            flags,
            data: (),
        }
    }

    #[test]
    fn packs_the_namespace_id_and_side_into_one_handle() {
        assert_eq!(lookup_id(0, 0, false), 0);
        assert_eq!(lookup_id(0, 1, false), 2);
        assert_eq!(lookup_id(0, 1, true), 3);
        assert_eq!(lookup_id(1, 0, false), 1 << 33);
        // The two halves of a pair are adjacent, start first.
        assert_eq!(lookup_id(7, 9, true) - lookup_id(7, 9, false), 1);
    }

    #[test]
    fn drops_the_top_bit_of_a_mark_id() {
        // `id << 1` is computed in 32 bits before the widening, so an id at or
        // above 2^31 aliases a smaller one. Upstream behaviour; ids come from a
        // counter that never gets there in practice.
        assert_eq!(lookup_id(0, 1 << 31, false), lookup_id(0, 0, false));
    }

    #[test]
    fn a_start_is_paired_and_not_an_end() {
        let start = key(0, 0, Flags::PAIRED);
        let end = key(0, 0, Flags::PAIRED | Flags::END);
        assert!(mt_start(start) && !mt_end(start));
        assert!(!mt_start(end) && mt_end(end));
        assert!(!mt_start(key(0, 0, Flags::NONE)));
    }

    #[test]
    fn orders_by_position_then_by_the_comparison_flags() {
        assert!(key_cmp(key(1, 0, Flags::NONE), key(2, 0, Flags::NONE)) < 0);
        assert!(key_cmp(key(1, 5, Flags::NONE), key(1, 4, Flags::NONE)) > 0);
        // Only the four masked flags matter: two marks differing in a decor
        // flag compare equal.
        assert_eq!(key_cmp(key(1, 1, Flags::tag(4)), key(1, 1, Flags::NONE)), 0);
        // A right-gravity mark sorts after a left-gravity one at the same spot,
        // and the "last" pseudo-key sorts after everything.
        assert!(key_cmp(key(1, 1, Flags::RIGHT_GRAVITY), key(1, 1, Flags::NONE)) > 0);
        assert!(key_cmp(key(1, 1, Flags::LAST), key(1, 1, Flags::REAL)) > 0);
    }

    #[test]
    fn relative_and_unrelative_round_trip() {
        for base in [pos(0, 0), pos(3, 7), pos(3, 0)] {
            for val in [pos(3, 9), pos(4, 2), pos(9, 0)] {
                if !pos_leq(base, val) {
                    continue;
                }
                let mut rel = val;
                relative(base, &mut rel);
                unrelative(base, &mut rel);
                assert_eq!((rel.row, rel.col), (val.row, val.col));
            }
        }
    }

    #[test]
    fn a_relative_position_on_the_base_row_keeps_only_a_column_delta() {
        let mut val = pos(3, 9);
        relative(pos(3, 7), &mut val);
        assert_eq!((val.row, val.col), (0, 2));

        let mut val = pos(5, 2);
        relative(pos(3, 7), &mut val);
        assert_eq!((val.row, val.col), (2, 2));
    }

    #[test]
    fn compose_resets_the_column_only_when_the_row_moves() {
        let mut base = pos(3, 7);
        compose(&mut base, pos(0, 2));
        assert_eq!((base.row, base.col), (3, 9));
        compose(&mut base, pos(1, 4));
        assert_eq!((base.row, base.col), (4, 4));
    }

    #[test]
    fn the_tags_are_the_ten_bits_the_tree_does_not_own() {
        let mut tags = Flags::NONE;
        for n in 0..Flags::TAG_COUNT {
            assert!(!tags.has(Flags::tag(n)));
            tags |= Flags::tag(n);
        }
        assert_eq!(tags, Flags::TAGS);
        for own in [
            Flags::REAL,
            Flags::END,
            Flags::PAIRED,
            Flags::ORPHANED,
            Flags::RIGHT_GRAVITY,
            Flags::LAST,
        ] {
            assert!(!Flags::TAGS.has(own));
        }
    }
}
