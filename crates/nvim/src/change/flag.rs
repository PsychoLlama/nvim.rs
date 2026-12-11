//! Whether the buffer counts as modified.
//!
//! [`changed`] is the front door every edit goes through: it flips
//! `b_changed`, warns once about a 'readonly' file (after giving
//! FileChangedRO a chance to clear it), makes sure a swap file exists, and
//! bumps `b:changedtick`. [`unchanged`] is the other direction -- `:w` and
//! `:e!` -- and [`save_file_ff`] / [`file_ff_differs`] are the pair that
//! remembers a buffer's 'fileformat', 'fileencoding', end-of-line and BOM at
//! load time so that `:w` can tell a real change from one the reader made.

#![forbid(unsafe_code)]

use crate::autocmd::{aucmd_defer_modified, fire_autocmds};
use core::ffi::{CStr, c_int};

use super::*;
use crate::buffer::{BufFlags, BufRef};
use crate::memory::ThinCString;
use crate::message::PromptRedraw;
use crate::optionstr::{OptString, OptStringRef};
use crate::os::cshim::gettext;
use crate::winlayer::Buf;

/// The message [`change_warning`] gives, once per buffer.
const W_READONLY: &CStr = c"W10: Warning: Changing a readonly file";

/// Warn about the first change to a 'readonly' file.
///
/// Not `emsg()`, which would flush the macro buffer, and not at all while
/// autocommands are running. `b_did_warn` is what makes it once-per-buffer:
/// undoing every change clears `b_changed` again but not that flag. `col` is
/// where to put the message, non-zero in Insert mode with 'showmode' on so
/// that it lands after the mode message.
///
/// FileChangedRO may run arbitrary autocommands, which can reload the buffer,
/// change `CURBUF` or wipe the buffer: one wiped is not warned about (upstream
/// read it after it was freed).
pub fn change_warning(buffer: Buf, col: c_int) {
    if buffer.b_did_warn() || curbuf_is_changed() || AUTOCMD_BUSY.get() || buffer.b_p_ro() == 0 {
        return;
    }
    let bufref = BufRef::of(buffer);
    buffer.set_b_ro_locked(buffer.b_ro_locked() + 1);
    fire_autocmds(AutoEvent::FileChangedRO, false, Some(buffer));
    let Some(buffer) = bufref.get() else {
        return;
    };
    buffer.set_b_ro_locked(buffer.b_ro_locked() - 1);
    if buffer.b_p_ro() == 0 {
        // An autocommand cleared 'readonly': nothing to warn about.
        return;
    }

    // What msg() does, but with a column offset.
    msg_start();
    if MSG_ROW.get() == ROWS.get() - 1 {
        MSG_COL.set(col);
    }
    msg_source(HLF_W);
    msg_ext_set_kind(c"wmsg");
    msg_str_hl(gettext(W_READONLY), HLF_W, true);
    set_vim_var_string(Vv::Warningmsg, Some(gettext(W_READONLY).to_bytes()));
    msg_clr_eos();
    msg_end();
    if MSG_SILENT.get() == 0 && !SILENT_MODE.get() && ui_active() != 0 {
        // Give the user time to think about it.
        msg_delay(1002, true);
    }
    buffer.set_b_did_warn(true);
    // Don't redraw and erase the message.
    REDRAW_CMDLINE.set(false);
    if MSG_ROW.get() < ROWS.get() - 1 {
        showmode();
    }
}

/// Note that something in `buffer` changed.
///
/// Most often reached through [`changed_bytes`] and [`changed_lines`], which
/// also mark the area of the display to be redrawn. `b:changedtick` is bumped
/// on *every* call, whether or not the buffer was already modified.
///
/// May trigger autocommands that reload the buffer, and notifies the
/// `b:changedtick` watchers, which can re-enter. A buffer the autocommands
/// wiped is left alone from there on (upstream went on through the freed
/// buffer).
pub fn changed(buffer: Buf) {
    let bufref = BufRef::of(buffer);
    if buffer.b_changed() == 0 {
        let save_msg_scroll = MSG_SCROLL.get();

        // May check the file out, and so change `CURBUF`.
        change_warning(buffer, 0);
        let Some(buffer) = bufref.get() else {
            return;
        };

        // Create a swap file if that is wanted; not for "nofile" and
        // "nowrite" buffers.
        if buffer.b_may_swap() && !buf_is_dontwrite(Some(buffer)) {
            let save_need_wait_return = NEED_WAIT_RETURN.get();
            NEED_WAIT_RETURN.set(false);
            ml_open_file(buffer);

            // ml_open_file() can produce an ATTENTION message. Wait two
            // seconds so the user reads it, and call wait_return() here
            // rather than letting a later emsg() set msg_scroll.
            if NEED_WAIT_RETURN.get()
                && EMSG_SILENT.get() == 0
                && !IN_ASSERT_FAILS.get()
                && !ui_has(UI_MESSAGES)
            {
                msg_delay(2002, true);
                wait_return(PromptRedraw::All);
                MSG_SCROLL.set(save_msg_scroll);
            } else {
                NEED_WAIT_RETURN.set(save_need_wait_return);
            }
        }
        // The swap file's ATTENTION prompt runs `SwapExists`.
        let Some(buffer) = bufref.get() else {
            return;
        };
        changed_internal(buffer);
    }
    buf_inc_changedtick(buffer);
    // Only a change to the current buffer can move the highlighted match.
    if buffer == Buf::current() {
        SEARCH_HL_MATCH.set(false);
    }
}

/// Set `b_changed` and everything that displays it, without the warning, the
/// swap file or the `b:changedtick` bump [`changed`] also does.
///
/// Safe: [`Buf`] carries the only promise this needs, that the buffer is live.
pub fn changed_internal(buffer: Buf) {
    let was_changed = buffer.b_changed() != 0;
    buffer.set_b_changed(c_int::from(true));
    ml_setflags(buffer);
    redraw_buf_status_later(buffer);
    REDRAW_TABLINE.set(true);
    NEED_MAKETITLE.set(true);
    if !was_changed {
        aucmd_defer_modified(buffer, true);
    }
}

/// Note that `buffer` is no longer modified -- `:w`, `:e!`, and undoing back to
/// the last write.
///
/// With `ff` set, the buffer's 'fileformat' and friends are re-recorded as
/// the on-disk state, and a buffer whose only "change" was one of those still
/// counts as having been changed. `always_inc_changedtick` bumps
/// `b:changedtick` even when nothing moved, which is what `:w` wants: the
/// file on disk is new even if the text is not.
///
/// Safe: [`Buf`] carries the only promise this needs, that the buffer is live.
/// The `b:changedtick` bump notifies the `b:` watchers, which may re-enter,
/// but nothing here reads the buffer after it.
pub fn unchanged(buffer: Buf, ff: bool, always_inc_changedtick: bool) {
    if buffer.b_changed() != 0 || (ff && file_ff_differs(buffer, false)) {
        let was_changed = buffer.b_changed() != 0;
        buffer.set_b_changed(c_int::from(false));
        ml_setflags(buffer);
        if ff {
            save_file_ff(buffer);
        }
        redraw_buf_status_later(buffer);
        REDRAW_TABLINE.set(true);
        NEED_MAKETITLE.set(true);
        buf_inc_changedtick(buffer);
        if was_changed {
            aucmd_defer_modified(buffer, false);
        }
    } else if always_inc_changedtick {
        buf_inc_changedtick(buffer);
    }
}

/// Remember `buffer`'s 'fileformat', 'fileencoding', end-of-line, end-of-file
/// and BOM as they are on disk, so that [`file_ff_differs`] can tell later
/// whether the user changed one.
///
/// Safe: [`Buf`] carries the only promise this needs, that the buffer is live.
pub fn save_file_ff(buffer: Buf) {
    let value = c_int::from(buffer.read().b_p_ff.first_byte());
    buffer.set_b_start_ffc(value);
    buffer.set_b_start_eof(buffer.b_p_eof());
    buffer.set_b_start_eol(buffer.b_p_eol());
    buffer.set_b_start_bomb(buffer.b_p_bomb());

    // Only free and allocate when the value actually changed.
    let held = buffer.read();
    let fenc = held.b_p_fenc.bytes();
    if held
        .b_start_fenc
        .as_ref()
        .is_none_or(|recorded| recorded.as_bytes() != fenc)
    {
        let recorded = ThinCString::from_bytes(fenc);
        drop(held);
        buffer.edit().b_start_fenc = Some(recorded);
    }
}

/// Whether any of the options [`save_file_ff`] recorded has since changed.
///
/// `ignore_empty` is for `:w`: an unmodified, still-empty new buffer is not
/// worth reporting, because the values it carries were never read off a file.
///
/// Safe: [`Buf`] carries the only promise this needs, that the buffer is live.
pub fn file_ff_differs(buffer: Buf, ignore_empty: bool) -> bool {
    // Handle a file that was never loaded as "not changed": the recorded
    // values are the defaults, not the file's.
    if buffer.b_flags().has(BufFlags::NEVERLOADED) {
        return false;
    }
    if ignore_empty
        && buffer.b_flags().has(BufFlags::NEW)
        && buffer.line_count() == LineNr::ONE
        && buffer.lines().line(LineNr::ONE).is_empty()
    {
        return false;
    }
    if buffer.b_start_ffc() != c_int::from(buffer.read().b_p_ff.first_byte()) {
        return true;
    }
    // 'endofline' and 'endoffile' only matter with 'binary' set or
    // 'fixendofline' off: otherwise the writer normalises them anyway.
    if (buffer.b_p_bin() != 0 || buffer.b_p_fixeol() == 0)
        && (buffer.b_start_eof() != buffer.b_p_eof() || buffer.b_start_eol() != buffer.b_p_eol())
    {
        return true;
    }
    if buffer.b_p_bin() == 0 && buffer.b_start_bomb() != buffer.b_p_bomb() {
        return true;
    }
    match &buffer.read().b_start_fenc {
        None => !buffer.read().b_p_fenc.bytes().is_empty(),
        Some(recorded) => recorded.as_bytes() != buffer.read().b_p_fenc.bytes(),
    }
}
