#![forbid(unsafe_code)]

//! UTF-8 as libtermkey reads and writes it.
//!
//! This is the historical six-byte encoding, not the four-byte one the
//! standard settled on: a terminal can name any number as a key's codepoint,
//! and a key has to be able to spell whatever it was sent.
//!
//! Ported from libtermkey, Copyright (c) 2007-2011 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libtermkey-LICENSE.txt.

/// U+FFFD, substituted for anything that does not decode.
pub(crate) const UNICODE_INVALID: i32 = 0xfffd;

/// The longest encoding this produces.
pub(crate) const UTF8_MAX_BYTES: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decoded {
    /// A codepoint, and how many bytes it took. `UNICODE_INVALID` here means
    /// the bytes were malformed and that many of them should be skipped.
    Char { codepoint: i32, len: usize },
    /// A valid prefix: more bytes could still complete it.
    Incomplete,
}

/// How many bytes `encode` will produce for `codepoint`.
pub(crate) fn encoded_len(codepoint: i32) -> usize {
    match codepoint {
        ..0x80 => 1,
        0x80..0x800 => 2,
        0x800..0x10000 => 3,
        0x10000..0x200000 => 4,
        0x200000..0x4000000 => 5,
        _ => 6,
    }
}

/// Encode a codepoint. Returns the buffer and how much of it is used.
pub(crate) fn encode(codepoint: i32) -> ([u8; UTF8_MAX_BYTES], usize) {
    let mut out = [0u8; UTF8_MAX_BYTES];
    let len = encoded_len(codepoint);
    let value = codepoint.cast_unsigned();
    // The lead byte's marker is the pattern for its length; every continuation
    // byte carries six more bits under 0b10.
    const LEAD: [u32; 7] = [0, 0x00, 0xc0, 0xe0, 0xf0, 0xf8, 0xfc];
    out[0] = LEAD[len]
        .wrapping_add(value >> (6 * (len - 1)))
        .to_le_bytes()[0];
    for (i, byte) in out[1..len].iter_mut().enumerate() {
        *byte = 0x80u32
            .wrapping_add(value >> (6 * (len - 2 - i)) & 0x3f)
            .to_le_bytes()[0];
    }
    (out, len)
}

/// Decode the codepoint at the head of `bytes`, which must not be empty.
pub(crate) fn decode(bytes: &[u8]) -> Decoded {
    let invalid = |len| Decoded::Char {
        codepoint: UNICODE_INVALID,
        len,
    };
    let lead = bytes[0];
    let (len, mut codepoint) = match lead {
        ..0x80 => {
            return Decoded::Char {
                codepoint: i32::from(lead),
                len: 1,
            };
        }
        // A continuation byte with nothing to continue.
        0x80..0xc0 => return invalid(1),
        0xc0..0xe0 => (2, i32::from(lead & 0x1f)),
        0xe0..0xf0 => (3, i32::from(lead & 0x0f)),
        0xf0..0xf8 => (4, i32::from(lead & 0x07)),
        0xf8..0xfc => (5, i32::from(lead & 0x03)),
        0xfc..0xfe => (6, i32::from(lead & 0x01)),
        _ => return invalid(1),
    };
    for (i, &byte) in bytes.iter().enumerate().take(len).skip(1) {
        if !(0x80..0xc0).contains(&byte) {
            // The sequence was cut short by something that is not a
            // continuation; the offending byte is left for the next read.
            return invalid(i);
        }
        codepoint = codepoint << 6 | i32::from(byte & 0x3f);
    }
    if bytes.len() < len {
        return Decoded::Incomplete;
    }
    // An overlong encoding, a surrogate half or a non-character decodes, but is
    // not the codepoint it claims to be.
    if len > encoded_len(codepoint)
        || (0xd800..=0xdfff).contains(&codepoint)
        || codepoint == 0xfffe
        || codepoint == 0xffff
    {
        codepoint = UNICODE_INVALID;
    }
    Decoded::Char { codepoint, len }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded(bytes: &[u8]) -> Decoded {
        decode(bytes)
    }

    fn ch(codepoint: i32, len: usize) -> Decoded {
        Decoded::Char { codepoint, len }
    }

    #[test]
    fn round_trips_every_encoding_length() {
        for codepoint in [0x41, 0xa0, 0x7ff, 0x800, 0xfffd, 0x10000, 0x10ffff] {
            let (buf, len) = encode(codepoint);
            assert_eq!(len, encoded_len(codepoint));
            assert_eq!(decoded(&buf[..len]), ch(codepoint, len), "U+{codepoint:X}");
        }
    }

    #[test]
    fn encodes_past_the_standard_range_in_five_and_six_bytes() {
        assert_eq!(encoded_len(0x200000), 5);
        assert_eq!(encoded_len(0x4000000), 6);
        let (buf, len) = encode(0x4000000);
        assert_eq!(len, 6);
        assert_eq!(buf, [0xfc, 0x84, 0x80, 0x80, 0x80, 0x80]);
    }

    #[test]
    fn a_truncated_sequence_asks_for_more() {
        assert_eq!(decoded(b"\xc2"), Decoded::Incomplete);
        assert_eq!(decoded(b"\xe0"), Decoded::Incomplete);
        assert_eq!(decoded(b"\xe0\xa0"), Decoded::Incomplete);
        assert_eq!(decoded(b"\xf0\x90\x80"), Decoded::Incomplete);
    }

    #[test]
    fn a_bad_continuation_stops_at_the_offending_byte() {
        // The '!' is left in the buffer for the next read.
        assert_eq!(decoded(b"\xc2!"), ch(UNICODE_INVALID, 1));
        assert_eq!(decoded(b"\xe0\xa0!"), ch(UNICODE_INVALID, 2));
        assert_eq!(decoded(b"\xf0\x90\x80!"), ch(UNICODE_INVALID, 3));
    }

    #[test]
    fn a_stray_continuation_or_invalid_lead_takes_one_byte() {
        assert_eq!(decoded(b"\x80"), ch(UNICODE_INVALID, 1));
        assert_eq!(decoded(b"\xbf"), ch(UNICODE_INVALID, 1));
        assert_eq!(decoded(b"\xfe"), ch(UNICODE_INVALID, 1));
        assert_eq!(decoded(b"\xff"), ch(UNICODE_INVALID, 1));
    }

    #[test]
    fn overlong_surrogate_and_non_characters_decode_as_invalid() {
        // U+0041 spelled in two bytes.
        assert_eq!(decoded(b"\xc1\x81"), ch(UNICODE_INVALID, 2));
        // U+D800, a surrogate half.
        assert_eq!(decoded(b"\xed\xa0\x80"), ch(UNICODE_INVALID, 3));
        assert_eq!(decoded(b"\xef\xbf\xbe"), ch(UNICODE_INVALID, 3));
        assert_eq!(decoded(b"\xef\xbf\xbf"), ch(UNICODE_INVALID, 3));
        // U+FFFD itself is fine.
        assert_eq!(decoded(b"\xef\xbf\xbd"), ch(0xfffd, 3));
    }
}
