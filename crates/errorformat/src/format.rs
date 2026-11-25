//! Compiling `'errorformat'` into regular expressions.
//!
//! The option is a comma-separated list of formats. [`Errorformat::compile`]
//! splits it and turns each part into a `Format` holding a compiled pattern
//! plus a note of which submatch each `%` conversion captures; `line.rs`
//! then runs those patterns over the lines being read.
//!
//! `Format::compile_regpat` is the translator. `%f`, `%l`, `%m` and the rest
//! become capture groups built from the [`FMT_PAT`] table, `%*` takes a
//! scanf conversion, a prefix such as `%E` or `%D` is recorded rather than
//! matched, and every other character is copied with the regexp atoms
//! escaped.

use core::ffi::CStr;
use core::fmt;
use core::ops::Range;

/// A part of `'errorformat'` that does not compile. Each variant names the
/// conversion letter it stopped at; `Display` is Vim's message for it,
/// E372–E378, untranslated.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FormatError {
    /// E372: a conversion appears twice in one format.
    TooMany(u8),
    /// E373: a conversion its prefix does not allow.
    Unexpected(u8),
    /// E374: a `%*[` set is never closed.
    MissingBracket,
    /// E375: a `%*` conversion that is neither a set nor a class.
    Unsupported(u8),
    /// E376: a prefix letter that is not one.
    InvalidPrefix(u8),
    /// E377: a `%` followed by nothing this understands.
    Invalid(u8),
    /// E378: the option has no part at all.
    NoPattern,
}

impl FormatError {
    /// Vim's error number for this refusal.
    pub fn number(self) -> u32 {
        match self {
            FormatError::TooMany(_) => 372,
            FormatError::Unexpected(_) => 373,
            FormatError::MissingBracket => 374,
            FormatError::Unsupported(_) => 375,
            FormatError::InvalidPrefix(_) => 376,
            FormatError::Invalid(_) => 377,
            FormatError::NoPattern => 378,
        }
    }
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = self.number();
        match *self {
            FormatError::TooMany(c) => {
                write!(f, "E{n}: Too many %{} in format string", char::from(c))
            }
            FormatError::Unexpected(c) => {
                write!(f, "E{n}: Unexpected %{} in format string", char::from(c))
            }
            FormatError::MissingBracket => write!(f, "E{n}: Missing ] in format string"),
            FormatError::Unsupported(c) => {
                write!(f, "E{n}: Unsupported %{} in format string", char::from(c))
            }
            FormatError::InvalidPrefix(c) => {
                write!(
                    f,
                    "E{n}: Invalid %{} in format string prefix",
                    char::from(c)
                )
            }
            FormatError::Invalid(c) => {
                write!(f, "E{n}: Invalid %{} in format string", char::from(c))
            }
            FormatError::NoPattern => write!(f, "E{n}: 'errorformat' contains no pattern"),
        }
    }
}

impl core::error::Error for FormatError {}

/// Why an `'errorformat'` did not compile: a part of it is malformed, or
/// the engine refused the pattern a part translated to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error<E> {
    Format(FormatError),
    Pattern(E),
}

impl<E> From<FormatError> for Error<E> {
    fn from(error: FormatError) -> Error<E> {
        Error::Format(error)
    }
}

impl<E: fmt::Display> fmt::Display for Error<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Format(error) => error.fmt(f),
            Error::Pattern(error) => error.fmt(f),
        }
    }
}

impl<E: fmt::Debug + fmt::Display> core::error::Error for Error<E> {}

/// How many groups a match records: `\0` and `\1`..`\9`.
pub const GROUPS: usize = 10;

/// Where each group of a match starts and ends, as byte offsets into the
/// line; `None` for a group that took no part.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Groups {
    pub starts: [Option<usize>; GROUPS],
    pub ends: [Option<usize>; GROUPS],
}

impl Groups {
    /// The span group `no` covers, if it has both ends.
    pub fn group(&self, no: usize) -> Option<Range<usize>> {
        Some(self.starts[no]?..self.ends[no]?)
    }
}

/// One compiled pattern.
pub trait Regex {
    /// Match the pattern against the whole of `line`, **ignoring case**:
    /// case is always ignored when looking for an error.
    fn exec(&mut self, line: &CStr) -> Option<Groups>;
}

/// What compiles the Vim patterns a format translates to.
///
/// The patterns are magic (`\m`) and are matched against one string. A
/// format can name `\f`, so whose `'isfname'` the engine reads is the one
/// thing about it a user can see; [`Plain`](crate::Plain) reads the
/// defaults.
pub trait Engine {
    type Regex: Regex;
    type Error;

    fn compile(&mut self, pattern: &CStr) -> Result<Self::Regex, Self::Error>;
}

/// How many `%` conversions there are. Each may appear at most once in one
/// format, and `Format::addr` has a slot per conversion.
pub(crate) const FMT_PATTERNS: usize = 14;
/// The index of `%m` (the error message) in [`FMT_PAT`] and `Format::addr`.
pub(crate) const FMT_PATTERN_M: usize = 8;
/// The index of `%r` (the rest of a single-line file message).
pub(crate) const FMT_PATTERN_R: usize = 9;

/// The regexp each `%` conversion expands to, in `Format::addr` order.
///
/// Keep in sync with `line.rs`'s handler table: slot *i* here is parsed by
/// handler *i* there.
pub(crate) static FMT_PAT: [(u8, &[u8]); FMT_PATTERNS] = [
    (b'f', b".\\+"),     // 0, only used when at the end
    (b'b', b"\\d\\+"),   // 1
    (b'n', b"\\d\\+"),   // 2
    (b'l', b"\\d\\+"),   // 3
    (b'e', b"\\d\\+"),   // 4
    (b'c', b"\\d\\+"),   // 5
    (b'k', b"\\d\\+"),   // 6
    (b't', b"."),        // 7
    (b'm', b".\\+"),     // 8, FMT_PATTERN_M
    (b'r', b".*"),       // 9, FMT_PATTERN_R
    (b'p', b"[-\t .]*"), // 10
    (b'v', b"\\d\\+"),   // 11
    (b's', b".\\+"),     // 12
    (b'o', b".\\+"),     // 13
];

/// One part of `'errorformat'`, compiled.
#[derive(Debug)]
pub(crate) struct Format<R> {
    /// The compiled pattern, which the engine may replace when it is first
    /// used.
    prog: Option<R>,
    /// Which submatch each `%` conversion captured, 1-based; 0 when the
    /// conversion does not appear in this format.
    addr: [u8; FMT_PATTERNS],
    /// The prefix character this format was given — one of `DXAEWINCZGOPQ`
    /// — or 0 for a plain format.
    prefix: u8,
    /// `-` (drop this line) or `+` (take the whole line as the message), or
    /// 0.
    flags: u8,
    /// `%>` was used: the next line should start matching at this format
    /// rather than at the first.
    conthere: bool,
}

impl<R> Format<R> {
    const fn new() -> Format<R> {
        Format {
            prog: None,
            addr: [0; FMT_PATTERNS],
            prefix: 0,
            flags: 0,
            conthere: false,
        }
    }

    /// The prefix character, or 0.
    pub(crate) fn prefix(&self) -> u8 {
        self.prefix
    }

    /// The `-`/`+` flag, or 0.
    pub(crate) fn flags(&self) -> u8 {
        self.flags
    }

    /// `%>` was used on this format: the next line starts matching here.
    pub(crate) fn conthere(&self) -> bool {
        self.conthere
    }

    /// The submatch conversion `idx` captured, or 0 if it is not in this
    /// format. `idx` indexes [`FMT_PAT`].
    pub(crate) fn submatch(&self, idx: usize) -> usize {
        usize::from(self.addr[idx])
    }
}

impl<R: Regex> Format<R> {
    /// Run this format's pattern over `line`, answering the match.
    pub(crate) fn exec(&mut self, line: &CStr) -> Option<Groups> {
        self.prog.as_mut()?.exec(line)
    }
}

/// A compiled `'errorformat'`: every part, in order.
#[derive(Debug)]
pub struct Errorformat<R> {
    formats: Vec<Format<R>>,
    /// Set by `%>`: the format the *next* line should start matching at.
    /// Survives between lines, and — as Vim does — between reads that
    /// reuse the same compiled option.
    resume: Option<usize>,
}

impl<R: Regex> Errorformat<R> {
    /// Compile `'errorformat'` (up to its end, or a NUL in it), or answer
    /// why a part of it would not.
    pub fn compile<E>(efm: &[u8], engine: &mut E) -> Result<Errorformat<R>, Error<E::Error>>
    where
        E: Engine<Regex = R>,
    {
        // Everything from a part's start through a terminating NUL: the
        // walk reads one byte past the part in several places, exactly as
        // upstream does.
        let end = efm.iter().position(|&b| b == 0).unwrap_or(efm.len());
        let mut all = efm[..end].to_vec();
        all.push(0);
        let mut at = 0;
        let mut formats = Vec::new();

        while all[at] != 0 {
            let part = &all[at..];
            let len = option_part_len(part);
            let mut fmt = Format::new();
            let pat = fmt.compile_regpat(part, len)?;
            let pat = CStr::from_bytes_until_nul(&pat).expect("the translator terminates it");
            fmt.prog = Some(engine.compile(pat).map_err(Error::Pattern)?);
            formats.push(fmt);
            // Step over the separator and any padding before the next part.
            at += len;
            if all[at] == b',' {
                at += 1;
            }
            while all[at] == b' ' {
                at += 1;
            }
        }

        if formats.is_empty() {
            return Err(FormatError::NoPattern.into());
        }

        Ok(Errorformat {
            formats,
            resume: None,
        })
    }
}

impl<R> Errorformat<R> {
    /// The format to start matching the next line at, consuming a pending
    /// `%>`. Zero — the first format — when there is none.
    pub(crate) fn take_resume(&mut self) -> usize {
        self.resume.take().unwrap_or(0)
    }

    /// Record that `%>` was seen on format `idx`.
    pub(crate) fn set_resume(&mut self, idx: usize) {
        self.resume = Some(idx);
    }

    /// How many parts the option has.
    pub fn len(&self) -> usize {
        self.formats.len()
    }

    /// Never: an option with no part does not compile.
    pub fn is_empty(&self) -> bool {
        self.formats.is_empty()
    }

    /// One part.
    pub(crate) fn format(&mut self, idx: usize) -> &mut Format<R> {
        &mut self.formats[idx]
    }
}

/// The length of one `'errorformat'` part: up to the next unescaped comma,
/// or the end of the option.
fn option_part_len(efm: &[u8]) -> usize {
    let mut len = 0;
    while efm[len] != 0 && efm[len] != b',' {
        if efm[len] == b'\\' && efm[len + 1] != 0 {
            len += 1;
        }
        len += 1;
    }
    len
}

impl<R> Format<R> {
    /// Translate one `'errorformat'` part into a regexp pattern, recording
    /// in `self` the prefix, flags and submatch numbers it names.
    ///
    /// `part` runs from the start of the part all the way to the option's
    /// terminating NUL, which is included; `len` is the part's own length.
    /// Several of the reads below look one byte past `len` — at the comma,
    /// or at the NUL — which is why the slice is not trimmed.
    fn compile_regpat(&mut self, part: &[u8], len: usize) -> Result<Vec<u8>, FormatError> {
        let mut pat = Vec::with_capacity(len * 4 + 32);
        pat.push(b'^');
        let mut round = 0;
        let mut i = 0;
        while i < len {
            if part[i] != b'%' {
                if part[i] == b'\\' && i + 1 < len {
                    // An escaped character is copied verbatim.
                    i += 1;
                } else if b".*^$~[".contains(&part[i]) {
                    pat.push(b'\\'); // escape regexp atoms
                }
                if part[i] != 0 {
                    pat.push(part[i]);
                }
                i += 1;
                continue;
            }

            i += 1;
            let conv = part[i];
            if let Some(idx) = FMT_PAT.iter().position(|&(c, _)| c == conv) {
                self.push_conversion(&mut pat, part, i, idx, round)?;
                round += 1;
            } else if conv == b'*' {
                i = push_scanf(&mut pat, part, i + 1, len)?;
            } else if b"%\\.^$~[".contains(&conv) {
                pat.push(conv); // regexp magic characters
            } else if conv == b'#' {
                pat.push(b'*');
            } else if conv == b'>' {
                self.conthere = true;
            } else if i == 1 {
                // A prefix is allowed only at the start of the part.
                i = self.analyze_prefix(part, i)?;
            } else {
                return Err(FormatError::Invalid(conv));
            }
            i += 1;
        }
        pat.push(b'$');
        pat.push(0);
        Ok(pat)
    }

    /// Append the capture group for the `%` conversion `idx`, whose letter
    /// is at `part[at]`. `round` is how many conversions came before it.
    fn push_conversion(
        &mut self,
        pat: &mut Vec<u8>,
        part: &[u8],
        at: usize,
        idx: usize,
        round: u8,
    ) -> Result<(), FormatError> {
        if self.addr[idx] != 0 {
            return Err(FormatError::TooMany(part[at]));
        }
        // Only `%r` may appear under `%O`/`%P`/`%Q`, and it may appear
        // nowhere else; the other conversions are barred from the
        // directory and file prefixes entirely.
        let file_prefix = b"OPQ".contains(&self.prefix);
        if (idx != 0 && idx < FMT_PATTERN_R && (file_prefix || b"DX".contains(&self.prefix)))
            || (idx == FMT_PATTERN_R && !file_prefix)
        {
            return Err(FormatError::Unexpected(part[at]));
        }
        self.addr[idx] = round + 1;
        pat.extend_from_slice(b"\\(");
        if part[at] == b'f' && part[at + 1] != 0 {
            if part[at + 1] != b'\\' && part[at + 1] != b'%' {
                // A file name may contain spaces, which `\f` does not
                // cover, and for "%f:%l:%m" there may be a ":" in the name
                // too. Match up to the next occurrence of whatever follows
                // instead, relying on the ":999:" after it to anchor.
                pat.extend_from_slice(b".\\{-1,}");
            } else {
                // Followed by `\` or `%`: take as many file-name characters
                // as possible.
                pat.extend_from_slice(b"\\f\\+");
            }
        } else {
            pat.extend_from_slice(FMT_PAT[idx].1);
        }
        pat.extend_from_slice(b"\\)");
        Ok(())
    }

    /// Record the `%D`/`%E`/… prefix, and the `+`/`-` flag that may precede
    /// it, starting at `part[at]`. Answers the index of the prefix letter.
    fn analyze_prefix(&mut self, part: &[u8], at: usize) -> Result<usize, FormatError> {
        let mut at = at;
        if b"+-".contains(&part[at]) {
            self.flags = part[at];
            at += 1;
        }
        if b"DXAEWINCZGOPQ".contains(&part[at]) {
            self.prefix = part[at];
            Ok(at)
        } else {
            Err(FormatError::InvalidPrefix(part[at]))
        }
    }
}

/// Append the regexp for a scanf-like `%*` conversion beginning at
/// `part[at]`, answering the index of its last character.
///
/// Only the two conversions upstream accepts are supported: a `[…]` set and
/// a single `\`-escaped class such as `%*\D`. Both are followed by `\+`, so
/// `%*[^:]` means "one or more characters that are not a colon".
fn push_scanf(pat: &mut Vec<u8>, part: &[u8], at: usize, len: usize) -> Result<usize, FormatError> {
    let mut at = at;
    if part[at] != b'[' && part[at] != b'\\' {
        return Err(FormatError::Unsupported(part[at]));
    }
    pat.push(part[at]);
    if part[at] == b'[' {
        // %*[^a-z0-9] etc.
        if part[at + 1] == b'^' {
            at += 1;
            pat.push(part[at]);
        }
        if at < len {
            at += 1;
            pat.push(part[at]); // could be ']', which then means itself
            while at < len {
                at += 1;
                pat.push(part[at]);
                if part[at] == b']' {
                    break;
                }
            }
            if at == len {
                return Err(FormatError::MissingBracket);
            }
        }
    } else if at < len {
        // %*\D, %*\s etc.
        at += 1;
        pat.push(part[at]);
    }
    pat.extend_from_slice(b"\\+");
    Ok(at)
}
