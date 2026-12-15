//! The swap file's name, and opening it.
//!
//! Everything here is about the *file* a memfile is backed by rather than
//! the blocks in it: the name it was given and the full one, the `open`
//! that [`MemFile::open`] and a rename go through, and letting go of it.

#![forbid(unsafe_code)]

use super::{MemFile, Report};
use core::ffi::CStr;
use std::ffi::{CString, OsStr};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::OpenOptionsExt as _;

/// A swap file's name: as it was given, and as a full path.
///
/// The full one is the owner's to work out (what a relative name is
/// relative to is not a memfile's business); it is kept so that
/// [`MemFile::make_name_full`] can switch to it before the current
/// directory changes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SwapName {
    /// The name as given, which is the one the file is opened under.
    pub given: CString,
    /// The same file, as a full path.
    pub full: CString,
}

/// How a swap file is opened.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    /// An existing file, to read: recovery.
    ReadOnly,
    /// A new file, to read and write. One that already exists is refused.
    Create,
}

/// Why a swap file was not opened.
#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    /// A file being created was already there, as a file or as a symlink:
    /// most likely an attack (E300).
    #[error("swap file already exists (symlink attack?)")]
    AlreadyExists,
    /// The open itself failed.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// `S_IREAD | S_IWRITE`: the mode a swap file is created with.
const SWAPFILE_MODE: u32 = 0o400 | 0o200;

/// Open `name` the way `access` says, never through a symlink. The file is
/// close-on-exec, as every file std opens is.
pub(super) fn open(name: &CStr, access: Access) -> io::Result<File> {
    let mut options = OpenOptions::new();
    match access {
        Access::ReadOnly => options.read(true),
        Access::Create => options.read(true).write(true).create_new(true),
    };
    options
        .custom_flags(libc::O_NOFOLLOW)
        .mode(SWAPFILE_MODE)
        .open(OsStr::from_bytes(name.to_bytes()))
}

impl<R: Report> MemFile<R> {
    /// The swap file's name as it was given, or `None` when the memfile is
    /// memory only.
    pub fn fname(&self) -> Option<&CStr> {
        self.fname.as_deref()
    }

    /// Release the swap file's names.
    pub fn free_fnames(&mut self) {
        self.fname = None;
        self.ffname = None;
    }

    /// Name the swap file: when creating it, and after renaming it.
    pub fn set_fnames(&mut self, name: SwapName) {
        self.fname = Some(name.given);
        self.ffname = Some(name.full);
    }

    /// Make the swap file's name absolute — before a change of directory
    /// makes the relative one mean something else.
    pub fn make_name_full(&mut self) {
        if self.fname.is_some() && self.ffname.is_some() {
            self.fname = self.ffname.take();
        }
    }

    /// Whether any block still owes the file a number.
    pub fn need_trans(&self) -> bool {
        self.fname.is_some() && self.neg_count > 0
    }

    /// Open the swap file as `name`. On failure the memfile stays memory
    /// only and keeps no name.
    pub(super) fn do_open(&mut self, name: SwapName, access: Access) -> Result<(), OpenError> {
        self.set_fnames(name);
        let name = self.fname.as_deref().expect("just named");

        // A swap file being created really should not exist yet. If it does
        // and it is a symlink, this is most likely an attack.
        let opened = if access == Access::Create
            && std::fs::symlink_metadata(OsStr::from_bytes(name.to_bytes())).is_ok()
        {
            Err(OpenError::AlreadyExists)
        } else {
            self.access = access;
            open(name, access).map_err(OpenError::Io)
        };

        match opened {
            Ok(file) => {
                self.file = Some(file);
                Ok(())
            }
            Err(error) => {
                self.file = None;
                self.free_fnames();
                Err(error)
            }
        }
    }

    /// Close the swap file and forget it, keeping the blocks: what renaming
    /// the swap file does first. How the close went does not matter.
    pub fn close_file(&mut self) {
        self.file = None;
    }

    /// Reopen the swap file read-write under the name it has, after a
    /// rename (or a failed one). Whether it is open now.
    pub fn reopen(&mut self) -> bool {
        self.file = self.fname.as_deref().and_then(|name| {
            OpenOptions::new()
                .read(true)
                .write(true)
                .open(OsStr::from_bytes(name.to_bytes()))
                .ok()
        });
        self.file.is_some()
    }
}
