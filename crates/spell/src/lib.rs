//! Vim's spell checking: which words a language has, whether a text's are
//! among them, and what a misspelled one may have been meant to be.
//!
//! A [`SpellLang`] is what one `.spl` file holds. [`Dictionaries`] holds the
//! loaded ones, and a [`SpellContext`] names those a text is checked against:
//!
//! * [`Dictionaries::check`] -- what the word a text starts with is worth;
//! * [`suggest::Search`] -- the search for words a bad one may stand for;
//! * [`file::SpellBuilder`] -- making a `.spl` and its `.sug` from word lists
//!   and Hunspell's `.aff`/`.dic` pairs, which [`file::Spl`] reads back.
//!
//! Nothing here is global, and nothing says or asks anything but through the
//! [`host::Host`] it is handed. What is wrong with a file is an error that
//! displays itself as the message for it.
//!
//! Inside, in dependency order: [`chartab`] (which characters are letters,
//! and their case), [`soundfold`] (how a word sounds), [`wordtree`] (the
//! words), [`lookup`] (walking the tree, the innermost loop) and [`verdict`].

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int};

use flags::flag_set;

mod chartab;
mod context;
mod dictionaries;
pub mod dump;
pub mod file;
pub mod host;
mod lookup;
mod pattern;
mod slang;
mod soundfold;
pub mod suggest;
mod text;
mod verdict;
mod word_numbers;
mod wordtree;

pub use chartab::{CharTable, Chars};
pub(crate) use chartab::{byte_in_str, nofold_len};
pub use context::{SpellContext, WordChars};
pub use dictionaries::Dictionaries;
pub(crate) use lookup::{
    can_compound, compound_flag, match_checkcompoundpattern, match_compoundrule, valid_word_prefix,
};
use slang::count_syllables;
pub(crate) use slang::init_syl_tab;
pub(crate) use slang::{WordCounts, WordHasher};
pub(crate) use text::c_text;
pub(crate) use verdict::spell_valid_case;
pub use verdict::{Checked, Verdict};
pub(crate) use word_numbers::WordNumbers;
pub(crate) use wordtree::{Tree, WordTree};

/// A step that could not go on. The host has been told why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Failed;

/// The longest word, in bytes, that any of this can handle. Every word
/// buffer in the subsystem is this size.
pub const MAXWLEN: usize = 254;
/// [`MAXWLEN`] as the C `int` the spell file's limits are counted in.
pub(crate) const MAXWLEN_INT: c_int = 254;
const _: () = assert!(MAXWLEN_INT.cast_unsigned() as usize == MAXWLEN);

flag_set! {
    /// Flags stored with a word in the tree, in the low bits of its
    /// `fold_indices` entry. The region mask sits at bit 16 and the affix ID at
    /// bit 24, which is why the two prefix flags are so far up.
    pub struct WordFlags;

    /// The word is limited to the regions in bits 16 and up.
    const REGION = 0x1;
    /// The word starts with a capital.
    const ONECAP = 0x2;
    /// The word is all capitals.
    const ALLCAP = 0x4;
    /// The word is real but unusual.
    const RARE = 0x8;
    /// The word is explicitly wrong.
    const BANNED = 0x10;
    /// An affix may be applied to this word.
    const AFX = 0x20;
    /// A mix of upper and lower case: "macaRONI". **The same bit as
    /// [`Self::AFX`]**, and upstream means it: this one appears only in
    /// `Search::bad_flags`, which never holds a tree flag, and that one
    /// only in the tree.
    const MIXCAP = 0x20;
    /// Do not accept the word spelled in all capitals.
    const FIXCAP = 0x40;
    /// Capitalisation cannot be described by a flag; the word is in the
    /// keep-case tree as written.
    const KEEPCAP = 0x80;
    /// An affix was applied to reach this word.
    const HAS_AFF = 0x100;
    /// The word is only valid inside a compound.
    const NEEDCOMP = 0x200;
    /// The word is never offered as a suggestion.
    const NOSUGGEST = 0x400;
    /// COMPOUNDROOT: the word counts as a root, not a part.
    const COMPROOT = 0x800;
    /// No compounding before this word.
    const NOCOMPBEF = 0x1000;
    /// No compounding after this word.
    const NOCOMPAFT = 0x2000;
    /// A prefix that makes the word rare.
    const RAREPFX = 0x1000000;
    /// A prefix that does not combine with a suffix.
    const PFX_NC = 0x2000000;

    /// Every capitalisation flag, for masking them off together. A word's
    /// case is *one* of these, or none, so this is a sub-field rather than a
    /// set of independent bits.
    const CAPMASK = Self::ONECAP.bits()
        | Self::ALLCAP.bits()
        | Self::FIXCAP.bits()
        | Self::KEEPCAP.bits();
}

/// A word with no region restriction, and the "no such region" answer.
pub const REGION_ALL: c_int = 255;
/// The saturation point of a `COMMON` word count.
pub const MAXWORDCOUNT: u16 = 65535;

/// How badly, or not, a word is spelled. Lower is worse, so that a lookup
/// can keep the best answer by comparison.
pub type SpellResult = c_int;
/// Explicitly wrong.
pub const SP_BANNED: SpellResult = -1;
/// Real but unusual.
pub const SP_RARE: SpellResult = 0;
/// Fine.
pub const SP_OK: SpellResult = 1;
/// Real, but not in the regions in use.
pub const SP_LOCAL: SpellResult = 2;
/// Not a word.
pub const SP_BAD: SpellResult = 3;

/// Which tree [`lookup::find_word`] should walk, and where in the word to
/// start.
pub type FindMode = c_int;
/// The case-folded tree, from the start of the word.
pub const FIND_FOLDWORD: FindMode = 0;
/// The keep-case tree, from the start of the word.
pub const FIND_KEEPWORD: FindMode = 1;
/// The case-folded tree, after a prefix that already matched.
pub const FIND_PREFIX: FindMode = 2;
/// The case-folded tree, after the compound parts found so far.
pub const FIND_COMPOUND: FindMode = 3;
/// The keep-case tree, after the compound parts found so far.
pub const FIND_KEEPCOMPOUND: FindMode = 4;

/// What kind of character a camel-case split looks at.
pub type CharType = c_int;
pub const CHAR_OTHER: CharType = 0;
pub const CHAR_UPPER: CharType = 1;
pub const CHAR_DIGIT: CharType = 2;

/// The longest `SYLLABLE` item.
pub const SY_MAXLEN: c_int = 30;
/// A "a word could end here" node [`find_word`](lookup::find_word) passed
/// on its way down the tree: one past the node's index, and how far into
/// the word it sat.
#[derive(Debug)]
pub(crate) struct WordEnd {
    pub len: usize,
    pub node: usize,
}

/// State threaded through one word's lookup, so that the tree walk and the
/// compound recursion can pass it around in one piece rather than a dozen
/// arguments.
///
/// Positions in the word are offsets into [`Match::word`], the text from
/// the word's first character to the end of its string.
#[derive(Debug)]
pub(crate) struct Match<'a> {
    /// The language table the window's entries name.
    pub langs: &'a Dictionaries,
    /// The window's languages.
    pub langp: &'a [LangEntry],
    /// The entry being tried,
    pub lp: LangEntry,
    /// and its language, when its slot holds one.
    pub slang: Option<&'a SpellLang>,
    /// The word as written, from its first character on.
    pub word: &'a [u8],
    /// One past the last character accepted so far.
    pub end: usize,
    /// How far the case folding into `fword` has reached.
    pub fend: usize,
    /// The word length `capflags` was computed for.
    pub cend: Option<usize>,
    /// The case-folded word.
    pub fword: [u8; MAXWLEN + 1],
    pub fwordlen: usize,
    /// Where in the language's prefix tree the candidate prefixes start,
    pub prefarridx: usize,
    /// and how many there are.
    pub prefcnt: usize,
    /// The prefix's length, folded and as written.
    pub prefixlen: usize,
    pub cprefixlen: usize,
    /// Where the next compound part begins.
    pub compoff: usize,
    /// The flag of each compound part used so far.
    pub compflags: [u8; MAXWLEN],
    pub complen: usize,
    /// How many of those parts were COMPOUNDROOT.
    pub compextra: usize,
    /// The best result so far, and the capitalisation it assumed.
    pub result: SpellResult,
    pub capflags: WordFlags,
    /// The characters words are made of.
    pub chars: Chars<'a>,
    /// A tree nested deeper than any word; see
    /// [`Checked::damaged`](super::Checked::damaged).
    pub damaged: bool,
    /// For NOBREAK: the best result reached *without* a good word
    /// following, kept as a fall-back.
    pub result2: SpellResult,
    pub end2: usize,
    /// The endings stack every [`find_word`](lookup::find_word) call of
    /// this lookup shares, nested calls above their callers': a scratch
    /// [`Dictionaries`] lends out, so no call zeroes a `MAXWLEN` array.
    pub ends: &'a mut Vec<WordEnd>,
}

impl<'a> Match<'a> {
    /// The state for checking `word` in `context`, whose languages are in
    /// `langs`, with the walk at the word's first character and nothing
    /// accepted yet. The language being tried is set per language.
    pub(crate) fn new(
        word: &'a [u8],
        context: &'a SpellContext,
        langs: &'a Dictionaries,
        ends: &'a mut Vec<WordEnd>,
    ) -> Self {
        Match {
            langs,
            langp: &context.langs,
            lp: LangEntry {
                slang: LangId(u32::MAX),
                sallang: None,
                replang: None,
                region: 0,
            },
            slang: None,
            word,
            end: 0,
            fend: 0,
            cend: None,
            fword: [0; MAXWLEN + 1],
            fwordlen: 0,
            prefarridx: 0,
            prefcnt: 0,
            prefixlen: 0,
            cprefixlen: 0,
            compoff: 0,
            compflags: [0; MAXWLEN],
            complen: 0,
            compextra: 0,
            result: 0,
            capflags: WordFlags::NONE,
            chars: langs.chars(&context.words),
            damaged: false,
            result2: 0,
            end2: 0,
            ends,
        }
    }
}

/// One `SYLLABLE` item: a short sequence of characters counting as one
/// syllable.
#[derive(Debug)]
pub struct SylItem {
    pub chars: Box<[u8]>,
}

pub const E_FORMAT: &CStr = c"E759: Format error in spell file";

/// One `REP`/`REPSAL` item: text to look for, and what to put in its
/// place. Both ends of the format hold it — the loaded language's tables
/// and `:mkspell`'s, whose copies the writer sorts.
#[derive(Debug)]
pub struct RepItem {
    pub from: Box<[u8]>,
    pub to: Box<[u8]>,
}
pub type SpellIdx = c_int;

/// A loaded language's slot in the language table. The slot, not the
/// language's address, is its identity: reloading a spell file refills the
/// slot in place, so every window that names it keeps naming it.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct LangId(pub(crate) u32);

/// One entry of a window's `'spelllang'`: a language, the region mask
/// chosen for it, and where its sound folding and REP items come from.
#[derive(Copy, Clone, Debug)]
pub struct LangEntry {
    pub slang: LangId,
    /// The language to sound-fold with: this one, or a similarly named one
    /// that has a table when this has none.
    pub sallang: Option<LangId>,
    /// The language whose REP items to use, chosen the same way.
    pub replang: Option<LangId>,
    pub region: c_int,
}
pub type SalFirst = c_int;
/// One `SAL` sound-folding rule.
///
/// Only the wide forms are kept: the narrow `lead`/`one_of`/`to`
/// the file stores existed to be widened, and nothing but the reader ever
/// looked at them. `rules` stays narrow because it is a run of ASCII
/// flag characters.
#[derive(Debug)]
pub struct SalItem {
    /// The characters this rule matches, terminated by a `NUL`.
    pub lead: Box<[c_int]>,
    /// How many of them there are.
    pub lead_len: usize,
    /// The optional `(abc)` set: any one of these may follow the lead.
    pub one_of: Option<Box<[c_int]>>,
    /// The flag characters after the lead, terminated by a `NUL`.
    pub rules: Box<[u8]>,
    /// What the match is replaced by.
    pub to: Option<Box<[c_int]>>,
}
#[derive(Debug)]
pub struct SpellLang {
    /// The language name, as `'spelllang'` names it; empty for a file
    /// loaded without one.
    pub(crate) name: Vec<u8>,
    /// The `.spl` file it was read from.
    pub(crate) path: std::path::PathBuf,
    pub(crate) addition: bool,
    /// Case-folded words.
    pub(crate) fold_tree: WordTree,
    /// Words whose capitalisation no flag can describe.
    pub(crate) keep_tree: WordTree,
    /// Postponed prefixes.
    pub(crate) prefix_tree: WordTree,
    /// `SN_INFO`'s text, when the file has one.
    pub(crate) info: Option<Vec<u8>>,
    /// Two letters per region, NUL terminated.
    pub(crate) regions: [u8; 17],
    /// `MIDWORD`'s characters.
    pub(crate) midword: Vec<u8>,
    /// `COMMON` word counts.
    pub(crate) word_counts: WordCounts,
    pub(crate) compound_max: c_int,
    pub(crate) compound_min_len: c_int,
    pub(crate) compound_syllable_max: c_int,
    pub(crate) compound_options: c_int,
    /// `CHECKCOMPOUNDPATTERN`'s pairs, in order.
    pub(crate) compound_patterns: Vec<Box<[u8]>>,
    /// COMPOUNDRULE compiled.
    pub(crate) compound_regex: Option<regexp::Regex>,
    /// The COMPOUNDRULE flags in order, while they form a plain sequence
    /// (no `?`, `+` or `*`).
    pub(crate) compound_rules: Option<Vec<u8>>,
    /// The compound flags that may start a compound.
    pub(crate) compound_start_flags: Vec<u8>,
    /// Every compound flag.
    pub(crate) compound_flags: Vec<u8>,
    pub(crate) no_break: bool,
    /// `SYLLABLE`'s single syllable characters, when there is the item.
    pub(crate) syllable: Option<Vec<u8>>,
    pub(crate) syllable_items: Vec<SylItem>,
    pub(crate) prefix_count: c_int,
    /// The prefix conditions compiled, `prefix_count` of them.
    pub(crate) prefix_conditions: Vec<Option<regexp::Regex>>,
    pub(crate) rep: Vec<RepItem>,
    pub(crate) rep_first: [c_int; 256],
    /// The `SAL` rules, grouped by the low byte of their first character.
    pub(crate) sal: Vec<SalItem>,
    /// `SOFOFROM`/`SOFOTO`'s table for characters at or above 256: one
    /// list of `from, to` pairs per low byte, each ending in a zero. 256
    /// entries while the scheme is in force, none otherwise.
    pub(crate) sofo_map: Vec<Box<[c_int]>>,
    /// For `SAL`, the first rule for each low byte, or -1. For `SOFO`, the
    /// direct mapping of every character below 256.
    pub(crate) sal_first: [SalFirst; 256],
    pub(crate) followup: bool,
    pub(crate) collapse: bool,
    pub(crate) remove_accents: bool,
    pub(crate) sofo: bool,
    pub(crate) repsal: Vec<RepItem>,
    pub(crate) repsal_first: [c_int; 256],
    pub(crate) no_split_suggestions: bool,
    pub(crate) no_compound_suggestions: bool,
    pub(crate) sug_time: i64,
    /// Sound-folded forms, from the `.sug` file.
    pub(crate) sound_tree: WordTree,
    /// The `.sug` file's word numbers, a list per sound-folded word end.
    pub(crate) word_numbers: Option<WordNumbers>,
    pub(crate) sug_loaded: bool,
    pub(crate) has_map: bool,
    /// `MAP` groups above 255: each character to its group's head.
    pub(crate) map_wide: std::collections::HashMap<c_int, c_int>,
    pub(crate) map_narrow: [c_int; 256],
}

impl SpellLang {
    /// The name it was loaded under, empty for none.
    pub fn name(&self) -> &[u8] {
        &self.name
    }

    /// The `.spl` file it was read from.
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Whether the file adds words to a language rather than being one.
    pub fn is_addition(&self) -> bool {
        self.addition
    }

    /// Whether there are no words in it: its file could not be read again.
    pub fn is_empty(&self) -> bool {
        self.fold_tree.is_empty()
    }

    /// What its file says of itself: `NAME`, `VERSION` and such lines.
    pub fn info(&self) -> Option<&[u8]> {
        self.info.as_deref()
    }

    /// The characters that are part of a word only inside one.
    pub fn midword(&self) -> &[u8] {
        &self.midword
    }

    /// Whether words follow each other without a break.
    pub fn no_break(&self) -> bool {
        self.no_break
    }

    pub fn set_no_break(&mut self, no_break: bool) {
        self.no_break = no_break;
    }

    /// Whether its file tells regions apart.
    pub fn has_regions(&self) -> bool {
        self.regions[0] != 0
    }

    /// The bit that stands for the region `name` starts with in the mask of a
    /// [`LangEntry`].
    pub fn region_mask(&self, name: &[u8]) -> Option<c_int> {
        let wanted = name.first_chunk::<2>()?;
        let regions = text::until_nul(&self.regions).as_chunks::<2>().0;
        let at = regions.iter().position(|region| region == wanted)?;
        Some(1 << at)
    }

    /// Whether this language can sound-fold at all, under either scheme.
    pub fn has_soundfold(&self) -> bool {
        if self.sofo {
            !self.sofo_map.is_empty()
        } else {
            !self.sal.is_empty()
        }
    }
}
