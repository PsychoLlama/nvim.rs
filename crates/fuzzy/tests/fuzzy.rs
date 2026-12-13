//! The scorer through its public surface.

use fuzzy::{CharClass, Found, MAX_LEN, Mode, Unicode, find, find_into, find_str, placed_len};
use unicode::Codepoint;

fn points(s: &str) -> Vec<Codepoint> {
    s.chars().map(Codepoint::from).collect()
}

fn score(haystack: &str, pattern: &str) -> Option<i32> {
    find_str(&Unicode, haystack, pattern, Mode::Sequence).map(|found| found.score)
}

fn positions(haystack: &str, pattern: &str, mode: Mode) -> Option<Vec<u32>> {
    find_str(&Unicode, haystack, pattern, mode).map(|found| found.positions)
}

#[test]
fn every_pattern_character_must_appear_in_order() {
    assert!(score("foobar", "fbr").is_some());
    assert!(score("foobar", "rbf").is_none());
    assert!(score("foobar", "fooz").is_none());
    assert!(score("fo", "foo").is_none());
}

#[test]
fn a_lowercase_pattern_matches_either_case_and_an_uppercase_one_only_its_own() {
    assert!(score("FooBar", "fb").is_some());
    assert!(score("foobar", "FB").is_none());
    assert!(score("ÉCOLE", "é").is_some());
}

#[test]
fn the_same_string_ignoring_case_scores_highest() {
    assert_eq!(score("Makefile", "makefile"), Some(i32::MAX));
    assert!(score("Makefile.am", "makefile").unwrap() < i32::MAX);
}

#[test]
fn where_a_character_stands_earns_a_bonus() {
    // After a path separator beats after a word separator beats after a dot
    // beats mid-word.
    let slash = score("a/b", "b").unwrap();
    let word = score("a_b", "b").unwrap();
    let dot = score("a.b", "b").unwrap();
    let inner = score("aab", "b").unwrap();
    assert!(slash > word && word > dot && dot > inner);
    // The capital of a CamelCase half is between a word start and a dot.
    let capital = score("aB", "b").unwrap();
    assert!(word > capital && capital > dot);
    // The scores themselves, as Vim reports them.
    assert_eq!((slash, word, capital, dot), (890, 790, 695, 590));
}

#[test]
fn consecutive_characters_beat_scattered_ones() {
    assert!(score("xfoox", "foo").unwrap() > score("xfxoxo", "foo").unwrap());
}

#[test]
fn a_leading_gap_costs_less_than_an_inner_one() {
    assert_eq!(score("ab", "b"), Some(-5));
    assert!(score("xxab", "ab").unwrap() > score("axxb", "ab").unwrap());
}

#[test]
fn positions_are_character_indexes() {
    assert_eq!(
        positions("src/FooBar.rs", "fb", Mode::Words),
        Some(vec![4, 7])
    );
    assert_eq!(
        positions("日本語のテキスト", "語キ", Mode::Words),
        Some(vec![2, 5])
    );
    assert_eq!(positions("same", "SAME", Mode::Words), None);
    assert_eq!(
        positions("same", "same", Mode::Words),
        Some(vec![0, 1, 2, 3])
    );
}

#[test]
fn words_match_independently_and_all_must_match() {
    assert_eq!(
        positions("foo bar baz", "baz foo", Mode::Words),
        Some(vec![8, 9, 10, 0, 1, 2])
    );
    assert_eq!(positions("foo bar baz", "baz qux", Mode::Words), None);
    // As one sequence the order matters, and the space is a character.
    assert_eq!(positions("foo bar baz", "baz foo", Mode::Sequence), None);
    assert_eq!(
        positions("foo bar baz", "o b", Mode::Sequence),
        Some(vec![2, 3, 4])
    );
    // The words' scores add.
    let both = find_str(&Unicode, "foo bar", "foo bar", Mode::Words).unwrap();
    let one = find_str(&Unicode, "foo bar", "foo", Mode::Words).unwrap();
    assert!(both.score > one.score);
}

#[test]
fn a_pattern_of_nothing_matches_everything_with_no_score() {
    let nothing = Found {
        score: 0,
        positions: vec![],
    };
    assert_eq!(
        find_str(&Unicode, "any", "", Mode::Words),
        Some(nothing.clone())
    );
    assert_eq!(
        find_str(&Unicode, "any", " \t ", Mode::Words),
        Some(nothing)
    );
    // One sequence of nothing matches nothing.
    assert_eq!(find_str(&Unicode, "any", "", Mode::Sequence), None);
}

#[test]
fn placed_len_counts_what_a_match_reports() {
    assert_eq!(placed_len(&points("ab cd"), Mode::Words), 4);
    assert_eq!(placed_len(&points("ab cd"), Mode::Sequence), 5);
    assert_eq!(
        placed_len(&points(&"a".repeat(MAX_LEN + 5)), Mode::Words),
        MAX_LEN
    );
}

#[test]
fn find_into_rejects_a_word_that_would_not_fit() {
    let mut room = [u32::MAX; 4];
    let found = find_into(
        &Unicode,
        &points("foo bar baz"),
        &points("baz foo"),
        Mode::Words,
        &mut room,
    );
    // After "baz" one position is left, and "foo" needs three.
    assert_eq!(found, None);
    let mut room = [u32::MAX; 6];
    let found = find_into(
        &Unicode,
        &points("foo bar baz"),
        &points("baz foo"),
        Mode::Words,
        &mut room,
    );
    assert_eq!(found.map(|(_, filled)| filled), Some(6));
    assert_eq!(room, [8, 9, 10, 0, 1, 2]);
}

#[test]
fn text_past_the_limit_is_not_looked_at() {
    let long = format!("{}b", "a".repeat(MAX_LEN));
    // The `b` is past the limit: in order, but unscored, so rejected.
    assert_eq!(score(&long, "b"), None);
    assert!(score(&long, "a").unwrap() > i32::MIN + 1);
    // Truncated to the needle's length, but not the needle: no false
    // perfect match.
    let x_long = format!("x{}", "a".repeat(MAX_LEN));
    assert_eq!(score(&x_long, &"a".repeat(MAX_LEN)), None);
}

#[test]
fn summed_scores_saturate() {
    let pattern = ["same"; 3].join(" ");
    let found = find_str(&Unicode, "same", &pattern, Mode::Words).unwrap();
    assert_eq!(found.score, i32::MAX);
}

/// A class under which nothing is a word and nothing has case.
struct Inert;

impl CharClass for Inert {
    fn to_upper(&self, c: Codepoint) -> Codepoint {
        c
    }
    fn to_lower(&self, c: Codepoint) -> Codepoint {
        c
    }
    fn is_word(&self, _c: Codepoint) -> bool {
        false
    }
}

#[test]
fn the_class_decides_case_and_words() {
    let find = |class: &dyn Fn(&str, &str) -> Option<Found>, h, p| class(h, p).map(|f| f.score);
    let inert = |h: &str, p: &str| find_str(&Inert, h, p, Mode::Sequence);
    let unicode = |h: &str, p: &str| find_str(&Unicode, h, p, Mode::Sequence);
    // No case: a lowercase pattern no longer finds a capital.
    assert_eq!(find(&inert, "aB", "b"), None);
    // No words: a letter past Latin-1 after a separator earns nothing.
    assert!(find(&unicode, "a/語", "語") > find(&inert, "a/語", "語"));
    // ASCII letters and digits earn it whatever the class says.
    assert_eq!(find(&inert, "a/b", "b"), find(&unicode, "a/b", "b"));
}

#[test]
fn find_takes_codepoints_however_they_were_decoded() {
    // A caller that folds a composing character into its base passes one
    // codepoint for the pair, and positions count what it passed.
    let folded = points("ae\u{301}x");
    let folded: Vec<Codepoint> = folded.into_iter().filter(|&c| c != '\u{301}').collect();
    let found = find(&Unicode, &folded, &points("x"), Mode::Words).unwrap();
    assert_eq!(found.positions, [2]);
}
