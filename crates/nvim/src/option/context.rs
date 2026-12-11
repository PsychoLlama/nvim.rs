//! Reading and writing an option as another window or buffer sees it.
//!
//! The API lets a caller name a window or buffer that is not the current
//! one. Rather than teach every accessor about that, these make the named
//! one current for the duration of a single get or set — which is also why
//! they are separate from `set.rs`: entering a buffer may borrow a hidden
//! window and a set can fire autocommands, so the choice of when to do it
//! is a decision of its own.

#![forbid(unsafe_code)]

use crate::context::{CtxSwitch, CtxSwitchFlags};
use crate::option::defs::{OptIndex, OptScope, OptVal, OptionSetFlags};
use crate::types::{Error, ScriptId};
use crate::window::win_find_tabpage;
use crate::winlayer::graph::{switch_buffer, switch_to};
use crate::winlayer::{Buf, Win};

use super::{
    OPT_SCOPE_BUF, OPT_SCOPE_GLOBAL, OPT_SCOPE_WIN, get_option_value, set_option_direct,
    set_option_value_handle_tty,
};

/// Which window or buffer an option is written as, for
/// [`set_option_direct_for`].
///
/// The scope and the thing it names travel together, so there is nothing to
/// cast: the `OptScope` tag plus a `void *` this used to take could be
/// mismatched at a call site and the mistake would only show as a window
/// pointer being read as a buffer.
#[derive(Clone, Copy, Debug)]
pub(crate) enum OptionTarget {
    /// A window, whose buffer comes with it — the option code reads both.
    Win(Win),
    /// A buffer, with the current window left where it is.
    Buf(Buf),
}

/// [`set_option_direct`] with another window or buffer standing in for the
/// current one.
///
/// This deliberately does not go through a [`CtxSwitch`]: that has side
/// effects of its own, and a direct write is supposed to have none.
/// Swapping the two globals is enough because nothing on this path looks at
/// anything else.
pub(crate) fn set_option_direct_for(
    opt_idx: OptIndex,
    value: OptVal,
    opt_flags: OptionSetFlags,
    set_sid: ScriptId,
    target: OptionTarget,
) {
    let saved = match target {
        OptionTarget::Win(win) => switch_to(win),
        OptionTarget::Buf(buf) => switch_buffer(buf),
    };
    set_option_direct(opt_idx, value, opt_flags, set_sid);
    saved.restore();
}

impl OptionTarget {
    /// The option scope this target is: what a `None` target (the global
    /// scope) is to the option table.
    pub(crate) fn scope_of(target: Option<Self>) -> OptScope {
        match target {
            None => OPT_SCOPE_GLOBAL,
            Some(OptionTarget::Win(_)) => OPT_SCOPE_WIN,
            Some(OptionTarget::Buf(_)) => OPT_SCOPE_BUF,
        }
    }
}

/// Make `target` current for an option get or set, answering the switch to
/// drop afterwards -- `None` when nothing had to be switched: the global
/// scope, or a target that is already current.
///
/// A window is entered without a redraw but with autocommands (a set fires
/// `OptionSet` there); a buffer is entered as a [`CtxSwitch`] buffer target.
fn switch_to_target(target: Option<OptionTarget>) -> Result<Option<CtxSwitch>, Error> {
    match target {
        None => Ok(None),
        Some(OptionTarget::Win(win)) if win.is_current() => Ok(None),
        Some(OptionTarget::Buf(buf)) if buf.is_current() => Ok(None),
        Some(OptionTarget::Win(win)) => {
            let tab = win_find_tabpage(win.id());
            let (switch, entered) = CtxSwitch::to_win(win, tab, CtxSwitchFlags::NO_DISPLAY);
            if !entered {
                switch.restore();
                return Err(Error::exception(c"Problem while switching windows"));
            }
            Ok(Some(switch))
        }
        Some(OptionTarget::Buf(buf)) => Ok(Some(CtxSwitch::to_buf(buf, CtxSwitchFlags::NONE))),
    }
}

/// [`get_option_value`] as `target` sees it; `None` is the global scope.
///
/// A buffer is not switched to, only made `curbuf` for the read (upstream
/// d9bea1959f): a get fires nothing, so it needs none of a switch's side
/// effects, and a statusline that reads every buffer's options would pay
/// for them per buffer and per redraw.
pub(crate) fn get_option_value_for(
    opt_idx: OptIndex,
    opt_flags: OptionSetFlags,
    target: Option<OptionTarget>,
) -> Result<OptVal, Error> {
    if let Some(OptionTarget::Buf(buf)) = target {
        let saved = switch_buffer(buf);
        let value = get_option_value(opt_idx, opt_flags);
        saved.restore();
        return Ok(value);
    }
    let switch = switch_to_target(target)?;
    let value = get_option_value(opt_idx, opt_flags);
    drop(switch);
    Ok(value)
}

/// [`set_option_value_handle_tty`] on `target`; `None` is the global scope.
/// `value_replaced` says the whole value was given, rather than an amendment
/// of the old one.
pub(crate) fn set_option_value_for(
    name: &[u8],
    opt_idx: OptIndex,
    value: OptVal,
    opt_flags: OptionSetFlags,
    target: Option<OptionTarget>,
    value_replaced: bool,
) -> Result<(), Error> {
    let switch = switch_to_target(target)?;
    let errmsg = set_option_value_handle_tty(name, opt_idx, value, opt_flags, value_replaced);
    drop(switch);
    errmsg.map_err(|errmsg| Error::exception(&errmsg.to_cstring()))
}
