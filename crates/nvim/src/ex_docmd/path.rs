//! The working directory, and 'findfunc' — the callback `:find` and `gf`
//! resolve a name through.
//!
//! A directory is remembered at four scopes (buffer, window, tab page,
//! global), and `:cd -` goes back to the previous one *at that scope*.
//! `post_chdir` is what keeps them in step after any of them changes. The
//! buffer's own directory (`:bcd`) wins over the others, and only `:bcd`
//! replaces it.
#![forbid(unsafe_code)]

use crate::context::ctx_did_chdir;
use crate::cstr;
use crate::env::expand_env;
use crate::file_search::{do_autocmd_dirchanged, vim_chdir};
use crate::guard::Lock;
use crate::memory::{ThinCString, XString};
use crate::message::{emsg, msg};
use crate::os::cshim::gettext;
use crate::os::fs::current_dir;
use crate::os::fs::os_chdir;
use crate::path::path_fnamecmp;
use crate::semsg;
use crate::smsg;
use crate::types::CmdIdx;
use crate::types::CopyId;
use crate::window::{
    DirOwner, has_own_dir, own_dir, prev_dir_of, set_own_dir, set_prev_dir, update_cwd,
};
use crate::winlayer::{Buf, TabPage, Win};
use core::ffi::CStr;
use core::ffi::{c_int, c_uint};

use crate::cmdexpand::{UserList, expand_process_user_list};
use crate::eval::typval::{
    ListRef, NumBuf, TV_INITIAL_VALUE, callback_free, list_copy, list_find, list_len, tv_clear,
};

use crate::eval::typval::CopyWalk;
use crate::eval::{callback_call, set_ref_in_callback};
use crate::ex_docmd::PREV_DIR;
use crate::ex_getln::allbuf_locked;

use crate::fileio::shorten_fnames;
use crate::input::state::KEY_TYPED;
use crate::message::{E_FAILED, E_INVALID_RETURN_TYPE_FROM_FINDFUNC};
use crate::option::vars::{P_FFU, p_cdh, p_verbose};
use crate::os::state::LAST_CHDIR_REASON;
use crate::runtime::state::CURRENT_SCTX;

use crate::message_fmt::msg_cstr;

use crate::option::{cpo_has, get_findfunc, option_last_set};

use crate::options::OPT_FINDFUNC;

use crate::option::defs::CpoFlag;
use crate::types::{
    BOOL_VAR_FALSE, BOOL_VAR_TRUE, BoolVarValue, CdCause, CdScope, ExArg, Failed, OptInt,
    ScriptCtx, TypVal, VAR_DICT, VAR_LIST, VAR_STRING, VAR_UNKNOWN,
};

/// Call 'findfunc' with the pattern, and answer the List it returned.
///
/// `cmdcomplete` tells the callback whether this is completion (which may
/// answer many names) or a real `:find` (which wants the one at `count`).
/// The text lock is held across the call: the callback must not edit.
pub(crate) fn call_findfunc(pat: &[u8], cmdcomplete: BoolVarValue) -> Option<ListRef> {
    let saved_sctx: ScriptCtx = CURRENT_SCTX.get();
    // The arguments own a copy of the pattern, released when they drop.
    let args = [TypVal::string_from(pat), TypVal::Bool(cmdcomplete)];

    let locked = Lock::text();
    // Errors are reported against the script that *set* the option, not
    // against whatever is running now.
    CURRENT_SCTX.set(option_last_set(OPT_FINDFUNC));
    let mut cb = get_findfunc();
    let mut rettv = TV_INITIAL_VALUE;
    rettv.write_empty(VAR_UNKNOWN);
    let called = callback_call(&cb, &args, &mut rettv) == Ok(true);
    callback_free(&mut cb);
    CURRENT_SCTX.set(saved_sctx);
    drop(locked);

    let mut retlist = None;
    if called {
        if rettv.v_type() as c_uint == VAR_LIST as c_uint {
            // No conversion, a walk of its own.
            retlist = rettv
                .list_shared()
                .and_then(|list| list_copy(None, list, false, Some(&CopyWalk::new())));
        } else {
            emsg(gettext(E_INVALID_RETURN_TYPE_FROM_FINDFUNC));
        }
        tv_clear(&mut rettv);
    }
    retlist
}

/// Complete a `:find` argument through 'findfunc': its list answer, read
/// like a `customlist` function's.
pub(crate) fn expand_findfunc_matches(pat: &CStr) -> Option<UserList> {
    let held = call_findfunc(pat.to_bytes(), BOOL_VAR_TRUE)?;
    if list_len(Some(&held.read())) == 0 {
        return None;
    }
    let list = held.read();
    let found = expand_process_user_list(Some(&list));
    drop(list);
    Some(found)
}

/// Resolve the `count`'th name 'findfunc' answers for `findarg`.
///
/// Upstream is handed a pointer into a longer line with the argument's
/// length beside it, and NUL-terminates the argument in place for the call,
/// putting the byte back afterwards. A slice says how long the argument is
/// without borrowing the line's terminator, so the copy here replaces that
/// whole dance.
pub(crate) fn findfunc_find_file(findarg: &[u8], count: c_int) -> Option<ThinCString> {
    let findarg = cstr::owned(findarg);
    let held = call_findfunc(findarg.to_bytes(), BOOL_VAR_FALSE);
    let fname_count = list_len(held.as_ref().map(ListRef::read).as_deref());
    if fname_count == 0 {
        let findarg = msg_cstr(&findarg);
        semsg!("E345: Can't find file \"{findarg}\" in path");
    } else if count > fname_count {
        let findarg = msg_cstr(&findarg);
        semsg!("E347: No more file \"{findarg}\" found in path");
    } else if let Some(li) = list_find(held.as_ref().map(ListRef::edit).as_deref_mut(), count - 1) {
        // A string (not the null one), or a dict's "word" as a
        // `customlist` answer gives it.
        let tv = &li.li_tv;
        if tv.v_type() as c_uint == VAR_STRING as c_uint {
            return tv.string_cstr().map(ThinCString::from_cstr);
        }
        if tv.v_type() as c_uint == VAR_DICT as c_uint {
            let mut numbuf = NumBuf::new();
            let d = tv.dict_ref();
            return numbuf
                .dict_string(d.as_deref(), b"word")
                .map(ThinCString::from_cstr);
        }
    }
    None
}

/// Mark what the global 'findfunc' callback holds, for the garbage
/// collector.
pub fn set_ref_in_findfunc(copy_id: CopyId) -> bool {
    P_FFU.with(|cb| set_ref_in_callback(cb, copy_id, None, None))
}

/// A copy of the directory a global `:cd -` goes back to.
pub(crate) fn global_prev_dir() -> Option<XString> {
    PREV_DIR.with(Clone::clone)
}

/// Replace the directory a global `:cd -` goes back to.
pub(crate) fn set_global_prev_dir(dir: Option<XString>) {
    PREV_DIR.set(dir);
}

/// Who keeps the directory at `scope`.
fn owner_of(scope: CdScope) -> DirOwner {
    match scope {
        CdScope::Buffer => DirOwner::Buffer(Buf::current()),
        CdScope::Window => DirOwner::Window(Win::current()),
        CdScope::Tabpage => DirOwner::TabPage(TabPage::current()),
        CdScope::Global => DirOwner::Global,
    }
}

/// Record the directory just changed to at `scope`, and drop the
/// overrides it replaces.
///
/// `:cd` clears the window-local and tab-local directories, `:tcd` the
/// window-local one, so the change that has just happened applies; only
/// `:bcd` replaces a buffer-local directory -- nothing else clears it.
/// `globaldir` remembers what the global directory was, so that leaving a
/// local directory can go back to it.
pub(crate) fn post_chdir(scope: CdScope, trigger_dirchanged: bool) {
    if scope == CdScope::Buffer {
        set_own_dir(DirOwner::Buffer(Buf::current()), None);
    }
    if scope >= CdScope::Window {
        set_own_dir(DirOwner::Window(Win::current()), None);
    }
    if scope >= CdScope::Tabpage {
        set_own_dir(DirOwner::TabPage(TabPage::current()), None);
    }
    // Still in the global directory: it is the one before this change.
    if scope < CdScope::Global
        && !has_own_dir(DirOwner::Global)
        && let Some(pdir) = prev_dir_of(owner_of(scope))
    {
        set_own_dir(DirOwner::Global, Some(pdir));
    }

    let Some(cwd) = current_dir() else {
        return;
    };
    match scope {
        CdScope::Global => {
            // The global directory *is* the process's now, so there is
            // nothing left to remember -- unless a buffer-local directory
            // is in effect, which the caller enters next.
            let global = has_own_dir(DirOwner::Buffer(Buf::current())).then(|| cwd.clone());
            set_own_dir(DirOwner::Global, global);
        }
        local => set_own_dir(owner_of(local), Some(cwd.clone())),
    }
    LAST_CHDIR_REASON.set(None);
    shorten_fnames(!cpo_has(CpoFlag::NOSYMLINKS));
    if trigger_dirchanged {
        do_autocmd_dirchanged(cwd.as_cstr(), scope, CdCause::Manual, false);
    }
}

/// An explicit (user) directory change at `scope` to `new_dir` -- `:cd`,
/// `:tcd`, `:lcd`, `:bcd`, `chdir()`, `nvim_set_current_dir()` --
/// remembering where we came from. Unlike `update_cwd`, this sets the
/// scope's own directory and reports a manual change.
///
/// The DirChangedPre autocommand fires *before* the change and may cancel
/// it by failing; that is why the `chdir` and the event are only reached
/// when the directory really differs. A buffer-local directory is never
/// cleared by `:lcd`/`:tcd`/`:cd`: the new directory is recorded at its
/// scope, and then the buffer's own is entered again.
pub(crate) fn change_dir(new_dir: &CStr, scope: CdScope) -> Result<(), Failed> {
    if allbuf_locked() {
        return Err(Failed);
    }
    let mut new_dir = XString::from_cstr(new_dir);
    if new_dir.as_cstr() == c"-" {
        let Some(pdir) = prev_dir_of(owner_of(scope)) else {
            emsg(gettext(c"E186: No previous directory"));
            return Err(Failed);
        };
        new_dir = pdir;
    }

    let pdir = current_dir();

    // `:cd` with no argument means home, when 'cdhome' is set.
    if new_dir.is_empty() && p_cdh() {
        new_dir = expand_env(c"$HOME", false);
    }

    let buffer_dir = (scope != CdScope::Buffer)
        .then(|| own_dir(DirOwner::Buffer(Buf::current())))
        .flatten();
    let bcd_active = buffer_dir.is_some();

    let dir_differs = pdir
        .as_ref()
        .is_none_or(|pdir| path_fnamecmp(pdir, &new_dir) != 0);
    if dir_differs {
        if !bcd_active {
            do_autocmd_dirchanged(new_dir.as_cstr(), scope, CdCause::Manual, true);
        }
        // Enter `new_dir` even when it will not apply (the buffer has a
        // directory of its own): `post_chdir` reads back its resolved name.
        if vim_chdir(new_dir.as_cstr()).is_err() {
            emsg(gettext(E_FAILED));
            return Err(Failed);
        }
    }

    set_prev_dir(owner_of(scope), pdir);
    post_chdir(scope, dir_differs && !bcd_active);
    if let Some(buffer_dir) = buffer_dir {
        // As upstream, a buffer directory gone meanwhile is left quietly.
        let _ = os_chdir(buffer_dir.as_cstr());
        shorten_fnames(true);
    }
    ctx_did_chdir();
    Ok(())
}

/// `:lcd!`, `:tcd!`, `:bcd!`: drop the scope's own directory and apply
/// whichever one is in effect without it. Nothing happens when the scope
/// has none.
fn chdir_clear(scope: CdScope) {
    let owner = owner_of(scope);
    if !has_own_dir(owner) {
        return;
    }
    set_own_dir(owner, None);
    update_cwd(CdCause::Manual);
    ctx_did_chdir();
}

/// `:cd`, `:tcd`, `:lcd`, `:bcd` and their `…chdir` spellings.
pub fn ex_cd(excmd: &mut ExArg) {
    // A copy: the DirChangedPre autocommand runs while it is still read.
    let new_dir = excmd.line.cstr_from(excmd.line.arg).to_owned();
    let idx = excmd.cmdidx;
    let scope = if idx == CmdIdx::tcd || idx == CmdIdx::tchdir {
        CdScope::Tabpage
    } else if idx == CmdIdx::bcd || idx == CmdIdx::bchdir {
        CdScope::Buffer
    } else if idx == CmdIdx::lcd || idx == CmdIdx::lchdir {
        CdScope::Window
    } else {
        CdScope::Global
    };
    let echo = || KEY_TYPED.get() || p_verbose() >= OptInt::from(5);

    // `:lcd!`, `:tcd!`, `:bcd!`: unset that scope.
    if excmd.forceit && new_dir.is_empty() && scope != CdScope::Global {
        chdir_clear(scope);
        if echo() {
            report_working_dir();
        }
        return;
    }

    // Without 'cdhome', a bare `:cd` reports the directory instead of
    // changing it -- Vi's behaviour.
    if new_dir.is_empty() && !p_cdh() {
        report_working_dir();
        return;
    }
    if change_dir(&new_dir, scope).is_ok() && echo() {
        report_working_dir();
    }
}

/// `:pwd`.
pub(crate) fn ex_pwd(_excmd: &mut ExArg) {
    report_working_dir();
}

/// Say what the working directory is — and with 'verbose' set, which scope
/// it came from.
///
/// Split from the handler because a bare `:cd` reports the directory too,
/// and has its own command to answer for.
fn report_working_dir() {
    let Some(dir) = current_dir() else {
        emsg(gettext(c"E187: Unknown"));
        return;
    };
    if p_verbose() > 0 as OptInt {
        let context = if let Some(reason) = LAST_CHDIR_REASON.get() {
            reason
        } else if has_own_dir(DirOwner::Buffer(Buf::current())) {
            c"buffer"
        } else if has_own_dir(DirOwner::Window(Win::current())) {
            c"window"
        } else if has_own_dir(DirOwner::TabPage(TabPage::current())) {
            c"tabpage"
        } else {
            c"global"
        };
        let (context, dir) = (msg_cstr(context), msg_cstr(dir.as_cstr()));
        smsg!(0, "[{context}] {dir}");
    } else {
        msg(dir.as_cstr(), 0);
    }
}
