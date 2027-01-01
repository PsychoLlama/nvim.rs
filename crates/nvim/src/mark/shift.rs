//! How a change of lines moves the line numbers below it.

#![forbid(unsafe_code)]

use crate::types::LineNr;

/// What becomes of the lines a [`LineShift`] names.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Inside {
    /// They are gone.
    Deleted,
    /// They go down this many lines, or up when negative.
    Moved(i32),
}

/// A change of lines, as everything that remembers a line number needs to
/// know it: what becomes of the lines `first..=last`, and how far those below
/// `last` move.
///
/// Built by what happened to the text, so that the range and the distance
/// below it come from one count.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct LineShift {
    pub(crate) first: LineNr,
    /// Less than `first` when the range is empty.
    pub(crate) last: LineNr,
    pub(crate) inside: Inside,
    pub(crate) after: i32,
}

impl LineShift {
    /// `count` lines are inserted above line `lnum`.
    pub(crate) fn insert_above(lnum: LineNr, count: i32) -> Self {
        Self::move_by(lnum, LineNr::MAX, count)
    }

    /// The `count` lines from `first` on are deleted.
    pub(crate) fn delete(first: LineNr, count: i32) -> Self {
        Self::replace(first, count, -count)
    }

    /// The `count` lines from `first` on give way to others, which makes the
    /// text `delta` lines longer.
    pub(crate) fn replace(first: LineNr, count: i32, delta: i32) -> Self {
        Self {
            first,
            last: first + count - 1,
            inside: Inside::Deleted,
            after: delta,
        }
    }

    /// The lines `first..=last` go down by `amount`, and no others.
    pub(crate) fn move_by(first: LineNr, last: LineNr, amount: i32) -> Self {
        Self {
            first,
            last,
            inside: Inside::Moved(amount),
            after: 0,
        }
    }

    /// Line `first` and all below go down by `delta`. Unlike
    /// [`insert_above`](Self::insert_above) this touches no line: an API
    /// splice leaves a window's top line at `first` where it is.
    pub(crate) fn below(first: LineNr, delta: i32) -> Self {
        Self {
            first,
            last: first - 1,
            inside: Inside::Moved(0),
            after: delta,
        }
    }

    /// Whether no line is named and none below moves.
    pub(crate) fn is_noop(self) -> bool {
        self.last < self.first && self.after == 0
    }

    /// Whether `lnum` is one of the lines named.
    #[inline(always)]
    pub(crate) fn covers(self, lnum: LineNr) -> bool {
        lnum >= self.first && lnum <= self.last
    }

    /// Where line `lnum` is now, or `None` when it is gone.
    #[inline(always)]
    pub(crate) fn apply(self, lnum: LineNr) -> Option<LineNr> {
        if self.covers(lnum) {
            match self.inside {
                Inside::Deleted => None,
                Inside::Moved(amount) => Some(lnum + amount),
            }
        } else if lnum > self.last {
            Some(lnum + self.after)
        } else {
            Some(lnum)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(shift: LineShift) -> Vec<Option<i32>> {
        (1..=5)
            .map(|lnum| shift.apply(LineNr::new(lnum)).map(LineNr::get))
            .collect()
    }

    #[test]
    fn delete_takes_its_lines_and_closes_the_gap() {
        let shift = LineShift::delete(LineNr::new(2), 2);
        assert_eq!(lines(shift), [Some(1), None, None, Some(2), Some(3)]);
    }

    #[test]
    fn insert_moves_the_line_it_is_above() {
        let shift = LineShift::insert_above(LineNr::new(3), 2);
        assert_eq!(lines(shift), [Some(1), Some(2), Some(5), Some(6), Some(7)]);
    }

    #[test]
    fn below_moves_what_insert_moves() {
        let at = LineNr::new(3);
        let below = lines(LineShift::below(at, 2));
        assert_eq!(below, lines(LineShift::insert_above(at, 2)));
    }

    #[test]
    fn replace_by_as_many_leaves_the_rest() {
        let shift = LineShift::replace(LineNr::new(2), 2, 0);
        assert_eq!(lines(shift), [Some(1), None, None, Some(4), Some(5)]);
        assert!(!shift.is_noop());
        assert!(LineShift::replace(LineNr::new(2), 0, 0).is_noop());
    }
}
