//! Leaving: a window, a tab page, a buffer, or the editor.
//!
//! Every quit is two questions asked in order. First, may we leave at all
//! — QuitPre and ExitPre autocommands run here and may close the window
//! under us, so everything is re-validated afterwards. Second, is anything
//! unsaved — which may put a dialog up, which may itself change the answer
//! to the first question.
//!
//! `exiting` is set *before* the checks and put back by `not_exiting` when
//! any of them refuses, because the checks themselves look at it.
#![forbid(unsafe_code)]

use crate::autocmd::apply_autocmds_win;
use crate::autocmd::defs::AutoEvent;
use crate::autocmd::fire_autocmds;
use crate::buffer::DOBUF_DEL;
use crate::buffer::DOBUF_UNLOAD;
use crate::buffer::DOBUF_WIPE;
use crate::ex_cmds2::CCGD_AW;
use crate::ex_cmds2::CCGD_EXCMD;
use crate::ex_cmds2::CCGD_FORCEIT;
use crate::message::emsg;
use crate::os::cshim::gettext;
use crate::types::CmdIdx;
use crate::winlayer::TabPage;
use core::ffi::CStr;
use core::ffi::c_int;

use crate::autocmd::may_trigger_vim_suspend_resume;
use crate::context::is_ctx_win;

use crate::buffer::{BufRef, do_bufdel, no_write_message};

use crate::eval::vars::{set_vim_var_string, with_vim_var_str};

use crate::ex_cmds::do_write;
use crate::ex_cmds2::{autowrite_all, check_changed, dialog_changed};

use crate::ex_docmd::argopt::get_tabpage_arg;

use crate::ex_docmd::{EXIT_FAILURE, cmdmod_has};

use crate::input::beep_flush;
use crate::keycodes::SpecialKey;
use crate::message::E_AUTOCMD_CLOSE;
use crate::option::vars::{p_awa, p_confirm, p_write};
use crate::startup::EXITING;
use crate::types::Key;
use crate::winlayer::graph::{CMDWIN_RESULT, CMDWIN_TYPE, FIRSTWIN, LASTWIN, TOPFRAME};

use crate::message::msg;

use crate::types::ApiString;
use crate::types::{CmdModFlags, ExArg, Failed, Integer, LineNr, Vv};
use crate::ui::{ui_call_error_exit, ui_call_suspend, ui_flush};
use crate::undo::{buf_is_changed, curbuf_is_changed};

use crate::window::{
    find_tabpage, goto_tabpage, trigger_tabclosedpre, valid_tabpage, win_close, win_close_othertab,
    win_goto, win_valid, window_layout_locked,
};

use crate::winlayer::{Buf, Win, WinId, first_tab, first_window, last_window, tabs, windows};

/// `:bdelete`, `:bwipeout` and `:bunload`.
pub(crate) fn ex_bunload(excmd: &mut ExArg) {
    let idx = excmd.cmdidx;
    let action = if idx == CmdIdx::bdelete {
        DOBUF_DEL
    } else if idx == CmdIdx::bwipeout {
        DOBUF_WIPE
    } else {
        DOBUF_UNLOAD
    } as c_int;
    excmd.errmsg = do_bufdel(
        action,
        excmd.line.cstr_from(excmd.line.arg),
        excmd.addr_count,
        excmd.number1,
        excmd.number2,
        c_int::from(excmd.forceit),
    );
}

/// Run QuitPre, and ExitPre when this really is the last window.
///
/// Answers `true` when the quit must be abandoned. An autocommand can
/// close the window, lock the buffer or start a text operation, so both
/// events are followed by the same three-part re-validation.
pub(crate) fn before_quit_autocmds(window: Win, quit_all: bool, forceit: bool) -> bool {
    // `v:exitreason` is set for the autocommands to read, and cleared
    // again if the quit does not happen.
    if with_vim_var_str(Vv::Exitreason, CStr::is_empty) {
        set_vim_var_string(Vv::Exitreason, Some(b"quit"));
    }
    let name = None;
    apply_autocmds_win(
        AutoEvent::QuitPre,
        name.clone(),
        name,
        false,
        window.buffer_or_none(),
        Some(window),
    );
    // The buffer is read *through* `window`, and only after `win_valid`
    // has said `window` is still there — QuitPre may have closed it.
    if quit_was_cancelled(window.id(), || window.buffer()) {
        return true;
    }

    // ExitPre is only for a quit that would end the process.
    if quit_all || may_leave(forceit) && only_one_window() {
        fire_autocmds(AutoEvent::ExitPre, false, Buf::current_or_none());
        if quit_was_cancelled(window.id(), Buf::current) {
            return true;
        }
    }
    false
}

/// Did an autocommand make the quit impossible — by closing the window,
/// locking the buffer, or starting something that must finish first?
///
/// **`buf` is a closure, and that is load-bearing.** The C's
/// `!win_valid(wp) || curbuf_locked() || (wp->w_buffer->…)` reads the
/// buffer only when the first two tests are false, because a QuitPre
/// autocommand may have closed `window` — and an *argument* would be evaluated
/// before the call, which is a use-after-free ASan catches on
/// `test_tabpage`.
fn quit_was_cancelled(window: WinId, buf: impl FnOnce() -> Buf) -> bool {
    if win_valid(window) && !curbuf_locked() {
        let buf = buf();
        if !(buf.b_nwindows() == 1 && buf.b_locked() > 0) {
            return false;
        }
    }
    set_vim_var_string(Vv::Exitreason, None);
    true
}

/// `:quit`.
pub(crate) fn ex_quit(excmd: &mut ExArg) {
    if CMDWIN_TYPE.get() != 0 {
        // In the command-line window, `:q` closes that instead.
        CMDWIN_RESULT.set(Key::CTRL_C);
        return;
    }
    if text_locked() {
        text_locked_msg();
        return;
    }
    let wp = if excmd.addr_count > 0 {
        window_at(excmd.number2)
    } else {
        Win::current_or_none()
    };
    if curbuf_locked() {
        return;
    }
    let wp = wp.expect("`:quit` resolves to a window");
    if before_quit_autocmds(wp, false, excmd.forceit) {
        return;
    }

    let save_exiting = EXITING.get();
    if may_leave(excmd.forceit) && only_one_window() {
        EXITING.set(true);
    }
    // The three refusals: unsaved changes in this buffer, files left in
    // the argument list, unsaved changes anywhere else.
    if !buf_hide(wp.buffer())
        && check_changed(
            wp.buffer(),
            (if p_awa() { CCGD_AW } else { 0 })
                | (if excmd.forceit { CCGD_FORCEIT } else { 0 })
                | CCGD_EXCMD,
        )
        || check_more(excmd.forceit).is_err()
        || only_one_window() && check_changed_any(excmd.forceit, true)
    {
        not_exiting(save_exiting);
        return;
    }
    // `:1quit` with one window open closes the window rather than
    // exiting; a bare `:quit` exits.
    if only_one_window() && (FIRSTWIN.get() == LASTWIN.get() || excmd.addr_count == 0) {
        getout(0);
    }
    not_exiting(save_exiting);
    let free_buf = !buf_hide(wp.buffer()) || excmd.forceit;
    let _ = win_close(wp, free_buf, excmd.forceit);
}

/// The `nr`'th window of the current tab page, clamped to the last one.
fn window_at(nr: i32) -> Option<Win> {
    let mut wp = first_win();
    let mut n = nr;
    while let Some(next) = wp.next() {
        n -= 1;
        if n <= 0 {
            break;
        }
        wp = next;
    }
    Some(wp)
}

/// The head of the current tab page's window list, which exists from
/// startup to exit — upstream dereferences `FIRSTWIN` here unguarded.
fn first_win() -> Win {
    first_window().expect("the editor always has a window")
}

/// `:cquit` — exit with a status, never returning.
///
/// The signature still says `()` because the command table holds one fn
/// pointer type and a `-> !` fn item does not coerce to it.
pub(crate) fn ex_cquit(excmd: &mut ExArg) {
    let status = if excmd.addr_count > 0 {
        excmd.number2
    } else {
        EXIT_FAILURE
    };
    // Tell the UI *why* the process is about to vanish, before it does.
    ui_call_error_exit(Integer::from(status), ApiString::NULL);
    getout(status);
}

/// The checks `:qall`, `:xall` and `:wqall` share before any of them
/// starts writing.
pub fn before_quit_all(excmd: &mut ExArg) -> Result<(), Failed> {
    if CMDWIN_TYPE.get() != 0 {
        CMDWIN_RESULT.set(Key::from(if excmd.forceit {
            SpecialKey::Xf1
        } else {
            SpecialKey::Xf2
        }));
        return Err(Failed);
    }
    if text_locked() {
        text_locked_msg();
        return Err(Failed);
    }
    if before_quit_autocmds(Win::current(), true, excmd.forceit) {
        return Err(Failed);
    }
    Ok(())
}

/// `:qall`.
pub(crate) fn ex_quitall(excmd: &mut ExArg) {
    if before_quit_all(excmd).is_err() {
        return;
    }
    let save_exiting = EXITING.get();
    EXITING.set(true);
    if excmd.forceit || !check_changed_any(false, false) {
        getout(0);
    }
    not_exiting(save_exiting);
}

/// `:close`.
pub(crate) fn ex_close(excmd: &mut ExArg) {
    if CMDWIN_TYPE.get() != 0 {
        CMDWIN_RESULT.set(Key::CTRL_C);
        return;
    }
    if text_locked() || curbuf_locked() {
        return;
    }
    let win = if excmd.addr_count == 0 {
        Win::current()
    } else {
        numbered_window(excmd.number2)
    };
    ex_win_close(c_int::from(excmd.forceit), win, None);
}

/// The window with this number in the current tab page, or the last one.
///
/// Unlike `window_at`, this counts from one and falls back to `lastwin`
/// rather than stopping at the end.
fn numbered_window(nr: i32) -> Win {
    let mut winnr = 0;
    for wp in windows() {
        winnr += 1;
        if LineNr::new(winnr) == LineNr::new(nr) {
            return wp;
        }
    }
    last_window().expect("the editor always has a window")
}

/// `:pclose` — close the preview window, wherever it is.
pub(crate) fn ex_pclose(excmd: &mut ExArg) {
    for win in windows() {
        if win.wo_pvw() != 0 {
            ex_win_close(c_int::from(excmd.forceit), win, None);
            return;
        }
    }
}

/// Close one window, asking about unsaved changes first.
///
/// `tabpage` is the tab page the window belongs to, or null for this one; a
/// window in another tab page cannot simply be entered, so it takes the
/// other close path.
pub(crate) fn ex_win_close(forceit: c_int, win: Win, tabpage: Option<TabPage>) {
    let w = win;
    if is_ctx_win(win) {
        emsg(gettext(E_AUTOCMD_CLOSE));
        return;
    }
    // A floating window is not part of the layout, so a locked layout
    // does not protect it.
    if !win.w_floating() && window_layout_locked(CmdIdx::close) {
        return;
    }

    // The window's buffer, held rather than re-derived: `dialog_changed`
    // below runs autocommands that can wipe it, and upstream reads the
    // address on regardless (`buf_hide(buf)` at the bottom).
    let mut buffer = win.buffer_or_none();
    // Only the last window on a changed buffer has to ask.
    let mut need_hide = buffer.is_some_and(|b| buf_is_changed(b) && b.b_nwindows() <= 1);
    if need_hide && !buffer.is_some_and(buf_hide) && forceit == 0 {
        if (p_confirm() || cmdmod_has(CmdModFlags::CONFIRM)) && p_write() {
            let bufref = BufRef::of_opt(buffer);
            dialog_changed(
                buffer.expect("need_hide is only set for an existing buffer"),
                false,
            );
            // The dialog may have wiped the buffer, or written it.
            buffer = bufref.get();
            if buffer.is_some_and(buf_is_changed) {
                return;
            }
            need_hide = false;
        } else {
            no_write_message();
            return;
        }
    }

    // A wiped buffer is not one to free again, so `hide` stays false.
    let hide = !need_hide && buffer.is_some_and(|b| !buf_hide(b));
    match tabpage {
        None => {
            let _ = win_close(w, hide, forceit != 0);
        }
        Some(tp) => {
            let _ = win_close_othertab(win, hide, tp, forceit != 0);
        }
    }
}

/// `:tabclose`.
pub(crate) fn ex_tabclose(excmd: &mut ExArg) {
    if CMDWIN_TYPE.get() != 0 {
        CMDWIN_RESULT.set(Key::from(SpecialKey::Ignore));
        return;
    }
    if only_tab() {
        emsg(gettext(c"E784: Cannot close last tab page"));
        return;
    }
    if window_layout_locked(CmdIdx::tabclose) {
        return;
    }
    let tab_number = get_tabpage_arg(excmd);
    if excmd.errmsg.is_some() {
        return;
    }
    let tp = find_tabpage(tab_number);
    if tp.is_none() {
        beep_flush();
        return;
    }
    if tp != TabPage::current_or_none() {
        tabpage_close_other(tp.expect("a live handle"), c_int::from(excmd.forceit));
    } else if !text_locked() && !curbuf_locked() {
        tabpage_close(c_int::from(excmd.forceit));
    }
}

/// `:tabonly`.
pub(crate) fn ex_tabonly(excmd: &mut ExArg) {
    if CMDWIN_TYPE.get() != 0 {
        CMDWIN_RESULT.set(Key::from(SpecialKey::Ignore));
        return;
    }
    if only_tab() {
        msg(gettext(c"Already only one tab page"), 0);
        return;
    }
    if window_layout_locked(CmdIdx::tabonly) {
        return;
    }
    let tab_number = get_tabpage_arg(excmd);
    if excmd.errmsg.is_some() {
        return;
    }
    goto_tabpage(tab_number);

    // Close the first tab page that is not this one, and start again —
    // closing one may close others through autocommands, so the list
    // has to be walked from the top each time. The counter is a guard
    // against a tab page that refuses to close.
    let mut done = 0;
    while done < 1000 {
        for tp in tabs() {
            if tp.tp_topframe() != TOPFRAME.get() {
                tabpage_close_other(tp, c_int::from(excmd.forceit));
                if valid_tabpage(tp.id()) {
                    done = 1000;
                }
                break;
            }
        }
        debug_assert!(first_tab().is_some());
        if only_tab() {
            break;
        }
        done += 1;
    }
}

/// Close the current tab page, by closing every window in it.
pub fn tabpage_close(forceit: c_int) {
    if window_layout_locked(CmdIdx::tabclose) {
        return;
    }
    trigger_tabclosedpre(TabPage::current());
    // The flag stops the per-window closes triggering TabClosedPre
    // again; it is cleared only if this is still the tab page it was
    // set on.
    TabPage::current().set_tp_did_tabclosedpre(true);
    let save_curtab = TabPage::current_raw();

    // A float that refuses to close (a changed buffer without `!`, the
    // autocommand window) stays current: the tab page stays too. Upstream
    // loops here for good.
    while Win::current().w_floating() {
        let float = Win::current();
        ex_win_close(forceit, float, None);
        if float.is_live() && float.is_current() {
            if TabPage::current_raw() == save_curtab {
                TabPage::current().set_tp_did_tabclosedpre(false);
            }
            return;
        }
    }
    if FIRSTWIN.get() != LASTWIN.get() {
        close_others(1, forceit, true);
    }
    if FIRSTWIN.get() == LASTWIN.get() {
        ex_win_close(forceit, Win::current(), None);
    }
    if TabPage::current_raw() == save_curtab {
        TabPage::current().set_tp_did_tabclosedpre(false);
    }
}

/// Close a tab page that is not the current one.
///
/// Its windows are closed from the last backwards; the loop stops as soon
/// as one refuses, which is what `tp_lastwin` not changing means.
pub fn tabpage_close_other(tabpage: TabPage, forceit: c_int) {
    debug_assert!(!tabpage.is_current(), "tabpage_close_other: tp != curtab");
    if window_layout_locked(CmdIdx::SIZE) {
        return;
    }
    trigger_tabclosedpre(tabpage);
    tabpage.set_tp_did_tabclosedpre(true);

    let mut done = 0;
    loop {
        done += 1;
        if done >= 1000 {
            break;
        }
        let wp = tabpage.tp_lastwin();
        // Autocommands (TabClosedPre above, WinClosed in a close) may have
        // entered the tab page being closed: abort then.
        if tabpage.is_current() {
            done = 1000;
            break;
        }
        if let Some(last) = wp.and_then(WinId::get) {
            ex_win_close(forceit, last, Some(tabpage));
        }
        if !valid_tabpage(tabpage.id()) {
            break;
        }
        if tabpage.tp_lastwin() == wp {
            // Nothing closed: give up.
            done = 1000;
            break;
        }
    }
    if done >= 1000 {
        tabpage.set_tp_did_tabclosedpre(false);
    }
}

/// `:only`.
pub(crate) fn ex_only(excmd: &mut ExArg) {
    if window_layout_locked(CmdIdx::only) {
        return;
    }
    if excmd.addr_count > 0 {
        let wp = window_at_stepwise(excmd.number2);
        if wp != Win::current_or_none() {
            win_goto(wp.expect("a live handle"));
        }
    }
    close_others(1, c_int::from(excmd.forceit), false);
}

/// The `nr`'th window, counting down rather than up.
///
/// `:1only` is the *current* window: the count is spent before the walk
/// starts, unlike `window_at`, which always steps at least once.
fn window_at_stepwise(nr: i32) -> Option<Win> {
    let mut wp = first_win();
    let mut n = nr;
    loop {
        n -= 1;
        let (true, Some(next)) = (n > 0, wp.next()) else {
            break;
        };
        wp = next;
    }
    Some(wp)
}

/// `:hide` used as a command rather than as a modifier.
pub(crate) fn ex_hide(excmd: &mut ExArg) {
    if excmd.skip {
        return;
    }
    let win = if excmd.addr_count == 0 {
        Win::current()
    } else {
        numbered_window(excmd.number2)
    };
    if !win.w_floating() && window_layout_locked(CmdIdx::hide) {
        return;
    }
    let _ = win_close(win, false, excmd.forceit);
}

/// `:stop` and `:suspend`.
pub(crate) fn ex_stop(excmd: &mut ExArg) {
    if !excmd.forceit {
        autowrite_all();
    }
    may_trigger_vim_suspend_resume(true);
    ui_call_suspend();
    ui_flush();
}

/// `:xit` and `:wq` — write, then quit.
pub(crate) fn ex_exit(excmd: &mut ExArg) {
    if CMDWIN_TYPE.get() != 0 {
        CMDWIN_RESULT.set(Key::CTRL_C);
        return;
    }
    if text_locked() {
        text_locked_msg();
        return;
    }
    let save_exiting = EXITING.get();
    if may_leave(excmd.forceit) && only_one_window() {
        EXITING.set(true);
    }
    // `:wq` always writes; `:x` only writes a changed buffer.
    if (excmd.cmdidx == CmdIdx::wq || curbuf_is_changed()) && do_write(excmd).is_err()
        || before_quit_autocmds(Win::current(), false, excmd.forceit)
        || check_more(excmd.forceit).is_err()
        || only_one_window() && check_changed_any(excmd.forceit, false)
    {
        not_exiting(save_exiting);
        return;
    }
    if only_one_window() {
        getout(0);
    }
    not_exiting(save_exiting);
    let _ = win_close(
        Win::current(),
        !buf_hide(Win::current().buffer()),
        excmd.forceit,
    );
}

/// Whether the editor has exactly one tab page. Upstream's
/// `FIRST_TABPAGE->tp_next == NULL`, which it writes out four times here.
fn only_tab() -> bool {
    first_tab().is_none_or(|tp| tp.next().is_none())
}

/// `buf_hide()` as checked code.
fn buf_hide(buffer: Buf) -> bool {
    crate::buffer::buf_hide(buffer)
}

/// `check_changed_any()` as checked code.
fn check_changed_any(hidden: bool, unload: bool) -> bool {
    crate::ex_cmds2::check_changed_any(hidden, unload)
}

/// Whether leaving would abandon no unedited argument-list file.
fn may_leave(forceit: bool) -> bool {
    crate::ex_docmd::argopt::unedited_files(forceit).is_none()
}

/// The refusal to leave such a file: E173, or the 'confirm' dialog's "No".
fn check_more(forceit: bool) -> Result<(), Failed> {
    crate::ex_docmd::argopt::check_more(forceit)
}

/// `close_others()` as checked code.
fn close_others(message: c_int, forceit: c_int, ignore_pinned: bool) {
    crate::window::close_others(message, forceit, ignore_pinned)
}

/// `curbuf_locked()` as checked code.
fn curbuf_locked() -> bool {
    crate::ex_getln::curbuf_locked()
}

/// `getout()` as checked code.
fn getout(exitval: c_int) -> ! {
    crate::startup::getout(exitval)
}

/// `not_exiting()` as checked code.
fn not_exiting(save_exiting: bool) {
    crate::ex_docmd::source::not_exiting(save_exiting)
}

/// `only_one_window()` as checked code.
fn only_one_window() -> bool {
    crate::window::only_one_window()
}

/// `text_locked()` as checked code.
fn text_locked() -> bool {
    crate::ex_getln::text_locked()
}

/// `text_locked_msg()` as checked code.
fn text_locked_msg() {
    crate::ex_getln::text_locked_msg()
}
