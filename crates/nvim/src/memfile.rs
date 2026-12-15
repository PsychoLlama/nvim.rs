//! The editor's side of the memfile: the swap file's page allocator is the
//! `nvim-memfile` crate, and this is what it leaves to its owner.
//!
//! That is the words for its failures ([`SwapMessages`]), a swap file's
//! full name ([`swap_name`]), and the three things done to the file itself
//! that say something or ask something of the editor -- the sync, which
//! polls for a key or an interrupt between blocks and flushes
//! ([`sync_swap`]); the close, which can fail with a message and deletes the
//! file ([`close_memfile`]); and running out of memory, which walks every
//! buffer ([`mf_release_all`]).

#![forbid(unsafe_code)]

use crate::global_cell::GlobalCell;
use crate::input::state::GOT_INT;
use crate::memline::ml_open_file;
use crate::message::E_SWAPCLOSE;
use crate::message::{emsg, iemsg};
use crate::message_fmt::msg_cstr;
use crate::os::cshim::gettext;
use crate::os::fs::{close_file, fsync_file, last_errno_text, os_remove};
use crate::os::input::{os_breakcheck, os_char_avail};
use crate::path::full_name_save;
use crate::semsg;
use crate::types::LineNr;
use crate::winlayer::{Buf, buffers};
use core::ffi::CStr;
use std::ffi::CString;
use uv::uv_gid_t;

pub(crate) use ::memfile::{
    Access, BlockId, BlockNr, Dirty as MfDirty, MAX_PAGE_SIZE as MAX_SWAP_PAGE_SIZE,
    MIN_PAGE_SIZE as MIN_SWAP_PAGE_SIZE, MemPin, Scope, SwapFailed,
};
use ::memfile::{Failure, OpenError, Report, SwapName};

/// A buffer's memfile: its failures are the editor's messages.
pub(crate) type MemFile = ::memfile::MemFile<SwapMessages>;

/// Whether E297 has been said since a write last succeeded or the user last
/// hit a key: a full disk fails every sync, and once is enough.
pub(crate) static DID_SWAPWRITE_MSG: GlobalCell<bool> = GlobalCell::new(false);

/// A memfile's failures as upstream's messages.
#[derive(Clone, Copy, Debug)]
pub struct SwapMessages;

impl Report for SwapMessages {
    fn failed(&self, failure: Failure) {
        match failure {
            Failure::NotLocked => iemsg(gettext(c"E293: Block was not locked")),
            Failure::ReadSeek => perror_msg(c"E294: Seek error in swap file read"),
            Failure::Read => perror_msg(c"E295: Read error in swap file"),
            Failure::WriteSeek => perror_msg(c"E296: Seek error in swap file write"),
            Failure::Write => {
                // Usually a full disk. The memfile keeps trying in case
                // space turns up; say so only once, until a write succeeds
                // or the user hits a key.
                if !DID_SWAPWRITE_MSG.get() {
                    emsg(gettext(c"E297: Write error in swap file"));
                }
                DID_SWAPWRITE_MSG.set(true);
            }
        }
    }

    fn wrote(&self) {
        DID_SWAPWRITE_MSG.set(false);
    }
}

/// `PERROR`: an error message with the failing call's `strerror(errno)`
/// after it. The memfile reports a failure where it happens, so `errno` is
/// still that call's.
fn perror_msg(message: &'static CStr) {
    let why = last_errno_text();
    semsg!("{}: {}", msg_cstr(gettext(message)), msg_cstr(&why));
}

/// `fname` as a swap file's name: as given, and as the full path it means
/// now.
pub(crate) fn swap_name(fname: CString) -> SwapName {
    let full = full_name_save(&fname, false).as_cstr().to_owned();
    SwapName { given: fname, full }
}

/// Say why a swap file was not opened, when upstream does: a file being
/// created that is already there. Any other failure is silent.
fn opened<T>(opened: Result<T, OpenError>) -> Result<T, SwapFailed> {
    opened.map_err(|error| {
        if matches!(error, OpenError::AlreadyExists) {
            emsg(gettext(c"E300: Swap file already exists (symlink attack?)"));
        }
        SwapFailed
    })
}

/// Open the existing swap file `fname` to recover from, as upstream's
/// `mf_open` with `O_RDONLY`: `None` when it cannot be opened.
pub(crate) fn open_memfile(fname: CString) -> Option<Box<MemFile>> {
    opened(MemFile::open(
        swap_name(fname),
        Access::ReadOnly,
        SwapMessages,
    ))
    .ok()
}

/// Give the memory-only `memfile` a swap file, as `'updatecount'` going
/// from zero to non-zero does.
pub(crate) fn open_swap_file(memfile: &mut MemFile, fname: CString) -> Result<(), SwapFailed> {
    opened(memfile.open_file(swap_name(fname)))
}

/// Write out `memfile`'s dirty blocks ([`MemFile::sync`]).
///
/// With `stop_on_key` it stops as soon as a character is typed (but writes
/// at least one block); without, a CTRL-C typed *while* writing stops it,
/// not one typed earlier. `flush` pushes the file to the platter
/// afterwards, so it survives a crash.
pub(crate) fn sync_swap(
    memfile: &mut MemFile,
    scope: Scope,
    flush: bool,
    stop_on_key: bool,
) -> Result<(), SwapFailed> {
    if !memfile.has_file() {
        return memfile.sync(scope, || false);
    }

    let got_int_save = GOT_INT.get();
    GOT_INT.set(false);
    let mut status = memfile.sync(scope, || {
        if stop_on_key {
            if os_char_avail() {
                return true;
            }
        } else if !eventloop::is_recursing() {
            // May be reached on OOM inside a libuv callback, where the
            // event loop must not be re-entered.
            os_breakcheck();
        }
        GOT_INT.get()
    });

    if flush && memfile.file().is_some_and(|file| fsync_file(file).is_err()) {
        status = Err(SwapFailed);
    }

    GOT_INT.set(GOT_INT.get() || got_int_save);
    status
}

/// Close the memfile, releasing every block, and delete the swap file if
/// `del_file`.
pub(crate) fn close_memfile(memfile: Box<MemFile>, del_file: bool) {
    let (file, fname) = memfile.into_parts();
    if let Some(file) = file
        && close_file(file).is_err()
    {
        emsg(gettext(E_SWAPCLOSE));
    }
    if del_file && let Some(fname) = fname {
        os_remove(&fname);
    }
}

/// A copy of `buffer`'s swap file name, or `None` when it has none.
pub(crate) fn buf_swap_name(buffer: Buf) -> Option<CString> {
    buffer.ml().ml_mfp.as_ref()?.fname().map(CStr::to_owned)
}

impl Buf {
    /// Whether the buffer has a memfile with a swap file name. Allocates
    /// nothing, so the out-of-memory exit may ask.
    pub(crate) fn has_swap_file(self) -> bool {
        self.ml()
            .ml_mfp
            .as_ref()
            .is_some_and(|memfile| memfile.fname().is_some())
    }

    /// Make the swap file's name absolute, if the buffer has one: before a
    /// `:cd` makes the relative one mean something else.
    pub(crate) fn make_swap_name_full(self) {
        if let Some(memfile) = self.ml().ml_mfp.as_deref_mut() {
            memfile.make_name_full();
        }
    }

    /// The memfile's dirty state, `None` when the buffer has no memfile.
    pub(crate) fn memfile_dirty(self) -> Option<MfDirty> {
        self.ml().ml_mfp.as_ref().map(|memfile| memfile.dirty())
    }

    /// Set the memfile's dirty state, when the buffer has a memfile.
    pub(crate) fn set_memfile_dirty(self, state: MfDirty) {
        if let Some(memfile) = self.ml().ml_mfp.as_deref_mut() {
            memfile.set_dirty(state);
        }
    }

    /// Whether the buffer has no swap file open: no memfile, or one with no
    /// file.
    pub(crate) fn swap_file_closed(self) -> bool {
        self.ml()
            .ml_mfp
            .as_ref()
            .is_none_or(|memfile| !memfile.has_file())
    }

    /// Give the buffer's swap file the group `gid`. False when there is no
    /// memfile, or when the change was refused for want of permission.
    ///
    /// Upstream compares `os_fchown`'s libuv code against -1, which is
    /// `UV_EPERM`, so `EPERM` is the one failure it sees: any other (`EBADF`
    /// for a memfile with no file open included) reads as success, and still
    /// does.
    pub(crate) fn set_swap_file_group(self, gid: uv_gid_t) -> bool {
        let held = self.ml();
        let Some(memfile) = held.ml_mfp.as_ref() else {
            return false;
        };
        let Some(file) = memfile.file() else {
            return true;
        };
        let out = std::os::unix::fs::fchown(file, None, Some(gid)).map_or_else(
            |error| error.raw_os_error() != Some(::libc::EPERM),
            |()| true,
        );
        drop(held);
        out
    }

    /// The name of the buffer's swap file, if it has a memfile with one.
    pub(crate) fn swap_file_name(self) -> Option<CString> {
        buf_swap_name(self)
    }
}

/// Close and delete the swap file of `buffer`, keeping the memory file. Used
/// when `'swapfile'` is reset.
///
/// `getlines` first pulls every line into memory — clumsy, but the blocks
/// still in the file are about to become unreachable.
pub(crate) fn mf_close_file(buffer: Buf, getlines: bool) {
    if buffer
        .ml()
        .ml_mfp
        .as_ref()
        .is_none_or(|memfile| !memfile.has_file())
    {
        return;
    }

    if getlines {
        // Read every line once, which pulls each block into memory before
        // the file under them goes.
        let mut lines = buffer.lines();
        for lnum in 1..=lines.count().get() {
            lines.line(LineNr::new(lnum));
        }
    }

    let mut held = buffer.ml();
    let Some(memfile) = held.ml_mfp.as_deref_mut() else {
        return;
    };
    if let Some(file) = memfile.take_file()
        && close_file(file).is_err()
    {
        emsg(gettext(E_SWAPCLOSE));
    }

    if let Some(fname) = memfile.fname() {
        os_remove(fname);
        memfile.free_fnames();
    }
    drop(held);
}

/// Drop as many cached blocks as possible, for when memory has run out.
/// Answers whether anything was released.
pub(crate) fn mf_release_all() -> bool {
    let mut released = false;
    for buf in buffers() {
        // A memline in use -- lent to the walk that is allocating, or a line
        // of it up the stack -- keeps its blocks, which either may point into.
        let Some(has_file) = buf
            .try_ml()
            .and_then(|walk| walk.ml_mfp.as_deref().map(MemFile::has_file))
        else {
            continue;
        };
        // Nothing can be released without somewhere to put it.
        if !has_file && buf.b_may_swap() {
            ml_open_file(buf);
        }
        released |= buf.try_ml().is_some_and(|mut walk| {
            walk.ml_mfp
                .as_deref_mut()
                .is_some_and(MemFile::release_unlocked)
        });
    }
    released
}
