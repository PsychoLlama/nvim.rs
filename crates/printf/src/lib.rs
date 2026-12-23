//! Vim's `printf()`: C's conversions, with `%N$` positions, `%b` for binary
//! and `%S` for text measured in screen cells.
//!
//! [`formatted!`] and [`format_into!`] format values a Rust caller holds.
//! They are for a format string that is *data* -- one the user's language
//! translated, one an option holds; a literal wants `format!`.
//!
//! ```
//! assert_eq!(printf::formatted!(80, b"%-5s|%03d", c"ab", 7), b"ab   |007");
//! // The room is the size of the C buffer this stands for, NUL included.
//! assert_eq!(printf::formatted!(4, b"%s", c"abcdef"), b"abc");
//! ```
//!
//! [`format()`] is the formatter under them, generic over what holds the
//! arguments. A program with values of its own (Vimscript's, say) implements
//! [`Arguments`] for them, and with [`Arguments::CHECKED`] hears about every
//! way the user's format can be wrong as a [`FormatError`].

#![forbid(unsafe_code)]

mod arg;
mod emit;
mod error;
mod float;
mod spec;

pub use arg::{Arguments, FmtArg, Values};
pub use emit::format;
pub use error::FormatError;
pub use float::format_g;

/// `fmt` formatted with `args` into `out`, NUL-terminated whenever `out` is
/// not empty; answers the length the result *would* have had, excluding the
/// NUL, so an answer at or past `out.len()` means it was cut short.
///
/// `fmt` ends at its first NUL, as the C string it stands for did. A
/// [`FmtArg::Ptr`] handed to `%s` prints as `[NULL]`.
pub fn format_into(out: &mut [u8], fmt: &[u8], args: &[FmtArg<'_>]) -> usize {
    let fmt = fmt.split(|&b| b == 0).next().unwrap_or_default();
    format(out, fmt, &Values(args))
}

/// `fmt` formatted with `args`, as a `room`-byte buffer would hold it: the
/// text cut to `room - 1` bytes, without its terminator. Upstream formatted
/// these into a fixed scratch array; this is that array's contents, owned.
///
/// The text is measured first, so the answer is allocated at its own size
/// however large `room` is.
pub fn formatted(room: usize, fmt: &[u8], args: &[FmtArg<'_>]) -> Vec<u8> {
    let keep = format_into(&mut [], fmt, args).min(room.saturating_sub(1));
    let mut out = vec![0; keep + 1];
    format_into(&mut out, fmt, args);
    out.truncate(keep);
    out
}

/// [`format_into`](fn@format_into) with its arguments spelled inline,
/// gathered through `FmtArg::from` on the caller's stack.
#[macro_export]
macro_rules! format_into {
    ($out:expr, $fmt:expr $(, $arg:expr)* $(,)?) => {
        $crate::format_into($out, $fmt, &[$($crate::FmtArg::from($arg)),*])
    };
}

/// [`formatted`](fn@formatted) with its arguments spelled inline, gathered
/// through `FmtArg::from` as [`format_into!`] gathers them.
#[macro_export]
macro_rules! formatted {
    ($room:expr, $fmt:expr $(, $arg:expr)* $(,)?) => {
        $crate::formatted($room, $fmt, &[$($crate::FmtArg::from($arg)),*])
    };
}
