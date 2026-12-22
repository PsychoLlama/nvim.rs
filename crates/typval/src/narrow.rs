//! The two length narrowings the value model needs.

#![forbid(unsafe_code)]

use core::ffi::c_int;

/// A length as a C `int`.
///
/// # Panics
/// Past `INT_MAX`: no length the value model counts gets near it.
#[inline]
pub(crate) fn len_as_int(len: usize) -> c_int {
    c_int::try_from(len).unwrap_or_else(|_| panic!("length {len} does not fit in a C int"))
}

/// A length as a Vimscript Number.
///
/// # Panics
/// Past `i64::MAX`, which no allocation reaches.
#[inline]
pub(crate) fn len_as_integer(len: usize) -> i64 {
    i64::try_from(len).unwrap_or_else(|_| panic!("length {len} does not fit in an Integer"))
}
