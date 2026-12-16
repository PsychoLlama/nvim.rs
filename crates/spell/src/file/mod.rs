//! The spell file formats: reading a `.spl` and its `.sug`, and making them
//! from word lists and Hunspell's `.aff`/`.dic` pairs.
//!
//! * [`spl`], [`read`], [`sections`] -- reading what [`write`] writes.
//! * [`aff`], [`affix`], [`flags`], [`tables`], [`dic`], [`wordfile`] --
//!   reading the sources.
//! * [`wordtree`] -- the words of a file being made.
//! * [`write`], [`sugfile`] -- writing the two files.
//!
//! [`SpellBuilder`] is the way in to making one, [`Spl`] to reading it back.

#![forbid(unsafe_code)]
// The constants here keep upstream's spelling; upper-casing them is a per-module rewrite.

use core::ffi::{c_int, c_uint};
use std::borrow::Cow;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::host::{BuildHost, Decoder, UnknownEncoding, say_warning};
use crate::text::len_as_int;
use crate::{CharTable, Chars, Failed, MAXWLEN, RepItem, WordChars, WordNumbers};
use i18n::{gettext, tr};
use logmsg::arg::{BytesDisplay, msg_bytes, msg_cstr};
use regexp::Regex;

mod aff;
mod affix;
mod dic;
mod flags;
mod keyed;
mod read;
mod sections;
mod spl;
mod sugfile;
mod tables;
#[cfg(test)]
mod tests;
mod wordfile;
mod wordtree;
mod write;

use keyed::{Keyed, KeyedTable};
pub use read::{SpellLoadError, SugError};
pub use spl::Spl;
pub use wordtree::{CompressionLimits, is_valid_word};
use wordtree::{NodeId, SpellArena, WordNode, wordtree_alloc, wordtree_compress};

pub(crate) const MAXREGIONS: c_uint = 8;
pub(crate) const WFP_COMPFORBID: c_uint = 16;
pub(crate) const WFP_COMPPERMIT: c_uint = 8;
pub(crate) const WFP_UP: c_uint = 4;
pub(crate) const WFP_NC: c_uint = 2;
pub(crate) const COMP_CHECKTRIPLE: c_uint = 8;
pub(crate) const COMP_CHECKCASE: c_uint = 4;
pub(crate) const COMP_CHECKREP: c_uint = 2;
pub(crate) const COMP_CHECKDUP: c_uint = 1;
pub(crate) const BY_FLAGS2: c_uint = 3;
pub(crate) const BY_FLAGS: c_uint = 2;
pub(crate) const BY_INDEX: c_uint = 1;
pub(crate) const BY_NOFLAGS: c_uint = 0;
pub(crate) const BY_SPECIAL: c_uint = 3;
pub(crate) const SN_SYLLABLE: c_uint = 9;
pub(crate) const SN_NOBREAK: c_uint = 10;
pub(crate) const SN_COMPOUND: c_uint = 8;
pub(crate) const SN_NOCOMPOUNDSUGS: c_uint = 16;
pub(crate) const SN_NOSPLITSUGS: c_uint = 14;
pub(crate) const SN_SUGFILE: c_uint = 11;
pub(crate) const SN_WORDS: c_uint = 13;
pub(crate) const SN_MAP: c_uint = 7;
pub(crate) const SN_SOFO: c_uint = 6;
pub(crate) const SAL_REM_ACCENTS: c_uint = 4;
pub(crate) const SAL_COLLAPSE: c_uint = 2;
pub(crate) const SAL_F0LLOWUP: c_uint = 1;
pub(crate) const SN_SAL: c_uint = 5;
pub(crate) const SN_REPSAL: c_uint = 12;
pub(crate) const SN_REP: c_uint = 4;
pub(crate) const SN_PREFCOND: c_uint = 3;
pub(crate) const SN_MIDWORD: c_uint = 2;
pub(crate) const CF_UPPER: c_uint = 2;
pub(crate) const CF_WORD: c_uint = 1;
/// [`CF_WORD`] and [`CF_UPPER`] as the byte the `CHARFLAGS` section holds.
pub(super) const CF_WORD_BIT: u8 = CF_WORD.to_le_bytes()[0];
pub(super) const CF_UPPER_BIT: u8 = CF_UPPER.to_le_bytes()[0];

/// The low byte of `c`: what C keeps when it stores an `int` in a `char`,
/// which is what every byte the spell file holds was.
pub(super) fn low_byte(c: c_int) -> u8 {
    c.to_le_bytes()[0]
}

/// The low sixteen bits of `c`, as C's store of an `int` in a `short`.
pub(super) fn low16(c: c_int) -> u16 {
    let [low, high, ..] = c.to_le_bytes();
    u16::from_le_bytes([low, high])
}

/// A length as the one byte the file gives it, cut as C's was.
pub(super) fn len_byte(len: usize) -> u8 {
    len.to_le_bytes()[0]
}
pub(crate) const SN_CHARFLAGS: c_uint = 1;
pub(crate) const SN_REGION: c_uint = 0;
pub(crate) const SN_INFO: c_uint = 15;
pub(crate) const SN_END: c_uint = 255;
/// A spell file under construction: what `:mkspell` has read so far.
///
/// Parse-time only. The trees live in [`nodes`](Self::nodes) and are
/// reached through the three roots; every string is owned.
#[derive(Debug)]
pub struct SpellBuilder<'h> {
    /// Who is told how it goes.
    host: &'h dyn BuildHost,
    /// When to compress the trees while they grow.
    limits: CompressionLimits,
    fold_root: Option<NodeId>,
    fold_word_count: c_int,
    keep_root: Option<NodeId>,
    keep_word_count: c_int,
    prefix_root: Option<NodeId>,
    sug_tree: c_int,
    /// The nodes of every tree; see `wordtree`.
    nodes: Vec<WordNode>,
    arena: SpellArena,
    compress_count: c_int,
    first_free: Option<NodeId>,
    free_count: c_int,
    /// The `.sug` tree's runs of word ends: by head, the word end last
    /// filed; see `wordtree`.
    end_hints: wordtree::EndHints,
    /// Per depth: the head of the chain the last word walked there, and the
    /// node it stopped at; see `wordtree`.
    path_hints: [Option<(NodeId, NodeId)>; MAXWLEN],
    /// The word characters of the window `:mkspell` was given in, which is
    /// what cases and sounds are worked out with.
    words: WordChars,
    /// The character table the files are read and written with.
    table: CharTable,
    word_numbers: Option<WordNumbers>,
    ascii: bool,
    addition: bool,
    clear_chartab: bool,
    region: c_int,
    /// What turns the file being read into UTF-8; `None` when it is.
    decoder: Option<Box<dyn Decoder>>,
    memory_used: c_int,
    message_count: c_int,
    /// The `NAME`/`VERSION`/... lines `:spellinfo` shows.
    info: Option<Vec<u8>>,
    region_count: c_int,
    region_names: [u8; 17],
    /// `REP` pairs, sorted by the writer.
    rep: Vec<RepItem>,
    /// `REPSAL` pairs, likewise.
    repsal: Vec<RepItem>,
    /// `SAL` rules, which keep the order the affix file gave.
    sal: Vec<RepItem>,
    sofo_from: Option<Vec<u8>>,
    sofo_to: Option<Vec<u8>>,
    no_sug_file: bool,
    no_split_suggestions: bool,
    no_compound_suggestions: bool,
    followup: bool,
    collapse: bool,
    /// The `COMMON` words, written in the table's slot order.
    common_words: KeyedTable<Box<[u8]>>,
    sug_time: i64,
    remove_accents: bool,
    /// `MAP` groups, `/`-separated, as the section's payload.
    map: Vec<u8>,
    midword: Option<Vec<u8>>,
    compound_max: c_int,
    compound_min_len: c_int,
    compound_syllable_max: c_int,
    compound_options: c_int,
    /// `CHECKCOMPOUNDPATTERN`'s strings, in pairs.
    compound_patterns: Vec<Box<[u8]>>,
    /// The compound pattern, in compound ids.
    compound_flags: Option<Vec<u8>>,
    no_break: bool,
    syllable: Option<Vec<u8>>,
    /// One condition per postponed-prefix id; `None` where an id has
    /// none, which the writer emits as a zero length and no payload.
    prefix_conditions: Vec<Option<Box<[u8]>>>,
    next_prefix_id: c_int,
    next_compound_id: c_int,
}
/// What one `.aff` file declared.
///
/// Parse-time only: `:mkspell` reads the affix and dictionary files into
/// this and the word trees, and [`write::write_vim_spell`] then emits the
/// `.spl` a field at a time.
#[derive(Debug)]
pub(crate) struct AffFile {
    /// There was a `SET` line.
    has_encoding: bool,
    flag_type: c_int,
    rare: c_uint,
    keep_case: c_uint,
    bad: c_uint,
    need_affix: c_uint,
    circumfix: c_uint,
    need_compound: c_uint,
    compound_root: c_uint,
    compound_forbid: c_uint,
    compound_permit: c_uint,
    no_suggest: c_uint,
    postpones_prefixes: c_int,
    ignore_extra: bool,
    prefixes: KeyedTable<AffHeader>,
    suffixes: KeyedTable<AffHeader>,
    compounds: KeyedTable<CompItem>,
}

impl AffFile {
    fn new() -> Self {
        AffFile {
            has_encoding: false,
            flag_type: AFT_CHAR,
            rare: 0,
            keep_case: 0,
            bad: 0,
            need_affix: 0,
            circumfix: 0,
            need_compound: 0,
            compound_root: 0,
            compound_forbid: 0,
            compound_permit: 0,
            no_suggest: 0,
            postpones_prefixes: 0,
            ignore_extra: false,
            prefixes: KeyedTable::new(),
            suffixes: KeyedTable::new(),
            compounds: KeyedTable::new(),
        }
    }

    /// The prefix or the suffix table.
    fn affixes(&self, kind: AffixKind) -> &KeyedTable<AffHeader> {
        match kind {
            AffixKind::Prefix => &self.prefixes,
            AffixKind::Suffix => &self.suffixes,
        }
    }

    fn affixes_mut(&mut self, kind: AffixKind) -> &mut KeyedTable<AffHeader> {
        match kind {
            AffixKind::Prefix => &mut self.prefixes,
            AffixKind::Suffix => &mut self.suffixes,
        }
    }
}

/// Which of an affix file's two affix tables.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum AffixKind {
    Prefix,
    Suffix,
}

/// One `PFX`/`SFX` line: what to chop, what to add, and when. Each string
/// is the item without its terminator; `None` is upstream's null (`0`).
#[derive(Debug)]
pub(crate) struct AffEntry {
    chop: Option<Vec<u8>>,
    add: Option<Vec<u8>>,
    /// The flags the added form carries, after its `/`.
    own_flags: Option<Vec<u8>>,
    condition: Option<Vec<u8>>,
    /// `condition` compiled.
    regex: Option<Regex>,
    compound_forbid: bool,
    compound_permit: bool,
}

/// All the `PFX`/`SFX` blocks that share one affix name.
#[derive(Debug)]
pub(crate) struct AffHeader {
    key: Vec<u8>,
    flag: c_uint,
    new_id: c_int,
    combine: c_int,
    follows: c_int,
    /// The entries, oldest first; upstream's list ran newest first, so a
    /// walk is `entries.iter().rev()`.
    entries: Vec<AffEntry>,
}

impl Keyed for AffHeader {
    fn key(&self) -> &[u8] {
        &self.key
    }
}

/// One `COMPOUNDFLAG` value and the internal id standing in for it.
#[derive(Debug)]
pub(crate) struct CompItem {
    key: Vec<u8>,
    new_id: c_int,
}

impl Keyed for CompItem {
    fn key(&self) -> &[u8] {
        &self.key
    }
}
pub const SPL_FNAME_ADD: &::core::ffi::CStr = c".add.";
pub const SPL_FNAME_ASCII: &::core::ffi::CStr = c".ascii.";
pub(crate) const VIMSUGMAGIC: &::core::ffi::CStr = c"VIMsug";
pub(crate) const VIMSUGMAGICL: c_int = 6 as c_int;
pub(crate) const VIMSUGVERSION: c_int = 1 as c_int;
pub(crate) const ZERO_FLAG: c_int = 65009 as c_int;
pub(crate) const VIMSPELLMAGIC: &::core::ffi::CStr = c"VIMspell";
pub(crate) const VIMSPELLMAGICL: usize = b"VIMspell".len();
pub(crate) const VIMSPELLVERSION: c_int = 50 as c_int;
pub(crate) const SNF_REQUIRED: c_int = 1 as c_int;
pub(crate) const COMPOUND_MAX_LEN: c_int = 100000 as c_int;
pub(crate) const MAXLINELEN: c_int = 500 as c_int;
pub(crate) const AFT_CHAR: c_int = 0;
pub(crate) const AFT_LONG: c_int = 1 as c_int;
pub(crate) const AFT_CAPLONG: c_int = 2 as c_int;
pub(crate) const AFT_NUM: c_int = 3 as c_int;
pub(crate) const AH_KEY_LEN: c_int = 17 as c_int;
pub(crate) const PFX_FLAGS: c_int = -256 as c_int;
pub(crate) const CONDIT_COMB: c_int = 1 as c_int;
pub(crate) const CONDIT_CFIX: c_int = 2 as c_int;
pub(crate) const CONDIT_SUF: c_int = 4 as c_int;
pub(crate) const CONDIT_AFF: c_int = 8 as c_int;
impl SpellBuilder<'_> {
    /// The word numbers `sug_maketable` collects.
    ///
    /// # Panics
    ///
    /// Before `sug_maketable` has run.
    pub(super) fn word_numbers(&mut self) -> &mut WordNumbers {
        self.word_numbers
            .as_mut()
            .expect("sug_maketable makes the list first")
    }

    /// The characters words are made of, in this run.
    fn chars(&self) -> Chars<'_> {
        Chars {
            table: &self.table,
            words: &self.words,
        }
    }
}

/// What a spell file is made with, beside its inputs.
#[derive(Debug)]
pub struct BuildOptions {
    /// Leave out every word that is not ASCII.
    pub ascii: bool,
    /// The file adds words to a language; another has its character table.
    pub add: bool,
    /// The characters words are made of, beyond the table's.
    pub words: WordChars,
    /// The character table to start from.
    pub table: CharTable,
    /// When to compress the trees while they grow.
    pub limits: CompressionLimits,
}

impl<'h> SpellBuilder<'h> {
    /// A spell file under construction, with nothing read yet.
    pub fn new(options: BuildOptions, host: &'h dyn BuildHost) -> Self {
        let mut spin = Self {
            host,
            limits: options.limits,
            fold_root: None,
            fold_word_count: 0,
            keep_root: None,
            keep_word_count: 0,
            prefix_root: None,
            sug_tree: 0,
            nodes: wordtree::empty_slab(),
            arena: SpellArena::new(),
            compress_count: 0,
            first_free: None,
            free_count: 0,
            end_hints: wordtree::EndHints::default(),
            path_hints: [None; MAXWLEN],
            words: options.words,
            table: options.table,
            word_numbers: None,
            ascii: options.ascii,
            addition: options.add,
            // An affix file with case tables replaces the table, once.
            clear_chartab: !options.add,
            region: 0,
            decoder: None,
            memory_used: 0,
            message_count: 0,
            info: None,
            region_count: 0,
            region_names: [0; 17],
            rep: Vec::new(),
            repsal: Vec::new(),
            sal: Vec::new(),
            sofo_from: None,
            sofo_to: None,
            no_sug_file: false,
            no_split_suggestions: false,
            no_compound_suggestions: false,
            followup: true,
            collapse: false,
            common_words: KeyedTable::new(),
            sug_time: 0,
            remove_accents: true,
            map: Vec::new(),
            midword: None,
            compound_max: 0,
            compound_min_len: 0,
            compound_syllable_max: 0,
            compound_options: 0,
            compound_patterns: Vec::new(),
            compound_flags: None,
            no_break: false,
            syllable: None,
            prefix_conditions: Vec::new(),
            next_prefix_id: 0,
            // Compound ids count down from here, postponed prefixes up.
            next_compound_id: 127,
        };
        spin.fold_root = Some(wordtree_alloc(&mut spin));
        spin.keep_root = Some(wordtree_alloc(&mut spin));
        spin.prefix_root = Some(wordtree_alloc(&mut spin));
        spin
    }

    /// The character table as the inputs left it: an affix file with its own
    /// letters puts it back to what Unicode says.
    pub fn table(&self) -> &CharTable {
        &self.table
    }

    /// Read every input, a region each: an `.aff`/`.dic` pair where there is
    /// an `.aff`, a plain word list otherwise. One that fails stops the rest.
    pub fn read(&mut self, inputs: &[&Path]) -> Result<(), BuildError> {
        if inputs.len() > MAXREGIONS as usize {
            return Err(BuildError::TooManyRegions);
        }
        self.read_region_names(inputs)?;
        self.region_count = len_as_int(inputs.len());
        for (i, &stem) in inputs.iter().enumerate() {
            self.region = 1 << i;
            let read = self.read_input(stem);
            self.decoder = None;
            read?;
        }
        if self.compound_flags.is_some() && self.no_break {
            say_warning!(self.host, "Warning: both compounding and NOBREAK specified");
        }
        Ok(())
    }

    /// Fill in `region_names` from the `_xy` each input name ends with.
    ///
    /// A single input covers every region and carries no suffix. Refused,
    /// naming the input, when one of several does not carry one.
    fn read_region_names(&mut self, inputs: &[&Path]) -> Result<(), BuildError> {
        if inputs.len() <= 1 {
            return Ok(());
        }
        for (i, path) in inputs.iter().enumerate() {
            let name = path.as_os_str().as_bytes();
            let tail = name.rsplit(|&b| b == b'/').next().unwrap_or_default();
            let Some((_, [b'_', region @ ..])) =
                tail.split_last_chunk::<3>().filter(|_| tail.len() >= 5)
            else {
                return Err(BuildError::InvalidRegion(path.to_path_buf()));
            };
            self.region_names[i * 2..][..2].copy_from_slice(&region.to_ascii_lowercase());
        }
        Ok(())
    }

    fn read_input(&mut self, stem: &Path) -> Result<(), BuildError> {
        let aff_name = with_ending(stem, ".aff");
        if aff_name.exists() {
            let aff = aff::spell_read_aff(self, &aff_name)?;
            dic::spell_read_dic(self, &with_ending(stem, ".dic"), &aff)
        } else {
            wordfile::spell_read_wordfile(self, stem)
        }
    }

    /// Write what was read to `path`, a `.spl` file. Once: what is only
    /// written is gone afterwards.
    pub fn write(&mut self, path: &Path) -> Result<(), BuildError> {
        self.host.note(wordtree::COMPRESSING);
        for (root, name) in [
            (self.fold_root, "case-folded"),
            (self.keep_root, "keep-case"),
            (self.prefix_root, "prefixes"),
        ] {
            wordtree_compress(self, root, name);
        }
        if self.host.interrupted() {
            return Err(BuildError::Interrupted);
        }

        let name = msg_path(path);
        self.host.note(&format!("Writing spell file {name}..."));
        write::write_vim_spell(self, path)?;
        self.host.note("Done!");
        let used = self.memory_used;
        self.host
            .note(&format!("Estimated runtime memory use: {used} bytes"));

        self.rep = Vec::new();
        self.repsal = Vec::new();
        self.sal = Vec::new();
        self.map = Vec::new();
        self.compound_patterns = Vec::new();
        self.prefix_conditions = Vec::new();
        self.common_words = KeyedTable::new();
        self.clear_trees();
        Ok(())
    }

    /// Read text in `encoding` from here on.
    fn decode_from(&mut self, encoding: &[u8]) -> Result<(), UnknownEncoding> {
        self.decoder = self.host.decoder(encoding)?;
        Ok(())
    }

    /// `text` of the file being read, in UTF-8.
    fn decoded<'t>(&self, text: &'t [u8]) -> Result<Cow<'t, [u8]>, Undecodable> {
        match &self.decoder {
            None => Ok(Cow::Borrowed(text)),
            Some(decoder) => decoder.decode(text).map(Cow::Owned).ok_or(Undecodable),
        }
    }

    /// Whether the `.spl` written says there is a `.sug` beside it.
    pub fn wants_sug(&self) -> bool {
        self.sug_time != 0
    }
}

/// Text that is not valid in the encoding its file says it has.
#[derive(Clone, Copy, Debug)]
struct Undecodable;

/// `stem` with `ending` after it.
fn with_ending(stem: &Path, ending: &str) -> PathBuf {
    let mut name = stem.as_os_str().to_owned();
    name.push(ending);
    name.into()
}

/// A file name as a message shows it.
pub(crate) fn msg_path(path: &Path) -> BytesDisplay<'_> {
    msg_bytes(path.as_os_str().as_bytes())
}

/// Why a spell file was not made.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    /// More inputs than a file has regions.
    #[error("{}", tr!("E754: Only up to {} regions supported", MAXREGIONS.cast_signed()))]
    TooManyRegions,
    /// One of several inputs does not end in a region.
    #[error("{}", tr!("E755: Invalid region in {}", msg_path(.0)))]
    InvalidRegion(PathBuf),
    /// A file would not open, or could not be created.
    #[error("{}", tr!("E484: Can't open file {}", msg_path(.0)))]
    CannotOpen(PathBuf),
    /// A write failed.
    #[error("{}", msg_cstr(gettext(c"E80: Error while writing")))]
    Write,
    /// An input was refused, for a reason the host was told as it came up.
    #[error("the operation failed")]
    Refused,
    /// The user interrupted.
    #[error("interrupted")]
    Interrupted,
}

impl BuildError {
    /// The message, unless there is nothing to say any more.
    pub fn message(&self) -> Option<String> {
        match self {
            Self::Refused | Self::Interrupted => None,
            _ => Some(self.to_string()),
        }
    }
}

impl From<Failed> for BuildError {
    fn from(_: Failed) -> Self {
        Self::Refused
    }
}
