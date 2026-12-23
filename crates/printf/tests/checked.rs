//! A format a user wrote, over arguments of the program's own: every way it
//! can be wrong is said, and nothing else is.

use std::borrow::Cow;
use std::cell::RefCell;

use cells::DefaultRules;
use printf::{Arguments, FormatError, format};

/// Numbers and text, as a scripting language would hold them.
enum Value {
    Number(i64),
    Text(&'static str),
}
use Value::{Number, Text};

struct Script<'a> {
    values: &'a [Value],
    said: RefCell<Vec<String>>,
}

impl Arguments for Script<'_> {
    type Scratch = String;
    type Widths = DefaultRules;
    const CHECKED: bool = true;

    fn count(&self) -> usize {
        self.values.len()
    }
    fn bits(&self, at: usize) -> u64 {
        match self.values[at] {
            Number(n) => n.cast_unsigned(),
            Text(text) => text.parse::<i64>().unwrap_or(0).cast_unsigned(),
        }
    }
    fn float(&self, at: usize) -> f64 {
        match self.values[at] {
            Number(n) => n as f64,
            Text(_) => 0.0,
        }
    }
    fn address(&self, _: usize) -> usize {
        0
    }
    fn text<'b>(&'b self, at: usize, scratch: &'b mut String) -> Option<Cow<'b, [u8]>> {
        Some(Cow::Borrowed(match self.values[at] {
            Number(n) => {
                *scratch = n.to_string();
                scratch.as_bytes()
            }
            Text(text) => text.as_bytes(),
        }))
    }
    fn widths(&self) -> DefaultRules {
        DefaultRules
    }
    fn refuse(&self, error: FormatError<'_>) {
        self.said.borrow_mut().push(error.to_string());
    }
}

/// `fmt` over `values`: the text, and what was said about it.
fn printf(fmt: &str, values: &[Value]) -> (String, Vec<String>) {
    let script = Script {
        values,
        said: RefCell::default(),
    };
    let mut out = [0; 200];
    format(&mut out, fmt.as_bytes(), &script);
    let len = out.iter().position(|&b| b == 0).expect("terminated");
    let text = String::from_utf8(out[..len].to_vec()).expect("text");
    (text, script.said.into_inner())
}

#[test]
fn a_right_format_says_nothing() {
    let (text, said) = printf(
        "%s-%d %5s|%x",
        &[Number(4), Text("7"), Text("ab"), Number(-1)],
    );
    // With no length modifier the whole 64 bits are read.
    assert_eq!(text, "4-7    ab|ffffffffffffffff");
    assert_eq!(said, [""; 0]);
}

#[test]
fn arguments_are_named_and_reused_by_position() {
    let (text, said) = printf("%2$s %1$*3$d %2$s", &[Number(5), Text("x"), Number(4)]);
    assert_eq!(text, "x    5 x");
    assert_eq!(said, [""; 0]);
}

#[test]
fn a_width_in_cells_pads_and_cuts_by_what_is_shown() {
    let (text, _) = printf("<%6S><%.3S>", &[Text("漢字"), Text("漢字")]);
    assert_eq!(text, "<  漢字><漢>");
}

#[test]
fn every_mistake_is_said() {
    let one = || [Number(1)];
    for (fmt, message) in [
        ("%d %d", "E766: Insufficient arguments for printf()"),
        ("none", "E767: Too many arguments to printf()"),
        (
            "%1$d %d",
            "E1500: Cannot mix positional and non-positional arguments: %1$d %d",
        ),
        (
            "%2$d",
            "E1501: format argument 1 unused in $-style format: %2$d",
        ),
        (
            "%1$*1$s",
            "E1502: Positional argument 1 used as field width reused as different type: int/string",
        ),
        (
            "%1$d %2$d",
            "E1503: Positional argument 2 out of bounds: %1$d %2$d",
        ),
        (
            "%1$d %1$s",
            "E1504: Positional argument 1 type used inconsistently: string/int",
        ),
        ("%01$d", "E1505: Invalid format specifier: %01$d"),
        ("%9999999d", "E1510: Value too large: 9999999"),
    ] {
        assert_eq!(printf(fmt, &one()).1, [message], "{fmt}");
    }
}
