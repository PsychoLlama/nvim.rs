//! The engine's integer conversions, which keep upstream's `int` columns
//! and indexes.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use pos::ColNr;

/// A pattern or stack index kept in a C `int`, as the subscript it is.
///
/// # Panics
/// If `n` is negative, which no index the tables hand out is.
#[inline(always)]
#[track_caller]
pub(crate) fn as_index(n: c_int) -> usize {
    usize::try_from(n).expect("a syntax table index is not negative")
}

/// The length of a table the engine caps far below `INT_MAX`, as the C
/// `int` it is counted in.
#[inline(always)]
pub(crate) fn count_as_int(len: usize) -> i32 {
    i32::try_from(len).unwrap_or(i32::MAX)
}

/// A length as a C `int`.
///
/// # Panics
/// If `len` does not fit, which no line or keyword can make it.
#[inline]
#[track_caller]
pub(crate) fn len_as_int(len: usize) -> i32 {
    i32::try_from(len).unwrap_or_else(|_| panic!("length {len} does not fit in a C int"))
}

/// An option's number as a column: 'synmaxcol' is bounded far below.
#[inline]
pub(crate) fn number_as_col(n: i64) -> ColNr {
    ColNr::new(c_int::try_from(n).unwrap_or(c_int::MAX))
}
