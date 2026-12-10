//! What the last search left behind.
//!
//! [`SearchState`] is upstream's `SearchState Search`: `SEARCH_HL_MATCH` and
//! the `SEARCH_MATCH_*` pair are the range `:s` and incsearch ask the
//! drawing code to light up; `SEARCH_FIRST_LINE` and `SEARCH_LAST_LINE`
//! bound the incsearch preview. `NO_HLSEARCH` is `'hlsearch'` switched off
//! for this search only (what `:nohlsearch` sets), `NO_SMARTCASE` the same
//! for `'smartcase'`, and `SEARCH_CMDLEN` how long the last search command
//! was. `MAGIC_OVERRULED`, outside the record as it is upstream, records
//! that the pattern itself said `\v` or `\V`.
#![forbid(unsafe_code)]

use crate::global_cell::{GlobalCell, state_record};
use crate::os::libc::int64_t;
use crate::regexp::{OPTION_MAGIC_NOT_SET, OptMagic};
use crate::types::ProfTime;
use crate::types::{ColNr, LineNr};
use core::ffi::c_int;

state_record! {
    /// The search and highlight engine's state between searches. See the
    /// [module docs](self).
    #[derive(Clone)]
    pub(crate) struct SearchState in SEARCH as SearchField;

    /// Highlight the match, starting at the cursor.
    pub(crate) SEARCH_HL_MATCH: bool = false;
    /// Lines after the match's first (0 for a match within one line).
    pub(crate) SEARCH_MATCH_LINES: i32 = 0;
    /// The column just after the match, in its last line.
    pub(crate) SEARCH_MATCH_ENDCOL: ColNr = ColNr::ZERO;
    /// The first line of a `:{first},{last}s/pat` range.
    pub(crate) SEARCH_FIRST_LINE: LineNr = LineNr::ZERO;
    /// Its last line: `MAXLNUM`, spelled as the type's own maximum (the two
    /// are the same number, and saying it this way needs no cast).
    pub(crate) SEARCH_LAST_LINE: LineNr = LineNr::MAX;
    /// Don't use 'smartcase' once.
    pub(crate) NO_SMARTCASE: bool = false;
    /// The length of the previous search command.
    pub(crate) SEARCH_CMDLEN: c_int = 0;
    /// Don't use 'hlsearch' for now (`:nohlsearch`).
    pub(crate) NO_HLSEARCH: bool = false;
}

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the save and restore around a nested command")
)]
impl SearchState {
    /// The whole state, to put back with [`restore`](Self::restore).
    pub(crate) fn snapshot() -> Self {
        SEARCH.with(Self::clone)
    }

    /// Make `self` the state again.
    pub(crate) fn restore(self) {
        SEARCH.set(self);
    }
}

pub(crate) static MAGIC_OVERRULED: GlobalCell<OptMagic> = GlobalCell::new(OPTION_MAGIC_NOT_SET);

#[derive(Copy, Clone, Debug)]
pub(crate) struct SearchOffset {
    pub dir: ::core::ffi::c_char,
    pub line: bool,
    pub end: bool,
    pub off: int64_t,
}
/// What a caller of `searchit` may add: a line to stop after, a deadline,
/// and the two answers -- whether the deadline was passed, and whether the
/// search wrapped around the end of the buffer.
#[derive(Default, Debug)]
pub(crate) struct SearchItArg<'a> {
    /// Stop after this line, when it is not zero.
    pub sa_stop_lnum: LineNr,
    /// Give up at this time.
    pub sa_tm: Option<&'a ProfTime>,
    /// Set when `sa_tm` was passed.
    pub sa_timed_out: bool,
    /// Set when the search wrapped around.
    pub sa_wrapped: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::global_cell::editor_state_lock;

    #[test]
    fn a_snapshot_puts_the_whole_search_state_back() {
        let _lock = editor_state_lock();
        let outer = SearchState::snapshot();
        SEARCH_FIRST_LINE.set(LineNr::new(5));
        NO_HLSEARCH.set(!outer.NO_HLSEARCH);
        let inner = SearchState::snapshot();

        outer.clone().restore();
        assert_eq!(SEARCH_FIRST_LINE.get(), outer.SEARCH_FIRST_LINE);
        assert_eq!(NO_HLSEARCH.get(), outer.NO_HLSEARCH);

        inner.restore();
        assert_eq!(SEARCH_FIRST_LINE.get(), LineNr::new(5));
        assert_eq!(NO_HLSEARCH.get(), !outer.NO_HLSEARCH);
        outer.restore();
    }
}
