//! Unicode text as an editor reads it: a lenient UTF-8 codec, grapheme
//! clusters, case folding and character widths, over the property tables of
//! utf8proc.
//!
//! The codec is the *original* UTF-8, up to six bytes, and it never refuses:
//! text is whatever bytes a file held, so [`char_at`] answers a byte that
//! starts no sequence with the byte's own value, and a [`Codepoint`] is any
//! number the bytes can carry rather than a `char`. [`strict_char_at`] is
//! the decoder for a reader that wants to know.
//!
//! ```
//! use unicode::{Codepoint, WidthClass, char_at, char_len, cluster_len, width_class};
//!
//! let text = "e\u{301}漢".as_bytes();
//! assert_eq!(char_at(text), b'e');
//! assert_eq!(char_len(text), 1);
//! // The accent belongs to the `e`: one cluster, three bytes.
//! assert_eq!(cluster_len(text), 3);
//! assert_eq!(width_class(char_at(&text[3..])), WidthClass::Wide);
//! assert_eq!(Codepoint::from('Ä').fold(), Codepoint::from('ä'));
//! // Bytes that are not UTF-8 are still text.
//! assert_eq!(char_at(b"\xff"), 0xff);
//! ```
//!
//! What is deliberately not here is policy: whether an ambiguous-width
//! character is wide, what uppercase means in a locale, which characters
//! make a word. [`width_class`] and [`text::Joins`] are where a host's
//! answers meet Unicode's.
//!
//! - The slice forms at the root read a `&[u8]` whose end is the end of the
//!   text.
//! - [`text`] is the same readers written once over any [`text::Text`] (a
//!   slice, or the bytes of a NUL-terminated string), for a host that has
//!   both kinds or adds joining rules.
//! - [`utf8proc`] is the vendored property tables and break automaton,
//!   under the library's own names.

#![forbid(unsafe_code)]

pub mod arabic;
pub mod ascii;
mod case;
mod class;
mod codepoint;
mod slice;
mod tables;
pub mod text;
pub mod utf8proc;
mod width;

pub use crate::case::{strcmp_ic_in, strnicmp_in};
pub use crate::class::{CLASS_BLANK, CLASS_EMOJI, CLASS_PUNCT, CLASS_WORD, WordSet, is_printable};
pub use crate::codepoint::Codepoint;
pub use crate::slice::{
    char_at, char_info_at, char_len, char_span, encode_char, find_char, promised_char_len,
    strict_char_at,
};
pub use crate::tables::{UTF8LEN_TAB, UTF8LEN_TAB_ZERO, lead_byte_lengths};
pub use crate::width::{WidthClass, is_emojilike, width_class};

use crate::utf8proc::{
    UTF8PROC_CATEGORY_ME, UTF8PROC_CATEGORY_MN, utf8proc_get_property, utf8proc_grapheme_break,
    utf8proc_grapheme_break_stateful,
};

/// The most bytes one character can occupy: the six of the original UTF-8.
pub const MB_MAXCHAR: usize = 6;

/// The fixed value of Vim's 'maxcombine': the most composing characters a
/// reader keeps after a base character.
pub const MAX_MCO: i32 = 6;

/// The most bytes the character of one screen cell takes: a character of
/// up to six bytes and [`MAX_MCO`] composing characters of up to four
/// (vim 9.2.1147: marks in the higher planes are four bytes).
pub const MB_MAXBYTES: usize = 30;

/// A codepoint and the bytes it occupies, as the strict decoder reports
/// them: a negative `value` (with a `len` of one) is a byte that is not a
/// character.
#[derive(Copy, Clone, Debug)]
pub struct CharInfo {
    pub value: i32,
    pub len: i32,
}

/// The grapheme-break automaton's state between two characters of a cluster.
pub type GraphemeState = i32;

/// A grapheme-break state that has seen nothing yet.
pub const GRAPHEME_STATE_INIT: i32 = 0;

/// The bits a lead byte contributes, per sequence length.
///
/// Index 0 and 1 are never used: a one-byte sequence is ASCII and handled
/// before any of this. A six-byte lead is `0xFC`/`0xFD`, so only its bottom
/// bit survives — the rest is shifted out of a 32-bit result, which is why
/// upstream's correction table leaves the `0xFC << 30` term commented out.
pub(crate) const LEAD_PAYLOAD: [u32; 7] = [0, 0, 0x1f, 0x0f, 0x07, 0x03, 0x01];

/// The bits a lead byte announces, per sequence length: `0b110xxxxx` for two
/// bytes, `0b1110xxxx` for three, and so on.
pub(crate) const LEAD_PREFIX: [u32; 7] = [0, 0, 0xc0, 0xe0, 0xf0, 0xf8, 0xfc];

/// What [`sequence_value`] adds to its accumulated bits, per length.
///
/// The accumulator sums whole bytes rather than masking each one, so what is
/// left over is the sum of the UTF-8 framing bits, and this subtracts it. For
/// lengths 0 and 1 — which mean "not a character" — it instead *sets* bit 31,
/// so the answer comes back negative. That is safe to add rather than test
/// for: two bytes cannot reach bit 31 on their own.
pub(crate) const CORRECTIONS: [u32; 7] = {
    let mut corr = [0u32; 7];
    corr[0] = 1 << 31;
    corr[1] = 1 << 31;
    let mut len = 2;
    while len < 7 {
        // The lead's own framing bits, plus 0x80 for every continuation byte.
        let mut framing = LEAD_PREFIX[len] << (6 * (len - 1));
        let mut i = 1;
        while i < len {
            framing = framing.wrapping_add(0x80 << (6 * (len - 1 - i)));
            i += 1;
        }
        corr[len] = framing.wrapping_neg();
        len += 1;
    }
    corr
};

/// Is this a UTF-8 continuation byte, `0b10xxxxxx`?
#[inline(always)]
pub fn is_trail_byte(byte: u8) -> bool {
    byte & 0xc0 == 0x80
}

/// Decode the multibyte sequence `bytes` starts with, which is `len` bytes
/// long: the arithmetic of upstream's `utf_ptr2char_info_impl`.
///
/// **Does not handle ASCII**: a `len` of 0 or 1 means "not a character" and
/// makes the answer negative, which is also what a bad continuation byte
/// produces. So a negative answer means "this is not a character here", and
/// the caller displays the byte rather than the codepoint. The second byte
/// is read whatever `len` says; past the end of `bytes` it reads as a NUL.
#[inline]
pub fn sequence_value(bytes: &[u8], len: usize) -> i32 {
    text::sequence_value_in(bytes, 0, len)
}

/// Can `c` combine onto a character before it, whatever that character is?
///
/// Asked of a character in isolation, by testing it against a space: if it
/// does not break a grapheme cluster even after a space, it combines with
/// anything.
#[inline]
pub fn is_composing_first(c: Codepoint) -> bool {
    c >= 128 && !utf8proc_grapheme_break(0x20, c.get())
}

/// Do `c1` and `c2` belong to one grapheme cluster, by Unicode's rules?
/// `state` is the break automaton's, carried along a cluster from
/// [`GRAPHEME_STATE_INIT`]; `None` asks about two characters in isolation.
///
/// A host with joining rules of its own adds them on top: see
/// [`text::Joins`].
#[inline]
pub fn joins(c1: Codepoint, c2: Codepoint, state: Option<&mut GraphemeState>) -> bool {
    !utf8proc_grapheme_break_stateful(c1.get(), c2.get(), state)
}

/// Is `c` a combining mark by Unicode's *category* (Mn or Me)?
///
/// The pre-grapheme-cluster test, for a reader that matches composing
/// characters one at a time rather than as clusters.
#[inline]
pub fn is_combining_mark(c: Codepoint) -> bool {
    let category = utf8proc_get_property(c.get()).category;
    category == UTF8PROC_CATEGORY_MN || category == UTF8PROC_CATEGORY_ME
}

/// How many bytes the grapheme cluster at the start of `bytes` occupies, by
/// Unicode's rules alone; 0 for an empty slice. A NUL in the slice is an
/// ordinary one-byte character.
#[inline]
pub fn cluster_len(bytes: &[u8]) -> usize {
    text::cluster_len_in(bytes, 0, text::standard)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Masking the lead byte and subtracting upstream's correction are the
    /// same arithmetic, for every lead byte that can reach each length.
    /// [`utf_ptr2char`] does the first and [`utf_ptr2char_info_impl`] the
    /// second, so this is what says the two decoders agree.
    #[test]
    fn lead_masking_matches_the_corrections() {
        for len in 2..=6usize {
            let shift = u32::try_from(6 * (len - 1)).expect("a small shift");
            for first in 0u32..256 {
                if usize::from(UTF8LEN_TAB[first as usize]) != len {
                    continue;
                }
                let masked = (first & LEAD_PAYLOAD[len]).wrapping_shl(shift);
                let biased = first
                    .wrapping_shl(shift)
                    .wrapping_sub(LEAD_PREFIX[len].wrapping_shl(shift));
                assert_eq!(masked, biased, "len {len}, lead {first:#04x}");
            }
        }
    }

    /// Every length's correction is exactly the framing bits its own lead
    /// prefix and continuation bytes contribute.
    #[test]
    fn corrections_undo_the_framing() {
        assert_eq!(CORRECTIONS[0], 1 << 31);
        assert_eq!(CORRECTIONS[1], 1 << 31);
        assert_eq!(CORRECTIONS[2], (0x80u32 + (0xc0 << 6)).wrapping_neg());
        assert_eq!(
            CORRECTIONS[3],
            (0x80u32 + (0x80 << 6) + (0xe0 << 12)).wrapping_neg()
        );
        assert_eq!(
            CORRECTIONS[4],
            (0x80u32 + (0x80 << 6) + (0x80 << 12) + (0xf0 << 18)).wrapping_neg()
        );
        assert_eq!(
            CORRECTIONS[5],
            (0x80u32 + (0x80 << 6) + (0x80 << 12) + (0x80 << 18) + (0xf8u32.wrapping_shl(24)))
                .wrapping_neg()
        );
        // The `0xFC << 30` term is absent by construction: it is zero in 32
        // bits, which is exactly why upstream leaves it commented out.
        assert_eq!(
            CORRECTIONS[6],
            (0x80u32 + (0x80 << 6) + (0x80 << 12) + (0x80 << 18) + (0x80u32.wrapping_shl(24)))
                .wrapping_neg()
        );
        assert_eq!(0xfcu32.wrapping_shl(30), 0);
    }

    /// Encode then decode, over every codepoint the six-byte form reaches —
    /// sampled, plus every boundary of every length.
    #[test]
    fn encode_decode_round_trip() {
        let mut buf = [0u8; MB_MAXCHAR + 1];
        let mut check = |c: i32| {
            let len = encode_char(Codepoint::new(c), &mut buf);
            assert_eq!(len, Codepoint::new(c).utf8_len(), "{c:#x} length");
            assert_eq!(char_at(&buf[..len]).get(), c, "{c:#x}");
            assert_eq!(char_len(&buf[..len]), len, "{c:#x} char_len");
        };
        for c in 0..0x2000 {
            check(c);
        }
        for boundary in [0x80, 0x800, 0x10000, 0x200000, 0x4000000] {
            for c in boundary - 2..boundary + 2 {
                check(c);
            }
        }
        for c in (0x10000..0x7fff_ffff).step_by(0x9_1d31) {
            check(c);
        }
    }

    /// A NUL, a continuation byte and `0xFE` are all "one byte, its own
    /// value" to the forgiving decoder, and all negative to the strict one.
    #[test]
    fn not_a_character() {
        for &bytes in &[
            b"\x00\x00".as_slice(),
            b"\x80\x80",
            b"\xfe\x80",
            b"\xc3\x41",
        ] {
            assert_eq!(char_at(bytes), Codepoint::from(bytes[0]), "{bytes:?}");
            let info = char_info_at(bytes);
            if bytes[0] >= 0x80 {
                assert!(info.value < 0, "{bytes:?}");
                assert_eq!(info.len, 1, "{bytes:?}");
            }
        }
    }
}
