//! ASCII: the control characters patterns name, the digit tests, and
//! reading a number out of a pattern.

#![forbid(unsafe_code)]

use core::ffi::c_int;
pub(crate) use unicode::ascii::{ascii_isdigit, ascii_iswhite, ascii_isxdigit, hex2nr};

pub(crate) const NL: u8 = 10;
pub(crate) const ESC: u8 = 27;

/// The number `text[at..]` starts with, read as `strtoimax` reads one --
/// leading white space, an optional sign, then digits -- and the offset
/// past it; nothing is taken when there are no digits (the number is then
/// 0). A value that does not fit an `int` answers `def`.
pub(crate) fn getdigits_int_at(text: &[u8], at: usize, def: c_int) -> (c_int, usize) {
    let s = &text[at..];
    let mut i = s
        .iter()
        .take_while(|&&b| matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r'))
        .count();
    let negative = s.get(i) == Some(&b'-');
    if matches!(s.get(i), Some(b'-' | b'+')) {
        i += 1;
    }
    let digits = s[i..].iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return (0, at);
    }
    let mut value: Option<c_int> = Some(0);
    for &digit in &s[i..i + digits] {
        let digit = c_int::from(digit - b'0');
        value = value.and_then(|v| v.checked_mul(10)).and_then(|v| {
            if negative {
                v.checked_sub(digit)
            } else {
                v.checked_add(digit)
            }
        });
    }
    (value.unwrap_or(def), at + i + digits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_is_read_as_strtoimax_reads_one() {
        assert_eq!(getdigits_int_at(b"12,3}\0", 0, 0), (12, 2));
        assert_eq!(getdigits_int_at(b"x12\0", 1, 0), (12, 3));
        assert_eq!(getdigits_int_at(b" -7}\0", 0, 0), (-7, 3));
        // No digits: nothing is taken, not even the sign.
        assert_eq!(getdigits_int_at(b"-}\0", 0, 5), (0, 0));
        assert_eq!(getdigits_int_at(b"}\0", 0, 5), (0, 0));
        // Too large for an `int`: the default, past all the digits.
        assert_eq!(getdigits_int_at(b"99999999999}\0", 0, 5), (5, 11));
        assert_eq!(
            getdigits_int_at(b"99999999999999999999999}\0", 0, 5),
            (5, 23)
        );
        assert_eq!(getdigits_int_at(b"2147483647\0", 0, 5), (i32::MAX, 10));
        assert_eq!(getdigits_int_at(b"-2147483648\0", 0, 5), (i32::MIN, 11));
    }
}
