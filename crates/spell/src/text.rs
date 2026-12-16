//! The text a word is made of: bytes that should be UTF-8 but need not be,
//! often in a fixed buffer with a NUL after the text.
//!
//! Clusters and case are fixed here, where the editor lets options choose: a
//! dictionary is the same dictionary whatever `'casemap'` and
//! `'arabicshape'` say.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int};
use std::borrow::Cow;
use std::io::BufRead;

use unicode::arabic::is_lam_alef;
use unicode::text::{CBytes, cluster_len_in, head_off_in};
use unicode::utf8proc::{utf8proc_tolower, utf8proc_toupper};
use unicode::{UTF8LEN_TAB_ZERO, is_trail_byte};

pub(crate) use unicode::{
    Codepoint, MB_MAXBYTES, UTF8LEN_TAB, char_at, char_len, encode_char, find_char,
    is_combining_mark,
};

/// The length of the cluster at the start of `bytes`; a NUL is a character.
#[inline]
pub(crate) fn cluster_len(bytes: &[u8]) -> usize {
    cluster_len_in(bytes, 0, is_lam_alef)
}

/// The length of the cluster at the start of `bytes`, which end at their
/// first NUL: 0 there.
#[inline]
pub(crate) fn c_cluster_len(bytes: &[u8]) -> usize {
    cluster_len_in(CBytes(bytes), 0, is_lam_alef)
}

/// How far back from byte `at` the cluster covering it starts.
pub(crate) fn head_off(text: &[u8], at: usize) -> usize {
    head_off_in(text, at, is_lam_alef)
}

/// How many clusters `bytes` holds.
pub(crate) fn char_count(bytes: &[u8]) -> usize {
    let (mut at, mut count) = (0, 0);
    while at < bytes.len() {
        at += cluster_len(&bytes[at..]);
        count += 1;
    }
    count
}

/// Is every byte of `bytes` part of a well-formed UTF-8 sequence?
pub(crate) fn valid_utf8(bytes: &[u8]) -> bool {
    let mut at = 0;
    while at < bytes.len() {
        let len = usize::from(UTF8LEN_TAB_ZERO[usize::from(bytes[at])]);
        if len == 0 {
            return false;
        }
        let Some(sequence) = bytes.get(at..at + len) else {
            return false;
        };
        if !sequence[1..].iter().all(|&b| is_trail_byte(b)) {
            return false;
        }
        at += len;
    }
    true
}

pub(crate) fn any_non_ascii(text: &[u8]) -> bool {
    !text.is_ascii()
}

/// A character's case, by Unicode.
pub(crate) trait CaseMap: Copy + PartialEq {
    fn to_upper(self) -> Self;
    fn to_lower(self) -> Self;
    /// Has it an uppercase form?
    fn is_lower(self) -> bool {
        self.to_upper() != self
    }
    /// Has it a lowercase form?
    fn is_upper(self) -> bool {
        self.to_lower() != self
    }
}

impl CaseMap for Codepoint {
    fn to_upper(self) -> Self {
        match u8::try_from(self.get()) {
            Ok(byte) if byte.is_ascii() => Self::from(byte.to_ascii_uppercase()),
            _ => Self::new(utf8proc_toupper(self.get())),
        }
    }

    fn to_lower(self) -> Self {
        match u8::try_from(self.get()) {
            Ok(byte) if byte.is_ascii() => Self::from(byte.to_ascii_lowercase()),
            _ => Self::new(utf8proc_tolower(self.get())),
        }
    }
}

/// The byte at `at`, a NUL past the end.
#[inline(always)]
pub(crate) fn byte_at(text: &[u8], at: usize) -> u8 {
    text.get(at).copied().unwrap_or(0)
}

/// `bytes` up to their first NUL, or all of them.
#[inline]
pub(crate) fn until_nul(bytes: &[u8]) -> &[u8] {
    &bytes[..find_byte(bytes, 0).unwrap_or(bytes.len())]
}

/// Where `needle` first is in `hay`.
#[inline]
pub(crate) fn find_byte(hay: &[u8], needle: u8) -> Option<usize> {
    hay.iter().position(|&byte| byte == needle)
}

/// Whether `a` and `b` agree for `n` bytes, or up to a NUL they share.
pub(crate) fn ncmp_eq(a: &[u8], b: &[u8], n: usize) -> bool {
    for at in 0..n {
        let byte = byte_at(a, at);
        if byte != byte_at(b, at) {
            return false;
        }
        if byte == 0 {
            break;
        }
    }
    true
}

/// `text` as a C string: up to its first NUL, copied only when it has none.
pub(crate) fn c_text(text: &[u8]) -> Cow<'_, CStr> {
    match CStr::from_bytes_until_nul(text) {
        Ok(terminated) => Cow::Borrowed(terminated),
        Err(_) => Cow::Owned(
            std::ffi::CString::new(text).expect("no NUL was found in the bytes just above"),
        ),
    }
}

pub(crate) fn is_white(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t')
}

/// How many leading bytes of `text` are spaces or tabs.
pub(crate) fn white(text: &[u8]) -> usize {
    text.iter().take_while(|&&byte| is_white(byte)).count()
}

/// The number the digits at `at` make, 0 for none of them, kept inside an
/// `int`, and where they end.
pub(crate) fn digits_at(text: &[u8], at: usize) -> (c_int, usize) {
    let (number, used) = decimal(&text[at..]);
    (number.unwrap_or(c_int::MAX), at + used)
}

/// C's `atoi`: the number `text` starts with, kept inside an `int`.
pub(crate) fn atoi(text: &[u8]) -> c_int {
    let space = |b: &&u8| matches!(b, b' ' | b'\t'..=b'\r');
    let text = &text[text.iter().take_while(space).count()..];
    let (negative, digits) = match text.split_first() {
        Some((b'-', rest)) => (true, rest),
        Some((b'+', rest)) => (false, rest),
        _ => (false, text),
    };
    match decimal(digits).0 {
        Some(number) if negative => -number,
        Some(number) => number,
        None if negative => c_int::MIN,
        None => c_int::MAX,
    }
}

/// The number the leading digits of `text` make, if it fits an `int`, and how
/// many of them there are.
fn decimal(text: &[u8]) -> (Option<c_int>, usize) {
    let used = text.iter().take_while(|b| b.is_ascii_digit()).count();
    let number = text[..used].iter().try_fold(0, |number: c_int, &b| {
        number.checked_mul(10)?.checked_add(c_int::from(b - b'0'))
    });
    (number, used)
}

/// Read a line into `line`, its newline included, keeping at most `size - 1`
/// bytes of it. `false` at the end of the file, and where it cannot be read.
pub(crate) fn read_line(file: &mut impl BufRead, line: &mut Vec<u8>, size: usize) -> bool {
    line.clear();
    let mut any = false;
    loop {
        let available = match file.fill_buf() {
            Ok([]) => return any,
            Ok(available) => available,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return any,
        };
        any = true;
        let (take, ended) = match find_byte(available, b'\n') {
            Some(at) => (at + 1, true),
            None => (available.len(), false),
        };
        let room = (size - 1).saturating_sub(line.len());
        line.extend_from_slice(&available[..take.min(room)]);
        file.consume(take);
        if ended {
            return true;
        }
    }
}

/// A byte length as the C `int` it is counted in.
///
/// # Panics
///
/// When it does not fit one: no word or section is near that long.
#[inline]
pub(crate) fn len_as_int(len: usize) -> c_int {
    c_int::try_from(len).unwrap_or_else(|_| panic!("length {len} does not fit in a C int"))
}

/// An index or length kept in a C `int`, as the subscript it is. A negative
/// one is past the end of everything.
#[inline(always)]
pub(crate) const fn as_index(n: c_int) -> usize {
    n.cast_unsigned() as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_stays_inside_an_int() {
        assert_eq!(digits_at(b"a12b", 1), (12, 3));
        assert_eq!(digits_at(b"ab", 1), (0, 1));
        assert_eq!(digits_at(b"99999999999,", 0), (c_int::MAX, 11));
        assert_eq!(atoi(b" \t-12x"), -12);
        assert_eq!(atoi(b"x"), 0);
        assert_eq!(atoi(b"99999999999"), c_int::MAX);
    }

    #[test]
    fn a_long_line_loses_its_end() {
        let mut text = vec![b'x'; 300];
        text.extend_from_slice(b"\nnext\nlast");
        let mut file = std::io::BufReader::with_capacity(16, &text[..]);
        let mut line = Vec::new();
        assert!(read_line(&mut file, &mut line, 10));
        assert_eq!(line, b"xxxxxxxxx");
        assert!(read_line(&mut file, &mut line, 10));
        assert_eq!(line, b"next\n");
        assert!(read_line(&mut file, &mut line, 10));
        assert_eq!(line, b"last");
        assert!(!read_line(&mut file, &mut line, 10));
    }

    #[test]
    fn case_is_unicodes() {
        let upper = |c: char| Codepoint::from(c).to_upper();
        assert_eq!(upper('a'), Codepoint::from('A'));
        assert_eq!(upper('é'), Codepoint::from('É'));
        assert!(Codepoint::from('Ä').is_upper() && !Codepoint::from('1').is_lower());
    }

    #[test]
    fn lam_and_alef_are_one_character() {
        assert_eq!(char_count("لا".as_bytes()), 1);
        assert_eq!(char_count("e\u{301}x".as_bytes()), 2);
    }
}
