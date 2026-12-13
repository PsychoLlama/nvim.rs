//! Fuzzy matching: how well does a pattern describe a string?
//!
//! The scorer is a port of [fzy](https://github.com/jhawthorn/fzy) extended
//! to multibyte characters, as Vim's `matchfuzzy()` and fuzzy completion use
//! it: a dynamic-programming table gives both the score and where each
//! pattern character landed.
//!
//! ```
//! use fuzzy::{Mode, Unicode, find_str};
//!
//! let found = find_str(&Unicode, "src/FooBar.rs", "fb", Mode::Words).unwrap();
//! assert_eq!(found.positions, [4, 7]);
//! // A capital that starts a CamelCase half beats a letter mid-word.
//! let worse = find_str(&Unicode, "src/fabric.rs", "fb", Mode::Words).unwrap();
//! assert!(found.score > worse.score);
//! assert!(find_str(&Unicode, "src/FooBar.rs", "xyz", Mode::Words).is_none());
//! ```
//!
//! A pattern is matched word by word (whitespace separated) under
//! [`Mode::Words`]; under [`Mode::Sequence`] the whole pattern including its
//! spaces is one unit. Each word is scored against the whole candidate and
//! the scores are added, saturating rather than wrapping; a word that does
//! not match at all rejects the candidate outright.
//!
//! fzy scores in floating point, where a run of consecutive characters, a
//! character after a path separator, and the capital of a CamelCase word all
//! earn a bonus. Vim compares `int` scores, so the result is scaled by a
//! thousand and rounded away from zero. A perfect match becomes `i32::MAX`;
//! no score at all (the pattern only matches past [`MAX_LEN`] characters)
//! rejects the candidate, and sums saturate at `i32::MIN + 1`, which leaves
//! `i32::MIN` free for a caller that wants a sentinel.
//!
//! # Characters, not bytes
//!
//! Every step of the scoring is over *characters*: the tables are indexed by
//! character, a reported position is a character index, and the whitespace a
//! multi-word pattern splits on is a character too. So [`find`] takes
//! codepoints, and how text decodes to them — whether a composing character
//! is a character of its own — is its caller's choice; [`find_str`] decodes
//! `str`s one `char` at a time.
//!
//! What a character's case is, and whether it belongs to a word, is a
//! [`CharClass`]'s: Vim answers from `'casemap'` and `'iskeyword'`,
//! [`Unicode`] from the Unicode tables.
//!
//! Portions of this file are adapted from fzy. Original code: Copyright (c)
//! 2014 John Hawthorn, MIT licensed.

mod narrow;

use narrow::float_as_int;
use unicode::utf8proc::{utf8proc_tolower, utf8proc_toupper};
use unicode::{Codepoint, WordSet};

/// The most characters of a pattern or a candidate that are looked at, and
/// so the most match positions that can be reported.
pub const MAX_LEN: usize = 1024;

/// What the scorer asks about a character.
pub trait CharClass {
    fn to_upper(&self, c: Codepoint) -> Codepoint;
    fn to_lower(&self, c: Codepoint) -> Codepoint;
    /// Does `c` belong to a word? Only a word character (or an ASCII letter
    /// or digit) earns a bonus for where it stands.
    fn is_word(&self, c: Codepoint) -> bool;

    /// Has `c` a lowercase form?
    fn is_upper(&self, c: Codepoint) -> bool {
        self.to_lower(c) != c
    }
    /// Has `c` an uppercase form?
    fn is_lower(&self, c: Codepoint) -> bool {
        self.to_upper(c) != c
    }
}

/// Unicode's simple case mappings, and a word made of ASCII letters, digits
/// and `_` plus whatever Unicode classes as a word past Latin-1.
#[derive(Clone, Copy, Default, Debug)]
pub struct Unicode;

impl CharClass for Unicode {
    fn to_upper(&self, c: Codepoint) -> Codepoint {
        Codepoint::new(utf8proc_toupper(c.get()))
    }
    fn to_lower(&self, c: Codepoint) -> Codepoint {
        Codepoint::new(utf8proc_tolower(c.get()))
    }
    fn is_word(&self, c: Codepoint) -> bool {
        WordSet::ASCII.contains(c)
    }
}

/// How a pattern with white space in it is read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Each whitespace-separated word is matched on its own, anywhere in the
    /// candidate; every word has to match.
    Words,
    /// The whole pattern, spaces included, is one sequence (`matchseq`).
    Sequence,
}

/// A candidate the pattern matched.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Found {
    /// Higher is better. Never `i32::MIN`.
    pub score: i32,
    /// The candidate character each pattern character matched, in pattern
    /// order: one per character under [`Mode::Sequence`], one per character
    /// that is not a word separator under [`Mode::Words`].
    pub positions: Vec<u32>,
}

/// fzy's score, before it is scaled to an `int`.
type Score = f64;

/// No match on this path.
const SCORE_MIN: Score = Score::NEG_INFINITY;
/// The candidate is the pattern, ignoring case.
const SCORE_MAX: Score = Score::INFINITY;
/// What a fzy score is multiplied by to become an `int` score.
const SCORE_SCALE: Score = 1000.0;

const SCORE_GAP_LEADING: Score = -0.005;
const SCORE_GAP_TRAILING: Score = -0.005;
const SCORE_GAP_INNER: Score = -0.01;
const SCORE_MATCH_CONSECUTIVE: Score = 1.0;
const SCORE_MATCH_SLASH: Score = 0.9;
const SCORE_MATCH_WORD: Score = 0.8;
const SCORE_MATCH_CAPITAL: Score = 0.7;
const SCORE_MATCH_DOT: Score = 0.6;

/// C's `MAX` on scores: `a` only when strictly greater, so a NaN answers `b`.
fn max_score(a: Score, b: Score) -> Score {
    if a > b { a } else { b }
}

/// Is every character of `needle` somewhere in `haystack`, in order?
///
/// A lowercase pattern character also matches its uppercase form, which is
/// what makes fuzzy matching case-insensitive in one direction only.
fn has_match<C: CharClass>(class: &C, needle: &[Codepoint], haystack: &[Codepoint]) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut haystack = haystack.iter();
    needle.iter().all(|&n| {
        let upper = class.to_upper(n);
        haystack.any(|&h| h == n || h == upper)
    })
}

/// What a haystack character earns for the character in front of it: the
/// start of a path component, of a word, of an extension, or the capital
/// that starts the second half of a CamelCase name.
fn compute_bonus<C: CharClass>(class: &C, last_c: Codepoint, c: Codepoint) -> Score {
    // A codepoint outside ASCII is not alphanumeric, as C's ASCII_ISALNUM
    // classifies them.
    let alnum = u8::try_from(c).is_ok_and(|b| b.is_ascii_alphanumeric());
    if !(alnum || class.is_word(c)) {
        return 0.0;
    }
    match u8::try_from(last_c) {
        Ok(b'/') => SCORE_MATCH_SLASH,
        Ok(b'-' | b'_' | b' ') => SCORE_MATCH_WORD,
        Ok(b'.') => SCORE_MATCH_DOT,
        _ if class.is_upper(c) && class.is_lower(last_c) => SCORE_MATCH_CAPITAL,
        _ => 0.0,
    }
}

/// Both strings reduced to what the score depends on: their lowercased
/// codepoints, plus the bonus each haystack character earns from its
/// predecessor. Anything past [`MAX_LEN`] characters is ignored.
#[derive(Debug)]
struct Tables {
    lower_needle: Vec<Codepoint>,
    lower_haystack: Vec<Codepoint>,
    match_bonus: Vec<Score>,
}

impl Tables {
    fn new<C: CharClass>(class: &C, needle: &[Codepoint], haystack: &[Codepoint]) -> Self {
        let fold = |s: &[Codepoint]| -> Vec<Codepoint> {
            s.iter().take(MAX_LEN).map(|&c| class.to_lower(c)).collect()
        };
        // The first character is treated as if a path separator preceded it.
        let mut last_c = Codepoint::byte(b'/');
        let mut match_bonus = Vec::with_capacity(haystack.len().min(MAX_LEN));
        for &c in haystack.iter().take(MAX_LEN) {
            match_bonus.push(compute_bonus(class, last_c, c));
            last_c = c;
        }
        Tables {
            lower_needle: fold(needle),
            lower_haystack: fold(haystack),
            match_bonus,
        }
    }
}

/// Fill row `i` of the two score matrices: `curr_d[j]` is the best score for
/// a match of the first `i + 1` pattern characters *ending* at haystack
/// character `j`, and `curr_m[j]` the best score reachable by then, match or
/// not. Row 0 reads nothing above it, so `last_d`/`last_m` may be empty there
/// — upstream passes row 0 itself and relies on the reads being dead, which
/// reads uninitialised memory.
fn match_row(
    mtch: &Tables,
    i: usize,
    last_d: &[Score],
    last_m: &[Score],
    curr_d: &mut [Score],
    curr_m: &mut [Score],
) {
    let n = mtch.lower_needle.len();
    let m = mtch.lower_haystack.len();
    // A gap after the last pattern character is only the tail of the
    // candidate, which is cheaper than a gap in the middle of the match.
    let gap_score = if i == n - 1 {
        SCORE_GAP_TRAILING
    } else {
        SCORE_GAP_INNER
    };
    let mut prev_score = SCORE_MIN;
    for j in 0..m {
        if mtch.lower_needle[i] == mtch.lower_haystack[j] {
            let score = if i == 0 {
                // Everything before the first match is a leading gap.
                j as Score * SCORE_GAP_LEADING + mtch.match_bonus[j]
            } else if j > 0 {
                max_score(
                    last_m[j - 1] + mtch.match_bonus[j],
                    // A consecutive match does not stack with the bonus.
                    last_d[j - 1] + SCORE_MATCH_CONSECUTIVE,
                )
            } else {
                SCORE_MIN
            };
            curr_d[j] = score;
            prev_score = max_score(score, prev_score + gap_score);
        } else {
            curr_d[j] = SCORE_MIN;
            prev_score += gap_score;
        }
        curr_m[j] = prev_score;
    }
}

/// Score `needle` against `haystack` and record, in `positions`, which
/// haystack character each needle character matched. Only callable when
/// [`has_match`] said yes. `positions` is filled up to its length
/// ([`find_into`] has already refused a word that would not fit).
fn match_positions<C: CharClass>(
    class: &C,
    needle: &[Codepoint],
    haystack: &[Codepoint],
    positions: &mut [u32],
) -> Score {
    if needle.is_empty() {
        return SCORE_MIN;
    }
    let mtch = Tables::new(class, needle, haystack);
    let n = mtch.lower_needle.len();
    let m = mtch.lower_haystack.len();
    if n > m {
        // Cannot be a match; upstream also rejects a candidate longer than
        // MAX_LEN here, which `Tables` has already truncated to it.
        return SCORE_MIN;
    }
    // `has_match` only lets equal-length strings through when they are the
    // same string, ignoring case — but after the truncation to MAX_LEN
    // equal lengths can also be unequal strings, which take the long way.
    if n == m && mtch.lower_needle == mtch.lower_haystack {
        for (slot, i) in positions.iter_mut().take(n).zip(0..) {
            *slot = i;
        }
        return SCORE_MAX;
    }

    // Two n×m tables, laid out row by row.
    let mut d = vec![SCORE_MIN; n * m];
    let mut m_best = vec![SCORE_MIN; n * m];
    let (row_d, row_m) = (&mut d[..m], &mut m_best[..m]);
    match_row(&mtch, 0, &[], &[], row_d, row_m);
    for i in 1..n {
        let (above_d, row_d) = d.split_at_mut(i * m);
        let (above_m, row_m) = m_best.split_at_mut(i * m);
        match_row(
            &mtch,
            i,
            &above_d[(i - 1) * m..],
            &above_m[(i - 1) * m..],
            &mut row_d[..m],
            &mut row_m[..m],
        );
    }

    // Walk the tables backwards for the positions that produced the score.
    // Several paths can reach the same weight; take the first one found,
    // which is the latest in the candidate.
    let mut match_required = false;
    let mut j = m;
    for i in (0..n).rev() {
        while j > 0 {
            j -= 1;
            let (at, row) = (j, i * m);
            if d[row + at] != SCORE_MIN && (match_required || d[row + at] == m_best[row + at]) {
                // A score that came from SCORE_MATCH_CONSECUTIVE says the
                // character before this one has to be a match too.
                match_required = i > 0
                    && at > 0
                    && m_best[row + at] == d[row - m + at - 1] + SCORE_MATCH_CONSECUTIVE;
                if let Some(slot) = positions.get_mut(i) {
                    *slot = u32::try_from(at).expect("a match position is below MAX_LEN");
                }
                break;
            }
        }
    }
    m_best[(n - 1) * m + m - 1]
}

/// fzy's score as the `int` score a caller compares, or `None` for no
/// score at all: a pattern that only matches past [`MAX_LEN`] characters,
/// whose positions were never set. Upstream once ranked such a candidate
/// last at `i32::MIN + 1`; it drops it now.
fn scale(score: Score) -> Option<i32> {
    if score == SCORE_MIN {
        None
    } else if score == SCORE_MAX {
        Some(i32::MAX)
    } else if score < 0.0 {
        Some(float_as_int((score * SCORE_SCALE - 0.5).ceil()))
    } else {
        Some(float_as_int((score * SCORE_SCALE + 0.5).floor()))
    }
}

/// Add `score` to `total` the way upstream does: saturating at
/// `i32::MAX` and at `i32::MIN + 1`, so a summed score never reaches
/// `i32::MIN`, which a caller may keep for "no match".
fn add_score(total: i32, score: i32) -> i32 {
    total.saturating_add(score).max(i32::MIN + 1)
}

/// Is `c` what separates the words of a pattern?
fn is_separator(c: Codepoint) -> bool {
    c == b' ' || c == b'\t'
}

/// The whitespace-separated words of a pattern. An empty pattern, and one
/// that is nothing but separators, has none — which is how a candidate ends
/// up with a score of zero rather than a rejection.
fn words(pattern: &[Codepoint]) -> impl Iterator<Item = &[Codepoint]> {
    pattern
        .split(|&c| is_separator(c))
        .filter(|word| !word.is_empty())
}

/// How many of `pattern`'s characters can take part in a match, and so how
/// many positions a successful match reports: all of them under
/// [`Mode::Sequence`], and everything but the word separators under
/// [`Mode::Words`]. At most [`MAX_LEN`].
pub fn placed_len(pattern: &[Codepoint], mode: Mode) -> usize {
    let counted = pattern
        .iter()
        .filter(|&&c| mode == Mode::Sequence || !is_separator(c));
    counted.count().min(MAX_LEN)
}

/// Match `pattern` against `haystack`, filling `positions` with the haystack
/// character index of each pattern character.
///
/// Answers the summed score and how many positions the match filled, or
/// `None` when the candidate is rejected — including when the next word's
/// positions would not fit in what is left of `positions`.
///
/// This is the form for a caller scoring many candidates into one buffer;
/// [`find`] allocates the positions it answers.
pub fn find_into<C: CharClass>(
    class: &C,
    haystack: &[Codepoint],
    pattern: &[Codepoint],
    mode: Mode,
    positions: &mut [u32],
) -> Option<(i32, usize)> {
    let room = positions.len();
    let mut score_word = |word: &[Codepoint], filled: usize| -> Option<(i32, usize)> {
        // Every needle character takes a position: bail if they won't fit.
        let placed = word.len().min(room);
        if filled > room - placed || !has_match(class, word, haystack) {
            return None;
        }
        let score = scale(match_positions(
            class,
            word,
            haystack,
            &mut positions[filled..],
        ))?;
        Some((score, placed))
    };
    if mode == Mode::Sequence {
        let (score, placed) = score_word(pattern, 0)?;
        return Some((add_score(0, score), placed));
    }

    let (mut total, mut filled) = (0, 0);
    for word in words(pattern) {
        let (score, placed) = score_word(word, filled)?;
        total = add_score(total, score);
        filled += placed;
        if filled >= room {
            break;
        }
    }
    Some((total, filled))
}

/// Match `pattern` against `haystack`: the score and the positions behind
/// it, or `None` when the pattern does not match.
///
/// A pattern with nothing to match — empty, or all separators under
/// [`Mode::Words`] — matches everything with a score of zero and no
/// positions.
pub fn find<C: CharClass>(
    class: &C,
    haystack: &[Codepoint],
    pattern: &[Codepoint],
    mode: Mode,
) -> Option<Found> {
    let mut positions = vec![0; placed_len(pattern, mode)];
    let (score, _) = find_into(class, haystack, pattern, mode, &mut positions)?;
    Some(Found { score, positions })
}

/// [`find`] over `str`s, a character per `char`.
pub fn find_str<C: CharClass>(
    class: &C,
    haystack: &str,
    pattern: &str,
    mode: Mode,
) -> Option<Found> {
    let decode = |s: &str| -> Vec<Codepoint> { s.chars().map(Codepoint::from).collect() };
    find(class, &decode(haystack), &decode(pattern), mode)
}
