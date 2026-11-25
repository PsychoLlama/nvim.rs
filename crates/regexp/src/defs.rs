//! What the two engines share: the flags a compile is asked with and the
//! ones it finds, the 'magic' levels, the backtracking program and the
//! records its matcher stacks, and the small enumerations both engines
//! answer in. It holds no code to speak of.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int, c_uint};

use crate::matchpos::{Capture, MatchPos, SavedInput};
use crate::{ColNr, flag_set};

/// How many capture groups a match records: `\0` and `\1`..`\9`.
pub const NSUBEXP: c_uint = 10;

/// How much of a pattern is magic: `\V`, `\M`, `\m` and `\v`.
pub type Magic = c_uint;
pub const MAGIC_ALL: Magic = 4;
pub const MAGIC_ON: Magic = 3;
pub const MAGIC_OFF: Magic = 2;
pub const MAGIC_NONE: Magic = 1;

/// The caller's bound on how long an NFA match may run: how many steps
/// since the clock was last read. The deadline itself is the host's
/// ([`crate::Host::deadline_passed`]). The default is [`TimeBudget::NONE`].
#[derive(Copy, Clone, Default, Debug)]
pub(crate) struct TimeBudget {
    count: c_int,
}

impl TimeBudget {
    pub(crate) const NONE: TimeBudget = TimeBudget { count: 0 };

    /// Count a step; true once every `interval` of them, when the clock is
    /// worth reading.
    #[inline]
    pub(crate) fn tick(&mut self, interval: c_int) -> bool {
        self.count += 1;
        if self.count != interval {
            return false;
        }
        self.count = 0;
        true
    }
}

/// A backtracking program: what the compiler found out about the pattern,
/// and the node text itself.
#[derive(Clone, Debug)]
pub struct BtRegProg {
    /// The `RF_*` flags the compiler found.
    pub(crate) regflags: c_uint,
    /// The character every match starts with, or `NUL`.
    pub(crate) regstart: c_int,
    /// The pattern only matches at the start of a line.
    pub(crate) reganch: u8,
    /// A literal run every matching line holds: the offset of an `EXACTLY`
    /// operand in `program`.
    pub(crate) regmust: Option<usize>,
    /// Its length, which a match writes back (see `BtProg::regmlen`).
    pub(crate) regmlen: core::cell::Cell<c_int>,
    pub(crate) reghasz: u8,
    /// The nodes, `REGMAGIC` stamp first, as the parser wrote them.
    pub(crate) program: Vec<u8>,
}

impl BtRegProg {
    /// The `RF_*` flags the compiler found.
    #[inline]
    pub fn flags(&self) -> c_uint {
        self.regflags
    }

    /// Does the pattern define `\z(` groups ([`REX_SET`]) or use
    /// `\z1`..`\z9` ([`REX_USE`])? Zero for neither.
    #[inline]
    pub fn z_groups(&self) -> c_int {
        c_int::from(self.reghasz)
    }

    /// Is the program one the compiler wrote? Every one starts with a
    /// stamp, which a match checks before it runs.
    #[inline]
    pub fn is_stamped(&self) -> bool {
        self.program
            .first()
            .is_some_and(|&b| c_int::from(b) == REGMAGIC)
    }
}

/// The `\1`..`\9` captures one thread is carrying, and how many of them it
/// has reached. Only the entries below `in_use` mean anything.
#[derive(Copy, Clone, Debug)]
pub(crate) struct RegSub {
    pub(crate) in_use: c_int,
    pub(crate) list: [Capture; NSUBEXP as usize],
    /// Where a `:substitute` resumes scanning, which travels with group 0.
    pub(crate) orig_start_col: ColNr,
}
#[derive(Copy, Clone, Debug)]
pub(crate) struct RegSubs {
    pub(crate) norm: RegSub,
    pub(crate) synt: RegSub,
}

/// What [`crate::nfa_regexec`] answers when the pattern costs this engine
/// too much on this text: the caller recompiles for the backtracking engine
/// and runs that, if the program was compiled under the automatic choice.
pub const NFA_TOO_EXPENSIVE: c_int = -1;
pub(crate) const NFA_MAX_STATES: c_int = 100000;

#[derive(Debug, Default)]
pub(crate) struct ParseState {
    pub(crate) regparse: usize,
    pub(crate) prevchr_len: usize,
    pub(crate) curchr: c_int,
    pub(crate) prevchr: c_int,
    pub(crate) prevprevchr: c_int,
    pub(crate) nextchr: c_int,
    pub(crate) at_start: c_int,
    pub(crate) prev_at_start: c_int,
    pub(crate) regnpar: usize,
}
/// One decision the forward walk made, and what undoing it needs.
#[derive(Debug)]
pub(crate) struct RegItem {
    /// Which decision, and so which of the fields below mean anything.
    pub(crate) rs_state: RegState,
    /// The capture slot, the `\{n,m}` counter or the lookaround opcode's
    /// byte the state is about, depending on the state.
    pub(crate) rs_no: u8,
    /// The program node the frame was pushed for, as an offset into the
    /// program text.
    pub(crate) rs_scan: usize,
    /// What the frame has to put back. The capture states (`RS_MOPEN` and
    /// friends) saved the slot's old value and read [`SavedInput::pos`]
    /// alone; every other state saved the input position and reads both
    /// fields. Upstream made those two a union; they differ by one `int`.
    pub(crate) rs_saved: SavedInput,
}
pub(crate) type RegState = c_uint;
pub(crate) const RS_STAR_SHORT: RegState = 13;
pub(crate) const RS_STAR_LONG: RegState = 12;
pub(crate) const RS_BEHIND2: RegState = 11;
pub(crate) const RS_BEHIND1: RegState = 10;
pub(crate) const RS_NOMATCH: RegState = 9;
pub(crate) const RS_BRCPLX_SHORT: RegState = 8;
pub(crate) const RS_BRCPLX_LONG: RegState = 7;
pub(crate) const RS_BRCPLX_MORE: RegState = 6;
pub(crate) const RS_BRANCH: RegState = 5;
pub(crate) const RS_ZCLOSE: RegState = 4;
pub(crate) const RS_ZOPEN: RegState = 3;
pub(crate) const RS_MCLOSE: RegState = 2;
pub(crate) const RS_MOPEN: RegState = 1;
pub(crate) const RS_NOPEN: RegState = 0;
#[derive(Debug)]
pub(crate) struct RegStar {
    pub(crate) nextb: c_int,
    pub(crate) nextb_ic: c_int,
    pub(crate) count: i64,
    pub(crate) minval: i64,
    pub(crate) maxval: i64,
}
#[derive(Debug)]
pub(crate) struct RegBehind {
    pub(crate) save_after: SavedInput,
    pub(crate) save_behind: SavedInput,
    pub(crate) save_need_clear_subexpr: c_int,
    pub(crate) save_start: [MatchPos; 10],
    pub(crate) save_end: [MatchPos; 10],
}
pub(crate) const REGMAGIC: c_int = 0o234;
pub(crate) const MAX_LIMIT: c_int = 32767 << 16;
/// What a repeat operator allows of the atom before it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Multi {
    /// At most one: `\@`, `\=`, `\?`.
    One,
    /// Any number: `*`, `\+`, `\{`.
    Many,
}

/// What one step of a backtracking match decided: upstream's `RA_*`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Verdict {
    /// Something failed: abandon the whole match.
    Fail,
    /// Go on walking forward.
    Continue,
    /// Leave the forward walk: a frame was just pushed, and the backtracking
    /// loop decides what happens next.
    Break,
    /// The pattern matched.
    Match,
    /// This branch did not match: backtrack.
    NoMatch,
}

flag_set! {
    /// Which Latin-1 byte classes a byte belongs to -- upstream's `RI_*`,
    /// the bits [`RI_FLAGS`](crate::chars::RI_FLAGS) holds per byte. Both
    /// engines answer `\d`, `\w` and their kin by indexing that table and
    /// testing one of these.
    ///
    /// The word is the `i16` the table stores, which is what keeps a
    /// 256-entry table 512 bytes rather than a kilobyte.
    pub(crate) struct ByteClass: i16;

    const DIGIT = 0x1;
    const HEX = 0x2;
    const OCTAL = 0x4;
    const WORD = 0x8;
    /// A byte a keyword may *start* with: `\h`, which is `\w` without the
    /// digits.
    const HEAD = 0x10;
    const ALPHA = 0x20;
    const LOWER = 0x40;
    const UPPER = 0x80;
    /// Space and tab only. Set by hand after the table is built, because
    /// neither is in any of the ranges above.
    const WHITE = 0x100;
}
pub(crate) const REGEXP_INRANGE: &CStr = c"]^-n\\";
pub(crate) const REGEXP_ABBR: &CStr = c"nrtebdoxuU";

// What a compile found (`BtRegProg::flags`, `NfaRegProg::flags`).
/// The pattern holds `\c`: ignore case whatever the caller asked.
pub const RF_ICASE: c_int = 1;
/// The pattern holds `\C`: match case whatever the caller asked.
pub const RF_NOICASE: c_int = 2;
/// The pattern can match a line break.
pub const RF_HASNL: c_int = 4;
/// The pattern holds `\Z`: ignore differences in combining characters.
pub const RF_ICOMBINE: c_int = 8;
/// The pattern uses a look-behind.
pub const RF_LOOKBH: c_int = 16;
/// The pattern ended in a `\n` a search takes as "at the end of the line".
pub const RF_HAD_EOL: c_uint = 32;

pub(crate) const REG_NOPAREN: c_int = 0;
pub(crate) const REG_PAREN: c_int = 1;
pub(crate) const REG_ZPAREN: c_int = 2;
pub(crate) const REG_NPAREN: c_int = 3;
pub(crate) const HASWIDTH: c_int = 0x1;
pub(crate) const SIMPLE: c_int = 0x2;
pub(crate) const SPSTART: c_int = 0x4;
pub(crate) const HASNL: c_int = 0x8;
pub(crate) const HASLOOKBH: c_int = 0x10;
pub(crate) const WORST: c_int = 0;
pub(crate) const REGSTACK_INITIAL: c_int = 2048;
pub(crate) const BACKPOS_INITIAL: c_int = 64;
/// How far a postponed lookaround has got -- upstream's `NFA_PIM_*`, which
/// share the `NFA_` prefix with the opcodes and are a different family.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum PimResult {
    /// The thread carries no postponed lookaround.
    Unused,
    /// One is postponed and has not been run.
    Todo,
    /// It ran and matched.
    Match,
    /// It ran and did not match.
    NoMatch,
}
pub(crate) const ADDSTATE_HERE_OFFSET: c_int = 10;

// What a compile is asked with ([`crate::RegCompiler::new`]).
/// 'magic' is on: the pattern starts at [`MAGIC_ON`] rather than
/// [`MAGIC_OFF`].
pub const RE_MAGIC: c_int = 1;
/// The pattern runs over a string: `^` and `$` also match at a line break
/// inside it.
pub const RE_STRING: c_int = 2;
/// A `[` without its `]` is an error rather than a literal.
pub const RE_STRICT: c_int = 4;
/// The engine was chosen automatically: the NFA compiler may decline a
/// pattern it would compile badly ([`crate::CompileError::Declined`]).
pub const RE_AUTO: c_int = 8;
/// The match must not let the user interrupt it
/// ([`crate::MatchSetup::nobreak`]).
pub const RE_NOBREAK: c_int = 16;

// Which `\z` specials a pattern may use, and which it turned out to.
/// `\z(` groups: a syntax region's start pattern.
pub const REX_SET: c_int = 1;
/// `\z1`..`\z9`: a syntax region's skip and end patterns.
pub const REX_USE: c_int = 2;
pub const REX_ALL: c_int = REX_SET | REX_USE;

/// How many start columns may be tried between two reads of the caller's
/// time limit.
pub(crate) const TIME_CHECK_INTERVAL: c_int = 20;
