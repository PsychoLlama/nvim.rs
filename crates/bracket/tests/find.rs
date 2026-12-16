//! Matches in small texts.

use bracket::{Direction, Limits, Rules, Target, Text, find_match};
use pos::{ColNr, LineNr, Pos};
use unicode::Codepoint;

const RULES: Rules<'_> = Rules {
    pairs: b"(:),{:},[:]",
    lisp: false,
    right_to_left: false,
    count_quoted: false,
    count_escaped: false,
};

fn pos(lnum: i32, col: i32) -> Pos {
    Pos {
        lnum: LineNr::new(lnum),
        col: ColNr::new(col),
        coladd: 0,
    }
}

/// Where the match is, as line and column.
fn find(
    lines: &[&str],
    from: (i32, i32),
    target: Target,
    limits: Limits,
    rules: &Rules<'_>,
) -> Option<(i32, i32)> {
    let lines: Vec<&[u8]> = lines.iter().map(|line| line.as_bytes()).collect();
    let from = pos(from.0, from.1);
    let found = find_match(&lines[..], from, target, &limits, rules);
    found.at.map(|at| (at.lnum.get(), at.col.get()))
}

fn here(lines: &[&str], from: (i32, i32)) -> Option<(i32, i32)> {
    find(lines, from, Target::Here, Limits::default(), &RULES)
}

fn bracket(byte: u8) -> Target {
    Target::Bracket(Codepoint::byte(byte))
}

#[test]
fn a_bracket_has_its_partner_both_ways() {
    let text = ["f(a, (b)", "  )"];
    assert_eq!(here(&text, (1, 1)), Some((2, 2)));
    assert_eq!(here(&text, (2, 2)), Some((1, 1)));
    // From before it, the first bracket on the line is meant.
    assert_eq!(here(&text, (1, 0)), Some((2, 2)));
    assert_eq!(here(&["plain"], (1, 0)), None);
    assert_eq!(here(&["(", "a"], (1, 0)), None);
}

#[test]
fn a_bracket_in_quotes_or_escaped_does_not_count() {
    assert_eq!(here(&["(\")\")"], (1, 0)), Some((1, 4)));
    assert_eq!(here(&["(')')"], (1, 0)), Some((1, 4)));
    assert_eq!(here(&[r"(\))"], (1, 0)), Some((1, 3)));
    let strict = Rules {
        count_quoted: true,
        count_escaped: true,
        ..RULES
    };
    let find = |line| find(&[line], (1, 0), Target::Here, Limits::default(), &strict);
    assert_eq!(find("(\")\")"), Some((1, 2)));
    assert_eq!(find(r"(\))"), Some((1, 2)));
}

#[test]
fn comments_are_skipped_when_asked() {
    let text = ["f(", "/* ( */ // (", ")"];
    let limits = |skip_comments| Limits {
        skip_comments,
        ..Limits::default()
    };
    let open = |limits| find(&text, (3, 0), bracket(b'('), limits, &RULES);
    assert_eq!(open(limits(true)), Some((1, 1)));
    assert_eq!(open(limits(false)), Some((2, 11)));
}

#[test]
fn the_walk_stops_at_its_limits() {
    let text = ["(", "", "", "x"];
    let within = |max_lines| {
        let limits = Limits {
            max_lines,
            ..Limits::default()
        };
        find(&text, (4, 0), bracket(b'('), limits, &RULES)
    };
    assert_eq!(within(3), Some((1, 0)));
    assert_eq!(within(2), None);

    let limits = Limits {
        stop_at_block: true,
        ..Limits::default()
    };
    let text = ["(", "}", "x"];
    assert_eq!(find(&text, (3, 0), bracket(b'('), limits, &RULES), None);
}

#[test]
fn a_comment_has_two_ends() {
    let text = ["a /* b", "c */ d"];
    assert_eq!(here(&text, (1, 2)), Some((2, 3)));
    assert_eq!(here(&text, (2, 3)), Some((1, 2)));
    let around = |from, past_others, direction| {
        let limits = Limits {
            direction: Some(direction),
            ..Limits::default()
        };
        find(&text, from, Target::Comment { past_others }, limits, &RULES)
    };
    assert_eq!(around((2, 0), false, Direction::Backward), Some((1, 2)));
    assert_eq!(around((2, 0), false, Direction::Forward), Some((2, 3)));
    // After the comment: it is in the way, unless any will do.
    assert_eq!(around((2, 5), false, Direction::Backward), None);
    assert_eq!(around((2, 5), true, Direction::Backward), Some((1, 2)));
}

#[test]
fn a_raw_string_ends_at_its_own_delimiter() {
    let text = ["x = R\"d(a)\" b", "c)d\" e"];
    let limits = Limits {
        direction: Some(Direction::Backward),
        ..Limits::default()
    };
    let around = |from| find(&text, from, Target::RawString, limits.clone(), &RULES);
    assert_eq!(around((2, 0)), Some((1, 4)));
    assert_eq!(around((2, 5)), None);
}

#[test]
fn directives_nest() {
    let text = ["#if a", "# if b", "#endif", "#else", "#endif"];
    assert_eq!(here(&text, (1, 0)), Some((4, 0)));
    assert_eq!(here(&text, (4, 0)), Some((5, 0)));
    assert_eq!(here(&text, (5, 0)), Some((1, 0)));
    assert_eq!(here(&text, (2, 0)), Some((3, 0)));
    let lines: Vec<&[u8]> = text.iter().map(|line| line.as_bytes()).collect();
    let found = find_match(
        &lines[..],
        pos(1, 0),
        Target::Here,
        &Limits::default(),
        &RULES,
    );
    assert!(found.linewise);
}

#[test]
fn lisp_has_comments_of_its_own() {
    let rules = Rules {
        lisp: true,
        ..RULES
    };
    let text = ["(a ; )", r"#\) )"];
    let found = find(&text, (1, 0), Target::Here, Limits::default(), &rules);
    assert_eq!(found, Some((2, 4)));
}

/// A text whose reader gives up at the first line the search moves to.
struct Impatient(&'static [&'static str]);

impl Text for Impatient {
    fn line(&self, lnum: LineNr) -> impl core::ops::Deref<Target = [u8]> {
        self.0.line(lnum)
    }

    fn line_count(&self) -> LineNr {
        self.0.line_count()
    }

    fn poll(&self) -> bool {
        true
    }
}

#[test]
fn an_interrupt_ends_the_search_at_the_next_line() {
    let find = |lines, target| {
        find_match(
            &Impatient(lines),
            pos(1, 0),
            target,
            &Limits::default(),
            &RULES,
        )
        .at
    };
    assert!(find(&["(a)"], Target::Here).is_some());
    assert!(find(&["(a", ")"], Target::Here).is_none());
    assert!(find(&["#if A", "#endif"], Target::Here).is_none());
}
