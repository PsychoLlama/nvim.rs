//! Reading a `.spl` file, and the `.sug` beside it.
//!
//! This is a parser over bytes nobody vouched for: a `.spl` is just a file
//! on `'runtimepath'`, and every length, count and index in it is whatever
//! the file says. The file is read through [`Spl`], whose every answer is a
//! `Result` carrying one of the three [`SpellReadError`]s — the old `SP_*`
//! codes, under their own type.
//!
//! [`Spl::read_language`] walks the section list, hands each section to
//! [`sections`](super::sections), and finishes with the three word trees.
//! An unknown section is skipped by its length — unless its flags say
//! [`SNF_REQUIRED`], in which case the file is refused, which is how the
//! format stays extensible without silently mis-reading a newer file.
//!
//! # Bounds
//!
//! The trees are the part worth watching, because they are read into flat
//! arrays and index into themselves. [`TreeReader::node`] checks every index
//! against the array length before storing it and caps nesting at
//! [`MAXWLEN`]; a shared sub-tree's index is only checked to be inside the
//! array, as upstream's, so it may name a node's middle or form a cycle.
//! What it permits, the walks and [`tree_count_words`] then have to survive
//! — see the note there.
//!
//! # Where the end of the file is *not* an error
//!
//! Several reads in the tree parser are deliberately unchecked upstream:
//! they take `getc`'s `-1` as a value and let a later test reject it. Two of
//! those tests are the only thing standing between a corrupt prefix tree and
//! `E759` rather than `E758`, so those sites spell the fallback out
//! (`unwrap_or(-1)`) instead of propagating the error.

#![forbid(unsafe_code)]

use core::ffi::c_int;
use std::path::PathBuf;

use super::{low_byte, msg_path};
use crate::message_fmt::msg_cstr;
use crate::narrow::len_as_int;
use crate::os::libc::uint8_t;
use crate::spell::host::{Host, Pace};
use crate::spell::{
    CharTable, E_FORMAT, SpellIdx, SpellLang, WordFlags, WordNumbers, WordTree, init_syl_tab,
    slang_clear_sug,
};
use i18n::{gettext, tr};

use super::sections::{
    read_charflags_section, read_compound, read_prefcond_section, read_region_section,
    read_rep_section, read_sal_section, read_sofo_section, read_words_section, set_map_str,
};
use super::spl::{SpellReadError, Spl, SplResult, trim_nul};
use super::{
    BY_FLAGS, BY_FLAGS2, BY_INDEX, BY_NOFLAGS, BY_SPECIAL, MAXWLEN, SN_CHARFLAGS, SN_COMPOUND,
    SN_END, SN_INFO, SN_MAP, SN_MIDWORD, SN_NOBREAK, SN_NOCOMPOUNDSUGS, SN_NOSPLITSUGS,
    SN_PREFCOND, SN_REGION, SN_REP, SN_REPSAL, SN_SAL, SN_SOFO, SN_SUGFILE, SN_SYLLABLE, SN_WORDS,
    SNF_REQUIRED, VIMSPELLMAGIC, VIMSPELLMAGICL, VIMSPELLVERSION, VIMSUGMAGIC, VIMSUGMAGICL,
    VIMSUGVERSION,
};

/// Marks a tree index that already points at a shared sub-tree, so the
/// second pass over a node's bytes knows not to descend into it again.
pub(super) const SHARED_MASK: c_int = 0x8000000;

/// Why a `.spl` file did not load.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SpellLoadError {
    /// The magic is not there.
    #[error("{}", msg_cstr(gettext(c"E757: This does not look like a spell file")))]
    NotSpellFile,
    /// A read failed: the file, and what the failure said.
    #[error("{}", tr!("E5042: Failed to read spell file {}: {}", msg_path(.0), .1))]
    ReadFailed(PathBuf, String),
    /// Written by an older version of the format.
    #[error("{}", msg_cstr(gettext(c"E771: Old spell file, needs to be updated")))]
    TooOld,
    /// Written by a newer version of the format.
    #[error(
        "{}",
        msg_cstr(gettext(c"E772: Spell file is for newer version of Vim"))
    )]
    TooNew,
    /// A section says something it cannot.
    #[error("{}", msg_cstr(gettext(E_FORMAT)))]
    Format,
    /// The file ended early.
    #[error("{}", msg_cstr(gettext(c"E758: Truncated spell file")))]
    Truncated,
    /// A section the file says is required, which this build cannot read.
    #[error("{}", msg_cstr(gettext(c"E770: Unsupported section in spell file")))]
    Unsupported,
    /// Abandoned without a word, as upstream does: a counted string that
    /// was short, a syllable entry too long, a read failure mid-section.
    #[error("refused without a message")]
    Quiet,
}

impl SpellLoadError {
    /// The message, unless there is none.
    pub(crate) fn message(&self) -> Option<String> {
        (!matches!(self, Self::Quiet)).then(|| self.to_string())
    }
}

/// Why the section loop stopped.
///
/// [`Stop::Silent`] is the section reader's "stop, and say nothing further":
/// the case is one upstream abandons the file over without a word.
#[derive(Debug)]
enum Stop {
    /// One of the reader's own three errors.
    Read(SpellReadError),
    /// A load error of its own.
    Load(SpellLoadError),
    /// Nothing to say.
    Silent,
}

impl From<SpellReadError> for Stop {
    fn from(e: SpellReadError) -> Self {
        Stop::Read(e)
    }
}

/// Check the eight magic bytes a `.spl` starts with.
fn spell_check_magic_string(spl: &mut Spl) -> SplResult<()> {
    let mut buf = [0u8; VIMSPELLMAGICL];
    spl.read_exact(&mut buf)?;
    if buf != VIMSPELLMAGIC.to_bytes() {
        return Err(SpellReadError::Format);
    }
    Ok(())
}

impl Spl {
    /// Read the file into `slang`, which is empty, and what it says of the
    /// characters into `table` -- that holds even when the rest is no good.
    pub(crate) fn read_language(
        &mut self,
        slang: &mut SpellLang,
        table: &mut CharTable,
        host: &dyn Host,
    ) -> Result<(), SpellLoadError> {
        read_spl(self, slang, table, host)
    }
}

/// Read the header, every section and the three trees.
fn read_spl(
    spl: &mut Spl,
    slang: &mut SpellLang,
    table: &mut CharTable,
    host: &dyn Host,
) -> Result<(), SpellLoadError> {
    match spell_check_magic_string(spl) {
        Err(SpellReadError::Format | SpellReadError::Trunc) => {
            return Err(SpellLoadError::NotSpellFile);
        }
        Err(SpellReadError::Other) => {
            let why = spl.last_error();
            return Err(SpellLoadError::ReadFailed(spl.path().to_owned(), why));
        }
        Ok(()) => {}
    }

    // A missing version byte reads as -1, which is "too old".
    let version = spl.getc().map_or(-1, c_int::from);
    if version < VIMSPELLVERSION {
        return Err(SpellLoadError::TooOld);
    }
    if version > VIMSPELLVERSION {
        return Err(SpellLoadError::TooNew);
    }

    // A file has a SAL or a SOFO section, not both and not two of one.
    let mut had_soundfold = false;
    loop {
        let id = spl.getc().map_or(-1, c_int::from);
        let is_soundfold = id == SN_SAL.cast_signed() || id == SN_SOFO.cast_signed();
        let res = if id == SN_END.cast_signed() {
            match read_trees(spl, slang) {
                Ok(()) => return Ok(()),
                Err(e) => Err(Stop::Read(e)),
            }
        } else {
            let flags = spl.getc().map_or(-1, c_int::from);
            let len = spl.get4c().unwrap_or(-1);
            if len < 0 {
                break;
            }
            if is_soundfold && had_soundfold {
                Err(Stop::Read(SpellReadError::Format))
            } else {
                had_soundfold |= is_soundfold;
                read_section(spl, slang, table, host, id, flags, len)
            }
        };

        match res {
            Ok(()) => {}
            Err(Stop::Read(SpellReadError::Format)) => return Err(SpellLoadError::Format),
            Err(Stop::Read(SpellReadError::Trunc)) => break,
            Err(Stop::Load(err)) => return Err(err),
            Err(Stop::Read(SpellReadError::Other) | Stop::Silent) => {
                return Err(SpellLoadError::Quiet);
            }
        }
    }
    Err(SpellLoadError::Truncated)
}

/// Dispatch one section by its id.
fn read_section(
    spl: &mut Spl,
    slang: &mut SpellLang,
    table: &mut CharTable,
    host: &dyn Host,
    id: c_int,
    flags: c_int,
    mut len: c_int,
) -> Result<(), Stop> {
    match id.cast_unsigned() {
        SN_INFO => {
            let text = spl
                .read_string(len.cast_unsigned() as usize)
                .map_err(|_| Stop::Silent)?;
            slang.sl_info = Some(trim_nul(&text).to_vec());
        }
        SN_REGION => read_region_section(spl, slang, len)?,
        SN_CHARFLAGS => read_charflags_section(spl, table, host)?,
        SN_MIDWORD => {
            let text = spl
                .read_string(len.cast_unsigned() as usize)
                .map_err(|_| Stop::Silent)?;
            slang.sl_midword = trim_nul(&text).to_vec();
        }
        SN_PREFCOND => read_prefcond_section(spl, slang, host)?,
        SN_REP => read_rep_section(spl, &mut slang.sl_rep, &mut slang.sl_rep_first)?,
        SN_REPSAL => read_rep_section(spl, &mut slang.sl_repsal, &mut slang.sl_repsal_first)?,
        SN_SAL => read_sal_section(spl, slang)?,
        SN_SOFO => read_sofo_section(spl, slang)?,
        SN_MAP => {
            let text = spl
                .read_string(len.cast_unsigned() as usize)
                .map_err(|_| Stop::Silent)?;
            set_map_str(slang, trim_nul(&text), host);
        }
        SN_WORDS => read_words_section(spl, slang, len)?,
        SN_SUGFILE => slang.sl_sugtime = spl.get8ctime().unwrap_or(-1),
        SN_NOSPLITSUGS => slang.sl_nosplitsugs = true,
        SN_NOCOMPOUNDSUGS => slang.sl_nocompoundsugs = true,
        SN_COMPOUND => read_compound(spl, slang, len, host)?,
        SN_NOBREAK => slang.sl_nobreak = true,
        SN_SYLLABLE => {
            let text = spl
                .read_string(len.cast_unsigned() as usize)
                .map_err(|_| Stop::Silent)?;
            init_syl_tab(slang, trim_nul(&text)).map_err(|_| Stop::Silent)?;
        }
        _ => {
            // An unknown section is only fatal when the file insists
            // it is understood; otherwise step over it.
            if flags & SNF_REQUIRED != 0 {
                return Err(Stop::Load(SpellLoadError::Unsupported));
            }
            loop {
                len -= 1;
                if len < 0 {
                    break;
                }
                if spl.getc().is_none() {
                    return Err(Stop::Read(SpellReadError::Trunc));
                }
            }
        }
    }
    Ok(())
}

/// Read the three trees that close a `.spl`: case-folded words, keep-case
/// words, and prefixes.
fn read_trees(spl: &mut Spl, slang: &mut SpellLang) -> SplResult<()> {
    spell_read_tree(spl, &mut slang.sl_fold_tree, false, 0)?;
    spell_read_tree(spl, &mut slang.sl_keep_tree, false, 0)?;
    // The prefix tree's entries name a prefix condition by number, so
    // it can only be read once SN_PREFCOND has said how many there are.
    let conds = slang.sl_prefixcnt;
    spell_read_tree(spl, &mut slang.sl_prefix_tree, true, conds)
}

/// Why a `.sug` file did not load: the file, and what is wrong with it.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SugError {
    #[error("{}", tr!("E778: This does not look like a .sug file: {}", msg_path(.0)))]
    NotSugFile(PathBuf),
    #[error("{}", tr!("E779: Old .sug file, needs to be updated: {}", msg_path(.0)))]
    TooOld(PathBuf),
    #[error("{}", tr!("E780: .sug file is for newer version of Vim: {}", msg_path(.0)))]
    TooNew(PathBuf),
    /// The `.spl` stamped both files; a mismatch means the pair is stale and
    /// the word numbers would point at the wrong words.
    #[error("{}", tr!("E781: .sug file doesn't match .spl file: {}", msg_path(.0)))]
    Stale(PathBuf),
    #[error("{}", tr!("E782: Error while reading .sug file: {}", msg_path(.0)))]
    Damaged(PathBuf),
}

impl SpellLang {
    /// Read the `.sug` file beside the `.spl`, if there is one and it has not
    /// been tried. Without it the language has no sound-a-like suggestions.
    pub(crate) fn load_sug(&mut self, host: &dyn Host) -> Result<(), SugError> {
        if self.sl_sugtime == 0 || self.sl_sugloaded {
            return Ok(());
        }
        // One attempt per language, successful or not.
        self.sl_sugloaded = true;
        if self.sl_fname.extension() != Some("spl".as_ref()) {
            return Ok(());
        }
        let path = self.sl_fname.with_extension("sug");
        let Ok(mut spl) = Spl::open(&path) else {
            return Ok(());
        };

        let mut magic = [0u8; VIMSUGMAGICL as usize];
        let _ = spl.read_exact(&mut magic);
        if magic != VIMSUGMAGIC.to_bytes() {
            return Err(SugError::NotSugFile(path));
        }
        let version = spl.getc().map_or(-1, c_int::from);
        if version < VIMSUGVERSION {
            return Err(SugError::TooOld(path));
        }
        if version > VIMSUGVERSION {
            return Err(SugError::TooNew(path));
        }
        if spl.get8ctime().unwrap_or(-1) != self.sl_sugtime {
            return Err(SugError::Stale(path));
        }
        read_sug_body(&mut spl, self, host).map_err(|_| {
            slang_clear_sug(self);
            SugError::Damaged(path)
        })
    }
}

/// The sound-fold tree and the word-number lines behind it.
fn read_sug_body(spl: &mut Spl, slang: &mut SpellLang, host: &dyn Host) -> SplResult<()> {
    spell_read_tree(spl, &mut slang.sl_sound_tree, false, 0)?;

    let word_numbers = slang.word_numbers.insert(WordNumbers::default());
    let wcount = spl.get4c()?;
    if wcount < 0 {
        return Err(SpellReadError::Format);
    }

    // One list per word end, each a NUL-terminated run of encoded word
    // numbers.
    let mut line: Vec<u8> = Vec::with_capacity(100);
    for _ in 0..wcount {
        line.clear();
        loop {
            let c = spl.byte()?;
            if c == 0 {
                break;
            }
            line.push(c);
        }
        word_numbers.push(&line);
    }

    // Both trees get their word counts filled in, which is what turns
    // a position in a tree into a word number.
    tree_count_words(&mut slang.sl_fold_tree, host);
    tree_count_words(&mut slang.sl_sound_tree, host);
    Ok(())
}

/// Replace each word end's index with the number of words in its sub-tree.
///
/// That is what later turns a position in a tree into a word number, which
/// is how a `.sug` file names the words a sound-folded form stands for.
///
/// # Depth
///
/// A shared sub-tree can hang anywhere, itself included, so the walk goes
/// no deeper than `MAXWLEN - 1` levels, as upstream's: its stacks are
/// `MAXWLEN` long.
fn tree_count_words(tree: &mut WordTree, host: &dyn Host) {
    if tree.is_empty() {
        return;
    }
    let mut arridx = [0usize; MAXWLEN];
    let mut curi = [0usize; MAXWLEN];
    let mut wordcount = [0 as SpellIdx; MAXWLEN];

    let mut depth: usize = 0;
    curi[0] = 1;
    loop {
        if host.interrupted() {
            break;
        }
        if curi[depth] > tree.node_len(arridx[depth]) {
            // Everything at this node is counted; publish the total
            // and hand it to the parent.
            let at = arridx[depth];
            let total = wordcount[depth];
            tree.idxs_mut()[at] = total;
            let at_root = depth == 0;
            if !at_root {
                wordcount[depth - 1] += total;
                depth -= 1;
            }
            host.poll(Pace::Node);
            if at_root {
                break;
            }
            continue;
        }

        let mut n = arridx[depth] + curi[depth];
        curi[depth] += 1;
        // A node that claims more children than the tree has room for
        // (vim 9.2.1392).
        if n >= tree.len() {
            break;
        }
        if !tree.ends_word(n) {
            // A shared sub-tree can be hung under itself: go no deeper than
            // a word can be long.
            if depth < MAXWLEN - 1 {
                depth += 1;
                arridx[depth] = tree.child_node(n);
                curi[depth] = 1;
                wordcount[depth] = 0;
            }
            continue;
        }

        wordcount[depth] += 1;
        // The same word can end several times over, once per flag
        // set; that is still one word.
        while n + 1 < tree.len() && tree.ends_word(n + 1) {
            n += 1;
            curi[depth] += 1;
        }
    }
}

/// Read one whole tree: its length, then its nodes.
///
/// `out` receives the tree, or is left as it was when the file says the
/// language has none.
fn spell_read_tree(
    spl: &mut Spl,
    out: &mut WordTree,
    prefixtree: bool,
    prefixcnt: c_int,
) -> SplResult<()> {
    let len = spl.get4c()?;
    if len < 0 {
        return Err(SpellReadError::Trunc);
    }
    let len_usize = len.cast_unsigned() as usize;
    // The index array is `len` ints; refuse a length that could not be
    // allocated rather than wrapping the multiplication.
    if len_usize > usize::MAX / size_of::<c_int>() {
        return Err(SpellReadError::Format);
    }
    if len == 0 {
        return Ok(());
    }
    // Every entry takes at least a byte of the file, and both arrays are
    // allocated at the claimed length before any is read: a length the
    // rest of the file cannot hold is a truncated tree, not an allocation.
    if spl
        .remaining()
        .is_some_and(|left| left < len.cast_unsigned().into())
    {
        return Err(SpellReadError::Trunc);
    }

    // Both arrays are `len` entries and nothing else reaches them until
    // the tree is read, so every index a corrupt file names is checked by
    // Rust rather than by review.
    let mut reader = TreeReader {
        spl,
        byts: vec![0u8; len_usize].into_boxed_slice(),
        idxs: vec![0 as SpellIdx; len_usize].into_boxed_slice(),
        prefixtree,
        maxprefcondnr: prefixcnt,
    };
    let idx = reader.node(0, 0)?;
    // Every byte of the array has to be accounted for; anything else
    // means the node lengths and the tree length disagree.
    if idx != len {
        return Err(SpellReadError::Format);
    }
    *out = WordTree::from_parts(reader.byts, reader.idxs);
    Ok(())
}

/// One tree being read: the file, the two arrays it fills in, and what is
/// known so far about the nodes already read.
struct TreeReader<'a> {
    spl: &'a mut Spl,
    byts: Box<[uint8_t]>,
    idxs: Box<[SpellIdx]>,
    prefixtree: bool,
    maxprefcondnr: c_int,
}

impl TreeReader<'_> {
    /// Read one node — a length byte and that many entries — and recurse
    /// into the children. Returns the next free index.
    ///
    /// The two arrays are slices, so every index a corrupt file could name
    /// is bounds-checked by Rust rather than by review; the explicit
    /// `startidx + len >= byts.len()` test below is kept because it must
    /// answer a format error rather than panic. Nesting is capped at
    /// [`MAXWLEN`], so the tree cannot be made to nest without end either.
    ///
    /// The reads that spell `unwrap_or(-1)` are the ones upstream leaves
    /// unchecked: the value flows into a range test that rejects `-1` on
    /// its own, and turning the end of the file into an error here would
    /// answer `E758` where the suite pins `E759`.
    fn node(&mut self, startidx: SpellIdx, depth: c_int) -> SplResult<SpellIdx> {
        let spl = &mut *self.spl;
        let prefixtree = self.prefixtree;
        let maxidx = len_as_int(self.byts.len());
        let mut idx = startidx;
        if usize::try_from(depth).is_ok_and(|depth| depth > MAXWLEN) {
            return Err(SpellReadError::Format);
        }
        let len = spl.getc().map_or(-1, c_int::from);
        if len <= 0 {
            return Err(SpellReadError::Trunc);
        }
        if i64::from(startidx) + i64::from(len) >= i64::from(maxidx) {
            return Err(SpellReadError::Format);
        }

        self.byts[idx.cast_unsigned() as usize] = low_byte(len);
        idx += 1;

        for _ in 1..=len {
            let mut c = spl.getc().map_or(-1, c_int::from);
            if c < 0 {
                return Err(SpellReadError::Trunc);
            }
            if c <= BY_SPECIAL.cast_signed() {
                if c == BY_NOFLAGS.cast_signed() && !prefixtree {
                    // A word end with nothing to say about it.
                    self.idxs[idx.cast_unsigned() as usize] = 0;
                } else if c != BY_INDEX.cast_signed() {
                    // A word end carrying flags; how many bytes follow
                    // depends on which flags are set.
                    if prefixtree {
                        c = if c == BY_FLAGS.cast_signed() {
                            spl.getc().map_or(-1, c_int::from) << 24
                        } else {
                            0
                        };
                        c |= spl.getc().map_or(-1, c_int::from);
                        let n = spl.get2c().unwrap_or(-1);
                        if n >= self.maxprefcondnr {
                            return Err(SpellReadError::Format);
                        }
                        c |= n << 8;
                    } else {
                        let kind = c;
                        c = spl.getc().map_or(-1, c_int::from);
                        if kind == BY_FLAGS2.cast_signed() {
                            c += spl.getc().map_or(-1, c_int::from) << 8;
                        }
                        if WordFlags::from_bits(c).has(WordFlags::REGION) {
                            c += spl.getc().map_or(-1, c_int::from) << 16;
                        }
                        if WordFlags::from_bits(c).has(WordFlags::AFX) {
                            c += spl.getc().map_or(-1, c_int::from) << 24;
                        }
                    }
                    self.idxs[idx.cast_unsigned() as usize] = c as SpellIdx;
                    c = 0;
                } else {
                    // A reference to a sub-tree written elsewhere —
                    // earlier in the file, or later: the writer hands a
                    // sub-tree to the first parent that reaches it and
                    // writes it only once that parent's turn comes.
                    // Like upstream, only its range is checked: the walks
                    // bound themselves on whatever it names.
                    let n = spl.get3c().unwrap_or(-1);
                    if n < 0 || n >= maxidx {
                        return Err(SpellReadError::Format);
                    }
                    self.idxs[idx.cast_unsigned() as usize] =
                        n.wrapping_add(SHARED_MASK) as SpellIdx;
                    // The byte the sub-tree hangs under. A NUL there is a
                    // word end whose flags are the reference, which the
                    // second pass leaves marked as shared, as upstream's.
                    c = spl.getc().map_or(-1, c_int::from);
                }
            }
            self.byts[idx.cast_unsigned() as usize] = low_byte(c);
            idx += 1;
        }

        // Second pass: children follow the whole node, so their indices
        // are only known now.
        for i in 1..=len {
            let at = (startidx + i).cast_unsigned() as usize;
            if self.byts[at] == 0 {
                continue;
            }
            if self.idxs[at] & SHARED_MASK != 0 {
                self.idxs[at] &= !SHARED_MASK;
                continue;
            }
            self.idxs[at] = idx;
            idx = self.node(idx, depth + 1)?;
        }
        Ok(idx)
    }
}
