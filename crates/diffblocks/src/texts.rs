//! The texts that are compared, as the one who has them lends them out.

use core::fmt;
use pos::LineNr;
use unicode::WordSet;

/// The most texts that are compared at once.
pub const MAX_SIDES: usize = 8;

/// The texts. Each has a number below [`MAX_SIDES`], its side.
pub trait Texts {
    /// The sides that have a text.
    fn sides(&self) -> Sides;

    /// How many lines a text has.
    fn line_count(&self, side: usize) -> LineNr;

    /// Lend a line, without a line break at the end. A NL in it stands for a
    /// NUL byte. While `f` has the line, lines of other sides may be asked for.
    fn with_line<R>(&self, side: usize, lnum: LineNr, f: impl FnOnce(&[u8]) -> R) -> R;

    /// The characters that make words in a text.
    fn words(&self, side: usize) -> WordSet;
}

/// Some of the sides.
#[derive(Copy, Clone, Default, PartialEq, Eq)]
pub struct Sides(u8);

impl Sides {
    /// The sides for which `is_one` is true.
    pub fn from_fn(mut is_one: impl FnMut(usize) -> bool) -> Self {
        (0..MAX_SIDES).filter(|&side| is_one(side)).collect()
    }

    /// Is `side` one of them?
    pub fn contains(self, side: usize) -> bool {
        side < MAX_SIDES && self.0 & (1 << side) != 0
    }

    /// The sides, in order.
    pub fn iter(self) -> impl Iterator<Item = usize> {
        (0..MAX_SIDES).filter(move |&side| self.contains(side))
    }

    /// All of them but `side`.
    pub fn without(self, side: usize) -> Self {
        Self::from_fn(|other| other != side && self.contains(other))
    }
}

impl FromIterator<usize> for Sides {
    /// # Panics
    ///
    /// When there is a number that is no side.
    fn from_iter<I: IntoIterator<Item = usize>>(sides: I) -> Self {
        Self(sides.into_iter().fold(0, |all, side| {
            assert!(side < MAX_SIDES, "a side is below {MAX_SIDES}");
            all | 1 << side
        }))
    }
}

impl fmt::Debug for Sides {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}
