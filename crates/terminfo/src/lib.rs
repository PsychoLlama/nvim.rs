//! What a terminal can do, and how to say it.
//!
//! A program that paints a terminal needs three things from terminfo, and
//! this crate is those three, with no dependencies and no unsafe code.
//!
//! # A terminal's description
//!
//! [`Description`] is the system database's record of a terminal, located
//! the way unibilium locates it (`$TERMINFO`, `~/.terminfo`,
//! `$TERMINFO_DIRS`, then the usual system directories) and parsed from the
//! compiled format, 16- or 32-bit. It answers by capability: [`BoolCap`],
//! [`NumCap`] and [`StrCap`] for the standard ones, a name for the
//! extensions.
//!
//! ```no_run
//! use terminfo::{Description, NumCap, StrCap};
//!
//! let xterm = Description::from_term("xterm-256color")?;
//! assert_eq!(xterm.number(NumCap::MAX_COLORS), Some(256));
//! assert!(xterm.string(StrCap::CURSOR_ADDRESS).is_some());
//! let truecolor = xterm.ext_boolean(b"Tc") || xterm.ext_boolean(b"RGB");
//! # let _ = truecolor;
//! # Ok::<(), terminfo::Error>(())
//! ```
//!
//! # The working subset, with a fallback
//!
//! [`Entry`] is what a screen painter actually keeps: a few flags and
//! numbers, the sequences it writes ([`Cap`]) and the sequences the
//! terminal's special keys send ([`KeyCap`]). It is read out of the
//! database, or -- where there is no database, or none that knows the
//! terminal -- out of one of the sixteen descriptions built into the crate
//! ([`Builtin`]). Either way it is then the program's own, to correct where
//! the terminal is known to misdescribe itself.
//!
//! ```
//! use terminfo::{Builtin, Cap, Entry};
//!
//! let term = std::env::var("TERM").unwrap_or_default();
//! let entry = Entry::from_database(&term).unwrap_or_else(|_| Entry::builtin(&term));
//! assert!(entry.has(Cap::CarriageReturn));
//!
//! // `$TERM` names a variant; the built-in description is its family's.
//! assert_eq!(Builtin::for_term("tmux-256color").name(), "tmux");
//! assert!(terminfo::is_term_family(b"screen.xterm-256color", b"screen"));
//! ```
//!
//! # Parameterised capabilities
//!
//! A capability like `cursor_address` is a small stack program. [`expand`]
//! runs one (terminfo's `tparm`) and answers the bytes to write;
//! [`expand_into`] does the same into a buffer the caller already has, for
//! an output path that should not allocate.
//!
//! ```
//! use terminfo::{Cap, Entry, Param, expand, expand_into};
//!
//! let entry = Entry::builtin("xterm");
//! let cup = entry.get(Cap::CursorAddress).unwrap();
//! // Row 4, column 9, counted from zero; the capability says they are
//! // sent counted from one.
//! assert_eq!(expand(cup, &[Param::Num(4), Param::Num(9)])?, b"\x1b[5;10H");
//!
//! let mut buf = [0u8; 64];
//! let len = expand_into(b"\x1b]12;%p1%s\x07", &["#ffcc00".into()], &mut buf)?;
//! assert_eq!(&buf[..len], b"\x1b]12;#ffcc00\x07");
//! # Ok::<(), terminfo::ExpandError>(())
//! ```
//!
//! # Layout
//!
//! - `database` is the compiled-format reader and the directory search, a
//!   port of unibilium (LGPL-3.0-or-later; the notice is in the file).
//! - `caps` names the capabilities both kinds of description are read by.
//! - `entry` is the working subset; `builtin` the descriptions compiled in.
//! - `param` is the parameter interpreter, descended from NetBSD's
//!   libterminfo (its notice is in the file).

#![forbid(unsafe_code)]

mod builtin;
mod caps;
mod database;
mod entry;
mod param;
pub mod quirks;
mod termdefs;

pub use builtin::Builtin;
pub use caps::{BoolCap, Cap, KeyCap, MAX_FUNCTION_KEY, NumCap, StrCap};
pub use database::{Description, Error};
pub use entry::Entry;
pub use param::{ExpandError, Param, expand, expand_into};
pub use termdefs::{FieldError, FieldValue};

/// Does `term` name a terminal of the `family` family?
///
/// Per terminfo's own commentary a minus is the only valid suffix separator,
/// but `screen` describes terminals like `screen.xterm`, so a dot counts too
/// -- which is what makes `screen.xterm` a screen rather than an xterm.
pub fn is_term_family(term: &[u8], family: &[u8]) -> bool {
    term.strip_prefix(family)
        .is_some_and(|rest| matches!(rest.first(), None | Some(b'-') | Some(b'.')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn family_matches_only_on_a_separator() {
        assert!(is_term_family(b"xterm", b"xterm"));
        assert!(is_term_family(b"xterm-256color", b"xterm"));
        assert!(is_term_family(b"screen.xterm-256color", b"screen"));
        assert!(!is_term_family(b"xterms", b"xterm"));
        assert!(!is_term_family(b"xter", b"xterm"));
        assert!(!is_term_family(b"", b"xterm"));
        assert!(is_term_family(b"", b""));
    }
}
