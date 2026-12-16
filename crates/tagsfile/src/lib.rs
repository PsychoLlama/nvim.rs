//! Tags files, as `ctags` writes them and Vim reads them.
//!
//! An [`Entry`] is a line taken apart: a name, a file and what comes behind
//! them, which [`Entry::details`] reads. A [`Scan`] goes through a file and
//! gives the lines that a [`Query`] asks for. A sorted file is bisected, when
//! the query has a start that is no regular expression.
//!
//! What a tag is good for, which of several comes first, what files there are
//! and what is said about them is the caller's.

#![forbid(unsafe_code)]

mod entry;
mod lines;
mod query;
mod scan;

pub use entry::{Details, Entry, skip_command};
pub use query::{How, Query};
pub use scan::{Hit, Host, Options, Scan, Stop};

/// Where the first `byte` in `text` is.
fn find(text: &[u8], byte: u8) -> Option<usize> {
    text.iter().position(|&b| b == byte)
}
