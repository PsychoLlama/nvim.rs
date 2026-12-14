//! Leaving: the orderly path through `VimLeavePre`/`VimLeave`, and the two
//! that skip it.
//!
//! [`getout`] is the only path that runs autocommands; [`os_exit`] is what
//! every path funnels into, and [`preserve_exit`] is for when the process is
//! already too broken to do either properly -- it is reachable from a deadly
//! signal handler and from the allocator, so it does as little as it can.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::autocmd::apply_autocmds_win;
use crate::autocmd::defs::AutoEvent;
use crate::autocmd::{fire_autocmds, fire_autocmds_for};
use crate::eval::vars::vim_var_bytes;
use crate::global_cell::Emergency;
use crate::log::LOGLVL_WRN;
use crate::memory::XString;
use crate::startup::HEADLESS_MODE;
use crate::types::ApiString;
use core::ffi::CStr;
use core::ffi::c_int;

use crate::autocmd::{block_autocmds, is_autocmd_blocked, unblock_autocmds};
use crate::buffer::{BufRef, buf_get_changedtick, buf_set_changedtick};
use crate::eval::garbage_collect;
use crate::eval::gc::GARBAGE_COLLECT_AT_EXIT;
use crate::eval::userfunc::invoke_all_defer;
use crate::eval::vars::{set_vim_var_nr, set_vim_var_string, set_vim_var_type, with_vim_var_str};
use crate::global_cell::GlobalCell;
use crate::log::{LOGLVL_INF, logmsg};
use crate::memline::{ml_close_all, ml_close_notmod, ml_sync_all};
use crate::message::state::{DID_EMSG, NO_WAIT_RETURN};
use crate::message::{PromptRedraw, wait_return};
use crate::option::vars::{P_SHADA, P_TITLEOLD, p_title, p_titleold};
use crate::os::cshim::write_c_stderr;
use crate::os::input::tty_drain;
use crate::os::libc::{STDERR_FILENO, STDOUT_FILENO};
use crate::os::signal::signal_reject_deadly;
use crate::profile::{profile_dump, time_finish};
use crate::shada::shada_write_file;
use crate::startup::entry::event_teardown;
use crate::startup::{
    EX_EXITVAL, EXITING, STDERR_ISATTY, STDOUT_ISATTY, UI_CLIENT_CHANNEL_ID, V_DYING,
};
use crate::state::mode::EXMODE_ACTIVE;
use crate::types::{VAR_NUMBER, VarNumber, Vv};
use crate::ui::{ui_active, ui_call_set_title, ui_flush};
use crate::ui_client::ui_client_stop;

use crate::winlayer::{Buf, WinId, buffers, first_tab, first_window};
/// Shut the process down. Every exit path ends here, including the ones that
/// skipped the autocommands.
///
/// `r` is the status, except that a UI client with a status of its own wins
/// and a botched event-loop teardown turns a success into a failure.
pub fn os_exit(mut r: c_int) -> ! {
    EXITING.set(true);
    // No nesting when SIGTERM arrives during the teardown below.
    signal_reject_deadly();

    if UI_CLIENT_CHANNEL_ID.get() != 0 {
        r = ui_client_stop(r);
    } else {
        ui_flush();
    }

    if !event_teardown() && r == 0 {
        // The main loop did not come down cleanly; say so in the status.
        r = 1;
    }

    if UI_CLIENT_CHANNEL_ID.get() != 0 {
        // The last output to a TTY is sometimes lost (at least on
        // FreeBSD). Drain it, after `event_teardown`, since libuv events
        // may still have written to stderr.
        if STDOUT_ISATTY.get() {
            tty_drain(STDOUT_FILENO);
        }
        if STDERR_ISATTY.get() {
            tty_drain(STDERR_FILENO);
        }
    } else {
        ml_close_all(true);
    }

    logmsg!(LOGLVL_INF, c"os_exit", 737, "Nvim exit: {r}");

    std::process::exit(r);
}

/// Exit properly: the only path that lets the user's autocommands see it
/// coming.
///
/// Runs `BufWinLeave`, `BufUnload`, `VimLeavePre` and `VimLeave`, writes the
/// ShaDa file and then hands over to [`os_exit`]. A deadly signal has raised
/// `V_DYING` by the time it gets here, and the autocommands are skipped --
/// running user code inside a signal handler is how one crash becomes two.
/// Prompts and dialogs should not wait for a key: there is no chance of
/// meaningful input. After a deadly signal, or exiting without a UI.
pub(crate) fn input_unanswerable() -> bool {
    V_DYING.get() != 0 || (EXITING.get() && ui_active() == 0)
}

pub fn getout(mut exitval: c_int) -> ! {
    debug_assert!(
        UI_CLIENT_CHANNEL_ID.get() == 0,
        "getout() in a UI client, which has no editor state to shut down"
    );
    EXITING.set(true);

    // Make sure the startup times have been flushed.
    time_finish();

    // On an error in `-es` (or an explicit `:quit`), exit with a non-zero
    // code. POSIX asks for it, although the standard is not 100% clear.
    if EXMODE_ACTIVE.get() {
        exitval += EX_EXITVAL.get();
    }

    set_vim_var_type(Vv::Exiting, VAR_NUMBER);
    set_vim_var_nr(Vv::Exiting, VarNumber::from(exitval));

    // `:restart` and friends set a reason of their own first.
    if with_vim_var_str(Vv::Exitreason, CStr::is_empty) {
        set_vim_var_string(Vv::Exitreason, Some(b"quit"));
    }

    // Every `:defer`red function still on the stack.
    invoke_all_defer();

    if V_DYING.get() <= 1 {
        // `BufWinLeave` for every window, but only once per buffer: the
        // changedtick is set to -1 to mark a buffer as already done.
        let mut tab = first_tab();
        while let Some(tp) = tab {
            let mut next_tp = tp.next();
            let mut win = match tp.is_current() {
                true => first_window(),
                false => tp.tp_firstwin().and_then(WinId::get),
            };
            while let Some(wp) = win {
                // An autocommand may already have closed the buffer, so the
                // window's buffer is looked up by number before it is read.
                let live = wp.surviving_buffer();
                if let Some(buffer) = live.filter(|b| buf_get_changedtick(*b) != -1) {
                    let bufref = BufRef::of(buffer);
                    let fname = buffer.read().name.shown().map(XString::from_cstr);
                    let event = AutoEvent::BufWinLeave;
                    apply_autocmds_win(event, fname.clone(), fname, false, Some(buffer), Some(wp));
                    // The event may have wiped it; ask again before writing.
                    if let Some(buffer) = bufref.get() {
                        buf_set_changedtick(buffer, -1);
                    }
                    // The autocommands may have rearranged both lists;
                    // start the whole walk again.
                    next_tp = first_tab();
                    break;
                }
                win = wp.next();
            }
            tab = next_tp;
        }

        // `BufUnload` for every loaded buffer.
        for buf in buffers() {
            if buf.ml().ml_mfp.is_some() {
                let bufref = BufRef::of(buf);
                let name = buf.read().name.shown().map(XString::from_cstr);
                let some = Some(buf);
                fire_autocmds_for(AutoEvent::BufUnload, name.clone(), name, false, some, None);
                if !bufref.valid() {
                    // An autocommand deleted the buffer we were standing
                    // on, so the `b_next` link is gone with it.
                    break;
                }
            }
        }

        with_autocmds_unblocked(AutoEvent::VimLeavePre);
    }

    if P_SHADA.first_byte() != 0 {
        // The registers, history, marks and the rest.
        shada_write_file(None, false);
    }

    if V_DYING.get() <= 1 {
        with_autocmds_unblocked(AutoEvent::VimLeave);
    }

    profile_dump();

    if DID_EMSG.get() != 0 {
        if !HEADLESS_MODE.get() && input_unanswerable() {
            let errmsg = vim_var_bytes(Vv::Errmsg);
            let errmsg = String::from_utf8_lossy(&errmsg);
            logmsg!(
                LOGLVL_WRN,
                c"getout",
                880,
                "Exiting with error: \"{errmsg}\""
            );
        }
        // Give the user a chance to read the (error) message; skipped when
        // no one can answer it (`input_unanswerable`).
        NO_WAIT_RETURN.set(0);
        // NB: upstream notes this may itself call getout(0) and clobber
        // `exitval`.
        wait_return(PromptRedraw::IfScrolled);
    }

    if p_title() && P_TITLEOLD.first_byte() != 0 {
        ui_call_set_title(p_titleold(ApiString::from_cstr));
    }

    if GARBAGE_COLLECT_AT_EXIT.get() {
        garbage_collect(false);
    }

    os_exit(exitval);
}

/// Fire one of the leave events even if autocommands are blocked, and leave
/// the block the way it was found.
///
/// `deathtrap()` blocks autocommands on the way in, but `VimLeavePre` and
/// `VimLeave` are exactly the two the user still expects to see.
fn with_autocmds_unblocked(event: AutoEvent) {
    let blocked = is_autocmd_blocked();
    if blocked {
        unblock_autocmds();
    }
    fire_autocmds(event, false, Buf::current_or_none());
    if blocked {
        block_autocmds();
    }
}

/// Set once we are certain we are going down, e.g. after a deadly signal.
static REALLY_EXITING: GlobalCell<bool> = GlobalCell::new(false);

/// Preserve the swap files, print `errmsg`, and exit 1.
///
/// Reachable from `deadly_signal()` and from the allocator when it is out of
/// memory, so it must not allocate and must survive being called twice: the
/// second call exits 2 without touching anything.
///
/// `None` means "say nothing", which is how the process-teardown path
/// reaches it.
pub fn preserve_exit(errmsg: Option<&CStr>) -> ! {
    if !begin_emergency_exit() {
        std::process::exit(2);
    }
    // Set now, so a stray `exit_event` a breakcheck runs during the
    // teardown is a no-op rather than a second exit (#39675).
    EXITING.set(true);

    // Whatever the exit interrupted -- a dialog inside a buffer unload,
    // holding a read of the buffer, when the channel goes -- never resumes,
    // and the cleanup below must not trip over what it held.
    crate::global_cell::emergency(|emergency| {
        abandon_loans(emergency);
        if UI_CLIENT_CHANNEL_ID.get() != 0 {
            // Leave the alternate screen so the message below can be read.
            ui_client_stop(0);
        }

        if let Some(text) = errmsg.map(CStr::to_bytes).filter(|text| !text.is_empty()) {
            write_c_stderr(text);
            if !text.ends_with(b"\n") {
                write_c_stderr(b"\n");
            }
        }

        if UI_CLIENT_CHANNEL_ID.get() != 0 {
            // A UI client has no buffers to preserve.
            os_exit(1);
        }

        preserve_swap_files(errmsg.is_some());

        getout(1)
    })
}

/// The first step of every emergency exit ([`preserve_exit`] and the panic
/// hook): answers false when one is already under way, in which case the
/// caller must touch nothing and leave.
///
/// Ignores SIGHUP from here on, since we are already on the way out
/// (#9274).
pub(super) fn begin_emergency_exit() -> bool {
    if REALLY_EXITING.get() {
        return false;
    }
    REALLY_EXITING.set(true);
    signal_reject_deadly();
    true
}

/// Forget every borrow and loan the interrupted code held, for an emergency
/// exit (a panic, a failed allocation) on the main thread: whatever it was
/// inside of never resumes, so a `GlobalCell` borrow, a buffer, window or
/// tab page guard (an `edit()`, a `read()`, a memline walk) or a match's
/// memfile pin is dead, and [`preserve_swap_files`] must not trip over one
/// on its way to every buffer.
pub(super) fn abandon_loans(emergency: &Emergency) {
    crate::winlayer::abandon_loans(emergency);
    crate::winlayer::abandon_terminal_loans(emergency);
    for buf in buffers() {
        if let Some(memfile) = buf.ml_abandoning(emergency).ml_mfp.as_deref_mut() {
            memfile.abandon_pins(emergency);
        }
    }
}

/// Write every swap file out and close the memfiles without deleting them,
/// so that the buffers can be recovered after the process is gone. Says so
/// on stderr when `announce`.
pub(super) fn preserve_swap_files(announce: bool) {
    ml_close_notmod();

    // One sync writes every swap file, so stop at the first buffer that has
    // one.
    if buffers().any(Buf::has_swap_file) {
        if announce {
            write_c_stderr(b"Nvim: preserving files...\n");
        }
        ml_sync_all(0, 0, true);
    }

    // Close the memfiles without deleting them.
    ml_close_all(false);

    if announce {
        write_c_stderr(b"Nvim: Finished.\n");
    }
}
