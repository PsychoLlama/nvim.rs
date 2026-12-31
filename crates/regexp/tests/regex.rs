//! The high tier: [`Regex`] over plain strings, on both engines.

#![forbid(unsafe_code)]
// A list of one match is a list of one range.
#![allow(clippy::single_range_in_vec_init)]

use core::ops::Range;

use regexp::{
    CompileError, Engine, MAGIC_ALL, MAGIC_NONE, MAGIC_OFF, MAGIC_ON, Problem, Regex, Spelled,
};

/// `pattern` compiled for the automatic choice and for each engine by name.
fn each_engine(pattern: &str) -> [Regex; 3] {
    [None, Some(Engine::Backtracking), Some(Engine::Nfa)].map(|engine| {
        Regex::builder()
            .engine(engine)
            .build(pattern)
            .unwrap_or_else(|err| panic!("{pattern:?} on {engine:?}: {err}"))
    })
}

/// Where `pattern` first matches in `text`, which every engine must agree
/// on.
#[track_caller]
fn find(pattern: &str, text: &str) -> Option<Range<usize>> {
    let [auto, bt, nfa] = each_engine(pattern).map(|re| {
        re.find(text)
            .unwrap_or_else(|err| panic!("{pattern:?} over {text:?}: {err}"))
            .map(|m| m.range())
    });
    assert_eq!(bt, nfa, "{pattern:?} over {text:?}: the engines disagree");
    assert_eq!(auto, nfa, "{pattern:?} over {text:?}: the automatic choice");
    auto
}

/// What each group of `pattern`'s first match in `text` holds, on every
/// engine.
#[track_caller]
fn groups(pattern: &str, text: &str) -> Vec<Option<String>> {
    let [auto, bt, nfa] = each_engine(pattern).map(|re| {
        let caps = re.captures(text).expect("a match that runs");
        let caps = caps.unwrap_or_else(|| panic!("{pattern:?} does not match {text:?}"));
        caps.iter()
            .map(|group| group.map(|m| String::from_utf8_lossy(m.as_bytes()).into_owned()))
            .collect::<Vec<_>>()
    });
    assert_eq!(bt, nfa, "{pattern:?} over {text:?}: the engines disagree");
    assert_eq!(auto, nfa, "{pattern:?} over {text:?}: the automatic choice");
    auto
}

#[test]
fn a_pattern_matches_or_it_does_not() {
    let re = Regex::new("b\\+").unwrap();
    assert!(re.is_match("abbbc").unwrap());
    assert!(!re.is_match("ac").unwrap());
    assert_eq!(find("b\\+", "abbbc"), Some(1..4));
    assert_eq!(find("b\\+", "ac"), None);
    assert_eq!(find("", "abc"), Some(0..0));
    assert_eq!(find("^abc$", "abc"), Some(0..3));
    assert_eq!(find("^abc$", "abcd"), None);
    // Bytes in, bytes out.
    assert_eq!(
        re.find(b"abbbc".as_slice()).unwrap().unwrap().as_bytes(),
        b"bbb"
    );
}

#[test]
fn magic_is_the_default_and_the_pattern_can_change_it() {
    // 'magic': `*` and `.` are special, `+`, `|` and `(` are not.
    assert_eq!(find("a.c*", "xabccc"), Some(1..6));
    assert_eq!(find("a+", "aa+"), Some(1..3));
    // Very magic.
    assert_eq!(find("\\v(ab|cd)+", "xabcdab!"), Some(1..7));
    assert_eq!(find("\\v<\\w+>", "  word  "), Some(2..6));
    assert_eq!(find("\\va{2,3}", "aaaa"), Some(0..3));
    // Very nomagic: only the backslash is special.
    assert_eq!(find("\\Va.b*", "axb a.b*"), Some(4..8));
    assert_eq!(find("\\V\\^a\\.b", "a-b"), Some(0..3));
    // And back again in the middle.
    assert_eq!(find("\\Va.\\vb+", "a.bbb"), Some(0..5));
    assert_eq!(find("\\Mab*", "ab*"), Some(0..3));
    assert_eq!(find("\\mab*", "abbb"), Some(0..4));
}

#[test]
fn the_builder_sets_the_magic_level() {
    let with = |level, pattern: &str| {
        let re = Regex::builder().magic(level).build(pattern).unwrap();
        move |text: &str| re.find(text).unwrap().map(|m| m.range())
    };
    assert_eq!(with(MAGIC_ALL, "(ab)+")("xabab"), Some(1..5));
    assert_eq!(with(MAGIC_ON, "(ab)*")("(ab)))"), Some(0..6));
    assert_eq!(with(MAGIC_OFF, "a.b*")("axb a.b*"), Some(4..8));
    assert_eq!(with(MAGIC_OFF, "a\\.b\\*")("axbb"), Some(0..4));
    assert_eq!(with(MAGIC_NONE, "^a")("b^a"), Some(1..3));
    // The pattern still has the last word.
    assert_eq!(with(MAGIC_NONE, "\\va+")("caat"), Some(1..3));
    assert_eq!(
        Regex::builder()
            .magic(MAGIC_ALL)
            .build("a+")
            .unwrap()
            .as_cstr(),
        c"\\va+"
    );
}

#[test]
fn case_is_the_callers_unless_the_pattern_says() {
    assert_eq!(find("foo", "FOO foo"), Some(4..7));
    assert_eq!(find("\\cfoo", "FOO foo"), Some(0..3));
    assert_eq!(find("fo\\co", "FOO foo"), Some(0..3));
    for engine in [None, Some(Engine::Backtracking), Some(Engine::Nfa)] {
        let build = |pattern: &str| {
            Regex::builder()
                .ignore_case(true)
                .engine(engine)
                .build(pattern)
                .unwrap()
        };
        assert_eq!(build("foo").find("FOO foo").unwrap().unwrap().range(), 0..3);
        assert_eq!(
            build("\\Cfoo").find("FOO foo").unwrap().unwrap().range(),
            4..7
        );
        // Folding is Unicode's.
        assert!(build("straße").is_match("STRAßE").unwrap());
        assert!(build("[α-ω]\\+").is_match("ΑΒΓ").unwrap());
        assert!(build("x\\(É\\|é\\)").is_match("XÉ").unwrap());
        // Upstream's backtracking engine misses a literal that starts with
        // a multibyte character in the other case; the NFA engine finds it.
        if engine != Some(Engine::Backtracking) {
            assert!(build("ÉCOLE").is_match("école").unwrap());
        }
    }
}

#[test]
fn zs_and_ze_move_the_ends_of_the_match() {
    assert_eq!(find("foo\\zsbar", "foobar"), Some(3..6));
    assert_eq!(find("foo\\zebar", "foobar"), Some(0..3));
    assert_eq!(find("foo\\zsbar\\zebaz", "xfoobarbaz"), Some(4..7));
    assert_eq!(find("foo\\zsbar", "foo bar"), None);
    // The groups keep their own ends.
    assert_eq!(
        groups("\\(f\\)oo\\zs\\(b\\)ar", "foobar")[..3],
        [
            Some("bar".to_owned()),
            Some("f".to_owned()),
            Some("b".to_owned())
        ]
    );
}

#[test]
fn groups_are_numbered_and_referred_back_to() {
    let found = groups("\\(\\a\\+\\) \\(\\d\\+\\)\\(x\\)\\=", "go west 42 now");
    assert_eq!(found.len(), 10);
    assert_eq!(found[0].as_deref(), Some("west 42"));
    assert_eq!(found[1].as_deref(), Some("west"));
    assert_eq!(found[2].as_deref(), Some("42"));
    // An optional group the match did not go through.
    assert_eq!(found[3].as_deref().unwrap_or(""), "");
    assert_eq!(found[4], None);

    assert_eq!(
        find("\\(\\a\\+\\) \\1", "say hello hello twice"),
        Some(4..15)
    );
    assert_eq!(find("\\(\\a\\+\\) \\1", "say hello world"), None);
    assert_eq!(find("\\v(a|b)\\1", "abba"), Some(1..3));
    assert_eq!(find("\\v(.)(.)\\2\\1", "xabbay"), Some(1..5));
    // A back-reference follows 'ignorecase' too.
    assert_eq!(find("\\c\\(ab\\)-\\1", "ab-AB"), Some(0..5));
    // Non-capturing groups take no number.
    assert_eq!(
        groups("\\%(a\\)\\(b\\)", "ab")[..2],
        [Some("ab".to_owned()), Some("b".to_owned())]
    );
}

#[test]
fn a_character_is_a_character_however_many_bytes() {
    assert_eq!(find("a.c", "xaéc"), Some(1..5));
    assert_eq!(find("é\\+", "caféé!"), Some(3..7));
    assert_eq!(find("[à-ü]\\+", "xéàüy"), Some(1..7));
    assert_eq!(find("[^a-z]", "abc漢d"), Some(3..6));
    assert_eq!(find("\\%u6f22", "abc漢d"), Some(3..6));
    assert_eq!(find("\\v^.{3}$", "日本語"), Some(0..9));
    assert_eq!(find("語$", "日本語"), Some(6..9));
    // A look-behind steps back by characters, not bytes.
    assert_eq!(find("\\(本\\)\\@<=語", "日本語"), Some(6..9));
    assert_eq!(find("\\(日\\)\\@<!語", "日本語"), Some(6..9));
    // Bytes that are not UTF-8 are characters of their own.
    let re = Regex::new("a.b").unwrap();
    assert_eq!(
        re.find(b"xa\xffb".as_slice()).unwrap().unwrap().range(),
        1..4
    );
}

#[test]
fn combining_characters_go_with_their_base() {
    // e + U+0301 is one character to `.`, and to a count.
    let e_acute = "e\u{301}";
    assert_eq!(find("^.$", e_acute), Some(0..3));
    assert_eq!(find("\\v^.{2}$", "e\u{301}x"), Some(0..4));
    assert_eq!(find("x.y", "xe\u{301}\u{308}y"), Some(0..7));
    // A base character in the pattern does not match one that carries a
    // mark, unless `\Z` says to ignore marks.
    assert_eq!(find("cafe$", "cafe\u{301}"), None);
    assert_eq!(find("cafe\u{301}$", "cafe\u{301}"), Some(0..6));
    assert_eq!(find("\\Zcafe\u{301}", "cafe"), Some(0..4));
    // (Upstream's two engines disagree about what follows a base character
    // matched that way -- the backtracking engine leaves its marks
    // unconsumed -- so this asks the NFA engine.)
    let nfa = Regex::builder()
        .engine(Some(Engine::Nfa))
        .build("\\Zcafe$")
        .unwrap();
    assert_eq!(nfa.find("cafe\u{301}").unwrap().unwrap().range(), 0..6);
    // A mark on its own is found on its base.
    assert_eq!(find("\u{301}", "cafe\u{301}"), Some(3..6));
    // `\%C` skips whatever marks follow.
    assert_eq!(find("e\\%Cx", "e\u{301}x"), Some(0..4));
}

#[test]
fn a_line_break_in_the_subject_is_a_character() {
    assert_eq!(find("a\\nb", "a\nb"), Some(0..3));
    assert_eq!(find("a\\_.b", "a\nb"), Some(0..3));
    assert_eq!(find("a.b", "a\nb"), Some(0..3));
    assert_eq!(find("\\_s\\+", "a \n b"), Some(1..4));
    // The subject is one line: `^` and `$` are its two ends.
    assert_eq!(find("^b", "a\nb"), None);
    assert_eq!(find("b$", "a\nb"), Some(2..3));
}

#[test]
fn the_backtracking_engine_takes_what_the_nfa_compiler_declines() {
    // A wide bound is not worth its states: under the automatic choice the
    // NFA compiler declines it.
    let pattern = "x\\{2,600}y";
    let re = Regex::new(pattern).unwrap();
    assert_eq!(re.engine(), Engine::Backtracking);
    assert_eq!(re.find("axxxxy").unwrap().unwrap().range(), 1..6);
    assert!(!re.is_match("axy").unwrap());
    // Named, either engine takes it.
    assert_eq!(find(pattern, "axxxxy"), Some(1..6));
    // An ordinary pattern stays with the NFA engine.
    assert_eq!(Regex::new("x\\{2,6}y").unwrap().engine(), Engine::Nfa);
}

#[test]
fn the_backtracking_engine_takes_over_a_match_too_expensive_for_the_nfa() {
    // The NFA engine gives up after a hundred thousand positions of one
    // attempt, when it was not asked for by name.
    let mut text = "a".repeat(100_100);
    text.push('b');
    let re = Regex::new("a*b").unwrap();
    assert_eq!(re.engine(), Engine::Nfa);
    assert_eq!(re.find(&text).unwrap().unwrap().range(), 0..text.len());
    assert_eq!(re.engine(), Engine::Backtracking);
    // And it stays there.
    assert_eq!(re.find("xaab").unwrap().unwrap().range(), 1..4);
    // By name, the NFA engine sees it through.
    let re = Regex::builder()
        .engine(Some(Engine::Nfa))
        .build("a*b")
        .unwrap();
    assert_eq!(re.find(&text).unwrap().unwrap().range(), 0..text.len());
    assert_eq!(re.engine(), Engine::Nfa);
}

#[test]
fn the_pattern_can_name_its_engine() {
    assert_eq!(
        Regex::new("\\%#=1ab").unwrap().engine(),
        Engine::Backtracking
    );
    assert_eq!(Regex::new("\\%#=2ab").unwrap().engine(), Engine::Nfa);
    let re = Regex::builder()
        .engine(Some(Engine::Backtracking))
        .build("\\%#=0ab")
        .unwrap();
    assert_eq!(re.engine(), Engine::Nfa);
    assert_eq!(re.as_cstr(), c"ab");
    assert!(re.is_match("cab").unwrap());
    // Anywhere else it is refused.
    assert!(matches!(
        Regex::new("a\\%#=1b"),
        Err(CompileError::EngineNotAtStart(b'1'))
    ));
}

#[test]
fn every_match_is_found_once() {
    let ranges = |pattern: &str, text: &str| {
        let [auto, bt, nfa] = each_engine(pattern).map(|re| {
            re.find_iter(text)
                .map(|m| m.map(|m| m.range()))
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
        });
        assert_eq!(bt, nfa, "{pattern:?} over {text:?}");
        assert_eq!(auto, nfa, "{pattern:?} over {text:?}");
        auto
    };
    assert_eq!(ranges("\\d\\+", "a1b22c333"), [1..2, 3..5, 6..9]);
    assert_eq!(ranges("x", "abc"), []);
    // Empty matches: everywhere but where the last match ended.
    assert_eq!(ranges("x*", "xab"), [0..1, 2..2, 3..3]);
    assert_eq!(ranges("x*", ""), [0..0]);
    assert_eq!(ranges("", "aé"), [0..0, 1..1, 3..3]);
    assert_eq!(ranges("^", "ab"), [0..0]);
    assert_eq!(ranges("$", "ab"), [2..2]);
    // A look-behind sees what an earlier match consumed.
    assert_eq!(ranges("\\(a\\)\\@<=b", "abab"), [1..2, 3..4]);
    assert_eq!(ranges("a\\zsb", "abab"), [1..2, 3..4]);

    let re = Regex::new("\\(\\a\\)\\(\\d\\)").unwrap();
    let pairs: Vec<_> = re
        .captures_iter("a1 b2")
        .map(|caps| {
            let caps = caps.unwrap();
            (
                caps.get(1).unwrap().as_bytes().to_vec(),
                caps.get(2).unwrap().start(),
            )
        })
        .collect();
    assert_eq!(pairs, [(b"a".to_vec(), 1), (b"b".to_vec(), 4)]);
}

#[test]
fn a_bad_pattern_says_why() {
    let err = Regex::new("\\(a").unwrap_err();
    assert!(matches!(
        err,
        CompileError::UnmatchedGroup(Spelled::Escaped)
    ));
    assert_eq!(err.to_string(), "E54: Unmatched \\(");
    let err = Regex::new("\\v(a").unwrap_err();
    assert!(matches!(err, CompileError::UnmatchedGroup(Spelled::Bare)));
    assert_eq!(err.to_string(), "E54: Unmatched (");
    assert_eq!(
        Regex::new("a\\{2,x}").unwrap_err().to_string(),
        "E554: Syntax error in \\{...}"
    );
    assert_eq!(
        Regex::builder()
            .engine(Some(Engine::Backtracking))
            .build("a**")
            .unwrap_err()
            .to_string(),
        "E61: Nested *"
    );
    assert_eq!(
        Regex::builder()
            .engine(Some(Engine::Backtracking))
            .build("\\(a\\)\\2")
            .unwrap_err()
            .to_string(),
        "E65: Illegal back reference"
    );
    // There is no previous substitute string for `~` to stand for.
    assert!(matches!(
        Regex::new("a~"),
        Err(CompileError::NoPreviousSubstitute)
    ));
    assert_eq!(
        Regex::new("a~").unwrap_err().to_string(),
        "E33: No previous substitute regular expression"
    );
    // Every refusal that has a message has a distinct one.
    assert_eq!(CompileError::Declined.to_string(), "");
    assert_eq!(
        regexp::render_error!(CompileError::Nested(Spelled::Escaped, b'+'), format),
        "E62: Nested \\+"
    );
}

#[test]
fn a_match_over_its_memory_limit_is_an_error() {
    // Each character the group takes is a frame the backtracker keeps.
    let text = "ab".repeat(20_000);
    let re = Regex::builder()
        .engine(Some(Engine::Backtracking))
        .max_pattern_kb(1)
        .build("\\(a\\|b\\)*[cd]")
        .unwrap();
    let err = re.is_match(&text).unwrap_err();
    assert_eq!(err.problem(), Problem::OutOfMemory);
    assert!(!err.to_string().is_empty());
    // With room, it is just no match.
    let re = Regex::builder()
        .engine(Some(Engine::Backtracking))
        .max_pattern_kb(100_000)
        .build("^\\(a\\|b\\)*[cd]")
        .unwrap();
    assert!(!re.is_match(&text).unwrap());
}

#[test]
fn a_nul_ends_the_pattern_and_the_subject() {
    let re = Regex::new("ab\0cd").unwrap();
    assert_eq!(re.as_cstr(), c"ab");
    assert!(re.is_match("xab").unwrap());
    let re = Regex::new("b$").unwrap();
    assert_eq!(re.find("ab\0cb").unwrap().unwrap().range(), 1..2);
}

#[test]
fn the_plain_host_knows_ascii_words_and_no_editor() {
    // Letters, digits and `_`; past Latin-1, what Unicode calls a word.
    assert_eq!(find("\\<\\k\\+\\>", "  hello_1 x"), Some(2..9));
    assert_eq!(find("\\k\\+", "-hλllo-"), Some(1..7));
    assert_eq!(find("\\k\\+", "-hé-"), Some(1..2));
    assert_eq!(find("\\i\\+", "-ab_1.c"), Some(1..5));
    assert_eq!(find("\\f\\+", " /usr/lib-x.so "), Some(1..14));
    assert_eq!(find("\\p\\+", "\x01ab\x02"), Some(1..3));
    assert_eq!(find("\\u\\l\\+", "an Élan"), None);
    assert_eq!(find("[[:upper:]][[:lower:]]\\+", "an Élan"), Some(3..8));
    // Virtual columns: a tab every eight.
    assert_eq!(find("\\%9vx", "x\tx"), Some(2..3));
    assert_eq!(find("\\%3cx", "xxxx"), Some(2..3));
    // No cursor, no marks, no Visual area.
    assert_eq!(find("\\%#a", "a"), None);
    assert_eq!(find("\\%Va", "a"), None);
    assert_eq!(find("\\%'ma", "a"), None);
}

#[test]
fn a_regex_can_be_cloned_and_each_thread_compiles_its_own() {
    let re = Regex::new("a\\+").unwrap();
    let copy = re.clone();
    assert_eq!(copy.find("baa").unwrap().unwrap().range(), 1..3);
    assert_eq!(re.find("baa").unwrap().unwrap().range(), 1..3);
    // The backtracker's working state is the thread's.
    let handles: Vec<_> = (0..4)
        .map(|_| {
            std::thread::spawn(|| {
                let re = Regex::builder()
                    .engine(Some(Engine::Backtracking))
                    .build("\\(a\\|b\\)\\+c")
                    .unwrap();
                (0..200).all(|_| re.find("xabbac").unwrap().map(|m| m.range()) == Some(1..6))
            })
        })
        .collect();
    assert!(handles.into_iter().all(|handle| handle.join().unwrap()));
}

/// A match started from inside another one -- a host answering a question
/// by matching something itself -- gets working state of its own.
#[test]
fn a_host_may_match_while_it_is_being_asked() {
    use regexp::{
        ColNr, CursorAt, Env, GroupSlots, Host, LPos, LineNr, MatchSetup, PlainHost, RE_MAGIC,
        RE_STRING, RegCompiler, RegExec, bt_regcomp, bt_regexec,
    };
    use unicode::{Codepoint, WordSet};

    /// A plain host whose interruption check runs a backtracking match.
    #[derive(Debug)]
    struct Nosy {
        plain: PlainHost,
        inner: Regex,
        asked: core::cell::Cell<u32>,
    }
    impl Env for Nosy {
        fn words(&self) -> WordSet {
            self.plain.words()
        }
        fn is_ident(&self, c: Codepoint) -> bool {
            self.plain.is_ident(c)
        }
        fn is_fname(&self, c: Codepoint) -> bool {
            self.plain.is_fname(c)
        }
        fn is_print(&self, c: Codepoint) -> bool {
            self.plain.is_print(c)
        }
        fn to_upper(&self, c: Codepoint) -> Codepoint {
            self.plain.to_upper(c)
        }
        fn to_lower(&self, c: Codepoint) -> Codepoint {
            self.plain.to_lower(c)
        }
        fn collection_backslash_literal(&self) -> bool {
            false
        }
        fn cursor_at(&self) -> CursorAt {
            CursorAt::default()
        }
        fn previous_substitute(&self) -> Option<Vec<u8>> {
            None
        }
        fn is_upper(&self, c: Codepoint) -> bool {
            self.plain.is_upper(c)
        }
        fn is_lower(&self, c: Codepoint) -> bool {
            self.plain.is_lower(c)
        }
        fn joins(&self, _: Codepoint, _: Codepoint) -> bool {
            false
        }
    }
    impl Host for Nosy {
        fn line(&self, lnum: LineNr) -> &[u8] {
            self.plain.line(lnum)
        }
        fn line_count(&self) -> LineNr {
            self.plain.line_count()
        }
        fn cursor(&self) -> Option<LPos> {
            None
        }
        fn virtual_col(&self, lnum: Option<LineNr>, line: &[u8], col: ColNr) -> ColNr {
            self.plain.virtual_col(lnum, line, col)
        }
        fn tabstop(&self) -> i64 {
            8
        }
        fn mark(&self, _: u8) -> Option<LPos> {
            None
        }
        fn in_visual(&self, _: LineNr, _: ColNr, _: &[u8]) -> bool {
            false
        }
        fn interrupted(&self) -> bool {
            self.asked.set(self.asked.get() + 1);
            assert_eq!(
                self.inner.find("xx aab").unwrap().map(|m| m.range()),
                Some(3..6)
            );
            false
        }
        fn breakcheck(&self) {}
        fn has_deadline(&self) -> bool {
            false
        }
        fn deadline_passed(&self) -> bool {
            false
        }
        fn max_pattern_kb(&self) -> i64 {
            1000
        }
        fn report(&self, problem: Problem) {
            panic!("{problem:?}");
        }
    }

    let host = Nosy {
        plain: PlainHost::new(),
        inner: Regex::builder()
            .engine(Some(Engine::Backtracking))
            .build("\\(a\\|b\\)\\+$")
            .unwrap(),
        asked: core::cell::Cell::new(0),
    };
    let program = bt_regcomp(&mut RegCompiler::new(
        c"\\(x\\|y\\)\\+z\\(1\\|2\\)\\{3}",
        RE_MAGIC | RE_STRING,
        &host,
        0,
    ))
    .unwrap();
    let slots = GroupSlots::new();
    let setup = MatchSetup {
        host: &host,
        ic: false,
        nobreak: false,
        ext_in: None,
        ext_out: None,
        zslots: None,
    };
    let exec = RegExec::for_string(setup, b"xy xyxyz121 \0", false, LineNr::ZERO, &slots);
    assert_eq!(bt_regexec(exec.rex(), &program, ColNr::ZERO).get(), 1);
    assert_eq!(
        (exec.start(0).col, exec.end(0).col),
        (ColNr::new(3), ColNr::new(11))
    );
    assert_eq!(exec.end(1).col, ColNr::new(7));
    assert!(host.asked.get() > 0, "the host was never asked");
}

#[test]
fn strict_refuses_an_unclosed_collection() {
    assert!(Regex::new("a[b").is_ok());
    assert!(Regex::builder().strict(true).build("a[b").is_err());
    assert!(Regex::builder().strict(true).build("a[b]").is_ok());
}

#[test]
fn a_c_string_is_matched_in_place() {
    let re = Regex::new("b$").expect("a good pattern");
    assert_eq!(re.is_match_cstr(c"ab"), Ok(true));
    assert_eq!(re.is_match_cstr(c"ba"), Ok(false));
}

/// Each of these characters has the low byte of an operator: `=`, `(`, `^`,
/// `s` and `l`.
#[test]
fn a_wide_character_is_no_operator() {
    let patterns = [
        "a\\@\u{13d}",
        "a\\@<\u{13d}",
        "\\%\u{128}",
        "\\_\u{15e}",
        "\\z\u{173}",
        "\\%23\u{16c}",
    ];
    for engine in [None, Some(Engine::Backtracking), Some(Engine::Nfa)] {
        for pattern in patterns {
            let built = Regex::builder().engine(engine).build(pattern);
            assert!(built.is_err(), "{pattern:?} on {engine:?}");
        }
    }
}
