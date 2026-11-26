//! The crate's one `as` cast.

// The cast home: every `as` in the crate is here.
#![allow(
    clippy::cast_lossless,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::ptr_as_ptr
)]

/// A scaled score as an `int`: saturating, and zero for a NaN.
pub(crate) const fn float_as_int(n: f64) -> i32 {
    n as i32
}
