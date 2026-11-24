//! v2: the cursor, edit and scroll control sequences, each over an argument
//! set that includes zero, huge and out-of-range values -- on a painted
//! screen, inside a scroll region under origin mode (where the clamps live),
//! with protected cells, with left/right margins, over wrapped content, and
//! around tab stops.

#![forbid(unsafe_code)]

use super::Rows;
use super::term::{CSI, ESC, Setup, Term, cat};

/// Fills every row with its own letter, four columns short of the right
/// edge, and leaves the cursor at row 3, column 5 with nothing recorded.
pub(super) fn paint(term: &mut Term) {
    term.write(cat![CSI, "H"]);
    let width = usize::try_from(term.cols - 4).expect("the screen is wider than four columns");
    for (row, letter) in (1..=term.rows).zip(b'A'..) {
        term.write(vec![letter; width]);
        if row < term.rows {
            term.write("\r\n");
        }
    }
    term.write(cat![CSI, "3;5H"]);
    term.forget();
}

const FINALS: &[u8] = b"ABCDEFGHIJKLMPSTXZ@`abdefjknx";

const ARGS: [&str; 12] = [
    "",
    "0",
    "1",
    "2",
    "3",
    "5",
    "99",
    "0;0",
    "2;3",
    "9;99",
    "2147483647",
    "1;2;3;4",
];

/// How a case names its arguments: `none`, or the list with `_` between.
fn args_label(args: &str) -> String {
    if args.is_empty() {
        "none".to_owned()
    } else {
        args.replace(';', "_")
    }
}

pub(super) fn run(rows: &mut Rows) {
    for &last in FINALS {
        for args in ARGS {
            let mut term = Term::new(Setup::screen());
            paint(&mut term);
            term.write(cat![CSI, args, [last]]);
            let label = format!("v2/plain/{last:02x}/{}", args_label(args));
            rows.screen(label, &term, "");
        }
    }
    // The same commands inside a scroll region and an origin-mode window,
    // which is where the clamps live.
    for &last in b"DEFLMSTJKH" {
        for args in ARGS {
            let mut term = Term::new(Setup::screen());
            paint(&mut term);
            term.write(cat![CSI, "2;5r", CSI, "?6h", CSI, "3;5H"]);
            term.forget();
            term.write(cat![CSI, args, [last]]);
            let label = format!("v2/region/{last:02x}/{}", args_label(args));
            rows.screen(label, &term, "");
        }
    }
    // Private-parameter erases (DECSED/DECSEL) and the selective flavour.
    for seq in [
        "?0J", "?1J", "?2J", "?3J", "?0K", "?1K", "?2K", "0J", "1J", "2J", "3J",
    ] {
        let mut term = Term::new(Setup::screen());
        paint(&mut term);
        term.write(cat![CSI, "?1\"q"]); // DECSCA: protect
        term.write("PP");
        term.write(cat![CSI, "3;5H"]);
        term.forget();
        term.write(cat![CSI, seq]);
        rows.screen(format!("v2/erase/{}", seq.replace('?', "q")), &term, "");
    }
    // Left/right margins need DECLRMM on first.
    for seq in ["1;10s", "5;5s", "0;0s", "10;1s", "1;99s", "s"] {
        let mut term = Term::new(Setup::screen());
        paint(&mut term);
        term.write(cat![CSI, "?69h", CSI, seq]);
        rows.screen(format!("v2/margin/{}", seq.replace(';', "_")), &term, "");
    }
    // Wrapped content, so that the continuation marks an erase cancels
    // actually exist: `paint` stops short of the right edge and sets none,
    // and the mark is only visible in the grid answer's per-row prefix.
    for at in ["1;1H", "2;1H", "3;1H", "4;1H"] {
        for seq in [
            "0K", "1K", "2K", "0J", "1J", "2J", "3J", "5X", "20X", "2P", "2M", "2L",
        ] {
            let mut term = Term::new(Setup::screen());
            term.write("x".repeat(70));
            term.write(cat![CSI, at]);
            term.forget();
            term.write(cat![CSI, seq]);
            let label = format!("v2/erasecont/{}/{seq}", at.replace(';', "_"));
            rows.screen(label, &term, "");
        }
    }
    // Tab stops.
    for seq in ["H", "0g", "3g", "5g", "2I", "2Z", "9I"] {
        let mut term = Term::new(Setup::screen());
        paint(&mut term);
        term.write(cat!["\t\t", ESC, "H", CSI, seq, "\t"]);
        rows.screen(format!("v2/tab/{seq}"), &term, "");
    }
}
