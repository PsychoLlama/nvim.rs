//! The `'spellsuggest'` option: what its items mean, and the outside
//! sources two of them name.
//!
//! [`spell_check_sps`] parses the option, and [`spell_apply_sps`] puts what
//! it read into [`SPS_FLAGS`](super::sps_flags) and `SPS_LIMIT`, which the
//! internal search then reads. The `expr:` and
//! `file:` items instead name a source of suggestions outside the editor's
//! own word trees, and [`spell_suggest_expr`] and [`spell_suggest_file`]
//! are those two.

#![forbid(unsafe_code)]

use super::{MAXWLEN, SCORE_FILE, SPS_BEST, SPS_DOUBLE, SPS_FAST, SPS_FLAGS, SPS_LIMIT, SugInfo};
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
use crate::spellsuggest::collect::{
    List, add_suggestion, ascii_casecmp, check_suggestions, cleanup_suggestions,
};
use crate::types::Failed;
use crate::types::VAR_LIST;
use core::cmp::Ordering;
use core::ffi::c_int;
use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::ffi::OsStrExt;

/// Check a `'spellsuggest'` value: the method and the suggestion limit it
/// names, `Err` for a value the option should not take.
pub(crate) fn spell_check_sps(value: &[u8]) -> Result<(c_int, c_int), Failed> {
    let mut flags = 0;
    let mut limit = 9999;
    for KeyVal { key, val } in keyvals(value) {
        // Zero means "this item said nothing about the method", -1 means
        // "this item is not a valid one".
        let mut f = 0;
        match val {
            None => {
                if key.first().is_some_and(u8::is_ascii_digit) {
                    // A bare number is the suggestion limit.
                    let (n, past) = getdigits_int_at(key, 0, true, 0);
                    limit = n;
                    if past != key.len() {
                        f = -1;
                    }
                // Keep the three names in sync with `OPT_SPS_VALUES`.
                } else if key == b"best" {
                    f = SPS_BEST;
                } else if key == b"fast" {
                    f = SPS_FAST;
                } else if key == b"double" {
                    f = SPS_DOUBLE;
                } else {
                    f = -1;
                }
            }
            // An expression or a file name, used when suggesting.
            Some(_) if key == b"expr" || key == b"file" => {}
            Some(v) if key == b"timeout" => {
                // An optional `-`, then at least one digit.
                let digits = v.strip_prefix(b"-").unwrap_or(v);
                if !digits.first().is_some_and(u8::is_ascii_digit) {
                    f = -1;
                }
            }
            Some(_) => f = -1,
        }
        // Only one method may be named.
        if f == -1 || (flags != 0 && f != 0) {
            return Err(Failed);
        }
        if f != 0 {
            flags = f;
        }
    }
    if flags == 0 {
        flags = SPS_BEST;
    }
    Ok((flags, limit))
}

/// Adopt what [`spell_check_sps`] read.
pub(crate) fn spell_apply_sps(flags: c_int, limit: c_int) {
    SPS_FLAGS.set(flags);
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
            if (0..=su.su_maxscore).contains(score) {
                let (badlen, lang) = (su.su_badlen, su.su_sallang);
                add_suggestion(
                    su,
                    dicts,
                    List::Main,
                    word,
                    badlen,
                    *score,
                    0,
                    true,
                    lang,
                    false,
                );
            }
        }
    });
    finish_outside(su);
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
    let mut cword = [0u8; MAXWLEN];
    while file.line_capped(&mut line, MAXWLEN * 2) && !GOT_INT.get() {
        line_breakcheck();

        // As C reads the line: up to its first NUL.
        let line = crate::cstr::until_nul(&line);
        let Some(slash) = line.iter().position(|&b| b == b'/') else {
            continue; // no separator, so not an entry
        };
        if ascii_casecmp(su.badword(), &line[..slash]) != Ordering::Equal {
            continue;
        }

        // A match: the good word runs to the CR or NL.
        let good = &line[slash + 1..];
        let mut good = &good[..good.iter().position(|&b| b < b' ').unwrap_or(good.len())];

        DICTIONARIES.with(|dicts| {
            // A suggestion with no case of its own takes the bad word's.
            if su.chars(dicts).captype(good, good.len()).is_empty() {
                dicts.table.make_case_word(good, &mut cword, su.su_badflags);
                good = crate::cstr::until_nul(&cword);
            }

            let (badlen, lang) = (su.su_badlen, su.su_sallang);
            let score = SCORE_FILE;
            add_suggestion(
                su,
                dicts,
                List::Main,
                good,
                badlen,
                score,
                0,
                true,
                lang,
                false,
            );
        });
    }
    finish_outside(su);
}

/// Check and sort the list after an outside source added to it.
fn finish_outside(su: &mut SugInfo) {
    DICTIONARIES.with(|dicts| check_suggestions(su, dicts, List::Main));
    let (maxscore, maxcount) = (su.su_maxscore, su.su_maxcount);
    cleanup_suggestions(&mut su.su_ga, maxscore, maxcount);
}
