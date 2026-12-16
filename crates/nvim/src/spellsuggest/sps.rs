//! The `'spellsuggest'` option: what its items mean, and the outside
//! sources two of them name.
//!
//! [`spell_check_sps`] parses the option, and [`spell_apply_sps`] puts what
//! it read into `SPS_METHOD` and `SPS_LIMIT`, which the
//! internal search then reads. The `expr:` and
//! `file:` items instead name a source of suggestions outside the editor's
//! own word trees, and [`spell_suggest_expr`] and [`spell_suggest_file`]
//! are those two.

#![forbid(unsafe_code)]

use super::{SPS_LIMIT, SPS_METHOD};
use crate::charset::getdigits_int_at;
use crate::eval::typval::list_iter;
use crate::eval::vars::{eval_spell_expr, get_spellword};
use crate::fileio::Fgets;
use crate::input::state::GOT_INT;
use crate::message_fmt::msg_bytes;
use crate::optionstr::{KeyVal, keyvals};
use crate::os::input::line_breakcheck;
use crate::semsg;
use crate::spell::DICTIONARIES;
use crate::types::Failed;
use crate::types::VAR_LIST;
use ::spell::MAXWLEN;
use ::spell::suggest::{Method, SugInfo};
use core::ffi::c_int;
use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::ffi::OsStrExt;

/// Check a `'spellsuggest'` value: the method and the suggestion limit it
/// names, `Err` for a value the option should not take.
pub(crate) fn spell_check_sps(value: &[u8]) -> Result<(Method, c_int), Failed> {
    let mut method = None;
    let mut limit = 9999;
    for KeyVal { key, val } in keyvals(value) {
        let named = match val {
            // A bare number is the suggestion limit.
            None if key.first().is_some_and(u8::is_ascii_digit) => {
                let (n, past) = getdigits_int_at(key, 0, true, 0);
                if past != key.len() {
                    return Err(Failed);
                }
                limit = n;
                continue;
            }
            // Keep the three names in sync with `OPT_SPS_VALUES`.
            None if key == b"best" => Method::Best,
            None if key == b"fast" => Method::Fast,
            None if key == b"double" => Method::Double,
            // An expression or a file name, used when suggesting.
            Some(_) if key == b"expr" || key == b"file" => continue,
            Some(ms) if key == b"timeout" => {
                // An optional `-`, then at least one digit.
                let digits = ms.strip_prefix(b"-").unwrap_or(ms);
                if !digits.first().is_some_and(u8::is_ascii_digit) {
                    return Err(Failed);
                }
                continue;
            }
            _ => return Err(Failed),
        };
        // Only one method may be named.
        if method.replace(named).is_some() {
            return Err(Failed);
        }
    }
    Ok((method.unwrap_or_default(), limit))
}

/// Adopt what [`spell_check_sps`] read.
pub(crate) fn spell_apply_sps(method: Method, limit: c_int) {
    SPS_METHOD.set(method);
    SPS_LIMIT.set(limit);
}

/// Find suggestions by evaluating `expr`, the `expr:` item of
/// `'spellsuggest'`.
pub(super) fn spell_suggest_expr(su: &mut SugInfo, expr: &[u8]) {
    let mut found = Vec::new();
    // The list the expression returns is owned here until the handle drops.
    // The work is split up so that `SugInfo` need not be exported to
    // the evaluator.
    if let Some(list) = eval_spell_expr(su.badword(), expr) {
        for li in list_iter(Some(&list.read())) {
            if li.li_tv.v_type() == VAR_LIST {
                // Each item is a [word, score] pair.
                let Ok((word, score)) = get_spellword(li.li_tv.list_ref().as_deref()) else {
                    continue;
                };
                found.push((word, score));
            }
        }
    }

    DICTIONARIES.with(|dicts| {
        for (word, score) in &found {
            su.offer(dicts, word, *score);
        }
        su.settle(dicts);
    });
}

/// Find suggestions in `fname`, the `file:` item of `'spellsuggest'`.
///
/// Every line of the file is `badword/goodword`.
pub(super) fn spell_suggest_file(su: &mut SugInfo, fname: &[u8]) {
    let Ok(file) = File::open(OsStr::from_bytes(fname)) else {
        let fname = msg_bytes(fname);
        semsg!("E484: Can't open file {fname}");
        return;
    };
    let mut file = Fgets::new(file);

    let mut line = Vec::new();
    while file.line_capped(&mut line, MAXWLEN * 2) && !GOT_INT.get() {
        line_breakcheck();
        DICTIONARIES.with(|dicts| su.offer_line(dicts, &line));
    }
    DICTIONARIES.with(|dicts| su.settle(dicts));
}
