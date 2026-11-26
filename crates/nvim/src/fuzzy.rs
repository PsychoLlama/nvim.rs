//! Fuzzy matching, as the editor asks for it.
//!
//! The scorer is the `fuzzy` crate (`nvim-fuzzy`). This module is what the
//! editor adds: text decoded the way `MB_PTR_ADV` steps over it, case from
//! `'casemap'`, words from the current buffer's `'iskeyword'`, and the `int`
//! score with [`FUZZY_SCORE_NONE`] for "no match" that completion keeps in
//! its match records.
//!
//! The three questions asked are [`fuzzy_match`] for a score and the
//! positions behind it, [`fuzzy_match_str`] for a score alone, and
//! [`fuzzy_match_str_with_pos`] for the popup menu's highlighting.
//! `matchfuzzy()`/`matchfuzzypos()` live with the rest of the `match*()`
//! family in `eval::funcs::regexp`, and completion's buffer walk with its
//! caller in `insexpand::sources`.

#![forbid(unsafe_code)]

use crate::charset::vim_iswordc;
use crate::mbyte::CaseMap;
use crate::mbyte::Codepoint;
use crate::mbyte::chars as decode;
use core::ffi::c_int;
use fuzzy::{CharClass, Mode};
use std::ffi::CStr;

/// The most characters of a pattern or a candidate that are looked at, and
/// so the most match positions that can be reported.
pub const FUZZY_MATCH_MAX_LEN: usize = fuzzy::MAX_LEN;
/// The score of a candidate the pattern does not match at all. The scorer
/// never answers it.
pub const FUZZY_SCORE_NONE: c_int = c_int::MIN;

/// Case as `'casemap'` has it, and a word as the current buffer's
/// `'iskeyword'` has it.
struct Editor;

impl CharClass for Editor {
    fn to_upper(&self, c: Codepoint) -> Codepoint {
        CaseMap::to_upper(c)
    }
    fn to_lower(&self, c: Codepoint) -> Codepoint {
        CaseMap::to_lower(c)
    }
    fn is_word(&self, c: Codepoint) -> bool {
        vim_iswordc(c)
    }
}

/// The codepoints of `s`, as `MB_PTR_ADV` steps over them — one per base
/// character, with any composing characters folded into the step.
fn chars(s: &CStr) -> Vec<Codepoint> {
    decode(s).map(|(_, c)| c).collect()
}

fn mode(matchseq: bool) -> Mode {
    if matchseq {
        Mode::Sequence
    } else {
        Mode::Words
    }
}

/// How many of `pattern`'s characters can take part in a match, and so how
/// many positions a successful match reports: all of them under `matchseq`,
/// and everything but the word separators without it.
pub(crate) fn matched_char_count(pattern: &CStr, matchseq: bool) -> usize {
    fuzzy::placed_len(&chars(pattern), mode(matchseq))
}

/// Match `pattern` against `haystack`, filling `positions` with the haystack
/// character index of each pattern character.
///
/// With `matchseq` the whole pattern is one unit; otherwise its
/// whitespace-separated words are matched independently and their scores
/// added, and any word that fails rejects the candidate.
///
/// Answers the summed score and how many positions were filled — zero, with
/// a score of [`FUZZY_SCORE_NONE`], when the candidate is rejected.
pub fn fuzzy_match(
    haystack: &CStr,
    pattern: &CStr,
    matchseq: bool,
    positions: &mut [u32],
) -> (c_int, usize) {
    let found = fuzzy::find_into(
        &Editor,
        &chars(haystack),
        &chars(pattern),
        mode(matchseq),
        positions,
    );
    found.unwrap_or((FUZZY_SCORE_NONE, 0))
}

/// Fuzzy match `pat` in `str`, as one sequence. Answers
/// [`FUZZY_SCORE_NONE`] when there is no match.
pub(crate) fn fuzzy_match_str(str: &CStr, pat: &CStr) -> c_int {
    let mut matches = [0u32; FUZZY_MATCH_MAX_LEN];
    fuzzy_match(str, pat, true, &mut matches).0
}

/// Where `pat` matches in `str`, as one character position per pattern
/// character that took part — i.e. everything but the whitespace between the
/// words — or `None` when there is no match.
pub(crate) fn fuzzy_match_str_with_pos(str: &CStr, pat: &CStr) -> Option<Vec<u32>> {
    let found = fuzzy::find(&Editor, &chars(str), &chars(pat), Mode::Words)?;
    (!found.positions.is_empty()).then_some(found.positions)
}
