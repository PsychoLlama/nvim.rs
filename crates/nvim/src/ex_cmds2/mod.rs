//! The ex commands that did not fit anywhere else: the script-host shims,
//! the "may I abandon this buffer" family, `:argdo` and its seven siblings,
//! `:compiler`, `:checktime` and `:drop`.
//!
//! Two groups carry the weight of the file.
//!
//! **Abandoning a changed buffer.** [`check_changed`] answers "is this
//! buffer modified in a way that forbids leaving it", and everything that
//! wants to leave one -- `:quit`, `:edit`, `:bdelete`, closing a window --
//! routes through that answer. With 'confirm' (or the `:confirm` modifier)
//! the answer comes from a dialog instead ([`dialog_changed`]), which may
//! write the file, write *every* file, or mark them all unchanged.
//! [`check_changed_any`] is the `:qall` form: it orders the buffers
//! most-interesting-first -- the current buffer, then the current tab
//! page's, then the other tab pages', then the rest -- and reports on the
//! first one that says no, making it current so the user can see it.
//!
//! **`:argdo` and friends.** [`ex_listdo`] runs one command once per
//! argument, window, tab page, buffer or quickfix entry. Upstream tells the
//! eight commands apart by comparing `eap->cmdidx` against a `CMD_*`
//! constant at a dozen separate points; [`ListDo`] makes that decision once,
//! at the top, and the rest of the walk asks the enum.
//!
//! The walks over the editor's lists run arbitrary commands, which can
//! delete the buffer, window or tab page being walked; every step re-reads
//! what it is about to touch rather than holding it across a command.
//!
//! What the contract does *not* buy is stability. Nearly everything here can
//! run autocommands -- a write, a buffer switch, the command `:argdo` was
//! given -- and an autocommand can delete the very buffer under examination.
//! So the `BufferRef` re-checks that follow such a call are load-bearing, and
//! a walk that a callee can invalidate restarts from `FIRSTBUF` instead of
//! trusting the `b_next` it read before. [`buffers`] and its two siblings
//! are only for the walks where that cannot happen.
//!
//! Original: `src/nvim/ex_cmds2.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

mod listdo;

use crate::arglist::{ex_all, ex_rewind, set_arglist, warg_fnum};
use crate::buffer::{
    BufRef, buf_hide, buf_is_dontwrite, buf_set_name, buf_spname_owned, find_buf, no_write_message,
    no_write_message_nobang, set_curbuf,
};
use crate::bufwrite::{WriteName, WriteRequest};
use crate::change::unchanged;
use crate::channel::channel_job_running;
use crate::dialog::{Answer, DialogKind};
use crate::dialog::{vim_dialog_yesnoallcancel, vim_dialog_yesnocancel};
use crate::drawscreen::state::CMDLINE_ROW;
use crate::eval::eval_call_provider;
use crate::eval::typval::tv_list_alloc;
use crate::eval::vars::{do_unlet, set_internal_string_var, set_vim_var_string, var_string_value};
use crate::ex_cmds::{check_overwrite_own, set_swapcommand};
use crate::ex_docmd::state::CMDMOD;
use crate::ex_docmd::{DoCmdOpts, cmdmod_has, dialog_msg, do_cmdline, do_cmdline_cmd};
use crate::ex_getln::script_get;
use crate::fileio::{buf_check_timestamp, check_timestamps};
use crate::guard::{Allow, Suppress};
use crate::highlight_group::HLF_W;
use crate::input::state::VGETC_BUSY;
use crate::memline::MlFlags;
use crate::message::state::{MSG_COL, MSG_DIDANY, MSG_DIDOUT, MSG_ROW};
use crate::message::{PromptRedraw, emsg, msg, msg_source, wait_return};
use crate::message_fmt::{msg_bytes, msg_cstr_opt};
use crate::option::vars::{p_aw, p_awa, p_confirm, p_write};
use crate::os::libc::ptrdiff_t;
use crate::path::{MAXPATHL, vim_full_name};
use crate::runtime::{RuntimeOpts, source_runtime_vim_lua};
use crate::semsg;
use crate::startup::EXITING;
use crate::types::{CmdIdx, Handle};
use crate::types::{CmdModFlags, ExArg, Failed, LineNr, VarNumber, Vv};
use crate::ui::state::UI_MESSAGES;
use crate::ui::ui_has;
use crate::undo::buf_is_changed;
use crate::window::goto_tabpage_win;
use crate::winlayer::TabPage;
use crate::winlayer::{Buf, Win, buffers, first_buffer, tabs, windows, windows_in_tab};
use core::ffi::{CStr, c_int};
use i18n::gettext;

use crate::buffer::{BufAction, Closing};

pub(crate) use listdo::ex_listdo;

crate::flag_set! {
    /// What [`check_changed`] may do about a changed buffer, and how it says no.
    pub(crate) struct CheckFlags;

    /// Write the buffer if that is allowed.
    const AUTOWRITE = 1;
    /// Check also when several windows show the buffer.
    const MULTWIN = 2;
    /// `!` was used: nothing is in the way.
    const FORCEIT = 4;
    /// Offer to save all buffers.
    const ALLBUF = 8;
    /// An Ex command asks, so the message may suggest `!`.
    const EXCMD = 16;
}

// -- List walks -------------------------------------------------------------
//
// `winlayer`'s walks are the editor's buffer, window and tab page lists; only
// the tab-page-and-window PAIR has no spelling there, because nothing else in
// the tree wants the tab page back. Use them only for walks nothing inside
// can invalidate; see the module docs.

/// Every window of every tab page, paired with the tab page holding it --
/// `FOR_ALL_TAB_WINDOWS`, which is `tabs()` followed by `windows_in_tab()`.
fn tab_windows() -> impl Iterator<Item = (TabPage, Win)> {
    tabs().flat_map(|tp| windows_in_tab(tp).map(move |wp| (tp, wp)))
}

// -- The script-host commands ----------------------------------------------
//
// `:ruby`, `:python3` and `:perl` are not implemented here at all: each one
// hands its text, its file name or its range to the provider of that name
// and lets the remote plugin host do the work.

/// `:ruby`
pub(crate) fn ex_ruby(excmd: &mut ExArg) {
    script_host_execute(c"ruby", excmd)
}

/// `:rubyfile`
pub(crate) fn ex_rubyfile(excmd: &mut ExArg) {
    script_host_execute_file(c"ruby", excmd)
}

/// `:rubydo`
pub(crate) fn ex_rubydo(excmd: &mut ExArg) {
    script_host_do_range(c"ruby", excmd)
}

/// `:python3`
pub(crate) fn ex_python3(excmd: &mut ExArg) {
    script_host_execute(c"python3", excmd)
}

/// `:py3file`
pub(crate) fn ex_py3file(excmd: &mut ExArg) {
    script_host_execute_file(c"python3", excmd)
}

/// `:pydo3`
pub(crate) fn ex_pydo3(excmd: &mut ExArg) {
    script_host_do_range(c"python3", excmd)
}

/// `:perl`
pub(crate) fn ex_perl(excmd: &mut ExArg) {
    script_host_execute(c"perl", excmd)
}

/// `:perlfile`
pub(crate) fn ex_perlfile(excmd: &mut ExArg) {
    script_host_execute_file(c"perl", excmd)
}

/// `:perldo`
pub(crate) fn ex_perldo(excmd: &mut ExArg) {
    script_host_do_range(c"perl", excmd)
}

/// Hand the command's own text to the provider, with the range.
fn script_host_execute(name: &CStr, excmd: &mut ExArg) {
    let Some(script) = script_get(excmd) else {
        return;
    };
    let argv = tv_list_alloc(3 as ptrdiff_t);
    let mut into = argv.edit();
    into.push_str(Some(script.as_cstr()));
    into.push_number(VarNumber::from(excmd.line1.get()));
    into.push_number(VarNumber::from(excmd.line2.get()));
    drop(into);
    eval_call_provider(name, c"execute", Some(argv), true);
}

/// Hand the argument, as a full path, to the provider.
fn script_host_execute_file(name: &CStr, excmd: &mut ExArg) {
    if excmd.skip {
        return;
    }
    let full = vim_full_name(
        excmd.line.cstr_from(excmd.line.arg),
        MAXPATHL as usize,
        false,
    )
    .unwrap_or_else(|name| name);
    let full = std::ffi::CString::new(full).expect("a name stops at its NUL");

    let argv = tv_list_alloc(3 as ptrdiff_t);
    let mut into = argv.edit();
    into.push_str(Some(&full));
    into.push_number(VarNumber::from(excmd.line1.get()));
    into.push_number(VarNumber::from(excmd.line2.get()));
    drop(into);
    eval_call_provider(name, c"execute_file", Some(argv), true);
}

/// Hand the range and the command's text to the provider, range first.
fn script_host_do_range(name: &CStr, excmd: &mut ExArg) {
    if excmd.skip {
        return;
    }
    let argv = tv_list_alloc(3 as ptrdiff_t);
    let mut into = argv.edit();
    into.push_number(VarNumber::from(excmd.line1.get()));
    into.push_number(VarNumber::from(excmd.line2.get()));
    into.push_str(Some(excmd.line.cstr_from(excmd.line.arg)));
    drop(into);
    eval_call_provider(name, c"do_range", Some(argv), true);
}

// -- Writing out, and asking about it --------------------------------------

/// Write `buffer` if 'autowrite' or 'autowriteall' is set.
///
/// Careful: autocommands may make `buffer` invalid.
pub(crate) fn autowrite(buffer: Buf, forceit: bool) -> Result<(), Failed> {
    if !(p_aw() || p_awa())
        || !p_write()
        // never autowrite a "nofile" or "nowrite" buffer
        || buf_is_dontwrite(Some(buffer))
        || (!forceit && buffer.b_p_ro())
        || buffer.read().name.full().is_none()
    {
        return Err(Failed);
    }
    let bufref = BufRef::of(buffer);
    let r = buf_write_all(buffer, forceit);

    // The write can succeed and still leave the buffer changed, e.g. on
    // a conversion error. That is a failure.
    if bufref.valid() && buf_is_changed(buffer) {
        return Err(Failed);
    }
    r
}

/// Flush every buffer except the ones that are readonly or never written.
pub(crate) fn autowrite_all() {
    if !(p_aw() || p_awa()) || !p_write() {
        return;
    }
    let mut cur = first_buffer();
    while let Some(b) = cur {
        if buf_is_changed(b) && !b.b_p_ro() && !buf_is_dontwrite(Some(b)) {
            let bufref = BufRef::of(b);
            let _ = buf_write_all(b, false);
            if !bufref.valid() {
                cur = first_buffer();
            }
        }
        cur = cur.and_then(Buf::next);
    }
}

/// Whether `buffer` was changed and so cannot be abandoned. `flags` is a set of
/// [`CheckFlags`].
pub(crate) fn check_changed(buffer: Buf, flags: CheckFlags) -> bool {
    let forceit = flags.has(CheckFlags::FORCEIT);
    let bufref = BufRef::of(buffer);

    let blocked = !forceit
        && buf_is_changed(buffer)
        && (flags.has(CheckFlags::MULTWIN) || buffer.b_nwindows() <= 1)
        && (!flags.has(CheckFlags::AUTOWRITE) || autowrite(buffer, forceit).is_err());
    if !blocked {
        return false;
    }

    let confirm = (p_confirm() || cmdmod_has(CmdModFlags::CONFIRM)) && p_write();
    if !confirm {
        if flags.has(CheckFlags::EXCMD) {
            no_write_message();
        } else {
            no_write_message_nobang(Buf::current());
        }
        return true;
    }

    // Ask. "Save all" is only offered when more than one buffer would want
    // saving.
    let mut count = 0;
    if flags.has(CheckFlags::ALLBUF) {
        for buf2 in buffers() {
            if buf_is_changed(buf2) && !buf2.read().name.full().is_none() {
                count += 1;
            }
        }
    }
    // An autocommand may have deleted the buffer; then it is not changed now.
    if !bufref.valid() {
        return false;
    }
    dialog_changed(buffer, count > 1);
    if !bufref.valid() {
        return false;
    }
    buf_is_changed(buffer)
}

/// Ask what to do about abandoning the changed buffer `buffer`. The caller must
/// have checked 'write' first. `checkall` offers to deal with every changed
/// buffer at once.
pub(crate) fn dialog_changed(buffer: Buf, checkall: bool) {
    // `check_overwrite` needs an ExArg; upstream hands it an all-zero one.
    let mut ea = ExArg::default();

    let arg = buffer.read().name.shown().map(CStr::to_owned);
    let question = dialog_msg(c"Save changes to \"%s\"?", arg.as_deref());
    let ret = if checkall {
        vim_dialog_yesnoallcancel(DialogKind::Question, None, question.as_cstr(), Answer::Yes)
    } else {
        vim_dialog_yesnocancel(DialogKind::Question, None, question.as_cstr(), Answer::Yes)
    };

    if ret == Answer::Yes {
        let empty_bufname = buffer.read().name.is_unnamed();
        if empty_bufname {
            buf_set_name(buffer.handle().get(), c"Untitled");
        }
        let target = buffer;
        if check_overwrite_own(&mut ea, target).is_ok()
            // didn't hit Cancel
            && buf_write_all(buffer, false).is_ok()
        {
            return;
        }
        // Restore the empty name when the write failed or was cancelled.
        if empty_bufname {
            // Upstream frees both names here without the
            // `b_sfname != b_ffname` guard every other site has, which is
            // a double free the moment the two ever alias.
            buffer.edit().name.clear();
        }
    } else if ret == Answer::No {
        unchanged(buffer, true, false);
    } else if ret == Answer::All {
        write_all_writable();
    } else if ret == Answer::DiscardAll {
        for buf2 in buffers() {
            unchanged(buf2, true, false);
        }
    }
}

/// The "Save All" answer: write every modified buffer that can be written.
/// Readonly ones are skipped, since those need confirming individually.
fn write_all_writable() {
    let mut ea = ExArg::default();
    let mut cur = first_buffer();
    while let Some(target) = cur {
        if buf_is_changed(target) && !target.read().name.full().is_none() && !target.b_p_ro() {
            let bufref = BufRef::of(target);
            if !target.read().name.is_unnamed() && check_overwrite_own(&mut ea, target).is_ok() {
                // didn't hit Cancel
                let _ = buf_write_all(target, false);
            }
            if !bufref.valid() {
                cur = first_buffer();
            }
        }
        cur = cur.and_then(Buf::next);
    }
}

/// Ask whether to close the terminal buffer `buffer`.
pub(crate) fn dialog_close_terminal(buffer: Buf) -> bool {
    let held = buffer.read();
    let name = held.name.shown().unwrap_or(c"?");
    let question = dialog_msg(c"Close \"%s\"?", Some(name));
    drop(held);
    vim_dialog_yesnocancel(DialogKind::Question, None, question.as_cstr(), Answer::Yes)
        == Answer::Yes
}

/// Whether `buffer` can be abandoned -- by hiding it, autowriting it or
/// unloading it.
pub(crate) fn can_abandon(buffer: Buf, forceit: bool) -> bool {
    let hidden = buf_hide(buffer);
    hidden
        || !buf_is_changed(buffer)
        || buffer.b_nwindows() > 1
        || autowrite(buffer, forceit).is_ok()
        || forceit
}

/// The buffers to ask about, most interesting first: the current buffer, the
/// current tab page's, the other tab pages', then everything else. Each
/// buffer number appears once.
fn changed_check_order() -> Vec<c_int> {
    fn push_unique(nrs: &mut Vec<c_int>, nr: c_int) {
        if !nrs.contains(&nr) {
            nrs.push(nr);
        }
    }

    let mut nrs = Vec::new();
    nrs.push(Buf::current().handle().get());
    for wp in windows() {
        if !wp.w_buffer().is_current() {
            push_unique(&mut nrs, wp.w_buffer().handle().get());
        }
    }
    for (tp, wp) in tab_windows() {
        if !tp.is_current() {
            push_unique(&mut nrs, wp.buffer().handle().get());
        }
    }
    for buf in buffers() {
        push_unique(&mut nrs, buf.handle().get());
    }
    nrs
}

/// Whether any buffer was changed and cannot be abandoned; that buffer then
/// becomes the current one.
///
/// `hidden` checks only hidden buffers. `unload` unloads the buffer rather
/// than hiding it, which is what `:q!` wants.
pub(crate) fn check_changed_any(hidden: bool, unload: bool) -> bool {
    if first_buffer().is_none() {
        return false;
    }
    let mut found = None;
    for nr in changed_check_order() {
        let Some(buf) = find_buf(Handle::from_number(nr)) else {
            continue;
        };
        if hidden && buf.b_nwindows() != 0 || !buf_is_changed(buf) {
            continue;
        }
        let bufref = BufRef::of(buf);
        // Try auto-writing the buffer. If that fails but the buffer no
        // longer exists it is not changed, and that is fine.
        let flags = CheckFlags::AUTOWRITE.when(p_awa()) | CheckFlags::MULTWIN | CheckFlags::ALLBUF;
        if check_changed(buf, flags) {
            // Didn't save -- still changed, if it is still there at all.
            found = bufref.get();
            if found.is_some() {
                break;
            }
        }
    }
    let Some(culprit) = found else {
        return false;
    };

    EXITING.set(false);
    // With ":confirm" the dialog was the message; do not add an error.
    if !(p_confirm() || cmdmod_has(CmdModFlags::CONFIRM)) {
        report_unwritten(culprit);
    }

    // Try to find a window that already shows the buffer.
    if culprit != Buf::current() {
        for (tp, wp) in tab_windows() {
            if wp.buffer() != culprit {
                continue;
            }
            let bufref = BufRef::of(culprit);
            goto_tabpage_win(tp, wp);
            // Paranoia: did autocommands wipe out the changed buffer?
            if !bufref.valid() {
                return true;
            }
            break;
        }
    }

    // Otherwise open the changed buffer in the current window.
    if culprit != Buf::current() {
        set_curbuf(
            culprit,
            if unload {
                BufAction::Close(Closing::Unload)
            } else {
                BufAction::Goto
            },
            true,
        );
    }
    true
}

/// The "you have not written this" error for [`check_changed_any`], plus the
/// `wait_return` that keeps it readable when a redraw is about to follow.
fn report_unwritten(buffer: Buf) {
    // `wait_return` is a no-op while `vgetc` is busy (Quit used from a window
    // menu); make sure the message does not scroll up then.
    if VGETC_BUSY.get() > 0 {
        MSG_ROW.set(CMDLINE_ROW.get());
        MSG_COL.set(0);
        MSG_DIDOUT.set(false);
    }
    let shown = if buffer.terminal().is_some()
        && channel_job_running(buffer.b_p_channel().cast_unsigned())
    {
        let name = buffer.read().name.shown().map(CStr::to_owned);
        semsg!(
            "E947: Job still running in buffer \"{}\"",
            msg_cstr_opt(name.as_deref())
        )
    } else {
        let special = buf_spname_owned(buffer);
        let name = special
            .as_ref()
            .map(|name| name.as_cstr().to_owned())
            .or_else(|| buffer.read().name.shown().map(CStr::to_owned));
        semsg!(
            "E162: No write since last change for buffer \"{}\"",
            msg_cstr_opt(name.as_deref())
        )
    };
    // Only makes sense if the error is shown, which `cause_errthrow` may
    // prevent. An ext_messages UI never prompts.
    if shown && MSG_DIDANY.get() && !ui_has(UI_MESSAGES) {
        let _prompt = Allow::wait_return();
        wait_return(PromptRedraw::IfScrolled);
    }
}

/// `Err` and an error message when the current buffer has no file name,
/// `Ok` when it has one.
pub(crate) fn check_fname() -> Result<(), Failed> {
    if Buf::current().read().name.full().is_none() {
        emsg(gettext(c"E32: No file name"));
        return Err(Failed);
    }
    Ok(())
}

/// Write out the whole of `buffer`.
pub(crate) fn buf_write_all(buffer: Buf, forceit: bool) -> Result<(), Failed> {
    let old_curbuf = Buf::current_raw();
    let retval = {
        buffer.write_file(
            WriteName::Full,
            Some(WriteName::Shown),
            LineNr::ONE,
            buffer.line_count(),
            None,
            WriteRequest {
                append: false,
                forceit,
                reset_changed: true,
                filtering: false,
            },
        )
    };
    if Buf::current_raw() != old_curbuf {
        msg_source(HLF_W);
        msg(
            c"Warning: Entered other buffer unexpectedly (check autocommands)",
            0,
        );
    }
    retval
}

// -- The rest ---------------------------------------------------------------

/// `:compiler[!] {name}`
///
/// The compiler plugin is expected to set `current_compiler`, so the name is
/// unlet first and read back afterwards. Without `!` the setting is local to
/// the buffer, which means saving and restoring the global the plugin wrote.
pub(crate) fn ex_compiler(excmd: &mut ExArg) {
    const CURRENT_COMPILER: &CStr = c"g:current_compiler";
    const B_CURRENT_COMPILER: &CStr = c"b:current_compiler";

    if excmd.line.byte_at(excmd.line.arg) == 0 {
        // List all compiler scripts.
        let _ = do_cmdline_cmd(c"echo globpath(&rtp, 'compiler/*.vim')");
        let _ = do_cmdline_cmd(c"echo globpath(&rtp, 'compiler/*.lua')");
        return;
    }

    // To stay backwards compatible "current_compiler" is always what the
    // plugin sets; "g:" is explicit so that this works inside a
    // function. Save the old value, then set "b:current_compiler" from
    // whatever the plugin leaves behind and put the old value back.
    let mut old_cur_comp = None;
    if excmd.forceit {
        // ":compiler! {name}" sets global options.
        let cmd = c"command -nargs=* -keepscript CompilerSet set <args>";
        let _ = do_cmdline_cmd(cmd);
    } else {
        old_cur_comp = var_string_value(CURRENT_COMPILER.to_bytes());
        let cmd = c"command -nargs=* -keepscript CompilerSet setlocal <args>";
        let _ = do_cmdline_cmd(cmd);
    }
    let _ = do_unlet(CURRENT_COMPILER.to_bytes(), true);
    let _ = do_unlet(B_CURRENT_COMPILER.to_bytes(), true);

    let mut pattern = Vec::with_capacity(excmd.line.arg().len() + 12);
    pattern.extend_from_slice(b"compiler/");
    pattern.extend_from_slice(excmd.line.arg());
    pattern.extend_from_slice(b".*\0");
    let pattern = CStr::from_bytes_with_nul(&pattern).expect("one terminator, at the end");
    if !source_runtime_vim_lua(pattern, RuntimeOpts::ALL) {
        let arg = msg_bytes(excmd.line.arg());
        semsg!("E666: Compiler not supported: {arg}");
    }

    let _ = do_cmdline_cmd(c":delcommand CompilerSet");

    // Set "b:current_compiler" from "current_compiler".
    if let Some(value) = var_string_value(CURRENT_COMPILER.to_bytes()) {
        set_internal_string_var(B_CURRENT_COMPILER.to_bytes(), Some(&value));
    }

    // Restore "current_compiler" for ":compiler {name}".
    if !excmd.forceit {
        match old_cur_comp {
            None => {
                let _ = do_unlet(CURRENT_COMPILER.to_bytes(), true);
            }
            Some(old) => set_internal_string_var(CURRENT_COMPILER.to_bytes(), Some(&old)),
        }
    }
}

/// `:checktime [buffer]`
pub(crate) fn ex_checktime(excmd: &mut ExArg) {
    let _checked = Allow::timestamp_checks();
    if excmd.addr_count == 0 {
        // The default is all buffers.
        check_timestamps(false);
    } else {
        if let Some(buf) = find_buf(Handle::from_number(excmd.number2)) {
            // Cannot happen?
            buf_check_timestamp(buf);
        }
    }
}

/// `:drop`: open the first argument in a window, redefining the argument
/// list.
pub(crate) fn ex_drop(excmd: &mut ExArg) {
    // Check whether the first argument is already being edited in a
    // window and jump there if so. Checking all of them would be
    // complicated and mostly only one file is dropped. Wildcards are
    // ignored too, since a file name containing one is very unlikely.
    let arg = excmd.line.arg().to_vec();
    set_arglist(&arg);

    // Expanding wildcards may leave the argument list empty, e.g. when
    // editing "foo.pyc" with ".pyc" in 'wildignore'. Assume an error
    // message was already given for that.
    if crate::arglist::argcount() == 0 {
        return;
    }

    if CMDMOD.with(|m| m.cmod_tab) != 0 {
        // ":tab drop file ...": open a tab for each argument not yet
        // edited in a window. Like ":tab all" but without closing
        // windows or tabs.
        ex_all(excmd);
        CMDMOD.with_mut(|m| m.cmod_tab = 0);
        ex_rewind(excmd);
        return;
    }

    // ":drop file ...": edit the first argument, jumping to an existing
    // window if there is one, editing in the current window if its
    // buffer can be abandoned, and otherwise opening a new window.
    // The list is not empty, so it has a first entry.
    let buf = find_buf(warg_fnum(Win::current(), 0));
    for (tp, wp) in tab_windows() {
        if Some(wp.buffer()) != buf {
            continue;
        }
        goto_tabpage_win(tp, wp);
        Win::current().set_w_arg_idx(0);
        if !buf_is_changed(Buf::current()) {
            // Reload the file if it is newer.
            let save_ar = Buf::current().b_p_ar();
            Buf::current().set_b_p_ar(Some(true));
            buf_check_timestamp(Buf::current());
            Buf::current().set_b_p_ar(save_ar);
        }
        if Buf::current().ml_flags().has(MlFlags::EMPTY) {
            ex_rewind(excmd);
        }
        // Execute [+cmd]. No need to execute [++opts]: those only apply
        // to newly loaded buffers.
        if !excmd.do_ecmd_cmd.is_none() {
            let text = excmd.do_ecmd_cmd.cstr(&excmd.line).map(CStr::to_owned);
            let did_set_swapcommand = set_swapcommand(text.as_deref(), LineNr::ZERO);
            let verbose = DoCmdOpts::VERBOSE;
            let _ = do_cmdline(text.as_deref().map(CStr::to_bytes), None, verbose);
            if did_set_swapcommand {
                set_vim_var_string(Vv::Swapcommand, None);
            }
        }
        return;
    }

    // Is the current buffer changed? If so the current window has to be
    // split or data could be lost. 'hidden' makes that unnecessary,
    // since then the buffer is not lost.
    let mut split = false;
    if !buf_hide(Buf::current()) {
        let _no_emsg = Suppress::emsg();
        split = check_changed(Buf::current(), CheckFlags::AUTOWRITE | CheckFlags::EXCMD);
    }

    // Fake a ":sfirst" or ":first" to edit the first argument.
    if split {
        excmd.cmdidx = CmdIdx::sfirst;
        let cmd = excmd.line.cmd;
        excmd.line.set_byte(cmd, b's');
    } else {
        excmd.cmdidx = CmdIdx::first;
    }
    ex_rewind(excmd);
}
