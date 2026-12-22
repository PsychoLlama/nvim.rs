//! The ASCII range, and text that ends at its first NUL.
//!
//! The predicates are the ones Vim uses instead of `<ctype.h>`: independent
//! of the locale and defined for every `int`, the negative values a `char`
//! widens to and the terminal codes above 0x80 included. Each takes anything
//! that widens to an `int` without loss, so a byte of text and a code point
//! ask the same function. The C had them as `static inline`s in a header,
//! and every crate split out of the editor took its own copy; this is the
//! one they share.
//!
//! The rest read the text the C code held as NUL-terminated strings and the
//! port holds as slices: past the end of a slice is a NUL, and a slice's
//! first NUL ends its text.

#![forbid(unsafe_code)]

/// The byte `c` is, when it is one: an ASCII class is a question about a
/// byte, and nothing outside `0..=0xff` answers yes to any of them.
#[inline(always)]
fn as_byte(c: i32) -> Option<u8> {
    u8::try_from(c).ok()
}

/// A decimal digit.
#[inline]
pub fn ascii_isdigit(c: impl Into<i32>) -> bool {
    as_byte(c.into()).is_some_and(|b| b.is_ascii_digit())
}

/// `ASCII_ISALPHA`: an unaccented Latin letter.
#[inline]
pub fn ascii_isalpha(c: impl Into<i32>) -> bool {
    // A negative byte fails, rather than wrapping into a letter -- which is
    // what the C macro's unsigned cast does.
    as_byte(c.into()).is_some_and(|b| b.is_ascii_alphabetic())
}

/// `ASCII_ISUPPER`: an unaccented upper-case Latin letter.
#[inline]
pub fn ascii_isupper(c: impl Into<i32>) -> bool {
    as_byte(c.into()).is_some_and(|b| b.is_ascii_uppercase())
}

/// A binary digit.
#[inline]
pub fn ascii_isbdigit(c: impl Into<i32>) -> bool {
    as_byte(c.into()).is_some_and(|b| b == b'0' || b == b'1')
}

/// A hexadecimal digit, in either case.
#[inline]
pub fn ascii_isxdigit(c: impl Into<i32>) -> bool {
    as_byte(c.into()).is_some_and(|b| b.is_ascii_hexdigit())
}

/// A character that may appear in an identifier: a letter, a digit or `_`.
#[inline]
pub fn ascii_isident(c: impl Into<i32>) -> bool {
    as_byte(c.into()).is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Horizontal whitespace: a space or a tab. Vim's notion of "white".
#[inline]
pub fn ascii_iswhite(c: impl Into<i32>) -> bool {
    as_byte(c.into()).is_some_and(|b| b == b' ' || b == b'\t')
}

/// Horizontal whitespace, or the end of the string.
#[inline]
pub fn ascii_iswhite_or_nul(c: impl Into<i32>) -> bool {
    as_byte(c.into()).is_some_and(|b| matches!(b, b' ' | b'\t' | 0))
}

/// Horizontal whitespace, a newline, or the end of the string.
#[inline]
pub fn ascii_iswhite_nl_or_nul(c: impl Into<i32>) -> bool {
    as_byte(c.into()).is_some_and(|b| matches!(b, b' ' | b'\t' | b'\n' | 0))
}

/// Whitespace as `isspace()` sees it: `\t\n\v\f\r` or a space.
#[inline]
pub fn ascii_isspace(c: impl Into<i32>) -> bool {
    as_byte(c.into()).is_some_and(|b| (9..=13).contains(&b) || b == b' ')
}

/// A space or a tab: [`ascii_iswhite`] for a byte.
#[inline]
pub fn is_white(byte: u8) -> bool {
    byte == b' ' || byte == b'\t'
}

/// How many leading bytes of `text` are spaces or tabs: the slice form of
/// upstream's `skipwhite`.
#[inline]
pub fn white(text: &[u8]) -> usize {
    text.iter().take_while(|&&byte| is_white(byte)).count()
}

/// The value of the hexadecimal digit `c`. Anything else answers as a
/// decimal digit would, as upstream's `hex2nr` does: callers test first.
#[inline]
pub fn hex2nr(c: u8) -> i32 {
    match c {
        b'a'..=b'f' => i32::from(c - b'a') + 10,
        b'A'..=b'F' => i32::from(c - b'A') + 10,
        _ => i32::from(c) - i32::from(b'0'),
    }
}

/// The byte at `text[at]`, or NUL past the end: the bytes, then NUL forever.
#[inline(always)]
pub fn byte_at(text: &[u8], at: usize) -> u8 {
    text.get(at).copied().unwrap_or(0)
}

/// Where the first `needle` is in `hay`.
///
/// A loop that leaves at the first hit is not vectorised, so the search goes
/// a block at a time: whether a block holds the needle is asked of all its
/// bytes with no branch between them, which the compiler turns into vector
/// compares, and only the block that does is searched byte by byte.
///
/// Measured (instructions, release): in line like this, a search over an
/// ordinary line costs less than the call to the C library's `memchr` did;
/// over a megabyte it costs about 0.2 instructions a byte more than that
/// `memchr`'s AVX2. The standard library's own search (`[u8]::contains`,
/// `BufRead::skip_until`) is a word at a time and costs four times what
/// the blocks do.
#[inline]
pub fn memchr_in(hay: &[u8], needle: u8) -> Option<usize> {
    const STRIDE: usize = 32;
    let mut clear = 0;
    for block in hay.as_chunks::<STRIDE>().0 {
        if block
            .iter()
            .fold(false, |hit, &byte| hit | (byte == needle))
        {
            break;
        }
        clear += STRIDE;
    }
    hay[clear..]
        .iter()
        .position(|&byte| byte == needle)
        .map(|at| clear + at)
}

/// Where the first NUL in `text` is, or its length: `strlen` over a slice.
#[inline(always)]
pub fn nul_at(text: &[u8]) -> usize {
    memchr_in(text, 0).unwrap_or(text.len())
}

/// `bytes` up to their first NUL, or all of them.
#[inline]
pub fn until_nul(bytes: &[u8]) -> &[u8] {
    &bytes[..nul_at(bytes)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_class_is_a_question_about_a_byte() {
        assert!(ascii_isdigit(b'7') && ascii_isdigit(i32::from(b'0')));
        assert!(!ascii_isdigit(-1) && !ascii_isdigit(0x137));
        assert!(ascii_isident(b'_') && !ascii_isident(b'-'));
        assert!(ascii_iswhite_or_nul(0) && !ascii_iswhite(0));
        assert!(ascii_isspace(0x0b) && !ascii_iswhite(0x0b));
        assert!(
            !ascii_isalpha(-191),
            "a negative byte does not wrap into a letter"
        );
    }

    #[test]
    fn text_ends_at_its_first_nul() {
        assert_eq!(byte_at(b"ab", 1), b'b');
        assert_eq!(byte_at(b"ab", 2), 0);
        assert_eq!(until_nul(b"ab\0cd"), b"ab");
        assert_eq!(until_nul(b"abc"), b"abc");
        let long = [b'x'; 100];
        assert_eq!(nul_at(&long), 100);
        let mut late = [b'x'; 100];
        late[70] = 0;
        assert_eq!(nul_at(&late), 70);
        assert_eq!(memchr_in(&late, b'y'), None);
        assert_eq!(white(b" \t x"), 3);
        assert_eq!((hex2nr(b'f'), hex2nr(b'B'), hex2nr(b'7')), (15, 11, 7));
    }
}
