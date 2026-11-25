//! NUL-terminated text held as slices: the pattern, a line, an operand in
//! a program. The terminator is a position the readers test for, so these
//! answer what a C reader would at the same byte.

#![forbid(unsafe_code)]

use std::ffi::CString;

use crate::text::nul_at;

/// The byte at `s[i]`, or NUL past the end: the bytes, then NUL forever.
#[inline]
pub(crate) fn byte_at(s: &[u8], i: usize) -> u8 {
    s.get(i).copied().unwrap_or(0)
}

/// `bytes` up to their first NUL, or all of them.
#[inline]
pub(crate) fn until_nul(bytes: &[u8]) -> &[u8] {
    &bytes[..nul_at(bytes)]
}

/// `bytes` as an owned C string.
///
/// # Panics
/// If `bytes` holds an interior NUL: callers pass [`until_nul`]'s answer.
#[inline]
pub(crate) fn owned(bytes: &[u8]) -> CString {
    CString::new(bytes).expect("the bytes hold an interior NUL")
}
