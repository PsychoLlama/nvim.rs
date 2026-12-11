//! Vetting a new value before anything is allowed to see it.
//!
//! Two rounds, and the difference between them matters.
//! [`validate_num_option`] rejects a number the option can never hold —
//! that is a user error and the set fails. [`check_num_option_bounds`] then
//! clamps the handful of options whose limit is the size of the screen
//! ('lines', 'columns', 'scroll', 'scrolljump', 'pumblend'): those report a
//! message *and* take the corrected value, because the screen can shrink
//! under a value that was legal when it was set.
//!
//! [`validate_and_prepare_option_value`] runs both, and the rest of what a
//! value is vetted for before it is stored.

#![forbid(unsafe_code)]

use crate::message_fmt::msg_cstr;
use crate::option::B_IMODE_LAST;
use crate::tr;
use crate::winlayer::Win;
use core::ffi::{CStr, c_int};

use crate::message::{E_INVARG, E_POSITIVE, E_SCROLL, E_WINHEIGHT, E_WINWIDTH};
use crate::option::defs::{MAX_MCO, OptError, OptIndex, OptVal, OptionSetFlags};
use crate::option::vars::{p_wh, p_wiw, p_wmh, p_wmw};
use crate::options::*;
use crate::os::cshim::gettext;
use crate::types::OptInt;
use crate::ui::state::ROWS;
use crate::window::{min_rows_for_all_tabpages, win_default_scroll};

use super::{
    MAX_NUMBERWIDTH, MIN_COLUMNS, SB_MAX, TABSTOP_MAX, get_option, get_option_unset_value,
    get_varp_scope_from, option_is_global_local, option_takes_type, option_var, optval_type_name,
    slot_value,
};
use crate::message::E_UNSUPPORTEDOPTION;
use crate::option::defs::OptSet;
use crate::optionstr::opt_strings_check;

/// The two messages the quickfix-stack bounds report.
const E_QUICKFIX_TOO_FEW: &CStr =
    c"E1542: Cannot have a negative or zero number of quickfix/location lists";
const E_QUICKFIX_TOO_MANY: &CStr =
    c"E1543: Cannot have more than a hundred quickfix/location lists";

/// The most matches 'maxsearchcount' may ask the search-count display for.
const MAX_SEARCH_COUNT: c_int = 9999;

/// "E487: Argument must be positive", for a value below its floor.
fn too_small() -> OptError {
    E_POSITIVE.into()
}

/// "E474: Invalid argument", for a value the option cannot hold at all.
fn invalid() -> OptError {
    E_INVARG.into()
}

/// The bound test almost every numeric option shares. `low` and `high` are
/// inclusive; each side names its own message, because "too small" is
/// usually E487 but is E474 for the options where a small value is not
/// wrong so much as meaningless.
fn bounded(
    value: OptInt,
    low: OptInt,
    below: OptError,
    high: OptInt,
    above: OptError,
) -> Result<(), OptError> {
    if value < low {
        Err(below)
    } else if value > high {
        Err(above)
    } else {
        Ok(())
    }
}

/// Clamp the options whose limit is the size of the screen. Unlike
/// [`validate_num_option`], a message here comes with a corrected value: it
/// is a warning, not a rejection.
///
pub(crate) fn check_num_option_bounds(
    opt_idx: OptIndex,
    newval: &mut OptInt,
    win: Win,
) -> Result<(), OptError> {
    let mut errmsg = Ok(());
    match opt_idx {
        OPT_LINES => {
            let least = min_rows_for_all_tabpages();
            if *newval < OptInt::from(least) {
                errmsg = Err(OptError::formatted(tr!(
                    "E593: Need at least {least} lines"
                )));
                *newval = OptInt::from(least);
            }
            *newval = (*newval).min(OptInt::from(c_int::MAX));
        }
        OPT_COLUMNS => {
            if *newval < OptInt::from(MIN_COLUMNS) {
                errmsg = Err(OptError::formatted(tr!(
                    "E594: Need at least {MIN_COLUMNS} columns"
                )));
                *newval = OptInt::from(MIN_COLUMNS);
            }
            *newval = (*newval).min(OptInt::from(c_int::MAX));
        }
        // 'pumblend' saturates silently rather than reporting.
        OPT_PUMBLEND => *newval = (*newval).clamp(0, 100),
        OPT_SCROLLJUMP => {
            if *newval < -100 || *newval >= OptInt::from(ROWS.get()) {
                errmsg = Err(E_SCROLL.into());
                *newval = 1;
            }
        }
        OPT_SCROLL => {
            let height = win.w_view_height();
            if *newval <= 0 || (*newval > OptInt::from(height) && height > 0) {
                // Zero is how `:set scroll=0` asks for the default, so
                // it is corrected without a message.
                if *newval != 0 {
                    errmsg = Err(E_SCROLL.into());
                }
                *newval = win_default_scroll(win);
            }
        }
        _ => {}
    }
    errmsg
}

/// Reject a number the option can never hold. A message here fails the set;
/// `newval` is only written by the two options that answer a legal but
/// meaningless value with a fixed one.
///
pub(crate) fn validate_num_option(
    opt_idx: OptIndex,
    newval: &mut OptInt,
    win: Win,
) -> Result<(), OptError> {
    let value = *newval;
    // Every numeric option ends up in an `int` somewhere down the line.
    if value < OptInt::from(c_int::MIN) || value > OptInt::from(c_int::MAX) {
        return Err(invalid());
    }
    let errmsg = match opt_idx {
        OPT_HELPHEIGHT | OPT_TITLELEN | OPT_UPDATECOUNT | OPT_REPORT | OPT_UPDATETIME
        | OPT_SIDESCROLL | OPT_FOLDLEVEL | OPT_TEXTWIDTH | OPT_WRAPMARGIN | OPT_WRITEDELAY
        | OPT_TIMEOUTLEN | OPT_CMDHEIGHT => bounded(value, 0, too_small(), OptInt::MAX, invalid()),
        // An indent step as wide as a tab stop may be, no wider.
        OPT_SHIFTWIDTH => bounded(value, 0, too_small(), OptInt::from(TABSTOP_MAX), invalid()),
        // Any negative 'softtabstop' means "use 'shiftwidth'".
        OPT_SOFTTABSTOP => bounded(
            value,
            OptInt::MIN,
            invalid(),
            OptInt::from(TABSTOP_MAX),
            invalid(),
        ),
        OPT_CMDWINHEIGHT => bounded(value, 1, too_small(), OptInt::MAX, invalid()),
        // The four window-size options each cross-check their partner.
        OPT_WINHEIGHT if value >= 1 && p_wmh() > value => Err(E_WINHEIGHT.into()),
        OPT_WINHEIGHT => bounded(value, 1, too_small(), OptInt::MAX, invalid()),
        OPT_WINMINHEIGHT => bounded(value, 0, too_small(), p_wh(), E_WINHEIGHT.into()),
        OPT_WINWIDTH if value >= 1 && p_wmw() > value => Err(E_WINWIDTH.into()),
        OPT_WINWIDTH => bounded(value, 1, too_small(), OptInt::MAX, invalid()),
        OPT_WINMINWIDTH => bounded(value, 0, too_small(), p_wiw(), E_WINWIDTH.into()),
        // 'maxcombine' is fixed: whatever is asked for, this is the answer.
        OPT_MAXCOMBINE => {
            *newval = OptInt::from(MAX_MCO);
            Ok(())
        }
        OPT_HISTORY => bounded(value, 0, too_small(), 10000, invalid()),
        // 'pyxversion' only ever means Python 3; 0 asks for the default.
        OPT_PYXVERSION => match value {
            0 => {
                *newval = 3;
                Ok(())
            }
            3 => Ok(()),
            _ => Err(invalid()),
        },
        OPT_REGEXPENGINE => bounded(value, 0, invalid(), 2, invalid()),
        OPT_SCROLLOFF | OPT_SIDESCROLLOFF => {
            if value < 0 {
                Err(too_small())
            } else {
                Ok(())
            }
        }
        // A negative pad is meaningless rather than too small.
        OPT_SCROLLOFFPAD if value < 0 => Err(invalid()),
        OPT_CONCEALLEVEL => bounded(value, 0, too_small(), 3, invalid()),
        OPT_NUMBERWIDTH => bounded(
            value,
            1,
            too_small(),
            OptInt::from(MAX_NUMBERWIDTH),
            invalid(),
        ),
        OPT_IMINSERT => bounded(value, 0, invalid(), B_IMODE_LAST, invalid()),
        // 'imsearch' has one value more than 'iminsert': -1 is "follow it".
        OPT_IMSEARCH => bounded(value, -1, invalid(), B_IMODE_LAST, invalid()),
        // 'channel' is read-only; every value is refused.
        OPT_CHANNEL => Err(invalid()),
        OPT_SCROLLBACK => bounded(value, -1, invalid(), OptInt::from(SB_MAX), invalid()),
        OPT_TABSTOP => bounded(value, 1, too_small(), OptInt::from(TABSTOP_MAX), invalid()),
        OPT_CHISTORY | OPT_LHISTORY => bounded(
            value,
            1,
            E_QUICKFIX_TOO_FEW.into(),
            100,
            E_QUICKFIX_TOO_MANY.into(),
        ),
        OPT_MAXSEARCHCOUNT => bounded(
            value,
            1,
            too_small(),
            OptInt::from(MAX_SEARCH_COUNT),
            invalid(),
        ),
        _ => Ok(()),
    };
    errmsg?;
    check_num_option_bounds(opt_idx, newval, win)
}

/// Vet a value before it is stored, with no side effects: the right type
/// for the option, a number within bounds, an immutable option unchanged,
/// a dict option's grammar, and whatever the option's own validator
/// checks. `args.os_newval` may be rewritten — an unset value becomes the
/// option's "not set here" sentinel (or, for an option with no local
/// value of its own, the global value), and a number may be clamped.
///
/// A global-local option's local value may always be unset, so neither the
/// sentinel nor nil goes any further.
pub(crate) fn validate_and_prepare_option_value(args: &mut OptSet) -> Result<(), OptError> {
    let (opt_idx, opt_flags) = (args.os_idx, args.os_flags);
    let global_local = option_is_global_local(opt_idx);
    if opt_flags.has(OptionSetFlags::LOCAL)
        && global_local
        && args.os_newval == get_option_unset_value(opt_idx)
    {
        return Ok(());
    }
    let opt = get_option(opt_idx);
    let mut unset = false;
    if args.os_newval.is_nil() {
        // A global value has no "unset" state to fall back to.
        if opt_flags == OptionSetFlags::GLOBAL {
            return Err(gettext(c"Cannot unset global option value").into());
        }
        // A global-local option's local value is unset; any other
        // option's local value is the global one.
        if global_local {
            args.os_newval = get_option_unset_value(opt_idx);
            unset = true;
        } else {
            let varp =
                get_varp_scope_from(opt_idx, OptionSetFlags::GLOBAL, args.os_buf, args.os_win);
            args.os_newval = slot_value(opt_idx, varp);
        }
    } else if !option_takes_type(opt_idx, args.os_newval.kind()) {
        let name = msg_cstr(opt.fullname);
        let want = msg_cstr(optval_type_name(opt.type_0));
        let got = msg_cstr(optval_type_name(args.os_newval.kind()));
        let rep = &args.os_newval;
        return Err(OptError::formatted(tr!(
            "Invalid value for option '{name}': expected {want}, got {got} {rep}"
        )));
    } else if let OptVal::Number(number) = &mut args.os_newval {
        // The check clamps in place, so it is handed the value's own word.
        validate_num_option(opt_idx, number, args.os_win)?;
    }

    if opt.immutable {
        let varp = get_varp_scope_from(opt_idx, opt_flags, args.os_buf, args.os_win);
        if unset || slot_value(opt_idx, varp) != args.os_newval {
            return Err(E_UNSUPPORTEDOPTION.into());
        }
    }
    if let OptVal::String(text) = &args.os_newval
        && !opt.schema.is_empty()
    {
        opt_strings_check(text.as_bytes(), opt.schema)?;
    }
    if let (false, Some(validate_cb)) = (unset, opt.opt_validate_cb) {
        let scope_both =
            !opt_flags.has(OptionSetFlags::LOCAL) && !opt_flags.has(OptionSetFlags::GLOBAL);
        // As `set_option` picks it: setting both scopes of a global-local
        // option writes the global value and resets the local one.
        args.os_varp = if scope_both && global_local {
            option_var(opt_idx)
        } else {
            get_varp_scope_from(opt_idx, opt_flags, args.os_buf, args.os_win)
        };
        args.os_oldval = slot_value(opt_idx, args.os_varp);
        let errmsg = validate_cb(args);
        args.os_oldval = OptVal::Nil;
        return errmsg;
    }
    Ok(())
}
