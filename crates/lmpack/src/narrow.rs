//! The crate's named narrowings: each cast the binding makes, said once with
//! the reason it is the cast and not a checked conversion.
//!
//! A Lua number is a `double`, and the C assigns one straight into an
//! integer, which is undefined out of range. Each of these saturates (NaN to
//! 0) instead: stricter than the C, and not an error the C never had.

#![forbid(unsafe_code)]
// The cast home: every narrowing `as` of the crate is here, under a name.
#![allow(
    clippy::cast_lossless,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::ptr_as_ptr
)]

/// A Lua number as a byte: an ext type code, which its caller has already
/// held to an integer in `0..=127`.
pub(crate) fn float_as_u8(n: f64) -> u8 {
    n as u8
}

/// A Lua number as a `uint32_t`: a msgpack-RPC request id.
pub(crate) fn float_as_u32(n: f64) -> u32 {
    n as u32
}

/// A Lua number as a `size_t`: an array index or a position in a string.
/// Every caller tests the round trip.
pub(crate) fn float_as_usize(n: f64) -> usize {
    n as usize
}
