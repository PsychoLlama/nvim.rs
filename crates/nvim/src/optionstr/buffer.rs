//! The callbacks for options that decide how a buffer's text is read,
//! written and understood.
//!
//! They are `pub` only so the generated option table can name them; see
//! [`super::frame`] for what they are handed.

#![forbid(unsafe_code)]

use crate::fileio::EOL_MAC;
use crate::global_cell::field;
use crate::option::{B_IMODE_LMAP, B_IMODE_NONE, B_IMODE_USE_INSERT, option_var};
use crate::runtime::SID_NONE;
use core::ffi::c_uint;

use crate::charset::{buf_init_isk_chartab, init_isf_chartab, init_isi_chartab};
use crate::diff::{diffanchors_changed, diffopt_changed};
use crate::digraph::keymap_init;
use crate::drawscreen::{
    UPD_NOT_VALID, UPD_VALID, redraw_buf_later, redraw_later, status_redraw_buf,
};
use crate::fold::{
    fold_update_all, foldmethod_is_diff, foldmethod_is_expr, foldmethod_is_indent,
    foldmethod_is_marker, new_fold_level,
};
use crate::guard::SECURE;
use crate::indent::tabstop_parse;
use crate::indent_c::{cino_amounts_fit, parse_cino};
use crate::mark::defs::{FileMark, FileMarkView};
use crate::mbyte::canonize;
use crate::memline::ml_setflags;
use crate::option::defs::{OptError, OptSet, OptVal, OptionSetFlags};
use crate::option::vars::BKC_FLAGS;
use crate::option::{
    get_fileformat, redraw_titles, set_iminsert_global, set_imsearch_global, set_option_direct,
};
use crate::options::{
    OPT_BKC_VALUES, OPT_COMMENTS, OPT_ENCODING, OPT_FILEENCODING, OPT_ISFNAME, OPT_ISKEYWORD,
    OPT_VARSOFTTABSTOP,
};
use crate::spell::spell_reload;
use crate::types::{Buffer, Pos};
use crate::window::global_stl_height;

use super::OptStringRef;
use super::frame::{invalid, new_bytes, old_bytes, varp, win};
use super::{did_set_optexpr, opt_strings_flags};

/// 'backupcopy' keeps a mask beside its string at each scope; the value
/// was vetted before it was stored.
pub fn did_set_backupcopy(args: &mut OptSet) -> Result<(), OptError> {
    let (buf, opt_flags) = (args.os_buf, args.os_flags);
    let local = opt_flags.has(OptionSetFlags::LOCAL);
    // The variable being set is the buffer's own copy for `:setlocal` and
    // the global one otherwise -- which is the value the frame holds.
    let value = new_bytes(args);
    if !local && !opt_flags.has(OptionSetFlags::GLOBAL) {
        // A plain `:set` drops the buffer's own answer.
        buf.set_b_bkc_flags(0 as c_uint);
    }
    // An empty buffer-local value means "no override", not "no words".
    let mask = if local && value.is_empty() {
        0 as c_uint
    } else {
        opt_strings_flags(value, &OPT_BKC_VALUES, true)?
    };
    if local {
        buf.set_b_bkc_flags(mask);
    } else {
        BKC_FLAGS.set(mask);
    }
    Ok(())
}

/// 'buftype': a prompt buffer gets its prompt, a help buffer its flag.
pub fn did_set_buftype(args: &mut OptSet) -> Result<(), OptError> {
    let (buf, wp) = (args.os_buf, win(args));
    // Only the first letter is ever distinguishing.
    let first = buf.read().b_p_bt.bytes().first().copied().unwrap_or(0);

    if first == b'p' {
        // A prompt buffer has no comment leaders, and its prompt starts at
        // the end of what is there now.
        set_option_direct(
            OPT_COMMENTS,
            OptVal::static_string(c""),
            OptionSetFlags::LOCAL,
            SID_NONE,
        );
        let next_prompt = Pos {
            lnum: buf.line_count(),
            col: buf.read().b_prompt_start.mark.col,
            coladd: 0,
        };
        buf.edit().b_prompt_start = FileMark::fresh(next_prompt, None, FileMarkView::NONE);
    }

    if wp.w_status_height() != 0 || global_stl_height() != 0 {
        wp.set_w_redr_status(true);
        redraw_later(wp, UPD_VALID);
    }
    buf.set_b_help(first == b'h');
    redraw_titles();
    Ok(())
}

/// 'cinoptions': refused when an amount is past the bound, else parsed into
/// the buffer's indent fields.
pub fn did_set_cinoptions(args: &mut OptSet) -> Result<(), OptError> {
    if !cino_amounts_fit(new_bytes(args)) {
        return invalid();
    }
    parse_cino(args.os_buf);
    Ok(())
}

pub fn did_set_diffanchors(args: &mut OptSet) -> Result<(), OptError> {
    let local = args.os_flags.has(OptionSetFlags::LOCAL);
    if diffanchors_changed(local).is_err() {
        return invalid();
    }
    Ok(())
}

pub fn did_set_diffopt(_args: &mut OptSet) -> Result<(), OptError> {
    if diffopt_changed().is_err() {
        return invalid();
    }
    Ok(())
}

/// 'encoding', 'fileencoding' and 'makeencoding' share a callback: the
/// value was vetted, and is stored canonicalised.
pub fn did_set_encoding(args: &mut OptSet) -> Result<(), OptError> {
    let (buf, varp, idx) = (args.os_buf, varp(args), args.os_idx);
    if idx == OPT_FILEENCODING {
        // May show a "+" in the title now.
        redraw_titles();
        // Add 'fileencoding' to the swap file.
        ml_setflags(buf);
    }
    varp.set(canonize(new_bytes(args)));
    if varp == option_var(OPT_ENCODING).string_var() {
        spell_reload();
    }
    Ok(())
}

pub fn did_set_fileformat(args: &mut OptSet) -> Result<(), OptError> {
    let buf = args.os_buf;
    redraw_titles();
    ml_setflags(buf);
    // Only "mac" is drawn differently, so a redraw is needed when
    // entering or leaving it.
    if get_fileformat(buf) == EOL_MAC || old_bytes(args).first() == Some(&b'm') {
        redraw_buf_later(buf, UPD_NOT_VALID);
    }
    Ok(())
}

/// 'filetype' and 'syntax' fire an autocommand, and only when the value
/// really changed — which is what `os_value_changed` tells the caller.
pub fn did_set_filetype_or_syntax(args: &mut OptSet) -> Result<(), OptError> {
    // The frame's own copies: the autocommand this reports to the caller
    // fires after the callback, and may set the option again.
    let changed = old_bytes(args) != new_bytes(args);
    args.os_value_changed = changed;
    // The value was checked, so even one from a modeline is not insecure.
    args.os_value_checked = true;
    Ok(())
}

pub fn did_set_foldexpr(args: &mut OptSet) -> Result<(), OptError> {
    let _ = did_set_optexpr(args);
    let wp = win(args);
    if foldmethod_is_expr(wp) {
        fold_update_all(wp);
    }
    Ok(())
}

pub fn did_set_foldignore(args: &mut OptSet) -> Result<(), OptError> {
    let wp = win(args);
    if foldmethod_is_indent(wp) {
        fold_update_all(wp);
    }
    Ok(())
}

pub fn did_set_foldmarker(args: &mut OptSet) -> Result<(), OptError> {
    let wp = win(args);
    if foldmethod_is_marker(wp) {
        fold_update_all(wp);
    }
    Ok(())
}

pub fn did_set_foldmethod(args: &mut OptSet) -> Result<(), OptError> {
    let wp = win(args);
    fold_update_all(wp);
    // Diff folds are closed to whatever 'foldlevel' says as soon as
    // they exist.
    if foldmethod_is_diff(wp) {
        new_fold_level();
    }
    Ok(())
}

/// 'iskeyword': a buffer's own value rebuilds its keyword set; the global
/// one only reaches buffers made later.
pub fn did_set_iskeyword(args: &mut OptSet) -> Result<(), OptError> {
    if varp(args) == option_var(OPT_ISKEYWORD).string_var() {
        return Ok(());
    }
    if buf_init_isk_chartab(args.os_buf).is_err() {
        return invalid();
    }
    Ok(())
}

/// 'isfname' and 'isident' each rebuild their set.
pub fn did_set_isopt(args: &mut OptSet) -> Result<(), OptError> {
    let rebuilt = if varp(args) == option_var(OPT_ISFNAME).string_var() {
        init_isf_chartab()
    } else {
        init_isi_chartab()
    };
    if rebuilt.is_err() {
        return invalid();
    }
    Ok(())
}

/// Load a 'keymap' and switch the buffer's language modes to it.
///
/// The keymap file is sourced, which is why 'secure' is lifted for the
/// duration: the file is part of the runtime, not user input.
pub fn did_set_keymap(args: &mut OptSet) -> Result<(), OptError> {
    let (buf, opt_flags) = (args.os_buf, args.os_flags);
    let secure_save = SECURE.get();
    SECURE.set(0);
    // Sources the keymap file named by the option.
    let errmsg = keymap_init();
    SECURE.set(secure_save);
    args.os_value_checked = true;
    errmsg?;

    if !buf.read().b_p_keymap.bytes().is_empty() {
        buf.set_b_p_iminsert(B_IMODE_LMAP);
        // 'imsearch' at -1 means "follow 'iminsert'", and stays that
        // way.
        if buf.b_p_imsearch() != B_IMODE_USE_INSERT {
            buf.set_b_p_imsearch(B_IMODE_LMAP);
        }
    } else {
        if buf.b_p_iminsert() == B_IMODE_LMAP {
            buf.set_b_p_iminsert(B_IMODE_NONE);
        }
        if buf.b_p_imsearch() == B_IMODE_LMAP {
            buf.set_b_p_imsearch(B_IMODE_USE_INSERT);
        }
    }
    if !opt_flags.has(OptionSetFlags::LOCAL) {
        set_iminsert_global(buf);
        set_imsearch_global(buf);
    }
    status_redraw_buf(buf);
    Ok(())
}

/// 'vartabstop' and 'varsofttabstop': a buffer's own value is parsed into
/// its stop array; the global one only reaches buffers made later.
pub fn did_set_vartabstop(args: &mut OptSet) -> Result<(), OptError> {
    let global = varp(args) == option_var(args.os_idx).string_var();
    if global {
        return Ok(());
    }
    let soft = args.os_idx == OPT_VARSOFTTABSTOP;
    let array = if soft {
        field!(Buffer, b_p_vsts_array)
    } else {
        field!(Buffer, b_p_vts_array)
    };
    let stops = tabstop_parse(new_bytes(args))?;
    *array.of(&mut args.os_buf.edit()) = stops;
    let wp = win(args);
    if !soft && foldmethod_is_indent(wp) {
        fold_update_all(wp);
    }
    Ok(())
}
