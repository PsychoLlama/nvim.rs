//! v6: control strings. OSC titles, palette and colour requests, hyperlinks
//! and OSC 52 selections under both terminators, whole and byte by byte;
//! unterminated and re-entered strings, DCS, APC, PM and SOS with the
//! fallbacks listening; and the selection decoder against staging buffers
//! from none to roomy.

#![forbid(unsafe_code)]

use super::Rows;
use super::term::{BEL, ESC, SELECTION_BUFFER, ST, Setup, Split, Term, cat};

fn osc_bodies() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("title", cat!["0;a title"]),
        ("iconname", cat!["1;icon"]),
        ("title2", cat!["2;window title"]),
        ("title-empty", cat!["0;"]),
        ("title-utf8", cat!["0;中"]),
        ("title-ctrl", cat!["0;a\x07b"]),
        ("palette-set", cat!["4;1;#ff0000"]),
        ("palette-set-rgb", cat!["4;2;rgb:00/ff/00"]),
        ("palette-query", cat!["4;3;?"]),
        ("palette-reset", cat!["104;1"]),
        ("palette-reset-all", cat!["104"]),
        ("fg-set", cat!["10;#123456"]),
        ("fg-query", cat!["10;?"]),
        ("bg-set", cat!["11;#654321"]),
        ("bg-query", cat!["11;?"]),
        ("cursor-color", cat!["12;#ffffff"]),
        ("fg-reset", cat!["110"]),
        ("bg-reset", cat!["111"]),
        ("cursor-reset", cat!["112"]),
        ("hyperlink", cat!["8;;http://example/"]),
        ("hyperlink-id", cat!["8;id=xy;http://example/"]),
        ("hyperlink-close", cat!["8;;"]),
        ("sel-set-c", cat!["52;c;aGVsbG8="]),
        ("sel-set-p", cat!["52;p;aGVsbG8="]),
        ("sel-set-s", cat!["52;s;d29ybGQ="]),
        ("sel-set-multi", cat!["52;cp;aGVsbG8="]),
        ("sel-query", cat!["52;c;?"]),
        ("sel-clear", cat!["52;c;"]),
        ("sel-bad-b64", cat!["52;c;!!!"]),
        ("sel-cut0", cat!["52;0;YQ=="]),
        ("shell-prompt", cat!["133;A"]),
        ("unknown", cat!["777;notify;a;b"]),
        ("nonnumeric", cat!["zz;payload"]),
        ("negative", cat!["-1;x"]),
        ("huge", cat!["4294967296;x"]),
    ]
}

fn control_strings() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("osc-unterminated", cat![ESC, "]0;abc"]),
        ("osc-then-text", cat![ESC, "]0;abc", ST, "XY"]),
        ("osc-nested-esc", cat![ESC, "]0;a", ESC, "Db", ST]),
        ("osc-8bit-st", cat![ESC, "]0;abc", b"\x9c"]),
        ("dcs-decrqss-m", cat![ESC, "P$qm", ST]),
        ("dcs-decrqss-r", cat![ESC, "P$qr", ST]),
        ("dcs-decrqss-sp-q", cat![ESC, "P$q q", ST]),
        ("dcs-decrqss-bad", cat![ESC, "P$qZZ", ST]),
        ("dcs-unknown", cat![ESC, "Pxyz", ST]),
        ("dcs-empty", cat![ESC, "P", ST]),
        ("dcs-long", cat![ESC, "P", "a".repeat(40), ST]),
        ("apc-plain", cat![ESC, "_payload", ST]),
        ("pm-plain", cat![ESC, "^payload", ST]),
        ("sos-plain", cat![ESC, "Xpayload", ST]),
        ("apc-empty", cat![ESC, "_", ST]),
        ("sos-with-esc", cat![ESC, "Xa", ESC, "b", ST]),
    ]
}

pub(super) fn run(rows: &mut Rows) {
    for (name, body) in osc_bodies() {
        for (terminator_name, terminator) in [("bel", BEL), ("st", ST)] {
            for split in [Split::Whole, Split::Bytes] {
                let mut term = Term::new(Setup::screen().selection(SELECTION_BUFFER));
                term.write_split(cat![ESC, "]", body, terminator], split);
                let label = format!("v6/osc/{name}/{terminator_name}/{}", split.name());
                rows.screen(label, &term, "");
            }
        }
    }
    // Unterminated and re-entered control strings.
    for (name, bytes) in control_strings() {
        for split in [Split::Whole, Split::Bytes, Split::Half] {
            let setup = Setup::state().fallbacks().selection(SELECTION_BUFFER);
            let mut term = Term::new(setup);
            term.write_split(&bytes, split);
            let label = format!("v6/ctrlstr/{name}/{}", split.name());
            rows.state(label, &term, "");
        }
    }
    // Selection with and without a staging buffer, and with a tiny one.
    for buflen in [0, 4, 16, 128] {
        for (name, payload) in [
            ("short", "YQ==".to_owned()),
            ("medium", "aGVsbG8gd29ybGQ=".to_owned()),
            ("long", "YQ==".repeat(12)),
        ] {
            let mut term = Term::new(Setup::state().selection(buflen));
            term.write(cat![ESC, "]52;c;", payload, ST]);
            rows.state(format!("v6/sel/{buflen}/{name}"), &term, "");
        }
    }
}
