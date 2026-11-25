//! The number in `<Char-65>`, `<Char-0x41>`, `<Char-0101>`.
//!
//! This is Vim's `vim_str2nr` as the `<Char->` reader calls it -- every
//! base allowed, strict -- and nothing more of it: no forced base, no
//! digit separators, no length limit short of the text's own.

#![forbid(unsafe_code)]

/// The base a number is written in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Radix {
    Binary,
    Octal,
    Decimal,
    Hexadecimal,
}

impl Radix {
    fn base(self) -> u64 {
        match self {
            Radix::Binary => 2,
            Radix::Octal => 8,
            Radix::Decimal => 10,
            Radix::Hexadecimal => 16,
        }
    }

    /// The value of `byte` as a digit in this base, if it is one.
    fn digit(self, byte: u8) -> Option<u64> {
        let value = match byte {
            b'0'..=b'9' => u64::from(byte - b'0'),
            b'a'..=b'f' => u64::from(byte - b'a') + 10,
            b'A'..=b'F' => u64::from(byte - b'A') + 10,
            _ => return None,
        };
        (value < self.base()).then_some(value)
    }
}

/// The number `text` starts with: how many bytes it took and its
/// magnitude. A length of zero means there is no number, or that a letter
/// or a digit follows it (`12x`, `0b12`), which is not a number either.
///
/// - A leading `-` is counted in the length and not in the magnitude, and
///   is a "number" of length one when no digit follows.
/// - `0x`/`0X`, `0b`/`0B` and `0o`/`0O` name a base when a digit of that
///   base follows; a leading zero means octal when every digit after it is
///   below 8, and decimal otherwise (`0778` is 778).
/// - A magnitude too large for 64 bits saturates at `u64::MAX`. Only a
///   decimal number checks its last digit against that bound; the other
///   bases reach `u64::MAX` one digit later, which comes to the same value.
/// - The end of `text` ends the number, and so does a NUL.
///
/// Public for the editor's differential test against its own `vim_str2nr`;
/// not part of what the crate offers.
#[doc(hidden)]
pub fn char_number_at(text: &[u8]) -> (usize, u64) {
    // An empty text holds no number; neither does one too long for the
    // `int` length upstream counts in.
    if text.is_empty() || i32::try_from(text.len()).is_err() {
        return (0, 0);
    }
    let byte = |i: usize| text.get(i).copied().unwrap_or(0);
    let mut at = usize::from(byte(0) == b'-');
    let within = |at: usize, offset: usize| at + offset < text.len();

    let mut radix = Radix::Decimal;
    if within(at, 1) && byte(at) == b'0' && byte(at + 1) != b'8' && byte(at + 1) != b'9' {
        let letter = byte(at + 1);
        let prefixed = [
            (Radix::Hexadecimal, b'x', b'X'),
            (Radix::Binary, b'b', b'B'),
            (Radix::Octal, b'o', b'O'),
        ]
        .into_iter()
        .find(|&(base, lower, upper)| {
            within(at, 2)
                && (letter == upper || letter == lower)
                && base.digit(byte(at + 2)).is_some()
        });
        if let Some((base, _, _)) = prefixed {
            at += 2;
            radix = base;
        } else if (b'0'..=b'7').contains(&letter) {
            // A leading zero means octal only if every digit that follows
            // is one; `0548` is decimal.
            let mut octal = true;
            let mut i = 2;
            while within(at, i) && byte(at + i).is_ascii_digit() {
                if byte(at + i) > b'7' {
                    octal = false;
                    break;
                }
                i += 1;
            }
            if octal {
                radix = Radix::Octal;
            }
        }
    }

    let base = radix.base();
    let mut magnitude: u64 = 0;
    while at < text.len() {
        let Some(digit) = radix.digit(byte(at)) else {
            break;
        };
        let fits = magnitude < u64::MAX / base
            || (magnitude == u64::MAX / base
                && (radix != Radix::Decimal || digit <= u64::MAX % 10));
        magnitude = if fits {
            base * magnitude + digit
        } else {
            u64::MAX
        };
        at += 1;
    }

    // Strict: a letter or a digit after the number means this was not one.
    if at != text.len() && byte(at).is_ascii_alphanumeric() {
        return (0, 0);
    }
    (at, magnitude)
}

#[cfg(test)]
mod tests {
    use super::char_number_at;

    #[test]
    fn the_bases_and_their_prefixes() {
        assert_eq!(char_number_at(b"65>"), (2, 65));
        assert_eq!(char_number_at(b"0x41>"), (4, 0x41));
        assert_eq!(char_number_at(b"0X41"), (4, 0x41));
        assert_eq!(char_number_at(b"0b101>"), (5, 5));
        assert_eq!(char_number_at(b"0o17>"), (4, 15));
        assert_eq!(char_number_at(b"017>"), (3, 15));
        assert_eq!(char_number_at(b"0778>"), (4, 778));
        assert_eq!(char_number_at(b"08>"), (2, 8));
        assert_eq!(char_number_at(b"0>"), (1, 0));
    }

    #[test]
    fn a_prefix_needs_a_digit_of_its_base() {
        // `0x` with no hex digit is the number 0 followed by a letter.
        assert_eq!(char_number_at(b"0x>"), (0, 0));
        assert_eq!(char_number_at(b"0b2"), (0, 0));
        assert_eq!(char_number_at(b"0o8"), (0, 0));
    }

    #[test]
    fn strictness_and_the_sign() {
        assert_eq!(char_number_at(b""), (0, 0));
        assert_eq!(char_number_at(b">"), (0, 0));
        assert_eq!(char_number_at(b"12x"), (0, 0));
        assert_eq!(char_number_at(b"12-"), (2, 12));
        assert_eq!(char_number_at(b"-5>"), (2, 5));
        assert_eq!(char_number_at(b"->"), (1, 0));
        assert_eq!(char_number_at(b"-"), (1, 0));
        assert_eq!(char_number_at(b"7\x000"), (1, 7));
    }

    #[test]
    fn overflow_saturates() {
        assert_eq!(char_number_at(b"18446744073709551615"), (20, u64::MAX));
        assert_eq!(char_number_at(b"18446744073709551616"), (20, u64::MAX));
        assert_eq!(char_number_at(b"0xffffffffffffffffff"), (20, u64::MAX));
    }
}
