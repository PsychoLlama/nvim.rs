//! The callbacks for options that decide what the screen looks like.
//!
//! They are `pub` only so the generated option table can name them; see
//! [`super::frame`] for what they are handed.

#![forbid(unsafe_code)]

use crate::global_cell::field;
use crate::mbyte::Codepoint;
use crate::memory::XString;
use crate::strings::has_char;
use crate::types::{Handle, WinSplit};
use crate::window::{Z_INDEX_FLOAT_DEFAULT, check_colorcolumn};
use crate::winfloat::{ALIGN_LEFT, WIN_STYLE_UNUSED};
use core::ffi::{CStr, c_int, c_uint};

use crate::api::win_config::parse_winborder;
use crate::cursor::coladvance;
use crate::cursor_shape::{SHAPE_CURSOR, parse_shape_opt};
use crate::decoration::defs::VirtText;
use crate::drawscreen::{
    UPD_INVERTED, UPD_NOT_VALID, comp_col, redraw_all_later, redraw_curbuf_later, redraw_win_line,
};
use crate::eval::vars::{do_unlet, var_string_value};
use crate::ex_getln::check_opt_wim;
use crate::ex_getln::state::CMDPREVIEW;
use crate::highlight_group::init_highlight;
use crate::indent::briopt_check;
use crate::message::{messagesopt_changed, msg_grid_validate};
use crate::r#move::validate_virtcol;
use crate::option::defs::{OptError, OptSet, OptionSetFlags};
use crate::option::vars::{
    BREAKAT_FLAGS, P_BG, P_MOUSESCROLL, P_MOUSESCROLL_HOR, P_MOUSESCROLL_VERT, VE_FLAGS, WIM_FLAGS,
    p_breakat, p_km,
};
use crate::option::{fill_culopt_flags, parse_winhl_opt};
use crate::options::{OPT_AMBIWIDTH, OPT_VE_VALUES};
use crate::optionstr::BreakAt;
use crate::state::mode::{KM_STARTSEL, KM_STOPSEL};
use crate::types::{
    ColNr, FLOAT_RELATIVE_EDITOR, FloatAnchor, LPos, LineNr, OptInt, WinConfig, WinOpt,
};

use super::frame::{invalid, local_window, new_bytes, new_value, old_bytes, varp, win};
use super::{
    MOUSESCROLL_HOR_DFLT, MOUSESCROLL_VERT_DFLT, OptKeys, check_chars_options, check_signcolumn,
    check_str_opt, did_set_statustabline_rulerformat, did_set_str_generic, opt_strings_mask,
    terminal_notify_theme,
};
use crate::decoration::SCL_NUM;
use crate::normal::visual_active;
use crate::winlayer::{Win, buffers};

/// 'ambiwidth' decides how wide an ambiguous-width character is drawn, so
/// the two character options have to be re-checked against the new answer.
pub fn did_set_ambiwidth(_args: &mut OptSet) -> Result<(), OptError> {
    check_chars_options()
}

/// 'emoji' has the same reach as 'ambiwidth', so it re-checks the same
/// things — including 'ambiwidth' itself, whose mask depends on it.
pub fn did_set_emoji(_args: &mut OptSet) -> Result<(), OptError> {
    check_str_opt(OPT_AMBIWIDTH, None)?;
    check_chars_options()
}

/// Reload the highlight groups for a new 'background'.
///
/// The colour scheme may set 'background' back from under us while it is
/// being reloaded; when it does, the scheme is disowned (`g:colors_name`
/// unset), the value the user asked for is restored, and the highlighting
/// is built once more from the built-in defaults.
pub fn did_set_background(args: &mut OptSet) -> Result<(), OptError> {
    // Only the first byte distinguishes "dark" from "light".
    if old_bytes(args).first().copied().unwrap_or(0) == P_BG.first_byte() {
        return Ok(());
    }

    let dark = P_BG.first_byte() == b'd';
    init_highlight(false, false);

    // The global may have been changed by `init_highlight`.
    if dark != (P_BG.first_byte() == b'd') && var_string_value(b"g:colors_name").is_some() {
        let name = c"g:colors_name";
        // SAFETY: the name is a C string of the length given.
        let _ = do_unlet(name.to_bytes(), true);
        P_BG.set(XString::from_cstr(if dark { c"dark" } else { c"light" }));
        init_highlight(false, false);
    }

    // Terminal buffers pick their palette from the background.
    for buf in buffers() {
        terminal_notify_theme(buf, dark);
    }
    Ok(())
}

/// 'breakat' is consulted per character while wrapping, so it is kept as a
/// 256-entry lookup rather than re-scanned.
pub fn did_set_breakat(_args: &mut OptSet) -> Result<(), OptError> {
    derive_breakat_flags();
    Ok(())
}

/// The `'breakat'` character set itself, for the startup sweep, which has
/// no option frame to hand a callback.
pub(crate) fn derive_breakat_flags() {
    let mut chars = BreakAt::NONE;
    p_breakat(|value| {
        for &byte in value.to_bytes() {
            chars.insert(byte);
        }
    });
    BREAKAT_FLAGS.set(chars);
}

/// 'breakindentopt': applied to the window when it is the window's own
/// value. The grammar was checked against the option's schema already.
pub fn did_set_breakindentopt(args: &mut OptSet) -> Result<(), OptError> {
    let (wp, varp) = (win(args), varp(args));
    let local = field!(WinOpt, wo_briopt);
    let for_window = local_window(varp, wp, local);
    if !briopt_check(Some(new_value(args).as_cstr()), for_window) {
        return invalid();
    }
    // A window whose 'breakindentopt' asks for list indenting affects how
    // every other window's shared buffer wraps.
    if for_window.is_some() && wp.w_briopt_list() != 0 {
        redraw_all_later(UPD_NOT_VALID);
    }
    Ok(())
}

pub fn did_set_colorcolumn(args: &mut OptSet) -> Result<(), OptError> {
    let (wp, varp) = (win(args), varp(args));
    let local = field!(WinOpt, wo_cc);
    check_colorcolumn(
        Some(new_value(args).as_cstr()),
        local_window(varp, wp, local),
    )
}

/// 'cursorlineopt': the window's flags follow its own value, which was
/// vetted. A global assignment leaves the window alone.
pub fn did_set_cursorlineopt(args: &mut OptSet) -> Result<(), OptError> {
    if args.os_flags.has(OptionSetFlags::GLOBAL) {
        return Ok(());
    }
    let (wp, value) = (win(args), new_value(args));
    if fill_culopt_flags(Some(value.as_cstr()), wp).is_err() {
        return invalid();
    }
    Ok(())
}

pub fn did_set_display(args: &mut OptSet) -> Result<(), OptError> {
    // The mask is re-read; "uhex" changes how wide an unprintable
    // character is drawn (read from the mask where it is drawn), and
    // "msgsep" whether the message area is its own grid.
    did_set_str_generic(args)?;
    msg_grid_validate();
    Ok(())
}

pub fn did_set_guicursor(_args: &mut OptSet) -> Result<(), OptError> {
    parse_shape_opt(SHAPE_CURSOR)?;
    // The Visual-mode cursor shape is drawn as part of the line.
    if visual_active() {
        redraw_win_line(Win::current(), Win::current().cursor().lnum());
    }
    Ok(())
}

/// 'inccommand' cannot change while a preview is on screen, because the
/// preview was set up under the old value.
pub fn did_set_inccommand(_args: &mut OptSet) -> Result<(), OptError> {
    if CMDPREVIEW.get() {
        return invalid();
    }
    Ok(())
}

pub fn did_set_keymodel(_args: &mut OptSet) -> Result<(), OptError> {
    KM_STOPSEL.set(p_km(|value| has_char(value, Codepoint::byte(b'o'))));
    KM_STARTSEL.set(p_km(|value| has_char(value, Codepoint::byte(b'a'))));
    Ok(())
}

/// 'messagesopt': the values the message area works from, read from the
/// stored value, which was vetted.
pub fn did_set_messagesopt(_args: &mut OptSet) -> Result<(), OptError> {
    messagesopt_changed();
    Ok(())
}

/// 'mousescroll': `ver:<n>` and/or `hor:<n>`. A direction the value does
/// not mention keeps its built-in default rather than whatever the previous
/// value set.
pub fn did_set_mousescroll(_args: &mut OptSet) -> Result<(), OptError> {
    let mousescroll = P_MOUSESCROLL.get();
    let keys = OptKeys::parse(&mousescroll);
    let hor = keys.int(b"hor").unwrap_or(MOUSESCROLL_HOR_DFLT);
    let ver = keys.int(b"ver").unwrap_or(MOUSESCROLL_VERT_DFLT);
    drop(keys);
    P_MOUSESCROLL_HOR.set(OptInt::from(hor));
    P_MOUSESCROLL_VERT.set(OptInt::from(ver));
    Ok(())
}

pub fn did_set_selection(_args: &mut OptSet) -> Result<(), OptError> {
    // Whether the character under the cursor is inside the selection just
    // changed.
    if visual_active() {
        redraw_curbuf_later(UPD_INVERTED);
    }
    Ok(())
}

pub fn did_set_showcmdloc(_args: &mut OptSet) -> Result<(), OptError> {
    // The pending-command display shares the last line with the ruler.
    comp_col();
    Ok(())
}

pub fn did_set_signcolumn(args: &mut OptSet) -> Result<(), OptError> {
    let (wp, varp) = (win(args), varp(args));
    let local = field!(WinOpt, wo_scl);
    if check_signcolumn(Some(new_bytes(args)), local_window(varp, wp, local)).is_err() {
        return invalid();
    }
    // "number" shares the sign column with the number column, so
    // leaving or entering it invalidates the cached number width.
    if old_bytes(args).starts_with(b"nu") || wp.w_minscwidth() == SCL_NUM {
        wp.set_w_nrwidth_line_count(LineNr::ZERO);
    }
    Ok(())
}

/// 'virtualedit' keeps a mask beside its string, and the window-local one
/// uses an empty value to mean "no override" rather than "no virtual edit".
pub fn did_set_virtualedit(args: &mut OptSet) -> Result<(), OptError> {
    let wp = win(args);
    let local = args.os_flags.has(OptionSetFlags::LOCAL);
    // The variable being set is the window's own copy for `:setlocal` and
    // the global one otherwise -- which is the value the frame holds.
    let value = new_bytes(args);
    let store = |mask: c_uint| {
        if local {
            wp.set_wo_ve_flags(mask);
        } else {
            VE_FLAGS.set(mask);
        }
    };

    if local && value.is_empty() {
        store(0 as c_uint);
        return Ok(());
    }
    let Some(mask) = opt_strings_mask(value, &OPT_VE_VALUES, true) else {
        return invalid();
    };
    store(mask);
    if value != old_bytes(args) {
        // What column the cursor may sit in just changed.
        validate_virtcol(wp);
        coladvance(wp, wp.w_virtcol());
    }
    Ok(())
}

/// 'wildmode': the stages the command line steps through, from the stored
/// value, which was vetted.
pub fn did_set_wildmode(args: &mut OptSet) -> Result<(), OptError> {
    if let Ok(flags) = check_opt_wim(new_bytes(args)) {
        WIM_FLAGS.set(flags);
    }
    Ok(())
}

/// 'splitkeep': every window's remembered size starts from where it is
/// now.
pub fn did_set_splitkeep(_args: &mut OptSet) -> Result<(), OptError> {
    for wp in crate::winlayer::tab_windows() {
        let (height, winrow) = (wp.w_height(), wp.w_winrow());
        wp.set_w_prev_height(height);
        wp.set_w_prev_winrow(winrow);
    }
    Ok(())
}

pub fn did_set_winbar(args: &mut OptSet) -> Result<(), OptError> {
    did_set_statustabline_rulerformat(args, false, false)
}

/// Would `border_opt` be accepted as a floating window's border?
///
/// The API's parser is reused, which needs a whole window configuration to
/// write into and an error slot to report through; both are discarded.
pub(crate) fn parse_border_opt(border_opt: &CStr) -> bool {
    let mut fconfig = WinConfig {
        window: Handle::NONE,
        bufpos: LPos {
            lnum: LineNr::new(-1),
            col: ColNr::ZERO,
        },
        height: 0,
        width: 0,
        row: 0.0,
        col: 0.0,
        anchor: 0 as FloatAnchor,
        relative: FLOAT_RELATIVE_EDITOR,
        external: false,
        focusable: true,
        mouse: true,
        split: WinSplit::Left,
        zindex: c_int::try_from(Z_INDEX_FLOAT_DEFAULT).expect("the default z-index is small"),
        style: WIN_STYLE_UNUSED,
        border: false,
        shadow: false,
        border_chars: [[0; 32]; 8],
        border_hl_ids: [0; 8],
        border_attr: [0; 8],
        title: false,
        title_pos: ALIGN_LEFT,
        title_chunks: VirtText::new(),
        title_width: 0,
        footer: false,
        footer_pos: ALIGN_LEFT,
        footer_chunks: VirtText::new(),
        footer_width: 0,
        noautocmd: false,
        fixed: false,
        hide: false,
        _cmdline_offset: c_int::MAX,
    };
    // Whatever the call refused with is dropped rather than reported.
    parse_winborder(&mut fconfig, border_opt).unwrap_or(false)
}

pub fn did_set_winhighlight(args: &mut OptSet) -> Result<(), OptError> {
    let (wp, varp) = (win(args), varp(args));
    let local = field!(WinOpt, wo_winhl);
    if !parse_winhl_opt(Some(new_bytes(args)), local_window(varp, wp, local)) {
        return invalid();
    }
    Ok(())
}
