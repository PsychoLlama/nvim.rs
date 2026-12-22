//! NUL-terminated text held as slices: the pattern, a line, an operand in
//! a program. The terminator is a position the readers test for, so these
//! answer what a C reader would at the same byte.

#![forbid(unsafe_code)]

use std::ffi::CString;

pub(crate) use unicode::ascii::{byte_at, until_nul};

/// `bytes` as an owned C string.
///
/// # Panics
/// If `bytes` holds an interior NUL: callers pass [`until_nul`]'s answer.
#[inline]
pub(crate) fn owned(bytes: &[u8]) -> CString {
    CString::new(bytes).expect("the bytes hold an interior NUL")
}
