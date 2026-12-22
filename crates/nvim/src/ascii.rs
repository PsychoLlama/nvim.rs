#![forbid(unsafe_code)]

//! The ASCII range: the control bytes by name, and the character classes,
//! which are `unicode::ascii`'s -- one copy for the editor and every crate
//! split out of it.

pub(crate) use unicode::ascii::{
    ascii_isalpha, ascii_isbdigit, ascii_isdigit, ascii_isident, ascii_isspace, ascii_isupper,
    ascii_iswhite, ascii_iswhite_nl_or_nul, ascii_iswhite_or_nul, ascii_isxdigit,
};

/// The path separator as a string, for the code that appends one.
pub(crate) const PATHSEPSTR: &::core::ffi::CStr = c"/";

/// The path separator.
pub(crate) const PATHSEP: u8 = b'/';

/// A horizontal tab. The control bytes below are bytes: a key code compares
/// against [`crate::types::Key`]'s copies, and a reader holding a `c_int`
/// widens the byte where it compares.
pub(crate) const TAB: u8 = 9;

/// A line feed.
pub(crate) const NL: u8 = 10;

/// A carriage return.
pub(crate) const CAR: u8 = 13;

/// The escape byte.
pub(crate) const ESC: u8 = 27;

/// A backspace.
pub(crate) const BS: u8 = 8;

/// A form feed.
pub(crate) const FF: u8 = 0x0c;

// The control bytes by the letter that types them, upstream's `Ctrl_*`, for
// readers of bytes (text, option values, `:menu` and mapping strings, the
// typeahead's raw input). A key compares against `Key::CTRL_*`.
/// CTRL-A.
pub(crate) const CTRL_A: u8 = 0x01;
/// CTRL-C.
pub(crate) const CTRL_C: u8 = 0x03;
/// CTRL-G.
pub(crate) const CTRL_G: u8 = 0x07;
/// CTRL-H.
pub(crate) const CTRL_H: u8 = 0x08;
/// CTRL-N.
pub(crate) const CTRL_N: u8 = 0x0e;
/// CTRL-O.
pub(crate) const CTRL_O: u8 = 0x0f;
/// CTRL-V, which quotes the next character.
pub(crate) const CTRL_V: u8 = 0x16;
/// CTRL-X.
pub(crate) const CTRL_X: u8 = 0x18;
/// CTRL-\.
pub(crate) const CTRL_BSL: u8 = 0x1c;
/// CTRL-].
pub(crate) const CTRL_RSB: u8 = 0x1d;

#[cfg(test)]
mod tests {
    use core::ffi::c_int;

    use super::*;

    #[test]
    fn classifies_the_boundaries_of_each_range() {
        assert!(!ascii_isdigit(b'0' - 1));
        assert!(ascii_isdigit(b'0'));
        assert!(ascii_isdigit(b'9'));
        assert!(!ascii_isdigit(b'9' + 1));
        assert!(ascii_isbdigit(b'1'));
        assert!(!ascii_isbdigit(b'2'));
        assert!(ascii_isxdigit(b'f'));
        assert!(ascii_isxdigit(b'F'));
        assert!(!ascii_isxdigit(b'g'));
        assert!(ascii_isident(b'_'));
        assert!(!ascii_isident(b'-'));
        assert!(ascii_iswhite(b'\t'));
        assert!(!ascii_iswhite(b'\n'));
        assert!(ascii_iswhite_or_nul(b'\0'));
        assert!(!ascii_iswhite_or_nul(b'\n'));
        assert!(ascii_iswhite_nl_or_nul(b'\n'));
        assert!(ascii_isspace(b'\r'));
        assert!(!ascii_isspace(8));
    }

    /// A `char` that widened to a negative `int`, and a terminal code past
    /// 0x7f, must fall out of every class rather than wrapping into one.
    #[test]
    fn rejects_values_outside_the_ascii_range() {
        for c in [-1, -128, 0x80, 0x100, c_int::MIN, c_int::MAX] {
            assert!(!ascii_isdigit(c));
            assert!(!ascii_isxdigit(c));
            assert!(!ascii_isident(c));
            assert!(!ascii_iswhite(c));
            assert!(!ascii_isspace(c));
        }
    }
}
