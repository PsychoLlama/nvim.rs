//! What a conversion reads: one argument, and whatever holds them.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int, c_long, c_uint, c_ulong, c_void};
use std::borrow::Cow;

use cells::{DefaultRules, WidthRules};
use logmsg::{LOGLVL_ERR, logmsg};

use crate::FormatError;

/// What holds the arguments of one format.
///
/// Every reader is handed an index below [`count`](Self::count). A conversion
/// reads the argument it finds whatever its own letter says, so each reader
/// has an answer for every kind of value.
pub trait Arguments {
    /// Room a value may be rendered into for `%s`.
    type Scratch: Default;
    /// How wide `%S` takes characters to be.
    type Widths: WidthRules;

    /// Whether the format is a user's, whose mistakes are worth reporting: a
    /// missing or an unused argument, and a width past the limit (clamped
    /// otherwise). An integer conversion with no length modifier then reads
    /// all 64 bits, because the user's numbers have no narrower type.
    const CHECKED: bool;

    /// How many arguments there are.
    fn count(&self) -> usize;
    /// Argument `at` as an integer conversion's 64 bits.
    fn bits(&self, at: usize) -> u64;
    /// Argument `at` for `%f`, `%e` and `%g`.
    fn float(&self, at: usize) -> f64;
    /// Argument `at` for `%p`.
    fn address(&self, at: usize) -> usize;
    /// Argument `at` for `%s` and `%S`; `None` prints as `[NULL]`.
    fn text<'b>(&'b self, at: usize, scratch: &'b mut Self::Scratch) -> Option<Cow<'b, [u8]>>;
    /// How wide characters are.
    fn widths(&self) -> Self::Widths;
    /// The format is wrong.
    fn refuse(&self, error: FormatError<'_>);
}

/// One argument, at the type a Rust caller holds it.
///
/// The [`formatted!`](crate::formatted!) and
/// [`format_into!`](crate::format_into!) macros build an array of these from
/// their arguments, on the stack, through the `From` conversions below --
/// which are the type gate the C variadic never had: an owner (`Vec<u8>`) has
/// none and is a compile error at the call site.
///
/// ```compile_fail,E0277
/// let name: Vec<u8> = b"en".to_vec();
/// printf::formatted!(80, b"spell/%s.spl", name);
/// ```
///
/// A conversion reads the value it finds whatever its own letter says, the
/// way the C read whatever was in the register: an integer narrows to the
/// conversion's width, a float handed to `%d` reads as 0.
#[derive(Clone, Copy, Debug)]
pub enum FmtArg<'a> {
    /// A signed integer, widened.
    Int(i64),
    /// An unsigned integer, widened.
    UInt(u64),
    /// A double, for `%f %e %g` and their capitals.
    Float(f64),
    /// Text for `%s`/`%S`, exactly these bytes.
    Str(&'a [u8]),
    /// A raw pointer: `%p` prints its address, and `%s` prints it as
    /// `[NULL]` -- it is never read.
    Ptr(*const c_void),
}

macro_rules! fmt_arg_from {
    ($($ty:ty => $arm:ident as $wide:ty),* $(,)?) => {$(
        impl From<$ty> for FmtArg<'_> {
            #[inline(always)]
            fn from(value: $ty) -> Self {
                FmtArg::$arm(<$wide>::from(value))
            }
        }
    )*};
}

fmt_arg_from!(
    c_int => Int as i64,
    c_long => Int as i64,
    c_uint => UInt as u64,
    c_ulong => UInt as u64,
    f64 => Float as f64,
);

impl From<isize> for FmtArg<'_> {
    #[inline(always)]
    fn from(value: isize) -> Self {
        FmtArg::Int(value as i64)
    }
}

impl From<usize> for FmtArg<'_> {
    #[inline(always)]
    fn from(value: usize) -> Self {
        FmtArg::UInt(value as u64)
    }
}

impl<T> From<*const T> for FmtArg<'_> {
    #[inline(always)]
    fn from(value: *const T) -> Self {
        FmtArg::Ptr(value.cast())
    }
}

impl<T> From<*mut T> for FmtArg<'_> {
    #[inline(always)]
    fn from(value: *mut T) -> Self {
        FmtArg::Ptr(value.cast_const().cast())
    }
}

impl<'a> From<&'a CStr> for FmtArg<'a> {
    #[inline(always)]
    fn from(value: &'a CStr) -> Self {
        FmtArg::Str(value.to_bytes())
    }
}

/// `None` is the null pointer a C caller would have passed, which `%s`
/// prints as `[NULL]`.
impl<'a> From<Option<&'a CStr>> for FmtArg<'a> {
    #[inline(always)]
    fn from(value: Option<&'a CStr>) -> Self {
        value.map_or(FmtArg::Ptr(core::ptr::null()), |text| {
            FmtArg::Str(text.to_bytes())
        })
    }
}

impl<'a> From<&'a [u8]> for FmtArg<'a> {
    #[inline(always)]
    fn from(value: &'a [u8]) -> Self {
        FmtArg::Str(value)
    }
}

/// The arguments a Rust caller passed.
///
/// The program wrote both the format and the arguments (or a translator did
/// the format), so nothing is said to the user when they disagree: a missing
/// argument reads as zero or `[NULL]`, and a format that cannot be used at
/// all is logged.
#[derive(Clone, Copy, Debug)]
pub struct Values<'a>(pub &'a [FmtArg<'a>]);

impl Arguments for Values<'_> {
    type Scratch = ();
    type Widths = DefaultRules;

    const CHECKED: bool = false;

    fn count(&self) -> usize {
        self.0.len()
    }

    fn bits(&self, at: usize) -> u64 {
        match self.0[at] {
            FmtArg::Int(n) => n.cast_unsigned(),
            FmtArg::UInt(n) => n,
            FmtArg::Str(text) => text.as_ptr().addr() as u64,
            FmtArg::Ptr(at) => at.addr() as u64,
            FmtArg::Float(_) => 0,
        }
    }

    fn float(&self, at: usize) -> f64 {
        match self.0[at] {
            FmtArg::Float(f) => f,
            FmtArg::Int(n) => n as f64,
            FmtArg::UInt(n) => n as f64,
            FmtArg::Str(_) | FmtArg::Ptr(_) => 0.0,
        }
    }

    fn address(&self, at: usize) -> usize {
        match self.0[at] {
            FmtArg::Ptr(at) => at.addr(),
            FmtArg::Str(text) => text.as_ptr().addr(),
            FmtArg::Int(n) => usize::try_from(n.cast_unsigned()).unwrap_or(usize::MAX),
            FmtArg::UInt(n) => usize::try_from(n).unwrap_or(usize::MAX),
            FmtArg::Float(_) => 0,
        }
    }

    /// A pointer is never read: it prints as a null one.
    fn text<'b>(&'b self, at: usize, (): &'b mut ()) -> Option<Cow<'b, [u8]>> {
        match self.0[at] {
            FmtArg::Str(text) => Some(Cow::Borrowed(text)),
            _ => None,
        }
    }

    fn widths(&self) -> DefaultRules {
        DefaultRules
    }

    fn refuse(&self, error: FormatError<'_>) {
        logmsg!(LOGLVL_ERR, c"printf", line!(), "{error}");
    }
}
