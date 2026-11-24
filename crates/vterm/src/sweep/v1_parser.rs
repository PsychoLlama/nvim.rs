//! v1: the parser alone -- C0 and C1 controls in their 7- and 8-bit forms,
//! escapes with intermediates, control sequences, and the five control
//! strings, each under the four split strategies.
//!
//! The splits are the point: wherever the input is a complete sequence, the
//! `bytes`, `half` and `edges` rows must read the same as the `whole` one.

#![forbid(unsafe_code)]

use super::Rows;
use super::sig::hex_label;
use super::term::{BEL, CSI, ESC, ST, Setup, Split, Term, cat};

const ESCAPE_FINALS: &[u8] = b"78=>cDEHMNOVWXZ\\no|}~";

const ESCAPES_WITH_INTERMEDIATES: [&str; 19] = [
    "(B", "(0", "(A", ")0", "*0", "+0", "-A", ".A", "/A", "#3", "#4", "#5", "#6", "#8", " F", " G",
    "%@", "%G", "!p",
];

const CONTROL_SEQUENCES: [&str; 31] = [
    "H",
    "5H",
    "5;7H",
    ";7H",
    "5;7;9H",
    "?25h",
    "?25l",
    "?1049h",
    ">4;2m",
    "=5u",
    "<1u",
    "0;1;2;3;4;5;6;7;8;9m",
    "38;5;120m",
    "38;2;10;20;30m",
    "38:5:120m",
    "38:2::10:20:30m",
    "4:3m",
    "  q",
    "!p",
    "\"q",
    "$p",
    "$|",
    "'}",
    "'~",
    "*x",
    "2 q",
    "1$r",
    "99999999999H",
    "2147483647H",
    "99999999999999999999H",
    "0000000005H",
];

fn inputs() -> Vec<(String, Vec<u8>)> {
    let mut inputs: Vec<(String, Vec<u8>)> = Vec::new();
    let mut add = |name: String, bytes: Vec<u8>| inputs.push((name, bytes));

    for byte in 0..=31u8 {
        add(format!("c0-{byte:02x}"), vec![byte]);
    }
    add("c0-7f".to_owned(), vec![0x7f]);
    for byte in 0x80..=0x9fu8 {
        add(format!("c1-{byte:02x}"), vec![byte]);
    }
    for &last in ESCAPE_FINALS {
        add(format!("esc-{}", char::from(last)), cat![ESC, [last]]);
    }
    for seq in ESCAPES_WITH_INTERMEDIATES {
        add(format!("esc-int-{}", hex_label(seq)), cat![ESC, seq]);
    }
    for seq in CONTROL_SEQUENCES {
        add(format!("csi-{}", hex_label(seq)), cat![CSI, seq]);
    }
    let mut named = |name: &str, bytes: Vec<u8>| add(name.to_owned(), bytes);
    named("osc-title-bel", cat![ESC, "]0;hello", BEL]);
    named("osc-title-st", cat![ESC, "]0;hello", ST]);
    named("osc-empty", cat![ESC, "]", ST]);
    named("osc-nocmd", cat![ESC, "]plain", ST]);
    named("osc-8-link", cat![ESC, "]8;;http://a/b", ST]);
    named("osc-52", cat![ESC, "]52;c;aGVsbG8=", ST]);
    named("osc-huge-cmd", cat![ESC, "]99999;x", ST]);
    named("osc-c1", cat![b"\x9d", "0;c1", ST]);
    named("dcs-plain", cat![ESC, "P1$qm", ST]);
    named("dcs-empty", cat![ESC, "P", ST]);
    named("dcs-long-cmd", cat![ESC, "Pabcdefghijklmnopqrstuvwxyz", ST]);
    named("dcs-c1", cat![b"\x90", "1$qr", ST]);
    named("apc", cat![ESC, "_apcdata", ST]);
    named("pm", cat![ESC, "^pmdata", ST]);
    named("sos", cat![ESC, "Xsosdata", ST]);
    named("apc-c1", cat![b"\x9f", "apc", ST]);
    named("text-plain", cat!["hello"]);
    named("text-del", cat!["a\x7fb"]);
    named("text-nul", cat!["a\0b"]);
    named("text-high", cat![b"a\xc8\xc9b"]);
    named("text-utf8", cat![b"a\xe2\x82\xacb"]);
    named("text-esc-mid", cat!["ab", ESC, "Dcd"]);
    named("csi-in-text", cat!["ab", CSI, "2Jcd"]);
    named("esc-csi-cancel", cat![ESC, "[1;2", ESC, "D"]);
    named("csi-can", cat![CSI, "1;2\x18H"]);
    named("csi-sub", cat![CSI, "1;2\x1aH"]);
    named("osc-can", cat![ESC, "]0;ab\x18cd", ST]);
    named("c1-in-csi", cat![CSI, b"1\x9b", "2H"]);
    inputs
}

pub(super) fn run(rows: &mut Rows) {
    for (name, bytes) in inputs() {
        for split in Split::ALL {
            if split == Split::Whole || bytes.len() > 1 {
                let mut term = Term::new(Setup::parser());
                let taken = term.write_split(&bytes, split);
                let label = format!("v1/{name}/{}", split.name());
                rows.parser(label, &term, &format!("n={taken}"));
            }
        }
    }

    // The 8-bit C1 set is only C1 when the terminal is not decoding UTF-8.
    for byte in 0x80..=0x9fu8 {
        let mut term = Term::new(Setup::parser().utf8(false));
        let taken = term.write([byte]);
        let label = format!("v1/c1-nonutf8-{byte:02x}");
        rows.parser(label, &term, &format!("n={taken}"));
    }
}
