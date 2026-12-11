//! [`RegCompiler`]: everything one pattern compile keeps while it runs.
//!
//! Upstream keeps this as some thirty file-scope statics — the pattern
//! cursor and its one-token lookbehind, what the pattern turned out to hold,
//! the backtracker's output cursor, the NFA's state counters — reset at the
//! start of every compile and read by every function of both compilers.
//! Here [`super::vim_regcomp`] makes one per engine attempt and passes it
//! down by `&mut`, so a compile that starts while another is in flight (a
//! pattern compiled from inside an error message, say, or from a `\=`
//! expression between two matches) gets fresh state by construction rather
//! than by everybody remembering to save and restore it.
//!
//! The fields fall in three groups: the reader (the cursor and what
//! [`super::parse`] keeps around it), the findings both engines record, and
//! each engine's own output — the backtracker's [`BtEmitter`] and the NFA's
//! postfix program and state counters.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int, c_uint};

use unicode::text::Joins;

use super::bt::BtEmitter;
use super::host::Env;
use super::nfa::Postfix;
use super::{MAGIC_OFF, MAGIC_ON, Magic, NSUBEXP, NfaState, RE_MAGIC, RE_STRICT, RE_STRING};

/// How deeply bracketed atoms may nest before a pattern is refused with
/// E74 rather than recursing the parser off the end of the stack.
pub(crate) const REG_MAX_PAREN_DEPTH: u32 = 1000;

/// One compile's state. See the module docs.
#[derive(Debug)]
pub struct RegCompiler<'p> {
    /// The pattern, and the flags the compile was asked for (`RE_MAGIC`,
    /// `RE_STRING`, `RE_STRICT`, `RE_AUTO`). Only ever read.
    pub(crate) pattern: &'p CStr,
    /// The pattern's bytes, its NUL included: what the cursor indexes. The
    /// terminator is part of the text because the parsers read it as a
    /// position -- the end of the pattern is a byte they test for.
    pub(crate) text: &'p [u8],
    /// The pattern's length in bytes, terminator excluded.
    pub(crate) pattern_len: usize,
    pub(crate) re_flags: c_int,

    // ---------------------------------------------------- the reader
    /// Where the parse has got to: an offset into [`RegCompiler::text`].
    pub(crate) cursor: usize,
    /// The token at the cursor, once [`super::peekchr`] has read it; -1
    /// before. A metacharacter is its byte minus 256.
    pub(crate) token: c_int,
    /// The two tokens before it, and the one [`super::ungetchr`] pushed back
    /// (-1 for none).
    pub(crate) prev_token: c_int,
    pub(crate) prev2_token: c_int,
    pub(crate) next_token: c_int,
    /// How many bytes the previous token took, which is how far
    /// [`super::ungetchr`] steps back.
    pub(crate) prev_token_len: usize,
    /// Is the cursor where a branch starts, so that `^` anchors and `*` is
    /// literal? And was the previous token?
    pub(crate) at_start: c_int,
    pub(crate) prev_at_start: c_int,
    /// How deep [`super::peekchr`]'s reparse of a `\x` escape is.
    pub(crate) escape_depth: c_int,
    /// The 'magic' level in force: the caller's, until a `\v`/`\m`/`\M`/`\V`
    /// changes it.
    pub(crate) magic: Magic,
    /// 'cpoptions' has `l`: `\t` and friends are literal inside `[]`.
    pub(crate) cpo_lit: bool,
    /// `RE_STRING`: `^` and `$` may match at a newline inside the text.
    pub(crate) string_match: c_int,
    /// `RE_STRICT`: a `[` without its `]` is an error, not a literal.
    pub(crate) strict: c_int,
    /// Which `\z` specials the pattern may use: `REX_SET` admits `\z(` (a
    /// syntax region's start pattern), `REX_USE` admits `\z1`..`\z9` (its
    /// skip and end patterns). The caller's, for the whole compile.
    pub(crate) extmatch: c_int,

    // ------------------------------------------- what the pattern holds
    /// The next `\(` group number, and the next `\z(` one.
    pub(crate) next_group: usize,
    pub(crate) next_zgroup: usize,
    /// How deeply the bracket parsers have recursed (vim 9.2.0815): past
    /// [`crate::REG_MAX_PAREN_DEPTH`] the pattern is refused before the
    /// stack runs out.
    pub(crate) paren_depth: u32,
    /// `\z(` groups were defined (`REX_SET`) or `\z1` used (`REX_USE`).
    pub(crate) has_z: c_int,
    /// The `RF_*` findings: `\c`, `\C`, `\Z`, and what the program needs.
    pub(crate) flags: c_uint,
    /// The pattern ends in a `\n` a search should take as end-of-line.
    pub(crate) had_eol: c_int,
    /// Which `\(` groups have closed, so that `\N` may refer to them.
    pub(crate) closed_groups: [u8; NSUBEXP as usize],
    /// A `\%[` member is being parsed: one atom, not a literal run.
    pub(crate) one_exactly: c_int,
    /// What `\k` and the other 'iskeyword' classes read.
    pub(crate) env: &'p dyn Env,

    // ------------------------------------------------ the backtracker
    pub(crate) code: BtEmitter,
    /// How many complex `\{n,m}` the program has; the matcher has ten
    /// counter slots.
    pub(crate) complex_braces: usize,

    // ------------------------------------------------------- the NFA
    /// Something only this engine handles was seen, so a wide `\{n,m}`
    /// must not hand the pattern to the backtracker.
    pub(crate) wants_nfa: bool,
    /// The pattern uses `\ze`, or a back-reference.
    pub(crate) has_zend: bool,
    pub(crate) has_backref: bool,
    pub(crate) post: Postfix,
    pub(crate) nfa: NfaStates,
}

/// The NFA program's states while [`super::nfa`]'s builder lays them out:
/// counted on the first pass, written on the second.
#[derive(Debug)]
pub(crate) struct NfaStates {
    /// How many the program needs.
    pub(crate) count: c_int,
    /// The states written so far, which the program takes over.
    pub(crate) states: Vec<NfaState>,
}

impl<'p> RegCompiler<'p> {
    /// A compiler over `pattern`, with the character classes reading `env`.
    ///
    /// Each engine's compiler starts by reading the flags and the host's
    /// policy afresh, so one compiler can be offered to both engines in
    /// turn.
    ///
    /// The compiler borrows `pattern` for as long as it lives: make one per
    /// compile and drop it afterwards.
    pub fn new(
        pattern: &'p CStr,
        re_flags: c_int,
        env: &'p dyn Env,
        extmatch: c_int,
    ) -> RegCompiler<'p> {
        RegCompiler {
            extmatch,
            pattern,
            text: pattern.to_bytes_with_nul(),
            pattern_len: pattern.count_bytes(),
            re_flags,
            cursor: 0,
            token: -1,
            prev_token: -1,
            prev2_token: -1,
            next_token: -1,
            prev_token_len: 0,
            at_start: 1,
            prev_at_start: 0,
            escape_depth: 0,
            magic: MAGIC_OFF,
            cpo_lit: false,
            string_match: 0,
            strict: 0,
            next_group: 1,
            next_zgroup: 1,
            paren_depth: 0,
            has_z: 0,
            flags: 0,
            had_eol: 0,
            closed_groups: [0; NSUBEXP as usize],
            one_exactly: 0,
            env,
            code: BtEmitter::new(),
            complex_braces: 0,
            wants_nfa: false,
            has_zend: false,
            has_backref: false,
            post: Postfix::new(),
            nfa: NfaStates {
                count: 0,
                states: Vec::new(),
            },
        }
    }

    /// Did the backtracking program outgrow its node offsets? Then
    /// [`crate::bt_regcomp`] refused the pattern, with
    /// [`crate::CompileError::TooLong`] unless something else was wrong
    /// with it first.
    pub fn too_long(&self) -> bool {
        self.code.too_long
    }

    /// The host's joining rule ([`Env::joins`]), as the cluster readers
    /// take it.
    pub(crate) fn joins(&self) -> impl Joins + use<'p> {
        let env = self.env;
        move |c1, c2| env.joins(c1, c2)
    }

    /// Put the reader at the start of the pattern with nothing found yet,
    /// the flags and 'cpoptions' read: how each engine's compiler starts.
    pub(crate) fn restart(&mut self) {
        self.cursor = 0;
        self.prev_token_len = 0;
        self.next_token = -1;
        self.prev_token = -1;
        self.prev2_token = -1;
        self.token = -1;
        self.at_start = 1;
        self.prev_at_start = 0;
        self.magic = if self.re_flags & RE_MAGIC != 0 {
            MAGIC_ON
        } else {
            MAGIC_OFF
        };
        self.string_match = self.re_flags & RE_STRING;
        self.strict = self.re_flags & RE_STRICT;
        self.cpo_lit = self.env.collection_backslash_literal();
        self.complex_braces = 0;
        self.next_group = 1;
        self.closed_groups = [0; NSUBEXP as usize];
        self.next_zgroup = 1;
        self.has_z = 0;
        self.flags = 0;
        self.had_eol = 0;
    }
}
