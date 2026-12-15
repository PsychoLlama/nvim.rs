//! ShaDa: the file that carries registers, marks, histories, variables and
//! the buffer list from one Nvim session to the next.
//!
//! The format is the `shada` crate (`nvim-shada`): it reads entries off the
//! wire into a [`ShadaEntry`] and packs them back. The children here are
//! what the editor does with them, split by direction. `read` applies
//! entries to the editor. `collect` gathers the editor's state into entries,
//! `merge` decides between those and what the old file holds, and `write`
//! drives the pass. `file` is the file itself: where it lives, and the
//! temporary-then-rename dance a write does. `source` is the crate's reader
//! over the editor's file, and `error` the text of what it refuses.
//!
//! Every entry owns what it holds. One read from a file owns the strings it
//! was parsed into; one collected from the editor holds copies, so a merge
//! can drop, replace or move any entry without asking where it came from.

#![forbid(unsafe_code)]

use crate::cmdhist::HIST_COUNT;
use crate::mark::{JUMPLISTSIZE, NMARKS};
use crate::narrow::as_index;
use crate::registry::{IdMap, IdSet, id_map, id_set};
use crate::types::Buffer;
use crate::types::{Timestamp, TypVal};
use core::ffi::c_char;
use std::collections::VecDeque;

mod error;
pub(crate) use self::error::ShadaError;
mod file;
pub use self::file::*;
mod merge;
mod source;
pub(crate) use self::merge::marklist_insert;
mod collect;
pub use self::collect::{
    shada_encode_buflist, shada_encode_gvars, shada_encode_jumps, shada_encode_regs,
};
mod read;
pub use self::read::shada_read_string;
#[cfg(test)]
mod tests;
mod write;

pub use ::shada::{
    BufferListItem as ShadaBufferListItem, FileMark as ShadaFileMark,
    HistoryItem as ShadaHistoryItem, Register as ShadaRegister, UnknownItem as ShadaUnknownItem,
};
pub(crate) use ::shada::{
    DEFAULT_SEARCH_PATTERN, Extra as ShadaExtra, Packer, ReadKinds, WANT_ALWAYS, WANT_UNKNOWN,
    WriteStatus, kind, low_byte, pack_entry, want,
};

/// One ShaDa entry, a variable's value being the editor's.
pub type ShadaEntry = ::shada::Entry<TypVal>;
/// One entry's payload.
pub type ShadaEntryData = ::shada::EntryData<TypVal>;
/// One global variable.
pub type ShadaGlobalVar = ::shada::GlobalVar<TypVal>;

/// How reading one entry went, when it did not give an entry: with what to
/// say about it, which the loop reading entries reports.
#[derive(Debug)]
pub(crate) enum ReadStatus {
    /// The end of the file.
    Finished,
    /// The file could not be read.
    ReadError(ShadaError),
    /// The file is not ShaDa at all.
    NotShada(ShadaError),
    /// One entry was malformed; the rest may still be good. `None` for a
    /// value msgpack could not step over, which upstream drops silently.
    Malformed(Option<ShadaError>),
}

impl ReadStatus {
    /// Puts out what there is to say about it.
    pub(crate) fn report(&self) {
        match self {
            Self::Finished | Self::Malformed(None) => {}
            Self::ReadError(err) | Self::NotShada(err) | Self::Malformed(Some(err)) => err.report(),
        }
    }
}

impl From<::shada::ReadStatus> for ReadStatus {
    fn from(status: ::shada::ReadStatus) -> Self {
        match status {
            ::shada::ReadStatus::Finished => Self::Finished,
            ::shada::ReadStatus::ReadError(why) => Self::ReadError(why.into()),
            ::shada::ReadStatus::NotShada(why) => Self::NotShada(why.into()),
            ::shada::ReadStatus::Malformed(why) => Self::Malformed(why.map(ShadaError::from)),
        }
    }
}

/// What a read asked for, in the `flags` [`shada_read_everything`] builds.
pub(crate) mod read_flags {
    pub(crate) const INFO: u32 = 1;
    pub(crate) const MARKS: u32 = 2;
    pub(crate) const FORCE: u32 = 4;
    pub(crate) const OLDFILES: u32 = 8;
    pub(crate) const MISSING_ERROR: u32 = 16;
    /// Register timestamps are nanoseconds (a context's), not the seconds a
    /// ShaDa file keeps.
    pub(crate) const NANOS: u32 = 32;
    /// Skip the history merge (it costs the whole history per read).
    pub(crate) const NO_HISTORY: u32 = 64;
    /// Ignore `'shada'`: the flags alone decide what is read.
    pub(crate) const NO_OPT: u32 = 128;
}

/// Merging one history type: a ring of the newest entries, and the part of
/// Nvim's own history not yet folded in.
#[derive(Debug)]
pub(crate) struct HistoryMergerState {
    pub(crate) hmll: merge::HistoryRing,
    /// Nvim's own history (oldest first), taken when the merger started and
    /// drained as the file's entries interleave with it.
    pub(crate) pending: VecDeque<ShadaEntry>,
    pub(crate) history_type: u8,
}

/// Everything collected for one write, and what the merge decides between.
#[derive(Debug)]
pub(crate) struct WriteMergerState {
    pub(crate) hms: [Option<HistoryMergerState>; HIST_COUNT],
    pub(crate) global_marks: [ShadaEntry; 26],
    pub(crate) numbered_marks: [ShadaEntry; 10],
    pub(crate) registers: [ShadaEntry; 37],
    /// The jump list, oldest first; `jumps_size` of them are real.
    pub(crate) jumps: [ShadaEntry; as_index(JUMPLISTSIZE)],
    pub(crate) jumps_size: usize,
    pub(crate) search_pattern: ShadaEntry,
    pub(crate) sub_search_pattern: ShadaEntry,
    pub(crate) replacement: ShadaEntry,
    /// The names of the variables already written. Membership only.
    pub(crate) dumped_variables: IdSet<Box<[u8]>>,
    /// Where in `file_marks` each file's marks are, by file name.
    pub(crate) file_marks_index: IdMap<Box<[u8]>, usize>,
    /// One file's marks per entry, in the order the files were first seen.
    ///
    /// That order is the input permutation `qsort` is handed when the files
    /// are ordered by their newest mark, and `qsort` is unstable: it is what
    /// decides between files whose newest marks share a timestamp, and the
    /// `'N` cut takes the front of the result. khash was insertion-ordered;
    /// keeping this order is what keeps the port's input the array upstream
    /// sorts.
    pub(crate) file_marks: Vec<Box<FileMarks>>,
}

impl WriteMergerState {
    /// Nothing collected yet.
    pub(crate) fn new() -> Box<WriteMergerState> {
        Box::new(WriteMergerState {
            hms: [const { None }; HIST_COUNT],
            global_marks: [const { ShadaEntry::MISSING }; 26],
            numbered_marks: [const { ShadaEntry::MISSING }; 10],
            registers: [const { ShadaEntry::MISSING }; 37],
            jumps: [const { ShadaEntry::MISSING }; as_index(JUMPLISTSIZE)],
            jumps_size: 0,
            search_pattern: ShadaEntry::MISSING,
            sub_search_pattern: ShadaEntry::MISSING,
            replacement: ShadaEntry::MISSING,
            dumped_variables: id_set(),
            file_marks_index: id_map(),
            file_marks: Vec::new(),
        })
    }

    /// The slot one file's marks collect into, made on first use.
    pub(crate) fn file_marks_for(&mut self, fname: &[u8]) -> &mut FileMarks {
        let at = match self.file_marks_index.get(fname) {
            Some(&at) => at,
            None => {
                let at = self.file_marks.len();
                self.file_marks.push(FileMarks::new());
                self.file_marks_index.insert(fname.into(), at);
                at
            }
        };
        &mut self.file_marks[at]
    }
}

/// One file's marks, as the merge collects them.
#[derive(Debug)]
pub(crate) struct FileMarks {
    /// `a`-`z`, then `"`, `^` and `.`.
    pub(crate) marks: [ShadaEntry; 29],
    /// The change list, oldest first; `changes_size` of them are real.
    pub(crate) changes: [ShadaEntry; as_index(JUMPLISTSIZE)],
    pub(crate) changes_size: usize,
    /// Marks the old file had for this file under names this Nvim does not
    /// know, kept to be written back.
    pub(crate) additional_marks: Vec<ShadaEntry>,
    pub(crate) greatest_timestamp: Timestamp,
}

impl FileMarks {
    /// One file's marks before any have been collected.
    fn new() -> Box<FileMarks> {
        Box::new(FileMarks {
            marks: [const { ShadaEntry::MISSING }; 29],
            changes: [const { ShadaEntry::MISSING }; as_index(JUMPLISTSIZE)],
            changes_size: 0,
            additional_marks: Vec::new(),
            greatest_timestamp: 0,
        })
    }
}

/// The buffers a ShaDa write keeps no marks for: those on a removable
/// medium (`'shada'`'s `r` prefixes) and the scratch kinds. Membership only,
/// keyed by address, as the khash set it replaced was.
pub(crate) type RemovableBufs = IdSet<*const Buffer>;

/// Where a global mark's letter lives in `NAMEDFM`: `A`-`Z` first, then the
/// ten numbered marks. `None` for a name that is neither.
fn mark_global_index(name: c_char) -> Option<usize> {
    match name.cast_unsigned() {
        letter @ b'A'..=b'Z' => Some(usize::from(letter - b'A')),
        digit @ b'0'..=b'9' => Some(as_index(NMARKS) + usize::from(digit - b'0')),
        _ => None,
    }
}

/// Where a buffer-local mark's name lives in a buffer's mark array: `a`-`z`
/// first, then the three special ones. `None` for a name that is none of
/// them.
fn mark_local_index(name: c_char) -> Option<usize> {
    match name.cast_unsigned() {
        letter @ b'a'..=b'z' => Some(usize::from(letter - b'a')),
        b'"' => Some(as_index(NMARKS)),
        b'^' => Some(as_index(NMARKS) + 1),
        b'.' => Some(as_index(NMARKS) + 2),
        _ => None,
    }
}
