//! [`PlainHost`]: a host with no editor behind it, for matching a string.

#![forbid(unsafe_code)]

use core::cell::Cell;

use unicode::utf8proc::{utf8proc_tolower, utf8proc_toupper};
use unicode::{Codepoint, WidthClass, WordSet, char_at, char_len, is_printable, width_class};

use crate::host::{CursorAt, Env, Host, Problem};
use crate::{ColNr, LPos, LineNr};

/// How wide a tab is to `\%23v`.
const TABSTOP: i32 = 8;

/// The host for a string match with nothing around it: no buffer, no
/// window, no user to interrupt.
///
/// - Keyword characters (`\k`, `\<`, `\w` past Latin-1) are
///   [`WordSet::ASCII`]: letters, digits and `_`, with the characters past
///   Latin-1 classified by Unicode.
/// - Identifier characters (`\i`) are the ASCII letters, digits and `_`;
///   file-name characters (`\f`) are those and `/.-_+,#$%~=`.
/// - Printable characters (`\p`) and case mapping are Unicode's.
/// - There is no cursor, no mark and no Visual area: `\%#`, `\%'m` and
///   `\%V` never match, and `\%.l` reads line 0. `~` has no previous
///   substitute string to stand for.
/// - `\%23v` counts screen columns with a tab every eight and wide
///   characters two.
/// - Nothing interrupts a match and there is no deadline. A match may use
///   [`PlainHost::max_pattern_kb`] of memory.
///
/// What a match finds wrong ([`Problem`]) is kept rather than printed:
/// [`PlainHost::take_problem`] after the match.
#[derive(Debug)]
pub struct PlainHost {
    max_pattern_kb: i64,
    problem: Cell<Option<Problem>>,
}

impl PlainHost {
    /// How much memory one match may use unless told otherwise, in KiB:
    /// Vim's default for 'maxmempattern'.
    pub const DEFAULT_MAX_PATTERN_KB: i64 = 1000;

    /// A host that lets a match use [`Self::DEFAULT_MAX_PATTERN_KB`].
    pub const fn new() -> PlainHost {
        PlainHost::with_max_pattern_kb(Self::DEFAULT_MAX_PATTERN_KB)
    }

    /// A host that lets a match use `kb` KiB of memory.
    pub const fn with_max_pattern_kb(kb: i64) -> PlainHost {
        PlainHost {
            max_pattern_kb: kb,
            problem: Cell::new(None),
        }
    }

    /// What the last match found wrong, if anything; forgotten once taken.
    /// A match that reports a problem has given up: its answer is "no
    /// match" whatever the text holds.
    pub fn take_problem(&self) -> Option<Problem> {
        self.problem.take()
    }
}

impl Default for PlainHost {
    fn default() -> PlainHost {
        PlainHost::new()
    }
}

/// `c` as an ASCII byte, if it is one.
#[inline]
fn ascii(c: Codepoint) -> Option<u8> {
    c.as_byte().filter(u8::is_ascii)
}

impl Env for PlainHost {
    #[inline]
    fn words(&self) -> WordSet {
        WordSet::ASCII
    }

    fn is_ident(&self, c: Codepoint) -> bool {
        ascii(c).is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
    }

    fn is_fname(&self, c: Codepoint) -> bool {
        ascii(c).is_some_and(|b| b.is_ascii_alphanumeric() || b"/.-_+,#$%~=".contains(&b))
    }

    fn is_print(&self, c: Codepoint) -> bool {
        match c.get() {
            ..0x20 | 0x7f..0xa0 => false,
            0x20..0x7f => true,
            _ => is_printable(c),
        }
    }

    #[inline]
    fn to_upper(&self, c: Codepoint) -> Codepoint {
        match ascii(c) {
            Some(b) => Codepoint::byte(b.to_ascii_uppercase()),
            None => Codepoint::new(utf8proc_toupper(c.get())),
        }
    }

    #[inline]
    fn to_lower(&self, c: Codepoint) -> Codepoint {
        match ascii(c) {
            Some(b) => Codepoint::byte(b.to_ascii_lowercase()),
            None => Codepoint::new(utf8proc_tolower(c.get())),
        }
    }

    fn collection_backslash_literal(&self) -> bool {
        false
    }

    fn cursor_at(&self) -> CursorAt {
        CursorAt::default()
    }

    fn previous_substitute(&self) -> Option<Vec<u8>> {
        None
    }

    #[inline]
    fn is_upper(&self, c: Codepoint) -> bool {
        self.to_lower(c) != c
    }

    #[inline]
    fn is_lower(&self, c: Codepoint) -> bool {
        self.to_upper(c) != c
    }

    #[inline]
    fn joins(&self, _: Codepoint, _: Codepoint) -> bool {
        false
    }
}

impl Host for PlainHost {
    fn line(&self, _: LineNr) -> &[u8] {
        b"\0"
    }

    fn line_count(&self) -> LineNr {
        LineNr::ZERO
    }

    fn cursor(&self) -> Option<LPos> {
        None
    }

    fn virtual_col(&self, _: Option<LineNr>, line: &[u8], col: ColNr) -> ColNr {
        let end = usize::try_from(col).unwrap_or(0).min(line.len());
        let mut cells = 0i32;
        let mut at = 0;
        while at < end && line[at] != 0 {
            let c = char_at(&line[at..]);
            cells += if c == b'\t' {
                TABSTOP - cells % TABSTOP
            } else if unicode::is_combining_mark(c) {
                0
            } else if width_class(c) == WidthClass::Wide {
                2
            } else {
                1
            };
            at += char_len(&line[at..]).max(1);
        }
        ColNr::new(cells)
    }

    fn tabstop(&self) -> i64 {
        i64::from(TABSTOP)
    }

    fn mark(&self, _: u8) -> Option<LPos> {
        None
    }

    fn in_visual(&self, _: LineNr, _: ColNr, _: &[u8]) -> bool {
        false
    }

    #[inline]
    fn interrupted(&self) -> bool {
        false
    }

    #[inline]
    fn breakcheck(&self) {}

    #[inline]
    fn has_deadline(&self) -> bool {
        false
    }

    #[inline]
    fn deadline_passed(&self) -> bool {
        false
    }

    fn max_pattern_kb(&self) -> i64 {
        self.max_pattern_kb
    }

    #[cold]
    fn report(&self, problem: Problem) {
        // The first problem is the cause; what follows it is the unwinding.
        if self.problem.get().is_none() {
            self.problem.set(Some(problem));
        }
    }
}
