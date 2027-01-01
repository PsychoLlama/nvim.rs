//! `:argdo`, `:windo`, `:bufdo`, `:tabdo`, `:cdo`, `:ldo`, `:cfdo` and
//! `:lfdo`: run one ex command once per item of some list.
//!
//! The eight are one function with a dozen `eap->cmdidx ==` tests through
//! it. [`ListDo`] takes that decision once, at the top, so the walk below
//! reads as five cases rather than as a chain of command names; the cursor
//! it carries -- an argument index, a window, a tab page, a buffer, or a
//! quickfix index -- is whichever of `i`/`wp`/`tp`/`buf` that case uses.
//!
//! The whole point is that the command being run is arbitrary: it can wipe
//! the buffer, close the window, or leave the tab page the walk was standing
//! on. Every step therefore re-validates what it is about to touch and
//! stops rather than guess, which is why so much of [`listdo_walk`] is
//! `break`.
//!
//! Syntax autocommands are suppressed for the whole walk (skipping the
//! syntax file is a large speed improvement) and fired afterwards, once,
//! for the buffers that were loaded meanwhile.
//!
//! Original: `src/nvim/ex_cmds2.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use super::{buffers, check_changed};
use crate::arglist::{do_argfile, editing_arg_idx, wargcount};
use crate::autocmd::Fire;
use crate::autocmd::defs::AutoEvent;
use crate::autocmd::{au_event_disable, au_event_restore};
use crate::buffer::BufTarget;
use crate::buffer::{BufFlags, buf_hide, goto_buffer};
use crate::context::{CtxSwitch, CtxSwitchFlags};
use crate::ex_cmds2::CheckFlags;
use crate::ex_docmd::state::LISTCMD_BUSY;
use crate::ex_docmd::{DoCmdOpts, do_cmdline};
use crate::guard::Suppress;
use crate::input::state::GOT_INT;
use crate::mark::setpcmark;
use crate::memory::XString;
use crate::message::emsg;
use crate::narrow::{as_index, len_as_int};
use crate::normal::do_check_scrollbind;
use crate::optionstr::OptString;
use crate::os::libc::size_t;
use crate::quickfix::{ex_cc, ex_cnext, qf_get_cur_idx, qf_get_valid_size};
use crate::types::{CmdIdx, Handle};
use crate::types::{ExArg, Failed};
use crate::window::SplitFlags;
use crate::window::{goto_tab, valid_tab, valid_win, win_goto, win_split, win_valid};
use crate::winlayer::prev_window;
use crate::winlayer::{Buf, TabId, TabPage, Win, WinId, first_buffer, first_tab, first_window};
use core::ffi::{CStr, c_int};

/// Which list [`ex_listdo`] walks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ListDo {
    /// `:argdo` -- the argument list of the current window.
    Args,
    /// `:windo` -- the windows of the current tab page.
    Windows,
    /// `:tabdo` -- the tab pages.
    Tabs,
    /// `:bufdo` -- the listed buffers.
    Buffers,
    /// `:cdo`/`:cfdo`, or `:ldo`/`:lfdo` when `location` is set -- the
    /// entries of the quickfix or location list.
    Quickfix { location: bool },
}

impl ListDo {
    /// The eight commands the ex command table routes to [`ex_listdo`].
    /// Nothing else reaches it, so anything else is `None`.
    fn from_cmdidx(cmdidx: CmdIdx) -> Option<Self> {
        Some(match cmdidx {
            CmdIdx::argdo => Self::Args,
            CmdIdx::windo => Self::Windows,
            CmdIdx::tabdo => Self::Tabs,
            CmdIdx::bufdo => Self::Buffers,
            CmdIdx::cdo | CmdIdx::cfdo => Self::Quickfix { location: false },
            CmdIdx::ldo | CmdIdx::lfdo => Self::Quickfix { location: true },
            _ => return None,
        })
    }

    /// Whether the walk changes which buffer a window shows. `:windo` and
    /// `:tabdo` only move between existing windows.
    fn changes_buffer(self) -> bool {
        !matches!(self, Self::Windows | Self::Tabs)
    }
}

/// `:argdo`, `:windo`, `:bufdo`, `:tabdo`, `:cdo`, `:ldo`, `:cfdo` and
/// `:lfdo`.
pub(crate) fn ex_listdo(excmd: &mut ExArg) {
    let (cmdidx, forceit) = (excmd.cmdidx, excmd.forceit);
    let Some(list) = ListDo::from_cmdidx(cmdidx) else {
        return;
    };
    if leave_winfixbuf(list, forceit).is_err() {
        return;
    }

    // Temporarily override ShmFlag::OVER and ShmFlag::OVERALL so that a file message
    // does not overwrite output from the command.
    let keep_messages = Suppress::message_overwrite();

    // Don't run Syntax autocommands: skipping the syntax file is a large
    // speed improvement.
    let mut save_ei = None;
    if list.changes_buffer() {
        save_ei = Some(au_event_disable(c",Syntax"));
        for buf in buffers() {
            buf.edit().b_flags -= BufFlags::SYN_SET;
        }
    }

    let may_run = !list.changes_buffer()
        || buf_hide(Buf::current())
        || !check_changed(
            Buf::current(),
            CheckFlags::AUTOWRITE | CheckFlags::FORCEIT.when(forceit) | CheckFlags::EXCMD,
        );
    if may_run {
        listdo_walk(excmd, list);
    }

    drop(keep_messages);
    if save_ei.is_some() {
        restore_syntax_events(save_ei);
    }
}

/// A walk that changes buffers cannot start in a 'winfixbuf' window: move to
/// one without it, splitting if there is none. A refusal -- the command
/// must not run at all -- has been said.
fn leave_winfixbuf(list: ListDo, forceit: bool) -> Result<(), Failed> {
    const E_WINFIXBUF: &CStr = c"E1513: Cannot switch buffer. 'winfixbuf' is enabled";
    // `:windo` and `:tabdo` only visit existing windows and tab pages; they
    // don't change the current window's buffer, so they need not escape a
    // 'winfixbuf' window with a split (vim 9.2.0702).
    if !Win::current().wo_wfb() || matches!(list, ListDo::Windows | ListDo::Tabs) {
        return Ok(());
    }
    if list == (ListDo::Quickfix { location: true }) && !forceit {
        // ":ldo" would have to leave the location list's own window.
        emsg(E_WINFIXBUF);
        return Err(Failed);
    }
    if let Some(prev) = prev_window().filter(|p| win_valid(p.id()) && !p.wo_wfb()) {
        win_goto(prev);
    }
    if Win::current().wo_wfb() {
        // The new window is 'nowinfixbuf' and becomes the current one.
        let _ = win_split(0, SplitFlags::NONE);
        if Win::current().wo_wfb() {
            // Autocommands set 'winfixbuf', or sent us to another window
            // that has it set, or the split failed. Give up.
            emsg(E_WINFIXBUF);
            return Err(Failed);
        }
    }
    Ok(())
}

/// Position the walk at `args.number1`, then run `args.arg` once per item
/// until the list runs out, the range does, or something goes wrong.
fn listdo_walk(excmd: &mut ExArg, list: ListDo) {
    let mut i: c_int = 0;
    // Start at the eap->line1'th argument/window/tab page.
    // Identities, not addresses: the command run for each entry can close the
    // window or tab page the walk is standing on, and the next round asks
    // whether it is still there.
    let mut wp = first_window().map(Win::id);
    let mut tp = first_tab().map(TabPage::id);
    match list {
        ListDo::Windows => {
            while let Some(cur) = wp.and_then(WinId::get).filter(|_| i + 1 < excmd.number1) {
                i += 1;
                wp = cur.next().map(Win::id);
            }
        }
        ListDo::Tabs => {
            while let Some(cur) = tp.and_then(TabId::get).filter(|_| i + 1 < excmd.number1) {
                i += 1;
                tp = cur.next().map(TabPage::id);
            }
        }
        ListDo::Args => i = excmd.number1 - 1,
        _ => {}
    }

    // Upstream's `buf`, which only ever says whether there is anything to
    // walk.
    let mut buf = Some(Buf::current());
    let mut qf_size: size_t = 0;
    match list {
        ListDo::Buffers => {
            // Advance to the first listed buffer after "eap->line1".
            let mut cur = first_buffer();
            let unlisted = |b: &Buf| b.handle().get() < excmd.number1 || !b.b_p_bl();
            while let Some(b) = cur.filter(unlisted) {
                if b.handle().get() > excmd.number2 {
                    cur = None;
                    break;
                }
                cur = b.next();
            }
            buf = cur;
            if let Some(first) = buf {
                goto_buffer(excmd, BufTarget::Number(first.handle().get()));
            }
        }
        ListDo::Quickfix { .. } => {
            qf_size = qf_get_valid_size(excmd.cmdidx);
            debug_assert!(excmd.number1 >= 0, "eap->line1 >= 0");
            if qf_size == 0 || usize::try_from(excmd.number1).unwrap_or(0) > qf_size {
                buf = None;
            } else {
                ex_cc(excmd);
                buf = Some(Buf::current());
                i = excmd.number1 - 1;
                if excmd.addr_count <= 0 {
                    // Default to every quickfix/location list entry.
                    excmd.number2 = len_as_int(qf_size);
                }
            }
        }
        // `:argdo`, `:windo` and `:tabdo` set the previous-context mark
        // instead: they are not going anywhere on their own.
        _ => setpcmark(),
    }

    // Avoids setting the previous-context mark for every step below.
    LISTCMD_BUSY.set(true);
    let mut next_fnum: c_int = 0;
    while !GOT_INT.get() && buf.is_some() {
        let mut execute = true;
        match list {
            ListDo::Args => {
                // Go to argument "i".
                if i == wargcount(Win::current()) {
                    break;
                }
                // Don't call `do_argfile` when already there, it would
                // try reloading the file.
                if Win::current().w_arg_idx() != i || !editing_arg_idx(Win::current()) {
                    do_argfile(excmd, i);
                }
                if Win::current().w_arg_idx() != i {
                    break;
                }
            }
            ListDo::Windows => {
                // Go to window "wp".
                let Some(cur) = wp.and_then(valid_win) else {
                    break;
                };
                execute =
                    !cur.w_floating() || (!cur.config_hide() && cur.read().w_config.focusable);
                if execute {
                    win_goto(cur);
                    if Win::current_raw() != cur.raw() {
                        // Something must be wrong.
                        break;
                    }
                }
                wp = cur.next().map(Win::id);
            }
            ListDo::Tabs => {
                // Go to tab page "tp".
                let Some(cur) = tp.and_then(valid_tab) else {
                    break;
                };
                let id = cur.id();
                goto_tab(cur, true, true);
                // An autocommand may have closed it.
                let Some(cur) = valid_tab(id) else {
                    break;
                };
                tp = cur.next().map(TabPage::id);
            }
            ListDo::Buffers => {
                // Remember the number of the next listed buffer, in case
                // ":bwipe" is used or autocommands do something strange.
                next_fnum = core::iter::successors(Buf::current().next(), |b| b.next())
                    .find(|b| b.b_p_bl())
                    .map_or(-1, |b| b.handle().get());
            }
            ListDo::Quickfix { .. } => {}
        }

        i += 1;
        if execute {
            let flags = DoCmdOpts::VERBOSE | DoCmdOpts::NOWAIT;
            let (line, source) = excmd.line_and_source();
            let _ = do_cmdline(Some(line.arg()), source, flags);
        }

        match list {
            ListDo::Buffers => {
                // Done?
                if next_fnum < 0 || next_fnum > excmd.number2 {
                    break;
                }
                // Does the buffer still exist?
                if !buffers().any(|bp| bp.handle() == Handle::new(next_fnum)) {
                    break;
                }
                goto_buffer(excmd, BufTarget::Number(next_fnum));
                // If autocommands took us elsewhere, quit here.
                if Buf::current().handle() != Handle::new(next_fnum) {
                    break;
                }
            }
            ListDo::Quickfix { .. } => {
                debug_assert!(i >= 0, "i >= 0");
                if as_index(i) >= qf_size || i >= excmd.number2 {
                    break;
                }
                let qf_idx = qf_get_cur_idx(excmd.cmdidx);
                ex_cnext(excmd);
                // If jumping to the next quickfix entry fails, quit here.
                if qf_get_cur_idx(excmd.cmdidx) == qf_idx {
                    break;
                }
            }
            ListDo::Windows => {
                if execute {
                    // The cursor may have moved.
                    Win::current().validate_cursor();
                    // Required when 'scrollbind' has been set.
                    if Win::current().wo_scb() {
                        do_check_scrollbind(true);
                    }
                }
                if i + 1 > excmd.number2 {
                    break;
                }
            }
            ListDo::Tabs => {
                if i + 1 > excmd.number2 {
                    break;
                }
            }
            ListDo::Args => {
                if i >= excmd.number2 {
                    break;
                }
            }
        }
    }
    LISTCMD_BUSY.set(false);
}

/// Put the Syntax event back and fire it for the buffers that were opened
/// while it was suppressed.
///
/// an autocommand can do anything to the buffer list, so the walk starts
/// over whenever it has run.
fn restore_syntax_events(save_ei: Option<XString>) {
    au_event_restore(save_ei);

    let mut cur = first_buffer();
    while let Some(buf) = cur {
        let mut bnext = buf.next();
        if buf.b_nwindows() > 0 && buf.b_flags().has(BufFlags::SYN_SET) {
            buf.edit().b_flags -= BufFlags::SYN_SET;
            // Read before the switch: the autocommands may change either.
            let (syn, name) = (
                Some(buf.read().b_p_syn.get()),
                buf.read().name.shown().map(XString::from_cstr),
            );
            if buf.raw() == Buf::current_raw() {
                let current = Buf::current_or_none();
                Fire::new(AutoEvent::Syntax, current)
                    .pattern(syn)
                    .afile(name)
                    .force(true)
                    .run();
            } else {
                let entered = CtxSwitch::to_buf(buf, CtxSwitchFlags::NONE);
                Fire::new(AutoEvent::Syntax, buf)
                    .pattern(syn)
                    .afile(name)
                    .force(true)
                    .run();
                drop(entered);
            }
            // Start over, in case autocommands messed things up.
            bnext = first_buffer();
        }
        cur = bnext;
    }
}
