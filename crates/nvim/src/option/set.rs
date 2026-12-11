//! Setting and reading an option's value programmatically: the path every
//! `:set`, every `nvim_set_option_value` and every internal assignment ends
//! up in.
//!
//! [`set_option`] is the whole of it. It vets the value first —
//! [`validate_and_prepare_option_value`], which has no side effects and
//! is all a dry run does — then writes it through the variable the table
//! names, hands the option's own callback a chance to apply (or, for the
//! checks no validator covers yet, reject) it, and then either keeps the
//! result or puts the old value back. Three things about that order are
//! load-bearing:
//!
//! * the callback runs with the *new* value already in the variable, because
//!   most of them read it back through `args->os_varp`;
//! * the old value is the setter's own from the moment the new one goes in:
//!   it is moved out of the variable, not viewed in it, so a callback or an
//!   `OptionSet` autocommand that sets the same option again cannot free it,
//!   and a rejection puts it back exactly;
//! * `secure` is raised around the callback for a value that came from a
//!   modeline, the sandbox, or an option previously marked insecure, and
//!   lowered again whatever the callback did.

#![forbid(unsafe_code)]

use crate::autocmd::defs::AutoEvent;
use crate::message_fmt::emsg_text;
use crate::narrow::as_index;
use crate::option::defs::OPT_VAL_TYPE_STRING;
use crate::runtime::SID_NONE;
use crate::tr;
use crate::types::{ColNr, LineNr};
use crate::undo::NO_LOCAL_UNDOLEVEL;
use crate::winlayer::{Buf, Win};
use core::ffi::CStr;

use crate::autocmd::{aucmd_defer_modified, do_filetype_autocmd, fire_autocmds_for};
use crate::drawscreen::{UPD_NOT_VALID, comp_col, redraw_all_later};
use crate::eval::vars::{
    reset_v_option_vars, set_vim_var_string, set_vim_var_tv, with_vim_var_str,
};
use crate::global_cell::GlobalCell;
use crate::guard::{SANDBOX, SECURE};
use crate::lua::executor::nlua_set_sctx;
use crate::memory::XString;
use crate::message::{E_INVARG, E_SANDBOX, E_SECURE};
use crate::mouse::setmouse;
use crate::runtime::state::CURRENT_SCTX;
use crate::startup::starting;
use crate::ui::state::T_COLORS;

use crate::option::defs::{OptError, OptIndex, OptSet, OptVal, OptionSetFlags, VimOption};
use crate::options::{
    OPT_AUTOCOMPLETE, OPT_AUTOREAD, OPT_FILETYPE, OPT_FORMATLISTPAT, OPT_FSYNC, OPT_INVALID,
    OPT_MODIFIED, OPT_MOUSE, OPT_SCROLLOFF, OPT_SCROLLOFFPAD, OPT_SIDESCROLLOFF, OPT_SPELLLANG,
    OPT_SYNTAX, OPT_UNDOLEVELS, OPT_WINBAR, OPTION_TABLE, find_option_index,
};
use crate::optionstr::{check_illegal_path_names, opt_strings_check};
use crate::os::libc::uint32_t;
use crate::types::{ApiString, ScriptCtx, ScriptId, Vv};
use crate::ui::ui_call_option_set;
use crate::window::{set_winbar, set_winbar_all};

use super::{
    OPT_FLAG_CURSWANT, OPT_FLAG_FUNC, OPT_FLAG_HL_ONLY, OPT_FLAG_REDR_ALL, OPT_FLAG_SECURE,
    OPT_FLAG_UI_OPTION, OPT_SCOPE_BUF, OPT_SCOPE_WIN, Replaced, callback_from_option, check_redraw,
    do_spelllang_source, do_syntax_autocmd, get_varp, get_varp_scope, insecure_flag,
    is_option_hidden, mark_option_was_set, option_has_scope, option_has_type,
    option_is_global_local, option_is_global_only, option_scope_idx, option_var, replace_slot,
    restore_slot, set_option_last_set, slot_holds, slot_value, tty_option_end,
    validate_and_prepare_option_value, write_slot,
};

/// Record where the option was just set, in every scope the flags name.
pub(crate) fn set_option_sctx(
    opt_idx: OptIndex,
    opt_flags: OptionSetFlags,
    mut script_ctx: ScriptCtx,
) {
    let both = !opt_flags.has(OptionSetFlags::LOCAL | OptionSetFlags::GLOBAL);

    // A modeline already carries the line it was found on.
    if !opt_flags.has(OptionSetFlags::MODELINE) {
        // The execution stack always has the frame being sourced on top
        // while anything can set an option.
        script_ctx.sc_lnum += crate::runtime::sourcing_lnum().get();
    }
    nlua_set_sctx(&mut script_ctx);

    if both || opt_flags.has(OptionSetFlags::GLOBAL) || option_is_global_only(opt_idx) {
        set_option_last_set(opt_idx, script_ctx);
    }
    if !both && !opt_flags.has(OptionSetFlags::LOCAL) {
        return;
    }
    // The scope index the table gives is in range of the per-scope array.
    if option_has_scope(opt_idx, OPT_SCOPE_BUF) {
        let at = option_scope_idx(opt_idx, OPT_SCOPE_BUF).cast_unsigned();
        Buf::current().edit().b_p_script_ctx[at] = script_ctx;
    } else if option_has_scope(opt_idx, OPT_SCOPE_WIN) {
        let at = option_scope_idx(opt_idx, OPT_SCOPE_WIN).cast_unsigned();
        Win::current().edit().w_onebuf_opt.wo_script_ctx[at] = script_ctx;
        if both {
            // A bare `:set` also writes the "all buffers" copy.
            Win::current().edit().w_allbuf_opt.wo_script_ctx[at] = script_ctx;
        }
    }
}

/// Fire `OptionSet` for an option that has just changed. 'modified' is
/// queued instead (see [`aucmd_defer_modified`]), like every other change
/// of that flag.
fn apply_optionset_autocmd(
    opt_idx: OptIndex,
    opt_flags: OptionSetFlags,
    oldval: OptVal,
    oldval_g: OptVal,
    oldval_l: OptVal,
    newval: OptVal,
) {
    if starting.get() != 0 {
        return;
    }
    if opt_idx == OPT_MODIFIED {
        aucmd_defer_modified(Buf::current(), newval.as_boolean().unwrap_or(false));
        return;
    }
    apply_optionset_autocmd_now(opt_idx, opt_flags, oldval, oldval_g, oldval_l, newval);
}

/// Fire the `OptionSet` autocommand now, not queued.
///
/// The `v:option_*` variables it reads are also the re-entrancy guard: a
/// non-empty `v:option_type` means we are already inside one of these.
pub(crate) fn apply_optionset_autocmd_now(
    opt_idx: OptIndex,
    opt_flags: OptionSetFlags,
    oldval: OptVal,
    oldval_g: OptVal,
    oldval_l: OptVal,
    newval: OptVal,
) {
    if starting.get() != 0 || !with_vim_var_str(Vv::OptionType, CStr::is_empty) {
        return;
    }

    // Each typval takes its value's string over, and `set_vim_var_tv`
    // copies again.
    let mut oldval_tv = oldval.into_tv(false);
    let mut oldval_g_tv = oldval_g.into_tv(false);
    let mut oldval_l_tv = oldval_l.into_tv(false);
    let mut newval_tv = newval.into_tv(false);

    set_vim_var_tv(Vv::OptionOld, &mut oldval_tv);
    set_vim_var_tv(Vv::OptionNew, &mut newval_tv);

    let type_str: &CStr = if opt_flags.has(OptionSetFlags::LOCAL) {
        c"local"
    } else {
        c"global"
    };
    set_vim_var_string(Vv::OptionType, Some(type_str.to_bytes()));

    // The command spellings are not exclusive: `:setlocal` on a
    // global-local option arrives with both scope bits clear only for a
    // bare `:set`, and a modeline overrides whatever came before it.
    let command = |name: &CStr| set_vim_var_string(Vv::OptionCommand, Some(name.to_bytes()));
    if opt_flags.has(OptionSetFlags::LOCAL) {
        command(c"setlocal");
        set_vim_var_tv(Vv::OptionOldlocal, &mut oldval_tv);
    }
    if opt_flags.has(OptionSetFlags::GLOBAL) {
        command(c"setglobal");
        set_vim_var_tv(Vv::OptionOldglobal, &mut oldval_tv);
    }
    if !opt_flags.has(OptionSetFlags::LOCAL | OptionSetFlags::GLOBAL) {
        command(c"set");
        set_vim_var_tv(Vv::OptionOldlocal, &mut oldval_l_tv);
        set_vim_var_tv(Vv::OptionOldglobal, &mut oldval_g_tv);
    }
    if opt_flags.has(OptionSetFlags::MODELINE) {
        command(c"modeline");
        set_vim_var_tv(Vv::OptionOldlocal, &mut oldval_tv);
    }

    let name = XString::from_cstr(get_option(opt_idx).fullname);
    fire_autocmds_for(AutoEvent::OptionSet, Some(name), None, false, None, None);
    reset_v_option_vars();
}

/// Whether the name is one of the terminal options nvim keeps only to stay
/// compatible with scripts that set them.
pub(crate) fn is_tty_option(name: &[u8]) -> bool {
    tty_option_end(name).is_some()
}

/// What a terminal option reads back as. Only `t_Co`, `term` and `ttytype`
/// have anything to say; the rest answer with the empty string.
pub(crate) fn get_tty_option(name: &[u8]) -> OptVal {
    if name == b"t_Co" {
        if T_COLORS.get() <= 1 {
            OptVal::static_string(c"")
        } else {
            OptVal::from_bytes(T_COLORS.get().to_string().as_bytes())
        }
    } else if name == b"term" {
        OptVal::from_xstring(TERM.or(c"nvim"))
    } else if name == b"ttytype" {
        OptVal::from_xstring(TTYTYPE.or(c"nvim"))
    } else if is_tty_option(name) {
        OptVal::static_string(c"")
    } else {
        OptVal::Nil
    }
}

/// Remember what a script set `term` or `ttytype` to, so it reads back.
/// Nothing else is stored, and `false` says so.
pub(crate) fn set_tty_option(name: &CStr, value: XString) -> bool {
    for (spelling, cell) in [(c"term", &TERM), (c"ttytype", &TTYTYPE)] {
        if name == spelling {
            cell.0.set(Some(value));
            return true;
        }
    }
    false
}

/// The `term`/`ttytype` a script last set, if any.
static TERM: TtyName = TtyName(GlobalCell::new(None));
static TTYTYPE: TtyName = TtyName(GlobalCell::new(None));

/// A string kept only so that a script setting `term` or `ttytype` reads
/// back what it wrote.
#[derive(Debug)]
struct TtyName(GlobalCell<Option<XString>>);

impl TtyName {
    /// A copy of what was stored, or of `fallback` if nothing ever was.
    fn or(&self, fallback: &'static CStr) -> XString {
        self.0
            .with(|stored| stored.clone())
            .unwrap_or_else(|| XString::from_cstr(fallback))
    }
}

/// The table index of an option name given as bytes, or `OPT_INVALID`.
pub(crate) fn find_option_len(name: &[u8]) -> OptIndex {
    if name.is_empty() {
        return OPT_INVALID;
    }
    find_option_index(name)
}

/// The table index of an option name, or `OPT_INVALID`.
pub(crate) fn find_option(name: &CStr) -> OptIndex {
    find_option_len(name.to_bytes())
}

/// A copy of the option's value in the scope the flags name. An unknown
/// option answers nil rather than failing.
pub(crate) fn get_option_value(opt_idx: OptIndex, opt_flags: OptionSetFlags) -> OptVal {
    if opt_idx == OPT_INVALID {
        return OptVal::Nil;
    }
    slot_value(opt_idx, get_varp_scope(opt_idx, opt_flags))
}

/// The option table's row for an option: everything the option *is*, all
/// of it immutable. What changes about it is `super::state`'s business.
pub(crate) fn get_option(opt_idx: OptIndex) -> &'static VimOption {
    debug_assert!(opt_idx != OPT_INVALID);
    &OPTION_TABLE[as_index(opt_idx)]
}

/// The value that stands for "this window or buffer has no local value".
///
/// Only a global-local option has one to speak of; for everything else the
/// global value plays the part. The four shapes below are the ones the
/// global-local options actually use — a new global-local option has to
/// choose one of them, which is what the final arm asserts.
pub(crate) fn get_option_unset_value(opt_idx: OptIndex) -> OptVal {
    debug_assert!(opt_idx != OPT_INVALID);

    if !option_is_global_local(opt_idx) {
        return slot_value(opt_idx, get_varp_scope(opt_idx, OptionSetFlags::GLOBAL));
    }
    // A string global-local option is unset when it is empty.
    if option_has_type(opt_idx, OPT_VAL_TYPE_STRING) {
        return OptVal::static_string(c"");
    }
    match opt_idx {
        OPT_AUTOCOMPLETE | OPT_AUTOREAD | OPT_FSYNC => OptVal::Boolean(None),
        OPT_SCROLLOFF | OPT_SCROLLOFFPAD | OPT_SIDESCROLLOFF => OptVal::Number(-1),
        OPT_UNDOLEVELS => OptVal::Number(NO_LOCAL_UNDOLEVEL.into()),
        _ => unreachable!("global-local option {opt_idx} has no unset value"),
    }
}

/// Whether the current window or buffer has left a global-local option's
/// local value unset. Always false for an option that is not global-local.
pub(crate) fn is_option_local_value_unset(opt_idx: OptIndex) -> bool {
    if !option_is_global_local(opt_idx) {
        return false;
    }
    let local = get_varp_scope(opt_idx, OptionSetFlags::LOCAL);
    slot_holds(opt_idx, local, &get_option_unset_value(opt_idx))
}

/// React to an option whose variable already holds its new value: run the
/// option's own callback, and on rejection put the old value back.
///
/// `args` is the frame the set built: its `os_varp` names the variable,
/// `os_oldval` is what [`replace_slot`] took out of it (the setter's own;
/// `old_unset` says the string variable held nothing at all), `os_newval`
/// a copy of what went in, which the callback is shown and which comes
/// back with the answer for the `OptionSet` autocommand. `set_sid` is the
/// script the change is attributed to — 0 for the one currently running,
/// `SID_NONE` to leave the attribution alone. `direct` skips every side
/// effect, `value_replaced` says the whole value was written rather than
/// amended, `value_untrusted` that it came from a restricted context or
/// keeps untrusted content.
///
/// The error message is untranslated.
fn did_set_option(
    mut args: OptSet,
    old_unset: bool,
    set_sid: ScriptId,
    direct: bool,
    value_replaced: bool,
    value_untrusted: bool,
) -> (Result<(), OptError>, OptVal) {
    let (opt_idx, varp, opt_flags) = (args.os_idx, args.os_varp, args.os_flags);
    let opt = get_option(opt_idx);
    let mut errmsg = Ok(());

    if direct {
        // Nothing to vet: the caller is putting a value back.
    } else if (SECURE.get() != 0 || SANDBOX.get() != 0)
        && opt.flags & OPT_FLAG_SECURE as uint32_t != 0
    {
        errmsg = Err(E_SECURE.into());
    } else if args
        .os_newval
        .as_string()
        .is_some_and(|value| check_illegal_path_names(value.as_cstr(), opt.flags))
    {
        errmsg = Err(E_INVARG.into());
    } else if let Some(did_set_cb) = opt.opt_did_set_cb {
        errmsg = did_set_cb(&mut args);
    }
    // 'filetype' and 'syntax' report whether the value really moved; they
    // and 'keymap' report whether they have vetted it themselves.
    let (value_changed, value_checked) = (args.os_value_changed, args.os_value_checked);
    let OptSet {
        os_oldval: old_value,
        os_newval: new_value,
        ..
    } = args;

    if let Err(errmsg) = errmsg {
        let old = Replaced {
            value: old_value,
            unset: old_unset,
        };
        restore_slot(opt_idx, varp, old);
        return (Err(errmsg), new_value);
    }
    drop(old_value);

    if set_sid != SID_NONE {
        let script_ctx = if set_sid == 0 {
            CURRENT_SCTX.get()
        } else {
            ScriptCtx {
                sc_sid: set_sid,
                sc_seq: 0,
                sc_lnum: LineNr::ZERO,
                sc_chan: 0,
            }
        };
        set_option_sctx(opt_idx, opt_flags, script_ctx);
    }

    let scope_both =
        !opt_flags.has(OptionSetFlags::LOCAL) && !opt_flags.has(OptionSetFlags::GLOBAL);
    if scope_both {
        if option_is_global_local(opt_idx) {
            // A bare `:set` on a global-local option drops the local
            // value rather than assigning it too.
            let varp_local = get_varp_scope(opt_idx, OptionSetFlags::LOCAL);
            write_slot(opt_idx, varp_local, get_option_unset_value(opt_idx));
        } else {
            // The callback may have rewritten what it was handed, so the
            // value is read back rather than taken from `new_value`. A
            // purely global option's variable already is the global one.
            let varp_global = get_varp_scope(opt_idx, OptionSetFlags::GLOBAL);
            if varp_global != varp {
                write_slot(opt_idx, varp_global, slot_value(opt_idx, varp));
            }
        }
    }

    if direct {
        return (Ok(()), new_value);
    }

    // The autocommands go last, once every flag they might read is set.
    // Only a change to the current buffer's own value fires them: the
    // global value a `:setglobal` writes describes no buffer yet.
    let sets_current_value = || varp == get_varp_scope(opt_idx, OptionSetFlags::LOCAL);
    match opt_idx {
        OPT_SYNTAX if sets_current_value() => do_syntax_autocmd(Buf::current(), value_changed),
        // A modeline only forces the FileType autocommand when the
        // filetype really changed.
        OPT_FILETYPE
            if sets_current_value()
                && (!opt_flags.has(OptionSetFlags::MODELINE) || value_changed) =>
        {
            do_filetype_autocmd(Buf::current(), value_changed);
        }
        OPT_SPELLLANG if sets_current_value() => do_spelllang_source(Win::current()),
        _ => {}
    }

    // 'ruler', 'showcmd', 'columns' and 'laststatus' all move it.
    comp_col();

    match opt_idx {
        OPT_MOUSE => setmouse(),
        // 'formatlistpat' is what 'breakindentopt' list mode indents by.
        OPT_FORMATLISTPAT if Win::current().w_briopt_list() != 0 => {
            redraw_all_later(UPD_NOT_VALID);
        }
        // The global value reaches every tab page's windows.
        OPT_WINBAR if varp == option_var(opt_idx) => set_winbar_all(true),
        OPT_WINBAR => set_winbar(true),
        _ => {}
    }

    if Win::current().w_curswant() != ColNr::MAX
        && opt.flags & (OPT_FLAG_CURSWANT | OPT_FLAG_REDR_ALL) as uint32_t != 0
        && opt.flags & OPT_FLAG_HL_ONLY as uint32_t == 0
    {
        Win::current().set_w_set_curswant(true);
    }

    check_redraw(opt.flags);

    mark_option_was_set(opt_idx);

    // Trust is kept apart from the temporary secure mode the side effects
    // ran under: a value from a restricted context, or amending one that
    // was, is insecure unless the callback vetted it, and only a whole,
    // trusted replacement clears the mark.
    let flagsp = insecure_flag(Win::current_or_none(), opt_idx, opt_flags);
    let flagsp_local =
        scope_both.then(|| insecure_flag(Win::current_or_none(), opt_idx, OptionSetFlags::LOCAL));
    if !value_checked && value_untrusted {
        flagsp.set(true);
        if let Some(local) = flagsp_local {
            local.set(true);
        }
    } else if value_replaced {
        flagsp.set(false);
        if let Some(local) = flagsp_local {
            local.set(false);
        }
    }

    (Ok(()), new_value)
}

/// What an `OptionSet` autocommand is told the option held before.
#[derive(Debug)]
struct OldValues {
    /// What was in effect: for `:setlocal` on a global-local option with no
    /// local value, whatever the option read through.
    used: OptVal,
    global: OptVal,
    local: OptVal,
}

/// Give an option a new value, with everything that entails.
///
/// Takes ownership of `value`. See the module docs for the ordering; see
/// [`did_set_option`] for `set_sid`, `direct` and `value_replaced`.
///
/// Returns an untranslated error message.
pub(crate) fn set_option(
    opt_idx: OptIndex,
    mut value: OptVal,
    opt_flags: OptionSetFlags,
    set_sid: ScriptId,
    direct: bool,
    value_replaced: bool,
) -> Result<(), OptError> {
    debug_assert!(opt_idx != OPT_INVALID);
    let opt = get_option(opt_idx);

    if !direct {
        // Nothing the value could run is reached in a restricted context.
        if (SECURE.get() != 0 || SANDBOX.get() != 0) && opt.flags & OPT_FLAG_SECURE != 0 {
            return Err(E_SECURE.into());
        }
        let mut args = OptSet::new(opt_idx, opt_flags, value);
        validate_and_prepare_option_value(&mut args)?;
        value = args.os_newval;
        // A "func" option's string must name a function or be a lambda.
        // Checked before the store, so that an invalid one leaves the old
        // callback in place; parsing evaluates, so a dry run never gets
        // here.
        if let OptVal::String(text) = &value
            && opt.flags & OPT_FLAG_FUNC != 0
            && !text.is_empty()
        {
            match callback_from_option(text.as_cstr()) {
                Ok(parsed) => parsed.into_iter().for_each(|mut cb| cb.clear()),
                Err(_) => return Err(E_INVARG.into()),
            }
        }
    } else if let OptVal::String(text) = &value
        && !opt.schema.is_empty()
    {
        // The editor's own direct writes of a dict option are held to its
        // grammar too.
        opt_strings_check(text.as_bytes(), opt.schema)?;
    }

    let scope_local = opt_flags.has(OptionSetFlags::LOCAL);
    let scope_global = opt_flags.has(OptionSetFlags::GLOBAL);
    let scope_both = !scope_local && !scope_global;
    // True only for a global-local option, by construction.
    let is_opt_local_unset = is_option_local_value_unset(opt_idx);

    // `:set opt=val` on a global-local option resets the local value, so
    // it is the global variable that is being written.
    let varp = if scope_both && option_is_global_local(opt_idx) {
        option_var(opt_idx)
    } else {
        get_varp_scope(opt_idx, opt_flags)
    };

    // Copies of what the variables hold now, for the autocommand: it may
    // close the buffer they live in. A direct set fires none, and is shown
    // nothing. A Lua function is shown as its description
    // ([`OptVal::snapshot`]).
    let old_values = (!direct).then(|| {
        let snapshot = |slot| slot_value(opt_idx, slot).snapshot();
        let varp_global = get_varp_scope(opt_idx, OptionSetFlags::GLOBAL);
        let global = snapshot(varp_global);
        // An unset local value reads as the global one.
        let local = if is_opt_local_unset {
            global.clone()
        } else {
            snapshot(get_varp_scope(opt_idx, OptionSetFlags::LOCAL))
        };
        let used = if scope_local && is_opt_local_unset {
            snapshot(get_varp(opt_idx))
        } else {
            snapshot(varp)
        };
        OldValues {
            used,
            global,
            local,
        }
    });
    let new_value = if direct {
        OptVal::Nil
    } else {
        value.snapshot()
    };

    let secure_saved = SECURE.get();
    // Secure mode for a value from a modeline, the sandbox or secure mode,
    // and for amending a value that was set insecurely. A whole replacement
    // inherits only the current context's restrictions.
    let value_untrusted = SECURE.get() != 0
        || SANDBOX.get() != 0
        || opt_flags.has(OptionSetFlags::MODELINE)
        || (!value_replaced && insecure_flag(Win::current_or_none(), opt_idx, opt_flags).is_set());
    if value_untrusted {
        SECURE.set(1);
    }

    let old = replace_slot(opt_idx, varp, value);
    let mut args = OptSet::new(opt_idx, opt_flags, new_value);
    args.os_varp = varp;
    args.os_oldval = old.value;
    let (errmsg, new_value) = did_set_option(
        args,
        old.unset,
        set_sid,
        direct,
        value_replaced,
        value_untrusted,
    );

    SECURE.set(secure_saved);

    if errmsg.is_ok()
        && let Some(old_values) = old_values
    {
        let for_ui = (opt.flags & OPT_FLAG_UI_OPTION as uint32_t != 0).then(|| new_value.clone());
        if starting.get() == 0 {
            apply_optionset_autocmd(
                opt_idx,
                opt_flags,
                old_values.used,
                old_values.global,
                old_values.local,
                new_value,
            );
        }
        if let Some(new_value) = for_ui {
            ui_call_option_set(ApiString::from_cstr(opt.fullname), new_value.into_object());
        }
    }

    errmsg
}

/// Write a value with no side effects at all: no callback, no autocommand,
/// no validation. Only for values the editor itself computed. Takes
/// ownership of `value`.
pub(crate) fn set_option_direct(
    opt_idx: OptIndex,
    value: OptVal,
    opt_flags: OptionSetFlags,
    set_sid: ScriptId,
) {
    if is_option_hidden(opt_idx) {
        return;
    }
    // Nothing can report an error on this path, which is what the assertion
    // says.
    let errmsg = set_option(opt_idx, value, opt_flags, set_sid, true, true);
    debug_assert!(errmsg.is_ok());
}

/// Give an option a new value the way a script would. Takes ownership of
/// `value`.
///
/// Returns an untranslated error message.
///
/// The message is the caller's: the `did_set_*` callbacks format into a
/// buffer belonging to this frame, and the answer is copied out of it.
/// Upstream answers a pointer into one static buffer shared by every
/// setter, which a second rejection — an autocommand's, say — overwrites.
pub(crate) fn set_option_value(
    opt_idx: OptIndex,
    value: OptVal,
    opt_flags: OptionSetFlags,
) -> Result<(), OptError> {
    set_option_value_replaced(opt_idx, value, opt_flags, true)
}

/// [`set_option_value`], saying whether the value replaces the old one
/// whole (`value_replaced`) or amends it — which decides whether a value
/// set insecurely stays marked so.
pub(crate) fn set_option_value_replaced(
    opt_idx: OptIndex,
    value: OptVal,
    opt_flags: OptionSetFlags,
    value_replaced: bool,
) -> Result<(), OptError> {
    debug_assert!(opt_idx != OPT_INVALID);

    if SANDBOX.get() > 0 && get_option(opt_idx).flags & OPT_FLAG_SECURE != 0 {
        return Err(OptError::Static(E_SANDBOX));
    }
    set_option(opt_idx, value, opt_flags, 0, false, value_replaced)
}

/// Drop a global-local option's local value, so it reads through to the
/// global one again.
pub(crate) fn unset_option_local_value(opt_idx: OptIndex) -> Result<(), OptError> {
    debug_assert!(option_is_global_local(opt_idx));
    set_option_value(
        opt_idx,
        get_option_unset_value(opt_idx),
        OptionSetFlags::LOCAL,
    )
}

/// [`set_option_value`] for a name that may be one of the terminal options,
/// which are accepted and discarded rather than reported as unknown.
pub(crate) fn set_option_value_handle_tty(
    name: &[u8],
    opt_idx: OptIndex,
    value: OptVal,
    opt_flags: OptionSetFlags,
    value_replaced: bool,
) -> Result<(), OptError> {
    if opt_idx != OPT_INVALID {
        return set_option_value_replaced(opt_idx, value, opt_flags, value_replaced);
    }
    if is_tty_option(name) {
        return Ok(());
    }
    let name = crate::message_fmt::msg_bytes(name);
    Err(OptError::formatted(tr!("E355: Unknown option: {name}")))
}

/// [`set_option_value`], reporting a rejection as an error message.
pub(crate) fn set_option_value_give_err(
    opt_idx: OptIndex,
    value: OptVal,
    opt_flags: OptionSetFlags,
) {
    if let Err(errmsg) = set_option_value(opt_idx, value, opt_flags) {
        emsg_text(errmsg.to_string());
    }
}

/// Attribute a list of options to the script currently running, for the
/// options another option's callback has just overridden on its behalf.
pub(crate) fn didset_options_sctx(opt_flags: OptionSetFlags, opts: &[OptIndex]) {
    for &opt_idx in opts {
        set_option_sctx(opt_idx, opt_flags, CURRENT_SCTX.get());
    }
}
