//! Regular expressions in the editor: compiling a pattern into a program
//! and running it over a string or a buffer.
//!
//! The two engines -- a backtracker and a pike VM -- are the `regexp`
//! crate's (`crates/regexp`), which knows nothing of the editor: it asks a
//! host for the text, the character policy and the limits. This module is
//! that host and everything around the engines that is the editor's:
//!
//! - [`editor`] answers the engines' questions from a buffer, a window and
//!   the global options.
//! - [`api`] holds the programs, picks the engine from 'regexpengine' and a
//!   leading `\%#=`, falls back from the NFA engine to the backtracking one,
//!   and builds each match's context.
//! - [`error`] says what a compile refused, translated.
//! - [`skip`] finds where a delimited pattern ends, under 'cpoptions'.
//! - [`substitute`] and [`submatch`] are the substitution side.
//!
//! This file is what they share: the match structures the rest of the
//! editor holds, and the globals that stand in for the C file-scope statics
//! that outlive a match (the submatch snapshot, the previous replacement).

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::global_cell::GlobalCell;
use crate::memory::XString;
use crate::types::{ColNr, LPos, LineNr};
use crate::winlayer::Buf;
use core::ffi::{CStr, c_int, c_uint};
use core::ops::Range;
/// Last-pattern selectors and the regexp-engine/flag bits.
pub const RE_SEARCH: c_int = 0;
pub const RE_SUBST: c_int = 1;
pub const RE_BOTH: c_int = 2;
pub const RE_LAST: c_int = 2;

mod api;
mod editor;
mod error;
mod skip;
mod submatch;
mod substitute;

pub use self::api::*;
pub(crate) use self::editor::{EditorEnv, EditorHost};
pub(crate) use self::error::Refused;
pub(crate) use self::skip::*;
pub(crate) use self::submatch::*;
pub(crate) use self::substitute::*;
pub use ::regexp::{
    BtRegProg, CompileError, Engine, MAGIC_ALL, MAGIC_NONE, MAGIC_OFF, MAGIC_ON, Magic, NSUBEXP,
    NfaRegProg, RE_AUTO, RE_MAGIC, RE_NOBREAK, RE_STRICT, RE_STRING, REX_ALL, REX_SET, REX_USE,
    RegCompiler, bt_regcomp, char_delim, nfa_regcomp,
};
pub(crate) use ::regexp::{ExtMatch, ExtMatchIo, ExtMatchRef};

pub const REGSUB_BACKSLASH: c_uint = 4;
pub const REGSUB_MAGIC: c_uint = 2;
pub const REGSUB_COPY: c_uint = 1;

/// What `submatch()` answers about: the match a `\=` replacement is being
/// expanded against, as [`substitute`] found it before evaluating — taken
/// whole, so that a search or substitution the expression runs cannot
/// change what `submatch()` reports.
#[derive(Default, Debug)]
pub(crate) enum RegSubMatch {
    /// No substitution is evaluating an expression.
    #[default]
    None,
    /// A string match: the text each group matched, `None` for a group that
    /// did not match.
    Str([Option<Vec<u8>>; NSUBEXP as usize]),
    /// A buffer match: where each group starts and ends, the lines read
    /// back from `buf` when asked for.
    Buf {
        buf: Buf,
        firstlnum: LineNr,
        maxline: LineNr,
        startpos: [LPos; NSUBEXP as usize],
        endpos: [LPos; NSUBEXP as usize],
    },
}

/// 'regexpengine', and what a leading `\%#=` says.
pub const AUTOMATIC_ENGINE: c_uint = 0;
pub const BACKTRACKING_ENGINE: c_uint = 1;
pub const NFA_ENGINE: c_uint = 2;

const E_PATTERN_USES_MORE_MEMORY_THAN_MAXMEMPATTERN: &CStr =
    c"E363: Pattern uses more memory than 'maxmempattern'";
const E_SUBSTITUTE_NESTING_TOO_DEEP: &CStr = c"E1290: substitute nesting too deep";

/// The last `:substitute` replacement, after its own `~`s were expanded:
/// what the next `~` (and a `\~` in a pattern) stands for. `None` until a
/// substitution has run, and after one with an empty replacement.
static REG_PREV_SUB: GlobalCell<Option<XString>> = GlobalCell::new(None);
static CAN_F_SUBMATCH: GlobalCell<bool> = GlobalCell::new(false);
static RSM: GlobalCell<RegSubMatch> = GlobalCell::new(RegSubMatch::None);

pub type OptMagic = c_uint;
pub(crate) const OPTION_MAGIC_NOT_SET: OptMagic = 0;
pub(crate) const OPTION_MAGIC_OFF: OptMagic = 2;
pub(crate) const OPTION_MAGIC_ON: OptMagic = 1;

/// The low byte of `c`, as C's store of an `int` in a `char_u`.
#[inline(always)]
pub(crate) const fn low_byte(c: c_int) -> u8 {
    c.to_le_bytes()[0]
}

/// A pattern and where its groups landed in the string it last ran over.
///
/// Upstream's `startp`/`endp` are `char *` into the matched text, which
/// makes every holder of a `regmatch_T` a holder of a borrow nothing
/// spells: the text has to outlive the structure, and the compiler is not
/// told. Here they are **byte offsets into the line the match ran over**,
/// the same shape [`RegMMatch`]'s `startpos`/`endpos` have always had, and
/// the line comes back at the reading end — [`RegMatch::group_bytes`] takes
/// it, and the caller that has no line to hand has a bug the type now
/// shows.
///
/// A group the pattern never filled is `None`. After a match that failed
/// every group is `None`: upstream leaves the last attempt's pointers
/// lying in the structure, which is only ever read by mistake.
///
/// The structure owns its program (see [`OwnedProg`]): a match borrows it
/// from here and puts back whatever it ends up with.
#[derive(Debug)]
pub struct RegMatch {
    pub regprog: Option<OwnedProg>,
    /// Where each `\0`..`\9` group starts, and where it ends.
    pub starts: [Option<usize>; RE_GROUPS],
    pub ends: [Option<usize>; RE_GROUPS],
    pub rm_matchcol: ColNr,
    pub rm_ic: bool,
}

/// How many capture groups a match records: `\0` and `\1`..`\9`.
pub const RE_GROUPS: usize = 10;

impl RegMatch {
    /// A match structure for `regprog`, with no groups filled in yet.
    ///
    /// `regprog` may be `None`, which every caller that compiles a pattern
    /// into the structure afterwards relies on.
    pub const fn new(regprog: Option<OwnedProg>, ignore_case: bool) -> Self {
        RegMatch {
            regprog,
            starts: [None; RE_GROUPS],
            ends: [None; RE_GROUPS],
            rm_matchcol: ColNr::ZERO,
            rm_ic: ignore_case,
        }
    }

    /// The span group `no` covers, or `None` if the pattern never filled
    /// both of its ends.
    pub fn group(&self, no: usize) -> Option<Range<usize>> {
        Some(self.starts[no]?..self.ends[no]?)
    }

    /// Group `no`'s text, given the line the match ran over.
    ///
    /// `None` for a group that did not match; an empty slice for one that
    /// matched nothing, which is a different answer.
    pub fn group_bytes<'a>(&self, no: usize, line: &'a [u8]) -> Option<&'a [u8]> {
        let span = self.group(no)?;
        line.get(span)
    }

    /// Forget every group, as a failed match does.
    pub fn clear_groups(&mut self) {
        self.starts = [None; RE_GROUPS];
        self.ends = [None; RE_GROUPS];
    }
}
/// A pattern and where its groups landed in the buffer it last ran over:
/// line and column pairs. Owns its program, as [`RegMatch`] does; a clone
/// copies the program.
#[derive(Clone, Default, Debug)]
pub struct RegMMatch {
    pub regprog: Option<OwnedProg>,
    pub startpos: [LPos; 10],
    pub endpos: [LPos; 10],
    pub rmm_matchcol: ColNr,
    pub rmm_ic: c_int,
    pub rmm_maxcol: ColNr,
}

impl Default for RegMatch {
    fn default() -> Self {
        RegMatch::new(None, false)
    }
}
