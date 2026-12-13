//! Noticing that a file changed underneath us.
//!
//! [`check_timestamps`] sweeps every buffer whenever Nvim regains focus or
//! returns to the main loop; [`buf_check_timestamp`] is the per-buffer test
//! that compares the file's mtime, size and mode against what was recorded
//! when it was read, asks the user (or `FileChangedShell`) what to do about
//! it, and [`buf_reload`] carries out a reload — moving the old lines into a
//! scratch buffer first, so that they can be put back if the re-read fails.

#![forbid(unsafe_code)]

use crate::buffer::BLN_DUMMY;
use crate::buffer::BufFlags;
use crate::cstr;
use crate::dialog::{Button, DialogKind};
use crate::guard::{Lock, Suppress};
use crate::input::typeahead;
use crate::mcursor::mc_buf_clear;
use crate::semsg;
use crate::undo::UNDO_HASH_SIZE;
use crate::window::check_lnums;
use crate::winlayer::graph::switch_buffer;
use crate::winlayer::{Buf, Win, first_buffer, tab_windows};
use core::ffi::c_int;
use std::ffi::CStr;

use super::*;
use crate::buffer::BufRef;
use crate::highlight_group::{HLF_E, HLF_W};
use crate::memline::LineError;
use crate::option::defs::ShmFlag;
use crate::types::{Failed, Vv};

/// Has a warning already been shown this sweep? Only one is worth reading.
static ALREADY_WARNED: GlobalCell<bool> = GlobalCell::new(false);

/// Set while `FileChangedShell` runs, so that `buf_check_timestamp` does not
/// re-enter itself from an autocommand.
static BUSY: GlobalCell<bool> = GlobalCell::new(false);

/// `gettext` on a literal.
macro_rules! translate {
    ($msg:literal $(,)?) => {
        crate::bufwrite::translate($msg)
    };
}

/// Why a buffer's file no longer matches what was read from it.
///
/// Upstream carries the name as a string and dispatches on its characters —
/// `reason[2] == 'n'` for "conflict", `reason[1] == 'h'` for "changed" — which
/// picks out exactly these five.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Reason {
    /// The file is gone.
    Deleted,
    /// It changed on disk, and the buffer was changed here too.
    Conflict,
    /// Its contents changed on disk.
    Changed,
    /// Only its mode changed.
    Mode,
    /// Only its timestamp changed.
    Time,
}

impl Reason {
    /// What `v:fcs_reason` is set to.
    fn name(self) -> &'static CStr {
        match self {
            Reason::Deleted => c"deleted",
            Reason::Conflict => c"conflict",
            Reason::Changed => c"changed",
            Reason::Mode => c"mode",
            Reason::Time => c"time",
        }
    }
}

/// Whether, and how, to re-read the file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Reload {
    No,
    /// Re-read the text, keeping the buffer's options.
    Text,
    /// Re-read the file as if it were being edited afresh, so that
    /// `'fileformat'`, `'fileencoding'` and `'filetype'` are detected again.
    Detect,
}

/// What `FileChangedShell` decided.
#[derive(Debug)]
enum Fcs {
    /// Nothing handled it, or something asked for the usual prompt.
    Ask,
    /// It said to reload, and said so in `v:fcs_choice`.
    Reload(Reload),
    /// It handled the event itself; upstream counts that as a message shown.
    Handled,
}

/// Has the file's modification time moved since it was read?
///
/// On a FAT filesystem, especially under Linux, there are only 5 bits to
/// store the seconds; the round-off happens when the inode is flushed, so
/// the time can change unexpectedly by one second.
pub fn time_differs(file_info: &FileInfo, mtime: i64, mtime_ns: i64) -> bool {
    file_info.stat.st_mtim.tv_nsec != mtime_ns
        || file_info.stat.st_mtim.tv_sec - mtime > 1
        || mtime - file_info.stat.st_mtim.tv_sec > 1
}

/// Check whether any non-hidden buffer has been changed.
///
/// The check is postponed if there are characters in the stuff buffer, a
/// global command is being executed, a mapping is being executed, or an
/// autocommand is busy.
///
/// `focus` is for a focus event, which is not checked twice in a row
/// without typing in between.
pub fn check_timestamps(focus: bool) {
    // Don't check timestamps while system() or another low-level function
    // may cause us to lose and gain focus.
    if NO_CHECK_TIMESTAMPS.get() > 0 {
        return;
    }

    // Avoid doing a check twice. The OK/Reload dialog can cause a focus
    // event, and we would keep on checking if the file were steadily
    // growing. Do check again after typing something.
    if focus && DID_CHECK_TIMESTAMPS.get() {
        NEED_CHECK_TIMESTAMPS.set(true);
        return;
    }

    if !stuff_empty()
        || GLOBAL_BUSY.get() != 0
        || typeahead().maplen() != 0
        || AUTOCMD_BUSY.get()
        || Buf::current().b_ro_locked() > 0
        || ALLBUF_LOCK.get() > 0
    {
        NEED_CHECK_TIMESTAMPS.set(true); // check later
        return;
    }

    let mut didit = TimestampCheck::Unchanged;
    let no_prompt = Suppress::wait_return();
    DID_CHECK_TIMESTAMPS.set(true);
    ALREADY_WARNED.set(false);

    let mut cur = first_buffer();
    while let Some(buf) = cur {
        // Only check buffers in a window.
        if buf.b_nwindows() > 0 {
            let bufref = BufRef::of(buf);
            let n = buf_check_timestamp(buf);
            didit = didit.max(n);
            if n != TimestampCheck::Unchanged && !bufref.valid() {
                // Autocommands have removed the buffer. Upstream's
                // `buf = FIRSTBUF; continue;` still runs the loop's own
                // step, so this restarts at the *second* buffer.
                cur = first_buffer().and_then(Buf::next);
                continue;
            }
        }
        cur = buf.next();
    }

    drop(no_prompt);
    NEED_CHECK_TIMESTAMPS.set(false);
    if NEED_WAIT_RETURN.get() && didit == TimestampCheck::Said {
        // Make sure the message isn't overwritten.
        msg_str(c"\n");
        ui_flush();
    }
}

/// What [`buf_check_timestamp`] found, in the order [`check_timestamps`]
/// keeps the most of over all buffers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum TimestampCheck {
    /// Nothing to say: the file is as it was, or the buffer is not one to
    /// check.
    Unchanged,
    /// The file changed (or appeared), and nothing was displayed about it.
    Changed,
    /// The file changed and a message or the handler's answer is out.
    Said,
}

/// Move all the lines from buffer `frombuf` to buffer `tobuf`. On `Err`
/// `tobuf` is incomplete and/or `frombuf` is not empty; the caller says
/// E462 either way.
///
/// Safe: both [`Buf`]s carry the whole of the promise this needs.
fn move_lines(frombuf: Buf, tobuf: Buf) -> Result<(), LineError> {
    let saved = switch_buffer(tobuf);
    let mut retval = Ok(());

    // Copy the lines in "frombuf" to "tobuf".
    let mut lnum = LineNr::ONE;
    while lnum <= frombuf.line_count() {
        // Copied out: `ml_append` writes into the *other* buffer, and the
        // line came from this one's cache.
        let mut line = frombuf.lines().line(lnum).to_vec();
        line.push(0);
        let appended = ml_append_terminated(lnum - 1, &line, false);
        if appended.is_err() {
            retval = appended;
            break;
        }
        lnum += 1;
    }

    // Delete all the lines in "frombuf".
    if retval.is_ok() {
        frombuf.make_current();
        let mut lnum = Buf::current().line_count();
        while lnum > LineNr::ZERO {
            let deleted = ml_delete(lnum);
            if deleted.is_err() {
                // Oops! We could try putting back the saved lines, but
                // that might fail again...
                retval = deleted;
                break;
            }
            lnum -= 1;
        }
    }

    saved.restore();
    retval
}

/// Give `FileChangedShell` the chance to handle the change itself.
///
/// Sets `v:fcs_reason` and clears `v:fcs_choice` first, and reads the latter
/// back afterwards. `bufref` is the reference taken for `buffer`: a handler
/// that wipes the buffer (which the buffer lock should prevent) is reported
/// and taken as having handled the change, since there is no buffer left to
/// warn about or reload.
fn file_changed_shell(buffer: Buf, bufref: BufRef, reason: Reason) -> Fcs {
    let name = reason.name();
    BUSY.set(true);
    set_vim_var_string(Vv::FcsReason, Some(name.to_bytes()));
    set_vim_var_string(Vv::FcsChoice, Some(b""));
    let locked = Lock::all_buffers();
    let fname = buffer.read().name.shown().map(XString::from_cstr);
    let event = AutoEvent::FileChangedShell;
    let handled = fire_autocmds_for(event, fname.clone(), fname, false, Some(buffer), None);
    drop(locked);
    BUSY.set(false);

    if !handled {
        return Fcs::Ask;
    }
    if !bufref.valid() {
        emsg(gettext(
            c"E246: FileChangedShell autocommand deleted buffer",
        ));
        // Upstream goes on to read and write the freed buffer.
        return Fcs::Handled;
    }
    match vim_var_bytes(Vv::FcsChoice).as_slice() {
        b"reload" if reason != Reason::Deleted => Fcs::Reload(Reload::Text),
        b"edit" => Fcs::Reload(Reload::Detect),
        b"ask" => Fcs::Ask,
        // Note that "reload" on a deleted file lands here, not on `ask`.
        _ => Fcs::Handled,
    }
}

/// Tell the user their file changed, and possibly offer to reload it.
///
/// `mesg` is a format string taking the file name; `mesg2` is the "see
/// `:help`" note the warnings carry, appended to it. Returns what the user
/// chose, and whether a message was displayed (which is `buf_check_timestamp`
/// returning 2).
///
/// Safe: [`Buf`] carries the whole of the promise this needs.
fn warn_changed(buffer: Buf, mesg: &CStr, mesg2: &CStr, can_reload: bool) -> (Reload, bool) {
    let shown = buffer.read().name.shown().unwrap_or_default().to_owned();
    let shown = shown.as_c_str();
    let path = home_to_tilde(Some(buffer), shown, shown.count_bytes() + 3, true);
    // +2 for either '\n' or "; " and +1 for NUL.
    let size = path.len() + mesg.count_bytes() + mesg2.count_bytes() + 3;
    let mut tbuf = formatted(size, mesg.to_bytes(), &[FmtArg::from(path.as_cstr())]);
    // Set v:warningmsg here, before the unimportant and output-specific
    // `mesg2` has been appended.
    set_vim_var_string(Vv::Warningmsg, Some(&tbuf));
    let mut append = |sep: &[u8]| {
        if !mesg2.is_empty() {
            let room = size - tbuf.len();
            tbuf.extend(formatted(room, sep, &[FmtArg::from(mesg2)]));
        }
        cstr::owned(&tbuf)
    };

    if can_reload {
        let text = append(b"\n%s");
        let text = text.as_c_str();
        let title = gettext(c"Warning");
        let buttons = gettext(c"&OK\n&Load File\nLoad File &and Options");
        let default = Some(Button::FIRST);
        let answer = do_dialog(
            DialogKind::Warning,
            Some(title),
            text,
            buttons,
            default,
            None,
            true,
        );
        return (
            match answer.button(default).map(Button::number) {
                Some(2) => Reload::Text,
                Some(3) => Reload::Detect,
                _ => Reload::No,
            },
            false,
        );
    }

    if STATE.get() > MODE_NORMAL_BUSY || STATE.get() & MODE_CMDLINE != 0 || ALREADY_WARNED.get() {
        emsg(&append(b"; %s"));
        return (Reload::No, true);
    }

    if !AUTOCMD_BUSY.get() {
        msg_start();
        msg_str_hl(&cstr::owned(&tbuf), HLF_E, true);
        if !mesg2.is_empty() {
            msg_str_hl(mesg2, HLF_W, true);
        }
        msg_clr_eos();
        msg_end();
        if EMSG_SILENT.get() == 0 && !IN_ASSERT_FAILS.get() && !ui_has(UI_MESSAGES) {
            msg_delay(1004, true); // give the user some time to think about it
            REDRAW_CMDLINE.set(false); // don't redraw and erase the message
        }
    }
    ALREADY_WARNED.set(true);
    (Reload::No, false)
}

/// Check whether buffer `buffer` has been changed, or whether the file for a new
/// buffer unexpectedly appeared.
///
/// Answers what it found (see [`TimestampCheck`]).
///
/// The autocommands this fires may wipe `buffer`: the `bufref` it takes
/// guards the calls it makes afterwards, but not every field it reads --
/// which is no promise a caller could make for it, and so no contract.
pub(crate) fn buf_check_timestamp(buffer: Buf) -> TimestampCheck {
    let orig_size = buffer.b_orig_size();
    let orig_mode = buffer.b_orig_mode();

    let bufref = BufRef::of(buffer);

    // If it's a terminal, there is no file name, the buffer is not
    // loaded, 'buftype' is set, we are in the middle of a save, or we are
    // being called recursively: ignore this buffer.
    if buffer.terminal().is_some()
        || buffer.read().name.full().is_none()
        || buffer.ml().ml_mfp.is_none()
        || !buf_is_normal(Some(buffer))
        || buffer.b_saving()
        || BUSY.get()
    {
        return TimestampCheck::Unchanged;
    }

    let mut retval = TimestampCheck::Unchanged;
    let mut reload = Reload::No;
    let mut can_reload = false;
    // The message to show, as a format string taking the file name, plus
    // the "see :help Wnn" note that only the warnings carry.
    let mut mesg: Option<&CStr> = None;
    let mut mesg2 = c"";

    let mut file_info = FileInfo::default();
    let mut file_info_ok = false;
    let differs = !buffer.b_flags().has(BufFlags::NOTEDITED) && buffer.b_mtime() != 0 && {
        let found = buffer.read().name.full().and_then(crate::os::fs::file_info);
        file_info_ok = found.is_some();
        file_info = found.unwrap_or_default();
        !file_info_ok
            || time_differs(&file_info, buffer.b_mtime(), buffer.b_mtime_ns())
            || file_info.mode() != buffer.b_orig_mode()
    };

    if differs {
        let prev_b_mtime = buffer.b_mtime();
        retval = TimestampCheck::Changed;

        // Set b_mtime to stop further warnings, e.g. while executing a
        // FileChangedShell autocommand.
        if file_info_ok {
            buf_store_file_info(buffer, &file_info);
        } else {
            // Check the file again later to see if it re-appears.
            buffer.set_b_mtime(-1);
            buffer.set_b_orig_size(0);
            buffer.set_b_orig_mode(0);
        }

        // Don't do anything for a directory. It might contain the file
        // explorer.
        if buffer.read().name.shown().is_some_and(dir_exists) {
            // Nothing to do.
        } else if (if buffer.b_p_ar() >= 0 {
            buffer.b_p_ar() != 0
        } else {
            p_ar()
        }) && !buf_is_changed(buffer)
            && file_info_ok
        {
            // If 'autoread' is set, the buffer has no changes and the file
            // still exists, reload the buffer. Use the buffer-local option
            // value if it was set, the global value otherwise.
            reload = Reload::Text;
        } else {
            let reason = if !file_info_ok {
                Reason::Deleted
            } else if buf_is_changed(buffer) {
                Reason::Conflict
            } else if orig_size != buffer.b_orig_size() || buf_contents_changed(buffer) {
                Reason::Changed
            } else if orig_mode != buffer.b_orig_mode() {
                Reason::Mode
            } else {
                Reason::Time
            };

            // Only warn if no FileChangedShell autocommand handled it.
            match file_changed_shell(buffer, bufref, reason) {
                Fcs::Handled => return TimestampCheck::Said,
                Fcs::Reload(what) => reload = what,
                Fcs::Ask => {
                    match reason {
                        Reason::Deleted => {
                            // Only give the message once.
                            if prev_b_mtime != -1 {
                                mesg = Some(translate!(c"E211: File \"%s\" no longer available"));
                            }
                        }
                        _ => {
                            can_reload = true;
                            // Check whether the file contents really changed,
                            // to avoid warning when only the timestamp was set
                            // (e.g. checked out of CVS). Always warn when the
                            // buffer was changed too.
                            match reason {
                                Reason::Conflict => {
                                    mesg = Some(translate!(c"W12: Warning: File \"%s\" has changed and the buffer was changed in Vim as well"));
                                    mesg2 = translate!(c"See \":help W12\" for more info.");
                                }
                                Reason::Changed => {
                                    mesg = Some(translate!(c"W11: Warning: File \"%s\" has changed since editing started"));
                                    mesg2 = translate!(c"See \":help W11\" for more info.");
                                }
                                Reason::Mode => {
                                    mesg = Some(translate!(c"W16: Warning: Mode of file \"%s\" has changed since editing started"));
                                    mesg2 = translate!(c"See \":help W16\" for more info.");
                                }
                                _ => {
                                    // Only the timestamp changed. Store it, to
                                    // avoid a warning in check_mtime() later.
                                    buffer.set_b_mtime_read(buffer.b_mtime());
                                    buffer.set_b_mtime_read_ns(buffer.b_mtime_ns());
                                }
                            }
                        }
                    }
                }
            }
        }
    } else if buffer.b_flags().has(BufFlags::NEW)
        && !buffer.b_flags().has(BufFlags::NEW_W)
        && buffer.read().name.full().is_some_and(path_exists)
    {
        retval = TimestampCheck::Changed;
        mesg = Some(translate!(
            c"W13: Warning: File \"%s\" has been created after editing started",
        ));
        buffer.set_b_flags(buffer.b_flags() | BufFlags::NEW_W);
        can_reload = true;
    }

    if let Some(mesg) = mesg {
        let (chose, displayed) = warn_changed(buffer, mesg, mesg2, can_reload);
        if chose != Reload::No {
            reload = chose;
        }
        if displayed {
            retval = TimestampCheck::Said;
        }
    }

    if reload != Reload::No {
        buf_reload(buffer, orig_mode, reload == Reload::Detect);
        if bufref.valid() && buffer.b_p_udf() != 0 && !buffer.read().name.full().is_none() {
            // Any existing undo file is unusable, write it now.
            let mut hash = [0u8; UNDO_HASH_SIZE as usize];
            u_compute_hash(buffer, &mut hash);
            u_write_undo(None, false, buffer, &hash);
        }
    }

    // Trigger FileChangedShellPost when the file was changed in any way.
    if bufref.valid() && retval != TimestampCheck::Unchanged {
        let fname = buffer.read().name.shown().map(XString::from_cstr);
        let post = AutoEvent::FileChangedShellPost;
        fire_autocmds_for(post, fname.clone(), fname, false, Some(buffer), None);
    }
    retval
}

/// Reload a buffer that is already loaded, because the file changed outside
/// of Nvim.
///
/// @param orig_mode       `buffer.b_orig_mode` from before the need for
///                        reloading was detected; it may have been reset by
///                        now.
/// @param reload_options  re-detect `'fileformat'`, `'fileencoding'` and
///                        `'filetype'`, rather than forcing the ones the
///                        buffer already has.
///
/// Reading the file fires autocommands, which may wipe `buffer`: everything
/// after the read reaches it through a reference taken before, and does
/// nothing to a buffer that is gone.
pub fn buf_reload(buffer: Buf, orig_mode: c_int, reload_options: bool) {
    let old_ro = buffer.b_p_ro();
    let mut saved = Ok(());
    let mut flags = ReadFlags::NEW;

    // Set curwin/curbuf for "buf" and save some things.
    let switch = CtxSwitch::to_buf(buffer, CtxSwitchFlags::NONE);

    mc_buf_clear(buffer); // a reload invalidates the cursors' extmarks

    // Unless reload_options is set we only want to read the text from the
    // file, not reset the syntax highlighting, clear marks, diff status
    // and so on. Force the fileformat and encoding to be the same.
    let mut ea = ExArg::default();
    if !reload_options {
        prep_exarg(&mut ea, buffer);
    }

    let old_cursor = Win::current().w_cursor();
    let old_topline = Win::current().w_topline();

    if p_ur() < 0 || i64::from(Buf::current().line_count()) <= p_ur() {
        // Save all the text, so that the reload can be undone. Sync first
        // so that this is a separate undo-able action.
        u_sync(false);
        saved = u_savecommon(
            Buf::current(),
            LineNr::ZERO,
            Buf::current().line_count() + 1,
            LineNr::ZERO,
            true,
        );
        flags |= ReadFlags::KEEP_UNDO;
    }

    // To behave like when a new file is edited (which matters for
    // BufReadPost autocommands) we first need to delete the current buffer
    // contents. But if reading the file fails we should keep the old
    // contents. Memory alone will not do, the file might be too big, so
    // move the buffer contents to a hidden buffer.
    let mut bufref = BufRef::NONE;
    if !(buf_is_empty(Buf::current()) || saved.is_err()) {
        // Allocate a buffer without putting it in the buffer list.
        let savebuf = buflist_new(None, None, LineNr::ONE, BLN_DUMMY);
        bufref = BufRef::of_opt(savebuf);
        if let Some(scratch) = savebuf
            && buffer.raw() == Buf::current_raw()
        {
            // Open the memline.
            scratch.make_current();
            Win::current().set_w_buffer(scratch);
            saved = ml_open(Buf::current());
            buffer.make_current();
            Win::current().set_w_buffer(buffer);
        }
        if saved.is_err()
            || buffer.raw() != Buf::current_raw()
            || savebuf.is_none_or(|scratch| move_lines(buffer, scratch).is_err())
        {
            let held = buffer.read();
            let fname = msg_bytes(held.name.shown().map_or(&[][..], CStr::to_bytes)).to_string();
            drop(held);
            semsg!("E462: Could not prepare for reloading \"{fname}\"");
            saved = Err(Failed);
        }
    }

    if saved.is_ok() {
        Buf::current().edit().b_flags |= BufFlags::CHECK_RO; // check for RO again
        Buf::current().edit().b_keep_filetype = true; // don't detect 'filetype'
        // Copies: the read's autocommands may rename or wipe the buffer.
        let ffname = buffer.read().name.full().map(CStr::to_owned);
        let fname = buffer.read().name.shown().map(CStr::to_owned);
        let target = BufRef::of(buffer);
        let quiet = shortmess(ShmFlag::FILEINFO);
        let read = readfile_named(
            ffname.as_deref(),
            fname.as_deref(),
            LineNr::ZERO,
            0,
            MAXLNUM.get(),
            Some(&mut ea),
            flags,
            quiet,
        );
        // The buffer, if the read left it current.
        let current = target.get().filter(|b| b.raw() == Buf::current_raw());
        if read.is_err() {
            if !aborting() {
                let shown = target
                    .get()
                    .map_or(fname, |b| b.read().name.shown().map(CStr::to_owned));
                let fname = msg_bytes(shown.as_deref().map_or(&[][..], CStr::to_bytes));
                semsg!("E321: Could not reload \"{fname}\"");
            }
            // `readfile` ran autocommands; ask the reference, not the
            // address, whether the scratch buffer is still there.
            if let Some(scratch) = bufref.get()
                && let Some(buffer) = current
            {
                // Put the text back from the save buffer. First delete any
                // lines that readfile() added.
                while !buf_is_empty(Buf::current()) {
                    if ml_delete(buffer.line_count()).is_err() {
                        break;
                    }
                }
                // What could not be put back is lost, as upstream.
                let _ = move_lines(scratch, buffer);
            }
        } else if let Some(buffer) = current {
            // "buf" is still valid. Mark the buffer as unmodified and free
            // the undo info.
            unchanged(buffer, true, true);
            if !flags.has(ReadFlags::KEEP_UNDO) {
                u_clearallandblockfree(buffer);
            } else {
                // Mark all undo states as changed.
                u_unchanged(Buf::current());
            }
            buf_updates_unload(Buf::current(), true);
            Buf::current().set_b_mod_set(true);
        }
    }

    if let Some(scratch) = bufref.get() {
        wipe_buffer(scratch, false);
    }

    // Invalidate diff info if necessary.
    diff_invalidate(Buf::current());

    // Restore the topline and cursor position and check them; lines may
    // have been removed.
    Win::current().set_w_topline(old_topline.min(Buf::current().line_count()));
    Win::current().set_w_cursor(old_cursor);
    check_cursor(Win::current());
    update_topline(Win::current());
    // Other windows on the buffer may now be past its end.
    check_lnums(false);
    Buf::current().set_b_keep_filetype(false);

    // Update folds unless they are defined manually.
    for wp in tab_windows() {
        if wp.w_buffer() == Win::current().w_buffer() && !foldmethod_is_manual(wp) {
            fold_update_all(wp);
        }
    }

    // If the mode didn't change and 'readonly' was set, keep the old
    // value; the user probably used the ":view" command. But don't reset
    // it, there might have been a read error.
    if orig_mode == Buf::current().b_orig_mode() {
        Buf::current().set_b_p_ro(Buf::current().b_p_ro() | old_ro);
    }

    // Modelines must override settings done by autocommands.
    do_modelines(OptionSetFlags::NONE);

    // Restore curwin/curbuf and a few other things. Careful: autocommands
    // may have made "buf" invalid!
    switch.restore();
}

/// Record the file's size, mode and modification time on the buffer, so that
/// a later change to any of them can be noticed.
pub fn buf_store_file_info(buffer: Buf, file_info: &FileInfo) {
    buffer.set_b_mtime(file_info.stat.st_mtim.tv_sec);
    buffer.set_b_mtime_ns(file_info.stat.st_mtim.tv_nsec);
    buffer.set_b_orig_size(file_info.stat.st_size);
    buffer.set_b_orig_mode(file_info.mode());
}

/// Adjust the line with a missing end-of-line, used for the next write.
///
/// Needed by `do_filter()`, where the input lines for the filter are deleted.
pub fn write_lnum_adjust(offset: i32) {
    if Buf::current().b_no_eol_lnum() != LineNr::ZERO {
        // Only if there is a missing end-of-line.
        Buf::current().set_b_no_eol_lnum(Buf::current().b_no_eol_lnum() + offset);
    }
}
