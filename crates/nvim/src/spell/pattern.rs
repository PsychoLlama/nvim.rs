//! The patterns a spell file carries: when a prefix may be used, which
//! compounds there are.

#![forbid(unsafe_code)]

use core::ffi::CStr;

use i18n::tr;
use regexp::{CompileError, Regex};

use super::host::Host;

/// The pattern, or `None` after telling `host` what is wrong with it.
pub(crate) fn compiled(built: Result<Regex, CompileError>, host: &dyn Host) -> Option<Regex> {
    built
        .inspect_err(|&err| host.error(&regexp::render_error!(err, tr)))
        .ok()
}

/// Whether `pattern` matches somewhere in `text`. One too expensive to
/// answer does not.
pub(crate) fn matches(pattern: &Regex, text: &CStr) -> bool {
    pattern.is_match_cstr(text).unwrap_or(false)
}
