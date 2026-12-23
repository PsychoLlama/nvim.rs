//! What can be wrong with a format, and with the arguments beside it.

#![forbid(unsafe_code)]

use core::ffi::CStr;
use core::fmt;

use i18n::{gettext, tr};
use logmsg::arg::{msg_bytes, msg_cstr};

/// What is wrong with a format. Its `Display` is Vim's message, translated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatError<'f> {
    /// The format asks for more arguments than there are.
    MissingArgument,
    /// There are more arguments than the format asks for.
    UnusedArgument,
    /// Some conversions name their argument and some do not.
    MixedPositions(&'f [u8]),
    /// The format names an argument past this one, and never this one.
    SkippedPosition(usize, &'f [u8]),
    /// An argument is both a field width and something that is no integer:
    /// the types it was used at, first use first.
    WidthReused(usize, &'static CStr, &'static CStr),
    /// The format names an argument that is not there.
    PositionOutOfBounds(usize, &'f [u8]),
    /// An argument is used at two types: the later one, and the first.
    TypeMismatch(usize, &'static CStr, &'static CStr),
    /// A conversion that is not one, quoted from there or whole.
    InvalidSpecifier(&'f [u8]),
    /// A width, a precision or a position past the limit: its digits.
    TooLarge(&'f [u8]),
}

impl fmt::Display for FormatError<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = |ty: &'static CStr| msg_cstr(gettext(ty));
        f.write_str(&match *self {
            FormatError::MissingArgument => tr!("E766: Insufficient arguments for printf()"),
            FormatError::UnusedArgument => tr!("E767: Too many arguments to printf()"),
            FormatError::MixedPositions(fmt) => {
                let arg0 = msg_bytes(fmt);
                tr!("E1500: Cannot mix positional and non-positional arguments: {arg0}")
            }
            FormatError::SkippedPosition(nr, fmt) => {
                let arg1 = msg_bytes(fmt);
                tr!("E1501: format argument {} unused in $-style format: {arg1}", nr)
            }
            FormatError::WidthReused(nr, was, now) => {
                let (was, now) = (name(was), name(now));
                tr!(
                    "E1502: Positional argument {} used as field width reused as different type: {was}/{now}",
                    nr
                )
            }
            FormatError::PositionOutOfBounds(nr, fmt) => {
                let arg1 = msg_bytes(fmt);
                tr!("E1503: Positional argument {} out of bounds: {arg1}", nr)
            }
            FormatError::TypeMismatch(nr, now, was) => {
                let (now, was) = (name(now), name(was));
                tr!("E1504: Positional argument {} type used inconsistently: {now}/{was}", nr)
            }
            FormatError::InvalidSpecifier(spec) => {
                let spec = msg_bytes(spec);
                tr!("E1505: Invalid format specifier: {spec}")
            }
            FormatError::TooLarge(digits) => {
                let digits = msg_bytes(digits);
                tr!("E1510: Value too large: {digits}")
            }
        })
    }
}

impl core::error::Error for FormatError<'_> {}
