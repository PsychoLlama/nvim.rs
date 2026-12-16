//! The lifetime of one loaded language.
//!
//! A [`SpellLang`] is everything a single `.spl` file turned into: three word
//! trees, the affix and compound rules, the sound-folding tables, the REP
//! list, and — once a `.sug` file has been read — a fourth tree of
//! sound-folded forms. They are listed in a
//! [`Dictionaries`](super::Dictionaries), and shared by every window whose `'spelllang'` names them.
//!
//! Two things happen to one here: it is made, empty ([`SpellLang::new`]), and
//! emptied so that its file can be read again ([`SpellLang::clear`]). The
//! reader in [`file`](crate::file) fills it in between.
//!
//! Two per-language tables that nothing else owns also live here: the
//! `COMMON` word counts ([`SpellLang::count_word`]), used to prefer suggestions
//! that are ordinary words, and the syllable table
//! ([`init_syl_tab`]/[`count_syllables`]) that `COMPOUNDSYLMAX` is measured
//! against.

#![forbid(unsafe_code)]

use core::ffi::c_int;
use std::collections::HashMap;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use super::{MAXWLEN, MAXWLEN_INT, MAXWORDCOUNT, SY_MAXLEN, SylItem, WordTree};
use crate::SpellLang;
use crate::text::{c_cluster_len, char_at, find_char};

/// The hash the `COMMON` table keys words with: upstream's `hash_hash`
/// (`h = h * 101 + byte`), spread over the word by a multiplicative mix so
/// that short words do not all land in the table's low buckets. The table
/// is asked once per word checked while counting, where SipHash cost as
/// much as the rest of the count.
#[derive(Default, Debug)]
pub(crate) struct WordHasher(u64);

impl core::hash::Hasher for WordHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = self.0.wrapping_mul(101).wrapping_add(u64::from(b));
        }
    }

    fn write_usize(&mut self, n: usize) {
        // The length a slice's hash starts with: taken whole, not a byte
        // at a time.
        self.0 = n as u64;
    }

    fn finish(&self) -> u64 {
        self.0.wrapping_mul(0x9e37_79b9_7f4a_7c15)
    }
}

/// `COMMON` word counts, by word.
pub(crate) type WordCounts = HashMap<Box<[u8]>, u16, core::hash::BuildHasherDefault<WordHasher>>;

impl SpellLang {
    /// An empty language named `name` (which may be empty), read from
    /// `fname`. The caller fills it from the file and lists it with
    /// [`Dictionaries::insert`](super::Dictionaries::insert).
    pub fn new(name: &[u8], fname: &Path) -> Box<SpellLang> {
        let file = fname.file_name().unwrap_or_default().as_bytes();
        Box::new(SpellLang {
            name: name.to_vec(),
            path: fname.to_owned(),
            addition: file.windows(5).any(|part| part == b".add."),
            fold_tree: WordTree::default(),
            keep_tree: WordTree::default(),
            prefix_tree: WordTree::default(),
            info: None,
            regions: [0; 17],
            midword: Vec::new(),
            word_counts: WordCounts::default(),
            compound_max: MAXWLEN_INT,
            compound_min_len: 0,
            compound_syllable_max: MAXWLEN_INT,
            compound_options: 0,
            compound_patterns: Vec::new(),
            compound_regex: None,
            compound_rules: None,
            compound_start_flags: Vec::new(),
            compound_flags: Vec::new(),
            no_break: false,
            syllable: None,
            syllable_items: Vec::new(),
            prefix_count: 0,
            prefix_conditions: Vec::new(),
            rep: Vec::new(),
            rep_first: [0; 256],
            sal: Vec::new(),
            sofo_map: Vec::new(),
            sal_first: [0; 256],
            followup: false,
            collapse: false,
            remove_accents: false,
            sofo: false,
            repsal: Vec::new(),
            repsal_first: [0; 256],
            no_split_suggestions: false,
            no_compound_suggestions: false,
            sug_time: 0,
            sound_tree: WordTree::default(),
            word_numbers: None,
            sug_loaded: false,
            has_map: false,
            map_wide: HashMap::new(),
            map_narrow: [0; 256],
        })
    }

    /// Empty a language so its file can be read again, leaving its name and
    /// file name intact.
    pub fn clear(&mut self) {
        self.fold_tree = WordTree::default();
        self.keep_tree = WordTree::default();
        self.prefix_tree = WordTree::default();

        self.rep = Vec::new();
        self.repsal = Vec::new();

        self.sal = Vec::new();
        self.sofo_map = Vec::new();

        self.prefix_conditions = Vec::new();
        self.prefix_count = 0;
        self.info = None;
        self.midword = Vec::new();

        self.compound_regex = None;
        self.compound_rules = None;
        self.compound_start_flags = Vec::new();
        self.compound_flags = Vec::new();

        self.syllable = None;
        self.syllable_items = Vec::new();

        self.compound_patterns = Vec::new();

        self.word_counts = WordCounts::default();
        self.map_wide = HashMap::new();

        self.clear_sug();

        self.compound_max = MAXWLEN_INT;
        self.compound_min_len = 0;
        self.compound_syllable_max = MAXWLEN_INT;
        self.regions[0] = 0;
    }

    /// Drop what the `.sug` file contributed, so it can be read again.
    pub(crate) fn clear_sug(&mut self) {
        self.sound_tree = WordTree::default();
        self.word_numbers = None;
        self.sug_loaded = false;
        self.sug_time = 0;
    }

    /// Note that `word` is a `COMMON` word of the language, or bump its count if it is
    /// already known.
    ///
    /// `count` is 1 to count one use and 10 to seed a word the `.spl` file
    /// declared common. The count saturates rather than wrapping. A word of
    /// [`MAXWLEN`] bytes or more is not counted.
    pub fn count_word(&mut self, word: &[u8], count: u8) {
        if word.len() >= MAXWLEN {
            return;
        }
        let count = u16::from(count);
        if let Some(total) = self.word_counts.get_mut(word) {
            // The C adds and then checks for the wrap, which is a saturate
            // spelled the long way round.
            *total = total.checked_add(count).unwrap_or(MAXWORDCOUNT);
        } else {
            self.word_counts.insert(word.into(), count);
        }
    }
}

/// Split `SYLLABLE`'s value at its slashes: the part before the first
/// becomes `syllable`, the set of single syllable characters, and each
/// part after it becomes an entry in `syllable_items`.
///
/// Refuses an entry longer than [`SY_MAXLEN`], having kept the syllable
/// characters.
pub(crate) fn init_syl_tab(slang: &mut SpellLang, value: &[u8]) -> Result<(), SyllableTooLong> {
    let mut parts = value.split(|&b| b == b'/');
    slang.syllable = Some(parts.next().unwrap_or_default().to_vec());
    let mut items: Vec<SylItem> = Vec::new();
    for item in parts {
        if item.is_empty() {
            // A trailing slash, or an empty item, which no word matches.
            continue;
        }
        if item.len() >= SY_MAXLEN as usize {
            return Err(SyllableTooLong);
        }
        items.push(SylItem { chars: item.into() });
    }
    slang.syllable_items = items;
    Ok(())
}

/// A `SYLLABLE` entry longer than [`SY_MAXLEN`]: upstream's
/// `SP_FORMERROR`, which the reader abandons the file over without a word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SyllableTooLong;

/// How many syllables `word` has, by the language's syllable definition.
///
/// A space resets the count, so what is returned is the count after the
/// last space. Zero means the language defines no syllables. `word` ends
/// at its end or at a NUL.
pub(super) fn count_syllables(slang: &SpellLang, word: &[u8]) -> c_int {
    let Some(syllable) = &slang.syllable else {
        return 0;
    };

    let mut cnt = 0;
    let mut skip = false;
    let mut p = 0;
    while p < word.len() && word[p] != 0 {
        if word[p] == b' ' {
            cnt = 0;
            p += 1;
            continue;
        }

        // The longest matching syllable item wins.
        let rest = &word[p..];
        let mut len = 0;
        for syl in &slang.syllable_items {
            if syl.chars.len() > len && rest.starts_with(&syl.chars) {
                len = syl.chars.len();
            }
        }

        if len != 0 {
            cnt += 1;
            skip = false;
        } else {
            // No item matched; a bare syllable character still counts,
            // but only the first of a run.
            let c = char_at(rest);
            len = c_cluster_len(rest).max(1);
            if find_char(syllable, c).is_none() {
                skip = false;
            } else if !skip {
                cnt += 1;
                skip = true;
            }
        }
        p += len;
    }
    cnt
}
