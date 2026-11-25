//! Vim's `'errorformat'`: the scanf-like option that says what a compiler's
//! error messages look like.
//!
//! [`Errorformat::compile`] turns the option into one pattern per format,
//! and [`Errorformat::parse_line`] matches a line of output against them,
//! leaving what the format's `%` conversions captured in [`Fields`].
//!
//! ```
//! use errorformat::{Errorformat, Fields, Line, Plain, State};
//!
//! let mut efm = Errorformat::compile(b"%f:%l:%c: %t%*[^:]: %m", &mut Plain)?;
//! let mut state = State::new();
//! let mut fields = Fields::new();
//! let line = c"src/main.rs:12:5: error: expected `;`";
//! assert_eq!(efm.parse_line(&mut state, line, &mut fields, &mut Plain)?, Line::Entry);
//! assert_eq!(fields.name, b"src/main.rs");
//! assert_eq!((fields.lnum, fields.col, fields.kind), (12, 5, b'e'));
//! assert_eq!(fields.message, b"expected `;`");
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! Two things are the caller's:
//!
//! - **The regular expressions.** A format translates to a Vim pattern; an
//!   [`Engine`] compiles it. [`Plain`] is `nvim-regexp` with its default
//!   character classes. An editor passes its own, so that `\f` reads its
//!   `'isfname'`.
//! - **The world.** Whether a file exists, which directory a `%D` line
//!   entered, and the entry a `%C` line continues are a [`Host`]'s. The
//!   crate reads no file system and keeps no list.
//!
//! What is *not* here is the reading: splitting input into lines, stripping
//! a byte-order mark, resolving a name against the directory stack, and
//! deciding what an entry with no line number means. Those belong to
//! whatever keeps the list.

mod format;
mod line;
mod narrow;
mod plain;

pub use format::{Engine, Error, Errorformat, FormatError, GROUPS, Groups, Regex};
pub use line::{FIELD_MAX, Fields, Host, Line, LineError, State};
pub use plain::{Plain, PlainRegex};
