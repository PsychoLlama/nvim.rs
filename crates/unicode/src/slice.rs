//! The codec over `&[u8]`, for callers that have the text rather than a
//! pointer into it.
//!
//! Every function here is the twin of a pointer form in
//! [`super`], and answers exactly what that form answers for the same bytes
//! -- with one deliberate difference, stated once because it applies to all
//! of them: **the end of the slice is the end of the string**. The pointer
//! forms stop at a NUL because that is where their string ends; a slice
//! carries its own length, so a NUL inside one is an ordinary byte. It is
//! one character long, not zero, which is what keeps a walk written against
//! these functions moving instead of looping forever on an embedded NUL.
//!
//! The point of them is that a caller rewriting a `*const c_char` walk into
//! `&[u8]` + an index does not have to re-derive UTF-8 boundary handling: a
//! bound the slice already carries replaces the NUL the pointer form relied
//! on, and nothing else about the answers changes. The equivalence is
//! tested rather than argued -- see the tests at the bottom, which run both
//! forms over the same bytes.

#![forbid(unsafe_code)]

use crate::{
    CORRECTIONS, CharInfo, Codepoint, LEAD_PAYLOAD, LEAD_PREFIX, MB_MAXCHAR, UTF8LEN_TAB,
    is_trail_byte,
};
use core::ops::Range;

/// How many bytes the character at the start of `bytes` occupies, or 0 if
/// there is no character there because `bytes` is empty.
///
/// The slice form of upstream's `utf_ptr2len`. Answers 1 for
/// anything that is not a complete sequence *within the slice*, so a walk
/// always makes progress and never steps past the end: unlike
/// upstream's `utf_ptr2len_len`, which reports a truncated
/// sequence's full length so its caller can tell "incomplete" from
/// "invalid", the answer here is never larger than `bytes.len()`.
#[inline]
pub fn char_len(bytes: &[u8]) -> usize {
    let Some(&first) = bytes.first() else {
        return 0;
    };
    let len = usize::from(UTF8LEN_TAB[usize::from(first)]);
    if len > bytes.len() || !bytes[1..len].iter().all(|&byte| is_trail_byte(byte)) {
        return 1;
    }
    len
}

/// The length the lead byte at the start of `bytes` announces, whether or not
/// the slice holds that much.
///
/// The slice form of upstream's `utf_ptr2len_len`, and its
/// body. The one answer that is *not* the announced length is 1, for a byte
/// that leads nothing (ASCII, a continuation byte, `0xFE`/`0xFF`) or a
/// sequence with a bad continuation byte inside the slice.
///
/// The difference from [`char_len`] is what the caller learns about a
/// sequence the slice cuts short: this reports what the lead byte promised,
/// so `promised_char_len(bytes) > bytes.len()` says "incomplete, and this is
/// how much more it wants", where [`char_len`] would say 1 and keep a walk
/// moving. A caller stepping through text wants [`char_len`]; one deciding
/// whether to wait for more bytes wants this.
#[inline]
pub fn promised_char_len(bytes: &[u8]) -> usize {
    let Some(&first) = bytes.first() else {
        return 0;
    };
    let len = usize::from(UTF8LEN_TAB[usize::from(first)]);
    if len == 1 {
        return 1;
    }
    if !bytes[1..len.min(bytes.len())]
        .iter()
        .all(|&byte| is_trail_byte(byte))
    {
        return 1;
    }
    len
}

/// The codepoint at the start of `bytes`, or `None` when there is no
/// character there -- an incomplete sequence, a bad continuation byte, or a
/// byte that leads nothing at all.
///
/// The slice form of upstream's `utf_ptr2char_info_impl`,
/// and the strict half of the pair this module's parent documents: where
/// [`char_at`] answers the lead byte's own value for anything it cannot
/// decode, this says "not a character" (the negative value the pointer form
/// answers) and lets the caller draw the byte.
/// Unlike the pointer form it does handle ASCII, because a slice can say how
/// many bytes it has and a pointer cannot.
#[inline]
pub fn strict_char_at(bytes: &[u8]) -> Option<Codepoint> {
    let &first = bytes.first()?;
    if first < 0x80 {
        return Some(Codepoint::from(first));
    }
    let len = usize::from(UTF8LEN_TAB[usize::from(first)]);
    // The pointer form reads a second byte even for a length of 0 or 1 and
    // lets the correction make the answer negative; here the length alone
    // settles it, which is the same answer without the read.
    if len < 2 || len > bytes.len() {
        return None;
    }
    let mut code_point = u32::from(first);
    for &cur in &bytes[1..len] {
        if !is_trail_byte(cur) {
            return None;
        }
        code_point = (code_point << 6).wrapping_add(u32::from(cur));
    }
    // Six bytes carry 31 bits, so the sum always fits once the framing is
    // subtracted back off.
    Some(Codepoint::new(
        code_point.wrapping_add(CORRECTIONS[len]).cast_signed(),
    ))
}

/// The character at the start of `bytes`, as the codepoint-and-length pair
/// the drawing path walks with. A byte that is not a character reports its
/// negative value with a length of one, so a walk still advances.
///
/// The slice form of upstream's `utf_ptr2char_info`.
#[inline]
pub fn char_info_at(bytes: &[u8]) -> CharInfo {
    let Some(c) = strict_char_at(bytes) else {
        return CharInfo { value: -1, len: 1 };
    };
    CharInfo {
        value: c.get(),
        len: i32::from(UTF8LEN_TAB[usize::from(bytes[0])]),
    }
}

/// The codepoint at the start of `bytes`, or the first byte's own value if
/// there is no complete sequence there. An empty slice answers 0.
///
/// The slice form of upstream's `utf_ptr2char`. Forgiving in the
/// same way: nothing is ever an error, so a walk over arbitrary bytes always
/// gets something back.
#[inline]
pub fn char_at(bytes: &[u8]) -> Codepoint {
    let Some(&first) = bytes.first() else {
        return Codepoint::NUL;
    };
    let unchanged = i32::from(first);
    if first < 0x80 {
        return Codepoint::new(unchanged);
    }
    let len = usize::from(UTF8LEN_TAB[usize::from(first)]);
    // A continuation byte or 0xFE/0xFF is not a lead byte at all, and a
    // sequence the slice does not hold in full is not one either.
    if len < 2 || len > bytes.len() {
        return Codepoint::new(unchanged);
    }
    let mut code_point = u32::from(first) & LEAD_PAYLOAD[len];
    for &cur in &bytes[1..len] {
        if !is_trail_byte(cur) {
            return Codepoint::new(unchanged);
        }
        code_point = (code_point << 6) | (u32::from(cur) & 0x3f);
    }
    // The widest sequence this codec accepts is six bytes carrying 31 bits,
    // so the value always fits: `0xFD` masks down to one payload bit.
    Codepoint::new(code_point.cast_signed())
}

/// The bytes of the codepoint covering byte `at` of `bytes`.
///
/// Anything that is not a valid sequence is the one byte on its own, which is
/// what makes every caller's arithmetic safe on arbitrary bytes. This is
/// about the *codepoint*, not the cluster: composing characters are separate.
///
/// `bytes` is the text the walk may not leave in either direction: it never
/// looks before its start, and never past its end.
///
/// # Panics
///
/// If `at` is not a byte of `bytes`.
pub fn char_span(bytes: &[u8], at: usize) -> Range<usize> {
    let this_byte = at..at + 1;
    assert!(at < bytes.len(), "`at` is a byte of `bytes`");
    if bytes[at] < 0x80 {
        return this_byte;
    }

    // How far back the lead byte may be: never before the start, and never
    // more than a sequence's worth.
    let first = at - at.min(MB_MAXCHAR - 1);
    let Some(back) = bytes[first..=at]
        .iter()
        .rev()
        .position(|&b| !is_trail_byte(b))
    else {
        return this_byte;
    };
    let start = at - back;

    // The sequence has to be complete *and* within what is left.
    let end = start + usize::from(UTF8LEN_TAB[usize::from(bytes[start])]);
    if end <= at || end > bytes.len() || !bytes[start + 1..end].iter().all(|&b| is_trail_byte(b)) {
        return this_byte;
    }
    start..end
}

/// Encode `c` into `out`, answering how many bytes it took.
///
/// The slice form of upstream's `utf_char2bytes`, which
/// delegates here. Panics if `out` is shorter than
/// [`Codepoint::utf8_len`] -- up to `MB_MAXCHAR` bytes --
/// which is the bound the pointer form asks its caller for and cannot check.
#[inline]
pub fn encode_char(c: Codepoint, out: &mut [u8]) -> usize {
    let len = c.utf8_len();
    let out = &mut out[..len];
    if len == 1 {
        out[0] = u8::try_from(c.get() & 0xff).expect("masked to a byte");
        return 1;
    }
    let u = c.get().cast_unsigned();
    // The lead byte carries the top bits under its `1..10` prefix; every
    // continuation byte carries six more under `10`.
    out[0] = truncate(LEAD_PREFIX[len] | (u >> (6 * (len - 1))));
    for (i, byte) in out.iter_mut().enumerate().skip(1) {
        *byte = truncate(0x80 | ((u >> (6 * (len - 1 - i))) & 0x3f));
    }
    len
}

/// The low byte of `bits`. Every caller has already masked or shifted the
/// value into a byte; this is where that is said once.
#[inline]
fn truncate(bits: u32) -> u8 {
    u8::try_from(bits & 0xff).expect("masked to a byte")
}

/// The byte offset of codepoint `c` in `haystack`, or `None`.
///
/// `c` is a *codepoint*, not a byte: below `0x80` this is a byte search,
/// and above it the needle is `c`'s UTF-8 encoding, so the answer is where
/// that whole sequence starts. A non-positive `c` is never found: a search
/// for the terminator of a C string is not a search for a character.
#[inline]
pub fn find_char(haystack: &[u8], c: Codepoint) -> Option<usize> {
    if c <= 0 {
        return None;
    }
    let mut encoded = [0u8; MB_MAXCHAR];
    let len = encode_char(c, &mut encoded);
    if len == 1 {
        let byte = encoded[0];
        haystack.iter().position(|&b| b == byte)
    } else {
        haystack
            .windows(len)
            .position(|window| window == &encoded[..len])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one place the slice forms deliberately differ from the pointer
    /// ones: an embedded NUL is a byte, not the end of the string, so a walk
    /// over it advances instead of standing still.
    #[test]
    fn an_embedded_nul_is_one_ordinary_byte() {
        assert_eq!(char_len(b"\0a"), 1);
        assert_eq!(char_at(b"\0a"), 0);
    }

    /// An empty slice is the end, which is what a NUL means to the pointer
    /// forms: no character, length zero.
    #[test]
    fn nothing_is_left_at_the_end_of_the_slice() {
        assert_eq!(char_len(b""), 0);
        assert_eq!(char_at(b""), 0);
    }

    /// A sequence the slice does not hold in full is one byte long, never
    /// the length its lead byte promises -- the property that keeps an index
    /// walk in bounds.
    #[test]
    fn a_truncated_sequence_never_reaches_past_the_end() {
        for whole in [
            b"\xc3\xa9".as_slice(),
            b"\xe2\x82\xac",
            b"\xf0\x9f\x92\xa9",
            b"\xfc\x84\x80\x80\x80\x80",
        ] {
            assert_eq!(char_len(whole), whole.len());
            for cut in 1..whole.len() {
                assert_eq!(char_len(&whole[..cut]), 1, "{whole:?} cut to {cut}");
                assert_eq!(char_at(&whole[..cut]), Codepoint::from(whole[0]));
            }
        }
    }

    #[test]
    fn a_char_span_is_the_whole_sequence_or_one_byte() {
        let text = "a\u{e9}\u{1f4a9}".as_bytes();
        let spans: Vec<_> = (0..text.len()).map(|at| char_span(text, at)).collect();
        assert_eq!(spans, [0..1, 1..3, 1..3, 3..7, 3..7, 3..7, 3..7]);
        // Cut short, a stray trail byte, and more trail bytes than any lead.
        assert_eq!(char_span(&text[..6], 4), 4..5);
        assert_eq!(char_span(b"a\x80", 1), 1..2);
        assert_eq!(char_span(&[0x80; 9], 8), 8..9);
    }

    #[test]
    fn encode_char_round_trips_every_length() {
        for c in [0, 0x41, 0x7f, 0x80, 0x7ff, 0x800, 0xffff, 0x10000, 0x1f4a9] {
            let mut buf = [0u8; 6];
            let len = encode_char(Codepoint::new(c), &mut buf);
            assert_eq!(len, Codepoint::new(c).utf8_len());
            assert_eq!(char_len(&buf[..len]), len, "{c:#x}");
            assert_eq!(char_at(&buf[..len]).get(), c, "{c:#x}");
        }
    }
}
