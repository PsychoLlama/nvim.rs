//! The spell file formats: reading a `.spl` and its `.sug`, and making them
//! from word lists and Hunspell's `.aff`/`.dic` pairs.
//!
//! * [`spl`], [`read`], [`sections`] -- reading what [`write`] writes.
//! * [`aff`], [`affix`], [`flags`], [`tables`], [`dic`], [`wordfile`] --
//!   reading the sources.
//! * [`wordtree`] -- the words of a file being made.
//! * [`write`], [`sugfile`] -- writing the two files.
//!
//! [`SpellBuilder`] is the way in to making one. [`load`], [`command`] and
//! [`add`] are the editor's side of it.

#![forbid(unsafe_code)]
// The constants here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::message_fmt::{msg_bytes, msg_cstr};
use crate::narrow::len_as_int;
use crate::os::libc::time_t;
use crate::spell::host::{BuildHost, Decoder, UnknownEncoding, say_warning};
use crate::spell::{CharTable, Chars, MAXWLEN, RepItem, WordChars, WordNumbers};
use crate::types::Failed;
use i18n::{gettext, tr};
use logmsg::arg::BytesDisplay;
use regexp::Regex;
use std::borrow::Cow;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

mod add;
mod aff;
mod affix;
mod command;
mod dic;
mod flags;
mod keyed;
mod load;
mod read;
mod sections;
mod spl;
mod sugfile;
mod tables;
mod wordfile;
mod wordtree;
mod write;

pub use add::{ex_spell, spell_add_word};
pub use command::{ex_mkspell, mkspell};
use keyed::{Keyed, KeyedTable};
pub(crate) use load::is_read_from;
pub use load::{spell_load_file, suggest_load_files};
pub(crate) use wordtree::CompressionLimits;
use wordtree::{NodeId, SpellArena, WordNode, wordtree_alloc, wordtree_compress};

pub const MAXREGIONS: ::core::ffi::c_uint = 8;
pub const WFP_COMPFORBID: ::core::ffi::c_uint = 16;
pub const WFP_COMPPERMIT: ::core::ffi::c_uint = 8;
pub const WFP_UP: ::core::ffi::c_uint = 4;
pub const WFP_NC: ::core::ffi::c_uint = 2;
pub const COMP_CHECKTRIPLE: ::core::ffi::c_uint = 8;
pub const COMP_CHECKCASE: ::core::ffi::c_uint = 4;
pub const COMP_CHECKREP: ::core::ffi::c_uint = 2;
pub const COMP_CHECKDUP: ::core::ffi::c_uint = 1;
pub const SP_OTHERERROR: ::core::ffi::c_int = -3;
pub const SP_TRUNCERROR: ::core::ffi::c_int = -1;
pub const BY_FLAGS2: ::core::ffi::c_uint = 3;
pub const BY_FLAGS: ::core::ffi::c_uint = 2;
pub const BY_INDEX: ::core::ffi::c_uint = 1;
pub const BY_NOFLAGS: ::core::ffi::c_uint = 0;
pub const BY_SPECIAL: ::core::ffi::c_uint = 3;
pub const SN_SYLLABLE: ::core::ffi::c_uint = 9;
pub const SN_NOBREAK: ::core::ffi::c_uint = 10;
pub const SN_COMPOUND: ::core::ffi::c_uint = 8;
pub const SN_NOCOMPOUNDSUGS: ::core::ffi::c_uint = 16;
pub const SN_NOSPLITSUGS: ::core::ffi::c_uint = 14;
pub const SN_SUGFILE: ::core::ffi::c_uint = 11;
pub const SN_WORDS: ::core::ffi::c_uint = 13;
pub const SN_MAP: ::core::ffi::c_uint = 7;
pub const SN_SOFO: ::core::ffi::c_uint = 6;
pub const SAL_REM_ACCENTS: ::core::ffi::c_uint = 4;
pub const SAL_COLLAPSE: ::core::ffi::c_uint = 2;
pub const SAL_F0LLOWUP: ::core::ffi::c_uint = 1;
pub const SN_SAL: ::core::ffi::c_uint = 5;
pub const SN_REPSAL: ::core::ffi::c_uint = 12;
pub const SN_REP: ::core::ffi::c_uint = 4;
pub const SN_PREFCOND: ::core::ffi::c_uint = 3;
pub const SN_MIDWORD: ::core::ffi::c_uint = 2;
pub const CF_UPPER: ::core::ffi::c_uint = 2;
pub const CF_WORD: ::core::ffi::c_uint = 1;
/// [`CF_WORD`] and [`CF_UPPER`] as the byte the `CHARFLAGS` section holds.
pub(super) const CF_WORD_BIT: u8 = CF_WORD.to_le_bytes()[0];
pub(super) const CF_UPPER_BIT: u8 = CF_UPPER.to_le_bytes()[0];

/// The low byte of `c`: what C keeps when it stores an `int` in a `char`,
/// which is what every byte the spell file holds was.
pub(super) fn low_byte(c: ::core::ffi::c_int) -> u8 {
    c.to_le_bytes()[0]
}

/// The low sixteen bits of `c`, as C's store of an `int` in a `short`.
pub(super) fn low16(c: ::core::ffi::c_int) -> u16 {
    let [low, high, ..] = c.to_le_bytes();
    u16::from_le_bytes([low, high])
}

/// A length as the one byte the file gives it, cut as C's was.
pub(super) fn len_byte(len: usize) -> u8 {
    len.to_le_bytes()[0]
}
pub const SN_CHARFLAGS: ::core::ffi::c_uint = 1;
pub const SN_REGION: ::core::ffi::c_uint = 0;
pub const SN_INFO: ::core::ffi::c_uint = 15;
pub const SN_END: ::core::ffi::c_uint = 255;
/// A spell file under construction: what `:mkspell` has read so far.
///
/// Parse-time only. The trees live in [`si_nodes`](Self::si_nodes) and are
/// reached through the three roots; every string is owned.
#[derive(Debug)]
pub(crate) struct SpellBuilder<'h> {
    /// Who is told how it goes.
    host: &'h dyn BuildHost,
    /// When to compress the trees while they grow.
    limits: CompressionLimits,
    si_foldroot: Option<NodeId>,
    si_foldwcount: ::core::ffi::c_int,
    si_keeproot: Option<NodeId>,
    si_keepwcount: ::core::ffi::c_int,
    si_prefroot: Option<NodeId>,
    si_sugtree: ::core::ffi::c_int,
    /// The nodes of every tree; see `wordtree`.
    si_nodes: Vec<WordNode>,
    si_arena: SpellArena,
    si_compress_cnt: ::core::ffi::c_int,
    si_first_free: Option<NodeId>,
    si_free_count: ::core::ffi::c_int,
    /// The `.sug` tree's runs of word ends: by head, the word end last
    /// filed; see `wordtree`.
    si_end_hint: wordtree::EndHints,
    /// Per depth: the head of the chain the last word walked there, and the
    /// node it stopped at; see `wordtree`.
    si_path_hint: [Option<(NodeId, NodeId)>; MAXWLEN],
    /// The word characters of the window `:mkspell` was given in, which is
    /// what cases and sounds are worked out with.
    si_chars: WordChars,
    /// The character table the files are read and written with.
    table: CharTable,
    si_word_numbers: Option<WordNumbers>,
    si_ascii: ::core::ffi::c_int,
    si_add: ::core::ffi::c_int,
    si_clear_chartab: ::core::ffi::c_int,
    si_region: ::core::ffi::c_int,
    /// What turns the file being read into UTF-8; `None` when it is.
    decoder: Option<Box<dyn Decoder>>,
    si_memtot: ::core::ffi::c_int,
    si_msg_count: ::core::ffi::c_int,
    /// The `NAME`/`VERSION`/... lines `:spellinfo` shows.
    si_info: Option<Vec<u8>>,
    si_region_count: ::core::ffi::c_int,
    si_region_name: [u8; 17],
    /// `REP` pairs, sorted by the writer.
    si_rep: Vec<RepItem>,
    /// `REPSAL` pairs, likewise.
    si_repsal: Vec<RepItem>,
    /// `SAL` rules, which keep the order the affix file gave.
    si_sal: Vec<RepItem>,
    si_sofofr: Option<Vec<u8>>,
    si_sofoto: Option<Vec<u8>>,
    si_nosugfile: ::core::ffi::c_int,
    si_nosplitsugs: ::core::ffi::c_int,
    si_nocompoundsugs: ::core::ffi::c_int,
    si_followup: ::core::ffi::c_int,
    si_collapse: ::core::ffi::c_int,
    /// The `COMMON` words, written in the table's slot order.
    si_commonwords: KeyedTable<Box<[u8]>>,
    si_sugtime: time_t,
    si_rem_accents: ::core::ffi::c_int,
    /// `MAP` groups, `/`-separated, as the section's payload.
    si_map: Vec<u8>,
    si_midword: Option<Vec<u8>>,
    si_compmax: ::core::ffi::c_int,
    si_compminlen: ::core::ffi::c_int,
    si_compsylmax: ::core::ffi::c_int,
    si_compoptions: ::core::ffi::c_int,
    /// `CHECKCOMPOUNDPATTERN`'s strings, in pairs.
    si_comppat: Vec<Box<[u8]>>,
    /// The compound pattern, in compound ids.
    si_compflags: Option<Vec<u8>>,
    si_nobreak: ::core::ffi::c_char,
    si_syllable: Option<Vec<u8>>,
    /// One condition per postponed-prefix id; `None` where an id has
    /// none, which the writer emits as a zero length and no payload.
    si_prefcond: Vec<Option<Box<[u8]>>>,
    si_newpref_id: ::core::ffi::c_int,
    si_newcomp_id: ::core::ffi::c_int,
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
    af_flagtype: ::core::ffi::c_int,
    af_rare: ::core::ffi::c_uint,
    af_keepcase: ::core::ffi::c_uint,
    af_bad: ::core::ffi::c_uint,
    af_needaffix: ::core::ffi::c_uint,
    af_circumfix: ::core::ffi::c_uint,
    af_needcomp: ::core::ffi::c_uint,
    af_comproot: ::core::ffi::c_uint,
    af_compforbid: ::core::ffi::c_uint,
    af_comppermit: ::core::ffi::c_uint,
    af_nosuggest: ::core::ffi::c_uint,
    af_pfxpostpone: ::core::ffi::c_int,
    af_ignoreextra: bool,
    af_pref: KeyedTable<AffHeader>,
    af_suff: KeyedTable<AffHeader>,
    af_comp: KeyedTable<CompItem>,
}

impl AffFile {
    fn new() -> Self {
        AffFile {
            has_encoding: false,
            af_flagtype: AFT_CHAR,
            af_rare: 0,
            af_keepcase: 0,
            af_bad: 0,
            af_needaffix: 0,
            af_circumfix: 0,
            af_needcomp: 0,
            af_comproot: 0,
            af_compforbid: 0,
            af_comppermit: 0,
            af_nosuggest: 0,
            af_pfxpostpone: 0,
            af_ignoreextra: false,
            af_pref: KeyedTable::new(),
            af_suff: KeyedTable::new(),
            af_comp: KeyedTable::new(),
        }
    }

    /// The prefix or the suffix table.
    fn affixes(&self, kind: AffixKind) -> &KeyedTable<AffHeader> {
        match kind {
            AffixKind::Prefix => &self.af_pref,
            AffixKind::Suffix => &self.af_suff,
        }
    }

    fn affixes_mut(&mut self, kind: AffixKind) -> &mut KeyedTable<AffHeader> {
        match kind {
            AffixKind::Prefix => &mut self.af_pref,
            AffixKind::Suffix => &mut self.af_suff,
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
    ae_chop: Option<Vec<u8>>,
    ae_add: Option<Vec<u8>>,
    /// The flags the added form carries, after its `/`.
    ae_flags: Option<Vec<u8>>,
    ae_cond: Option<Vec<u8>>,
    /// `ae_cond` compiled.
    ae_prog: Option<Regex>,
    ae_compforbid: bool,
    ae_comppermit: bool,
}

/// All the `PFX`/`SFX` blocks that share one affix name.
#[derive(Debug)]
pub(crate) struct AffHeader {
    ah_key: Vec<u8>,
    ah_flag: ::core::ffi::c_uint,
    ah_new_id: ::core::ffi::c_int,
    ah_combine: ::core::ffi::c_int,
    ah_follows: ::core::ffi::c_int,
    /// The entries, oldest first; upstream's list ran newest first, so a
    /// walk is `ah_entries.iter().rev()`.
    ah_entries: Vec<AffEntry>,
}

impl Keyed for AffHeader {
    fn key(&self) -> &[u8] {
        &self.ah_key
    }
}

/// One `COMPOUNDFLAG` value and the internal id standing in for it.
#[derive(Debug)]
pub(crate) struct CompItem {
    ci_key: Vec<u8>,
    ci_new_id: ::core::ffi::c_int,
}

impl Keyed for CompItem {
    fn key(&self) -> &[u8] {
        &self.ci_key
    }
}
pub const SPL_FNAME_ADD: &::core::ffi::CStr = c".add.";
pub const SPL_FNAME_ASCII: &::core::ffi::CStr = c".ascii.";
pub const VIMSUGMAGIC: &::core::ffi::CStr = c"VIMsug";
pub const VIMSUGMAGICL: ::core::ffi::c_int = 6 as ::core::ffi::c_int;
pub const VIMSUGVERSION: ::core::ffi::c_int = 1 as ::core::ffi::c_int;
pub const ZERO_FLAG: ::core::ffi::c_int = 65009 as ::core::ffi::c_int;
pub const VIMSPELLMAGIC: &::core::ffi::CStr = c"VIMspell";
pub const VIMSPELLMAGICL: usize =
    ::core::mem::size_of::<[::core::ffi::c_char; 9]>().wrapping_sub(1_usize);
pub const VIMSPELLVERSION: ::core::ffi::c_int = 50 as ::core::ffi::c_int;
pub const SNF_REQUIRED: ::core::ffi::c_int = 1 as ::core::ffi::c_int;
pub const COMPOUND_MAX_LEN: ::core::ffi::c_int = 100000 as ::core::ffi::c_int;
pub const MAXLINELEN: ::core::ffi::c_int = 500 as ::core::ffi::c_int;
pub const AFT_CHAR: ::core::ffi::c_int = 0;
pub const AFT_LONG: ::core::ffi::c_int = 1 as ::core::ffi::c_int;
pub const AFT_CAPLONG: ::core::ffi::c_int = 2 as ::core::ffi::c_int;
pub const AFT_NUM: ::core::ffi::c_int = 3 as ::core::ffi::c_int;
pub const AH_KEY_LEN: ::core::ffi::c_int = 17 as ::core::ffi::c_int;
pub const PFX_FLAGS: ::core::ffi::c_int = -256 as ::core::ffi::c_int;
pub const CONDIT_COMB: ::core::ffi::c_int = 1 as ::core::ffi::c_int;
pub const CONDIT_CFIX: ::core::ffi::c_int = 2 as ::core::ffi::c_int;
pub const CONDIT_SUF: ::core::ffi::c_int = 4 as ::core::ffi::c_int;
pub const CONDIT_AFF: ::core::ffi::c_int = 8 as ::core::ffi::c_int;
impl SpellBuilder<'_> {
    /// The word numbers `sug_maketable` collects.
    ///
    /// # Panics
    ///
    /// Before `sug_maketable` has run.
    pub(super) fn word_numbers(&mut self) -> &mut WordNumbers {
        self.si_word_numbers
            .as_mut()
            .expect("sug_maketable makes the list first")
    }

    /// The characters words are made of, in this run.
    fn chars(&self) -> Chars<'_> {
        Chars {
            table: &self.table,
            words: &self.si_chars,
        }
    }
}

/// What a spell file is made with, beside its inputs.
#[derive(Debug)]
pub(crate) struct BuildOptions {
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
    pub(crate) fn new(options: BuildOptions, host: &'h dyn BuildHost) -> Self {
        let mut spin = Self {
            host,
            limits: options.limits,
            si_foldroot: None,
            si_foldwcount: 0,
            si_keeproot: None,
            si_keepwcount: 0,
            si_prefroot: None,
            si_sugtree: 0,
            si_nodes: wordtree::empty_slab(),
            si_arena: SpellArena::new(),
            si_compress_cnt: 0,
            si_first_free: None,
            si_free_count: 0,
            si_end_hint: wordtree::EndHints::default(),
            si_path_hint: [None; MAXWLEN],
            si_chars: options.words,
            table: options.table,
            si_word_numbers: None,
            si_ascii: options.ascii.into(),
            si_add: options.add.into(),
            // An affix file with case tables replaces the table, once.
            si_clear_chartab: (!options.add).into(),
            si_region: 0,
            decoder: None,
            si_memtot: 0,
            si_msg_count: 0,
            si_info: None,
            si_region_count: 0,
            si_region_name: [0; 17],
            si_rep: Vec::new(),
            si_repsal: Vec::new(),
            si_sal: Vec::new(),
            si_sofofr: None,
            si_sofoto: None,
            si_nosugfile: 0,
            si_nosplitsugs: 0,
            si_nocompoundsugs: 0,
            si_followup: 1,
            si_collapse: 0,
            si_commonwords: KeyedTable::new(),
            si_sugtime: 0,
            si_rem_accents: 1,
            si_map: Vec::new(),
            si_midword: None,
            si_compmax: 0,
            si_compminlen: 0,
            si_compsylmax: 0,
            si_compoptions: 0,
            si_comppat: Vec::new(),
            si_compflags: None,
            si_nobreak: 0,
            si_syllable: None,
            si_prefcond: Vec::new(),
            si_newpref_id: 0,
            // Compound ids count down from here, postponed prefixes up.
            si_newcomp_id: 127,
        };
        spin.si_foldroot = Some(wordtree_alloc(&mut spin));
        spin.si_keeproot = Some(wordtree_alloc(&mut spin));
        spin.si_prefroot = Some(wordtree_alloc(&mut spin));
        spin
    }

    /// The character table as the inputs left it: an affix file with its own
    /// letters puts it back to what Unicode says.
    pub(crate) fn table(&self) -> &CharTable {
        &self.table
    }

    /// Read every input, a region each: an `.aff`/`.dic` pair where there is
    /// an `.aff`, a plain word list otherwise. One that fails stops the rest.
    pub(crate) fn read(&mut self, inputs: &[&Path]) -> Result<(), BuildError> {
        if inputs.len() > MAXREGIONS as usize {
            return Err(BuildError::TooManyRegions);
        }
        self.read_region_names(inputs)?;
        self.si_region_count = len_as_int(inputs.len());
        for (i, &stem) in inputs.iter().enumerate() {
            self.si_region = 1 << i;
            let read = self.read_input(stem);
            self.decoder = None;
            read?;
        }
        if self.si_compflags.is_some() && self.si_nobreak != 0 {
            say_warning!(self.host, "Warning: both compounding and NOBREAK specified");
        }
        Ok(())
    }

    /// Fill in `si_region_name` from the `_xy` each input name ends with.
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
            self.si_region_name[i * 2..][..2].copy_from_slice(&region.to_ascii_lowercase());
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
    pub(crate) fn write(&mut self, path: &Path) -> Result<(), BuildError> {
        self.host.note(wordtree::COMPRESSING);
        for (root, name) in [
            (self.si_foldroot, "case-folded"),
            (self.si_keeproot, "keep-case"),
            (self.si_prefroot, "prefixes"),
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
        let used = self.si_memtot;
        self.host
            .note(&format!("Estimated runtime memory use: {used} bytes"));

        self.si_rep = Vec::new();
        self.si_repsal = Vec::new();
        self.si_sal = Vec::new();
        self.si_map = Vec::new();
        self.si_comppat = Vec::new();
        self.si_prefcond = Vec::new();
        self.si_commonwords = KeyedTable::new();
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
    pub(crate) fn wants_sug(&self) -> bool {
        self.si_sugtime != 0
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
pub(crate) enum BuildError {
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
    Refused(#[from] Failed),
    /// The user interrupted.
    #[error("interrupted")]
    Interrupted,
}

impl BuildError {
    /// The message, unless there is nothing to say any more.
    pub(crate) fn message(&self) -> Option<String> {
        match self {
            Self::Refused(_) | Self::Interrupted => None,
            _ => Some(self.to_string()),
        }
    }
}
