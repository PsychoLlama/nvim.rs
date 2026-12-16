//! Deciding whether one word is spelled correctly.
//!
//! [`Dictionaries::check`] is given the text from what might be the start of
//! a word, works out where that word ends, and hands the result to
//! [`find_word`] once per language in `'spelllang'` — all of them, because a
//! longer match in a later language wins.
//!
//! The length answered is always the number of bytes to skip, whether the
//! word was good or bad, so a caller can walk a line by repeatedly adding
//! it.
//!
//! `'spelloptions'` `camel` splits `camelCaseWords` into their parts, which
//! [`advance_camelcase_word`] does by watching for a change in character
//! type.

#![forbid(unsafe_code)]

use super::chartab::{Chars, step, tail};
use super::dictionaries::Dictionaries;
use super::lookup::{find_prefix, find_word};
use super::{
    CHAR_DIGIT, CHAR_OTHER, CHAR_UPPER, CharType, FIND_COMPOUND, FIND_FOLDWORD, FIND_KEEPWORD,
    LangId, MAXWLEN, MatchInf, SP_BAD, SP_BANNED, SP_OK, SP_RARE, SpellContext, WordEnd, WordFlags,
};
use crate::text::{Codepoint, byte_at, c_cluster_len, char_at, head_off};

/// What a check says of a word.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Verdict {
    /// Spelled right.
    Good,
    /// The text does not start with a word.
    NoWord,
    /// Not a word, or an explicitly wrong one.
    Bad,
    /// A real but unusual word.
    Rare,
    /// A real word, but not in the regions in use.
    Local,
    /// Spelled right, but it should have started with a capital.
    NeedsCapital,
}

impl Verdict {
    /// Whether there is nothing to say against the text.
    pub fn is_fine(self) -> bool {
        matches!(self, Self::Good | Self::NoWord)
    }
}

/// One word checked.
#[derive(PartialEq, Eq, Debug)]
pub struct Checked {
    /// How many bytes to skip over, the word good or bad: at least one,
    /// except at the end of the text.
    pub len: usize,
    pub verdict: Verdict,
    /// The first language to accept the word outright, and the length it
    /// accepted: what [`count_common_word`](super::count_common_word) counts.
    pub accepted: Option<(LangId, usize)>,
    /// A tree nests deeper than any word, which only a damaged spell file
    /// can do: what it says may be missing from the verdict.
    pub damaged: bool,
}

impl Dictionaries {
    /// Check the word `text` starts with, in `context`.
    ///
    /// `text` runs from the word to the end of its string; its end, or a NUL
    /// in it, is the end of the text. `want_capital` says a word here has to
    /// start with one.
    pub fn check(&self, context: &SpellContext, text: &[u8], want_capital: bool) -> Checked {
        // A word never starts at a space or a control character, and without
        // languages there is nothing to check against.
        if byte_at(text, 0) <= b' ' || context.langs.is_empty() {
            return Checked {
                len: 1,
                verdict: Verdict::NoWord,
                accepted: None,
                damaged: false,
            };
        }
        self.with_word_ends(|ends| look_up_word(self, context, text, ends, want_capital))
    }
}

/// [`Dictionaries::check`], over `ends`, the scratch its tree walks share.
fn look_up_word(
    langs: &Dictionaries,
    context: &SpellContext,
    text: &[u8],
    ends: &mut Vec<WordEnd>,
    want_capital: bool,
) -> Checked {
    let (langp, chars) = (&context.langs[..], langs.chars(&context.words));
    let mut nrlen = 0usize; // a number came first
    let mut wrongcaplen = 0usize;
    let mut accepted = None;
    let mut is_camel_case = false;

    // Nearly everything lives in "mi" so that it can be handed to the
    // lookup functions in one go.
    let mut mi = MatchInf::new(text, context, langs, ends);

    // A number is always fine, including hex and binary literals. The
    // word is still checked, so that "3GPP" and "11 julifeest" are
    // caught.
    let first = text[0];
    if first.is_ascii_digit() {
        let second = byte_at(text, 1);
        mi.end = if first == b'0' && matches!(second, b'b' | b'B') {
            2 + run(tail(text, 2), |b| matches!(b, b'0' | b'1'))
        } else if first == b'0' && matches!(second, b'x' | b'X') {
            2 + run(tail(text, 2), |b| b.is_ascii_hexdigit())
        } else {
            run(text, |b| b.is_ascii_digit())
        };
        nrlen = mi.end;
    }

    // Find the end of the word: the next non-word character.
    if chars.is_word(tail(text, mi.fend)) {
        if context.camel_case {
            mi.fend = advance_camelcase_word(text, chars, &mut is_camel_case);
        } else {
            loop {
                mi.fend += step(text, mi.fend);
                if byte_at(text, mi.fend) == 0 || !chars.is_word(tail(text, mi.fend)) {
                    break;
                }
            }
        }

        if want_capital && !chars.table.is_upper(char_at(text)) {
            wrongcaplen = mi.fend;
        }
    }

    // Characters up to the next non-word character are consumed even
    // for a bad word.
    mi.end = mi.fend;

    // The caps type is worked out later, on demand.
    mi.capflags = WordFlags::NONE;
    mi.cend = None;

    // Fold one character past the word, so the lookup can see where the
    // word ends.
    if byte_at(text, mi.fend) != 0 {
        mi.fend += step(text, mi.fend);
    }
    let folded = chars.casefold(text, mi.fend, &mut mi.fword[..MAXWLEN + 1]);
    mi.fwordlen = folded.unwrap_or_else(|written| written);

    if is_camel_case && mi.fwordlen > 0 {
        // Put a fake word end into the folded word.
        mi.fword[mi.fwordlen - 1] = b' ';
    }

    // Bad until recognised.
    mi.result = SP_BAD;
    mi.result2 = SP_BAD;

    // Every language is tried, because a later one may match longer.
    for lp in langp {
        mi.lp = *lp;
        mi.slang = langs.get(lp.slang);

        // A language whose reload failed stays in the list with
        // everything cleared out.
        let Some(slang) = mi.slang.filter(|slang| !slang.sl_fold_tree.is_empty()) else {
            continue;
        };

        find_word(&mut mi, FIND_FOLDWORD);
        find_word(&mut mi, FIND_KEEPWORD);
        find_prefix(&mut mi, FIND_FOLDWORD);

        // A NOBREAK language may fall back on a word with nothing valid
        // after it.
        if slang.sl_nobreak && mi.result == SP_BAD && mi.result2 != SP_BAD {
            mi.result = mi.result2;
            mi.end = mi.end2;
        }

        // A word is counted in the first language that accepts it.
        if accepted.is_none() && mi.result == SP_OK {
            accepted = Some((lp.slang, mi.end));
        }
    }

    let answer = |mi: &MatchInf<'_>, len, verdict| Checked {
        len,
        verdict,
        accepted,
        damaged: mi.damaged,
    };
    let mut verdict = Verdict::Good;
    if mi.result != SP_OK {
        let first_lang = langs.get(langp[0].slang);
        if nrlen > 0 {
            // Skip over a leading number, so that "42nd" works. Rare and
            // local words are still flagged, for "3GPP".
            if mi.result == SP_BAD || mi.result == SP_BANNED {
                return answer(&mi, nrlen, Verdict::Good);
            }
        } else if !chars.is_word_not_mid(text) {
            return answer(&mi, c_cluster_len(text), Verdict::NoWord);
        } else if mi.end == 0 {
            // Always consume at least one character, in case 'midword'
            // left the word empty.
            mi.end = c_cluster_len(text);
        } else if mi.result == SP_BAD && first_lang.is_some_and(|slang| slang.sl_nobreak) {
            // The first language is NOBREAK: find the first position at
            // which any word would be valid.
            let save_result = mi.result;
            mi.lp = langp[0];
            mi.slang = first_lang;
            if first_lang.is_some_and(|slang| !slang.sl_fold_tree.is_empty()) {
                let mut p = 0;
                let mut fp = 0;
                loop {
                    p += c_cluster_len(tail(text, p));
                    fp += c_cluster_len(tail(&mi.fword, fp));
                    if p >= mi.end {
                        break;
                    }
                    mi.compoff = fp;
                    find_word(&mut mi, FIND_COMPOUND);
                    if mi.result != SP_BAD {
                        mi.end = p;
                        break;
                    }
                }
                mi.result = save_result;
            }
        }

        verdict = if mi.result == SP_BAD || mi.result == SP_BANNED {
            Verdict::Bad
        } else if mi.result == SP_RARE {
            Verdict::Rare
        } else {
            Verdict::Local
        };
    }

    if wrongcaplen > 0 && (mi.result == SP_OK || mi.result == SP_RARE) {
        // SpellCap is only reported when the word itself is fine.
        return answer(&mi, wrongcaplen, Verdict::NeedsCapital);
    }

    answer(&mi, mi.end, verdict)
}

/// Classify `c` for the camel-case split.
fn get_char_type(c: Codepoint, chars: Chars<'_>) -> CharType {
    if c.is_ascii_digit() {
        return CHAR_DIGIT;
    }
    if chars.table.is_upper(c) {
        return CHAR_UPPER;
    }
    CHAR_OTHER
}

/// The end of the word `text` starts with, splitting camel-case words into
/// their parts, as an offset into `text`.
///
/// A split happens where the character type changes in a way that only a
/// word boundary explains: `fooBar`, `fooA1`, `1a`, and — looking two
/// characters back — `HTTPServer`, which splits before the `S` rather than
/// after it.
fn advance_camelcase_word(text: &[u8], chars: Chars<'_>, is_camel_case: &mut bool) -> usize {
    *is_camel_case = false;
    if byte_at(text, 0) == 0 {
        return 0;
    }

    let c = char_at(text);
    let mut end = c_cluster_len(text);

    // Only the last two characters' types are ever needed.
    let mut last_last_type = -1;
    let mut last_type = get_char_type(c, chars);

    while byte_at(text, end) != 0 && chars.is_word(tail(text, end)) {
        let this_type = get_char_type(char_at(tail(text, end)), chars);

        if last_last_type == CHAR_UPPER && last_type == CHAR_UPPER && this_type == CHAR_OTHER {
            // UpperUpperLower: the word ends one character back.
            *is_camel_case = true;
            end -= head_off(text, end - 1) + 1;
            break;
        } else if (this_type == CHAR_UPPER && last_type == CHAR_OTHER)
            || (this_type != last_type && (this_type == CHAR_DIGIT || last_type == CHAR_DIGIT))
        {
            // LowerUpper LowerDigit UpperDigit DigitUpper DigitLower
            *is_camel_case = true;
            break;
        }

        last_last_type = last_type;
        last_type = this_type;

        end += step(text, end);
    }

    end
}

/// Whether a word written with `wordflags` capitalisation satisfies a tree
/// entry recorded with `treeflags`.
pub(crate) fn spell_valid_case(wordflags: WordFlags, treeflags: WordFlags) -> bool {
    (wordflags == WordFlags::ALLCAP && !treeflags.has(WordFlags::FIXCAP))
        || (!treeflags.has(WordFlags::ALLCAP | WordFlags::KEEPCAP)
            && (!treeflags.has(WordFlags::ONECAP) || wordflags.has(WordFlags::ONECAP)))
}

/// How many leading bytes of `text` are `of` a kind.
fn run(text: &[u8], of: impl Fn(&u8) -> bool) -> usize {
    text.iter().take_while(|&b| of(b)).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `spell_valid_case` decides whether a word as written may use a tree
    /// entry. Two arms: an all-capitals word matches an entry that is not
    /// `FIXCAP`, and *any* word matches an entry that demands neither
    /// all-capitals nor keep-case and whose `ONECAP` the word answers.
    #[test]
    fn an_all_capitals_word_takes_the_first_arm() {
        assert!(spell_valid_case(WordFlags::ALLCAP, WordFlags::KEEPCAP));
        assert!(spell_valid_case(WordFlags::ALLCAP, WordFlags::ALLCAP));
        assert!(spell_valid_case(WordFlags::ALLCAP, WordFlags::ONECAP));
        // `FIXCAP` closes that arm -- but the second one is still open,
        // because a bare `FIXCAP` entry demands no capitals of its own.
        assert!(spell_valid_case(WordFlags::ALLCAP, WordFlags::FIXCAP));
        // Both arms closed: `FIXCAP` bars the first and `KEEPCAP` the
        // second. This is the pair `FIXCAP` exists for.
        let fixed_keep = WordFlags::FIXCAP.or(WordFlags::KEEPCAP);
        assert!(!spell_valid_case(WordFlags::ALLCAP, fixed_keep));
    }

    #[test]
    fn a_lower_case_word_does_not_match_an_entry_that_demands_capitals() {
        assert!(spell_valid_case(WordFlags::NONE, WordFlags::NONE));
        assert!(!spell_valid_case(WordFlags::NONE, WordFlags::ALLCAP));
        assert!(!spell_valid_case(WordFlags::NONE, WordFlags::KEEPCAP));
        assert!(!spell_valid_case(WordFlags::NONE, WordFlags::ONECAP));
        assert!(spell_valid_case(WordFlags::ONECAP, WordFlags::ONECAP));
    }
}
