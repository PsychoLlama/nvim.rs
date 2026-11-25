//! The crate's one `as` cast.

// The cast home: every `as` in the crate is here.
#![allow(
    clippy::cast_lossless,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::ptr_as_ptr
)]

/// C's `(int)atol(...)`: a number in the output wider than an `int` wraps,
/// as it does in Vim.
pub(crate) const fn long_as_int(n: i64) -> i32 {
    n as i32
}
