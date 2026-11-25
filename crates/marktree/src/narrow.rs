//! The crate's `as` casts, each with the bound that makes it exact.
//!
//! The tree keeps its indices in `i32` (an iterator's index is `-1` before a
//! node's first key) and its node counts in a byte; these are the three
//! crossings, formed once per key on every walk.

// The cast home: every `as` in the crate is here, each with its bound.
#![allow(
    clippy::cast_lossless,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::ptr_as_ptr
)]

/// A count of keys or children in the `i32` an iterator indexes with: a node
/// holds a few dozen. A debug build asserts it.
#[inline(always)]
pub(crate) const fn count_as_int(len: usize) -> i32 {
    debug_assert!(len <= i32::MAX as usize, "a node count past an i32");
    len as i32
}

/// The same count in the byte a node keeps it in. A debug build asserts it.
#[inline(always)]
pub(crate) const fn count_as_u8(len: usize) -> u8 {
    debug_assert!(len <= u8::MAX as usize, "a node count past a byte");
    len as u8
}

/// An iterator's index as the subscript it is: never negative where it is
/// used as one, and one that were would index far past any node and panic
/// there.
#[inline(always)]
pub(crate) const fn as_index(n: i32) -> usize {
    n as usize
}
