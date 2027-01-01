//! Which copy of a value a scope is looking at — the `varp` plumbing.
//!
//! An option's value lives in a variable, and which variable depends on the
//! scope: a global one in the option table's `var`, a window-local one in
//! `win->w_onebuf_opt`, a buffer-local one in the buffer. A *global-local*
//! option has both, and its local copy carries a sentinel meaning "not set
//! here" — an empty string, a negative number, or `NO_LOCAL_UNDOLEVEL`.
//!
//! [`get_varp_from`] answers "which variable does this option read from
//! right now", following that fallback; [`get_varp_scope_from`] answers the
//! same question for an explicit `:setglobal`/`:setlocal`, and is the one
//! caller that must see the sentinel rather than fall back.
//!
//! The result is an [`OptSlot`] (see [`super::slot`]): which of the three
//! types the option is, and then either the selector naming its field of
//! the global record or a handle to the window, buffer or syntax block
//! holding its own copy plus the selector naming that field.
//! [`super::value`] is where it gets read or written.

#![forbid(unsafe_code)]

use crate::option::defs::{OPT_VAL_TYPE_BOOLEAN, OPT_VAL_TYPE_NUMBER, OPT_VAL_TYPE_STRING};
use crate::undo::NO_LOCAL_UNDOLEVEL;
use core::ffi::c_int;

use crate::message::iemsg;
use i18n::gettext;
// The generated index enum and `local_var`, the ladder naming each local
// option's field.
use crate::option::defs::{OptIndex, OptScope, OptValType, OptVar, OptionSetFlags};
use crate::options::*;
use crate::optionstr::OptString;
use crate::os::libc::ssize_t;
use crate::types::OptInt;
use crate::winlayer::{Buf, Win};

use super::{
    BoolVar, CbVar, NumVar, OPT_SCOPE_BUF, OPT_SCOPE_GLOBAL, OPT_SCOPE_TAB, OPT_SCOPE_WIN, OptSlot,
    StrVar, WinOptSet, get_option,
};

/// The [`OptSlot`] naming one field of `$buf`. The generated ladder
/// (`crate::options::local_var`) names every local option's field with these.
macro_rules! buf_var {
    ($buf:expr, $field:ident) => {
        $crate::option::OptSlot::from($crate::option::Local::Buf(
            $buf,
            const { $crate::global_cell::field!($crate::types::Buffer, $field) },
        ))
    };
}
pub(crate) use buf_var;

/// [`buf_var`] for a field of a window's `w_onebuf_opt`.
macro_rules! win_var {
    ($win:expr, $field:ident) => {
        $crate::option::OptSlot::from($crate::option::Local::Win(
            $win,
            $crate::option::WinOptSet::One,
            const { $crate::global_cell::field!($crate::option::WinOpt, $field) },
        ))
    };
}
pub(crate) use win_var;

/// [`buf_var`] for the four 'spell*' options, which live with the syntax
/// block and are reached through the window.
macro_rules! spell_var {
    ($win:expr, $field:ident) => {
        $crate::option::OptSlot::from($crate::option::Local::Syn(
            $win,
            const { $crate::global_cell::field!($crate::types::SynBlock, spell.$field) },
        ))
    };
}
pub(crate) use spell_var;

/// What "not set here" looks like in a global-local option's local copy.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum Unset {
    /// The option is local only: whatever its variable holds is the value.
    Never,
    /// The usual sentinel — the empty string, or a negative number.
    Sentinel,
    /// 'undolevels' keeps its own, because 0 is a real value there.
    NoLocalUndolevel,
}

impl Unset {
    /// Whether `local` holds this sentinel rather than a value of its own.
    fn holds(self, local: OptSlot) -> bool {
        match (self, local) {
            (Unset::Never, _) | (_, OptSlot::None) => false,
            // An empty local copy is "not set here" whether the field owns
            // the empty string or owns nothing at all.
            (Unset::Sentinel, OptSlot::String(var)) => var.first_byte() == 0,
            (Unset::Sentinel, OptSlot::Boolean(var)) => var.get() < 0,
            (Unset::Sentinel, OptSlot::Number(var)) => var.get() < 0,
            // An empty callback option names no callback.
            (Unset::Sentinel, OptSlot::Callback(var)) => !var.is_set(),
            (Unset::NoLocalUndolevel, OptSlot::Number(var)) => {
                var.get() == OptInt::from(NO_LOCAL_UNDOLEVEL)
            }
            (Unset::NoLocalUndolevel, _) => {
                unreachable!("only 'undolevels' carries that sentinel")
            }
        }
    }
}

/// Where an option keeps its global value: the variable its row names, or —
/// for an immutable option, which has nowhere to keep one — its own current
/// default, read in place.
///
/// This is the only place [`OptVar`] becomes a slot.
pub(crate) fn option_var(opt_idx: OptIndex) -> OptSlot {
    match get_option(opt_idx).var {
        OptVar::NoGlobal => OptSlot::None,
        OptVar::Boolean(field) => OptSlot::Boolean(BoolVar::Global(field)),
        OptVar::Number(field) => OptSlot::Number(NumVar::Global(field)),
        OptVar::String(field) => OptSlot::String(StrVar::Global(field)),
        OptVar::Callback(field) => OptSlot::Callback(CbVar::Global(field)),
        // An immutable option has no variable; its own current default is
        // the value, read (and written, if anything ever got that far) in
        // place. Which arm it is still comes from the row's declared type.
        OptVar::OwnDefault => match super::option_get_type(opt_idx) {
            OPT_VAL_TYPE_BOOLEAN => OptSlot::Boolean(BoolVar::OwnDefault(opt_idx)),
            OPT_VAL_TYPE_NUMBER => OptSlot::Number(NumVar::OwnDefault(opt_idx)),
            OPT_VAL_TYPE_STRING => OptSlot::String(StrVar::OwnDefault(opt_idx)),
            type_0 => unreachable!("option value type {type_0}"),
        },
    }
}

/// Whether an option is hidden: immutable, and reading its own default in
/// place, so a write through its variable could not be observed anyway.
pub(crate) fn is_option_hidden(opt_idx: OptIndex) -> bool {
    if opt_idx == OPT_INVALID {
        return false;
    }
    let opt = get_option(opt_idx);
    opt.immutable && matches!(opt.var, OptVar::OwnDefault)
}

/// Whether the table declares `type_0` as the option's type.
pub(crate) fn option_has_type(opt_idx: OptIndex, type_0: OptValType) -> bool {
    opt_idx != OPT_INVALID && get_option(opt_idx).type_0 == type_0
}

/// Whether the option is a callback ("func"/"expr") option, whose variable
/// holds a `Callback`: 'operatorfunc', 'foldexpr', …
pub(crate) fn is_callback_option(opt_idx: OptIndex) -> bool {
    opt_idx != OPT_INVALID
        && get_option(opt_idx).flags & (super::OPT_FLAG_FUNC | super::OPT_FLAG_EXPR) != 0
}

/// Whether a value of type `type_0` can be stored in the option: its
/// declared type, or a Lua function for a callback option.
pub(crate) fn option_takes_type(opt_idx: OptIndex, type_0: OptValType) -> bool {
    option_has_type(opt_idx, type_0)
        || (type_0 == crate::option::defs::OPT_VAL_TYPE_LUA && is_callback_option(opt_idx))
}

/// Whether the option exists in `scope`.
pub(crate) fn option_has_scope(opt_idx: OptIndex, scope: OptScope) -> bool {
    assert!(scope <= OPT_SCOPE_TAB, "{scope} is not a scope");
    c_int::from(get_option(opt_idx).scope_flags) & 1 << scope != 0
}

/// The option's buffer and window scopes, or 0 for "no such option". The
/// tab scope is independent of the other three and left out.
fn local_scopes(opt_idx: OptIndex) -> u32 {
    if opt_idx == OPT_INVALID {
        return 0;
    }
    u32::from(get_option(opt_idx).scope_flags) & (1 << OPT_SCOPE_BUF | 1 << OPT_SCOPE_WIN)
}

/// Whether the option has both a global value and a buffer or window one.
/// A tab-local value does not make an option global-local.
pub(crate) fn option_is_global_local(opt_idx: OptIndex) -> bool {
    local_scopes(opt_idx) != 0 && option_has_scope(opt_idx, OPT_SCOPE_GLOBAL)
}

/// Whether the option has a global value and no buffer or window one.
pub(crate) fn option_is_global_only(opt_idx: OptIndex) -> bool {
    opt_idx != OPT_INVALID
        && local_scopes(opt_idx) == 0
        && option_has_scope(opt_idx, OPT_SCOPE_GLOBAL)
}

/// Whether the option's only scope (the tab one aside) is a window.
pub(crate) fn option_is_window_local(opt_idx: OptIndex) -> bool {
    opt_idx != OPT_INVALID
        && !option_has_scope(opt_idx, OPT_SCOPE_GLOBAL)
        && !option_has_scope(opt_idx, OPT_SCOPE_BUF)
        && option_has_scope(opt_idx, OPT_SCOPE_WIN)
}

/// Where in a window's or buffer's array of values this option's sits.
pub(crate) fn option_scope_idx(opt_idx: OptIndex, scope: OptScope) -> ssize_t {
    get_option(opt_idx).scope_idx[scope as usize]
}

/// The variable an explicit `:setglobal`/`:setlocal` reaches, given the
/// buffer and window that stand for "local".
pub(crate) fn get_varp_scope_from(
    opt_idx: OptIndex,
    opt_flags: OptionSetFlags,
    buffer: Buf,
    win: Win,
) -> OptSlot {
    if opt_flags.has(OptionSetFlags::GLOBAL) && !option_is_global_only(opt_idx) {
        // A window-local option's global copy is its own field in the
        // window's second `WinOpt`, not the table's `var`.
        if option_is_window_local(opt_idx) {
            return get_varp_from(opt_idx, buffer, win).in_set(WinOptSet::All);
        }
        return option_var(opt_idx);
    }
    if opt_flags.has(OptionSetFlags::LOCAL) && option_is_global_local(opt_idx) {
        // The local variable itself, sentinel and all.
        return match local_var(opt_idx, buffer, win) {
            Some((local, _)) => local,
            None => unreachable!("option {opt_idx} has no local variable"),
        };
    }
    get_varp_from(opt_idx, buffer, win)
}

/// [`get_varp_scope_from`] for the current buffer and window.
pub(crate) fn get_varp_scope(opt_idx: OptIndex, opt_flags: OptionSetFlags) -> OptSlot {
    let (buffer, win) = (Buf::current(), Win::current());
    get_varp_scope_from(opt_idx, opt_flags, buffer, win)
}

/// The variable the option reads from right now, for the given buffer and
/// window: the local one where it is set, the global one otherwise.
///
/// The answer names the holder and the field, not an address, so it reads
/// nothing until it is used and stays a name for the same variable however
/// long it is kept — across a `did_set_*` callback included.
pub(crate) fn get_varp_from(opt_idx: OptIndex, buffer: Buf, win: Win) -> OptSlot {
    let global = option_var(opt_idx);
    if is_option_hidden(opt_idx) || option_is_global_only(opt_idx) {
        return global;
    }
    let (local, unset) = local_var(opt_idx, buffer, win).unwrap_or_else(|| {
        iemsg(gettext(c"E356: get_varp ERROR"));
        // Upstream falls through to 'wrapmargin' rather than returning
        // null; every caller reads the result.
        (buf_var!(buffer, b_p_wm), Unset::Never)
    });
    if unset.holds(local) { global } else { local }
}

/// [`get_varp_from`] for the current buffer and window.
#[inline]
pub(crate) fn get_varp(opt_idx: OptIndex) -> OptSlot {
    get_varp_from(opt_idx, Buf::current(), Win::current())
}
