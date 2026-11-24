//! v4: the mode table. DEC private and ANSI modes set and reset, every
//! degenerate DECSTBM region, origin mode, autowrap and the phantom column,
//! save/restore cursor and the line-size escapes, the kitty key-encoding
//! stack (push, pop, set, query, overflow), cursor shape, and focus reports.

#![forbid(unsafe_code)]

use super::Rows;
use super::sig::hex_label;
use super::term::{CSI, ESC, Setup, Term, cat};
use super::v2_csi::paint;

const DEC_MODES: [u16; 29] = [
    1, 2, 3, 4, 5, 6, 7, 8, 9, 12, 25, 47, 66, 69, 80, 1000, 1002, 1003, 1004, 1005, 1006, 1015,
    1047, 1048, 1049, 2004, 2026, 2031, 9999,
];

const SCROLL_REGIONS: [&str; 14] = [
    "",
    "1;6",
    "2;5",
    "5;2",
    "0;0",
    "1;1",
    "6;6",
    "1;99",
    "99;1",
    "3",
    ";4",
    "2;",
    "0;3",
    "2147483647;1",
];

const KITTY: [&str; 13] = [
    ">u", ">1u", ">31u", ">99u", "=1u", "=1;1u", "=1;2u", "=1;3u", "=31;1u", "<u", "<1u", "<99u",
    "?u",
];

pub(super) fn run(rows: &mut Rows) {
    for mode in DEC_MODES {
        for set in ["h", "l"] {
            let mut term = Term::new(Setup::screen().altscreen(true));
            term.write("seed");
            term.forget();
            term.write(cat![CSI, "?", mode.to_string(), set]);
            rows.screen(format!("v4/dec/{mode}{set}"), &term, "");
        }
    }
    for mode in [2, 4, 12, 20, 34, 9999] {
        for set in ["h", "l"] {
            let mut term = Term::new(Setup::screen());
            term.write(cat![CSI, mode.to_string(), set]);
            rows.screen(format!("v4/ansi/{mode}{set}"), &term, "");
        }
    }
    // DECSTBM: every degenerate region the clamp has to reject or fix up.
    for args in SCROLL_REGIONS {
        let mut term = Term::new(Setup::screen());
        paint(&mut term);
        term.write(cat![CSI, args, "r"]);
        let name = if args.is_empty() {
            "none".to_owned()
        } else {
            args.replace(';', "_")
        };
        rows.screen(format!("v4/decstbm/{name}"), &term, "");
    }
    // Origin mode changes what every address means.
    for seq in ["?6h", "?6l"] {
        for addr in ["H", "1;1H", "3;3H", "99;99H", "5d", "9d"] {
            let mut term = Term::new(Setup::screen());
            paint(&mut term);
            term.write(cat![CSI, "2;5r", CSI, seq]);
            term.forget();
            term.write(cat![CSI, addr]);
            let label = format!(
                "v4/origin/{}/{}",
                seq.replace('?', "q"),
                addr.replace(';', "_")
            );
            rows.screen(label, &term, "");
        }
    }
    // Autowrap and the phantom column.
    for seq in ["?7h", "?7l"] {
        for (name, extra) in [
            ("plain", cat![""]),
            ("irm", cat![CSI, "4h"]),
            ("rvwrap", cat![CSI, "?45h"]),
        ] {
            let mut term = Term::new(Setup::screen().size(4, 8));
            term.write(cat![CSI, seq, extra, CSI, "1;6H"]);
            term.forget();
            term.write("abcdefgh");
            let label = format!("v4/wrap/{}/{name}", seq.replace('?', "q"));
            rows.screen(label, &term, "");
        }
    }
    // Save/restore cursor and DECALN.
    for seq in [
        cat![ESC, "7"],
        cat![ESC, "8"],
        cat![ESC, "7", CSI, "1;1H", ESC, "8"],
        cat![CSI, "s", CSI, "1;1H", CSI, "u"],
        cat![ESC, "#8"],
        cat![ESC, "#3"],
        cat![ESC, "#4"],
        cat![ESC, "#5"],
        cat![ESC, "#6"],
    ] {
        let mut term = Term::new(Setup::screen());
        paint(&mut term);
        term.write(&seq);
        rows.screen(format!("v4/save/{}", hex_label(&seq)), &term, "");
    }
    // The kitty key-encoding stack: push, pop, set, query, overflow.
    for seq in KITTY {
        for depth in [0, 1, 17] {
            let mut term = Term::new(Setup::state());
            for _ in 0..depth {
                term.write(cat![CSI, ">5u"]);
            }
            term.forget();
            term.write(cat![CSI, seq]);
            let label = format!("v4/kitty/{}/d{depth}", hex_label(seq));
            rows.state(label, &term, "");
        }
    }
    // Cursor shape, blink and the focus reports.
    for shape in 0..=7 {
        let mut term = Term::new(Setup::screen());
        term.write(cat![CSI, shape.to_string(), " q"]);
        rows.screen(format!("v4/decscusr/{shape}"), &term, "");
    }
    for (which, focused) in [("in", true), ("out", false)] {
        for (name, before) in [("off", cat![""]), ("on", cat![CSI, "?1004h"])] {
            let mut term = Term::new(Setup::screen());
            term.write(before);
            term.forget();
            term.vt.focus(focused);
            rows.screen(format!("v4/focus/{which}/{name}"), &term, "");
        }
    }
}
