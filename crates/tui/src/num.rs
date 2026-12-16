//! The numbers the protocol carries, as the ones a grid is indexed with.

#![forbid(unsafe_code)]

use apivalue::Integer;
use core::ffi::c_int;

/// The low 32 bits of `n`. What the server sends is checked against the
/// grid or the table it indexes, not here.
pub(crate) const fn low_int(n: Integer) -> c_int {
    let [a, b, c, d, ..] = n.to_le_bytes();
    c_int::from_le_bytes([a, b, c, d])
}

/// The low 16 bits of `n`.
pub(crate) const fn low_short(n: Integer) -> i16 {
    let [a, b, ..] = n.to_le_bytes();
    i16::from_le_bytes([a, b])
}

/// `n` as a subscript; a negative one is past the end of everything.
#[inline(always)]
pub(crate) const fn as_index(n: c_int) -> usize {
    if n < 0 {
        usize::MAX
    } else {
        n.cast_unsigned() as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_number_keeps_its_low_bits() {
        assert_eq!(low_int(-1), -1);
        assert_eq!(low_int(0x1_0000_0002), 2);
        assert_eq!(low_short(0x1_ffff), -1);
        assert_eq!(low_short(256), 256);
    }

    #[test]
    fn a_negative_subscript_is_past_the_end() {
        assert_eq!(as_index(7), 7);
        assert_eq!(as_index(-1), usize::MAX);
    }
}
