//! [`Regex`]: a compiled pattern matched against strings, with no editor
//! behind it.
//!
//! This is the crate's high tier, built on the low one the way an editor
//! builds on it: a compile through one of the two compilers, a
//! [`PlainHost`] for the engines' questions, and the engine choice Vim
//! makes under `regexpengine=0`.

#![forbid(unsafe_code)]

use core::cell::OnceCell;
use core::ffi::{CStr, c_int};
use core::fmt;
use core::ops::Range;
use std::ffi::CString;

use crate::{
    BtRegProg, ColNr, CompileError, Engine, GroupSlots, LineNr, MAGIC_ALL, MAGIC_NONE, MAGIC_ON,
    Magic, MatchSetup, NFA_TOO_EXPENSIVE, NSUBEXP, NfaRegProg, PlainHost, Problem, RE_AUTO,
    RE_MAGIC, RE_STRICT, RE_STRING, RegCompiler, RegExec, bt_regcomp, bt_regexec, nfa_regcomp,
    nfa_regexec,
};

/// How many groups a match has: the whole match and `\1`..`\9`.
const GROUPS: usize = NSUBEXP as usize;

/// A compiled pattern.
///
/// The syntax is Vim's (`:help pattern`), 'magic' unless the builder or
/// the pattern (`\v`, `\m`, `\M`, `\V`) says otherwise. A subject is matched
/// the way Vim's `=~` and `matchstr()` match a string: it is one line, `^`
/// and `$` are its two ends, and a line break in it is a character that
/// `\n` matches.
///
/// ```
/// use regexp::Regex;
///
/// let re = Regex::new(r"\(\d\+\)-\(\d\+\)")?;
/// let caps = re.captures("pages 12-34.")?.expect("a match");
/// assert_eq!(caps.get(0).unwrap().range(), 6..11);
/// assert_eq!(caps.get(1).unwrap().as_bytes(), b"12");
/// assert_eq!(caps.get(2).unwrap().as_bytes(), b"34");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # The engine
///
/// Unless one is named ([`RegexBuilder::engine`], or a leading `\%#=1` or
/// `\%#=2` in the pattern), the NFA engine is tried first and the
/// backtracking engine takes over where Vim would have it take over: when
/// the NFA compiler declines the pattern, or when a match finds the pattern
/// too expensive for it on the text at hand. The second happens at most
/// once: from then on the `Regex` matches with the backtracking program.
///
/// # Text
///
/// Patterns and subjects are bytes, read as UTF-8 that is allowed to be
/// wrong: a byte that starts no sequence is a character of its own. Both
/// are C strings to the engines, so each ends at its first NUL byte.
///
/// # Threads
///
/// A `Regex` keeps scratch storage between matches and is neither `Sync`
/// nor `Send`: compile one in each thread that matches.
#[derive(Clone, Debug)]
pub struct Regex {
    /// The pattern as it was compiled: any `\%#=` prefix taken off and the
    /// builder's magic level put in front.
    pattern: CString,
    flags: c_int,
    ignore_case: bool,
    max_pattern_kb: i64,
    /// The NFA program, unless the backtracking engine was named or the
    /// NFA compiler declined.
    nfa: Option<NfaRegProg>,
    /// May a match hand the pattern to the backtracking engine?
    automatic: bool,
    /// The backtracking program, once there is one: from the start when
    /// that engine compiled the pattern, or when a match asked for it.
    /// `Some(None)` is a recompile that failed: the NFA program stays.
    bt: OnceCell<Option<BtRegProg>>,
}

/// Options for compiling a [`Regex`].
///
/// ```
/// use regexp::{Engine, MAGIC_ALL, Regex};
///
/// let re = Regex::builder()
///     .ignore_case(true)
///     .magic(MAGIC_ALL)
///     .engine(Some(Engine::Backtracking))
///     .build(r"(foo|bar)+$")?;
/// assert!(re.is_match("xFooBAR")?);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug)]
pub struct RegexBuilder {
    ignore_case: bool,
    engine: Option<Engine>,
    magic: Magic,
    strict: bool,
    max_pattern_kb: i64,
}

impl Default for RegexBuilder {
    fn default() -> RegexBuilder {
        RegexBuilder {
            ignore_case: false,
            engine: None,
            magic: MAGIC_ON,
            strict: false,
            max_pattern_kb: PlainHost::DEFAULT_MAX_PATTERN_KB,
        }
    }
}

impl RegexBuilder {
    /// Ignore case, as 'ignorecase' does: a `\C` in the pattern still
    /// overrides it, and a `\c` asks for it whatever is set here.
    pub fn ignore_case(&mut self, yes: bool) -> &mut RegexBuilder {
        self.ignore_case = yes;
        self
    }

    /// Name the engine, or `None` (the default) for the automatic choice.
    /// A `\%#=1` or `\%#=2` at the start of the pattern overrides this.
    pub fn engine(&mut self, engine: Option<Engine>) -> &mut RegexBuilder {
        self.engine = engine;
        self
    }

    /// How much of the pattern is magic to begin with: [`MAGIC_ALL`]
    /// (`\v`), [`MAGIC_ON`] (`\m`, the default), [`crate::MAGIC_OFF`]
    /// (`\M`) or [`MAGIC_NONE`] (`\V`). The pattern can still switch.
    pub fn magic(&mut self, level: Magic) -> &mut RegexBuilder {
        self.magic = level.clamp(MAGIC_NONE, MAGIC_ALL);
        self
    }

    /// Refuse a `[` without its `]`, which is otherwise an ordinary `[`.
    pub fn strict(&mut self, yes: bool) -> &mut RegexBuilder {
        self.strict = yes;
        self
    }

    /// How much memory one match may use, in KiB ('maxmempattern'). A
    /// match that needs more fails with [`Problem::OutOfMemory`].
    pub fn max_pattern_kb(&mut self, kb: i64) -> &mut RegexBuilder {
        self.max_pattern_kb = kb;
        self
    }

    /// Compile `pattern` with these options.
    pub fn build<P: AsRef<[u8]> + ?Sized>(&self, pattern: &P) -> Result<Regex, CompileError> {
        let mut text = pattern.as_ref();
        if let Some(nul) = text.iter().position(|&b| b == 0) {
            text = &text[..nul];
        }
        // A leading `\%#=N` names the engine, as it does to Vim; anything
        // else after the `=` is left for the compilers to refuse.
        let mut engine = self.engine;
        let mut automatic = engine.is_none();
        if let Some(rest) = text.strip_prefix(b"\\%#=")
            && let Some((choice @ (b'0' | b'1' | b'2'), rest)) = rest.split_first()
        {
            (engine, automatic) = match choice {
                b'1' => (Some(Engine::Backtracking), false),
                b'2' => (Some(Engine::Nfa), false),
                _ => (None, true),
            };
            text = rest;
        }
        // The two outer levels have no flag: they are spelled in front.
        let prefix: &[u8] = match self.magic {
            MAGIC_ALL => b"\\v",
            MAGIC_NONE => b"\\V",
            _ => b"",
        };
        let pattern = CString::new([prefix, text].concat()).expect("cut at the first NUL");
        let flags = RE_STRING
            | if self.magic >= MAGIC_ON { RE_MAGIC } else { 0 }
            | if self.strict { RE_STRICT } else { 0 };

        let env = PlainHost::new();
        let bt_compile = || bt_regcomp(&mut RegCompiler::new(&pattern, flags, &env, 0));
        let (nfa, bt) = if engine == Some(Engine::Backtracking) {
            (None, Some(bt_compile()?))
        } else {
            let auto = if automatic { RE_AUTO } else { 0 };
            match nfa_regcomp(&mut RegCompiler::new(&pattern, flags | auto, &env, 0)) {
                Ok(mut nfa) => {
                    nfa.set_automatic(automatic);
                    (Some(nfa), None)
                }
                // Declined, under the automatic choice: the pattern is one
                // the other engine compiles better.
                Err(CompileError::Declined) if automatic => (None, Some(bt_compile()?)),
                Err(err) => return Err(err),
            }
        };
        Ok(Regex {
            pattern,
            flags,
            ignore_case: self.ignore_case,
            max_pattern_kb: self.max_pattern_kb,
            nfa,
            automatic,
            bt: bt.map(|bt| OnceCell::from(Some(bt))).unwrap_or_default(),
        })
    }
}

/// A match that could not be run to an answer: what the engine found wrong
/// that is not the text's doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchError(Problem);

impl MatchError {
    /// What went wrong.
    pub fn problem(&self) -> Problem {
        self.0
    }
}

impl fmt::Display for MatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Problem::OutOfMemory => f.write_str("the pattern uses more memory than its limit"),
            Problem::Corrupt | Problem::CorruptInternal => f.write_str("corrupted regexp program"),
            Problem::Null => f.write_str("a match was asked for without a program or a line"),
            Problem::BraceLimits => f.write_str("a repeat's limits with nothing to limit"),
            Problem::InvalidClass(class) => write!(f, "invalid character class: {class}"),
        }
    }
}

impl core::error::Error for MatchError {}

/// Where each group of one match landed, as byte offsets into the subject.
type Spans = [Option<(usize, usize)>; GROUPS];

impl Regex {
    /// Compile `pattern`: 'magic', case-sensitive, the engine chosen
    /// automatically. See [`Regex::builder`] for anything else.
    pub fn new<P: AsRef<[u8]> + ?Sized>(pattern: &P) -> Result<Regex, CompileError> {
        RegexBuilder::default().build(pattern)
    }

    /// Options to compile a pattern with.
    pub fn builder() -> RegexBuilder {
        RegexBuilder::default()
    }

    /// The pattern as it was compiled: without a `\%#=` prefix, and with
    /// the builder's `\v` or `\V` in front.
    pub fn as_cstr(&self) -> &CStr {
        &self.pattern
    }

    /// Which engine the next match runs on.
    pub fn engine(&self) -> Engine {
        match (self.bt.get(), &self.nfa) {
            (Some(Some(_)), _) | (_, None) => Engine::Backtracking,
            _ => Engine::Nfa,
        }
    }

    /// Does the pattern match anywhere in `text`?
    pub fn is_match<T: AsRef<[u8]> + ?Sized>(&self, text: &T) -> Result<bool, MatchError> {
        let line = Line::new(text.as_ref());
        Ok(self.exec(&line.terminated, 0)?.is_some())
    }

    /// [`Regex::is_match`] of a C string, which is matched where it is
    /// instead of in a terminated copy.
    pub fn is_match_cstr(&self, text: &CStr) -> Result<bool, MatchError> {
        Ok(self.exec(text.to_bytes_with_nul(), 0)?.is_some())
    }

    /// The first match in `text`.
    pub fn find<'t, T: AsRef<[u8]> + ?Sized>(
        &self,
        text: &'t T,
    ) -> Result<Option<Match<'t>>, MatchError> {
        Ok(self.captures(text)?.and_then(|caps| caps.get(0)))
    }

    /// The first match in `text` and what each of its groups matched.
    pub fn captures<'t, T: AsRef<[u8]> + ?Sized>(
        &self,
        text: &'t T,
    ) -> Result<Option<Captures<'t>>, MatchError> {
        let line = Line::new(text.as_ref());
        let spans = self.exec(&line.terminated, 0)?;
        Ok(spans.map(|spans| Captures {
            text: line.text,
            spans,
        }))
    }

    /// Every match in `text`, left to right, none overlapping another. An
    /// empty match is not reported where the match before it ended, so
    /// `x*` finds `"x"`, then nothing at 1, then the empty strings at 2 and
    /// 3 of `"xab"` -- the places `:s/x*/-/g` puts a `-`.
    pub fn find_iter<'r, 't, T: AsRef<[u8]> + ?Sized>(&'r self, text: &'t T) -> Matches<'r, 't> {
        Matches(self.captures_iter(text))
    }

    /// [`Regex::find_iter`], with each match's groups.
    pub fn captures_iter<'r, 't, T: AsRef<[u8]> + ?Sized>(
        &'r self,
        text: &'t T,
    ) -> CaptureMatches<'r, 't> {
        CaptureMatches {
            regex: self,
            line: Line::new(text.as_ref()),
            at: Some(0),
            last_end: None,
        }
    }

    /// Run the program over `line`, which ends in its only NUL, from byte
    /// `col`: where the groups landed, or `None` for no match.
    fn exec(&self, line: &[u8], col: usize) -> Result<Option<Spans>, MatchError> {
        let host = PlainHost::with_max_pattern_kb(self.max_pattern_kb);
        let col = ColNr::try_from(col).unwrap_or(ColNr::MAX);
        let slots = GroupSlots::new();
        let run = || {
            let setup = MatchSetup {
                host: &host,
                ic: self.ignore_case,
                // Nobody is there to interrupt.
                nobreak: true,
                ext_in: None,
                ext_out: None,
                zslots: None,
            };
            let ctx = RegExec::for_string(setup, line, true, LineNr::ZERO, &slots);
            match (self.bt.get(), &self.nfa) {
                (Some(Some(bt)), _) => bt_regexec(ctx.rex(), bt, col).get(),
                (_, Some(nfa)) => nfa_regexec(ctx.rex(), nfa, col),
                (_, None) => unreachable!("a pattern compiles to one program or the other"),
            }
        };
        let mut result = run();
        if result == NFA_TOO_EXPENSIVE && self.automatic && self.bt.get().is_none() {
            // The NFA engine gave the pattern up: the backtracking one has
            // it from here on. A recompile that fails keeps the program
            // there is, and this match found nothing.
            let recompiled =
                bt_regcomp(&mut RegCompiler::new(&self.pattern, self.flags, &host, 0)).ok();
            if self.bt.get_or_init(|| recompiled).is_some() {
                host.take_problem();
                result = run();
            }
        }
        if let Some(problem) = host.take_problem() {
            return Err(MatchError(problem));
        }
        if result <= 0 {
            return Ok(None);
        }
        let (starts, ends) = (slots.starts.get(), slots.ends.get());
        let mut spans: Spans = [None; GROUPS];
        for (no, span) in spans.iter_mut().enumerate() {
            let offset = |pos: crate::LPos| {
                (pos.lnum >= LineNr::ZERO).then(|| usize::try_from(pos.col).unwrap_or(0))
            };
            *span = offset(starts[no])
                .zip(offset(ends[no]))
                // A `\ze` before the `\zs` ends a match before it starts:
                // nothing matched, where it starts.
                .map(|(start, end)| (start, end.max(start)));
        }
        Ok(Some(spans))
    }
}

/// A subject as the caller gave it and as the engines read it.
#[derive(Debug)]
struct Line<'t> {
    /// The subject up to its first NUL: what offsets index.
    text: &'t [u8],
    /// The same bytes, terminated.
    terminated: Vec<u8>,
}

impl<'t> Line<'t> {
    fn new(text: &'t [u8]) -> Line<'t> {
        let text = &text[..text.iter().position(|&b| b == 0).unwrap_or(text.len())];
        let mut terminated = Vec::with_capacity(text.len() + 1);
        terminated.extend_from_slice(text);
        terminated.push(0);
        Line { text, terminated }
    }
}

/// One match, or one group of it: a range of the subject.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Match<'t> {
    text: &'t [u8],
    start: usize,
    end: usize,
}

impl<'t> Match<'t> {
    /// The byte offset the match starts at.
    pub fn start(&self) -> usize {
        self.start
    }

    /// The byte offset just past the match.
    pub fn end(&self) -> usize {
        self.end
    }

    /// The bytes of the subject the match covers.
    pub fn range(&self) -> Range<usize> {
        self.start..self.end
    }

    /// Did the match consume nothing?
    pub fn is_empty(&self) -> bool {
        self.start == self.end
    }

    /// The matched text.
    pub fn as_bytes(&self) -> &'t [u8] {
        &self.text[self.start..self.end]
    }
}

/// One match and what its groups matched.
#[derive(Clone, Debug)]
pub struct Captures<'t> {
    text: &'t [u8],
    spans: Spans,
}

impl<'t> Captures<'t> {
    /// How many groups a match has, group 0 -- the whole match -- included:
    /// always ten, whatever the pattern holds.
    pub const LEN: usize = GROUPS;

    /// What group `no` matched: 0 is the whole match, 1..=9 are `\1`..`\9`.
    /// `None` for a group the match did not go through, and for a number
    /// past 9.
    pub fn get(&self, no: usize) -> Option<Match<'t>> {
        let (start, end) = (*self.spans.get(no)?)?;
        Some(Match {
            text: self.text,
            start,
            end,
        })
    }

    /// Every group in order, the whole match first.
    pub fn iter(&self) -> impl Iterator<Item = Option<Match<'t>>> + '_ {
        (0..GROUPS).map(|no| self.get(no))
    }
}

/// The matches of a pattern in one subject, with their groups: see
/// [`Regex::captures_iter`]. A match that fails ends the iteration after
/// its error.
#[derive(Debug)]
pub struct CaptureMatches<'r, 't> {
    regex: &'r Regex,
    line: Line<'t>,
    /// Where the next search starts, or `None` once the subject is done.
    at: Option<usize>,
    /// Where the last match ended.
    last_end: Option<usize>,
}

impl<'t> Iterator for CaptureMatches<'_, 't> {
    type Item = Result<Captures<'t>, MatchError>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let at = self.at?;
            let spans = match self.regex.exec(&self.line.terminated, at) {
                Ok(Some(spans)) => spans,
                Ok(None) => {
                    self.at = None;
                    return None;
                }
                Err(err) => {
                    self.at = None;
                    return Some(Err(err));
                }
            };
            let (start, end) = spans[0].expect("a match has a group 0");
            let len = self.line.text.len();
            // The next search starts where this match ended; past an empty
            // one, a character further on, or it would be found again.
            let step = |from: usize| {
                let next = from + unicode::char_len(&self.line.text[from.min(len)..]).max(1);
                (next <= len).then_some(next)
            };
            self.at = if end > at { Some(end) } else { step(at) };
            if start == end && self.last_end == Some(end) {
                continue;
            }
            self.last_end = Some(end);
            return Some(Ok(Captures {
                text: self.line.text,
                spans,
            }));
        }
    }
}

/// The matches of a pattern in one subject: see [`Regex::find_iter`].
#[derive(Debug)]
pub struct Matches<'r, 't>(CaptureMatches<'r, 't>);

impl<'t> Iterator for Matches<'_, 't> {
    type Item = Result<Match<'t>, MatchError>;

    fn next(&mut self) -> Option<Self::Item> {
        self.0
            .next()
            .map(|caps| caps.map(|caps| caps.get(0).expect("a match has a group 0")))
    }
}
