//! Finding the other half: of a bracket, a comment, a raw string or an `#if`.
//!
//! This is what Vim's `%` does, and what its C indenting asks of the text
//! above a line. What it has to get right is everything that makes a bracket
//! *not* count: a `//` or Lisp `;` comment, a string, a backslash before it, a
//! raw string around it.
//!
//! The text is whatever implements [`Text`]. [`find_match`] looks for a match
//! in it, from a position, by the user's [`Rules`] and within [`Limits`];
//! [`lexical`] holds what is asked of one line.

#![forbid(unsafe_code)]

use core::ops::Deref;

use pos::LineNr;

mod find;
pub mod lexical;
mod plan;

pub use find::{Direction, Found, Limits, Rules, Target, find_match};

/// Lines of text, numbered from one.
pub trait Text {
    /// Line `lnum`, without its end. Only ever asked for a line there is.
    ///
    /// A line may be lent from a cache that holds one: every one is let go
    /// before another is asked for.
    fn line(&self, lnum: LineNr) -> impl Deref<Target = [u8]>;

    /// The number of the last line.
    fn line_count(&self) -> LineNr;

    /// Has whoever waits for the answer already given up? Asked once, before
    /// a search.
    fn interrupted(&self) -> bool {
        false
    }

    /// Look whether they have by now. Called at every line; the search ends
    /// when the answer is true.
    fn poll(&self) -> bool {
        false
    }
}

/// The lines of a file, say.
impl<L: AsRef<[u8]>> Text for [L] {
    fn line(&self, lnum: LineNr) -> impl Deref<Target = [u8]> {
        self[lnum.index()].as_ref()
    }

    fn line_count(&self) -> LineNr {
        LineNr::from_index(self.len() - 1)
    }
}
