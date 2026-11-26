//! The crate's named narrowings: each cast the codec makes, said once with
//! the reason it is the cast and not a checked conversion.

#![forbid(unsafe_code)]
// The cast home: every `as` of the crate is here, under a name.
#![allow(
    clippy::cast_lossless,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::ptr_as_ptr
)]

use core::ffi::c_int;

/// A length as the C `int` Lua CJSON counts in.
///
/// # Panics
/// If `len` does not fit: a single string or table of 2 GiB or more.
pub(crate) fn len_as_int(len: usize) -> c_int {
    c_int::try_from(len).unwrap_or_else(|_| panic!("length {len} does not fit in a C int"))
}

/// An index kept in a C `int`, as the subscript it is: the C's `[n]`.
#[inline(always)]
pub(crate) const fn as_index(n: c_int) -> usize {
    n as usize
}

/// A 64-bit number narrowed to a C `int` as the C's `(int)` does: the low
/// 32 bits, wrapping.
pub(crate) const fn number_as_int(n: i64) -> c_int {
    n as c_int
}

/// A Lua number narrowed to an `i64`, saturating, NaN to 0.
///
/// A table key used as an array index arrives as a double and the C assigns
/// it straight into an `int`, which is undefined out of range. Saturating
/// is deliberate: stricter than the C, and not an error the C never had.
pub(crate) fn float_as_i64(n: f64) -> i64 {
    n as i64
}
