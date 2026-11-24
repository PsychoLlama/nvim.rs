//! v5: text. Wide, combining, joined, invalid and truncated UTF-8 with the
//! decoder on and off; clusters cut across `input_write` calls; and the
//! 94/96 charset designators with their locking and single shifts.
//!
//! `v5/split` is the only gate on the recombination window at the top of the
//! printer: inside one write a cluster is gathered by the printer's own loop,
//! and the remembered position and width of the last glyph are only consulted
//! when a write *starts* with a character that belongs to it.

#![forbid(unsafe_code)]

use super::Rows;
use super::sig::hex_label;
use super::term::{CSI, ESC, Setup, Split, Term, cat};

fn strings() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("ascii", cat!["abc"]),
        ("cjk", cat!["中文"]),
        ("cjk-wrap", cat!["中".repeat(12)]),
        ("combining", cat!["e\u{301}"]),
        ("combining-many", cat!["a\u{301}\u{302}\u{303}\u{304}"]),
        ("combining-first", cat!["\u{301}abc"]),
        ("zwj", cat!["\u{1f468}\u{200d}\u{1f4bb}"]),
        ("flag", cat!["\u{1f1fa}\u{1f1f8}"]),
        ("emoji-vs16", cat!["\u{263a}\u{fe0f}"]),
        ("emoji-plain", cat!["\u{1f600}"]),
        ("skintone", cat!["\u{1f44d}\u{1f3fd}"]),
        ("nbsp", cat!["a\u{a0}b"]),
        ("zwsp", cat!["a\u{200b}b"]),
        ("rtl", cat!["\u{5d0}\u{5d1}"]),
        ("thai", cat!["\u{e01}\u{e35}"]),
        ("hangul-jamo", cat!["\u{1100}\u{1161}"]),
        ("twobyte", cat!["\u{a9}"]),
        ("threebyte", cat!["\u{20ac}"]),
        ("fourbyte", cat!["\u{1d11e}"]),
        ("trunc2", cat![b"\xc2"]),
        ("trunc3", cat![b"\xe2\x82"]),
        ("trunc4", cat![b"\xf0\x9d\x84"]),
        ("trunc-then-ascii", cat![b"\xe2\x82Z"]),
        ("overlong2", cat![b"\xc0\xaf"]),
        ("overlong3", cat![b"\xe0\x80\xaf"]),
        ("overlong4", cat![b"\xf0\x80\x80\xaf"]),
        ("surrogate", cat![b"\xed\xa0\x80"]),
        ("maxplus", cat![b"\xf4\x90\x80\x80"]),
        ("fe", cat![b"\xfe"]),
        ("ff", cat![b"\xff"]),
        ("bare-cont", cat![b"\x80\x81"]),
        ("c1-8f", cat![b"\xc2\x8f"]),
        ("c1-9b", cat![b"\xc2\x9b"]),
        ("nul-mid", cat!["a\0b"]),
        ("del-mid", cat!["a\x7fb"]),
        ("bs-combine", cat!["a\x08\u{301}"]),
        ("tab", cat!["a\tb"]),
        ("cr", cat!["ab\rc"]),
        ("lf", cat!["ab\nc"]),
        ("crlf", cat!["ab\r\nc"]),
        ("ff-c0", cat!["ab\x0cc"]),
        ("vt", cat!["ab\x0bc"]),
        ("bel", cat!["ab\x07c"]),
        ("bs-at-col0", cat!["\x08ab"]),
        ("wide-at-edge", cat!["x".repeat(19), "中"]),
        ("wide-then-combining", cat!["中\u{301}"]),
        ("long-ascii", cat!["abcdefghij".repeat(3)]),
        ("high-latin1", cat![b"\xe9\xe0\xe7"]),
        ("mixed", cat!["a中b\u{301}c"]),
        ("reverse-solidus", cat!["a\\b"]),
        ("space-only", cat!["   "]),
        ("dec-line", cat!["lqk"]),
    ]
}

fn split_strings() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("e-acute", cat!["e\u{301}"]),
        ("a-many", cat!["a\u{301}\u{302}\u{303}"]),
        ("cjk-comb", cat!["中\u{301}"]),
        ("zwj", cat!["\u{1f468}\u{200d}\u{1f4bb}"]),
        ("ascii-run", cat!["abc"]),
        ("wide-run", cat!["中中"]),
        ("comb-after-wrap", cat!["y".repeat(19), "中\u{301}"]),
        ("comb-at-start", cat!["\u{301}x"]),
        ("comb-after-cr", cat!["e\r\u{301}"]),
        ("comb-after-move", cat!["e", CSI, "1;1H", "\u{301}"]),
    ]
}

const DESIGNATORS: [&str; 14] = [
    "(B", "(0", "(A", "(U", "(<", ")B", ")0", "*0", "+0", "-A", ".A", "/A", "%@", "%G",
];

pub(super) fn run(rows: &mut Rows) {
    for (name, bytes) in strings() {
        for (utf8, flavour) in [(true, "u8"), (false, "raw")] {
            let mut term = Term::new(Setup::screen().utf8(utf8).size(4, 20));
            term.write(&bytes);
            rows.screen(format!("v5/str/{name}/{flavour}"), &term, "");
        }
    }
    // Recombination across an `input_write` boundary.
    for (name, bytes) in split_strings() {
        for split in Split::ALL {
            let mut term = Term::new(Setup::screen().size(4, 20));
            term.write_split(&bytes, split);
            let label = format!("v5/split/{name}/{}", split.name());
            rows.screen(label, &term, "");
        }
    }
    // Charset designation, locking shifts and single shifts.
    for designator in DESIGNATORS {
        for (name, sample) in [("line", "lqkx"), ("alpha", "ABC"), ("cjk", "中")] {
            let mut term = Term::new(Setup::screen().size(4, 20));
            term.write(cat![ESC, designator]);
            term.forget();
            term.write(sample);
            let label = format!("v5/designate/{}/{name}", hex_label(designator));
            rows.screen(label, &term, "");
        }
    }
    for shift in [
        cat!["\x0e"],
        cat!["\x0f"],
        cat![ESC, "N"],
        cat![ESC, "O"],
        cat![ESC, "n"],
        cat![ESC, "o"],
        cat![ESC, "~"],
        cat![ESC, "}"],
        cat![ESC, "|"],
    ] {
        let mut term = Term::new(Setup::screen().size(4, 20));
        term.write(cat![ESC, ")0"]);
        term.forget();
        term.write(cat![shift, "lqk"]);
        rows.screen(format!("v5/shift/{}", hex_label(&shift)), &term, "");
    }
}
