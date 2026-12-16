//! Whole formats, for a host that says little.

use std::cell::RefCell;

use statusline::{
    Click, Column, Highlight, Host, Invalid, Item, Layer, Layout, Line, Side, Value, check, expand,
};

/// Evaluates nothing but the names in it, and takes every character to be one
/// cell, but for those from U+3000 on.
#[derive(Default)]
struct Page {
    expressions: Vec<(&'static str, &'static str)>,
    evaluated: RefCell<Vec<String>>,
}

impl Host for Page {
    fn value(&self, item: Item, text: &mut Vec<u8>) -> Value {
        let number = |number| Value {
            number: Some(number),
            ..Value::default()
        };
        match item {
            Item::Tail => {
                text.extend_from_slice(b"a name");
                Value {
                    keep_blanks: true,
                    ..Value::default()
                }
            }
            Item::Position => {
                text.extend_from_slice(b"All 1");
                Value::default()
            }
            Item::Line => number(14532),
            Item::CharHex => Value {
                hexadecimal: true,
                ..number(255)
            },
            Item::OtherScreenColumn => number(7),
            Item::Modified => {
                text.extend_from_slice(b"[+]");
                Value {
                    is_flag: true,
                    ..Value::default()
                }
            }
            Item::ModifiedShort => {
                text.extend_from_slice(b",+");
                Value {
                    is_flag: true,
                    ..Value::default()
                }
            }
            Item::SignColumn => {
                text.extend_from_slice(b">>  ");
                let column = |start, group| Column {
                    start,
                    group,
                    shows: Layer::SignColumn,
                };
                Value {
                    columns: vec![column(0, 5), column(2, 0)],
                    ..Value::default()
                }
            }
            Item::LineCount => Value {
                separator: Some(Side::After),
                ..number(3)
            },
            _ => Value::default(),
        }
    }

    fn evaluate(&self, expression: &[u8]) -> Option<Vec<u8>> {
        let expression = std::str::from_utf8(expression).expect("text");
        self.evaluated.borrow_mut().push(expression.to_string());
        let known = self
            .expressions
            .iter()
            .find(|(name, _)| *name == expression);
        known.map(|(_, result)| result.as_bytes().to_vec())
    }

    fn highlight_group(&self, name: &[u8]) -> i32 {
        match name {
            b"Red" => 1,
            b"Blue" => 2,
            b"Bold" => 3,
            _ => 0,
        }
    }

    fn width(&self, text: &[u8]) -> usize {
        let text = std::str::from_utf8(text).expect("text");
        text.chars()
            .map(|c| if c >= '\u{3000}' { 2 } else { 1 })
            .sum()
    }

    fn first_char(&self, text: &[u8]) -> (usize, usize) {
        let text = std::str::from_utf8(text).expect("text");
        let c = text.chars().next().expect("a character");
        (if c >= '\u{3000}' { 2 } else { 1 }, c.len_utf8())
    }
}

fn line_for(page: &Page, format: &str, width: usize, fill: &str) -> Line {
    let layout = Layout {
        width,
        cut_above: 0,
        fill: fill.as_bytes(),
        room: 100,
    };
    expand(format.as_bytes().to_vec(), &layout, page)
}

#[track_caller]
fn shows(format: &str, width: usize, want: &str) {
    let line = line_for(&Page::default(), format, width, "~");
    assert_eq!(String::from_utf8_lossy(&line.text), want, "{format}");
    assert_eq!(line.width, Page::default().width(&line.text), "{format}");
}

#[test]
fn separators_divide_what_is_left() {
    shows("ab", 6, "ab");
    shows("a%=b", 6, "a~~~~b");
    shows("a%=b%=c", 8, "a~~b~~~c");
    shows("%=%%", 3, "~~%");
}

#[test]
fn a_long_line_is_cut_at_its_mark() {
    shows("abcdef", 4, "<def");
    shows("ab%<cdef", 4, "ab<f");
    shows("abcd%<ef", 3, "ab>");
    shows("a\u{3042}\u{3042}b", 5, "<\u{3042}b");
}

#[test]
fn widths_align_and_cut_an_item() {
    shows("%8t|%-8t|", 0, "~~a name|a name~~|");
    shows("%.4t|", 0, "<ame|");
    shows("%P", 0, "All~1");
    shows("%.4l %B %04B %3V %-3V|", 0, "14>3 FF 00FF - 7 -7   |");
    shows("%j.", 0, ".");
}

#[test]
fn a_dash_is_not_put_in_front_of_a_digit() {
    let page = Page {
        expressions: vec![("x", "1 a"), ("y", "a 1")],
        ..Page::default()
    };
    let line = line_for(&page, "%5{x}%{y}", 0, "-");
    assert_eq!(line.text, b"- 1-aa 1");
}

#[test]
fn a_group_without_anything_to_say_goes() {
    shows("[%( %y %)]", 0, "[]");
    shows("[%( %t %)]", 0, "[ a name ]");
    shows("[%( text %)]", 0, "[ text ]");
    shows("[%6(%y%)]", 0, "[~~~~~~]");
    shows("[%-6(ab%)]", 0, "[ab~~~~]");
    shows("[%6(a%=b%)]", 0, "[a~~~~b]");
    shows("[%.4(abcdef%)]", 0, "[<def]");
    shows("%(a%5=%)b", 0, "b");
    shows("%(%t%=b%)%=c", 10, "a nameb~~c");
    shows("%(a%=b%)c", 0, "c");
}

#[test]
fn flags_drop_what_separates_them() {
    shows("a%M%m", 0, "a+[+]");
    shows("%t%M", 0, "a name,+");
}

#[test]
fn an_expression_may_give_a_format() {
    let page = Page {
        expressions: vec![
            ("one", "1"),
            ("plain", "%t"),
            ("format", "<%t>"),
            ("self", "%{%self%}"),
            ("big", "99999999999"),
        ],
        ..Page::default()
    };
    let show = |format| String::from_utf8(line_for(&page, format, 0, "~").text).expect("text");
    assert_eq!(show("%3{one}|%03{one}|%0{one}"), "  1|~~1|1");
    assert_eq!(show("%{plain}"), "%t");
    assert_eq!(show("%{%format%}!"), "<a name>!");
    assert_eq!(show("%{none}%{big}"), "99999999999");
    assert_eq!(show("a%{one"), "aone");
    page.evaluated.take();
    assert_eq!(show("%{%self%}"), "%{%self%}");
    assert_eq!(page.evaluated.take().len(), 101);
}

#[test]
fn highlights_and_where_they_start() {
    let line = line_for(&Page::default(), "a%#Red#b%#(%2*c%$Bold$%#)%=%4sd", 12, "~");
    assert_eq!(line.text, b"abc~~~~>>~~d");
    let runs: Vec<_> = line
        .runs
        .iter()
        .map(|run| (run.start, run.highlight, run.layer))
        .collect();
    let signs = Layer::SignColumn;
    assert_eq!(
        runs,
        [
            (1, Highlight::Group(1), Layer::Line),
            (2, Highlight::User(2), Layer::Line),
            (3, Highlight::Group(3), Layer::Combined),
            (3, Highlight::Group(1), Layer::Line),
            (7, Highlight::Group(5), signs),
            (9, Highlight::Default, signs),
            (11, Highlight::Default, Layer::Line),
        ]
    );
}

#[test]
fn a_group_that_changes_the_highlight_stays() {
    let runs = |format| line_for(&Page::default(), format, 0, "~").runs.len();
    assert_eq!(runs("%(%#Red#%)"), 1);
    assert_eq!(runs("%(%#Red#%*%)"), 0);
    assert_eq!(runs("%#Red#%(%#Blue#%#Red#%)"), 1);
    // Columns go with their text.
    assert_eq!(runs("%(x%s%)a"), 0);
}

#[test]
fn click_regions() {
    let line = line_for(&Page::default(), "%1Ta%2Xb%Xc%T%7@Func@d", 0, "~");
    assert_eq!(line.text, b"abcd");
    let call = Click::Call {
        function: b"Func".to_vec(),
        argument: 7,
    };
    assert_eq!(
        line.clicks,
        [
            (0, Click::SwitchTab(1)),
            (1, Click::CloseTab(2)),
            (2, Click::SwitchTab(1)),
            (3, Click::Nothing),
            (3, call),
        ]
    );
}

#[test]
fn the_text_stays_in_its_room() {
    let page = Page::default();
    for format in ["%999t%999t", "%99999999(%)", "%9999l", "%=%t"] {
        let line = line_for(&page, format, 5000, "~");
        assert!(line.text.len() < 100, "{format}");
    }
}

/// Takes an accent for a cell of its own where nothing is in front of it.
struct Accents;

impl Host for Accents {
    fn value(&self, _: Item, text: &mut Vec<u8>) -> Value {
        text.extend_from_slice(b"abc");
        Value::default()
    }

    fn evaluate(&self, _: &[u8]) -> Option<Vec<u8>> {
        None
    }

    fn highlight_group(&self, _: &[u8]) -> i32 {
        0
    }

    fn width(&self, mut text: &[u8]) -> usize {
        let mut width = 0;
        while !text.is_empty() {
            let (cells, bytes) = self.first_char(text);
            width += cells;
            text = &text[bytes..];
        }
        width
    }

    fn first_char(&self, text: &[u8]) -> (usize, usize) {
        let accents = text[1..].iter().take_while(|&&b| b == b'^').count();
        (if text[0] == b'^' { 6 } else { 1 }, 1 + accents)
    }
}

#[test]
fn a_mark_may_split_a_character() {
    for (format, want) in [
        ("ab%<^cd", "ab<"),
        ("a%<^^bcd", "a<d"),
        ("%.2(%y%<^%)", "a>"),
    ] {
        let layout = Layout {
            width: 3,
            cut_above: 0,
            fill: b" ",
            room: 100,
        };
        let line = expand(format.as_bytes().to_vec(), &layout, &Accents);
        assert_eq!(String::from_utf8_lossy(&line.text), want, "{format}");
        assert_eq!(line.width, Accents.width(&line.text), "{format}");
    }
}

#[test]
fn what_is_not_valid() {
    for format in [
        "", "%%", "%-3.4t", "%(%f%)", "%{a}", "%{%a%}", "%#Red#x", "%#(a%#)", "%3*", "%$Red$",
        "%@F@", "%#open", "%5<", "%-3=", "%.5#x#",
    ] {
        assert_eq!(check(format.as_bytes()), Ok(()), "{format}");
    }
    for (format, why) in [
        ("%", Invalid::Letter(None)),
        ("%5", Invalid::Letter(None)),
        ("%j", Invalid::Letter(Some(b'j'))),
        ("%{%}", Invalid::Letter(Some(b'}'))),
        ("%{a", Invalid::UnclosedExpression),
        ("%{%a}", Invalid::UnclosedExpression),
        ("%(", Invalid::Unbalanced),
        ("%)", Invalid::Unbalanced),
        ("%(%#)", Invalid::Unbalanced),
    ] {
        assert_eq!(check(format.as_bytes()), Err(why), "{format}");
    }
    assert!(check(&b"%(".repeat(1_000_000)).is_err());
}
