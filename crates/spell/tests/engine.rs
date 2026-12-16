//! The engine through its public interface alone: word lists in, answers out.

#![cfg(not(miri))]

use std::path::PathBuf;

use spell::dump::{MatchCase, Query};
use spell::file::{BuildOptions, CompressionLimits, SpellBuilder, Spl};
use spell::host::{BuildHost, Decoder, Host, Pace, UnknownEncoding};
use spell::suggest::{Method, Request, Search};
use spell::{
    CharTable, Dictionaries, LangEntry, REGION_ALL, SpellContext, SpellLang, Verdict, WordChars,
};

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
    fn warn(&self, _text: &str) {}
    fn note(&self, _text: &str) {}
    fn status(&self, _text: &str) {}
    fn verbose(&self) -> bool {
        false
    }
    fn decoder(&self, encoding: &[u8]) -> Result<Option<Box<dyn Decoder>>, UnknownEncoding> {
        Err(UnknownEncoding(encoding.to_owned()))
    }
}

/// Build the dictionary `aff` and `dic` describe, and load it.
fn language(name: &str, aff: &str, dic: &str) -> (Dictionaries, SpellContext) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the target directory is writable");
    let stem = dir.join("words");
    std::fs::write(dir.join("words.aff"), aff).expect("writable");
    std::fs::write(dir.join("words.dic"), dic).expect("writable");
    let path = dir.join("words.utf-8.spl");

    let options = BuildOptions {
        ascii: false,
        add: false,
        words: WordChars::NONE,
        table: CharTable::unicode(),
        limits: CompressionLimits::default(),
    };
    let mut builder = SpellBuilder::new(options, &Quiet);
    builder.read(&[&stem]).expect("the inputs are good");
    builder.write(&path).expect("the directory is writable");

    let mut dicts = Dictionaries::new();
    let mut table = CharTable::unicode();
    let mut lang = SpellLang::new(b"words", &path);
    Spl::open(&path)
        .expect("the file is there")
        .read_language(&mut lang, &mut table, &Quiet)
        .expect("the file is good");
    dicts.table = table;
    let id = dicts.insert(lang);
    let mut langs = vec![LangEntry {
        slang: id,
        sallang: None,
        replang: None,
        region: REGION_ALL,
    }];
    dicts.lend_tables(&mut langs);
    let context = SpellContext {
        langs,
        ..SpellContext::default()
    };
    (dicts, context)
}

fn words(dicts: &Dictionaries, context: &SpellContext, query: Query<'_>) -> Vec<String> {
    let mut found = Vec::new();
    for lang in &context.langs {
        dicts
            .dump(context, lang, query, &Quiet, &mut |word| {
                found.push(String::from_utf8_lossy(word).into_owned());
            })
            .expect("the trees are sound");
    }
    found.sort();
    found
}

const AFF: &str = "SET UTF-8\nBAD !\nRARE ?\nPFXPOSTPONE\nPFX P Y 1\nPFX P 0 un .\n";

#[test]
fn affixes_and_marks_decide_a_check() {
    let (dicts, context) = language("check", AFF, "4\nhappy/P\nteh/!\nyclept/?\nMcCoy\n");
    let verdict = |text: &str| dicts.check(&context, text.as_bytes(), false).verdict;
    assert_eq!(verdict("happy"), Verdict::Good);
    assert_eq!(verdict("unhappy"), Verdict::Good);
    assert_eq!(verdict("teh"), Verdict::Bad);
    assert_eq!(verdict("yclept"), Verdict::Rare);
    assert_eq!(verdict("McCoy"), Verdict::Good);
    assert_eq!(verdict("mccoy"), Verdict::Bad);
}

#[test]
fn a_dump_lists_words_as_a_word_list_has_them() {
    let (dicts, context) = language("dump", AFF, "4\nhappy/P\nteh/!\nyclept/?\nMcCoy\n");
    let list = Query::List {
        regions: false,
        counts: false,
    };
    assert_eq!(
        words(&dicts, &context, list),
        ["McCoy", "happy", "teh/!", "unhappy", "yclept/?"]
    );
}

#[test]
fn a_dump_completes_in_the_case_of_the_start() {
    let (dicts, context) = language("complete", "SET UTF-8\n", "3\nhello\nhelp\nworld\n");
    let starting =
        |start: &str, case| words(&dicts, &context, Query::Starting(start.as_bytes(), case));
    assert_eq!(starting("hel", MatchCase::Respect), ["hello", "help"]);
    assert_eq!(starting("Hel", MatchCase::Respect), ["Hello", "Help"]);
    assert_eq!(starting("HEL", MatchCase::Respect), ["HELLO", "HELP"]);
    assert_eq!(starting("HEL", MatchCase::Ignore), ["hello", "help"]);
    assert_eq!(starting("x", MatchCase::Ignore), [""; 0]);
}

fn suggestions(dicts: &Dictionaries, context: &SpellContext, bad: &str) -> Search {
    let request = Request {
        text: bad.as_bytes(),
        len: 0,
        sallang: None,
        max: 5,
        ban: true,
        need_cap: false,
    };
    Search::new(dicts, context.clone(), &request).expect("the text is not empty")
}

#[test]
fn a_search_puts_the_nearest_word_first() {
    let (dicts, context) = language("suggest", "SET UTF-8\n", "3\nhello\nhelp\nworld\n");
    let mut search = suggestions(&dicts, &context, "helo");
    search.search(&dicts, &Quiet, Method::Fast, 0);
    search.finish_search(&dicts);
    let found = search.suggestions();
    let found: Vec<_> = found.iter().map(|s| search.replacement(s)).collect();
    assert_eq!(found, [b"hello".to_vec(), b"help".to_vec()]);
}

/// A `'spellsuggest'` file may name a word longer than any a tree holds.
#[test]
fn an_offered_word_longer_than_any_is_cut() {
    let (dicts, context) = language("long", "SET UTF-8\n", "1\nhello\n");
    let mut search = suggestions(&dicts, &context, "helo");
    let line = format!("helo/{}", "x".repeat(1000));
    search.offer_line(&dicts, line.as_bytes());
    search.settle(&dicts);
    for found in search.suggestions() {
        assert!(found.word_bytes().len() < spell::MAXWLEN);
    }
}
