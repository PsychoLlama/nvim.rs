//! The narrowings between libvterm's `int`s and Rust's indices, written
//! once. Everything the emulator counts -- rows, columns, parameters, the
//! bytes of a sequence -- is bounded far below `INT_MAX`.

#![forbid(unsafe_code)]
// Casts: home: the named narrowings (a `CAST_ALLOW_FLOOR` row, scripts/ratchet.py).
#![allow(
    clippy::cast_lossless,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::ptr_as_ptr
)]

use core::ffi::c_int;

/// An index or length kept in a C `int`, as the subscript it is: the C's
/// `[n]`, exactly.
#[inline(always)]
pub(crate) const fn as_index(n: c_int) -> usize {
    n as usize
}

/// The length of a bounded table as the C `int` it is counted in.
#[inline(always)]
pub(crate) const fn count_as_int(len: usize) -> c_int {
    debug_assert!(len <= c_int::MAX as usize, "a bounded table past a C int");
    len as c_int
}

/// A compile-time length as a C `int`; one that did not fit fails the build.
pub(crate) const fn const_len_as_int(len: usize) -> c_int {
    assert!(len <= c_int::MAX as usize, "a constant length past a C int");
    len as c_int
}

/// A byte length narrowed to the C `int` that carries it, checked.
///
/// # Panics
/// If `len` does not fit in a C `int`.
pub(crate) fn len_as_int(len: usize) -> c_int {
    c_int::try_from(len).unwrap_or_else(|_| panic!("length {len} does not fit in a C int"))
}

/// A count widened to an `i64`, checked.
///
/// # Panics
/// If `len` does not fit in an `i64`.
pub(crate) fn len_as_integer(len: usize) -> i64 {
    i64::try_from(len).unwrap_or_else(|_| panic!("length {len} does not fit in an i64"))
}

/// A 64-bit number narrowed to a `u32` as C's cast does: the low 32
/// bits.
pub(crate) const fn number_as_u32(n: i64) -> u32 {
    n as u32
}
