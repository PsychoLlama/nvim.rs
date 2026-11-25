//! Vim's regular expressions: the pattern language of `:help pattern`,
//! compiled by either of Vim's two engines -- a backtracker and a Pike VM
//! (NFA) -- and run over text the caller owns.
//!
//! The crate knows no editor. Whatever a match needs from one -- the lines
//! of a buffer, which characters make a word, where the cursor and the
//! marks are, whether the user has pressed CTRL-C -- it asks a [`Host`],
//! and there are two ways to use it.
//!
//! # Matching strings: [`Regex`]
//!
//! [`Regex`] is a pattern compiled against a [`PlainHost`], a host with
//! nothing behind it: ASCII keyword characters, Unicode case mapping, no
//! cursor and no interruptions. It picks the engine the way Vim does under
//! `regexpengine=0`, and matches a string the way `=~` does.
//!
//! ```
//! use regexp::Regex;
//!
//! let re = Regex::new(r"\<\(\a\+\)@\(\a\+\)\.com\>")?;
//! assert!(re.is_match("mail bram@vim.com today")?);
//!
//! let caps = re.captures("mail bram@vim.com today")?.unwrap();
//! assert_eq!(caps.get(0).unwrap().range(), 5..17);
//! assert_eq!(caps.get(1).unwrap().as_bytes(), b"bram");
//!
//! // Vim's syntax, not POSIX's: `\v` makes the punctuation magic, `\c`
//! // ignores case, `\zs` moves where the match starts.
//! let re = Regex::new(r"\v\cfoo\zs(bar|baz)+")?;
//! let found = re.find("FOObarBAZ!")?.unwrap();
//! assert_eq!(found.as_bytes(), b"barBAZ");
//!
//! let words: Vec<_> = Regex::new(r"\k\+")?
//!     .find_iter("one, two")
//!     .map(|m| m.map(|m| m.range()))
//!     .collect::<Result<_, _>>()?;
//! assert_eq!(words, [0..3, 5..8]);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Matching with a host of your own: the engines
//!
//! An editor implements [`Env`] (the character policy, which a compile
//! reads as well) and [`Host`] (one match's lines, positions and limits)
//! and drives the engines itself:
//!
//! 1. Compile: a [`RegCompiler`] over the pattern, given to [`bt_regcomp`]
//!    or [`nfa_regcomp`], answers a [`BtRegProg`] or an [`NfaRegProg`] --
//!    or a [`CompileError`], whose text [`render_error!`] spells once for
//!    any formatter. Which engine to ask is the caller's policy; [`Regex`]
//!    shows Vim's.
//! 2. Set up a match: a [`MatchSetup`] naming the host, made into a
//!    [`RegExec`] over a string ([`RegExec::for_string`]) or over the
//!    host's lines ([`RegExec::for_buffer`], or [`RegExec::for_lines`] and
//!    [`RegExec::seat`] to try line after line with one setup).
//! 3. Run it: [`bt_regexec`] or [`nfa_regexec`] with the context's handle
//!    ([`RegExec::rex`]) and a start column. The answer is how many lines
//!    the match spans, zero for none ([`NFA_TOO_EXPENSIVE`] is the NFA
//!    engine asking for the other one), and the groups are in the slots the
//!    context was given.
//!
//! The engines are generic over the host, so its answers on the
//! per-character path are direct calls. Lines are NUL-terminated slices:
//! the terminator is a position a pattern can match at.
//!
//! ```
//! use regexp::{
//!     ColNr, GroupSlots, LineNr, MatchSetup, PlainHost, RE_MAGIC, RE_STRING, RegCompiler,
//!     RegExec, nfa_regcomp, nfa_regexec,
//! };
//!
//! let host = PlainHost::new();
//! let mut compiler = RegCompiler::new(c"\\<w\\k*", RE_MAGIC | RE_STRING, &host, 0);
//! let program = nfa_regcomp(&mut compiler)?;
//!
//! let slots = GroupSlots::new();
//! let setup = MatchSetup {
//!     host: &host,
//!     ic: false,
//!     nobreak: true,
//!     ext_in: None,
//!     ext_out: None,
//!     zslots: None,
//! };
//! let exec = RegExec::for_string(setup, b"hello world\0", false, LineNr::ZERO, &slots);
//! assert_eq!(nfa_regexec(exec.rex(), &program, ColNr::ZERO), 1);
//! assert_eq!(exec.start(0).col, ColNr::new(6));
//! assert_eq!(exec.end(0).col, ColNr::new(11));
//! # Ok::<(), regexp::CompileError>(())
//! ```
//!
//! [`skip_regexp_at`] and its siblings find where a delimited pattern ends
//! (`/pat/`, `:s#pat#`) without compiling it.
//!
//! # Layout
//!
//! - `bt` is the backtracking engine and `nfa` the Pike VM; each has its
//!   own compiler and matcher.
//! - `parse` is the token reader both compilers parse through, `chars`
//!   and `equi_class` the character classes, `compiler` one compile's
//!   state, `error` what a compile refuses.
//! - `rex` is one match's state and the handle the engines thread down,
//!   `context` what both engines ask of the running match, `matchpos` the
//!   positions they save, `text` the multibyte readers and comparisons.
//! - `host` is the two traits; `plain` and `regex` are the high tier.

#![forbid(unsafe_code)]

mod ascii;
mod bt;
mod chars;
mod compiler;
mod context;
mod cstr;
mod defs;
mod equi_class;
mod error;
mod flags;
mod host;
mod matchpos;
mod narrow;
mod nfa;
mod parse;
mod plain;
mod regex;
mod rex;
mod text;

pub use ::pos::{ColNr, LPos, LineNr};

pub(crate) use self::ascii::{ESC, NL};
pub(crate) use self::bt::*;
pub(crate) use self::chars::*;
pub(crate) use self::compiler::*;
pub(crate) use self::context::*;
pub(crate) use self::defs::*;
pub(crate) use self::error::Compiled;
pub(crate) use self::flags::flag_set;
pub(crate) use self::matchpos::*;
pub(crate) use self::nfa::*;
pub(crate) use self::parse::*;
pub(crate) use self::rex::*;
pub(crate) use self::text::*;

pub use self::bt::{bt_regcomp, bt_regexec};
pub use self::compiler::RegCompiler;
pub use self::context::{ExtMatch, ExtMatchIo, ExtMatchRef, ExtOut};
pub use self::defs::{
    BtRegProg, MAGIC_ALL, MAGIC_NONE, MAGIC_OFF, MAGIC_ON, Magic, NFA_TOO_EXPENSIVE, NSUBEXP,
    RE_AUTO, RE_MAGIC, RE_NOBREAK, RE_STRICT, RE_STRING, REX_ALL, REX_SET, REX_USE, RF_HAD_EOL,
    RF_HASNL, RF_ICASE, RF_ICOMBINE, RF_LOOKBH, RF_NOICASE,
};
pub use self::error::{CompileError, Engine, Spelled};
pub use self::host::{CursorAt, Env, Host, Problem};
pub use self::nfa::{NfaRegProg, nfa_regcomp, nfa_regexec};
pub use self::parse::{
    MissingDelimiter, char_delim, skip_regexp_at, skip_regexp_copy, skip_regexp_err_at,
    skip_regexp_in_place, skip_regexp_magic,
};
pub use self::plain::PlainHost;
pub use self::regex::{CaptureMatches, Captures, Match, MatchError, Matches, Regex, RegexBuilder};
pub use self::rex::{GroupSlots, MatchSetup, RegExec, Rex, Slots};

/// A step that could not go on. Whoever answers it has already recorded
/// why, or the reason is the caller's to give.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Failed;
