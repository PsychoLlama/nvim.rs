//! Reading and comparing multibyte text: the readers over a line that
//! keeps its terminator, the byte searches, and comparing under
//! 'ignorecase' and `\Z` -- the Hebrew decomposition table, the case- and
//! composing-aware string compare, and the case-folded character search.
//!
//! What makes two characters one cluster is Unicode's rule plus whatever
//! the host adds ([`crate::Env::joins`]); every reader that steps by
//! cluster takes that as a [`Joins`].

#![forbid(unsafe_code)]

use core::ffi::c_int;

use unicode::text::{CBytes, Joins, cluster_len_in, head_off_in, joins_with};
use unicode::{Codepoint, GraphemeState, char_at, char_len, find_char, strnicmp_in};

use super::Rex;
use crate::cstr;
use crate::host::Host;
use crate::{byte_count, low_byte};

pub(crate) use unicode::{MAX_MCO, MB_MAXBYTES};

/// How many bytes `c` encodes to, as the `int` the engines count in.
#[inline]
pub(crate) fn utf_char2len(c: Codepoint) -> c_int {
    match c.utf8_len() {
        1 => 1,
        2 => 2,
        3 => 3,
        4 => 4,
        5 => 5,
        _ => 6,
    }
}

/// Where the first `needle` in `hay` is.
///
/// The scan for a pattern's first character runs over what is left of a
/// line every time a match has nowhere to go on from, and a line is
/// usually short and sometimes megabytes. A loop that leaves at the first
/// hit is not vectorised, so the search goes a block at a time: whether a
/// block holds the needle is asked of all its bytes with no branch between
/// them, which the compiler turns into vector compares, and only the block
/// that does is searched byte by byte.
///
/// Measured (instructions, release): in line like this, a search over an
/// ordinary line costs less than the call to the C library's `memchr` did;
/// over a megabyte it costs about 0.2 instructions a byte more than that
/// `memchr`'s AVX2. The standard library's own search (`[u8]::contains`,
/// `BufRead::skip_until`) is a word at a time and costs four times what
/// the blocks do.
#[inline]
pub(crate) fn memchr_in(hay: &[u8], needle: u8) -> Option<usize> {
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

/// Where the first `needle` is in the NUL-terminated string `hay` starts
/// with, in one pass. For the short strings a program holds (a `[]`
/// operand): a line takes [`memchr_in`].
#[inline]
fn strchr_in(hay: &[u8], needle: u8) -> Option<usize> {
    if needle == 0 {
        return None;
    }
    let mut at = 0;
    while at < hay.len() {
        let byte = hay[at];
        if byte == needle {
            return Some(at);
        }
        if byte == 0 {
            return None;
        }
        at += 1;
    }
    None
}

/// How long the NUL-terminated string `hay` starts with is. For the short
/// strings a program holds.
#[inline]
fn strlen_in(hay: &[u8]) -> usize {
    let mut at = 0;
    while at < hay.len() && hay[at] != 0 {
        at += 1;
    }
    at
}

/// The base characters of U+FB20..U+FB4F, the Hebrew presentation forms, so
/// that `\Z` can treat a precomposed form and its parts as equal. Entries
/// are `[base, point, dagesh]` with unused slots left 0; a few forms
/// decompose to another presentation form rather than to base letters.
static DECOMP_TABLE: [[c_int; 3]; 48] = [
    [0x5e2, 0, 0],
    [0x5d0, 0, 0],
    [0x5d3, 0, 0],
    [0x5d4, 0, 0],
    [0x5db, 0, 0],
    [0x5dc, 0, 0],
    [0x5dd, 0, 0],
    [0x5e8, 0, 0],
    [0x5ea, 0, 0],
    [b'+' as c_int, 0, 0],
    [0x5e9, 0x5c1, 0],
    [0x5e9, 0x5c2, 0],
    [0x5e9, 0x5c1, 0x5bc],
    [0x5e9, 0x5c2, 0x5bc],
    [0x5d0, 0x5b7, 0],
    [0x5d0, 0x5b8, 0],
    [0x5d0, 0x5b4, 0],
    [0x5d1, 0x5bc, 0],
    [0x5d2, 0x5bc, 0],
    [0x5d3, 0x5bc, 0],
    [0x5d4, 0x5bc, 0],
    [0x5d5, 0x5bc, 0],
    [0x5d6, 0x5bc, 0],
    [0xfb37, 0, 0],
    [0x5d8, 0x5bc, 0],
    [0x5d9, 0x5bc, 0],
    [0x5da, 0x5bc, 0],
    [0x5db, 0x5bc, 0],
    [0x5dc, 0x5bc, 0],
    [0xfb3d, 0, 0],
    [0x5de, 0x5bc, 0],
    [0xfb3f, 0, 0],
    [0x5e0, 0x5bc, 0],
    [0x5e1, 0x5bc, 0],
    [0xfb42, 0, 0],
    [0x5e3, 0x5bc, 0],
    [0x5e4, 0x5bc, 0],
    [0xfb45, 0, 0],
    [0x5e6, 0x5bc, 0],
    [0x5e7, 0x5bc, 0],
    [0x5e8, 0x5bc, 0],
    [0x5e9, 0x5bc, 0],
    [0x5ea, 0x5bc, 0],
    [0x5d5, 0x5b9, 0],
    [0x5d1, 0x5bf, 0],
    [0x5db, 0x5bf, 0],
    [0x5e4, 0x5bf, 0],
    [0x5d0, 0x5dc, 0],
];

/// Split a Hebrew presentation form into its parts. Anything else is its
/// own first part, with the other two 0.
#[inline]
pub(crate) fn decompose(c: c_int) -> [c_int; 3] {
    match usize::try_from(c - 0xfb20) {
        Ok(i) if i < DECOMP_TABLE.len() => DECOMP_TABLE[i],
        _ => [c, 0, 0],
    }
}

/// `strncmp` over two NUL-terminated slices: the first difference within
/// `n` bytes, stopping at a terminator.
#[inline]
fn compare_prefix(s1: &[u8], s2: &[u8], n: usize) -> c_int {
    for i in 0..n {
        let (a, b) = (cstr::byte_at(s1, i), cstr::byte_at(s2, i));
        if a != b {
            return if a < b { -1 } else { 1 };
        }
        if a == 0 {
            break;
        }
    }
    0
}

/// Compare `*n` bytes of `s1` against `s2` under the current 'ignorecase'
/// and `\Z` settings. On a match `*n` is lowered to the number of bytes of
/// `s2` that were consumed, which can differ from the bytes of `s1` when a
/// case fold or a decomposition changed the encoded length.
///
/// Both are NUL-terminated slices; nothing past a terminator is read.
pub(crate) fn cstrncmp<H: Host>(rex: Rex<'_, H>, s1: &[u8], s2: &[u8], n: &mut c_int) -> c_int {
    // A negative count was a huge `size_t` upstream: no bound but the NUL.
    let bound = |n: c_int| usize::try_from(n).unwrap_or(usize::MAX);
    let mut result = if !rex.reg_ic() {
        compare_prefix(s1, s2, bound(*n))
    } else {
        // Count the characters `*n` bytes of s1 spans, then measure how
        // many bytes the same count takes in s2. NB: upstream subtracts
        // the length of s1's *first* character every time round rather
        // than the current one's, so a multibyte s1 overcounts the
        // characters; the result feeds only the length hint below, and
        // the quirk is load-bearing for what `*n` comes back as.
        // Counted in signed bytes, as upstream's `int`s: a negative `*n`
        // counts nothing.
        let joins = rex.joins();
        let first = cluster_len_at(s1, 0, joins).cast_signed();
        let mut p = 0;
        let mut chars = 0;
        let mut left = *n as isize;
        while left > 0 && cstr::byte_at(s1, p) != 0 {
            left -= first;
            p += cluster_len_at(s1, p, joins);
            chars += 1;
        }
        p = 0;
        while chars > 0 && cstr::byte_at(s2, p) != 0 {
            chars -= 1;
            p += cluster_len_at(s2, p, joins);
        }
        // `strnicmp_in` ends either side at a NUL itself.
        let result = strnicmp_in(head(s1, bound(*n)), head(s2, p));
        if result == 0 && p.cast_signed() < *n as isize {
            *n = byte_count(p);
        }
        result
    };

    // `\Z`: differences that are only in the composing characters, or
    // that decomposition erases, don't count.
    if result != 0 && rex.reg_icombine() {
        let joins = rex.joins();
        let (mut str1, mut str2) = (0usize, 0usize);
        let mut c1 = Codepoint::NUL;
        let mut c2 = Codepoint::NUL;
        while str1.cast_signed() < *n as isize {
            c1 = char_at_nul(s1, str1);
            str1 += cluster_len_at(s1, str1, joins);
            c2 = char_at_nul(s2, str2);
            str2 += cluster_len_at(s2, str2, joins);
            if c1 == c2 || (rex.reg_ic() && c1.fold() == c2.fold()) {
                continue;
            }
            c1 = Codepoint::new(decompose(c1.get())[0]);
            c2 = Codepoint::new(decompose(c2.get())[0]);
            if c1 != c2 && (!rex.reg_ic() || c1.fold() != c2.fold()) {
                break;
            }
        }
        result = c2.get() - c1.get();
        if result == 0 {
            *n = byte_count(str2);
        }
    }
    result
}

/// `strchr` that honours 'ignorecase': where `c` is in the string `s`
/// holds, matching either case when the search is case-insensitive.
///
/// The string is what comes before the first NUL in `s`: a `[]` operand
/// inside the program, which is short -- so the plain search is one pass
/// over it looking for the character and the terminator both. A line takes
/// [`cstrchr_line`].
#[inline(always)]
pub(crate) fn cstrchr<H: Host>(rex: Rex<'_, H>, s: &[u8], c: c_int) -> Option<usize> {
    if !rex.reg_ic() && (0..0x80).contains(&c) {
        return u8::try_from(c).ok().and_then(|c| strchr_in(s, c));
    }
    cstrchr_in(rex, &s[..strlen_in(s)], c)
}

/// [`cstrchr`] over a line from the cursor on, whose only NUL is its last
/// byte: the string is all of it but that, so no search for the end is
/// needed and the plain search is [`memchr_in`].
#[inline(always)]
pub(crate) fn cstrchr_line<H: Host>(rex: Rex<'_, H>, rest: &[u8], c: c_int) -> Option<usize> {
    cstrchr_in(rex, &rest[..rest.len() - 1], c)
}

/// [`cstrchr`] over the string itself, its terminator left off.
#[inline(always)]
fn cstrchr_in<H: Host>(rex: Rex<'_, H>, text: &[u8], c: c_int) -> Option<usize> {
    if rex.reg_ic() {
        find_char_ic(text, c, rex.joins())
    } else {
        find_char_in(text, c)
    }
}

/// [`cstrchr_in`] matching either case. Kept out of line: inlined, its
/// loop's registers and frame made every caller's prologue dearer, and the
/// callers run once per start position whether or not the search ignores
/// case.
#[inline(never)]
fn find_char_ic(text: &[u8], c: c_int, joins: impl Joins) -> Option<usize> {
    // `cc` is the other case of `c`, `lc` the folded form to compare
    // non-ASCII against. Characters with no other case take the plain
    // search.
    let (cc, lc);
    if c > 0x80 {
        cc = Codepoint::new(c).fold();
        lc = cc;
    } else if (c_int::from(b'A')..=c_int::from(b'Z')).contains(&c) {
        cc = Codepoint::new(c + c_int::from(b'a' - b'A'));
        lc = cc;
    } else if (c_int::from(b'a')..=c_int::from(b'z')).contains(&c) {
        cc = Codepoint::new(c - c_int::from(b'a' - b'A'));
        lc = Codepoint::new(c);
    } else {
        return find_char_in(text, c);
    }

    let mut p = 0;
    while p < text.len() {
        let byte = text[p];
        let uc = char_at_nul(text, p);
        if c > 0x80 || uc > 0x80 {
            // Skip the ASCII case: a multibyte fold must not match a
            // byte that already compared equal below.
            if (uc < 0x80 || uc != byte) && uc.fold() == lc {
                return Some(p);
            }
        } else if c_int::from(byte) == c || c_int::from(byte) == cc.get() {
            return Some(p);
        }
        p += cluster_len_at(text, p, joins);
    }
    None
}

/// `vim_strchr` over a string held without its terminator.
#[inline(always)]
fn find_char_in(text: &[u8], c: c_int) -> Option<usize> {
    if c <= 0 {
        return None;
    }
    if c < 0x80 {
        return memchr_in(text, low_byte(c));
    }
    find_char(text, Codepoint::new(c))
}

/// `strlen` over a NUL-terminated operand.
#[inline(always)]
pub(crate) fn nul_terminated_len(s: &[u8]) -> usize {
    strlen_in(s)
}

// ------------------------------------------------- the line, as bytes
//
// Both engines and the pattern parser read NUL-terminated text: a line of the
// buffer, the string a match runs over, the pattern itself. They hold it as a
// slice that *keeps* its terminator, because the terminator is a position they
// test for rather than a bound they stop short of (`$` matches there, `\n` is
// looked for there). These are the codec's readers over such a slice at an
// offset, answering what the pointer forms answer at the same byte -- in
// particular 0 at the terminator, where the slice forms count a NUL as a
// character of its own.

/// The character at `text[i]`; 0 at the terminator or past the end.
#[inline(always)]
pub(crate) fn char_at_nul(text: &[u8], i: usize) -> Codepoint {
    match text.get(i) {
        None => Codepoint::NUL,
        // ASCII, the NUL included, is itself: the hot answer.
        Some(&byte) if byte < 0x80 => Codepoint::from(byte),
        Some(_) => char_at(&text[i..]),
    }
}

/// How many bytes the character at `text[i]` takes; 0 at the terminator.
#[inline(always)]
pub(crate) fn char_len_at(text: &[u8], i: usize) -> usize {
    match text.get(i) {
        None | Some(0) => 0,
        Some(_) => char_len(&text[i..]),
    }
}

/// How many bytes the character at `text[i]` takes with its combining
/// characters; 0 at the terminator.
#[inline(always)]
pub(crate) fn cluster_len_at(text: &[u8], i: usize, joins: impl Joins) -> usize {
    match text.get(i..) {
        // An ASCII byte followed by another cannot be combined with
        // anything: the hot answer, without decoding.
        Some(&[first, next, ..]) if first != 0 && first < 0x80 && next < 0x80 => 1,
        Some(rest) => cluster_len_in(CBytes(rest), 0, joins),
        None => 0,
    }
}

/// How far back from `text[i]` the character covering it starts.
#[inline(always)]
pub(crate) fn head_off_at(text: &[u8], i: usize, joins: impl Joins) -> usize {
    head_off_in(text, i, joins)
}

/// Does the character at `text[next]` compose onto the one at `text[cur]`?
#[inline(always)]
pub(crate) fn composes_at(
    text: &[u8],
    cur: usize,
    next: usize,
    state: Option<&mut GraphemeState>,
    joins: impl Joins,
) -> bool {
    // ASCII never combines, and this is the hot answer.
    cstr::byte_at(text, next) >= 0x80
        && joins_with(
            char_at_nul(text, cur),
            char_at_nul(text, next),
            state,
            joins,
        )
}

/// At most the first `n` bytes of `text`.
#[inline(always)]
fn head(text: &[u8], n: usize) -> &[u8] {
    &text[..n.min(text.len())]
}

/// Where the first NUL in `text` is, or its length: `strlen` over a slice.
#[inline(always)]
pub(crate) fn nul_at(text: &[u8]) -> usize {
    memchr_in(text, 0).unwrap_or(text.len())
}

/// `text[i..]` up to its terminator, at most `n` bytes: what a pointer form
/// with a length looks at.
#[inline(always)]
pub(crate) fn prefix_at(text: &[u8], i: usize, n: usize) -> &[u8] {
    let rest = text.get(i..).unwrap_or(&[]);
    let rest = &rest[..n.min(rest.len())];
    &rest[..nul_at(rest)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode::text::standard;

    /// The fast paths in [`cluster_len_at`] and [`char_at_nul`] answer what
    /// the readers they short-cut answer, over every lead byte followed by a
    /// spread of the bytes that decide anything: NUL, ASCII, continuation
    /// bytes, lead bytes, and the first byte of a combining mark.
    #[test]
    #[cfg_attr(miri, ignore = "exhaustive: two million reads, minutes under Miri")]
    fn the_fast_paths_answer_what_the_full_readers_answer() {
        let probes = [
            0u8, 0x41, 0x80, 0x81, 0xa9, 0xbf, 0xc3, 0xcc, 0xcd, 0xe2, 0xf0, 0xff,
        ];
        for a in 0..=255u8 {
            for &b in &probes {
                for &c in &probes {
                    for &d in &probes {
                        let text = [a, b, c, d, 0];
                        for i in 0..text.len() {
                            assert_eq!(
                                cluster_len_at(&text, i, standard),
                                cluster_len_in(CBytes(&text[i..]), 0, standard),
                                "cluster at {i} of {text:x?}"
                            );
                            let want = match text[i..].first() {
                                Some(_) => char_at(&text[i..]),
                                None => Codepoint::NUL,
                            };
                            assert_eq!(char_at_nul(&text, i), want, "char at {i} of {text:x?}");
                        }
                    }
                }
            }
        }
    }

    /// A base character with combining marks after it is one cluster, and
    /// the fast path hands it to the full walk.
    #[test]
    fn a_character_with_combining_marks_is_one_cluster() {
        // é as e + U+0301, then x.
        let text = b"e\xcc\x81x\0";
        assert_eq!(cluster_len_at(text, 0, standard), 3);
        // ü (two bytes) + U+0308, then NUL.
        let text = b"\xc3\xbc\xcc\x88\0";
        assert_eq!(cluster_len_at(text, 0, standard), 4);
        assert_eq!(cluster_len_at(text, 4, standard), 0);
    }

    /// The byte searches answer the first hit, at either end and nowhere.
    #[test]
    fn the_byte_searches_find_the_first_hit() {
        assert_eq!(memchr_in(b"", b'a'), None);
        assert_eq!(memchr_in(b"a", b'a'), Some(0));
        assert_eq!(memchr_in(b"b", b'a'), None);
        assert_eq!(memchr_in(b"bbab", b'b'), Some(0));
        assert_eq!(memchr_in(b"bba", b'a'), Some(2));
        assert_eq!(memchr_in(b"ab\0cd", 0), Some(2));
        let long = [b"x".repeat(1000), b"yxy".to_vec()].concat();
        assert_eq!(memchr_in(&long, b'y'), Some(1000));
        assert_eq!(memchr_in(&long, b'z'), None);
        // Every length around a block's, with the needle at every place.
        for len in 0..100 {
            let mut text = vec![b'x'; len];
            assert_eq!(memchr_in(&text, b'y'), None, "{len}");
            for at in (0..len).rev() {
                text[at] = b'y';
                assert_eq!(memchr_in(&text, b'y'), Some(at), "{at} of {len}");
            }
        }

        // The terminated search stops at the NUL, which it never finds.
        assert_eq!(strchr_in(b"abc\0c", b'c'), Some(2));
        assert_eq!(strchr_in(b"ab\0c", b'c'), None);
        assert_eq!(strchr_in(b"ab\0c", 0), None);
        assert_eq!(strchr_in(b"abc", b'd'), None);
        assert_eq!(strlen_in(b"ab\0c"), 2);
        assert_eq!(strlen_in(b"abc"), 3);
        assert_eq!(strlen_in(b""), 0);
    }
}
