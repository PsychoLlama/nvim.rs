//! What the group table and `:highlight` refuse.
//!
//! The editor puts the messages out: their texts are translated, and several
//! show the rest of the command line from an offset these carry.

#![forbid(unsafe_code)]

use core::ops::Range;

/// Why a group name was not added.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NameError {
    /// Over [`crate::MAX_SYN_NAME`] bytes.
    TooLong,
    /// A byte that is not printable.
    Unprintable,
    /// A byte that is not a letter, digit, `_`, `.`, `@` or `-`.
    InvalidChar,
    /// The table is full.
    TooManyGroups,
}

/// Why `:highlight link` was refused. Each carries the offset its message
/// shows the line from: the first group's name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LinkError {
    /// One name or none.
    NotEnoughArguments {
        /// Where the names start.
        from: usize,
    },
    /// More than two.
    TooManyArguments {
        /// Where the names start.
        from: usize,
    },
}

/// Why a `key=value` pair was refused. `key` is the offset of the key in the
/// line, which the message shows the rest of the line from.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum KeyError {
    /// A key that starts with `=`.
    UnexpectedEqualSign {
        /// Where the key starts.
        key: usize,
    },
    /// A key without its `=`.
    MissingEqualSign {
        /// Where the key starts.
        key: usize,
    },
    /// A `'quoted` value without its closing quote.
    InvalidArgument {
        /// Where the key starts.
        key: usize,
    },
    /// A key with nothing after its `=`.
    MissingArgument {
        /// Where the key starts.
        key: usize,
    },
    /// A key or a value too long to be one.
    TooLong,
    /// A key `:highlight` does not know, or `font=` where a default may not
    /// set one.
    IllegalKey {
        /// Where the key starts.
        key: usize,
    },
    /// An attribute list naming an attribute that does not exist.
    IllegalValue {
        /// Where the list is.
        value: Range<usize>,
    },
    /// `ctermfg=fg` while `Normal` has no foreground colour.
    FgUnknown,
    /// `ctermbg=bg` while `Normal` has no background colour.
    BgUnknown,
    /// A `cterm` colour that is neither a number nor a colour name.
    ColorNotRecognized {
        /// Where the key starts.
        key: usize,
    },
}
