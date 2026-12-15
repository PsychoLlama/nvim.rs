//! The ShaDa file format.
//!
//! A ShaDa file carries registers, marks, histories, variables and the
//! buffer list from one Nvim session to the next. On the wire it is a row
//! of entries, each four things: a kind, a timestamp, a byte length, and
//! that many bytes of msgpack. This crate is the format and nothing else:
//!
//! - [`Entry`] and [`EntryData`]: what one entry holds, by kind. Keys and
//!   elements this Nvim has no field for are kept as the msgpack they
//!   arrived as ([`Extra`]), and an entry of an unknown kind is kept whole,
//!   so writing a file back loses nothing a newer Nvim put there.
//! - [`Source`]: entries read off a file ([`Input`]) or out of bytes, with
//!   the kinds the caller wants ([`ReadKinds`]) and why a read stopped
//!   ([`ReadStatus`], [`Error`]).
//! - [`Packer`] and [`pack_entry`]: an entry back onto the wire, byte for
//!   byte what every ShaDa file has been written as.
//!
//! What a file's entries *mean* — which register a name is, which buffer a
//! mark's file is, which of two entries wins a merge — is the editor's. Two
//! things cross the boundary: a global variable's value is the caller's
//! type ([`Value`]), since only the editor has Vimscript values; and an
//! [`Error`] is data, since the text of a message is translated where it
//! is shown.

mod entry;
mod error;
mod fields;
mod pack;
mod parse;
mod unpack;

#[cfg(test)]
mod tests;

pub use entry::{
    BufferListItem, DEFAULT_POS, DEFAULT_SEARCH_PATTERN, Entry, EntryData, Extra, FileMark,
    GlobalVar, HistoryItem, ReadKinds, Register, Timestamp, UnknownItem, WANT_ALWAYS, WANT_UNKNOWN,
    WriteStatus, kind, low_byte, want,
};
pub use error::{EntryFault, Error, Keyed, ReadStatus};
pub use fields::SearchPattern;
pub use pack::{Packer, pack_entry};
pub use unpack::{Input, NoFile, Source};

use core::ffi::CStr;
use msgpack::Stop;

/// The history a search line belongs to: the one kind of history entry
/// that carries a separator.
pub const SEARCH_HISTORY: u8 = 1;

/// The tag a variable entry carries after a Blob's bytes, which are
/// otherwise a String's.
pub const BLOB_TAG: i64 = 10;

/// The motion byte of a charwise register: the one a register entry that
/// names none is.
pub const MOTION_CHARWISE: u8 = 0;

/// A variable's value has no msgpack encoding, and the user has been told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unwritable;

/// A global variable's value, which only the caller can make or encode.
pub trait Value: Sized {
    /// One msgpack value off the front of `bytes`, which is advanced past
    /// what was read.
    ///
    /// # Errors
    /// When the bytes are not a value this type has a form for.
    fn unpack(bytes: &mut &[u8]) -> Result<Self, Stop>;

    /// The value a string or binary of `bytes` is: a Blob when the entry
    /// was tagged as one (`is_blob`), and otherwise what the caller makes
    /// of a string.
    fn from_string(bytes: &[u8], is_blob: bool) -> Self;

    /// Whether the value is written as binary with the Blob tag after it.
    fn is_blob(&self) -> bool;

    /// The value as msgpack.
    ///
    /// # Errors
    /// When the value has no encoding — which the implementation has by
    /// then told the user, naming the variable `name`.
    fn pack(&self, name: &CStr) -> Result<Vec<u8>, Unwritable>;
}
