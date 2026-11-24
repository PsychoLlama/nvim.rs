//! Case folding, case mapping, and case-insensitive comparison.
//!
//! Three different questions that are easy to confuse.
//!
//! **Folding** (`Codepoint::fold`, the `unicode` crate's) maps a character to a canonical form for
//! *matching*: it is what `==?`, `'ignorecase'` and `sort(l, 'i')` compare.
//! It is not lowercasing and the result need not be a character anyone would
//! type — the only promise is that two characters that should match fold to
//! the same value.
//!
//! **Case mapping** ([`Codepoint::to_upper`]/[`Codepoint::to_lower`]) produces the character a
//! user asked for with `gU`/`gu`, and answers to `'casemap'`: `internal` uses
//! utf8proc's tables, its absence hands the job to the C library's
//! locale-sensitive `towupper`/`towlower`, and `keepascii` pins ASCII to the
//! ASCII answer whatever the locale thinks.
//!
//! **Comparison** (`strnicmp_in`, also the crate's) is built on folding, and has to decode
//! both sides rather than walk bytes: two characters that fold together can
//! encode to different numbers of bytes.

#![forbid(unsafe_code)]

use super::*;
use crate::os::cshim::{byte_tolower, byte_toupper, wide_tolower, wide_toupper};
use core::ffi::c_uint;

/// Is `'casemap'` asking for this flag?
fn casemap_has(flag: c_uint) -> bool {
    CMP_FLAGS.get() & flag != 0
}

/// Case mapping under 'casemap' and the locale: the half of a character's
/// case that is the editor's to decide. (Folding, which is Unicode's alone,
/// is `Codepoint::fold`.)
pub trait CaseMap: Sized {
    /// The uppercase, honouring `'casemap'`: upstream's `mb_toupper`.
    fn to_upper(self) -> Self;
    /// The lowercase, honouring `'casemap'`: upstream's `mb_tolower`.
    fn to_lower(self) -> Self;
    /// Has it an uppercase form? Which is what "is lowercase" means here --
    /// a character with no case at all answers no. Upstream's `mb_islower`.
    fn is_lower(self) -> bool;
    /// Has it a lowercase form? Upstream's `mb_isupper`.
    fn is_upper(self) -> bool;
    /// Has it a case at all? Which is this port's test for "is a letter".
    /// Upstream's `mb_isalpha`.
    fn is_alpha(self) -> bool;
}

impl CaseMap for Codepoint {
    /// The uppercase, honouring `'casemap'`: upstream's `mb_toupper`.
    fn to_upper(self) -> Codepoint {
        let a = self.get();
        if a < 128 && casemap_has(OPT_CMP_FLAG_KEEPASCII as c_uint) {
            return if u8::try_from(a).is_ok_and(|b| b.is_ascii_lowercase()) {
                Codepoint::new(a - 32)
            } else {
                self
            };
        }
        if !casemap_has(OPT_CMP_FLAG_INTERNAL as c_uint) {
            // `towupper` takes and answers the `wint_t` reinterpretation.
            return Codepoint::new(wide_toupper(a.cast_unsigned()).cast_signed());
        }
        if a < 128 {
            // Locale-sensitive, which is the point: the locale may map ASCII
            // differently (Turkish dotless i).
            return Codepoint::new(byte_toupper(a));
        }
        Codepoint::new(utf8proc_toupper(a))
    }

    /// The lowercase, honouring `'casemap'`: upstream's `mb_tolower`. The
    /// mirror of [`Codepoint::to_upper`].
    fn to_lower(self) -> Codepoint {
        let a = self.get();
        if a < 128 && casemap_has(OPT_CMP_FLAG_KEEPASCII as c_uint) {
            return if u8::try_from(a).is_ok_and(|b| b.is_ascii_uppercase()) {
                Codepoint::new(a + 32)
            } else {
                self
            };
        }
        if !casemap_has(OPT_CMP_FLAG_INTERNAL as c_uint) {
            return Codepoint::new(wide_tolower(a.cast_unsigned()).cast_signed());
        }
        if a < 128 {
            return Codepoint::new(byte_tolower(a));
        }
        Codepoint::new(utf8proc_tolower(a))
    }

    /// Has it an uppercase form? Which is what "is lowercase" means here --
    /// a character with no case at all answers no. Upstream's `mb_islower`.
    fn is_lower(self) -> bool {
        self.to_upper() != self
    }

    /// Has it a lowercase form? Upstream's `mb_isupper`.
    fn is_upper(self) -> bool {
        self.to_lower() != self
    }

    /// Has it a case at all? Which is this port's test for "is a letter".
    /// Upstream's `mb_isalpha`.
    fn is_alpha(self) -> bool {
        self.is_lower() || self.is_upper()
    }
}
