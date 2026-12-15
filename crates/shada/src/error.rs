//! What reading a ShaDa file refuses.
//!
//! Data only: the position, the count or the system's code a message
//! speaks of. The text is the caller's, which translates it.

#![forbid(unsafe_code)]

use core::ffi::c_int;
use std::ffi::CString;

/// Why a ShaDa file, or one entry in it, could not be read.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// A read failed, with the input's code.
    Read(c_int),
    /// The file ended inside an entry that said it was this long.
    ReadShort(u64),
    /// Skipping an entry failed, with the input's code.
    Skip(c_int),
    /// Skipping an entry stepped over fewer bytes than asked, with no
    /// error.
    SkipShort,
    /// The file ended inside an entry of this length that was being
    /// skipped.
    SkipEnded(u64),
    /// Reading one of an entry's header integers failed, with the input's
    /// code.
    ReadInteger(c_int),
    /// The file ended at this position, where an entry's header integer
    /// belonged.
    NoInteger(u64),
    /// An entry's header integer, at this position, is not a positive
    /// integer.
    NotInteger(u64),
    /// The entry at this position says it is longer than anything can be.
    TooLong(u64),
    /// The entry at this position is of the internal "missing" kind.
    MissingKind(u64),
    /// The payload at this position read whole with bytes left over.
    ExtraBytes(u64),
    /// The payload at this position ran out part way through.
    Incomplete(u64),
    /// The payload at this position is not msgpack.
    NotMsgpack(u64),
    /// The entry at this position says something it cannot.
    Entry(EntryFault, u64),
    /// The map of the entry at this position did not read: the entry, the
    /// position, and the map reader's reason (`None` when a value under an
    /// unknown key was not msgpack at all).
    Keyed(Box<(Keyed, u64, Option<CString>)>),
}

// Two words, so a `Result` carrying one is no wider than it has to be.
const _: () = assert!(size_of::<Error>() <= 16);

/// What one entry says that it cannot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryFault {
    ItemExtraBytes,
    PatternWithoutPattern,
    MarkWithN,
    MarkWithoutFile,
    MarkLine,
    MarkColumn,
    RegisterWithoutContents,
    HistoryNotArray,
    HistoryType,
    HistoryString,
    HistoryNul,
    SearchHistoryWithoutSeparator,
    SearchHistorySeparatorType,
    VariableNotArray,
    VariableNameType,
    VariableType,
    VariableValue,
    SubNotArray,
    SubType,
    BufferListNotArray,
    BufferListLine,
    BufferListColumn,
    BufferListWithoutFile,
}

/// The entries that are maps, for the faults that pass on what the map
/// reader said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keyed {
    SearchPattern,
    Mark,
    Register,
    BufferList,
}

/// How reading one entry went, when it did not give an entry.
#[derive(Debug, PartialEq, Eq)]
pub enum ReadStatus {
    /// The end of the file.
    Finished,
    /// The file could not be read.
    ReadError(Error),
    /// The file is not ShaDa at all.
    NotShada(Error),
    /// One entry was malformed; the rest may still be good. `None` for a
    /// value msgpack could not step over, which is dropped without a word.
    Malformed(Option<Error>),
}
