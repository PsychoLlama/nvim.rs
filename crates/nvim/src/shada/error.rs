//! What opening and replacing a ShaDa file refuse.
//!
//! The file layer answers a [`ShadaError`], and the entry reader a
//! [`ReadStatus`] whose text is the format's own; the read loop, the merge
//! loop and the two entry points (`shada_read_file`, `shada_write_file`)
//! report them, once, where they decide what happens next — skip the entry,
//! stop reading, or carry on writing.
//! The texts are upstream's, byte for byte.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int};

use super::ReadStatus;
use crate::memory::ThinCString;
use crate::message_fmt::{emsg_text, msg_cstr};
use crate::os::fs::os_strerror;
use i18n::tr;

/// Why a ShaDa file could not be read or written.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ShadaError {
    /// ShaDa is off (`-i NONE`, `--clean`): nothing to read or write, and
    /// nothing to say.
    #[error("ShaDa is off")]
    Off,
    /// Refused without a word, as upstream does: no temporary name could
    /// be made from the file's.
    #[error("refused without a message")]
    Quiet,
    /// Closing a file failed, with libuv's code.
    #[error(
        "{}",
        tr!("E886: System error while closing ShaDa file: {}", msg_cstr(os_strerror(*.0)))
    )]
    Close(c_int),
    /// The file to read would not open.
    #[error(
        "{}",
        tr!(
            "E886: System error while opening ShaDa file {} for reading: {}",
            msg_cstr(.0.as_cstr()),
            msg_cstr(os_strerror(*.1))
        )
    )]
    OpenForReading(ThinCString, c_int),
    /// The old file, to merge before writing, would not open.
    #[error(
        "{}",
        tr!(
            "E886: System error while opening ShaDa file {} for reading to merge before writing it: {}",
            msg_cstr(.0.as_cstr()),
            msg_cstr(os_strerror(*.1))
        )
    )]
    OpenForMerging(ThinCString, c_int),
    /// The temporary file to write would not open.
    #[error(
        "{}",
        tr!(
            "E886: System error while opening temporary ShaDa file {} for writing: {}",
            msg_cstr(.0.as_cstr()),
            msg_cstr(os_strerror(*.1))
        )
    )]
    OpenTemp(ThinCString, c_int),
    /// Every temporary name, `.tmp.a` to `.tmp.z`, is taken.
    #[error(
        "{}",
        tr!("E138: All {}.tmp.X files exist, cannot write ShaDa file!", msg_cstr(.0.as_cstr()))
    )]
    AllTempsTaken(ThinCString),
    /// The temporary file was left behind: it, and the file it was for.
    #[error(
        "{}",
        tr!(
            "E136: Do not forget to remove {} or rename it manually to {}.",
            msg_cstr(.0[0].as_cstr()),
            msg_cstr(.0[1].as_cstr())
        )
    )]
    TempLeft(Box<[ThinCString; 2]>),
    /// The old file is not ShaDa, so the new one did not replace it.
    #[error(
        "{}",
        tr!(
            "E136: Did not rename {} because {} does not look like a ShaDa file",
            msg_cstr(.0[0].as_cstr()),
            msg_cstr(.0[1].as_cstr())
        )
    )]
    NotRenamedNotShada(Box<[ThinCString; 2]>),
    /// Writing went wrong, so the new file did not replace the old.
    #[error(
        "{}",
        tr!(
            "E136: Did not rename {} to {} because there were errors during writing it",
            msg_cstr(.0[0].as_cstr()),
            msg_cstr(.0[1].as_cstr())
        )
    )]
    NotRenamedErrors(Box<[ThinCString; 2]>),
    /// The old file may not be replaced by this process.
    #[error("{}", tr!("E137: ShaDa file is not writable: {}", msg_cstr(.0.as_cstr())))]
    NotWritable(ThinCString),
    /// Giving the new file the old one's owner failed, with libuv's code.
    #[error(
        "{}",
        tr!(
            "E136: Failed setting uid and gid for file {}: {}",
            msg_cstr(.0.as_cstr()),
            msg_cstr(os_strerror(*.1))
        )
    )]
    Chown(ThinCString, c_int),
    /// The rename over the old file failed.
    #[error(
        "{}",
        tr!(
            "E136: Can't rename ShaDa file from {} to {}!",
            msg_cstr(.0[0].as_cstr()),
            msg_cstr(.0[1].as_cstr())
        )
    )]
    Rename(Box<[ThinCString; 2]>),
}

// Two words, so a `Result` carrying one is no wider than it has to be.
#[cfg(not(randomized_layout))]
const _: () = assert!(size_of::<ShadaError>() <= 16);

impl ShadaError {
    /// Puts the message out, unless there is none.
    pub(crate) fn report(&self) {
        if !matches!(self, Self::Off | Self::Quiet) {
            emsg_text(self.to_string());
        }
    }

    /// The two names an `E136` speaks of.
    pub(crate) fn names(first: &CStr, second: &CStr) -> Box<[ThinCString; 2]> {
        Box::new([
            ThinCString::from_cstr(first),
            ThinCString::from_cstr(second),
        ])
    }
}

/// Puts out what there is to say about an entry that did not read.
pub(crate) fn report_status(status: &ReadStatus) {
    if let Some(why) = status.reason() {
        emsg_text(why.to_string());
    }
}
