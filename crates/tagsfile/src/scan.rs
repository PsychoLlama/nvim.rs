//! Going through a file.

#![forbid(unsafe_code)]

use core::cmp::Ordering;
use core::fmt;
use std::io::{Read, Seek};

use crate::lines::Lines;
use crate::query::{How, Query};
use crate::{Entry, find};

/// What a scan needs from where it is used.
pub trait Host {
    /// Look for the regular expression of the query in `name`. Answers where
    /// it matches.
    fn find(&self, name: &[u8], ignore_case: bool) -> Option<usize>;

    /// The file says that it is written in `encoding`. Is there something to
    /// convert?
    fn set_encoding(&self, encoding: &[u8]) -> bool;

    /// Convert `line` from the encoding that was set. `None` when that is not
    /// possible: it is used as it is.
    fn convert(&self, line: &[u8]) -> Option<Vec<u8>>;

    /// Is it time to stop? This is asked for every line. Finding a line takes
    /// longer when `jumping` than when they are read one by one.
    fn interrupted(&self, jumping: bool) -> bool;
}

/// How to go through a file.
#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// Ignore case.
    pub ignore_case: bool,
    /// The same for a file that is sorted with case folded, which can be
    /// bisected then.
    pub ignore_folded_case: bool,
    /// Bisect a file that is sorted, or does not say whether it is.
    pub bisect: bool,
}

/// Why a scan ended before the end of the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// [`Host::interrupted`] said so.
    Interrupted,
    /// A line has no name or no file.
    Malformed {
        /// How many bytes were read when that was noticed.
        before: u64,
    },
}

impl fmt::Display for Stop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Stop::Interrupted => f.write_str("interrupted"),
            Stop::Malformed { before } => write!(f, "format error before byte {before}"),
        }
    }
}

impl core::error::Error for Stop {}

/// A tag that matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit<'a> {
    /// The whole line, without its end.
    pub line: &'a [u8],
    /// The same, taken apart.
    pub entry: Entry<'a>,
    /// How well it matches.
    pub how: How,
}

/// How a file is sorted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sorted {
    Unknown,
    No,
    Yes,
    Folded,
}

/// This many bytes are faster read than bisected.
const NEAR: u64 = 512;

/// What is read next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reading {
    /// The header, or the first tag.
    Header,
    /// All lines.
    All,
    /// The lines that start like a match, which are next to each other, and
    /// the few in front of them.
    Group { folded: bool },
}

/// One file that is searched.
#[derive(Debug)]
pub struct Scan<'a, R, H> {
    query: &'a Query,
    host: &'a H,
    options: Options,
    lines: Lines<R>,
    converts: bool,
    sorted: Sorted,
    reading: Reading,
    is_unsorted: bool,
}

impl<'a, R: Read + Seek, H: Host> Scan<'a, R, H> {
    /// Search `file` for `query`.
    pub fn new(file: R, query: &'a Query, options: Options, host: &'a H) -> Self {
        Scan {
            query,
            host,
            options,
            lines: Lines::new(file),
            converts: false,
            sorted: Sorted::Unknown,
            reading: Reading::Header,
            is_unsorted: false,
        }
    }

    /// Was there a line in the wrong place? There may be tags then that were
    /// not found. It is only noticed for a line that was looked at.
    pub fn is_unsorted(&self) -> bool {
        self.is_unsorted
    }

    /// Is case ignored? The file has its say in that.
    pub fn ignores_case(&self) -> bool {
        self.options.ignore_case
    }

    /// The next tag that matches. In a file with no header the same one can
    /// come twice.
    pub fn next_hit(&mut self) -> Result<Option<Hit<'_>>, Stop> {
        let how = loop {
            if !self.read(false)? {
                return Ok(None);
            }
            if self.reading == Reading::Header {
                if self.read_header() {
                    continue;
                }
                if !self.is_in_front() && self.start()? {
                    continue;
                }
            }
            let name = self.name()?;
            if let Reading::Group { folded } = self.reading {
                match self.query.order(name, folded) {
                    Ordering::Less => continue,
                    Ordering::Equal => {}
                    Ordering::Greater => return Ok(None),
                }
            } else if self.query.has_head() {
                if !self.query.may_match(name) {
                    continue;
                }
            } else {
                // Every line is looked at then, and has to be right. A NUL ends
                // it as well.
                let file = &self.lines.line[name.len() + 1..];
                if file.iter().find(|b| matches!(b, b'\t' | 0)) != Some(&b'\t') {
                    return Err(self.malformed());
                }
            }
            let ignore_case = self.options.ignore_case;
            let find = |ignore_case| self.host.find(name, ignore_case);
            if let Some(how) = self.query.matches(name, ignore_case, find) {
                break how;
            }
        };
        let line = self.lines.line.split(|&b| b == 0).next();
        let line = line.unwrap_or_default();
        let entry = Entry::parse(line).ok_or_else(|| self.malformed())?;
        if self.lines.is_cut && entry.rest.is_empty() && !self.query.has_head() {
            return Err(self.malformed());
        }
        Ok(Some(Hit { line, entry, how }))
    }

    /// Read a line.
    fn read(&mut self, jumping: bool) -> Result<bool, Stop> {
        if self.host.interrupted(jumping) {
            return Err(Stop::Interrupted);
        }
        let read = self.lines.read();
        if self.converts
            && read
            && let Some(line) = self.host.convert(&self.lines.line)
        {
            self.lines.line = line;
        }
        Ok(read)
    }

    fn malformed(&self) -> Stop {
        Stop::Malformed {
            before: self.lines.at(),
        }
    }

    /// The name in the line.
    fn name(&self) -> Result<&[u8], Stop> {
        let line = &self.lines.line;
        let end = find(line, b'\t').ok_or_else(|| self.malformed())?;
        Ok(&line[..end])
    }

    /// Does the line sort in front of a header? There may be one behind it.
    /// With case folded a letter does, as `_` is behind the upper case ones.
    fn is_in_front(&self) -> bool {
        let line = &self.lines.line;
        line[..line.len().min(6)] <= b"!_TAG_"[..]
            || matches!(line[..], [b'!', letter, ..] if letter.is_ascii_lowercase())
    }

    /// Read a line of the header. Answers whether it is one.
    fn read_header(&mut self) -> bool {
        let Some(field) = self.lines.line.strip_prefix(b"!_TAG_") else {
            return false;
        };
        if let Some(sorted) = field.strip_prefix(b"FILE_SORTED\t") {
            self.sorted = match sorted.first() {
                None => Sorted::Unknown,
                Some(b'1') => Sorted::Yes,
                Some(b'2') => Sorted::Folded,
                Some(_) => Sorted::No,
            };
        }
        if let Some(encoding) = field.strip_prefix(b"FILE_ENCODING\t") {
            let len = encoding.iter().take_while(|b| b.is_ascii_graphic()).count();
            self.converts = self.host.set_encoding(&encoding[..len]);
        }
        true
    }

    /// Behind the header: decide how to go on. Answers whether that is at
    /// another line.
    fn start(&mut self) -> Result<bool, Stop> {
        self.reading = Reading::All;
        let folded = self.sorted == Sorted::Folded;
        if !self.options.bisect || !self.query.has_head() || self.sorted == Sorted::No {
            return Ok(false);
        }
        if folded {
            self.options.ignore_case = self.options.ignore_folded_case;
        }
        // Names that differ in case are only next to each other when the file
        // is sorted like that, which is done for ASCII letters.
        if self.options.ignore_case && !(folded && self.query.is_head_ascii()) {
            return Ok(false);
        }
        let Some(len) = self.lines.len() else {
            return Ok(false);
        };
        let first = self.lines.start();
        let near = self.bisect(len, folded)?;
        self.lines.seek(near.max(first));
        self.reading = Reading::Group { folded };
        Ok(true)
    }

    /// Find a line in `len` bytes that is in front of the matches, but not by
    /// more than [`NEAR`], or the first one that is not.
    fn bisect(&mut self, len: u64, folded: bool) -> Result<u64, Stop> {
        // Every line that starts in front of `low` is in front, and none that
        // starts at `high` or behind that.
        let (mut low, mut high) = (0, len);
        let (mut first, mut last) = (0, u8::MAX);
        let mut near = None;
        // Going on to the end only serves to see whether lines are sorted.
        while low < high {
            if low + NEAR >= high && near.is_none() {
                near = Some(low);
            }
            let middle = low + (high - low) / 2;
            self.lines.seek(middle);
            let is_there = self.read(true)?;
            let start = self.lines.start();
            if !is_there || start >= high {
                high = middle;
                continue;
            }
            let name = self.name()?;
            let mut letter = name.first().copied().unwrap_or(0);
            if folded {
                letter.make_ascii_uppercase();
            }
            let is_unsorted = letter < first || letter > last;
            match self.query.order(name, folded) {
                Ordering::Less => {
                    low = self.lines.at();
                    first = letter;
                }
                Ordering::Equal if near.is_some() => break,
                Ordering::Equal | Ordering::Greater => {
                    high = middle;
                    last = letter;
                }
            }
            self.is_unsorted |= is_unsorted;
        }
        Ok(near.unwrap_or(low))
    }
}
