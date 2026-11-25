//! Matching one line of output against the compiled formats.
//!
//! [`Errorformat::parse_line`] runs the formats over a line, in order, until
//! one matches, and `Fields::take_match` then pulls out the values the
//! format's `%` conversions captured, one arm per conversion.
//!
//! What happens next depends on the format's prefix. A plain format yields
//! an entry. `%D`/`%X` enter and leave the directory the following file
//! names are relative to. `%A`…`%N` open a multi-line message that `%C`
//! lines continue and a `%Z` line closes — the host folds those into the
//! entry the opening line made. `%O`/`%P`/`%Q` name a file the following
//! lines belong to, and may leave a tail that is re-scanned as a line of its
//! own.

use core::ffi::CStr;
use core::fmt;

use crate::format::{
    Errorformat, FMT_PATTERN_M, FMT_PATTERN_R, FMT_PATTERNS, Format, Groups, Regex,
};
use crate::narrow::long_as_int;

/// How long a file name, module name or search pattern gets. A longer one
/// is truncated, as Vim's fixed buffers truncate it.
pub const FIELD_MAX: usize = 1024;

const TAB: u8 = b'\t';

/// What became of one attempt to match a line.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Status {
    /// Parsed; [`Fields`] describes the entry to add.
    Ok,
    /// This format did not match.
    Fail,
    /// A `%O`/`%P`/`%Q` format claimed a file name and left a tail; the
    /// tail is re-scanned as if it were a line of its own.
    MultiScan,
}

/// What a line turned out to be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Line {
    /// An entry: the [`Fields`] describe it. [`Fields::valid`] is false for
    /// a line that matched no format, or only named a directory — such a
    /// line is kept as a message that cannot be jumped to.
    Entry,
    /// A `%C` or `%Z` line: it was folded into the entry before it
    /// ([`Host::continue_entry`]), or dropped with the message it belongs
    /// to, and makes no entry of its own.
    Continued,
    /// The line makes no entry: a `%-` format matched it, or a re-scan
    /// could not make progress.
    Ignored,
}

/// A line that cannot be read with the formats in force; reading stops.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LineError {
    /// E379: a `%D` format matched and captured no directory name.
    MissingDirectory,
    /// A `%C`/`%Z` line arrived with no entry before it to continue.
    NothingToContinue,
}

impl fmt::Display for LineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LineError::MissingDirectory => f.write_str("E379: Missing or empty directory name"),
            LineError::NothingToContinue => f.write_str("a continuation line with no message"),
        }
    }
}

impl core::error::Error for LineError {}

/// Where a read stands between two lines: inside a multi-line message or
/// not.
///
/// It belongs to the *list being built*, not to the compiled option: lines
/// added to a list by a later read continue the message an earlier read
/// left open.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct State {
    /// A `%A`/`%E`/`%W`/`%I`/`%N` line opened a message no `%Z` has closed.
    multiline: bool,
    /// That message was excluded (`%-`): its continuation lines are too.
    multiignore: bool,
    /// The line in hand is the tail a `%O`/`%P`/`%Q` format left.
    multiscan: bool,
}

impl State {
    /// Outside any message.
    pub const fn new() -> State {
        State {
            multiline: false,
            multiignore: false,
            multiscan: false,
        }
    }

    /// Whether a multi-line message is open.
    pub fn in_message(&self) -> bool {
        self.multiline
    }
}

/// What the formats cannot know about the world the output came from.
pub trait Host {
    /// `%f`: the file name as the line spelled it, with what the host
    /// expands in one (`~/`, `$HOME`) expanded. At most [`FIELD_MAX`] bytes
    /// of the answer are kept.
    fn expand_name(&mut self, name: &[u8]) -> Vec<u8>;

    /// Whether `name` is a file. A `%O`/`%P`/`%Q` format claims a line only
    /// when the file it names exists.
    fn file_exists(&mut self, name: &[u8]) -> bool;

    /// `%b`: whether `number` names a buffer. The format does not match
    /// otherwise.
    fn buffer_exists(&mut self, number: i32) -> bool;

    /// `%D`: file names on the following lines are relative to `name`.
    fn enter_directory(&mut self, name: &[u8]);

    /// `%X`: leave the directory the last `%D` entered.
    fn leave_directory(&mut self);

    /// `%P`: the following lines are about the file `name`.
    fn enter_file(&mut self, name: &[u8]);

    /// `%Q`: they no longer are.
    fn leave_file(&mut self);

    /// `%C`, `%Z`: fold what a continuation line captured into the entry
    /// the opening line of the message made — its message appended as a new
    /// line, and each other field taken where the entry has none yet.
    /// Answers `false` when there is no entry to continue.
    fn continue_entry(&mut self, fields: &Fields) -> bool;
}

/// The values one parsed line yielded.
///
/// The name, module and pattern are bounded by [`FIELD_MAX`]; the message
/// grows, since `%m` and `%+` can copy a whole line into it.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Fields {
    /// The file name, from `%f`; empty when the line named none.
    pub name: Vec<u8>,
    /// The module name, from `%o`.
    pub module: Vec<u8>,
    /// A search pattern that finds the line, from `%s`: the matched text as
    /// a very-nomagic pattern anchored at both ends.
    pub pattern: Vec<u8>,
    /// The message, from `%m` or `%+`.
    pub message: Vec<u8>,
    /// Buffer number, from `%b`.
    pub buffer: Option<i32>,
    /// Line number, from `%l`.
    pub lnum: i32,
    /// End line number, from `%e`.
    pub end_lnum: i32,
    /// Column, from `%c`, `%v` or `%p`.
    pub col: i32,
    /// End column, from `%k`.
    pub end_col: i32,
    /// The column is a screen column, not a byte index (`%v`, `%p`).
    pub visual_col: bool,
    /// Error number, from `%n`; -1 for a format that matched without one.
    pub nr: i32,
    /// Error type, from `%t` or from an `%E`/`%W`/`%I`/`%N` prefix; 0 for
    /// none. `%t` takes any byte: whether it is a usable type is the
    /// reader's to say.
    pub kind: u8,
    /// The line named a real position, so the entry can be jumped to.
    pub valid: bool,
}

/// `bytes` up to the first NUL in them, as C's string functions see them.
fn until_nul(bytes: &[u8]) -> &[u8] {
    &bytes[..bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len())]
}

/// `text` past its leading spaces and tabs.
fn past_white(text: &[u8]) -> &[u8] {
    let at = text
        .iter()
        .position(|&b| b != b' ' && b != TAB)
        .unwrap_or(text.len());
    &text[at..]
}

/// C's `atol` on the start of `text`: leading white space, a sign, digits.
/// Saturating, as glibc's is.
fn parse_long(text: &[u8]) -> i64 {
    let text = &text[text
        .iter()
        .position(|b| !b" \t\n\x0b\x0c\r".contains(b))
        .unwrap_or(text.len())..];
    let (negative, digits) = match text.first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let mut n: i64 = 0;
    for &d in digits.iter().take_while(|b| b.is_ascii_digit()) {
        n = n.saturating_mul(10).saturating_add(i64::from(d - b'0'));
    }
    if negative { n.saturating_neg() } else { n }
}

/// [`parse_long`] narrowed to an `int` the way C's cast narrows: by wrapping.
fn parse_int(text: &[u8]) -> i32 {
    long_as_int(parse_long(text))
}

impl Fields {
    pub fn new() -> Fields {
        Fields::default()
    }

    /// Whether a file name was found.
    pub fn has_name(&self) -> bool {
        !self.name.is_empty()
    }

    /// Copy at most `linelen` bytes of `src` into the message, stopping at a
    /// NUL. This is `%m` and `%+`, and it is also what a line matching no
    /// format at all leaves behind.
    fn set_message(&mut self, src: &[u8], linelen: usize) {
        let text = until_nul(&src[..linelen.min(src.len())]);
        self.message.clear();
        self.message.extend_from_slice(text);
    }

    /// Clear every field a format could set, ready for one attempt.
    ///
    /// The message survives a re-scan: a `%O`/`%P`/`%Q` format matched the
    /// file name off this line already, and what it left is still the
    /// message.
    fn reset(&mut self, multiscan: bool, tail: &mut Option<usize>) {
        self.name.clear();
        self.buffer = None;
        self.module.clear();
        self.pattern.clear();
        if !multiscan {
            self.message.clear();
        }
        self.lnum = 0;
        self.end_lnum = 0;
        self.col = 0;
        self.end_col = 0;
        self.visual_col = false;
        self.nr = -1;
        self.kind = 0;
        *tail = None;
    }

    /// Try one format against the line, filling in the fields it captures.
    /// `tail` is set to where a `%r` capture starts in the line.
    fn try_format<R: Regex, H: Host>(
        &mut self,
        line: &CStr,
        fmt: &mut Format<R>,
        state: &State,
        tail: &mut Option<usize>,
        host: &mut H,
    ) -> Status {
        // A re-scan of a tail is offered only to the file-name formats, and
        // leaves the fields the first scan set alone.
        if state.multiscan && !b"OPQ".contains(&fmt.prefix()) {
            return Status::Fail;
        }
        self.reset(state.multiscan, tail);

        let Some(groups) = fmt.exec(line) else {
            return Status::Fail;
        };
        self.take_match(line.to_bytes(), fmt, &groups, state, tail, host)
    }

    /// Pull the values `fmt`'s conversions captured out of `groups`.
    ///
    /// Answers [`Status::Fail`] as soon as one conversion is unusable — a
    /// submatch that did not participate, a `%b` naming no buffer, a `%f`
    /// under `%O`/`%P`/`%Q` naming a file that does not exist.
    fn take_match<R, H: Host>(
        &mut self,
        line: &[u8],
        fmt: &Format<R>,
        groups: &Groups,
        state: &State,
        tail: &mut Option<usize>,
        host: &mut H,
    ) -> Status {
        let prefix = fmt.prefix();
        if (prefix == b'C' || prefix == b'Z') && !state.multiline {
            return Status::Fail;
        }
        self.kind = if b"EWIN".contains(&prefix) { prefix } else { 0 };

        // Check for an actual submatch on each conversion: "\[" and "\]" in
        // 'errorformat' can make the wrong one match.
        for idx in 0..FMT_PATTERNS {
            // Both regexp engines reject a pattern with more than nine
            // groups (E872, E51), so a format that compiled at all names at
            // most nine conversions and this index is within the groups.
            let midx = fmt.submatch(idx);
            let status = match idx {
                0 if midx > 0 => self.take_file(line, groups, midx, prefix, host),
                FMT_PATTERN_M => {
                    if fmt.flags() == b'+' && !state.multiscan {
                        // %+ : the whole line is the message.
                        self.set_message(line, line.len());
                        Status::Ok
                    } else if midx > 0 {
                        self.take_message(line, groups, midx)
                    } else {
                        Status::Ok
                    }
                }
                FMT_PATTERN_R if midx > 0 => {
                    // %r : whatever follows a file name, to be re-scanned.
                    match groups.starts[midx] {
                        None => Status::Fail,
                        Some(at) => {
                            *tail = Some(at);
                            Status::Ok
                        }
                    }
                }
                _ if midx > 0 => self.take_conversion(line, groups, midx, idx, host),
                _ => Status::Ok,
            };
            if status != Status::Ok {
                return status;
            }
        }

        Status::Ok
    }

    /// `%f`: the file name, as the host expands it.
    fn take_file<H: Host>(
        &mut self,
        line: &[u8],
        groups: &Groups,
        midx: usize,
        prefix: u8,
        host: &mut H,
    ) -> Status {
        let Some(span) = groups.group(midx) else {
            return Status::Fail;
        };
        self.name = host.expand_name(until_nul(&line[span.start..span.end]));
        self.name.truncate(FIELD_MAX);
        // A separate file-name format (%O, %P, %Q) only claims a line
        // when the file it names really exists.
        if b"OPQ".contains(&prefix) && !host.file_exists(&self.name) {
            return Status::Fail;
        }
        Status::Ok
    }

    /// `%m`: the error message.
    fn take_message(&mut self, line: &[u8], groups: &Groups, midx: usize) -> Status {
        let Some(span) = groups.group(midx) else {
            return Status::Fail;
        };
        self.set_message(&line[span.start..], span.end - span.start);
        Status::Ok
    }

    /// Every conversion that is neither `%f`, `%m` nor `%r`. `idx` indexes
    /// `FMT_PAT`, so the arms below must stay in step with that table.
    fn take_conversion<H: Host>(
        &mut self,
        line: &[u8],
        groups: &Groups,
        midx: usize,
        idx: usize,
        host: &mut H,
    ) -> Status {
        let Some(at) = groups.starts[midx] else {
            return Status::Fail;
        };
        // The submatch begins inside the line and `atol` stops at the first
        // byte that is not part of a number, so the end of the match does
        // not have to be marked.
        let start = &line[at..];
        let end = groups.ends[midx];
        match idx {
            1 => {
                // %b: a buffer number, which must name a live buffer.
                let number = parse_int(start);
                if !host.buffer_exists(number) {
                    return Status::Fail;
                }
                self.buffer = Some(number);
            }
            2 => self.nr = parse_int(start),       // %n
            3 => self.lnum = parse_int(start),     // %l
            4 => self.end_lnum = parse_int(start), // %e
            5 => self.col = parse_int(start),      // %c
            6 => self.end_col = parse_int(start),  // %k
            // %t: any byte at all; see `Fields::kind`.
            7 => self.kind = start.first().copied().unwrap_or(0),
            10 => {
                // %p: a pointer line such as "   ^", whose width is the
                // column. A tab advances to the next multiple of eight.
                let Some(end) = end else {
                    return Status::Fail;
                };
                self.col = 0;
                for &b in &line[at..end] {
                    self.col += 1;
                    if b == TAB {
                        self.col += 7;
                        self.col -= self.col % 8;
                    }
                }
                self.col += 1;
                self.visual_col = true;
            }
            11 => {
                // %v: a screen column.
                self.col = parse_int(start);
                self.visual_col = true;
            }
            12 => {
                // %s: the matched text, as a very-nomagic pattern anchored
                // at both ends. Five bytes go around it, so that much less
                // of the match fits.
                let Some(end) = end else {
                    return Status::Fail;
                };
                let len = (end - at).min(FIELD_MAX - 5);
                self.pattern.clear();
                self.pattern.extend_from_slice(b"^\\V");
                self.pattern
                    .extend_from_slice(until_nul(&line[at..at + len]));
                self.pattern.extend_from_slice(b"\\$");
            }
            13 => {
                // %o: the module name, appended to whatever is there, within
                // the field's bound.
                let Some(end) = end else {
                    return Status::Fail;
                };
                let have = self.module.len();
                let room = (have + (end - at)).min(FIELD_MAX - 1).saturating_sub(have);
                let add = until_nul(&line[at..]);
                self.module.extend_from_slice(&add[..room.min(add.len())]);
            }
            _ => unreachable!("conversion {idx} is handled by its caller"),
        }
        Status::Ok
    }

    /// A line that matched no format: keep it as the message, but do not let
    /// it be jumped to.
    fn no_match(&mut self, line: &[u8]) {
        self.name.clear(); // no match found, so no file name
        self.lnum = 0; // don't jump to this line
        self.valid = false;
        self.set_message(line, line.len());
    }
}

impl<R: Regex> Errorformat<R> {
    /// Match one line against the formats, and act on what matched.
    ///
    /// `fields` is left describing the line when the answer is
    /// [`Line::Entry`]; pass the same one for every line of a read. `state`
    /// is the list's, see [`State`].
    pub fn parse_line<H: Host>(
        &mut self,
        state: &mut State,
        line: &CStr,
        fields: &mut Fields,
        host: &mut H,
    ) -> Result<Line, LineError> {
        let mut line = line;
        // Not reset between scans: a `%r` from the first pass is still what a
        // later pass would re-scan if no format resets it.
        let mut tail: Option<usize> = None;
        // A tail is re-scanned from a copy, since it is a part of `line`.
        let mut rescan: Vec<u8>;

        // A `%O`/`%P`/`%Q` match can leave a tail, which is then scanned as a
        // line of its own; that is the only way round this loop.
        loop {
            let scanning = state.clone();
            fields.valid = true;

            // Start at the first format, or — after a `%>` — at the one that
            // matched last time.
            let mut matched = None;
            for idx in self.take_resume()..self.len() {
                let status = fields.try_format(line, self.format(idx), &scanning, &mut tail, host);
                if status == Status::Ok {
                    matched = Some(idx);
                    break;
                }
            }
            state.multiscan = false;

            let Some(idx) = matched else {
                // Nothing matched: keep the line as a message, and close any
                // multi-line message that was open.
                fields.no_match(line.to_bytes());
                state.multiline = false;
                state.multiignore = false;
                return Ok(Line::Entry);
            };

            let (prefix, flags, conthere) = {
                let fmt = self.format(idx);
                (fmt.prefix(), fmt.flags(), fmt.conthere())
            };

            if prefix == b'D' || prefix == b'X' {
                if prefix == b'D' {
                    if !fields.has_name() {
                        return Err(LineError::MissingDirectory);
                    }
                    host.enter_directory(&fields.name);
                } else {
                    host.leave_directory();
                }
                // A directory line is never an entry of its own, but it is
                // kept as a message like any unmatched line.
                fields.no_match(line.to_bytes());
                return Ok(Line::Entry);
            }

            // Honour a `%>` item: the next line starts matching here.
            if conthere {
                self.set_resume(idx);
            }

            if b"AEWIN".contains(&prefix) {
                state.multiline = true; // start of a multi-line message
                state.multiignore = false; // reset continuation
            } else if b"CZ".contains(&prefix) {
                // A continuation line never makes an entry of its own, so
                // this always ends the line.
                if !state.multiignore && !host.continue_entry(fields) {
                    return Err(LineError::NothingToContinue);
                }
                if prefix == b'Z' {
                    state.multiline = false;
                    state.multiignore = false;
                }
                return Ok(Line::Continued);
            } else if b"OPQ".contains(&prefix) {
                let whole = line.to_bytes();
                let rest = tail.map(|at| &whole[at..]);
                if claim_file(prefix, fields, state, rest, host) == Status::MultiScan {
                    let rest = past_white(rest.expect("a re-scan has a tail"));
                    if rest.len() >= whole.len() {
                        // The tail is no shorter than the line it came from,
                        // so re-scanning could not make progress.
                        return Ok(Line::Ignored);
                    }
                    rescan = rest.to_vec();
                    rescan.push(0);
                    line = CStr::from_bytes_until_nul(&rescan).expect("terminated above");
                    continue;
                }
            }

            if flags == b'-' {
                // Generally exclude this line.
                if state.multiline {
                    // Exclude its continuation lines too.
                    state.multiignore = true;
                }
                return Ok(Line::Ignored);
            }

            return Ok(Line::Entry);
        }
    }
}

/// `%O`, `%P` and `%Q`: name the file the following lines belong to.
/// `tail` is what follows the `%r` capture, if the format had one.
fn claim_file<H: Host>(
    prefix: u8,
    fields: &mut Fields,
    state: &mut State,
    tail: Option<&[u8]>,
    host: &mut H,
) -> Status {
    fields.valid = false;
    if fields.has_name() && !host.file_exists(&fields.name) {
        return Status::Ok;
    }
    if fields.has_name() && prefix == b'P' {
        host.enter_file(&fields.name);
    } else if prefix == b'Q' {
        host.leave_file();
    }
    fields.name.clear();
    if tail.is_some_and(|tail| !until_nul(tail).is_empty()) {
        state.multiscan = true;
        return Status::MultiScan;
    }
    Status::Ok
}
