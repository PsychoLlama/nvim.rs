//! Turning the file arguments into buffers and windows.
//!
//! The argument list is already built by the time these run; they decide
//! which buffers exist, how many windows and tab pages hold them, and which
//! one the cursor starts in.
//!
//! Every one of them can meet the swap-file ATTENTION prompt, and the user
//! answering "quit" to it is the reason so many of them end in
//! [`quit_on_swap_exists`].

#![forbid(unsafe_code)]

use crate::arglist::ArgListId;
use crate::buffer::BLN_LISTED;
use crate::buffer::BufAction;
use crate::cstr;
use crate::ex_cmds::{EcmdFlags, do_ecmd, newlnum};
use crate::guard::Suppress;
use crate::memline::{SEA_DIALOG, SEA_NONE, SEA_QUIT, ml_recover};
use crate::memory::XString;
use crate::runtime::SID_CARG;
use crate::semsg;
use crate::startup::args::has_stdin;
use crate::window::win_valid;
use core::ffi::{CStr, c_int};
use std::ffi::CString;

use crate::arglist::state::ARG_HAD_LAST;
use crate::arglist::{alist_count, arg_name, with_arg_names};
use crate::buffer::state::{SWAP_EXISTS_ACTION, SWAP_EXISTS_DID_QUIT};
use crate::buffer::{
    buf_is_empty, buflist_add_name, do_modelines, handle_swap_exists, open_buffer, set_buflisted,
    set_curbuf,
};
use crate::eval::typval::{list_set_lock, tv_list_alloc};
use crate::eval::vars::set_vim_var_list;
use crate::ex_docmd::do_cmdline_cmd;
use crate::fileio::{ReadFlags, readfile_named};
use crate::input::state::GOT_INT;
use crate::message::IOSIZE;
use crate::message::state::{DID_EMSG, MSG_DIDANY, MSG_SCROLL, NO_WAIT_RETURN};
use crate::option::defs::{OptVal, OptionSetFlags};
use crate::option::vars::{P_EF, P_EFM, P_MENC, p_ef, p_fdls, p_shm};
use crate::option::{set_option_direct, set_option_value_give_err};
use crate::os::input::os_breakcheck;
use crate::os::libc::ptrdiff_t;
use crate::path::{MAXPATHL, vim_full_name};
use crate::profile::time_msg_at;
use crate::quickfix::qf_init;
use crate::startup::exit::{getout, os_exit};
use crate::startup::{
    EDIT_QF, MainParams, OPT_ERRORFILE, OPT_SHORTMESS, RECOVERYMODE, WIN_HOR, WIN_TABS, WIN_VER,
};
use crate::types::ApiString;
use crate::types::{Handle, Integer, LIST_LEN_MAY_KNOW, LineNr, OptInt, VarLock, Vv};
use crate::ui::ui_call_error_exit;
use crate::window::{
    goto_tab_number, make_tabpages, make_windows, only_one_window, win_close, win_count, win_enter,
    win_equal,
};

use crate::message::msg_put_ascii;
use crate::pos::MAXLNUM;
use crate::winlayer::{Buf, TabPage, Win, first_window};

/// The user answered "quit" to the swap-file ATTENTION prompt: leave with
/// status 1.
///
/// `clear_hit_enter` drops `DID_EMSG` first, so the process does not stop to
/// ask the user to press ENTER for a message on its way out. The tag jump is
/// the one caller that does *not* want that -- it has just printed something
/// worth reading.
fn quit_on_swap_exists(clear_hit_enter: bool) -> ! {
    if clear_hit_enter {
        DID_EMSG.set(0);
    }
    ui_call_error_exit(1 as Integer, ApiString::NULL);
    getout(1)
}

/// Set `v:argf` to the full paths of the file arguments.
pub(crate) fn set_argf_var() {
    let list = tv_list_alloc(LIST_LEN_MAY_KNOW as c_int as ptrdiff_t);
    // Inside the list's borrow: resolving a name runs no user code.
    with_arg_names(ArgListId::GLOBAL, |fname| {
        let full = vim_full_name(fname, MAXPATHL as usize, false).unwrap_or_else(|name| name);
        list.edit().push_str(Some(&cstr::owned(&full)));
    });
    list_set_lock(Some(&mut list.edit()), VarLock::Fixed);
    set_vim_var_list(Vv::Argf, Some(list));
}

/// `-q`: read the errorfile and set up the quickfix list.
///
/// A quickfix list that cannot be built is fatal, with status 3.
pub(crate) fn handle_quickfix(parm: &MainParams) {
    if parm.edit_type != EDIT_QF.cast_signed() {
        return;
    }
    if let Some(ef) = parm.errorfile.as_deref() {
        set_option_direct(
            OPT_ERRORFILE,
            OptVal::from_cstr(ef),
            OptionSetFlags::NONE,
            SID_CARG,
        );
    }
    // The title of the list is the command that would have made it.
    let mut title = b"cfile ".to_vec();
    p_ef(|value| title.extend_from_slice(value.to_bytes()));
    let title = cstr::owned(&title);
    // Copies: `qf_init` reads a file and fires autocommands.
    let (ef, efm, enc) = (P_EF.get(), P_EFM.get(), P_MENC.get());
    let (ef, efm, enc) = (ef.as_cstr(), efm.as_cstr(), enc.as_cstr());
    if qf_init(None, ef, efm, true, true, Some(&title), Some(enc)).is_err() {
        msg_put_ascii(b'\n');
        os_exit(3);
    }
    time_msg_at(c"reading errorfile");
}

/// `-t`: jump to a tag instead of opening a file.
pub(crate) fn handle_tag(tag: Option<&CStr>) {
    let Some(tag) = tag else {
        return;
    };
    SWAP_EXISTS_DID_QUIT.set(false);
    let mut cmd = [&b"ta "[..], tag.to_bytes()].concat();
    // Upstream formats it into an `IOSIZE` buffer.
    cmd.truncate(IOSIZE as usize - 1);
    let _ = do_cmdline_cmd(&cstr::owned(&cmd));
    time_msg_at(c"jumping to tag");
    if SWAP_EXISTS_DID_QUIT.get() {
        quit_on_swap_exists(false);
    }
}

/// Read the standard input into a buffer, for `nvim -` and for a pipe.
///
/// When a file argument already claimed the current buffer, stdin gets a
/// buffer of its own and the file argument's is restored underneath it -- and
/// the stdin buffer is wiped again if nothing came down the pipe (#8561).
pub(crate) fn read_stdin() {
    // Use a dialog for the ATTENTION prompt, not a message.
    SWAP_EXISTS_ACTION.set(SEA_DIALOG);
    NO_WAIT_RETURN.set(1);
    let save_msg_didany = MSG_DIDANY.get();

    if !Buf::current().read().name.full().is_none() {
        let Some(stdin_buf) = buflist_add_name(None, LineNr::ZERO, BLN_LISTED) else {
            semsg!("Failed to create buffer for stdin");
            return;
        };
        let initial_buf_handle: Handle = Buf::current().handle();
        set_curbuf(stdin_buf, BufAction::Goto, false);
        let flags = ReadFlags::NEW | ReadFlags::STDIN;
        if has_stdin() {
            let _ = readfile_named(
                None,
                None,
                LineNr::ZERO,
                0,
                MAXLNUM.get(),
                None,
                flags,
                true,
            );
        }
        let stdin_buf_handle: Handle = stdin_buf.handle();
        let stdin_buf_empty = buf_is_empty(Buf::current());

        // Done as commands rather than calls so the autocommands and the
        // window bookkeeping happen as they would for the user.
        let cmd = format!("silent! buffer {initial_buf_handle}");
        let _ = do_cmdline_cmd(&cstr::owned(cmd.as_bytes()));
        if stdin_buf_empty {
            let cmd = format!("silent! bwipeout! {stdin_buf_handle}");
            let _ = do_cmdline_cmd(&cstr::owned(cmd.as_bytes()));
        }
    } else {
        set_buflisted(true);
        let _ = open_buffer(has_stdin(), None, ReadFlags::NONE);
        if buf_is_empty(Buf::current()) && Buf::current().b_next().is_some() {
            let _ = do_cmdline_cmd(c"silent! bnext");
            let _ = do_cmdline_cmd(c"silent! bwipeout 1");
        }
    }

    NO_WAIT_RETURN.set(0);
    MSG_DIDANY.set(save_msg_didany);
    time_msg_at(c"reading stdin");
    check_swap_exists_action();
}

/// How many times the "open a buffer for every window" loop below may start
/// over before giving up. An autocommand that keeps splitting would otherwise
/// keep it going forever.
const MAX_WINDOW_PASSES: c_int = 1000;

/// Make the windows and tab pages the command line asked for, and give every
/// one of them a buffer.
///
/// The window and buffer lists are global and may be rearranged by the
/// autocommands the buffer loading fires.
pub(crate) fn create_windows(parm: &mut MainParams) {
    if parm.window_count == -1 {
        // Not set: one window.
        parm.window_count = 1;
    }
    if parm.window_count == 0 {
        // `-o`/`-O`/`-p` with no count: one per file.
        parm.window_count = alist_count(ArgListId::GLOBAL);
    }
    if parm.window_count > 1 {
        // Leave the layout alone if a vimrc command already split it.
        if parm.window_layout == 0 {
            parm.window_layout = WIN_HOR.cast_signed();
        }
        if parm.window_layout == WIN_TABS.cast_signed() {
            parm.window_count = make_tabpages(parm.window_count);
            time_msg_at(c"making tab pages");
        } else if first_win().next().is_none_or(|next| next.w_floating()) {
            let (count, vertical) = (
                parm.window_count,
                parm.window_layout == WIN_VER.cast_signed(),
            );
            parm.window_count = make_windows(count, vertical);
            time_msg_at(c"making windows");
        } else {
            parm.window_count = win_count();
        }
    } else {
        parm.window_count = 1;
    }

    if RECOVERYMODE.get() {
        MSG_SCROLL.set(1);
        ml_recover(true);
        if !Buf::current().ml().is_open() {
            // Recovery failed; there is nothing to edit.
            getout(1);
        }
        do_modelines(OptionSetFlags::NONE);
        return;
    }

    // Open a buffer for the windows that do not have one yet. Commands in
    // the vimrc may have loaded a file or split the window, and an
    // autocommand may delete one while we walk -- hence the rewind.
    let quiet = Suppress::win_enter_leave_autocmds();
    // The window the startup scripts left current.
    let startup_curwin = Win::current();

    let mut dorewind = true;
    let mut passes = 0;
    while passes < MAX_WINDOW_PASSES {
        passes += 1;
        if dorewind {
            if parm.window_layout == WIN_TABS.cast_signed() {
                goto_tab_number(1);
            } else {
                first_win().make_current();
            }
        } else if parm.window_layout == WIN_TABS.cast_signed() {
            if TabPage::current().next().is_none() {
                break;
            }
            goto_tab_number(0);
        } else {
            let Some(next) = Win::current().next() else {
                break;
            };
            next.make_current();
        }
        dorewind = false;
        Win::current().buffer().make_current();

        if !Buf::current().ml().is_open() {
            if p_fdls() >= 0 as OptInt {
                Win::current().set_wo_fdl(p_fdls());
            }
            // Ask, rather than print, if the swap file is in the way.
            SWAP_EXISTS_ACTION.set(SEA_DIALOG);
            set_buflisted(true);
            let _ = open_buffer(false, None, ReadFlags::NONE);

            if SWAP_EXISTS_ACTION.get() == SEA_QUIT {
                if GOT_INT.get() || only_one_window() {
                    quit_on_swap_exists(true);
                }
                // The window cannot be closed here without disturbing
                // what comes next: clear the name and mark the argument
                // index so it is deleted later.
                let _ = Buf::current().set_name(None, None, false);
                Win::current().set_w_arg_idx(-1);
                SWAP_EXISTS_ACTION.set(SEA_NONE);
            } else {
                handle_swap_exists(None);
            }
            // The lists may have moved under us.
            dorewind = true;
        }

        os_breakcheck();
        if GOT_INT.get() {
            // Interrupt the file loading, not the rest of the startup.
            break;
        }
    }

    if parm.window_layout == WIN_TABS.cast_signed() {
        goto_tab_number(1);
    } else if parm.window_count > 1 || !win_valid(startup_curwin.id()) {
        // -o/-O, or the scripts' window was closed: the first window.
        first_win().make_current();
    } else {
        // Keep the window the startup scripts chose (`nvim_open_win()` with
        // `enter=false` must not move focus).
        startup_curwin.make_current();
    }
    Win::current().buffer().make_current();
    drop(quiet);
}

/// Load the remaining file arguments into the windows [`create_windows`]
/// made, and leave the cursor in the first non-preview one.
///
/// The window list is global and `do_ecmd` may close windows through
/// autocommands.
pub(crate) fn edit_buffers(parm: &MainParams) {
    let no_enter = Suppress::win_enter_autocmds();
    let no_leave = Suppress::win_leave_autocmds();

    // `create_windows` marks a window whose file could not be opened.
    let mut advance = true;
    if Win::current().w_arg_idx() == -1 {
        let _ = win_close(Win::current(), true, false);
        advance = false;
    }

    // 'shortmess' with F added, saved for restoring after the tab pages
    // are filled: the per-file messages are noise when there are many.
    let mut p_shm_save: Option<CString> = None;

    let mut arg_idx: c_int = 1;
    for i in 1..parm.window_count {
        if Win::current().w_arg_idx() == -1 {
            arg_idx += 1;
            let _ = win_close(Win::current(), true, false);
            advance = false;
            continue;
        }

        if advance {
            if parm.window_layout == WIN_TABS.cast_signed() {
                if TabPage::current().next().is_none() {
                    break;
                }
                goto_tab_number(0);
                if i == 1 {
                    p_shm_save = Some(p_shm(CStr::to_owned));
                    let mut shm = b"F".to_vec();
                    p_shm(|value| shm.extend_from_slice(value.to_bytes()));
                    set_shortmess(&cstr::owned(&shm));
                }
            } else {
                let Some(next) = Win::current().next() else {
                    break;
                };
                win_enter(next, false);
            }
        }
        advance = true;

        // Only load a file into a window that is still showing the first
        // window's buffer, or an unnamed one.
        if first_win().w_buffer().is_current() || Buf::current().read().name.full().is_none() {
            Win::current().set_w_arg_idx(arg_idx);
            SWAP_EXISTS_DID_QUIT.set(false);
            // A copy: the edit's autocommands may change the argument list.
            let name = arg_name(ArgListId::GLOBAL, arg_idx);
            let (last, hide) = (newlnum::LASTL as LineNr, EcmdFlags::HIDE);
            let win = Win::current().id();
            let name = name.as_ref().map(XString::as_cstr);
            let _ = do_ecmd(None, name, None, None, last, hide, Some(win));
            if SWAP_EXISTS_DID_QUIT.get() {
                if GOT_INT.get() || only_one_window() {
                    quit_on_swap_exists(true);
                }
                let _ = win_close(Win::current(), true, false);
                advance = false;
            }
            if arg_idx == alist_count(ArgListId::GLOBAL) - 1 {
                ARG_HAD_LAST.set(true);
            }
            arg_idx += 1;
        }

        os_breakcheck();
        if GOT_INT.get() {
            break;
        }
    }

    if let Some(saved) = p_shm_save {
        set_shortmess(&saved);
    }

    if parm.window_layout == WIN_TABS.cast_signed() {
        goto_tab_number(1);
    }
    // The release order is load-bearing: entering the first non-preview
    // window below fires `WinEnter`/`BufEnter` but still no `WinLeave`.
    drop(no_enter);

    // Start in the current window (the first one with -o/-O) that is not a
    // preview.
    let mut win = if parm.window_count > 1 {
        first_win()
    } else {
        Win::current()
    };
    while win.wo_pvw() {
        let Some(next) = win.next() else {
            win = first_win();
            break;
        };
        win = next;
    }
    win_enter(win, false);
    drop(no_leave);

    time_msg_at(c"editing files in windows");
    if parm.window_count > 1 && parm.window_layout != WIN_TABS.cast_signed() {
        win_equal(Win::current_or_none(), false, b'b');
    }
}

/// Set 'shortmess' to `value`, reporting an error the way `:set` would.
fn set_shortmess(value: &CStr) {
    set_option_value_give_err(
        OPT_SHORTMESS,
        OptVal::from_cstr(value),
        OptionSetFlags::NONE,
    );
}

/// Act on the ATTENTION prompt's answer after a buffer was loaded.
pub(crate) fn check_swap_exists_action() {
    if SWAP_EXISTS_ACTION.get() == SEA_QUIT {
        quit_on_swap_exists(false);
    }
    handle_swap_exists(None);
}

/// The first window of the current tab page, which exists from the moment
/// startup makes it until exit.
fn first_win() -> Win {
    first_window().expect("the editor always has a window")
}
