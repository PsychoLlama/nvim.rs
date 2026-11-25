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

/// An index or length kept in a C `int`, as the subscript it is: the C's
/// `[n]`, exactly.
#[inline(always)]
pub(crate) const fn as_index(n: i32) -> usize {
    n as usize
}

/// The length of a bounded table as the C `int` it is counted in.
#[inline(always)]
pub(crate) const fn count_as_int(len: usize) -> i32 {
    debug_assert!(len <= i32::MAX as usize, "a bounded table past a C int");
    len as i32
}

/// A compile-time length as a C `int`; one that did not fit fails the build.
pub(crate) const fn const_len_as_int(len: usize) -> i32 {
    assert!(len <= i32::MAX as usize, "a constant length past a C int");
    len as i32
}

/// A count widened to an `i64`, checked.
///
/// # Panics
/// If `len` does not fit in an `i64`.
pub(crate) fn len_as_integer(len: usize) -> i64 {
    i64::try_from(len).unwrap_or_else(|_| panic!("length {len} does not fit in an i64"))
}
