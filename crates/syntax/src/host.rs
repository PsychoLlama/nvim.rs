//! What the syntax engine asks of the editor around it.
//!
//! The engine parses one buffer's lines with one block of syntax items; it
//! owns neither. A [`Host`] is the pair, as a small `Copy` value the parser
//! keeps between calls: it reaches the block by counted borrows (the engine
//! takes one for a few fields and lets go before matching, which reads the
//! buffer the block may live in), and the lines by copying or visiting them.
//!
//! Everything else the engine needs from outside -- the regexp, the screen
//! height that sizes its cache, the interrupt poll, the highlight table --
//! is a method here too, so the engine names no editor type.

#![forbid(unsafe_code)]

use core::ffi::c_int;
use core::ops::{Deref, DerefMut};

use pos::{ColNr, LPos, LineNr};
use regexp::ExtMatchIo;

use crate::Block;
use unicode::{Codepoint, WordSet};

/// The buffer and syntax block a parse is about, and the editor services the
/// engine uses while parsing them.
///
/// The value is copied freely (the parser hands out a copy per use, so no
/// borrow of the parser is held across a call into it): it should be a few
/// handles.
pub trait Host: Copy + core::fmt::Debug {
    /// A compiled pattern, which the engine keeps in its block and hands
    /// back to [`Host::exec`].
    type Prog;
    /// A counted borrow of the block.
    type Read: Deref<Target = Block<Self::Prog>>;
    /// An exclusive borrow of the block.
    type Edit: DerefMut<Target = Block<Self::Prog>>;

    /// Borrow the block. Held briefly: never across another call here.
    fn read(self) -> Self::Read;
    /// Borrow the block exclusively. Held briefly, as [`Host::read`].
    fn edit(self) -> Self::Edit;

    /// Whether `self` and `other` parse the same block in the same buffer:
    /// a parse state built for one is good for the other.
    fn same_target(self, other: Self) -> bool;
    /// An identity of the buffer, which the parser's copy of a line is
    /// tagged with.
    fn buffer_key(self) -> i32;
    /// The buffer's change counter.
    fn changedtick(self) -> i64;
    /// How many lines the buffer has.
    fn line_count(self) -> LineNr;
    /// Call `f` with line `lnum`'s bytes (no NUL).
    fn with_line<R>(self, lnum: LineNr, f: impl FnOnce(&[u8]) -> R) -> R;
    /// The length of line `lnum`.
    fn line_len(self, lnum: LineNr) -> ColNr;
    /// 'synmaxcol': no item starts at or after this column. Zero for none.
    fn synmaxcol(self) -> i64;
    /// The buffer's own keyword characters ('iskeyword').
    fn words(self) -> WordSet;
    /// The keyword characters `:syntax iskeyword` set for the block, which
    /// the patterns and keywords match with instead; `None` when it set
    /// none.
    fn syntax_words(self) -> Option<WordSet>;
    /// `keyword` case-folded, in at most `room - 1` bytes: how a keyword
    /// defined under `:syntax case ignore` is looked up.
    fn fold_keyword(self, keyword: &[u8], room: usize) -> Vec<u8>;
    /// Whether two characters join into one cluster beyond Unicode's rules
    /// (the editor's Arabic shaping).
    fn joins(self, one: Codepoint, two: Codepoint) -> bool;

    /// The length of the cluster at the start of `bytes`, a C string's: 0 at
    /// a NUL or the end.
    #[inline(always)]
    fn cluster_len(self, bytes: &[u8]) -> usize {
        unicode::text::cluster_len_in(unicode::text::CBytes(bytes), 0, move |a, b| {
            self.joins(a, b)
        })
    }

    /// How far back from byte `at` of `text` the cluster covering it starts.
    #[inline(always)]
    fn head_off(self, text: &[u8], at: usize) -> usize {
        unicode::text::head_off_in(text, at, move |a, b| self.joins(a, b))
    }

    /// The attribute number of highlight group `id`.
    fn attr_of(self, id: c_int) -> i32;
    /// The screen height, which sizes the state cache.
    fn rows(self) -> i32;
    /// The redraw counter, which ages cache entries.
    fn display_tick(self) -> u64;
    /// Poll for an interrupt: whether the user asked to stop.
    fn interrupted(self) -> bool;
    /// Whether `:syntime on` is in effect.
    fn timing(self) -> bool;
    /// A clock for `:syntime`, in the unit its totals are kept in.
    fn now(self) -> u64;

    /// Run the compiled pattern `prog` in the buffer as `search` says.
    ///
    /// `prog` may come back `None`: the regexp gave up on it.
    fn exec(self, prog: &mut Option<Self::Prog>, search: Search<'_>) -> Exec;

    /// Whether line `lnum` is inside a C comment that started no more than
    /// `maxlines` lines up: `:syntax sync ccomment`.
    fn in_c_comment(self, lnum: LineNr, maxlines: c_int) -> bool;
}

/// How [`Host::exec`] is to run a pattern.
#[derive(Debug)]
pub struct Search<'a> {
    /// The line the match starts in, and the column to try from.
    pub lnum: LineNr,
    pub col: ColNr,
    /// Ignore case (`:syntax case ignore`), when the pattern does not say.
    pub ignore_case: bool,
    /// Give up past this column of the first line; zero for no limit.
    pub maxcol: ColNr,
    /// Give up at this time ('redrawtime'), on [`Host::now`]'s clock.
    pub deadline: Option<u64>,
    /// The keyword characters `\k` and `\<` read.
    pub words: WordSet,
    /// The `\z1`..`\z9` text to refer to, and where to put `\z(` captures.
    pub io: ExtMatchIo<'a>,
}

/// What [`Host::exec`] found.
#[derive(Debug)]
pub struct Exec {
    /// Where the match starts and ends, in buffer lines: `None` for no
    /// match.
    pub found: Option<Found>,
    /// The deadline passed before the regexp was done.
    pub timed_out: bool,
}

/// Where a match starts and ends.
#[derive(Clone, Copy, Debug)]
pub struct Found {
    pub start: LPos,
    pub end: LPos,
}

impl Found {
    /// Line 0, column 0 at both ends: what a failed match leaves.
    pub const NONE: Found = Found {
        start: LPos {
            lnum: LineNr::ZERO,
            col: ColNr::ZERO,
        },
        end: LPos {
            lnum: LineNr::ZERO,
            col: ColNr::ZERO,
        },
    };
}
