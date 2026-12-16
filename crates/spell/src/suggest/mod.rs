//! Suggesting corrections: the words a misspelled one may have been meant to
//! be.
//!
//! A [`SugInfo`] is one search. [`SugInfo::new`] takes the bad word,
//! [`SugInfo::search`] looks through the dictionaries for words near it, and
//! [`SugInfo::offer`] adds one found elsewhere; [`SugInfo::suggestions`] are
//! the best of them, best first, once [`SugInfo::settle`] has sorted them.
//!
//! # The submodules
//!
//! - [`walk`] -- the edit-distance search, which walks the language's word
//!   tree trying insertions, deletions, swaps and `REP` items.
//! - [`soundalike`] -- the search over the sound-folded tree, which finds
//!   words that are spelled differently but sound the same.
//! - [`score`] -- how far one word is from another, by letters and by
//!   sound.
//! - [`collect`] -- keeping, deduplicating, rescoring and sorting the
//!   candidates the two searches produce.
//!
//! The mechanism is Aspell's, reimplemented.

#![forbid(unsafe_code)]

mod collect;
mod score;
mod soundalike;
mod walk;

#[cfg(test)]
mod tests;

use core::cmp::Ordering;
use core::ffi::c_int;
use core::hash::BuildHasherDefault;
use std::collections::HashSet;

use crate::host::Host;
use crate::text::{as_index, c_cluster_len, char_at, len_as_int, until_nul};
use crate::{
    Chars, Dictionaries, LangId, MAXWLEN_INT, SpellContext, WordFlags, WordHasher, spell_soundfold,
};
use collect::{
    List, add_banned, add_suggestion, ascii_casecmp, check_suggestions, clean_count,
    cleanup_suggestions, rescore_suggestions, score_combine, score_comp_sal,
};
use soundalike::{SoundDone, suggest_try_soundalike};
use walk::suggest_trie_walk;

/// The longest word the spell code handles, and so the size of every word
/// buffer in this module tree.
pub(crate) use crate::MAXWLEN;

// Word flags. These live beside each word in the tree, except for
// `WordFlags::MIXCAP`, which only ever appears in `su_badflags`.

// What each kind of change costs. A suggestion's score is the sum over
// the changes that reach it, and lower is offered first.
/// Split the bad word in two.
pub(crate) const SCORE_SPLIT: c_int = 149;
/// Split it where the language says not to (`NOSPLITSUGS`).
pub(crate) const SCORE_SPLIT_NO: c_int = 249;
/// Only the case differs.
pub(crate) const SCORE_ICASE: c_int = 52;
/// The word belongs to another region.
pub(crate) const SCORE_REGION: c_int = 200;
/// The word is marked rare.
pub(crate) const SCORE_RARE: c_int = 180;
/// Swap two characters.
pub(crate) const SCORE_SWAP: c_int = 75;
/// Swap two characters that have a third between them.
pub(crate) const SCORE_SWAP3: c_int = 110;
/// Apply one `REP` item from the `.aff` file.
pub(crate) const SCORE_REP: c_int = 65;
/// Substitute a character.
pub(crate) const SCORE_SUBST: c_int = 93;
/// Substitute a character the language's `MAP` lines call similar.
pub(crate) const SCORE_SIMILAR: c_int = 33;
/// Substitute a composing character.
pub(crate) const SCORE_SUBCOMP: c_int = 33;
/// Delete a character.
pub(crate) const SCORE_DEL: c_int = 94;
/// Delete one of two identical characters.
pub(crate) const SCORE_DELDUP: c_int = 66;
/// Delete a composing character.
pub(crate) const SCORE_DELCOMP: c_int = 28;
/// Insert a character.
pub(crate) const SCORE_INS: c_int = 96;
/// Insert a character that duplicates its neighbour.
pub(crate) const SCORE_INSDUP: c_int = 67;
/// Insert a composing character.
pub(crate) const SCORE_INSCOMP: c_int = 30;
/// Turn a non-word character into a word character.
pub(crate) const SCORE_NONWORD: c_int = 103;

/// A suggestion that came out of a `file:` item.
pub(crate) const SCORE_FILE: c_int = 30;
/// The score ceiling a run starts with. Higher means slower; this allows
/// about three changes.
pub(crate) const SCORE_MAXINIT: c_int = 350;

// Discounts for words the dictionary has seen before, and the word counts
// that earn them.
pub(crate) const SCORE_COMMON1: c_int = 30;
pub(crate) const SCORE_COMMON2: c_int = 40;
pub(crate) const SCORE_COMMON3: c_int = 50;
pub(crate) const SCORE_THRES2: c_int = 10;
pub(crate) const SCORE_THRES3: c_int = 100;

// Trying changed sound-folded words gets slow past two changes, and
// stopping at one misses a few good suggestions, so the sound-a-like pass
// runs up to three times with a rising ceiling.
pub(crate) const SCORE_SFMAX1: c_int = 200;
pub(crate) const SCORE_SFMAX2: c_int = 300;
pub(crate) const SCORE_SFMAX3: c_int = 400;

/// Any score at all; used where a score could not be computed.
pub(crate) const SCORE_MAXMAX: c_int = 999999;
/// Past this, `spell_edit_score_limit`'s depth-first search costs more
/// than the full table would.
pub(crate) const SCORE_LIMITMAX: c_int = 350;

/// How the two searches' results are put together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Method {
    /// Weigh the sound-a-like score into the final order.
    #[default]
    Best,
    /// Skip the sound-a-like search entirely.
    Fast,
    /// Score the two searches separately and interleave the results.
    Double,
}

/// Words that must never be suggested, keyed the way the `COMMON` table is.
pub(crate) type Banned = HashSet<Box<[u8]>, BuildHasherDefault<WordHasher>>;

/// What is known while looking for suggestions: the search's whole state,
/// which every step of it is handed by reference.
#[derive(Debug)]
pub struct SugInfo {
    /// The suggestions found so far, best last until they are sorted.
    pub su_ga: Vec<Suggest>,
    /// How many suggestions will be displayed.
    pub su_maxcount: c_int,
    /// The score ceiling for adding to `su_ga`.
    pub su_maxscore: c_int,
    /// The same, while working on sound-folded words.
    pub su_sfmaxscore: c_int,
    /// Like `su_ga`, but scored by sound; only used in "double" mode.
    pub su_sga: Vec<Suggest>,
    /// The bad word and the rest of its line after it, without a NUL.
    ///
    /// A copy, never the buffer's line: `z=`'s prompt redraws the screen
    /// and an `expr:` item runs user code, either of which may change or
    /// free the line while the search still reads the text after the bad
    /// word.
    pub su_bad: Vec<u8>,
    /// How much of `su_bad` the bad word covers.
    pub su_badlen: c_int,
    /// The bad word's capitalisation, as `WF_` bits.
    pub su_badflags: WordFlags,
    /// The bad word, truncated at `su_badlen` and NUL-terminated.
    pub su_badword: [u8; MAXWLEN],
    /// `su_badword`, case-folded.
    pub su_fbadword: [u8; MAXWLEN],
    /// `su_badword`, sound-folded.
    pub su_sal_badword: [u8; MAXWLEN],
    /// The current window's languages and word characters when the search
    /// began: a copy, because an `expr:` item runs user code.
    pub su_context: SpellContext,
    /// Words that must never be suggested.
    pub su_banned: Banned,
    /// The language sound folding defaults to.
    pub su_sallang: Option<LangId>,
    /// Per language, the soundfolds the sound-a-like passes have already
    /// turned back into words; see [`soundalike`].
    pub su_sounddone: Vec<(LangId, SoundDone)>,
    /// A walk ran out of 'spellsuggest' time, or met a tree that disagrees
    /// with its own length: no later walk of this search starts. Not
    /// `GOT_INT`, which C set here: a script reads that as CTRL-C, so a
    /// `spellsuggest()` that timed out raised `Vim:Interrupt` instead of
    /// answering with what it had found.
    pub su_gave_up: bool,
    /// How to search.
    pub su_method: Method,
    /// How long one walk may run for, in milliseconds; no limit at 0 or
    /// below.
    pub su_timeout: c_int,
}

impl SugInfo {
    /// One with no bad word yet.
    pub(crate) fn empty() -> Self {
        Self {
            su_ga: Vec::new(),
            su_maxcount: 0,
            su_maxscore: 0,
            su_sfmaxscore: 0,
            su_sga: Vec::new(),
            su_bad: Vec::new(),
            su_badlen: 0,
            su_badflags: WordFlags::NONE,
            su_badword: [0; MAXWLEN],
            su_fbadword: [0; MAXWLEN],
            su_sal_badword: [0; MAXWLEN],
            su_context: SpellContext::default(),
            su_banned: Banned::default(),
            su_sallang: None,
            su_sounddone: Vec::new(),
            su_gave_up: false,
            su_method: Method::Best,
            su_timeout: 0,
        }
    }

    /// The line from `at` bytes into the bad word to its end; empty past it.
    pub fn bad_from(&self, at: usize) -> &[u8] {
        self.su_bad.get(at..).unwrap_or_default()
    }

    /// The byte `at` bytes into the bad word, NUL past the line's end -- what
    /// reading the C string the line was gave.
    pub(crate) fn bad_byte(&self, at: usize) -> u8 {
        self.su_bad.get(at).copied().unwrap_or(0)
    }

    /// The bad word as typed, without its NUL.
    pub fn badword(&self) -> &[u8] {
        until_nul(&self.su_badword)
    }

    /// The characters words are made of, in this search.
    #[inline]
    pub(crate) fn chars<'a>(&'a self, dicts: &'a Dictionaries) -> Chars<'a> {
        dicts.chars(&self.su_context.words)
    }

    /// The caps type of the bad word from `from` to `to` bytes into it.
    pub(crate) fn captype_between(
        &self,
        dicts: &Dictionaries,
        from: usize,
        to: usize,
    ) -> WordFlags {
        badword_captype(
            self.bad_from(from),
            to.saturating_sub(from),
            self.chars(dicts),
        )
    }
}

/// What [`SugInfo::new`] looks for.
#[derive(Debug)]
pub struct Request<'a> {
    /// The line from the bad word to its end.
    pub text: &'a [u8],
    /// How much of `text` the bad word covers, or 0 to let the dictionaries
    /// decide.
    pub len: c_int,
    /// The language to sound-fold with.
    pub sallang: Option<LangId>,
    /// How many suggestions to find.
    pub max: c_int,
    /// Keep the bad word itself out of the list.
    pub ban: bool,
    /// The word should start with a capital.
    pub need_cap: bool,
}

impl SugInfo {
    /// A search for the words the bad one in `request` may stand for in
    /// `context`. There is none for an empty text.
    pub fn new(dicts: &Dictionaries, context: SpellContext, request: &Request<'_>) -> Option<Self> {
        let bad = until_nul(request.text);
        if bad.is_empty() {
            return None;
        }
        let mut su = Self::empty();
        su.su_bad = bad.to_vec();
        su.su_context = context;

        // Whether the spell checker has nothing against the word.
        let mut fine = true;
        su.su_badlen = if request.len != 0 {
            request.len
        } else {
            let checked = dicts.check(&su.su_context, bad, false);
            fine = checked.verdict.is_fine();
            len_as_int(checked.len)
        };
        // `spellsuggest(w, v:numbermax)` asks for every suggestion there is;
        // the list's growth room above the count must still fit in an `int`.
        su.su_maxcount = request.max.min(c_int::MAX - collect::COUNT_HEADROOM);
        su.su_maxscore = SCORE_MAXINIT;
        su.su_badlen = su.su_badlen.min(MAXWLEN_INT - 1); // just in case
        let badlen = as_index(su.su_badlen);
        copy_terminated(&mut su.su_badword, &bad[..badlen.min(bad.len())]);
        let chars = dicts.chars(&su.su_context.words);
        let _ = chars.casefold(bad, badlen, &mut su.su_fbadword);
        su.su_badflags = badword_captype(bad, badlen, chars);
        // Upstream note: this breaks if the case-folded text comes out
        // longer than the original, because an illegal byte then throws
        // the pointer arithmetic off.
        su.su_fbadword[badlen] = 0;

        if request.need_cap {
            su.su_badflags |= WordFlags::ONECAP;
        }

        su.su_sallang = request.sallang;
        if let Some(lang) = su.su_sallang.and_then(|id| dicts.get(id)) {
            // Once here, rather than once per candidate.
            let chars = dicts.chars(&su.su_context.words);
            spell_soundfold(lang, chars, &su.su_fbadword, true, &mut su.su_sal_badword);
        }

        // A word the spell checker is happy with, spelled lower case, may
        // simply be missing its capital.
        if fine && !dicts.table.is_upper(char_at(bad)) {
            let mut capital = [0u8; MAXWLEN];
            dicts
                .table
                .make_case_word(&su.su_badword, &mut capital, WordFlags::ONECAP);
            su.take_up(dicts, &capital, SCORE_ICASE);
        }

        // Ban the bad word itself; it may be valid in another region.
        if request.ban {
            let word = su.badword().to_vec();
            add_banned(&mut su, &word);
        }
        Some(su)
    }

    /// Look through the dictionaries of the context, each walk for `timeout`
    /// milliseconds at most (no limit at 0 or below), until `host` says the
    /// user interrupted. [`settle`](Self::settle) what was found after it.
    pub fn search(
        &mut self,
        dicts: &Dictionaries,
        host: &dyn Host,
        method: Method,
        timeout: c_int,
    ) {
        self.su_method = method;
        self.su_timeout = timeout;
        spell_suggest_intern(self, dicts, host);
    }

    /// Sort what [`search`](Self::search) found and drop what will not be
    /// shown, unless the two lists of [`Method::Double`] are still to be
    /// [combined](Self::combine).
    pub fn finish_search(&mut self, dicts: &Dictionaries) {
        finish_intern(self, dicts);
    }

    /// Interleave the two lists of [`Method::Double`]. Last, because sorting
    /// would undo it.
    pub fn combine(&mut self, dicts: &Dictionaries) {
        score_combine(self, dicts);
    }

    /// Suggest `word`, found somewhere else.
    pub fn offer(&mut self, dicts: &Dictionaries, word: &[u8], score: c_int) {
        if (0..=self.su_maxscore).contains(&score) {
            self.take_up(dicts, word, score);
        }
    }

    /// Suggest what a line `bad/good` says, when it is about the bad word.
    pub fn offer_line(&mut self, dicts: &Dictionaries, line: &[u8]) {
        let line = until_nul(line);
        let Some(slash) = line.iter().position(|&b| b == b'/') else {
            return; // no separator, so not an entry
        };
        if ascii_casecmp(self.badword(), &line[..slash]) != Ordering::Equal {
            return;
        }

        // A match: the good word runs to the CR or NL.
        let good = &line[slash + 1..];
        let mut good = &good[..good.iter().position(|&b| b < b' ').unwrap_or(good.len())];

        // A suggestion with no case of its own takes the bad word's.
        let mut cased = [0u8; MAXWLEN];
        if self.chars(dicts).captype(good, good.len()).is_empty() {
            dicts
                .table
                .make_case_word(good, &mut cased, self.su_badflags);
            good = until_nul(&cased);
        }
        self.take_up(dicts, good, SCORE_FILE);
    }

    /// Check and sort the list after something [offered](Self::offer) to it.
    pub fn settle(&mut self, dicts: &Dictionaries) {
        check_suggestions(self, dicts, List::Main);
        let (maxscore, maxcount) = (self.su_maxscore, self.su_maxcount);
        cleanup_suggestions(&mut self.su_ga, maxscore, maxcount);
    }

    /// What was found, best first.
    pub fn suggestions(&self) -> &[Suggest] {
        &self.su_ga
    }

    /// How much of the line the bad word covers.
    pub fn badlen(&self) -> c_int {
        self.su_badlen
    }

    /// The first `len` bytes of the bad word's line, or as many as it has.
    pub fn bad_prefix(&self, len: c_int) -> &[u8] {
        &self.su_bad[..usize::try_from(len).unwrap_or(0).min(self.su_bad.len())]
    }

    fn take_up(&mut self, dicts: &Dictionaries, word: &[u8], score: c_int) {
        let (badlen, lang) = (self.su_badlen, self.su_sallang);
        add_suggestion(
            self,
            dicts,
            List::Main,
            word,
            badlen,
            score,
            0,
            true,
            lang,
            false,
        );
    }
}

/// One suggestion.
#[derive(Debug)]
pub struct Suggest {
    /// The suggested word.
    pub st_word: Box<[u8]>,
    /// `st_word`'s length.
    pub st_wordlen: c_int,
    /// How much of the bad word it replaces.
    pub st_orglen: c_int,
    /// Lower is better.
    pub st_score: c_int,
    /// The tie-breaker when `st_score` compares equal.
    pub st_altscore: c_int,
    /// `st_score` is a sound-a-like score.
    pub st_salscore: bool,
    /// The sound-a-like bonus is already in `st_score`.
    pub st_had_bonus: bool,
    /// The language the word was sound-folded with.
    pub st_slang: Option<LangId>,
}

impl Suggest {
    /// The suggested word.
    pub fn word_bytes(&self) -> &[u8] {
        &self.st_word
    }
}

/// The capitalisation of a bad word, for reproducing it in the
/// replacement.
///
/// Like `captype`, except that a `KEEPCAP` word is looked at more closely
/// so that `make_case_word` can turn "WOrd" into "Word" and "WOrD" into
/// "WORD". The word is the first `end` bytes of `word`, which runs on to
/// the end of its line.
pub(crate) fn badword_captype(word: &[u8], end: usize, chars: Chars<'_>) -> WordFlags {
    let mut flags = chars.captype(word, end);
    if !flags.has(WordFlags::KEEPCAP) {
        return flags;
    }

    // Count the upper and lower case letters.
    let (mut lower, mut upper) = (0, 0);
    let mut first = false;
    let end = end.min(word.len());
    let mut p = 0;
    while p < end {
        if chars.table.is_upper(char_at(&word[p..])) {
            upper += 1;
            if p == 0 {
                first = true;
            }
        } else {
            lower += 1;
        }
        p += c_cluster_len(&word[p..]);
    }

    // More upper than lower case suggests an all-capitals word;
    // otherwise a leading capital suggests one capital. "ALl" is most
    // likely "All", hence the three-capital floor.
    if upper > lower && upper > 2 {
        flags |= WordFlags::ALLCAP;
    } else if first {
        flags |= WordFlags::ONECAP;
    }
    if upper >= 2 && lower >= 2 {
        // maCARONI, maCAroni
        flags |= WordFlags::MIXCAP;
    }
    flags
}

/// Copy `src` into `dest` with a NUL after it, cut to fit.
pub(crate) fn copy_terminated(dest: &mut [u8], src: &[u8]) {
    let n = src.len().min(dest.len() - 1);
    dest[..n].copy_from_slice(&src[..n]);
    dest[n] = 0;
}

/// Run the internal search, in whichever form `su_method` asks for.
fn spell_suggest_intern(su: &mut SugInfo, dicts: &Dictionaries, host: &dyn Host) {
    // 1. Special cases, such as a repeated word: "the the" -> "the".
    suggest_try_special(su, dicts);

    // 2. Inserting, deleting, swapping and changing letters, `REP`
    //    items from the `.aff` file, and splitting the word in two.
    suggest_try_change(su, dicts, host);

    // Give the top scorers a sound-a-like score to interleave on.
    if su.su_method == Method::Double {
        score_comp_sal(su, dicts);
    }

    // 3. Words that sound alike.
    if su.su_method != Method::Fast {
        if su.su_method == Method::Best {
            rescore_suggestions(su, dicts);
        }

        // Through the sound-fold tree `su_maxscore` bounds the changes
        // tried to the sound-folded word, while `su_sfmaxscore` bounds
        // the rescored result. Small edit distances come first because
        // they are much faster and usually enough; only if too little
        // turns up is a wider search worth its time. `su_sounddone`
        // keeps the passes from redoing each other's work.
        su.su_sounddone.clear();
        su.su_maxscore = SCORE_SFMAX1;
        su.su_sfmaxscore = SCORE_MAXINIT * 3;
        suggest_try_soundalike(su, dicts, host);
        for ceiling in [SCORE_SFMAX2, SCORE_SFMAX3] {
            if len_as_int(su.su_ga.len()) >= clean_count(su) {
                break;
            }
            su.su_maxscore = ceiling;
            suggest_try_soundalike(su, dicts, host);
        }
        su.su_maxscore = su.su_sfmaxscore;
        su.su_sounddone = Vec::new();
    }
}

/// Sort what the internal search found and drop what will not be shown,
/// unless the two lists of "double" mode are still to be combined.
fn finish_intern(su: &mut SugInfo, dicts: &Dictionaries) {
    if su.su_method != Method::Double && !su.su_ga.is_empty() {
        if su.su_method == Method::Best {
            rescore_suggestions(su, dicts);
        }
        check_suggestions(su, dicts, List::Main);
        let (maxscore, maxcount) = (su.su_maxscore, su.su_maxcount);
        cleanup_suggestions(&mut su.su_ga, maxscore, maxcount);
    }
}

/// Find suggestions by recognising specific situations.
///
/// There is only one: a word typed twice, "the the", whose suggestion is
/// the word once.
fn suggest_try_special(su: &mut SugInfo, dicts: &Dictionaries) {
    let fbadword = until_nul(&su.su_fbadword);
    let len = fbadword
        .iter()
        .position(|&b| b == b' ' || b == b'\t')
        .unwrap_or(fbadword.len());
    let second = &fbadword[len..];
    let second = &second[second
        .iter()
        .take_while(|&&b| b == b' ' || b == b'\t')
        .count()..];
    if second != &fbadword[..len] {
        return;
    }

    // Take the bad word's case with it, so that "The the" -> "The".
    let mut word = [0u8; MAXWLEN];
    dicts
        .table
        .make_case_word(&fbadword[..len], &mut word, su.su_badflags);

    // Score it as one deletion, with a sound-a-like score of zero.
    let (badlen, lang) = (su.su_badlen, su.su_sallang);
    let score = 3 * SCORE_REP / 4;
    add_suggestion(
        su,
        dicts,
        List::Main,
        &word,
        badlen,
        score,
        0,
        true,
        lang,
        false,
    );
}

/// Find suggestions by adding, removing and swapping letters, in every
/// language the window has loaded.
fn suggest_try_change(su: &mut SugInfo, dicts: &Dictionaries, host: &dyn Host) {
    // The walk rewrites the case-folded bad word in place (for `REP`
    // items especially), so it gets a copy. What follows the bad word
    // is appended: changing characters after it may help.
    let mut fword = [0u8; MAXWLEN];
    let folded = until_nul(&su.su_fbadword);
    let n = folded.len();
    fword[..n].copy_from_slice(folded);
    let tail = su.bad_from(as_index(su.su_badlen));
    let _ = su.chars(dicts).casefold(tail, tail.len(), &mut fword[n..]);

    // Keep the result no longer than the original text.
    let n = su.su_bad.len();
    if n < MAXWLEN {
        fword[n] = 0;
    }

    for lp in su.su_context.langs.clone() {
        // A spell file that failed to reload is still in the list, but
        // everything in it has been cleared.
        if dicts
            .get(lp.slang)
            .is_some_and(|lang| !lang.sl_fold_tree.is_empty())
        {
            suggest_trie_walk(su, lp, dicts, host, &mut fword, false);
        }
    }
}
