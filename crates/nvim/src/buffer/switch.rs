//! `:buffer`, `:bnext`, `:bdelete` and friends -- `do_buffer()`.
//!
//! [`do_buffer_ext`] is the whole `:buffer`-family command: resolve the
//! argument to a buffer (by number, by name, relative to the current one, or
//! by the alternate file), decide whether the current buffer may be
//! abandoned, and then either switch to the target, unload it, delete it or
//! wipe it.  [`do_bufdel`] is the range form, [`goto_buffer`] the split/hide
//! wrapper, and [`empty_curbuf`] the "there is nothing left to show" fallback
//! when the last listed buffer goes away.
//!
//! The unload half is where the re-entrancy lives: `win_close`,
//! `close_windows`, the `:confirm` dialogs and `close_buffer` all fire
//! autocommands, and every one of them may free the buffer being deleted or
//! the one that was going to replace it.  Each is guarded by a [`BufRef`]
//! taken before the call, exactly as upstream's `bufref` locals are.
//!
//! Original: `src/nvim/buffer.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::ex_cmds::EcmdFlags;
use crate::ex_cmds::newlnum;
use crate::narrow::as_index;
use crate::semsg;
use crate::tr_plural;
use crate::types::CmdIdx;
use crate::types::Handle;
use core::ffi::{CStr, c_int, c_ulong};
use std::ffi::CString;

use super::*;
use crate::autocmd::state::AU_NEW_CURBUF;
use crate::buffer::state::{SWAP_EXISTS_ACTION, SWAP_EXISTS_DID_QUIT};
use crate::charset::{getdigits_int_at, skip};
use crate::context::{CtxSwitch, CtxSwitchFlags, is_ctx_win};
use crate::drawscreen::state::CMDLINE_ROW;
use crate::ex_cmds2::{can_abandon, dialog_changed, dialog_close_terminal};
use crate::ex_docmd::{cmdmod_has, ex_errmsg, ex_msg};
use crate::ex_eval::defs::Cleanup;
use crate::ex_eval::{enter_cleanup, leave_cleanup};
use crate::input::state::GOT_INT;
use crate::memline::ml_recover;
use crate::message::msg_str;
use crate::message::state::{MSG_ROW, MSG_SCROLL, NEED_FILEINFO};
use crate::message::{E_CANNOT_SWITCH_TO_A_CLOSING_BUFFER, E_TRAILING_ARG};
use crate::message_fmt::{msg_cstr_opt, report_msg};
use crate::option::defs::OptionSetFlags;
use crate::option::defs::ShmFlag;
use crate::option::vars::{JOP_FLAGS, p_confirm, p_report, p_write};
use crate::options::OPT_JOP_FLAG_CLEAN;
use crate::os::cshim::ngettext;
use crate::os::input::os_breakcheck;
use crate::os::libc::int64_t;
use crate::search::FORWARD;
use crate::terminal::buf_terminal_running;
use crate::types::{CmdModFlags, ExArg, Failed, LineNr, OptInt};
use crate::window::{
    NotClosed, check_can_set_curbuf_forceit, last_window, one_window, swbuf_goto_win_with_buf,
    win_close, win_locked, win_split,
};
use crate::winlayer::{TabPage, buffers, first_window, last_window as last_listed_window, windows};

use super::expand::find_buf;
use crate::normal::visual_active;

/// A pristine `Cleanup` for [`enter_cleanup_now`] to fill in.
const NO_CLEANUP: Cleanup = Cleanup {
    pending: 0,
    exception: None,
};

// ---------------------------------------------------------------------------
// The neighbours, wrapped
//
// One safe wrapper per distinct neighbour, each taking the live buffer or
// window the callee needs, so that the stages below are ordinary code. Each
// one-line body is the only unchecked line the neighbour costs, however many
// times it is called.

/// Reset the error/interrupt/exception state, so that `aborting()` answers
/// false while a window or buffer is closed. Paired with [`leave_cleanup_now`].
fn enter_cleanup_now(cs: &mut Cleanup) {
    enter_cleanup(cs);
}

/// Restore what [`enter_cleanup_now`] saved, unless a new aborting error,
/// interrupt or uncaught exception has discarded it.
fn leave_cleanup_now(cs: &mut Cleanup) {
    leave_cleanup(cs);
}
fn close_win(win: Win, free_buf: bool, force: bool) -> Result<(), NotClosed> {
    win_close(win, free_buf, force)
}
fn window_locked(win: Win) -> bool {
    win_locked(win) != 0
}
fn is_last_window(win: Win) -> bool {
    last_window(win)
}
fn is_autocmd_window(win: Win) -> bool {
    is_ctx_win(win)
}
fn split_window() -> Result<(), Failed> {
    win_split(0, 0)
}

/// Jump to a window of this tab page already showing `buffer`, if `'switchbuf'`
/// says to; the answer is whether one was found.
fn window_showing(buffer: Buf) -> bool {
    !swbuf_goto_win_with_buf(Some(buffer)).is_none()
}
fn forget_jumps(win: Win, fnum: c_int) {
    win.forget_file_in_jumplist(Handle::from_number(fnum));
}
fn may_abandon(buffer: Buf, forceit: bool) -> bool {
    can_abandon(buffer, forceit)
}

/// The "save changes?" dialog. Re-enters, and may free the buffer.
fn ask_about_changes(buffer: Buf) {
    dialog_changed(buffer, false);
}
fn ask_about_terminal(buffer: Buf) -> bool {
    dialog_close_terminal(buffer)
}
fn terminal_alive(buffer: Buf) -> bool {
    buf_terminal_running(buffer)
}
fn is_quickfix(buffer: Buf) -> bool {
    buf_is_quickfix(Some(buffer))
}
fn recover_swapfile() {
    ml_recover(false);
}
fn put_message(msg: &CStr) {
    msg_str(msg);
}
fn err_nobufnr(n: int64_t) {
    semsg!("E86: Buffer {n} does not exist");
}

/// `smsg(0, NGETTEXT(one, many, n), n)`: the "N buffers deleted" report.
fn report_count(one: &'static CStr, many: &'static CStr, n: c_int) {
    let plural = ngettext(one, many, c_ulong::from(n.unsigned_abs()));
    let _: bool = report_msg(0, || tr_plural!(plural, n));
}

/// A translated message, as the owned error this family answers with.
fn owned_err(msg: &'static CStr) -> Option<CString> {
    Some(ex_msg(msg))
}
fn jop_clean() -> bool {
    JOP_FLAGS.get() & OPT_JOP_FLAG_CLEAN != 0
}
fn confirming() -> bool {
    p_confirm() || cmdmod_has(CmdModFlags::CONFIRM)
}

// ---------------------------------------------------------------------------
// The `:buffer` family's entry points

/// Go to another buffer, handling the result of the ATTENTION dialog.
pub fn goto_buffer(excmd: &mut ExArg, start: c_int, dir: c_int, count: c_int) {
    let save_sea = SWAP_EXISTS_ACTION.get();
    // SAFETY: the caller's promise -- a live command, whose `cmd` is a
    // NUL-terminated pointer into the command line.
    let (cmdidx, split) = (excmd.cmdidx, excmd.line.byte_at(excmd.line.cmd) == b's');
    // SAFETY: as above.
    let forceit = excmd.forceit;

    let skip_help_buf = matches!(
        cmdidx,
        CmdIdx::bnext
            | CmdIdx::sbnext
            | CmdIdx::bNext
            | CmdIdx::bprevious
            | CmdIdx::sbNext
            | CmdIdx::sbprevious
    );

    let old_curbuf = BufRef::of(Buf::current());

    if SWAP_EXISTS_ACTION.get() == SEA_NONE {
        SWAP_EXISTS_ACTION.set(SEA_DIALOG);
    }
    let action = if split { DOBUF_SPLIT } else { DOBUF_GOTO };
    let skip = if skip_help_buf { DOBUF_SKIPHELP } else { 0 };
    let _ = do_buffer_ext(
        action,
        start,
        dir,
        count,
        forceit_flag(c_int::from(forceit)) | skip,
    );

    if SWAP_EXISTS_ACTION.get() == SEA_QUIT && split {
        // Reset the error state, so aborting() is false while the window
        // closes; `leave_cleanup_now` restores it.
        let mut cs = NO_CLEANUP;
        enter_cleanup_now(&mut cs);
        // Quitting means closing the split window, nothing else.
        let _ = close_win(Win::current(), true, false);
        SWAP_EXISTS_ACTION.set(save_sea);
        SWAP_EXISTS_DID_QUIT.set(true);
        leave_cleanup_now(&mut cs);
    } else {
        handle_swap_exists(Some(old_curbuf));
    }
}

/// Handle the situation of `SWAP_EXISTS_ACTION` being set.  `old_curbuf` is
/// the buffer to go back to, `None` where the C passed a NULL `BufferRef *`;
/// it is only ever re-validated, never trusted.
pub(crate) fn handle_swap_exists(old_curbuf: Option<BufRef>) {
    let old_tw: OptInt = Buf::current().b_p_tw();

    if SWAP_EXISTS_ACTION.get() == SEA_QUIT {
        // Reset the error state, so aborting() is false while the buffer
        // closes; `leave_cleanup_now` restores it.
        let mut cs = NO_CLEANUP;
        enter_cleanup_now(&mut cs);
        // User selected Quit at ATTENTION prompt.  Go back to previous buffer.
        // If that buffer is gone or the same as the current one, open a new,
        // empty buffer.
        SWAP_EXISTS_ACTION.set(SEA_NONE); // don't want it again
        SWAP_EXISTS_DID_QUIT.set(true);
        let unload = DOBUF_UNLOAD;
        close_buffer(
            Some(Win::current()),
            Buf::current(),
            unload,
            false,
            false,
            true,
        );

        let kept = old_curbuf
            .and_then(BufRef::get)
            .filter(|b| b.raw() != Buf::current_raw());
        let buf = match kept {
            Some(buf) => Some(buf),
            None => {
                // Block autocommands here because curwin->w_buffer may be NULL.
                block_autocmds_now();
                let flags = BLN_CURBUF | BLN_LISTED;
                let buf = buflist_new(None, None, LineNr::ONE, flags);
                unblock_autocmds_now();
                buf
            }
        };
        if let Some(buf) = buf {
            enter_buffer(buf);
            if old_tw != Buf::current().b_p_tw() {
                recheck_colorcolumn(Win::current());
            }
        }
        // If "old_curbuf" is NULL we are in big trouble here...
        leave_cleanup_now(&mut cs);
    } else if SWAP_EXISTS_ACTION.get() == SEA_RECOVER {
        let mut cs = NO_CLEANUP;
        enter_cleanup_now(&mut cs);
        // User selected Recover at ATTENTION prompt.
        MSG_SCROLL.set(1);
        recover_swapfile();
        put_message(c"\n"); // don't overwrite the last message
        CMDLINE_ROW.set(MSG_ROW.get());
        do_modelines(OptionSetFlags::NONE);
        leave_cleanup_now(&mut cs);
    }
    SWAP_EXISTS_ACTION.set(SEA_NONE);
}

/// Delete or unload buffers -- the `:bdelete`/`:bunload`/`:bwipeout` range
/// form, answering an error message or `None`.
///
/// `addr_count` 0 is the current buffer, 1 is `end_bnr` followed by whatever
/// `arg` names, and 2 is the range `start_bnr` to `end_bnr`;  `command` is
/// `DOBUF_UNLOAD`, `DOBUF_DEL` or `DOBUF_WIPE`.
pub fn do_bufdel(
    command: c_int,
    arg: &CStr,
    addr_count: c_int,
    start_bnr: c_int,
    end_bnr: c_int,
    forceit: c_int,
) -> Option<CString> {
    let text = arg.to_bytes();
    let mut at = 0;
    let mut do_current = 0; // delete current buffer?
    let mut deleted = 0; // number of buffers deleted

    if addr_count == 0 {
        let _ = do_buffer_ext(
            command,
            DOBUF_CURRENT,
            FORWARD as c_int,
            0,
            forceit_flag(forceit),
        );
        return None;
    }

    let mut bnr = if addr_count == 2 {
        if !text.is_empty() {
            // both range and argument is not allowed
            return Some(ex_errmsg(E_TRAILING_ARG, arg));
        }
        start_bnr
    } else {
        end_bnr // addr_count == 1
    };

    while !GOT_INT.get() {
        // delete the current buffer last, otherwise when the current buffer is
        // deleted, the next buffer becomes the current one and will be loaded,
        // which may then also be deleted, etc.
        if bnr == Buf::current().handle().get() {
            do_current = bnr;
        } else if delete_one(command, bnr, forceit) {
            deleted += 1;
        }

        // find next buffer number to delete/unload
        if addr_count == 2 {
            bnr += 1;
            if bnr > end_bnr {
                break;
            }
        } else {
            // addr_count == 1
            at += skip::white(&text[at..]);
            if at == text.len() {
                break;
            }
            if text[at].is_ascii_digit() {
                (bnr, at) = getdigits_int_at(text, at, false, 0);
            } else {
                let len = skip::to_white_esc(&text[at..]);
                let rest = CStr::from_bytes_until_nul(&arg.to_bytes_with_nul()[at..])
                    .expect("a tail of a terminated string");
                let unlisted = command == DOBUF_WIPE;
                let Ok(found) = buflist_findpat_prefix(rest, len, unlisted, false, false) else {
                    break; // failed
                };
                bnr = Handle::number_of(found);
                at += len;
            }
        }
        os_breakcheck();
    }
    if !GOT_INT.get() && do_current != 0 && delete_one(command, do_current, forceit) {
        deleted += 1;
    }

    if deleted == 0 {
        return owned_err(match command {
            c if c == DOBUF_UNLOAD => c"E515: No buffers were unloaded",
            c if c == DOBUF_DEL => c"E516: No buffers were deleted",
            _ => c"E517: No buffers were wiped out",
        });
    }
    if OptInt::from(deleted) >= p_report() {
        match command {
            c if c == DOBUF_UNLOAD => {
                report_count(c"%d buffer unloaded", c"%d buffers unloaded", deleted);
            }
            c if c == DOBUF_DEL => {
                report_count(c"%d buffer deleted", c"%d buffers deleted", deleted);
            }
            _ => report_count(c"%d buffer wiped out", c"%d buffers wiped out", deleted),
        }
    }
    None
}

fn forceit_flag(forceit: c_int) -> c_int {
    if forceit != 0 { DOBUF_FORCEIT } else { 0 }
}

/// One step of [`do_bufdel`]: delete buffer number `bnr`.
fn delete_one(command: c_int, bnr: c_int, forceit: c_int) -> bool {
    let start = DOBUF_FIRST;
    do_buffer_ext(command, start, FORWARD as c_int, bnr, forceit_flag(forceit)).is_ok()
}

/// Make the current buffer empty, for when it is wiped out and it is the last
/// one.
fn empty_curbuf(close_others: bool, forceit: c_int, action: c_int) -> Result<(), Failed> {
    let buf = Buf::current();

    if action == DOBUF_UNLOAD {
        err(c"E90: Cannot unload last buffer");
        return Err(Failed);
    }

    let bufref = BufRef::of(buf);

    if close_others {
        // Closing all other windows with this buffer may leave only floating
        // windows -- unless another non-floating window holds a different
        // (probably unlisted) buffer, in which case it is fine.  When it is
        // not, `close_windows` would refuse to close the last non-floating
        // window, so it is allowed to close the current one instead.
        let can_close_all_others = !Win::current().w_floating()
            || windows()
                .take_while(|wp| !wp.w_floating())
                .any(|wp| !wp.w_buffer().is_current());
        close_all_windows(buf, can_close_all_others);
    }

    set_pcmark();
    let one = newlnum::ONE as LineNr;
    let flags = EcmdFlags::FORCEIT.when(forceit != 0);
    let retval = edit_file(0, None, one, flags, Win::current());

    // do_ecmd() may create a new buffer, then we have to delete the old one.
    // But do_ecmd() may have done that already, check if the buffer still
    // exists.
    if let Some(old) = bufref
        .get()
        .filter(|b| b.raw() != Buf::current_raw() && b.b_nwindows() == 0)
    {
        close_buffer(None, old, action, false, false, false);
    }

    if !close_others {
        NEED_FILEINFO.set(false);
    } else if retval.is_ok() && !shortmess(ShmFlag::FILEINFO) {
        // `do_ecmd` does not show the file info of a new empty buffer.
        NEED_FILEINFO.set(true);
    }

    retval
}

// ---------------------------------------------------------------------------
// The command itself

/// The commands for the buffer list.  `action` is `DOBUF_GOTO`/`DOBUF_SPLIT`
/// or one of `DOBUF_UNLOAD`/`DEL`/`WIPE`; `start` says where counting begins
/// (`DOBUF_CURRENT`/`FIRST`/`LAST`/`MOD`); `dir` is `FORWARD` or `BACKWARD`;
/// `count` is a buffer number or a number of buffers.
fn do_buffer_ext(
    action: c_int,
    start: c_int,
    dir: c_int,
    count: c_int,
    flags: c_int,
) -> Result<(), Failed> {
    let mut update_jumplist = true;
    let unload = action == DOBUF_UNLOAD || action == DOBUF_DEL || action == DOBUF_WIPE;
    let forceit = flags & DOBUF_FORCEIT != 0;

    let Some(buf) = locate(start, dir, count, flags, unload) else {
        return Err(Failed);
    };

    if action == DOBUF_GOTO
        && buf.raw() != Buf::current_raw()
        && check_can_set_curbuf_forceit(forceit).is_err()
    {
        // disallow navigating to another buffer when 'winfixbuf' is applied
        return Err(Failed);
    }

    if (action == DOBUF_GOTO || action == DOBUF_SPLIT) && buf.b_flags().has(BufFlags::DUMMY) {
        // disallow navigating to the dummy buffer
        err_nobufnr(count.into());
        return Err(Failed);
    }

    // delete buffer "buf" from memory and/or the list
    let mut target = Some(buf);
    if unload {
        // The retry from the window that still shows the buffer.
        let retry = || {
            // The answer is the retry's own: it has reported any failure.
            let _ = do_buffer_ext(action, start, dir, count, flags);
        };
        match unload_buffer(buf, action, flags, &mut update_jumplist, retry) {
            Unloaded::Done(rc) => return rc,
            Unloaded::Replace(replacement) => target = replacement,
        }
    }

    let Some(buf) = target else {
        // Autocommands must have wiped out all other buffers.  Only option now
        // is to make the current buffer empty.
        return empty_curbuf(false, flags & DOBUF_FORCEIT, action);
    };

    // make "buf" the current buffer
    // If 'switchbuf' is set jump to the window containing "buf".
    if action == DOBUF_SPLIT && window_showing(buf) {
        return Ok(());
    }
    // Whether splitting or not, don't open a closing buffer in more windows.
    if buf.raw() != Buf::current_raw() && buf.b_locked_split() != 0 {
        err(E_CANNOT_SWITCH_TO_A_CLOSING_BUFFER);
        return Err(Failed);
    }
    if action == DOBUF_SPLIT && split_window().is_err() {
        return Err(Failed); // split window first
    }

    // go to current buffer - nothing to do
    if buf.raw() == Buf::current_raw() {
        return Ok(());
    }

    // Check if the current buffer may be abandoned.
    if action == DOBUF_GOTO && !may_abandon(Buf::current(), forceit) {
        if confirming() && p_write() {
            let bufref = BufRef::of(buf);
            ask_about_changes(Buf::current());
            if !bufref.valid() {
                // Autocommand deleted buffer, oops!
                return Err(Failed);
            }
        }
        if is_changed(Buf::current()) {
            no_write_message();
            return Err(Failed);
        }
    }

    // Go to the other buffer.
    set_curbuf(buf, action, update_jumplist);

    if action == DOBUF_SPLIT {
        let win = Win::current(); // reset 'scrollbind' and 'cursorbind'
        win.set_wo_scb(0);
        win.set_wo_crb(0);
    }

    if aborting_now() {
        return Err(Failed); // autocmds may abort script processing
    }

    Ok(())
}

/// Which buffer `start`/`dir`/`count` name, with the error already reported
/// when there is none.
fn locate(start: c_int, dir: c_int, count: c_int, flags: c_int, unload: bool) -> Option<Buf> {
    let found = locate_arm(start, dir, count, flags, unload).ok()?;
    if found.is_none() {
        // could not find it
        if start == DOBUF_FIRST {
            // don't warn when deleting
            if !unload {
                // The two `err_nobufnr` calls pass different widths -- an
                // `int64_t` here and a plain `int` for the dummy buffer below;
                // both are kept as upstream writes them.
                err_nobufnr(int64_t::from(count));
            }
        } else if dir == FORWARD as c_int {
            err(c"E87: Cannot go beyond last buffer");
        } else {
            err(c"E88: Cannot go before first buffer");
        }
    }
    found
}

/// A located buffer, or none; `Err` means the arm has already reported its
/// own error (E84 or E85).
type Located = Result<Option<Buf>, ()>;

/// The three ways [`locate`] can be asked for a buffer.
fn locate_arm(start: c_int, dir: c_int, count: c_int, flags: c_int, unload: bool) -> Located {
    let mut count = count;
    let from = match start {
        s if s == DOBUF_FIRST => first_buf(),
        // `DOBUF_LAST`, which c2rust dropped for want of a use.
        2 => last_buf(),
        _ => current_buf(),
    };

    if start == DOBUF_MOD {
        // find next modified buffer
        let Some(mut buf) = from else {
            return Ok(None);
        };
        while count > 0 {
            count -= 1;
            loop {
                let Some(next) = buf.next().or_else(first_buf) else {
                    return Ok(None);
                };
                buf = next;
                if buf == Buf::current() || is_changed(buf) {
                    break;
                }
            }
        }
        if !is_changed(buf) {
            err(c"E84: No modified buffer found");
            return Err(());
        }
        return Ok(Some(buf));
    }

    if start == DOBUF_FIRST && count != 0 {
        // find specified buffer number
        let wanted = Handle::new(count);
        return Ok(core::iter::successors(from, |b| b.next()).find(|b| b.handle() == wanted));
    }

    match from {
        None => Ok(None),
        Some(buf) => step_to_listed(buf, dir, count, flags, unload),
    }
}

/// Step `count` listed buffers away from `buffer`, wrapping at either end of the
/// list -- what `:bnext`, `:bprevious` and a bare `:buffer` do.
fn step_to_listed(buffer: Buf, dir: c_int, count: c_int, flags: c_int, unload: bool) -> Located {
    let mut buffer = buffer;
    let mut count = count;
    let skip_help = flags & DOBUF_SKIPHELP != 0;
    let help_only = skip_help && buffer.b_help();

    // remember the buffer where we start, we come back there when all buffers
    // are unlisted.
    let mut bp: Option<Buf> = None;
    while count > 0
        || bp != Some(buffer)
            && !unload
            && !(if help_only {
                buffer.b_help()
            } else {
                buffer.b_p_bl() != 0
            })
    {
        if bp.is_none() {
            bp = Some(buffer);
        }
        let step = if dir == FORWARD as c_int {
            buffer.next().or_else(first_buf)
        } else {
            buffer.prev().or_else(last_buf)
        };
        let Some(next) = step else {
            return Ok(None);
        };
        buffer = next;
        // Avoid non-help buffers if the starting point was a help buffer and
        // vice-versa.  Don't count unlisted buffers.
        let counts = if help_only {
            buffer.b_help()
        } else {
            buffer.b_p_bl() != 0 && (!skip_help || !buffer.b_help())
        };
        if unload || counts {
            count -= 1;
            bp = None; // use this buffer as new starting point
        }
        if bp == Some(buffer) {
            // back where we started, didn't find anything.
            err(c"E85: There is no listed buffer");
            return Err(());
        }
    }
    Ok(Some(buffer))
}

/// What the unload half of [`do_buffer_ext`] decided.
#[derive(Debug)]
enum Unloaded {
    /// The command is finished; this is its result.
    Done(Result<(), Failed>),
    /// The buffer was unloaded; this is the one to go to instead, if any.
    Replace(Option<Buf>),
}

/// Unload, delete or wipe `buffer`, and pick the buffer to show in its place.
///
/// `retry` runs the whole command again, from the last non-floating window
/// when that still shows a buffer deleted from a floating one.
fn unload_buffer(
    buffer: Buf,
    action: c_int,
    flags: c_int,
    update_jumplist: &mut bool,
    retry: impl FnOnce(),
) -> Unloaded {
    if !can_unload_buffer(buffer) {
        return Unloaded::Done(Err(Failed));
    }
    let bufref = BufRef::of(buffer);

    // When unloading or deleting a buffer that's already unloaded and
    // unlisted: fail silently.
    if action != DOBUF_WIPE && buffer.ml().ml_mfp.is_none() && buffer.b_p_bl() == 0 {
        return Unloaded::Done(Err(Failed));
    }

    if let Some(rc) = refuse_unload(buffer, bufref, flags) {
        return Unloaded::Done(rc);
    }

    let buf_fnum = buffer.handle().get();

    // When closing the current buffer stop Visual mode.
    if buffer.raw() == Buf::current_raw() && visual_active() {
        end_visual();
    }

    // If deleting the last (listed) buffer, make it empty.
    // The last (listed) buffer cannot be unloaded.
    if !buffers().any(|b| b.b_p_bl() != 0 && b != buffer) && buffer.raw() == Buf::current_raw() {
        let forceit = flags & DOBUF_FORCEIT;
        return Unloaded::Done(empty_curbuf(true, forceit, action));
    }

    // If the deleted buffer is the current one, close the current window
    // (unless it's the only non-floating window), for as long as we end up in
    // a window with this buffer.
    while buffer.raw() == Buf::current_raw()
        && !(window_locked(Win::current()) || Win::current().buffer().b_locked() > 0)
        && (last_listed_window().is_some_and(is_autocmd_window) || !is_last_window(Win::current()))
    {
        if close_win(Win::current(), false, false).is_err() {
            break;
        }
    }

    // If the buffer to be deleted is not the current one, delete it here.
    if buffer.raw() != Buf::current_raw() {
        if jop_clean() {
            // Remove the buffer to be deleted from the jump list.
            forget_jumps(Win::current(), buf_fnum);
        }

        close_all_windows(buffer, false);
        // `close_windows` refuses to close the current tab page's last
        // non-floating window. If that still shows the buffer, retry the
        // delete from there.
        if let Some(holder) = first_window()
            && buffer.raw() != Buf::current_raw()
            && bufref.valid()
            && holder.w_buffer() == buffer
            && one_window(holder, None)
        {
            // Into the holder without entering it: the caller keeps focus,
            // and BufEnter does not fire for the buffer being deleted. The
            // current window is a float: the buffer is not current, yet
            // the last non-float shows it.
            assert!(
                Win::current().w_floating(),
                "a buffer shown by the last non-float, yet not current, is deleted from a float"
            );
            let (switch, entered) =
                CtxSwitch::to_win(holder, Some(TabPage::current()), CtxSwitchFlags::NO_DISPLAY);
            assert!(
                entered,
                "the first window of the current tab page can be entered"
            );
            retry();
            switch.restore();
        }

        if let Some(gone) = bufref
            .get()
            .filter(|b| b.raw() != Buf::current_raw() && b.b_nwindows() <= 0)
        {
            close_buffer(None, gone, action, false, false, false);
        }
        return Unloaded::Done(Ok(()));
    }

    Unloaded::Replace(pick_replacement(buf_fnum, update_jumplist))
}

/// The refusals: an unsaved buffer without `!`, and a running terminal job.
///
/// `Some(FAIL)` means the caller must stop; the dialogs re-enter, so `bufref`
/// re-validates `buf` after each.
fn refuse_unload(buffer: Buf, bufref: BufRef, flags: c_int) -> Option<Result<(), Failed>> {
    if flags & DOBUF_FORCEIT == 0 && is_changed(buffer) {
        if confirming() && p_write() {
            ask_about_changes(buffer);
            // Autocommand deleted buffer, oops! It's not changed now.  If it's
            // still changed fail silently, the dialog already mentioned why it
            // fails.
            let Some(buf) = bufref.get() else {
                return Some(Err(Failed));
            };
            if is_changed(buf) {
                return Some(Err(Failed));
            }
        } else {
            let nr = buffer.handle().get();
            semsg!("E89: No write since last change for buffer {nr} (add ! to override)");
            return Some(Err(Failed));
        }
    }

    if flags & DOBUF_FORCEIT == 0 && buffer.terminal().is_some() && terminal_alive(buffer) {
        if confirming() {
            if !ask_about_terminal(buffer) {
                return Some(Err(Failed));
            }
        } else {
            err_fname(buffer);
            return Some(Err(Failed));
        }
    }
    None
}

/// Deleting the current buffer: find another to go to.  In order:
/// `AU_NEW_CURBUF`, the buffer most recently visited, a loaded one after --
/// then before -- the current buffer, and finally any buffer at all, skipping
/// buffers that are closing.  Autocommands may have deleted them all.
fn pick_replacement(buf_fnum: c_int, update_jumplist: &mut bool) -> Option<Buf> {
    // Used when no loaded buffer found.
    let mut unloaded: Option<Buf> = None;

    // First use au_new_curbuf.br_buf, if it is valid and not closing.
    let mut buf = BufRef::of_record(AU_NEW_CURBUF.get())
        .get()
        .filter(|b| b.b_locked_split() == 0);
    if buf.is_none() && Win::current().w_jumplistlen() > 0 {
        if jop_clean() {
            // Remove the buffer from the jump list.
            forget_jumps(Win::current(), buf_fnum);
        }
        // It's possible that we removed all jump list entries, in that case we
        // need to try another approach.
        if Win::current().w_jumplistlen() > 0 {
            buf = walk_jumplist(&mut unloaded, update_jumplist);
        }
    }

    if buf.is_none() {
        // No previous buffer, Try 2'nd approach
        buf = walk_neighbours(&mut unloaded);
    }
    if buf.is_none() {
        // No loaded buffer, use unloaded one
        buf = unloaded;
    }
    if buf.is_none() {
        // No loaded buffer, find listed one
        buf = buffers().find(|b| {
            b.b_p_bl() != 0
                && b.raw() != Buf::current_raw()
                && !is_quickfix(*b)
                && b.b_locked_split() == 0
        });
    }
    if buf.is_none() {
        // Still no buffer, just take one. Both neighbours may be gone (a
        // WinLeave autocommand wiping every other buffer), and then there is
        // nothing to take.
        let cur = Buf::current();
        buf = cur.next().or_else(|| cur.prev()).filter(|b| {
            !is_quickfix(*b) && !(b.raw() != Buf::current_raw() && b.b_locked_split() != 0)
        });
    }
    buf
}

/// The jump list, newest first, for the most recently visited buffer that is
/// listed, loaded and not closing.
fn walk_jumplist(unloaded: &mut Option<Buf>, update_jumplist: &mut bool) -> Option<Buf> {
    let win = Win::current();
    let mut jumpidx = win.w_jumplistidx();

    if jop_clean() {
        // If the index is the same as the length, the current position was not
        // yet added to the jump list. So we can safely go back to the last
        // entry and search from there.
        if jumpidx == win.w_jumplistlen() {
            win.set_w_jumplistidx(win.w_jumplistlen() - 1);
            jumpidx = win.w_jumplistidx();
        }
    } else {
        jumpidx -= 1;
        if jumpidx < 0 {
            jumpidx = win.w_jumplistlen() - 1;
        }
    }

    let forward = jumpidx;
    while jop_clean() || jumpidx != win.w_jumplistidx() {
        let mut buf = find_buf(win.read().w_jumplist[as_index(jumpidx)].fmark.fnum());

        if let Some(b) = buf {
            // Skip current and unlisted bufs.  Also skip a quickfix or closing
            // buffer, it might be deleted soon.
            if b.raw() == Buf::current_raw()
                || b.b_p_bl() == 0
                || is_quickfix(b)
                || b.b_locked_split() != 0
            {
                buf = None;
            } else if b.ml().ml_mfp.is_none() {
                // skip unloaded buf, but may keep it for later
                unloaded.get_or_insert(b);
                buf = None;
            }
        }
        if buf.is_some() {
            // found a valid buffer: stop searching
            if jop_clean() {
                win.set_w_jumplistidx(jumpidx);
                *update_jumplist = false;
            }
            return buf;
        }
        // advance to older entry in jump list
        if jumpidx == 0 && win.w_jumplistidx() == win.w_jumplistlen() {
            return None;
        }
        jumpidx -= 1;
        if jumpidx < 0 {
            jumpidx = win.w_jumplistlen() - 1;
        }
        if jumpidx == forward {
            return None; // List exhausted for sure
        }
    }
    None
}

/// The buffers after, then before, the current one, for the first loaded and
/// listed buffer of the same help-ness.
fn walk_neighbours(unloaded: &mut Option<Buf>) -> Option<Buf> {
    let mut forward = true;
    let cur = Buf::current();
    let mut buf = cur.next();
    loop {
        let Some(b) = buf else {
            if !forward {
                return None; // tried both directions
            }
            buf = cur.prev();
            forward = false;
            continue;
        };
        // in non-help buffer, try to skip help buffers, and vv
        if b.b_help() == cur.b_help()
            && b.b_p_bl() != 0
            && !is_quickfix(b)
            && b.b_locked_split() == 0
        {
            if b.ml().ml_mfp.is_some() {
                return Some(b); // found loaded buffer
            }
            unloaded.get_or_insert(b); // remember unloaded buf for later
        }
        buf = if forward { b.next() } else { b.prev() };
    }
}

/// `semsg(fmt, buf->b_fname)`.
fn err_fname(buffer: Buf) {
    let held = buffer.read();
    let name = msg_cstr_opt(held.name.shown()).to_string();
    drop(held);
    semsg!("E89: {name} will be killed (add ! to override)");
}

/// [`do_buffer_ext`] with just the `forceit` flag.
pub fn do_buffer(
    action: c_int,
    start: c_int,
    dir: c_int,
    count: c_int,
    forceit: c_int,
) -> Result<(), Failed> {
    do_buffer_ext(action, start, dir, count, forceit_flag(forceit))
}
