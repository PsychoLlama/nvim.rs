//! v3: the pen. Every SGR parameter alone, 256-colour and 24-bit colours in
//! both the `;` and `:` spellings (malformed ones included), ordered pairs
//! (an attribute set, then partly cleared), the DECRQSS read-back of what
//! the emulator believes the pen is, and bold-as-bright through the palette.

#![forbid(unsafe_code)]

use super::Rows;
use super::sig::hex_label;
use super::term::{CSI, ESC, ST, Setup, Term, cat};

const SINGLE_NUMBERS: [u8; 37] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 39, 49, 50,
    51, 52, 53, 54, 55, 58, 59, 73, 74, 75, 99,
];

const COMPOUND: [&str; 38] = [
    "38;5;0",
    "38;5;15",
    "38;5;120",
    "38;5;255",
    "38;5;256",
    "38;5",
    "38;2;0;0;0",
    "38;2;10;20;30",
    "38;2;255;255;255",
    "38;2;300;20;30",
    "38;2;10;20",
    "38;3;1;2;3",
    "38;9;1",
    "48;5;120",
    "48;2;10;20;30",
    "58;5;3",
    "58;2;1;2;3",
    "38:5:120",
    "38:2::10:20:30",
    "38:2:0:10:20:30",
    "48:5:9",
    "58:5:9",
    "4:0",
    "4:1",
    "4:2",
    "4:3",
    "4:4",
    "4:5",
    "4:9",
    "1;4;7",
    "0;1",
    "1;22",
    "4;24",
    "7;27",
    "30;41;1;4",
    "39;49",
    "1;2",
    "53;55",
];

/// `;` and `:` must not collapse to the same label character: `38;5;120`
/// and `38:5:120` are different sequences.
fn sgr_label(params: &str) -> String {
    params.replace(';', "_").replace(':', "c")
}

fn single_params() -> Vec<String> {
    let numbers = SINGLE_NUMBERS
        .into_iter()
        .chain(30..=38)
        .chain(40..=48)
        .chain(90..=97)
        .chain(100..=107);
    numbers
        .map(|number| number.to_string())
        .chain(COMPOUND.into_iter().map(str::to_owned))
        .collect()
}

pub(super) fn run(rows: &mut Rows) {
    for params in single_params() {
        let mut term = Term::new(Setup::state());
        term.write(cat![CSI, params, "m"]);
        rows.state(format!("v3/sgr/{}", sgr_label(&params)), &term, "");
    }
    // Order matters: an attribute set then partially cleared.
    const PAIRS: [&str; 10] = [
        "1",
        "2",
        "4",
        "7",
        "9",
        "30",
        "38;5;9",
        "48;2;1;2;3",
        "53",
        "4:3",
    ];
    for first in PAIRS {
        for second in PAIRS {
            let mut term = Term::new(Setup::state());
            term.write(cat![CSI, first, "m", CSI, second, "m"]);
            let label = format!("v3/pair/{}+{}", sgr_label(first), sgr_label(second));
            rows.state(label, &term, "");
        }
    }
    // DECRQSS read-back: the reply is the pen the emulator believes in.
    for request in ["m", "r", "s", " q", "\"q", "\"p", "$}", "$~", "x", "zz"] {
        for (name, before) in [
            ("clean", cat![""]),
            ("pen", cat![CSI, "1;4;38;5;9m"]),
            ("region", cat![CSI, "2;7r", CSI, "3 q"]),
        ] {
            let mut term = Term::new(Setup::state());
            term.write(before);
            term.forget();
            term.write(cat![ESC, "P$q", request, ST]);
            let label = format!("v3/decrqss/{}/{name}", hex_label(request));
            rows.state(label, &term, "");
        }
    }
    // The bold-is-highbright flag is only reachable through the palette.
    for params in ["1;30", "1;90", "1;38;5;1", "22;30"] {
        let mut term = Term::new(Setup::screen());
        term.write(cat![CSI, params, "mX"]);
        let label = format!("v3/highbright/{}", params.replace(';', "_"));
        rows.screen(label, &term, "");
    }
}
