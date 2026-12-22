//! Deciding whether one word is spelled correctly.
//!
//! [`Win::spell_check`] is the entry point everything else funnels through: the
//! screen drawing code calls it for every word on every redrawn line, `]s`
//! calls it walking the buffer, and `spellbadword()` calls it once. The
//! looking up is [`Dictionaries::check`](super::Dictionaries::check)'s;
//! what is here is what the window adds to it.
//!
//! `'spellcapcheck'` wants the first word of a sentence capitalised;
//! `capcol` carries the column where the next such check is due, and
//! [`check_need_cap`] answers the question for a given position.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::cstr::{byte_at, with_terminated};
use crate::memline::Lines;
use crate::memory::XString;
use crate::narrow::len_as_int;
use crate::winlayer::Win;
use core::ffi::{CStr, c_int};

use crate::charset::skip;
use crate::global_cell::GlobalCell;
use crate::highlight::Hlf;
use crate::mbyte::head_off;
use crate::message::E_NO_SPELL;
use crate::message::emsg;
use crate::regexp::RegMatch;
use crate::regexp::vim_regexec;
use crate::spellsuggest::spell_suggest_list;
use crate::types::{ColNr, LineNr};
use i18n::gettext;

use super::DICTIONARIES;
use crate::highlight_group::{HLF_COUNT, HLF_SPB, HLF_SPC, HLF_SPL, HLF_SPR};
use crate::optionstr::OptString;
use ::spell::{E_FORMAT, Verdict};

impl Win {
    /// Check the word `text` starts with in this window.
    ///
    /// `text` runs from the word to the end of its string; its end, or a NUL
    /// in it, is the end of the text.
    ///
    /// Answers the length of the word in bytes, good or bad, so the caller can
    /// skip over it, and the highlight for a badly spelled word -- `HLF_COUNT`
    /// for one spelled right. `capcol`, when given, is the column at which to
    /// check for a capital after a sentence end; it is set to the next such
    /// column, or -1 when no sentence end was found. `docount` asks for the
    /// word to be counted towards the `COMMON` statistics.
    ///
    /// Must only be called with a non-empty `'spelllang'`.
    pub fn spell_check(
        self,
        text: &[u8],
        mut capcol: Option<&mut ColNr>,
        docount: bool,
    ) -> (usize, Hlf) {
        // A word never starts at a space or a control character.
        if byte_at(text, 0) <= b' ' {
            return (1, HLF_COUNT);
        }
        let checked = {
            let syn = self.syntax().read();
            // Loading the language files failed.
            if syn.spell.b_spell.langs.is_empty() {
                return (1, HLF_COUNT);
            }
            let want_capital = syn.spell.b_cap_prog.is_some()
                && capcol
                    .as_deref()
                    .is_some_and(|&column| column == ColNr::ZERO);
            let checked =
                DICTIONARIES.with(|dicts| dicts.check(&syn.spell.b_spell, text, want_capital));
            drop(syn);
            checked
        };
        if let Some(capcol) = capcol.as_deref_mut() {
            *capcol = ColNr::NONE;
        }
        if checked.damaged {
            emsg(gettext(E_FORMAT));
        }
        if checked.verdict != Verdict::NoWord {
            if docount && let Some((id, len)) = checked.accepted {
                // Counted once the lookup is over, which only reads the
                // language.
                DICTIONARIES.with_mut(|dicts| {
                    if let Some(slang) = dicts.get_mut(id) {
                        slang.count_word(&text[..len.min(text.len())], 1);
                    }
                });
            }
            return (checked.len, highlight(checked.verdict));
        }

        // Sitting on a non-word character is not an error; step over it and
        // look for a word after it.
        if let Some(capcol) = capcol
            && self.syntax().read().spell.b_cap_prog.is_some()
        {
            // Did a sentence end here?
            let mut regmatch = RegMatch::new(self.take_cap_prog(), false);
            let r = with_terminated(text, |text| vim_regexec(&mut regmatch, text, 0));
            self.set_cap_prog(regmatch.regprog.take());
            if let Some(end) = regmatch.ends[0]
                && r
            {
                *capcol = ColNr::from_index(end);
            }
        }
        (checked.len, HLF_COUNT)
    }
}

/// The highlight a word gets for `verdict`: `HLF_COUNT` for none.
fn highlight(verdict: Verdict) -> Hlf {
    match verdict {
        Verdict::Good | Verdict::NoWord => HLF_COUNT,
        Verdict::Bad => HLF_SPB,
        Verdict::Rare => HLF_SPR,
        Verdict::Local => HLF_SPL,
        Verdict::NeedsCapital => HLF_SPC,
    }
}

/// Whether spell checking is on for `window` and a language is actually loaded.
pub fn spell_check_window(window: Win) -> bool {
    let syn = window.syntax().read();
    window.wo_spell() != 0
        && syn.spell.b_p_spl.first_byte() != 0
        && !syn.spell.b_spell.langs.is_empty()
}

/// Whether spell checking is *off* for `window`, giving an error if so.
pub fn no_spell_checking(window: Win) -> bool {
    if window.wo_spell() == 0
        || window.syntax().read().spell.b_p_spl.first_byte() == 0
        || window.syntax().read().spell.b_spell.langs.is_empty()
    {
        emsg(gettext(E_NO_SPELL));
        return true;
    }
    false
}

/// Whether the word at line `lnum` column `col` has to start with a
/// capital, according to the buffer's `'spellcapcheck'`.
///
/// The question is whether a sentence ends just before it. At the start of
/// a line that means looking at the previous line, with a space standing
/// in for the line break.
pub fn check_need_cap(window: Win, lnum: LineNr, col: ColNr) -> bool {
    if window.syntax().read().spell.b_cap_prog.is_none() {
        return false;
    }

    // Which text the pattern runs over. Every read of the buffer happens
    // here, one line at a time, and what comes out is owned -- the pattern
    // walk below hands the regexp engine a pointer, and that must not be
    // into the cache.
    let context = {
        let mut lines = window.buffer().lines();
        let at_line_start =
            col == ColNr::ZERO || ColNr::from_index(skip::white(&lines.line(lnum))) >= col;
        if !at_line_start {
            scan_before(&lines.line(lnum), col.as_usize())
        } else if lnum == LineNr::ONE {
            CapCheck::Needed
        } else {
            sentence_before(&lines.line(lnum - 1))
        }
    };
    let CapCheck::Scan { text, endcol } = context else {
        return true;
    };
    if endcol == 0 {
        return false;
    }

    // Does a sentence end before the word?
    let starts_word = |text: &[u8]| {
        let syn = window.syntax().read();
        DICTIONARIES.with(|dicts| dicts.chars(&syn.spell.b_spell.words).is_word_not_mid(text))
    };
    let mut need_cap = false;
    let mut regmatch = RegMatch::new(window.take_cap_prog(), false);
    // The walk starts at `endcol` and only ever moves back.
    let mut at = endcol;
    loop {
        at -= head_off(&text[..endcol], at - 1) + 1;
        if at == 0 || starts_word(&text[at..]) {
            break;
        }
        // The match has to end exactly where the word begins, which is
        // `endcol` bytes into `text` and so that many past `at`.
        let word = crate::cstr::in_bytes(&text[at..]);
        if vim_regexec(&mut regmatch, word, 0) && regmatch.ends[0] == Some(endcol - at) {
            need_cap = true;
            break;
        }
    }
    window.set_cap_prog(regmatch.regprog.take());
    need_cap
}

/// What [`check_need_cap`] has to look at.
#[derive(Debug)]
enum CapCheck {
    /// A capital is wanted outright: the word is at the start of the file,
    /// or the line before it is blank.
    Needed,
    /// Run 'spellcapcheck' over `text` -- NUL-terminated, because the
    /// regexp engine walks it as a C string -- and see whether a match ends
    /// exactly at `endcol`.
    Scan { text: Vec<u8>, endcol: usize },
}

/// The word is not at the start of its line, so the sentence that has to end
/// before it ends inside the line itself: run the pattern over the line, up
/// to the word. A column past the line's end is taken as its end.
fn scan_before(line: &[u8], col: usize) -> CapCheck {
    let mut text = line.to_vec();
    text.push(0);
    CapCheck::Scan {
        text,
        endcol: col.min(line.len()),
    }
}

/// The word is at the start of its line, so what has to end a sentence is
/// the line before -- with a space standing in for the line break, which is
/// what lets a pattern ending in `\s` match at all.
///
/// A blank line before it ends a paragraph, which needs no pattern.
fn sentence_before(prev: &[u8]) -> CapCheck {
    if skip::white(prev) == prev.len() {
        return CapCheck::Needed;
    }
    let mut text = Vec::with_capacity(prev.len() + 2);
    text.extend_from_slice(prev);
    text.push(b' ');
    let endcol = text.len();
    text.push(0);
    CapCheck::Scan { text, endcol }
}

/// The end of the word `text` starts with, by the spell word characters, as
/// an offset into it.
pub fn spell_to_word_end(text: &[u8], win: Win) -> usize {
    let syn = win.syntax().read();
    let end = DICTIONARIES.with(|dicts| dicts.chars(&syn.spell.b_spell.words).word_end(text));
    drop(syn);
    end
}

/// For Insert-mode completion `CTRL-X s`: the column where the word in
/// front of `startcol` begins.
///
/// Whether it is misspelled is not checked — completion can only replace
/// the word before the cursor anyway.
pub fn spell_word_start(startcol: c_int) -> c_int {
    let win = Win::current();
    if no_spell_checking(win) {
        return startcol;
    }

    let mut lines = Lines::current();
    let line = lines.line(win.cursor().lnum());

    let syn = win.syntax().read();
    let from = usize::try_from(startcol).unwrap_or(0).min(line.len());
    let start = DICTIONARIES.with(|dicts| {
        dicts
            .chars(&syn.spell.b_spell.words)
            .word_start(&line, from)
    });
    drop(syn);
    drop(line);

    len_as_int(start)
}

/// Whether the word [`expand_spelling`] is about to suggest for needs a
/// capital.
///
/// The word is deleted from the buffer before [`expand_spelling`] runs, so
/// the answer has to be taken beforehand and parked here.
static SPELL_EXPAND_NEED_CAP: GlobalCell<bool> = GlobalCell::new(false);

/// Record, before the word is removed, whether its replacement will need a
/// capital.
pub fn spell_expand_check_cap(col: ColNr) {
    SPELL_EXPAND_NEED_CAP.set(check_need_cap(
        Win::current(),
        Win::current().cursor().lnum(),
        col,
    ));
}

/// Insert-mode completion `CTRL-X ?`: the suggestions for `pat`.
pub fn expand_spelling(_lnum: LineNr, pat: &CStr) -> Vec<XString> {
    spell_suggest_list(pat, 100, SPELL_EXPAND_NEED_CAP.get(), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text `check_need_cap` would run 'spellcapcheck' over, and where
    /// the word starts in it -- `None` when no pattern is needed because a
    /// capital is wanted outright.
    fn scan(check: CapCheck) -> Option<(Vec<u8>, usize)> {
        match check {
            CapCheck::Needed => None,
            CapCheck::Scan { text, endcol } => Some((text, endcol)),
        }
    }

    #[test]
    fn a_word_inside_its_line_is_matched_against_the_line_itself() {
        // "one. two", asking about the `t`: the pattern runs over the whole
        // line and has to end exactly at column 5.
        let (text, endcol) = scan(scan_before(b"one. two", 5)).expect("a scan");
        assert_eq!(text, b"one. two\0");
        assert_eq!(endcol, 5);
    }

    #[test]
    fn the_line_break_before_a_word_is_a_space() {
        // The previous line's text with a space on the end, because a
        // 'spellcapcheck' of `[.?!]\_[\])'"\t ]\+` has to match the break.
        let (text, endcol) = scan(sentence_before(b"one.")).expect("a scan");
        assert_eq!(text, b"one. \0");
        assert_eq!(endcol, 5);
    }

    #[test]
    fn a_blank_line_before_a_word_needs_no_pattern() {
        assert!(scan(sentence_before(b"")).is_none());
        assert!(scan(sentence_before(b"   ")).is_none());
        assert!(scan(sentence_before(b"\t \t")).is_none());
        // One non-blank byte is enough to make it a scan.
        assert!(scan(sentence_before(b"  x")).is_some());
    }

    #[test]
    fn the_text_handed_to_the_regexp_engine_is_terminated() {
        // Both shapes: the engine walks a C string, and the text it is
        // given is never the cache's own line.
        assert_eq!(scan_before_bytes(b"abc", 3).last(), Some(&0));
        assert_eq!(
            scan(sentence_before(b"abc")).expect("a scan").0.last(),
            Some(&0)
        );
    }

    fn scan_before_bytes(line: &[u8], col: usize) -> Vec<u8> {
        scan(scan_before(line, col)).expect("a scan").0
    }
}
