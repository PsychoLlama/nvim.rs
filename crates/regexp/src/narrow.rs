//! Narrowing integers the way the engines' C arithmetic did, without `as`.

#![forbid(unsafe_code)]

use core::ffi::c_int;

/// The low 32 bits of `n`, as upstream's `(int)` cast of a wider number.
#[inline]
pub(crate) const fn number_as_int(n: i64) -> c_int {
    let b = n.to_le_bytes();
    c_int::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// The low 32 bits of `n`, as upstream's `(uint32_t)` cast.
#[inline]
pub(crate) const fn number_as_u32(n: i64) -> u32 {
    let b = n.to_le_bytes();
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// A compile-time length as a C `int`.
///
/// # Panics
/// At compile time, if it does not fit.
#[inline]
pub(crate) const fn const_len_as_int(len: usize) -> c_int {
    assert!(len <= 0x7fff_ffff, "a constant length past a C int");
    let b = len.to_le_bytes();
    c_int::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// A byte length as the C `int` that carries it.
///
/// # Panics
/// If `len` does not fit: a single string of 2 GiB or more.
#[inline]
pub(crate) fn len_as_int(len: usize) -> c_int {
    c_int::try_from(len).unwrap_or_else(|_| panic!("length {len} does not fit in a C int"))
}
