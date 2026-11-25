#![forbid(unsafe_code)]

//! What the editor keeps in a buffer's mark tree: an extmark is a
//! [`marktree::Key`] carrying its decoration.
//!
//! The tree (`nvim-marktree`) knows positions, ranges and ten opaque tag
//! bits. This module says what the tags mean — which of them are a mark's
//! lifecycle and which name the decoration it carries — and which of them
//! the tree counts, so that a redraw wanting one kind of decoration skips
//! every subtree holding none.

use marktree::{Flags, Payload};

use crate::decoration::defs::DecorInline;
use crate::decoration::{DECOR_HIGHLIGHT_INLINE_INIT, MT_META_COUNT};

pub use marktree::{
    Cursor as MarkTreeIter, FILTER_SELECT as MT_FILTER_SELECT, Flags as MtFlags, Pos as MTPos,
};

/// One buffer's extmarks.
pub type MarkTree = marktree::MarkTree<DecorInline>;
/// An extmark, or one end of a ranged one.
pub type MTKey = marktree::Key<DecorInline>;
pub type MTPair = marktree::Pair<DecorInline>;

/// Which of the tree's counts: an `MT_META_*`.
pub type MetaIndex = u32;

pub const META_COUNT: usize = MT_META_COUNT as usize;

/// One count per meta kind, indexed by `MT_META_*`; also the shape of a
/// filter, which holds [`MT_FILTER_SELECT`] for each kind it wants.
pub type MetaCount = [u32; META_COUNT];

/// What reading an exhausted iterator answers, and what a failed lookup
/// returns. Not a valid position, so callers can test `pos.row`.
pub const MT_INVALID_KEY: MTKey = MTKey::INVALID;

/// The tags of an extmark's key -- upstream's `MT_FLAG_*` outside the six
/// bits that are the tree's own.
pub mod mark_tag {
    use marktree::Flags;

    /// Undo does not restore this mark's position.
    pub const NO_UNDO: Flags = Flags::tag(0);
    /// Deleting the text the mark spans marks it invalid rather than
    /// collapsing it.
    pub const INVALIDATE: Flags = Flags::tag(1);
    /// [`INVALIDATE`] has fired: the mark is hidden but still stored.
    pub const INVALID: Flags = Flags::tag(2);
    /// The decoration is the chains of a `DecorExt`, not the inline
    /// highlight.
    pub const DECOR_EXT: Flags = Flags::tag(3);
    pub const DECOR_HL: Flags = Flags::tag(4);
    pub const DECOR_SIGNTEXT: Flags = Flags::tag(5);
    pub const DECOR_SIGNHL: Flags = Flags::tag(6);
    pub const DECOR_VIRT_LINES: Flags = Flags::tag(7);
    pub const DECOR_VIRT_TEXT_INLINE: Flags = Flags::tag(8);
    pub const DECOR_CONCEAL_LINES: Flags = Flags::tag(9);

    /// Any decoration at all -- the test the redraw path asks first.
    /// `DECOR_CONCEAL_LINES` is deliberately *not* in it: it is tracked per
    /// line rather than per key.
    pub const DECOR_MASK: Flags = DECOR_EXT
        .or(DECOR_HL)
        .or(DECOR_SIGNTEXT)
        .or(DECOR_SIGNHL)
        .or(DECOR_VIRT_LINES)
        .or(DECOR_VIRT_TEXT_INLINE);
}

impl Payload for DecorInline {
    type Counts = MetaCount;

    /// The tag each `MT_META_*` index counts.
    const KINDS: [Flags; META_COUNT] = [
        mark_tag::DECOR_VIRT_TEXT_INLINE,
        mark_tag::DECOR_VIRT_LINES,
        mark_tag::DECOR_SIGNHL,
        mark_tag::DECOR_SIGNTEXT,
        mark_tag::DECOR_CONCEAL_LINES,
    ];

    /// An invalidated mark is stored but draws nothing.
    const UNCOUNTED: Flags = mark_tag::INVALID;

    const VACANT: DecorInline = DecorInline::Hl(DECOR_HIGHLIGHT_INLINE_INIT);
}

pub fn mt_no_undo(key: MTKey) -> bool {
    key.flags.has(mark_tag::NO_UNDO)
}

pub fn mt_invalidate(key: MTKey) -> bool {
    key.flags.has(mark_tag::INVALIDATE)
}

pub fn mt_invalid(key: MTKey) -> bool {
    key.flags.has(mark_tag::INVALID)
}

pub fn mt_decor_any(key: MTKey) -> bool {
    key.flags.has(mark_tag::DECOR_MASK)
}

pub fn mt_decor_sign(key: MTKey) -> bool {
    key.flags
        .has(mark_tag::DECOR_SIGNTEXT.or(mark_tag::DECOR_SIGNHL))
}

pub fn mt_conceal_lines(key: MTKey) -> bool {
    key.flags.has(mark_tag::DECOR_CONCEAL_LINES)
}

pub fn mt_decor(key: MTKey) -> DecorInline {
    key.data
}

/// The flags of a mark about to be put: its gravity and its lifecycle tags.
pub fn mt_flags(right_gravity: bool, no_undo: bool, invalidate: bool, decor_ext: bool) -> MtFlags {
    MtFlags::RIGHT_GRAVITY.when(right_gravity)
        | mark_tag::NO_UNDO.when(no_undo)
        | mark_tag::INVALIDATE.when(invalidate)
        | mark_tag::DECOR_EXT.when(decor_ext)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flag_builder_sets_exactly_the_four_requested_bits() {
        assert_eq!(mt_flags(false, false, false, false), MtFlags::NONE);
        assert_eq!(
            mt_flags(true, true, true, true),
            MtFlags::RIGHT_GRAVITY | mark_tag::NO_UNDO | mark_tag::INVALIDATE | mark_tag::DECOR_EXT
        );
    }

    #[test]
    fn the_tags_keep_upstream_s_bit_positions() {
        // `MT_FLAG_NO_UNDO` is bit 4 and `MT_FLAG_DECOR_CONCEAL_LINES` bit 13.
        assert_eq!(mark_tag::NO_UNDO.bits(), 1 << 4);
        assert_eq!(mark_tag::DECOR_CONCEAL_LINES.bits(), 1 << 13);
    }
}
