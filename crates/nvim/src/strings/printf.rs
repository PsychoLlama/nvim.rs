//! Vimscript's `printf()`: the [`printf`](::printf) formatter over typval
//! arguments, with Vimscript's type checks and its errors.
//!
//! The formatter is re-exported here with the macros over it, which is how
//! the rest of the editor formats a template that is data.

#![forbid(unsafe_code)]

use std::borrow::Cow;

use ::printf::{Arguments, FormatError, format};
pub use ::printf::{FmtArg, format_into, formatted};
use i18n::gettext;

use crate::eval::encode::tv2echo_bytes;
use crate::eval::typval::{NumBuf, tv_get_number_chk};
use crate::mbyte::EditorWidths;
use crate::message::emsg;
use crate::message_fmt::report_emsg;
use crate::narrow::number_as_int;
use crate::types::{Float, Handle, TypVal, VAR_FLOAT, VAR_NUMBER, VAR_STRING};

impl From<Handle> for FmtArg<'_> {
    #[inline(always)]
    fn from(value: Handle) -> Self {
        FmtArg::Int(i64::from(value))
    }
}

/// The arguments of one `printf()` call.
struct TypvalArgs<'a>(&'a [TypVal]);

impl Arguments for TypvalArgs<'_> {
    type Scratch = NumBuf;
    type Widths = EditorWidths;

    const CHECKED: bool = true;

    fn count(&self) -> usize {
        self.0.len()
    }

    /// 0 if the argument is not a number, which the conversion says.
    fn bits(&self, at: usize) -> u64 {
        tv_get_number_chk(&self.0[at]).unwrap_or(0).cast_unsigned()
    }

    /// A Number is widened, and anything else is `E807` and zero.
    fn float(&self, at: usize) -> Float {
        let tv = &self.0[at];
        match tv.v_type() {
            VAR_FLOAT => tv.float_or_zero(),
            VAR_NUMBER => tv.number_or_zero() as Float,
            _ => {
                emsg(gettext(c"E807: Expected Float argument for printf()"));
                0.0
            }
        }
    }

    /// Every pointer-shaped value -- String, Func, List, Dict, Blob, Partial
    /// -- occupies the same union slot, and `%p` is the address of whichever
    /// one the argument is; see [`TypVal::payload_address`], which is why
    /// this one read is not keyed on the tag.
    fn address(&self, at: usize) -> usize {
        self.0[at].payload_address().addr()
    }

    /// `None` when the argument has no string form (said by the conversion).
    ///
    /// A String is read in place and a Number is rendered into `numbuf`;
    /// anything else is rendered as `:echo` would render it, up to its first
    /// NUL, into an answer of its own.
    fn text<'b>(&'b self, at: usize, numbuf: &'b mut NumBuf) -> Option<Cow<'b, [u8]>> {
        let tv = &self.0[at];
        if matches!(tv.v_type(), VAR_STRING | VAR_NUMBER) {
            return numbuf.bytes_chk(tv).map(Cow::Borrowed);
        }
        let mut echoed = tv2echo_bytes(tv);
        if let Some(nul) = echoed.iter().position(|&b| b == 0) {
            echoed.truncate(nul);
        }
        Some(Cow::Owned(echoed))
    }

    fn widths(&self) -> EditorWidths {
        EditorWidths
    }

    fn refuse(&self, error: FormatError<'_>) {
        report_emsg(|| error.to_string());
    }
}

/// Vimscript's `printf()`: the String value `fmt` formatted with the typval
/// arguments `args`, measured and then written into an exact allocation.
/// `None` when reading the format or the measuring pass reported an error,
/// which skips the formatting pass.
///
/// The caller's `DID_EMSG` survives: it is cleared before the format is read
/// so that only *this* call's errors are seen, and OR-ed back afterwards.
pub(crate) fn format_typvals(fmt: &TypVal, args: &[TypVal]) -> Option<Vec<u8>> {
    use crate::message::state::DID_EMSG;
    let saved_did_emsg = DID_EMSG.get();
    DID_EMSG.set(0);
    let mut buf = NumBuf::new();
    let fmt = buf.string(fmt).to_bytes();
    let args = TypvalArgs(args);
    // The length travels as a C `int`, so a result past 2 GiB reads as
    // negative and formats as nothing, as upstream's does.
    let len = i64::try_from(format(&mut [], fmt, &args)).unwrap_or(i64::MAX);
    let len = usize::try_from(number_as_int(len)).unwrap_or(0);
    let out = (DID_EMSG.get() == 0).then(|| {
        let mut out = vec![0u8; len + 1];
        format(&mut out, fmt, &args);
        out.truncate(len);
        out
    });
    DID_EMSG.set(DID_EMSG.get() | saved_did_emsg);
    out
}
