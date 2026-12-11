//! The callbacks for the options holding a format string, and for the
//! session/history/shell specs alongside them.
//!
//! They are `pub` only so the generated option table can name them; see
//! [`super::frame`] for what they are handed.

#![forbid(unsafe_code)]

use crate::charset::getdigits_int_at;
use crate::drawscreen::comp_col;
use crate::drawscreen::state::RU_WID;
use crate::message::{verbose_open, verbose_stop};
use crate::option::defs::{OptError, OptSet, OptionSetFlags, StlSyntax};
use crate::option::vars::P_VFILE;
use crate::option::{did_set_title, get_option_default};
use crate::options::OPT_STATUSLINE;
use crate::statusline::state::STL_SYNTAX;
use crate::types::LineNr;
use crate::ui::state::UI_MESSAGES;
use crate::ui::ui_has;
use crate::winfloat::win_config_float;

use super::check_stl_option;
use super::frame::{invalid, new_bytes, varp, win};

pub fn did_set_iconstring(args: &mut OptSet) -> Result<(), OptError> {
    did_set_titleiconstring(args, StlSyntax::ICON)
}

pub fn did_set_titlestring(args: &mut OptSet) -> Result<(), OptError> {
    did_set_titleiconstring(args, StlSyntax::TITLE)
}

/// 'title' and 'icon' strings are only run through the statusline formatter
/// when they contain a `%` *and* that format is valid; otherwise they are
/// shown literally, so a bad format is not an error here.
pub(crate) fn did_set_titleiconstring(args: &OptSet, flagval: StlSyntax) -> Result<(), OptError> {
    let value = new_bytes(args);
    let formatted = value.contains(&b'%') && check_stl_option(value).is_ok();
    let mut syntax = STL_SYNTAX.get();
    if formatted {
        syntax |= flagval;
    } else {
        syntax -= flagval;
    }
    STL_SYNTAX.set(syntax);
    did_set_title();
    Ok(())
}

pub fn did_set_rulerformat(args: &mut OptSet) -> Result<(), OptError> {
    did_set_statustabline_rulerformat(args, true, false)
}

pub fn did_set_statuscolumn(args: &mut OptSet) -> Result<(), OptError> {
    did_set_statustabline_rulerformat(args, false, true)
}

pub fn did_set_statusline(args: &mut OptSet) -> Result<(), OptError> {
    did_set_statustabline_rulerformat(args, false, false)
}

pub fn did_set_tabline(args: &mut OptSet) -> Result<(), OptError> {
    did_set_statustabline_rulerformat(args, false, false)
}

/// The shared callback for every option holding a 'statusline' format:
/// 'statusline', 'tabline', 'winbar', 'statuscolumn' and 'rulerformat'. The
/// format was checked before it was stored.
///
/// Three of them need something extra. 'rulerformat' may open with
/// `%<width>(`, which reserves that many columns on the last line (unless
/// the messages are drawn by the UI). 'statuscolumn' caches a number width
/// per window, which a new format invalidates. And an empty *global*
/// 'statusline' or 'rulerformat' means "use the built-in one", so it is
/// replaced by the default rather than left blank.
pub(crate) fn did_set_statustabline_rulerformat(
    args: &OptSet,
    rulerformat: bool,
    statuscolumn: bool,
) -> Result<(), OptError> {
    let (wp, varp) = (win(args), varp(args));
    if rulerformat {
        RU_WID.set(0);
    } else if statuscolumn {
        wp.set_w_nrwidth_line_count(LineNr::ZERO);
    }

    let (idx, flags) = (args.os_idx, args.os_flags);
    let is_stl = idx == OPT_STATUSLINE;
    let global = flags.has(OptionSetFlags::GLOBAL) || !flags.has(OptionSetFlags::LOCAL);
    // What is read is what the variable holds: the frame's copy of the
    // new value, or the default an empty global value is given.
    let default;
    let text = if (is_stl || rulerformat) && global && new_bytes(args).is_empty() {
        default = get_option_default(idx, flags)
            .as_string()
            .expect("every option reaching here is a string option")
            .clone()
            .into_xstring();
        varp.set(default.clone());
        &default[..]
    } else {
        new_bytes(args)
    };
    // A floating window's status line is part of its frame.
    if is_stl && wp.w_floating() {
        win_config_float(wp, wp.config());
    }

    if rulerformat && !ui_has(UI_MESSAGES) && text.first() == Some(&b'%') {
        // Step past the `%` and an optional `-`; the width itself is read
        // as `getdigits_int` reads it, whose overflow behaviour is what
        // decides that an absurd width is no width at all.
        let at = 1 + usize::from(text.get(1) == Some(&b'-'));
        let (wid, past) = getdigits_int_at(text, at, true, 0);
        if wid != 0 && text.get(past) == Some(&b'(') {
            RU_WID.set(wid);
        }
    }
    if rulerformat {
        // The ruler's width decides where the last line's columns start.
        comp_col();
    }
    Ok(())
}

pub fn did_set_verbosefile(_args: &mut OptSet) -> Result<(), OptError> {
    verbose_stop();
    if P_VFILE.first_byte() != 0 && verbose_open().is_err() {
        return invalid();
    }
    Ok(())
}
