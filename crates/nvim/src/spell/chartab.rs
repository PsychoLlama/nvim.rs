//! Which characters are letters, and what case they are in.
//!
//! Spell checking cannot use the locale's idea of a letter: a `.spl` file
//! has to mean the same thing wherever it is loaded. So every language
//! carries its own answer, and a [`CharTable`] holds the one in force — a
//! byte-indexed table of "is a word character", "is upper case", and the
//! folded and upper-cased forms.
//!
//! Only bytes below 256 live in the table. Wider characters are classified
//! by their class instead, through [`WordChars::is_wide_word`], and folded
//! and upper-cased by the general [`Codepoint::fold`]/[`Codepoint::to_upper`].
//!
//! A table starts as [`CharTable::unicode`]; a `.spl` file's
//! `FOL`/`LOW`/`UPP` section replaces it wholesale ([`CharTable::adopt`]),
//! and every file read after that has to agree with it.
//!
//! What a lookup asks is a table together with one window's [`WordChars`]:
//! [`Chars`], which is where the case helpers the rest of the subsystem uses
//! sit. [`Chars::captype`] classifies a word's capitalisation into the
//! `WF_*` flags the word tree stores, and [`CharTable::make_case_word`]
//! applies those flags back to a folded word to reconstruct how it should be
//! spelled.

#![forbid(unsafe_code)]

use crate::cstr::byte_at;
use crate::mbyte::CaseMap;
use crate::mbyte::Codepoint;
use crate::spell::WordFlags;
use core::ffi::c_int;

use crate::mbyte::MB_MAXBYTES;
use crate::mbyte::{c_cluster_len, char_at, char_len, encode_char, head_off};

use super::{MAXWLEN, WordChars};

/// What the spell files loaded say about the characters below 256.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CharTable {
    pub(crate) word: [bool; 256],
    pub(crate) upper_case: [bool; 256],
    pub(crate) fold: [u8; 256],
    pub(crate) upper: [u8; 256],
    /// A spell file's section is in here, so the next one has to agree.
    from_file: bool,
}

/// A spell file says something else of its word characters than the files
/// already loaded. The table is one for all of them, so two that disagree
/// cannot be loaded together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WordCharsDiffer;

impl CharTable {
    /// No character is a letter: the table before anything is set up.
    pub const EMPTY: Self = Self {
        word: [false; 256],
        upper_case: [false; 256],
        fold: [0; 256],
        upper: [0; 256],
        from_file: false,
    };

    /// The ASCII answers: digits and letters are word characters, `A`-`Z`
    /// are upper case, and everything else maps to itself.
    ///
    /// Digits are included even though a word may not *start* with one; that
    /// restriction is handled where words are looked up.
    pub fn ascii() -> Self {
        let mut table = Self::EMPTY;
        for b in 0..=u8::MAX {
            let at = usize::from(b);
            table.word[at] = b.is_ascii_alphanumeric();
            table.upper_case[at] = b.is_ascii_uppercase();
            table.fold[at] = b.to_ascii_lowercase();
            table.upper[at] = b.to_ascii_uppercase();
        }
        table
    }

    /// What Unicode says of the characters below 256: the table while no
    /// spell file has replaced it.
    pub fn unicode() -> Self {
        let mut table = Self::ascii();
        for b in 128..=u8::MAX {
            let (c, at) = (Codepoint::from(b), usize::from(b));
            table.upper_case[at] = c.is_upper();
            table.word[at] = table.upper_case[at] || c.is_lower();
            // The folded and upper-cased values of 0xb5 differ between latin1
            // and utf-8, which used to raise E763 for no good reason. Keep the
            // latin1 answer for both.
            table.fold[at] = u8::try_from(c.fold()).unwrap_or(b);
            table.upper[at] = u8::try_from(c.to_upper()).unwrap_or(b);
        }
        table
    }

    /// Take `new`, which a spell file describes, as the table, or check that
    /// it agrees with the one an earlier file left.
    pub(crate) fn adopt(&mut self, mut new: Self) -> Result<(), WordCharsDiffer> {
        new.from_file = true;
        if self.from_file && *self != new {
            return Err(WordCharsDiffer);
        }
        *self = new;
        Ok(())
    }

    /// Whether `c` is upper case, by the table below 128 and by the general
    /// rules above it.
    #[inline]
    pub fn is_upper(&self, c: Codepoint) -> bool {
        if c >= 128 {
            c.is_upper()
        } else {
            self.upper_case[tab_index(c)]
        }
    }

    /// `c` folded for comparison, by the table below 128 and by the general
    /// rules above it.
    #[inline]
    pub fn fold(&self, c: Codepoint) -> Codepoint {
        if c >= 128 {
            c.fold()
        } else {
            Codepoint::from(self.fold[tab_index(c)])
        }
    }

    /// The upper-case form of `c`, by the table below 128 and by the general
    /// rules above it.
    pub fn to_upper(&self, c: Codepoint) -> Codepoint {
        if c >= 128 {
            c.to_upper()
        } else {
            Codepoint::from(self.upper[tab_index(c)])
        }
    }

    /// Copy `word` into `out`, upper-casing (or folding) the first character,
    /// NUL terminated. At most [`MAXWLEN`] bytes of `out` are used, terminator
    /// included; the copy stops short rather than overflow. `word` ends at a
    /// NUL or at its end.
    pub fn onecap_copy(&self, word: &[u8], out: &mut [u8], upper: bool) {
        let mut c = char_at(word);
        let first = if byte_at(word, 0) == 0 {
            0
        } else {
            char_len(word)
        };
        c = if upper {
            self.to_upper(c)
        } else {
            self.fold(c)
        };
        let l = encode_char(c, out);
        put_cstr(out, l, tail(word, first), MAXWLEN - l);
    }

    /// Copy `word` into `out` with every character upper-cased, NUL
    /// terminated. At most [`MAXWLEN`] bytes of `out` are used; the copy stops
    /// short rather than overflow. `word` ends at a NUL or at its end.
    pub fn allcap_copy(&self, word: &[u8], out: &mut [u8]) {
        let mut d = 0;
        let mut s = 0;
        while byte_at(word, s) != 0 {
            let rest = &word[s..];
            let mut c = char_at(rest);
            s += char_len(rest);
            if c == 0xdf {
                // German sharp s upper-cases to two characters; the second
                // goes through the usual path below.
                c = Codepoint::byte(b'S');
                if d >= MAXWLEN - 1 {
                    break;
                }
                out[d] = b'S';
                d += 1;
            } else {
                c = self.to_upper(c);
            }

            if d >= MAXWLEN - MB_MAXBYTES {
                break;
            }
            d += encode_char(c, &mut out[d..]);
        }
        out[d] = 0;
    }

    /// Write the folded word `fword` into `out` with the capitalisation that
    /// `flags` (as produced by [`Chars::captype`]) describes, NUL terminated.
    pub fn make_case_word(&self, fword: &[u8], out: &mut [u8], flags: WordFlags) {
        if flags.has(WordFlags::ALLCAP) {
            self.allcap_copy(fword, out);
        } else if flags.has(WordFlags::ONECAP) {
            self.onecap_copy(fword, out, true);
        } else {
            put_cstr(out, 0, fword, usize::MAX);
        }
    }
}

/// A character the caller has tested below 256 (or 128), as the index of a
/// 256-entry table. A character is never negative, so this is the C's `[c]`
/// with no test of its own: these lookups run once per character checked.
#[inline(always)]
fn tab_index(c: Codepoint) -> usize {
    c.get().cast_unsigned() as usize
}

/// What a lookup is told of characters: the spell files' table, and what one
/// window's languages and options add to it.
#[derive(Copy, Clone, Debug)]
pub struct Chars<'a> {
    pub table: &'a CharTable,
    pub words: &'a WordChars,
}

impl Chars<'_> {
    /// Whether `c` is a word character by itself.
    #[inline]
    fn is_word_char(self, c: Codepoint) -> bool {
        if c > 255 {
            return self.words.is_wide_word(c);
        }
        self.table.word[tab_index(c)]
    }

    /// Whether `p` starts with a word character.
    ///
    /// `p` is the text from the position of interest to the end of its string;
    /// its end, or a NUL in it, is the terminator.
    ///
    /// A "midword" character — one listed in the language's `MIDWORD` — counts
    /// as a word character when a word character follows it, so that
    /// `they're` is one word but `they there` is two. That only works past the
    /// first character of a word, which is all the callers need.
    #[inline]
    pub fn is_word(self, p: &[u8]) -> bool {
        let first = p.first().copied().unwrap_or(0);
        let mut s = p;
        if first != 0 && first < 0x80 && p.get(1).is_none_or(|&next| next < 0x80) {
            // Be quick for ASCII: one byte, and nothing composing on it.
            if self.words.is_midword(Codepoint::byte(first)) {
                s = &p[1..];
            }
        } else {
            // An illegal byte is a cluster of its own and reads as its value,
            // so it lands in the table like any other byte below 256.
            if self.words.is_midword(char_at(p)) {
                s = tail(p, c_cluster_len(p));
            }
        }

        self.is_word_char(char_at(s))
    }

    /// Whether `p` starts with a word character, ignoring midword characters.
    pub fn is_word_not_mid(self, p: &[u8]) -> bool {
        self.is_word_char(char_at(p))
    }

    /// The end of the word `text` starts with, as an offset into it.
    pub fn word_end(self, text: &[u8]) -> usize {
        let mut p = 0;
        while byte_at(text, p) != 0 && self.is_word(tail(text, p)) {
            p += step(text, p);
        }
        p
    }

    /// Where the word that ends before `from` in `line` starts: 0 for one at
    /// the start of the line, and where there is none.
    pub fn word_start(self, line: &[u8], from: usize) -> usize {
        // Back up to a word character.
        let mut p = from;
        while p > 0 {
            p -= head_off(line, p - 1) + 1;
            if self.is_word_not_mid(&line[p..]) {
                break;
            }
        }
        // Then back to the start of that word.
        while p > 0 {
            let start = p;
            p -= head_off(line, p - 1) + 1;
            if !self.is_word(&line[p..]) {
                return start;
            }
        }
        0
    }

    /// Wide-character [`Chars::is_word`]: `w` is the tail of a character array
    /// starting at the position of interest, its end or a zero the terminator.
    pub(super) fn is_word_wide(self, w: &[c_int]) -> bool {
        let first = w.first().copied().unwrap_or(0);
        let c = if self.words.is_midword(Codepoint::new(first)) {
            w.get(1).copied().unwrap_or(0)
        } else {
            first
        };

        self.is_word_char(Codepoint::new(c))
    }

    /// Case-fold the first `len` bytes of `text` into `out`, NUL terminated,
    /// using the character definitions from the `.spl` file. Folding may change
    /// the length.
    ///
    /// `text` runs on past `len` to the end of its string: whether a Greek
    /// sigma ends a word depends on what follows it.
    ///
    /// Answers how many bytes it wrote before the terminator: `Err` with that
    /// count when the result did not fit in `out`.
    pub fn casefold(self, text: &[u8], len: usize, out: &mut [u8]) -> Result<usize, usize> {
        let buflen = out.len();
        if len >= buflen {
            if let Some(first) = out.first_mut() {
                *first = 0;
            }
            return Err(0);
        }

        let mut outi = 0;
        let mut p = 0;
        while p < len {
            if outi + MB_MAXBYTES > buflen {
                out[outi] = 0;
                return Err(outi);
            }
            // ASCII folds through the table, one byte for one; what the table
            // answers may still need two bytes.
            if let Some(&b) = text.get(p)
                && b < 0x80
            {
                p += 1;
                let folded = self.table.fold[usize::from(b)];
                if folded < 0x80 {
                    out[outi] = folded;
                    outi += 1;
                } else {
                    outi += encode_char(Codepoint::from(folded), &mut out[outi..]);
                }
                continue;
            }
            let rest = tail(text, p);
            let mut c = char_at(rest);
            p += char_len(rest).max(1);
            if c.get() == 0x3a3 || c.get() == 0x3c2 {
                // Greek sigma folds to the final form at the end of a word
                // and to the medial form anywhere else.
                c = if p == len || !self.is_word(tail(text, p)) {
                    Codepoint::new(0x3c2)
                } else {
                    Codepoint::new(0x3c3)
                };
            } else {
                c = self.table.fold(c);
            }
            outi += encode_char(c, &mut out[outi..]);
        }
        out[outi] = 0;
        Ok(outi)
    }

    /// Classify the capitalisation of `text[..end]` as one of
    /// `WordFlags::ONECAP`, `WordFlags::ALLCAP`, `WordFlags::KEEPCAP`, or zero
    /// for all lower case. A NUL before `end` ends the word too.
    ///
    /// `text` may run on past `end`: the scan for the first word character
    /// reads the character at `end` before it asks whether the word is over,
    /// as upstream's does.
    ///
    /// `WordFlags::KEEPCAP` means the pattern is neither of the simple ones —
    /// "MacBeth" — so the word tree has to store it spelled out.
    pub fn captype(self, text: &[u8], end: usize) -> WordFlags {
        let at_end = |p: usize| p >= end || byte_at(text, p) == 0;
        // Skip over any leading non-word characters.
        let mut p = 0;
        while !self.is_word_not_mid(tail(text, p)) {
            if at_end(p) {
                return WordFlags::NONE;
            }
            p += step(text, p);
        }

        let c = char_at(tail(text, p));
        p += step(text, p);
        let mut allcap = self.table.is_upper(c);
        let firstcap = allcap;
        let mut past_second = false;

        while !at_end(p) {
            let rest = tail(text, p);
            if self.is_word_not_mid(rest) {
                if !self.table.is_upper(char_at(rest)) {
                    // A lower-case letter after two upper-case ones, or
                    // after a mix, cannot be described by a flag.
                    if past_second && allcap {
                        return WordFlags::KEEPCAP;
                    }
                    allcap = false;
                } else if !allcap {
                    return WordFlags::KEEPCAP;
                }
                past_second = true;
            }
            p += step(text, p);
        }

        if allcap {
            WordFlags::ALLCAP
        } else if firstcap {
            WordFlags::ONECAP
        } else {
            WordFlags::NONE
        }
    }
}

/// `text` from byte `at` on, or nothing when `at` is at or past its end:
/// what the pointer walks read as the terminator.
#[inline]
pub(crate) fn tail(text: &[u8], at: usize) -> &[u8] {
    text.get(at..).unwrap_or(&[])
}

/// How far the character at `at` in `text` reaches: one byte for ASCII
/// with nothing composing on it, else the cluster -- and one byte at a NUL
/// or the end, so a walk always moves.
#[inline]
pub(crate) fn step(text: &[u8], at: usize) -> usize {
    match text.get(at..at + 2) {
        Some(&[first, next]) if first < 0x80 && next < 0x80 && first != 0 => 1,
        _ => c_cluster_len(tail(text, at)).max(1),
    }
}

/// Copy the C string `src` into `out` at `at`, cut so that terminator
/// included it fills no more than `room` bytes there: `xstrlcpy`. Answers
/// where the terminator went.
fn put_cstr(out: &mut [u8], at: usize, src: &[u8], room: usize) -> usize {
    let mut d = at;
    for &b in src.iter().take(room.saturating_sub(1)) {
        if b == 0 {
            break;
        }
        out[d] = b;
        d += 1;
    }
    out[d] = 0;
    d
}

/// The length in bytes of the first `flen` bytes' worth of *characters* of
/// `fword`, measured in the unfolded `word`.
///
/// Folding can change how many bytes a character takes, so a length into
/// the folded word has to be converted before it can index the original.
pub fn nofold_len(fword: &[u8], flen: usize, word: &[u8]) -> usize {
    let mut i = 0;
    let mut p = 0;
    while p < flen {
        i += 1;
        p += step(fword, p);
    }

    // At the word's NUL the pointer walk stood still, so a folded word
    // longer in characters than the original lands on its end.
    let mut p = 0;
    while i > 0 {
        i -= 1;
        p += c_cluster_len(tail(word, p));
    }
    p
}

/// Whether byte `n` is one of `set`'s, up to a NUL in it. Like `strchr()`
/// but independent of the locale.
pub fn byte_in_str(set: &[u8], n: c_int) -> bool {
    set.iter()
        .take_while(|&&b| b != 0)
        .any(|&b| c_int::from(b) == n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nofold_len_counts_characters_across() {
        // Two-byte characters on both sides: the length carries over as is.
        assert_eq!(nofold_len("éa".as_bytes(), 3, "éa".as_bytes()), 3);
        // An ASCII fold of a two-byte character's slot: one character is
        // two bytes of the original.
        assert_eq!(nofold_len(b"ea", 1, "éa".as_bytes()), 2);
    }

    #[test]
    fn nofold_len_stops_at_the_original_words_end() {
        // The folded text runs on past what the original holds; the walk
        // over the original stands still at its end, as the pointer walk
        // did at its NUL, rather than stepping past it.
        assert_eq!(nofold_len(b"abcd", 4, b"ab"), 2);
        assert_eq!(nofold_len(b"abcd", 4, b"ab\0zz"), 2);
    }

    #[test]
    fn byte_in_str_stops_at_the_nul() {
        assert!(byte_in_str(b"abc", c_int::from(b'b')));
        assert!(!byte_in_str(b"a\0b", c_int::from(b'b')));
    }
}
