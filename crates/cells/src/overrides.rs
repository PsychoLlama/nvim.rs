//! Widths somebody chose over Unicode's, for the terminals and fonts that
//! disagree with it.

#![forbid(unsafe_code)]

use core::cmp::Ordering;
use unicode::Codepoint;

/// Every codepoint in `first..=last` is `cells` wide.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Override {
    /// The first codepoint of the range. Wider than a codepoint, so that a
    /// user's numbers come back as they were given.
    pub first: i64,
    /// The last codepoint of the range.
    pub last: i64,
    /// The width of each.
    pub cells: u8,
}

/// Two ranges meet: the codepoint the later one starts at.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Overlap(pub i64);

/// The [`Override`]s in force, sorted and disjoint.
#[derive(Clone, Debug, Default)]
pub struct Overrides(Vec<Override>);

impl Overrides {
    /// None.
    pub const fn new() -> Self {
        Overrides(Vec::new())
    }

    /// The ranges of `rows`, which may come in any order but not overlap.
    ///
    /// # Errors
    /// [`Overlap`] when two of them do.
    pub fn from_ranges(mut rows: Vec<Override>) -> Result<Self, Overlap> {
        rows.sort_by_key(|r| r.first);
        for pair in rows.windows(2) {
            if pair[1].first <= pair[0].last {
                return Err(Overlap(pair[1].first));
            }
        }
        Ok(Overrides(rows))
    }

    /// The ranges, in order.
    pub fn ranges(&self) -> &[Override] {
        &self.0
    }

    /// The width chosen for `c`, if one was.
    pub fn cells(&self, c: Codepoint) -> Option<u8> {
        let c = i64::from(c.get());
        let at = self.0.binary_search_by(|r| {
            if r.last < c {
                Ordering::Less
            } else if r.first > c {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        });
        at.ok().map(|at| self.0[at].cells)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn row(first: i64, last: i64, cells: u8) -> Override {
        Override { first, last, cells }
    }

    #[test]
    fn a_codepoint_takes_its_ranges_width() {
        let table = Overrides::from_ranges(vec![row(0x300, 0x310, 1), row(0x100, 0x1ff, 2)]);
        let table = table.expect("the ranges are apart");
        assert_eq!(table.ranges()[0].first, 0x100);
        let cells = |c| table.cells(Codepoint::new(c));
        assert_eq!(cells(0xff), None);
        assert_eq!(cells(0x100), Some(2));
        assert_eq!(cells(0x1ff), Some(2));
        assert_eq!(cells(0x200), None);
        assert_eq!(cells(0x310), Some(1));
    }

    #[test]
    fn ranges_that_meet_are_refused() {
        let met = Overrides::from_ranges(vec![row(0x110, 0x120, 1), row(0x100, 0x110, 2)]);
        assert_eq!(met.map(|_| ()), Err(Overlap(0x110)));
    }
}
