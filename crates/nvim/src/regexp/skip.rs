//! Where a delimited pattern ends: the engines' crate's skips, read the way
//! the editor reads a pattern -- under 'cpoptions' `l` and with Arabic's
//! joining rule.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use ::regexp::Magic;

use crate::arabic::arabic_combine;
use crate::cstr;
use crate::memory::ThinCString;
use crate::message_fmt::msg_bytes;
use crate::option::cpo_has;
use crate::option::defs::CpoFlag;
use crate::tr;

/// Is a backslash in a `[]` collection literal?
fn cpo_lit() -> bool {
    cpo_has(CpoFlag::LITERAL)
}

/// How many bytes of `text` the pattern it starts with takes, stopping at
/// `delim` or at the NUL that ends the string, and the 'magic' in force at
/// the end. `magic` is the initial 'magic' setting; `\v`/`\V` inside the
/// pattern change it as the scan proceeds. Nothing is written: a `\?` under
/// a `?` delimiter is stepped over as an escape.
///
/// # Panics
/// If `text` holds no NUL at all.
pub(crate) fn skip_regexp_magic(text: &[u8], delim: c_int, magic: c_int) -> (usize, Magic) {
    ::regexp::skip_regexp_magic(text, delim, magic, cpo_lit(), arabic_combine)
}

/// [`skip_regexp_magic`]'s end alone: the slice form an address or a
/// command-line parse wants.
///
/// # Panics
/// If `text` holds no NUL at all.
pub(crate) fn skip_regexp_at(text: &[u8], delim: c_int, magic: c_int) -> usize {
    ::regexp::skip_regexp_at(text, delim, magic, cpo_lit(), arabic_combine)
}

/// [`skip_regexp_at`] for a pattern the caller may have rewritten: where
/// the pattern starting at `text[at]` ends, as an offset into `text`.
///
/// With a `?` delimiter an escaped `\?` is unescaped **in place**, the rest
/// of the string (terminator included) pulled down over the backslash --
/// what upstream's `skip_regexp_ex(.., &eap->arg, ..)` does to a command
/// line, since the slot it hands over is never empty and so never asks for
/// a copy.
///
/// # Panics
/// If `text` holds no NUL at or after `at`.
pub(crate) fn skip_regexp_in_place(
    text: &mut [u8],
    at: usize,
    delim: c_int,
    magic: c_int,
) -> usize {
    ::regexp::skip_regexp_in_place(text, at, delim, magic, cpo_lit(), arabic_combine)
}

/// [`skip_regexp_at`] for a `?` search that cannot write its pattern: when
/// the pattern holds an escaped `\?`, the skip runs over a copy with those
/// unescaped -- upstream's `skip_regexp_ex` handed an empty `newp` slot --
/// and the copy comes back, its terminator left off, with the end an offset
/// into it rather than into `text`.
///
/// # Panics
/// If `text` holds no NUL at all.
pub(crate) fn skip_regexp_copy(
    text: &[u8],
    delim: c_int,
    magic: c_int,
) -> (usize, Option<Vec<u8>>) {
    ::regexp::skip_regexp_copy(text, delim, magic, cpo_lit(), arabic_combine)
}

/// A pattern whose closing delimiter is missing: the whole text it was
/// looked for in, as the message shows it.
#[derive(Debug)]
pub(crate) struct MissingDelimiter(ThinCString);

#[cfg(not(randomized_layout))]
const _: () = assert!(size_of::<MissingDelimiter>() <= 16);

impl core::fmt::Display for MissingDelimiter {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let startp = msg_bytes(self.0.as_bytes());
        f.write_str(&tr!(
            "E654: Missing delimiter after search pattern: {startp}"
        ))
    }
}

/// [`skip_regexp_at`], refusing a missing delimiter: how many bytes of
/// `text` the pattern takes.
///
/// # Panics
/// If `text` holds no NUL at all.
pub(crate) fn skip_regexp_err_at(
    text: &[u8],
    delim: c_int,
    magic: c_int,
) -> Result<usize, MissingDelimiter> {
    ::regexp::skip_regexp_err_at(text, delim, magic, cpo_lit(), arabic_combine).map_err(
        // The whole string, as the pointer form's `c_str(startp)` showed
        // it -- not just the part the skip consumed.
        |::regexp::MissingDelimiter| {
            MissingDelimiter(ThinCString::from_bytes(cstr::until_nul(text)))
        },
    )
}
