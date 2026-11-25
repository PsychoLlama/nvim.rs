//! The conversions between a `double` and the integers and the `float`
//! msgpack carries, written once. Each saturates where C's cast was
//! undefined, and every caller checks the range or the round trip itself.

#![forbid(unsafe_code)]
// Casts: home: the named narrowings (a `CAST_ALLOW_FLOOR` row, scripts/ratchet.py).
#![allow(
    clippy::cast_lossless,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::ptr_as_ptr
)]

/// A `double` truncated to a `u64`: exact for an integral value in
/// `0..2^64`, which is all it is asked for.
pub(crate) fn float_as_u64(n: f64) -> u64 {
    n as u64
}

/// A `double` truncated to an `i64`: exact for an integral value in
/// `-2^63..2^63`.
pub(crate) fn float_as_i64(n: f64) -> i64 {
    n as i64
}

/// A `double` rounded to the nearest `float`; out of range answers an
/// infinity, which no finite `double` compares equal to.
pub(crate) fn float_as_f32(n: f64) -> f32 {
    n as f32
}

/// A `u64` as the nearest `double`.
pub(crate) fn u64_as_float(n: u64) -> f64 {
    n as f64
}

/// An `i64` as the nearest `double`.
pub(crate) fn i64_as_float(n: i64) -> f64 {
    n as f64
}
