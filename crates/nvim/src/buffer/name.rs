//! A buffer's name -- setting it, comparing it, and the alternate file.
//!
//! [`Buf::set_name`] gives a buffer its file name, which means resolving it to a
//! full path, computing the file id used to recognise the same file under
//! another name, and telling the alternate-file and argument lists about it.
//! [`otherfile`] and [`Buf::is_other_file`] are the comparison, [`setaltfname`]
//! and [`buflist_add`] maintain the `#` entry, and [`buflist_name_nr`] is the
//! `:buffers`-style lookup by number.
//!
//! Original: `src/nvim/buffer.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::types::Handle;
use core::ffi::{CStr, c_char, c_int};
use core::ptr;
use std::ffi::CString;

use super::*;
use crate::arglist::check_arg_idx;
use crate::drawscreen::status_redraw_all;
use crate::ex_docmd::cmdmod_has;
use crate::mark::fmarks_check_names;
use crate::memline::{ml_setname, ml_timestamp};
use crate::memory::XString;
use crate::message::E_NOALT;
use crate::message::emsg;
use crate::os::cshim::gettext;
use crate::os::fs::FileID;
use crate::os::fs::{dir_exists, file_id};
use crate::path::{
    after_pathsep, concat_fnames, fix_fname, past_head_index, path_fnamecmp, tail_with_sep_index,
};
use crate::types::{CmdModFlags, Failed, LineNr};
use crate::winlayer::{Buf, Win, tab_windows};

fn current_win() -> Win {
    Win::current()
}

// ---------------------------------------------------------------------------
// Looking a name up

/// The buffer `fnum` names, when it has a name, and the line remembered for
/// it.
pub fn buflist_name_nr(fnum: Option<Handle>) -> Option<(Buf, LineNr)> {
    let buf = find_buf(fnum)?;
    if buf.read().name.is_unnamed() {
        return None;
    }
    Some((buf, buflist_findlnum(buf)))
}

// ---------------------------------------------------------------------------
// Setting one

impl Buf {
    /// The buffer's full file name, copied; `None` for an unnamed buffer.
    pub fn full_name(self) -> Option<CString> {
        self.read().name.full().map(CStr::to_owned)
    }

    /// Give `self` the file name `ffname_arg` (short form `sfname_arg`).
    ///
    /// Fails, with `message`, when another *loaded* buffer already has the name;
    /// an unloaded one is wiped to make room.
    ///
    /// `None` for either name is upstream's NULL: no name at all, which is not
    /// the same as the empty one.
    pub fn set_name(
        self,
        ffname_arg: Option<&CStr>,
        sfname_arg: Option<&CStr>,
        message: bool,
    ) -> Result<(), Failed> {
        let b = self;
        let mut file_id = None;

        match fname_expand(ffname_arg.filter(|name| !name.is_empty()), sfname_arg) {
            None => {
                // Removing the name. Upstream's three lines here are the
                // `b_sfname != b_ffname` dance; the name owns its blocks now.
                b.edit().name.clear();
            }
            Some((ffname, sfname)) => {
                // If the file name is already used in another buffer:
                // - if the buffer is loaded, fail
                // - if the buffer is not loaded, delete it from the list
                file_id = crate::os::fs::file_id(ffname.as_cstr());
                let obuf = if b.b_flags().has(BufFlags::DUMMY) {
                    None
                } else {
                    buflist_findname_file_id(ffname.as_cstr(), file_id.as_ref())
                };
                if let Some(o) = obuf.filter(|&o| o != self) {
                    // During startup a window may use a buffer that is not
                    // loaded yet.
                    let in_use = tab_windows().any(|win| win.w_buffer() == o);
                    if o.ml().ml_mfp.is_some() || in_use {
                        // It is loaded or used in a window: fail.
                        if message {
                            emsg(gettext(c"E95: Buffer with this name already exists"));
                        }
                        return Err(Failed);
                    }
                    // Delete it from the list: a live, unloaded buffer shown in
                    // no window. The buffer being renamed is locked meanwhile,
                    // so a `BufWipeout` autocommand cannot wipe it too.
                    self.set_b_locked(self.b_locked() + 1);
                    close_buffer(None, o, DOBUF_WIPE, false, false, false);
                    self.set_b_locked(self.b_locked() - 1);
                }
                b.edit().name.set(ffname, Some(sfname));
            }
        }
        b.set_file_id_valid(file_id.is_some());
        if let Some(file_id) = file_id {
            b.edit().file_id = file_id;
        }

        buf_name_changed(self);
        Ok(())
    }

    /// Whether `ffname` (a full path) names a different file from `buffer`'s.
    ///
    /// `file_id` is the caller's already-computed file id for `ffname` (itself
    /// `None` when the file does not exist), or `None` to have it looked up here.
    pub(crate) fn is_other_file(self, ffname: &CStr, file_id: Option<Option<&FileID>>) -> bool {
        let held = self.read();
        let Some(full) = held.name.full().filter(|_| !ffname.is_empty()) else {
            return true;
        };
        if path_fnamecmp(ffname.to_bytes(), full.to_bytes()) == 0 {
            return false;
        }
        drop(held);

        let own;
        let file_id = match file_id {
            Some(known) => known,
            None => {
                own = crate::os::fs::file_id(ffname);
                own.as_ref()
            }
        };
        let Some(file_id) = file_id else {
            return true;
        };

        if self.file_id_valid() && self.read().file_id == *file_id {
            buf_set_file_id(self);
            if self.file_id_valid() && self.read().file_id == *file_id {
                return false;
            }
        }
        true
    }
}

/// A crude way of changing a buffer's name; use with care. The name is
/// relative to the current directory: it becomes the short name, and its
/// expansion the full one.
pub(crate) fn buf_set_name(fnum: c_int, name: &CStr) {
    let Some(b) = find_buf(Handle::from_number(fnum)) else {
        return;
    };
    if let Some((ffname, sfname)) = fname_expand(Some(name), None) {
        b.edit().name.set(ffname, Some(sfname));
    }
}

/// What has to happen once a buffer's name has changed.
pub fn buf_name_changed(b: Buf) {
    if b.ml().ml_mfp.is_some() {
        // The swap file's name follows the buffer's.
        ml_setname(b);
    }
    let cur = current_win();
    if cur.w_buffer() == b {
        // Check the file name against the argument list.
        // SAFETY: a live window.
        check_arg_idx(cur);
    }
    maketitle();
    status_redraw_all();
    fmarks_check_names(b);
    ml_timestamp(b);
}

// ---------------------------------------------------------------------------
// The alternate file

/// Set the alternate file name for the current window.
///
/// `None` for either name is upstream's NULL.
pub fn setaltfname(ffname: Option<&CStr>, sfname: Option<&CStr>, lnum: LineNr) -> Option<Buf> {
    // Create a buffer; 'buflisted' is not set if it is a new one.
    let buf = buflist_new(ffname, sfname, lnum, 0);
    if let Some(buf) = buf
        && !cmdmod_has(CmdModFlags::KEEPALT)
    {
        current_win().set_w_alt_fnum(Some(buf.handle()));
    }
    buf
}

/// The alternate file's name (the buffer's own storage, so read before
/// anything runs), null when there is none.
pub fn getaltfname(errmsg: bool) -> *mut c_char {
    match buflist_name_nr(None) {
        Some((alt, _)) => alt.read().name.shown_ptr(),
        None => {
            if errmsg {
                emsg(gettext(E_NOALT));
            }
            ptr::null_mut()
        }
    }
}

/// Record the alternate cursor position for the current buffer in `win`,
/// saving its window-local options too.
pub fn buflist_altfpos(win: Win) {
    let (lnum, col) = (win.cursor().lnum(), win.cursor().col());
    buflist_setfpos(Buf::current(), Some(win), lnum, col, true);
}

// ---------------------------------------------------------------------------
// Is this the same file?

/// Whether `ffname` (a full path) names a different file from the current
/// buffer's. The name is only read.
pub fn otherfile(ffname: &CStr) -> bool {
    Buf::current().is_other_file(ffname, None)
}

/// Record the file id of `buffer`'s file, for recognising it under another name.
pub fn buf_set_file_id(b: Buf) {
    let found = b.read().name.shown().and_then(file_id);
    b.set_file_id_valid(found.is_some());
    if let Some(found) = found {
        b.edit().file_id = found;
    }
}

/// The full form of `ffname` and the short form a buffer keeps beside it:
/// `sfname`, or `ffname` as given when there is no short name. `None` when
/// no name was given at all.
///
/// The full name of a directory ends in a path separator. When `sfname`
/// already ends in one, its last component is not resolved, so a symbolic
/// link's path is kept.
pub fn fname_expand(ffname: Option<&CStr>, sfname: Option<&CStr>) -> Option<(XString, XString)> {
    // No file name given, nothing to do.
    let ffname = ffname?;
    // No short file name given, use ffname.
    let sfname = XString::from_cstr(sfname.unwrap_or(ffname));
    let mut full = fix_fname(ffname);
    if dir_exists(full.as_cstr()) {
        // `fix_fname("link/")` resolves to the link's target, so the name is
        // expanded again without its trailing separator: if `link` is a
        // symbolic link to the directory `target`, `:edit link/` gives
        // `.../link/`, not `.../target/`.
        let name = sfname.as_cstr().to_bytes();
        let end = if after_pathsep(name, name.len()) && name.len() > past_head_index(name) {
            tail_with_sep_index(name)
        } else {
            name.len()
        };
        let unresolved = CString::new(&name[..end]).expect("a C string's prefix holds no NUL");
        full = fix_fname(&unresolved);
        full = concat_fnames(full.as_cstr().to_bytes(), b"", true);
    }
    Some((full, sfname))
}
