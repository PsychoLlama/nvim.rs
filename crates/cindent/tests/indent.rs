//! Indents of small texts, through the crate's interface only.

use core::ops::Deref;

use cindent::{Amounts, Rules, Scan, Text, When};
use keys::Key;
use pos::{ColNr, LineNr, Pos};
use unicode::WordSet;

/// Lines whose tabs are eight columns wide.
struct Lines(Vec<&'static str>);

impl bracket::Text for Lines {
    fn line(&self, lnum: LineNr) -> impl Deref<Target = [u8]> {
        self.0[lnum.index()].as_bytes()
    }

    fn line_count(&self) -> LineNr {
        LineNr::from_index(self.0.len() - 1)
    }
}

fn columns(text: &[u8]) -> i32 {
    text.iter().fold(0, |at, &byte| match byte {
        b'\t' => (at / 8 + 1) * 8,
        _ => at + 1,
    })
}

impl Text for Lines {
    fn column(&self, lnum: LineNr, col: ColNr) -> i32 {
        columns(&self.0[lnum.index()].as_bytes()[..col.as_usize()])
    }

    fn indent(&self, lnum: LineNr) -> i32 {
        let line = self.0[lnum.index()].as_bytes();
        let code = line.iter().position(|byte| !matches!(byte, b' ' | b'\t'));
        columns(&line[..code.unwrap_or(line.len())])
    }

    fn width(&self, text: &[u8]) -> i32 {
        columns(text)
    }
}

fn with_scan<R>(
    text: &Lines,
    options: &str,
    (lnum, col): (i32, i32),
    ask: impl FnOnce(Scan<'_, Lines>) -> R,
) -> R {
    let amounts = Amounts::parse(options.as_bytes(), 4);
    let rules = Rules {
        amounts: &amounts,
        keywords: b"if,else,while,do,for,switch",
        scope_declarations: b"public,protected,private",
        comments: b"s1:/*,mb:*,ex:*/,://",
        keys: b"0{,0},0),0],:,0#,!^F,o,O,e,=~endif",
        identifier: WordSet::ASCII,
        word: WordSet::ASCII,
        brackets: bracket::Rules {
            pairs: b"(:),{:},[:]",
            lisp: false,
            right_to_left: false,
            count_quoted: false,
            count_escaped: false,
        },
    };
    let cursor = Pos {
        lnum: LineNr::new(lnum),
        col: ColNr::new(col),
        coladd: 0,
    };
    ask(Scan::new(text, &rules, cursor))
}

/// Check that every line of `text` is indented as `options` want it.
fn check(options: &str, text: &str) {
    // The text has the life of the test.
    let text: &'static str = String::leak(text.to_owned());
    let lines = Lines(text.trim_matches('\n').lines().collect());
    for (index, line) in lines.0.iter().enumerate() {
        let lnum = LineNr::from_index(index);
        let want = lines.indent(lnum);
        let got = with_scan(&lines, options, (lnum.get(), 0), |mut s| s.indent(false));
        if !line.is_empty() {
            assert_eq!(got, Some(want), "line {lnum:?} of {text}");
        }
    }
}

#[test]
fn a_function_is_indented_by_its_blocks() {
    check(
        "",
        "
int main(int argc, char **argv)
{
    int a = 1,
        b = 2;
    if (a)
        b = a +
            1;
    else if (b) {
        a = f(b,
                a);
    } else
        a = 0;
    do {
        b--;
    } while (b);
    switch (a) {
        case 1:
            break;
        default:
            return 0;
    }
#ifdef X
    b = \"}\";
#endif
label:
    return a; // {
}
",
    );
}

#[test]
fn cinoptions_move_things() {
    check(
        ":0,(0,g0,l1",
        "
class A : public B
{
public:
    A()
    {
        switch (x) {
        case 1: {
            y();
        }
        }
        z((1 +
           2),
          3);
    }
};
",
    );
    check(
        "N-s",
        "
namespace a {
int x;
}
",
    );
}

#[test]
fn a_comment_lines_up_with_its_start() {
    check(
        "",
        "
{
    /*
     * One
     */
    a(); // two
         // three
}
",
    );
}

#[test]
fn a_raw_string_is_left_alone() {
    let text = Lines(vec!["x = R\"(", "  a", ")\";"]);
    let indent = with_scan(&text, "", (2, 0), |mut scan| scan.indent(false));
    assert_eq!(indent, None);
}

#[test]
fn a_paren_about_to_be_typed_over_does_not_count() {
    let text = Lines(vec!["{", "    f(a,", "    )", "}"]);
    let indent = |typing| with_scan(&text, "(0", (3, 4), |mut scan| scan.indent(typing));
    assert_eq!(indent(false), Some(5));
    assert_eq!(indent(true), Some(6));
}

#[test]
fn keys_ask_for_a_reindent() {
    let text = Lines(vec![
        "{", "    }", "case 1:", "a::", "    else", "x endif", "a b::",
    ]);
    let asks = |cursor, key, when, empty| {
        with_scan(&text, "", cursor, |mut scan| {
            scan.reindents(key, when, empty)
        })
    };
    let brace = Key::ascii(b'}');
    assert!(asks((2, 5), brace, When::After, true));
    assert!(!asks((2, 5), brace, When::After, false));
    assert!(!asks((2, 5), brace, When::Before, true));
    let colon = Key::ascii(b':');
    assert!(asks((3, 7), colon, When::After, false));
    assert!(!asks((7, 5), colon, When::After, false));
    assert!(asks((5, 8), Key::ascii(b'e'), When::After, false));
    assert!(asks((6, 7), Key::ascii(b'F'), When::After, false));
    assert!(!asks((5, 7), Key::ascii(b'f'), When::After, false));
    assert!(asks((1, 1), Key::OPEN_FORWARD, When::After, false));
    assert!(asks((1, 1), Key::byte(6), When::Instead, false));
    assert!(!asks((1, 1), Key::NUL, When::After, false));
}
