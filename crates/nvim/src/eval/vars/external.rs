//! Calling out to a user expression from a C caller.
//!
//! `'charconvert'`, `'diffexpr'`, `'patchexpr'` and `'spellsuggest'` are
//! options holding Vimscript, and each of these evaluates one of them with
//! the relevant `v:` variables in place.  They live here because
//! `prepare_vimvar`/`restore_vimvar` and the `v:fname_*` family do.
//!
//! All four share one shape: publish the `v:` variables the expression is
//! meant to read, evaluate it in the script context the *option* was set
//! from (so that a `<SID>` in it resolves where the user wrote it, not where
//! the file is being read), then blank the variables again and put the
//! context back.

#![forbid(unsafe_code)]

use crate::eval::Parsed;
use core::ffi::c_int;

use super::*;
use crate::eval::callback_call;
use crate::eval::typval::{ListRef, NumBuf};
use crate::eval::typval::{TV_INITIAL_VALUE, tv_clear, tv_get_number_chk};
use crate::guard::Suppress;
use crate::narrow::number_as_int;
use crate::option::vars::{CbOpt, P_CCV, P_DEX, P_PEX};
use crate::types::Failed;

/// Publish the `v:` strings an expression is meant to read.
fn set_vim_var_strings(vars: &[(Vv, &CStr)]) {
    for &(idx, val) in vars {
        set_vim_var_string(idx, Some(val.to_bytes()));
    }
}

/// Blank the `v:` strings [`set_vim_var_strings`] put in place.
fn clear_vim_var_strings(vars: &[Vv]) {
    for &idx in vars {
        set_vim_var_string(idx, None);
    }
}

/// `'charconvert'` did not convert: the expression failed, or answered a
/// true value, which is how it says the conversion did not work. Anything
/// the expression said is out; the conversion failing says nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NotConverted;

/// Evaluate `'charconvert'` to convert `fname_from` into `fname_to`.
pub(crate) fn eval_charconvert(
    enc_from: &CStr,
    enc_to: &CStr,
    fname_from: &CStr,
    fname_to: &CStr,
) -> Result<(), NotConverted> {
    const VARS: [Vv; 4] = [
        Vv::CharconvertFrom,
        Vv::CharconvertTo,
        Vv::FnameIn,
        Vv::FnameOut,
    ];
    let saved_sctx = CURRENT_SCTX.get();
    set_vim_var_strings(&[
        (Vv::CharconvertFrom, enc_from),
        (Vv::CharconvertTo, enc_to),
        (Vv::FnameIn, fname_from),
        (Vv::FnameOut, fname_to),
    ]);
    CURRENT_SCTX.set(option_last_set(OPT_CHARCONVERT));

    // A failed call, or a non-zero answer, is a failed conversion.
    let err = call_global_callback(P_CCV)
        .is_none_or(|answer| !matches!(tv_get_number_chk(&answer), Ok(0)));

    clear_vim_var_strings(&VARS);
    CURRENT_SCTX.set(saved_sctx);

    if err { Err(NotConverted) } else { Ok(()) }
}

/// Evaluate `'diffexpr'` to write the difference between `origfile` and
/// `newfile` into `outfile`.  Errors are ignored: the caller notices by
/// finding no usable output.
pub fn eval_diff(origfile: &CStr, newfile: &CStr, outfile: &CStr) {
    const VARS: [Vv; 3] = [Vv::FnameIn, Vv::FnameNew, Vv::FnameOut];
    let saved_sctx = CURRENT_SCTX.get();
    set_vim_var_strings(&[
        (Vv::FnameIn, origfile),
        (Vv::FnameNew, newfile),
        (Vv::FnameOut, outfile),
    ]);
    CURRENT_SCTX.set(option_last_set(OPT_DIFFEXPR));

    drop(call_global_callback(P_DEX));

    clear_vim_var_strings(&VARS);
    CURRENT_SCTX.set(saved_sctx);
}

/// Evaluate `'patchexpr'` to apply `difffile` to `origfile`, writing the
/// result to `outfile`.  Errors are ignored, as in [`eval_diff`].
pub fn eval_patch(origfile: &CStr, difffile: &CStr, outfile: &CStr) {
    const VARS: [Vv; 3] = [Vv::FnameIn, Vv::FnameDiff, Vv::FnameOut];
    let saved_sctx = CURRENT_SCTX.get();
    set_vim_var_strings(&[
        (Vv::FnameIn, origfile),
        (Vv::FnameDiff, difffile),
        (Vv::FnameOut, outfile),
    ]);
    CURRENT_SCTX.set(option_last_set(OPT_PATCHEXPR));

    drop(call_global_callback(P_PEX));

    clear_vim_var_strings(&VARS);
    CURRENT_SCTX.set(saved_sctx);
}

/// Call the callback a global "expr" option holds ('charconvert',
/// 'diffexpr', 'patchexpr'), with no arguments: its answer, `None` when the
/// call failed. A second owner is called -- the callback may set the
/// option and free the option's own.
fn call_global_callback(option: CbOpt) -> Option<OwnedTv> {
    let mut callback = option.get();
    let mut tv = TV_INITIAL_VALUE;
    let ran = callback_call(&callback, &[], &mut tv) == Ok(true);
    callback.clear();
    ran.then(|| OwnedTv(tv))
}

/// A call's answer, cleared when it drops.
struct OwnedTv(TypVal);

impl ::core::ops::Deref for OwnedTv {
    type Target = TypVal;
    fn deref(&self) -> &TypVal {
        &self.0
    }
}

impl Drop for OwnedTv {
    fn drop(&mut self) {
        tv_clear(&mut self.0);
    }
}

/// Evaluate the `expr:` part of `'spellsuggest'` over `badword`, which the
/// expression reads as `v:val`.
///
/// Answers the suggestion list, or `None` when the expression failed or did
/// not answer a List.  Errors are suppressed unless `'verbose'` is on.
pub fn eval_spell_expr(badword: &[u8], expr: &[u8]) -> Option<ListRef> {
    let text = &expr[skip::white(expr)..];
    let saved_sctx = CURRENT_SCTX.get();

    // `v:val` is the bad word; it has no type of its own, so it has to
    // be added to the `v:` dictionary and taken out again.
    let mut save_val = TV_INITIAL_VALUE;
    prepare_vimvar(Vv::Val, &mut save_val);
    set_vim_var_string(Vv::Val, Some(badword));
    let no_emsg = (p_verbose() == 0).then(Suppress::emsg);
    CURRENT_SCTX.set(option_last_set(OPT_SPELLSUGGEST));

    let mut rettv = TV_INITIAL_VALUE;
    // A bare `Func(v:val)` call is evaluated without the expression
    // parser; anything else goes through it.
    let r = match may_call_simple_func(text, &mut rettv) {
        Ok(Parsed::NotThis) => eval1(&mut Cursor::new(text), &mut rettv, true),
        other => other.map(|_| ()),
    };
    let mut list = None;
    if r.is_ok() {
        if rettv.v_type() == VAR_LIST {
            // The reference goes to the caller with the handle.
            list = rettv.take_list();
        } else {
            clear_local(&mut rettv);
        }
    }

    drop(no_emsg);
    clear_vimvar(Vv::Val);
    restore_vimvar(Vv::Val, &mut save_val);
    CURRENT_SCTX.set(saved_sctx);

    list
}

/// One suggestion from [`eval_spell_expr`]'s answer: the word and the
/// score, or an error said (E5700, or E684 for a missing word).
///
/// An entry has to be a two-element list of a word and a score; the score is
/// not checked for being unsigned, which upstream notes and does not fix.
pub fn get_spellword(list: Option<&List>) -> Result<(Vec<u8>, c_int), Failed> {
    if list_len(list) != 2 {
        let msg = c"E5700: Expression from 'spellsuggest' must yield lists with exactly two values";
        emsg_static(msg);
        return Err(Failed);
    }
    let mut numbuf = NumBuf::new();
    let word = list_find_str(list, 0, &mut numbuf)?.to_bytes().to_vec();
    Ok((word, number_as_int(list_find_nr(list, -1, None))))
}
