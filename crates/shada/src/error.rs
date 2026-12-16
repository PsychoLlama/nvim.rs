//! What reading a ShaDa file refuses.
//!
//! Each carries the position, the count or the system's reason its message
//! speaks of, and displays as that message in the user's language. The
//! texts are upstream's, byte for byte.

#![forbid(unsafe_code)]

use core::ffi::CStr;
use std::ffi::CString;

use i18n::{gettext, tr};
use logmsg::arg::{msg_cstr, msg_cstr_opt};

/// Why a ShaDa file, or one entry in it, could not be read.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// A read failed, with the input's reason.
    #[error(
        "{}",
        tr!("E886: System error while reading ShaDa file: {}", msg_cstr(.0))
    )]
    Read(&'static CStr),
    /// The file ended inside an entry that said it was this long.
    #[error(
        "{}",
        tr!(
            "E576: Error while reading ShaDa file: last entry specified that it occupies {} bytes, but file ended earlier",
            .0
        )
    )]
    ReadShort(u64),
    /// Skipping an entry failed, with the input's reason.
    #[error(
        "{}",
        tr!("E886: System error while skipping in ShaDa file: {}", msg_cstr(.0))
    )]
    Skip(&'static CStr),
    /// Skipping an entry stepped over fewer bytes than asked, with no
    /// error.
    #[error(
        "{}",
        tr!(
            "E886: System error while skipping in ShaDa file: {}",
            msg_cstr(gettext(c"too few bytes read"))
        )
    )]
    SkipShort,
    /// The file ended inside an entry of this length that was being
    /// skipped.
    #[error(
        "{}",
        tr!(
            "E576: Reading ShaDa file: last entry specified that it occupies {} bytes, but file ended earlier",
            .0
        )
    )]
    SkipEnded(u64),
    /// Reading one of an entry's header integers failed, with the input's
    /// reason.
    #[error(
        "{}",
        tr!(
            "E886: System error while reading integer from ShaDa file: {}",
            msg_cstr(.0)
        )
    )]
    ReadInteger(&'static CStr),
    /// The file ended at this position, where an entry's header integer
    /// belonged.
    #[error(
        "{}",
        tr!(
            "E576: Error while reading ShaDa file: expected positive integer at position {}, but got nothing",
            .0
        )
    )]
    NoInteger(u64),
    /// An entry's header integer, at this position, is not a positive
    /// integer.
    #[error(
        "{}",
        tr!("E576: Error while reading ShaDa file: expected positive integer at position {}", .0)
    )]
    NotInteger(u64),
    /// The entry at this position says it is longer than anything can be.
    #[error(
        "{}",
        tr!(
            "E576: Error while reading ShaDa file: there is an item at position {} that is stated to be too long",
            .0
        )
    )]
    TooLong(u64),
    /// The entry at this position is of the internal "missing" kind.
    #[error(
        "{}",
        tr!(
            "E576: Error while reading ShaDa file: there is an item at position {} that must not be there: Missing items are for internal uses only",
            .0
        )
    )]
    MissingKind(u64),
    /// The payload at this position read whole with bytes left over.
    #[error(
        "{}",
        tr!("E576: Failed to parse ShaDa file: extra bytes in msgpack string at position {}", .0)
    )]
    ExtraBytes(u64),
    /// The payload at this position ran out part way through.
    #[error(
        "{}",
        tr!("E576: Failed to parse ShaDa file: incomplete msgpack string at position {}", .0)
    )]
    Incomplete(u64),
    /// The payload at this position is not msgpack.
    #[error(
        "{}",
        tr!("E576: Failed to parse ShaDa file due to a msgpack parser error at position {}", .0)
    )]
    NotMsgpack(u64),
    /// The entry at this position says something it cannot.
    #[error("{}", render_fault(*.0, *.1))]
    Entry(EntryFault, u64),
    /// The map of the entry at this position did not read: the entry, the
    /// position, and the map reader's reason (`None` when a value under an
    /// unknown key was not msgpack at all).
    #[error("{}", render_keyed(&.0))]
    Keyed(Box<(Keyed, u64, Option<CString>)>),
}

// Three words, so a `Result` carrying one is no wider than it has to be.
const _: () = assert!(size_of::<Error>() <= 24);

/// The `E575` for an entry at `pos` that says something it cannot.
fn render_fault(fault: EntryFault, pos: u64) -> String {
    match fault {
        EntryFault::ItemExtraBytes => tr!(
            "E575: Error while reading ShaDa file: item entry at position {} additional bytes",
            pos
        ),
        EntryFault::PatternWithoutPattern => tr!(
            "E575: Error while reading ShaDa file: search pattern entry at position {} has no pattern",
            pos
        ),
        EntryFault::MarkWithN => tr!(
            "E575: Error while reading ShaDa file: mark entry at position {} has n key which is only valid for local and global mark entries",
            pos
        ),
        EntryFault::MarkWithoutFile => tr!(
            "E575: Error while reading ShaDa file: mark entry at position {} is missing file name",
            pos
        ),
        EntryFault::MarkLine => tr!(
            "E575: Error while reading ShaDa file: mark entry at position {} has invalid line number",
            pos
        ),
        EntryFault::MarkColumn => tr!(
            "E575: Error while reading ShaDa file: mark entry at position {} has invalid column number",
            pos
        ),
        EntryFault::RegisterWithoutContents => tr!(
            "E575: Error while reading ShaDa file: register entry at position {} has rc key with missing or empty array",
            pos
        ),
        EntryFault::HistoryNotArray => tr!(
            "E575: Error while reading ShaDa file: history entry at position {} is not an array with enough elements",
            pos
        ),
        EntryFault::HistoryType => tr!(
            "E575: Error while reading ShaDa file: history entry at position {} has wrong history type type",
            pos
        ),
        EntryFault::HistoryString => tr!(
            "E575: Error while reading ShaDa file: history entry at position {} has wrong history string type",
            pos
        ),
        EntryFault::HistoryNul => tr!(
            "E575: Error while reading ShaDa file: history entry at position {} contains string with zero byte inside",
            pos
        ),
        EntryFault::SearchHistoryWithoutSeparator => tr!(
            "E575: Error while reading ShaDa file: search history entry at position {} does not have separator character",
            pos
        ),
        EntryFault::SearchHistorySeparatorType => tr!(
            "E575: Error while reading ShaDa file: search history entry at position {} has wrong history separator type",
            pos
        ),
        EntryFault::VariableNotArray => tr!(
            "E575: Error while reading ShaDa file: variable entry at position {} is not an array with enough elements",
            pos
        ),
        EntryFault::VariableNameType => tr!(
            "E575: Error while reading ShaDa file: variable entry at position {} has wrong variable name type",
            pos
        ),
        EntryFault::VariableType => tr!(
            "E575: Error while reading ShaDa file: variable entry at position {} has wrong variable type",
            pos
        ),
        EntryFault::VariableValue => tr!(
            "E575: Error while reading ShaDa file: variable entry at position {} has value that cannot be converted to the Vimscript value",
            pos
        ),
        EntryFault::SubNotArray => tr!(
            "E575: Error while reading ShaDa file: sub string entry at position {} is not an array with enough elements",
            pos
        ),
        EntryFault::SubType => tr!(
            "E575: Error while reading ShaDa file: sub string entry at position {} has wrong sub string type",
            pos
        ),
        EntryFault::BufferListNotArray => tr!(
            "E575: Error while reading ShaDa file: buffer list entry at position {} is not an array",
            pos
        ),
        EntryFault::BufferListLine => tr!(
            "E575: Error while reading ShaDa file: buffer list at position {} contains entry with invalid line number",
            pos
        ),
        EntryFault::BufferListColumn => tr!(
            "E575: Error while reading ShaDa file: buffer list at position {} contains entry with invalid column number",
            pos
        ),
        EntryFault::BufferListWithoutFile => tr!(
            "E575: Error while reading ShaDa file: buffer list at position {} contains entry that does not have a file name",
            pos
        ),
    }
}

/// The `E575` for a keyset that did not read: `[NULL]` when the reader gave
/// no reason.
fn render_keyed(failure: &(Keyed, u64, Option<CString>)) -> String {
    let (keyed, pos, why) = failure;
    let why = msg_cstr_opt(why.as_deref());
    match keyed {
        Keyed::SearchPattern => tr!(
            "E575: Error while reading ShaDa file: search pattern entry at position {} {}",
            pos,
            why
        ),
        Keyed::Mark => tr!(
            "E575: Error while reading ShaDa file: mark entry at position {} {}",
            pos,
            why
        ),
        Keyed::Register => tr!(
            "E575: Error while reading ShaDa file: register entry at position {} {}",
            pos,
            why
        ),
        Keyed::BufferList => tr!(
            "E575: Error while reading ShaDa file: buffer list at position {} contains entry that {}",
            pos,
            why
        ),
    }
}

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

impl ReadStatus {
    /// What there is to say about it: nothing at the end of the file, nor
    /// for a value msgpack could not step over.
    pub fn reason(&self) -> Option<&Error> {
        match self {
            Self::Finished => None,
            Self::ReadError(why) | Self::NotShada(why) => Some(why),
            Self::Malformed(why) => why.as_ref(),
        }
    }
}
