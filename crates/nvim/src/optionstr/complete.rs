//! The callbacks for the completion, spelling and tag options.
//!
//! They are `pub` only so the generated option table can name them; see
//! [`super::frame`] for what they are handed.

#![forbid(unsafe_code)]

use crate::insexpand::set_cpt_callbacks;
use core::ffi::{c_int, c_uint};

use crate::eval::userfunc::scriptlocal_funcname;
use crate::option::defs::{OptError, OptSet, OptionSetFlags};
use crate::option::option_var;
use crate::option::vars::{CIA_FLAGS, COT_FLAGS, SPO_FLAGS, TC_FLAGS};
use crate::options::{OPT_COT_VALUES, OPT_SPELLCAPCHECK, OPT_SPO_VALUES, OPT_TC_VALUES};
use crate::os::env::vim_unsetenv_named;
use crate::os::state::{DIDSET_VIM, DIDSET_VIMRUNTIME};
use crate::spell::{compile_cap_prog_value, did_set_spell_option};
use crate::spellsuggest::{spell_apply_sps, spell_check_sps};

use super::frame::{invalid, new_bytes, varp, win};
use super::{completeitemalign_order, illegal_char_after_chr, opt_strings_flags};

/// 'complete': the "F" sources name functions, which are resolved now.
pub fn did_set_complete(args: &mut OptSet) -> Result<(), OptError> {
    let local = args.os_flags.has(OptionSetFlags::LOCAL);
    if set_cpt_callbacks(local).is_err() {
        return Err(illegal_char_after_chr(c_int::from(b'F')));
    }
    Ok(())
}

/// 'completeitemalign': the order the completion-menu columns are drawn
/// in, kept as a base-10 number, one digit per column, which is what the
/// menu drawing code reads.
pub fn did_set_completeitemalign(args: &mut OptSet) -> Result<(), OptError> {
    match completeitemalign_order(new_bytes(args)) {
        Some(order) => {
            CIA_FLAGS.set(order);
            Ok(())
        }
        None => invalid(),
    }
}

pub fn did_set_completeopt(args: &mut OptSet) -> Result<(), OptError> {
    let (buf, opt_flags) = (args.os_buf, args.os_flags);
    let local = opt_flags.has(OptionSetFlags::LOCAL);
    // The variable being set is the buffer's own copy for `:setlocal` and
    // the global one otherwise -- which is the value the frame holds.
    if !local && !opt_flags.has(OptionSetFlags::GLOBAL) {
        // A plain `:set` drops the buffer's own answer.
        buf.set_b_cot_flags(0 as c_uint);
    }
    let mask = opt_strings_flags(new_bytes(args), &OPT_COT_VALUES, true)?;
    if local {
        buf.set_b_cot_flags(mask);
    } else {
        COT_FLAGS.set(mask);
    }
    Ok(())
}

/// A 'helpfile' the user chose overrides `$VIM`/`$VIMRUNTIME`, so the ones
/// nvim derived for itself are dropped and re-derived from it.
pub fn did_set_helpfile(_args: &mut OptSet) -> Result<(), OptError> {
    if DIDSET_VIM.get() {
        vim_unsetenv_named(c"VIM");
    }
    if DIDSET_VIMRUNTIME.get() {
        vim_unsetenv_named(c"VIMRUNTIME");
    }
    Ok(())
}

/// The callback for every option holding an expression or a function name
/// ('foldexpr', 'formatexpr', 'completefunc', …).
///
/// A `s:`-prefixed name is resolved to its script-local spelling now, while
/// the script that set the option is still on the stack; the option's value
/// is rewritten in place with the answer.
pub fn did_set_optexpr(args: &mut OptSet) -> Result<(), OptError> {
    if let Ok(Some(resolved)) = scriptlocal_funcname(new_bytes(args)) {
        varp(args).set(resolved);
    }
    Ok(())
}

/// 'spellcapcheck': a window's own value is compiled into its syntax
/// block; the global one only reaches buffers made later.
pub fn did_set_spellcapcheck(args: &mut OptSet) -> Result<(), OptError> {
    if varp(args) == option_var(OPT_SPELLCAPCHECK).string_var() {
        return Ok(());
    }
    let prog = compile_cap_prog_value(new_bytes(args))?;
    win(args).syntax().edit().b_cap_prog = prog;
    Ok(())
}

pub fn did_set_spellfile(_args: &mut OptSet) -> Result<(), OptError> {
    did_set_spell_option()
}

pub fn did_set_spelllang(_args: &mut OptSet) -> Result<(), OptError> {
    did_set_spell_option()
}

/// 'spelloptions' keeps a mask at both scopes, and a `:set` writes both.
///
/// The window's mask lives in its *syntax block*, which a diff or preview
/// window may share with another window.
pub fn did_set_spelloptions(args: &mut OptSet) -> Result<(), OptError> {
    let (wp, opt_flags) = (win(args), args.os_flags);
    let global = !opt_flags.has(OptionSetFlags::LOCAL);
    let local = !opt_flags.has(OptionSetFlags::GLOBAL);
    if global || local {
        let mask = opt_strings_flags(new_bytes(args), &OPT_SPO_VALUES, true)?;
        if global {
            SPO_FLAGS.set(mask);
        }
        if local {
            wp.syntax().edit().b_p_spo_flags = mask;
        }
    }
    Ok(())
}

pub fn did_set_spellsuggest(args: &mut OptSet) -> Result<(), OptError> {
    if let Ok((flags, limit)) = spell_check_sps(new_bytes(args)) {
        spell_apply_sps(flags, limit);
    }
    Ok(())
}

pub fn did_set_tagcase(args: &mut OptSet) -> Result<(), OptError> {
    let (buf, opt_flags) = (args.os_buf, args.os_flags);
    let local = opt_flags.has(OptionSetFlags::LOCAL);
    // The variable being set is the buffer's own copy for `:setlocal` and
    // the global one otherwise -- which is the value the frame holds.
    let value = new_bytes(args);
    // An empty buffer-local value means "no override".
    let mask = if local && value.is_empty() {
        0 as c_uint
    } else {
        opt_strings_flags(value, &OPT_TC_VALUES, false)?
    };
    if local {
        buf.set_b_tc_flags(mask);
    } else {
        TC_FLAGS.set(mask);
    }
    Ok(())
}
