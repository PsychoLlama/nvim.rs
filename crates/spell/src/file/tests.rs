//! The `.spl` file format, from both ends.
//!
//! Nothing in the tree asserted a `.spl` byte before this file: the old
//! suite's `mkspell` cases read the result back through the editor, so a
//! writer and a reader that were wrong in the same way agreed with each
//! other. These cases pin the bytes.
//!
//! # The golden
//!
//! `fixtures/one-utf8.spl` is 424 bytes and is what upstream's
//! `Test_spellfile_verbose` builds: a `.dic` whose first line is the word
//! count (`1`) and whose only word is `one`, and an empty `.aff`. It is
//! reproducible because the one timestamp the format carries is written by
//! `put_sugfile`, which an `.aff` without `SAL`/`SOFOFROM`/`SOFOTO` never
//! reaches. Regenerate it with
//!
//! ```text
//! printf '1\none\n' > Xdet.dic && : > Xdet.aff
//! nvim --clean -es -c 'set mkspellmem=460000,2000,500' \
//!      -c 'mkspell! one-utf8.spl Xdet' -c q
//! ```
//!
//! `'mkspellmem'` has to be pinned because it is what decides when the word
//! tree is compressed, and a tree compressed at a different point is a
//! different set of shared sub-trees — the same words, different bytes.
//! The default *value* is `460000,2000,500`, and `mkspell` installs the
//! limits it names each time it runs, as `:mkspell` does.
//!
//! # The `.sug` pair
//!
//! `sal-utf8.spl` and `sal-utf8.sug` are the same dictionary with an `.aff`
//! carrying two `SAL` rules, which is the smallest input that produces a
//! `.sug` file. Those two are *not* reproducible — both carry the same
//! `time(NULL)` — so the checked-in copies have those eight bytes zeroed
//! and the case masks the same eight before comparing, after asserting the
//! two live values are equal (which is the cross-check the reader makes).
//! Regenerate them with the recipe above over `SAL n n` / `SAL e _`, then
//! zero `SN_SUGFILE`'s payload in the `.spl` and bytes 7..15 of the `.sug`.
//!
//! # What the goldens do not pin
//!
//! One region, one encoding, no affixes, no `REP`/`MAP`/`COMMON` section,
//! and a word tree too small to compress. The sections they carry are
//! `SN_CHARFLAGS`, `SN_SAL`, `SN_SUGFILE` and the three trees; every other
//! section id is covered only by the read side, against
//! `runtime/spell/en.utf-8.spl`.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use super::{BuildOptions, CompressionLimits, SpellBuilder, Spl};
use crate::host::{BuildHost, Decoder, Host, Pace, UnknownEncoding};
use crate::{
    CharTable, Dictionaries, LangEntry, REGION_ALL, SpellContext, SpellLang, Verdict, WordChars,
};

/// Nobody is waiting for these files, and nothing in them is worth a word.
#[derive(Debug)]
struct Quiet;

impl Host for Quiet {
    fn interrupted(&self) -> bool {
        false
    }
    fn poll(&self, _pace: Pace) {}
    fn error(&self, text: &str) {
        panic!("an error nobody expected: {text}");
    }
}

impl BuildHost for Quiet {
    fn warn(&self, text: &str) {
        // The `.sug` pass says what it counted this way.
        assert!(
            text.contains("umber of words"),
            "a warning nobody expected: {text}"
        );
    }
    fn note(&self, _text: &str) {}
    fn status(&self, _text: &str) {}
    fn verbose(&self) -> bool {
        false
    }
    fn decoder(&self, encoding: &[u8]) -> Result<Option<Box<dyn Decoder>>, UnknownEncoding> {
        Err(UnknownEncoding(encoding.to_owned()))
    }
}

/// An empty directory of the case's own.
fn sandbox(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nvim-spell-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the temporary directory is writable");
    dir
}

/// Make `<stem>-utf8.spl`, and the `.sug` if it wants one, out of `stem`'s
/// `.dic` and `.aff`.
fn build(stem: &Path) -> PathBuf {
    let options = BuildOptions {
        ascii: false,
        add: false,
        words: WordChars::NONE,
        table: CharTable::unicode(),
        limits: CompressionLimits::default(),
    };
    let mut out = stem.as_os_str().to_owned();
    out.push("-utf8.spl");
    let out = PathBuf::from(out);
    let mut builder = SpellBuilder::new(options, &Quiet);
    builder.read(&[stem]).expect("the inputs are good");
    builder.write(&out).expect("the directory is writable");
    if builder.wants_sug() {
        let mut lang = load(&out);
        builder
            .write_sug(&mut lang, CharTable::unicode(), &out)
            .expect("the directory is writable");
    }
    out
}

fn load(path: &Path) -> Box<SpellLang> {
    let mut lang = SpellLang::new(b"", path);
    Spl::open(path)
        .expect("the file is there")
        .read_language(&mut lang, &mut CharTable::unicode(), &Quiet)
        .expect("the file is good");
    lang
}

/// The `.spl` every case below is written against.
const GOLDEN: &[u8] = include_bytes!("fixtures/one-utf8.spl");

/// The word the golden's dictionary holds. Its `.dic` reads `1\none\n`:
/// the first line of a Hunspell dictionary is the word count, not a word.
const WORD: &str = "one";

/// The language the tree ships, read by the cases that need a real file
/// with every section in it.
const SHIPPED: &str = "runtime/spell/en.utf-8.spl";

/// The header of a `.spl`, and the id and length of each section, as far as
/// the bytes are readable. Only ever used to describe a mismatch, so it
/// stops at the first thing it cannot make sense of rather than failing.
///
/// A byte-for-byte `assert_eq!` over 424 bytes prints two hex dumps and
/// leaves the reader to find the difference; this says which *section*
/// moved, which is the question a format change actually raises.
fn describe(spl: &[u8]) -> String {
    let mut out = String::new();
    if spl.len() < 9 || &spl[..8] != b"VIMspell" {
        return format!("{} bytes, no VIMspell magic", spl.len());
    }
    out.push_str(&format!("VIMspell version {}", spl[8]));
    let mut at = 9;
    loop {
        let Some(&id) = spl.get(at) else {
            out.push_str(", truncated in the section list");
            return out;
        };
        if id == 255 {
            out.push_str(&format!(", SN_END at {at}"));
            break;
        }
        let Some(len) = spl.get(at + 2..at + 6) else {
            out.push_str(&format!(", section {id} truncated at {at}"));
            return out;
        };
        let len = u32::from_be_bytes(len.try_into().expect("four bytes")) as usize;
        out.push_str(&format!(", section {id} flags {} len {len}", spl[at + 1]));
        at += 6 + len;
    }
    out.push_str(&format!(", {} bytes of trees", spl.len() - at - 1));
    out
}

/// Every word in one of the loaded trees, in the order the tree holds them
/// (which is sorted, because the writer sorts siblings).
///
/// This is a second decoder for the in-memory shape `read_tree_node` builds
/// — `byts[n]` is the child count, the `n+1..n+1+count` bytes are the
/// children, a zero byte is a word end and its `idxs` entry the word's
/// flags, and any other byte's `idxs` entry is the child node. Walking it
/// here rather than calling `find_word` is the point: a reader that stored
/// the tree wrongly and a lookup that read it back the same wrong way would
/// agree, and this does not go through the lookup.
///
fn tree_words(byts: &[u8], idxs: &[i32]) -> Vec<String> {
    let mut out = Vec::new();
    if byts.is_empty() {
        return out;
    }
    let mut stack = vec![(0usize, Vec::<u8>::new())];
    while let Some((node, prefix)) = stack.pop() {
        let count = byts[node] as usize;
        // Reversed, so that a stack pops the children in tree order.
        for i in (0..count).rev() {
            let at = node + 1 + i;
            if byts[at] == 0 {
                out.push(String::from_utf8_lossy(&prefix).into_owned());
            } else {
                let mut deeper = prefix.clone();
                deeper.push(byts[at]);
                stack.push((usize::try_from(idxs[at]).unwrap(), deeper));
            }
        }
    }
    out
}

/// The words of a language's case-folded tree.
fn fold_words(slang: &SpellLang) -> Vec<String> {
    let (byts, idxs) = slang.fold_tree.as_slices();
    tree_words(byts, idxs)
}

/// Build the golden's inputs in `dir` and run the writer over them,
/// answering the bytes it wrote.
fn write_one_spl(dir: &Path) -> Vec<u8> {
    let stem = dir.join("Xdet");
    std::fs::write(dir.join("Xdet.dic"), "1\none\n").expect("writable");
    std::fs::write(dir.join("Xdet.aff"), "").expect("writable");
    std::fs::read(build(&stem)).expect("the writer wrote a file")
}

/// The writer's output for the fixed inputs is the checked-in golden, byte
/// for byte. A change to the format has to land here, in a diff a reviewer
/// can see, rather than only in a `.spl` nobody reads.
#[test]
#[cfg_attr(miri, ignore)] // reads and writes files
fn the_writer_reproduces_the_golden_byte_for_byte() {
    let dir = sandbox("golden");
    let written = write_one_spl(&dir);
    assert_eq!(
        written,
        GOLDEN,
        "\n  wrote  {}\n  golden {}",
        describe(&written),
        describe(GOLDEN)
    );
}

/// Twice from the same inputs is twice the same bytes: the format carries
/// no timestamp unless the affix file asks for a `.sug` file, and this one
/// does not.
#[test]
#[cfg_attr(miri, ignore)] // reads and writes files
fn the_writer_is_deterministic() {
    let dir = sandbox("deterministic");
    let first = write_one_spl(&dir);
    let second = write_one_spl(&dir);
    assert_eq!(first, second);
}

/// The header the reader refuses a file over, spelled out where a change to
/// it is visible.
#[test]
#[cfg_attr(miri, ignore)] // reads and writes files
fn the_golden_carries_the_documented_magic_and_version() {
    assert_eq!(&GOLDEN[..8], b"VIMspell");
    assert_eq!(GOLDEN[8], 50, "VIMSPELLVERSION");
    // `SN_CHARFLAGS` is the only section a plain word list produces, and it
    // carries `SNF_REQUIRED`: a reader that skipped it would fold case with
    // the wrong table, so it must refuse the file instead.
    assert_eq!(GOLDEN[9], 1, "SN_CHARFLAGS");
    assert_eq!(GOLDEN[10], 1, "SNF_REQUIRED");
    assert!(describe(GOLDEN).contains("SN_END"), "{}", describe(GOLDEN));
}

/// Round trip: the golden goes back through the reader and the word is in
/// the tree it built, and nothing else is.
#[test]
#[cfg_attr(miri, ignore)] // reads and writes files
fn the_golden_round_trips_through_the_reader() {
    let dir = sandbox("roundtrip");
    let path = dir.join("one-utf8.spl");
    std::fs::write(&path, GOLDEN).expect("writable");
    // No language name: a fresh language this case owns.
    let lp = load(&path);
    let words = fold_words(&lp);
    assert_eq!(words, vec![WORD.to_string()]);
    // The keep-case tree of a lower-case-only word list is empty.
    assert!(lp.keep_tree.as_slices().0.is_empty());
}

/// What the writer wrote is what the reader reads: the same tree comes back
/// from the bytes the writer produced in this process, not only from the
/// checked-in copy.
#[test]
#[cfg_attr(miri, ignore)] // reads and writes files
fn the_writer_and_the_reader_agree() {
    let dir = sandbox("writer-reader");
    write_one_spl(&dir);
    let path = dir.join("Xdet-utf8.spl");
    let lp = load(&path);
    assert_eq!(fold_words(&lp), vec![WORD.to_string()]);
}

/// The language the tree ships is 621,617 bytes of every section the format
/// has, and it is git-tracked — so it is a read-side golden that costs
/// nothing to keep. This is the case that would notice a section parser
/// going wrong; the 424-byte golden has only two of them.
#[test]
#[cfg_attr(miri, ignore)] // reads and writes files
fn the_shipped_english_language_loads_with_its_sections() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(SHIPPED)
        .canonicalize()
        .expect("the shipped language is in the tree");
    let lp = load(&path);
    assert_eq!(
        describe(&std::fs::read(&path).expect("the shipped language is readable")),
        "VIMspell version 50, section 0 flags 1 len 10, section 1 flags 1 len 387, \
         section 2 flags 1 len 1, section 4 flags 0 len 560, section 5 flags 0 len 858, \
         section 12 flags 0 len 12, section 13 flags 0 len 1284, section 7 flags 0 len 74, \
         section 11 flags 0 len 8, SN_END at 3257, 618359 bytes of trees"
    );

    // Each field below is one section of the file, so a section the
    // reader stopped filling in shows up here as a missing feature rather
    // than as a mis-spelled word three suites away.
    //
    // SN_REGION: the five two-letter regions, lower-cased as the reader
    // stores them, in the order the file lists them.
    let regions = std::ffi::CStr::from_bytes_until_nul(&lp.regions).expect("terminated");
    assert_eq!(regions.to_bytes(), b"usaucagbnz");
    // SN_MIDWORD, one character long.
    assert!(!lp.midword.is_empty(), "SN_MIDWORD");
    // SN_SOFO is absent and SN_SAL present, which is what makes
    // sound-folding fall to the `SAL` rules.
    assert!(!lp.sofo);
    assert!(!lp.sal.is_empty(), "SN_SAL");
    assert!(!lp.rep.is_empty(), "SN_REP");
    assert!(!lp.repsal.is_empty(), "SN_REPSAL");
    assert!(lp.has_map, "SN_MAP");
    assert!(!lp.word_counts.is_empty(), "SN_WORDS (the COMMON list)");
    // SN_SUGFILE: the timestamp a `.sug` file would have to match. There
    // is no `.sug` in the tree, so this is the only place the field is
    // seen at all.
    assert_ne!(lp.sug_time, 0, "SN_SUGFILE");
    // Sections the file does *not* carry, named so that a reader that
    // started inventing them is caught too.
    assert!(lp.info.is_none(), "no SN_INFO");
    assert_eq!(lp.prefix_count, 0, "no SN_PREFCOND");
    // The constructor's default, untouched: no SN_COMPOUND.
    assert_eq!(lp.compound_max, 254, "no SN_COMPOUND");
    assert!(!lp.no_break, "no SN_NOBREAK");
    assert!(lp.syllable.is_none(), "no SN_SYLLABLE");
    assert!(!lp.fold_tree.as_slices().0.is_empty());
    assert!(!lp.keep_tree.as_slices().0.is_empty(), "a keep-case tree");

    let words = fold_words(&lp);
    // Sorted, and only weakly: a node may carry more than one word end,
    // one per set of flags the word has (region, affix, rare), and the
    // walk reports each. That is why the two counts differ, and why
    // `find_word` loops over the zero bytes rather than taking the first.
    assert!(
        words.windows(2).all(|w| w[0] <= w[1]),
        "the tree is in sorted order"
    );
    let mut distinct = words.clone();
    distinct.dedup();
    // Both counts are goldens of their own: they change only when the
    // shipped file changes, and the shipped file is checked in.
    assert_eq!((words.len(), distinct.len()), (174_788, 171_580));
    for word in ["the", "hello", "spelling", "colour", "color"] {
        assert!(
            words.binary_search(&word.to_string()).is_ok(),
            "{word} is in the shipped word list"
        );
    }
    for word in ["asdfgh", "qwertyu"] {
        assert!(
            words.binary_search(&word.to_string()).is_err(),
            "{word} is not"
        );
    }
}

/// The tree walk above proves the bytes came back; this proves the lookup
/// agrees.
#[test]
#[cfg_attr(miri, ignore)] // reads and writes files
fn the_golden_answers_a_check() {
    let dir = sandbox("check");
    let path = dir.join("one-utf8.spl");
    std::fs::write(&path, GOLDEN).expect("writable");
    let mut dicts = Dictionaries::new();
    dicts.table = CharTable::unicode();
    let id = dicts.insert(load(&path));
    let context = SpellContext {
        langs: vec![LangEntry {
            slang: id,
            sallang: Some(id),
            replang: Some(id),
            region: REGION_ALL,
        }],
        ..SpellContext::default()
    };
    let check = |text: &str| {
        let checked = dicts.check(&context, text.as_bytes(), false);
        (checked.len, checked.verdict)
    };

    // The whole word is consumed either way, so that the caller can step
    // over a bad word as easily as a good one.
    assert_eq!(check(WORD), (3, Verdict::Good));
    assert_eq!(check("onx two"), (3, Verdict::Bad));
    // Case: the tree holds the folded word, so the capitalised form is
    // good and the mixed-case form is not.
    assert_eq!(check("One"), (3, Verdict::Good));
    assert_eq!(check("oNe"), (3, Verdict::Bad));
    assert_eq!(check(" "), (1, Verdict::NoWord));
}

/// The `.sug` pair, with the timestamp masked out.
///
/// `.sug` files are the one part of the format that is not reproducible:
/// `put_sugfile` stamps `time(NULL)` into the `.spl`'s `SN_SUGFILE` section
/// and `sug_write` writes the same value into the `.sug`, and the reader
/// cross-checks them so that a stale `.sug` is ignored rather than believed.
/// Masking the eight bytes in both files leaves everything else pinned, and
/// asserting the two unmasked values are *equal* pins the thing the mask
/// gave up.
///
/// The fixtures are the `one` dictionary again with an `.aff` that carries
/// two `SAL` rules — the smallest thing that makes a `.sug` file at all.
#[test]
#[cfg_attr(miri, ignore)] // reads and writes files
fn a_sug_file_matches_its_spl_once_the_timestamp_is_masked() {
    const SAL_SPL: &[u8] = include_bytes!("fixtures/sal-utf8.spl");
    const SAL_SUG: &[u8] = include_bytes!("fixtures/sal-utf8.sug");

    let dir = sandbox("sug");
    std::fs::write(dir.join("Xsug.dic"), "1\none\n").expect("writable");
    std::fs::write(dir.join("Xsug.aff"), "SAL n n\nSAL e _\n").expect("writable");
    let out = build(&dir.join("Xsug"));

    let mut spl = std::fs::read(&out).expect("a .spl");
    let mut sug = std::fs::read(out.with_extension("sug")).expect("a .sug");
    assert_eq!(&sug[..6], b"VIMsug", "the .sug magic");
    assert_eq!(sug[6], 1, "SUG version");

    // The `.spl`'s copy lives in the payload of section 11, which the
    // section walk finds by length rather than by a fixed offset.
    let at = sugfile_section(&spl).expect("SN_SUGFILE");
    let stamped = spl[at..at + 8].to_vec();
    assert_eq!(&sug[7..15], &stamped[..], "the two timestamps agree");
    assert_ne!(stamped, [0; 8], "and are a real time");

    spl[at..at + 8].fill(0);
    sug[7..15].fill(0);
    assert_eq!(
        spl,
        SAL_SPL,
        "\n  wrote  {}\n  golden {}",
        describe(&spl),
        describe(SAL_SPL)
    );
    assert_eq!(sug, SAL_SUG);
}

/// Where `SN_SUGFILE`'s eight timestamp bytes start in a `.spl`, by walking
/// the section list rather than assuming an offset.
fn sugfile_section(spl: &[u8]) -> Option<usize> {
    let mut at = 9;
    while *spl.get(at)? != 255 {
        let len = u32::from_be_bytes(spl.get(at + 2..at + 6)?.try_into().ok()?) as usize;
        if spl[at] == 11 {
            assert_eq!(len, 8, "SN_SUGFILE is one eight-byte time");
            return Some(at + 6);
        }
        at += 6 + len;
    }
    None
}
