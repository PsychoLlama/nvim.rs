//! v9: damage merging. Every merge level over a set of scripted paints, with
//! the screen host both declining and performing moves, dumping each rect
//! the host was handed *and* the residual merge bookkeeping.
//!
//! The four levels are the point, and they must not all read the same
//! events: per cell, per row, per screen, and with scrolls coalesced. What a
//! level has not handed over yet is in the row's `pend{...}`, so the events
//! and the residue together are the whole answer. Nothing else covers this.

#![forbid(unsafe_code)]

use super::Rows;
use super::term::{CSI, ESC, Setup, Term, cat};
use crate::types::Damage;

fn scripts() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("one-cell", cat!["A"]),
        ("one-row", cat!["ABCDEFGH"]),
        ("two-rows", cat!["ABCD\r\nEFGH"]),
        ("all-rows", cat!["A\r\nB\r\nC\r\nD\r\nE\r\nF"]),
        ("row-then-far-row", cat!["AAAA", CSI, "5;1H", "BBBB"]),
        (
            "far-row-then-row",
            cat![CSI, "5;1H", "BBBB", CSI, "1;1H", "AAAA"],
        ),
        ("same-row-gap", cat!["AA", CSI, "1;15H", "BB"]),
        ("col-walk", cat!["A", CSI, "1;10H", "B", CSI, "1;20H", "C"]),
        ("erase-all", cat!["ABC", CSI, "2J"]),
        ("erase-line", cat!["ABC", CSI, "2K"]),
        ("erase-to-end", cat!["ABCDEF", CSI, "1;3H", CSI, "0K"]),
        ("erase-to-start", cat!["ABCDEF", CSI, "1;3H", CSI, "1K"]),
        (
            "erase-display-below",
            cat!["A\r\nB\r\nC", CSI, "2;1H", CSI, "0J"],
        ),
        (
            "erase-display-above",
            cat!["A\r\nB\r\nC", CSI, "2;1H", CSI, "1J"],
        ),
        ("scroll-up-one", cat!["A\r\nB\r\nC\r\nD\r\nE\r\nF\r\nG"]),
        ("scroll-up-many", cat!["X\r\n".repeat(12)]),
        (
            "scroll-region-up",
            cat![CSI, "2;5r", CSI, "2;1H", "Y\r\n".repeat(6)],
        ),
        ("insert-line", cat!["A\r\nB\r\nC", CSI, "2;1H", CSI, "2L"]),
        ("delete-line", cat!["A\r\nB\r\nC", CSI, "1;1H", CSI, "1M"]),
        ("insert-char", cat!["ABCDEF", CSI, "1;3H", CSI, "3@"]),
        ("delete-char", cat!["ABCDEF", CSI, "1;3H", CSI, "3P"]),
        ("erase-char", cat!["ABCDEF", CSI, "1;3H", CSI, "3X"]),
        ("scroll-up-su", cat!["A\r\nB\r\nC", CSI, "2S"]),
        ("scroll-down-sd", cat!["A\r\nB\r\nC", CSI, "2T"]),
        ("scroll-left", cat!["ABCDEF", CSI, "?69h", CSI, "3 @"]),
        ("scroll-right", cat!["ABCDEF", CSI, "?69h", CSI, "3 A"]),
        ("reverse-index", cat![CSI, "1;1H", ESC, "M", ESC, "M"]),
        ("index-at-bottom", cat![CSI, "6;1H", ESC, "D", ESC, "D"]),
        ("wide-glyph", cat!["中中"]),
        ("combining", cat!["e\u{301}f"]),
        ("wrap", cat!["x".repeat(25)]),
        ("wrap-wide", cat!["中".repeat(11)]),
        ("decaln", cat![ESC, "#8"]),
        ("reverse-video", cat!["ABC", CSI, "?5h", "DEF"]),
        ("reverse-video-off", cat!["ABC", CSI, "?5h", CSI, "?5l"]),
        ("altscreen-in", cat!["ABC", CSI, "?1049h", "DEF"]),
        (
            "altscreen-out",
            cat!["ABC", CSI, "?1049h", "DEF", CSI, "?1049l"],
        ),
        ("sgr-then-paint", cat![CSI, "1;31m", "ABC"]),
        ("cursor-only", cat![CSI, "3;7H"]),
        ("cursor-then-cell", cat![CSI, "3;7H", "Z"]),
        ("bell", cat!["A\x07B"]),
        ("tab-fill", cat!["A\tB\tC"]),
        ("cr-overwrite", cat!["ABCDEF\rXY"]),
        ("backspace-overwrite", cat!["ABC\x08\x08Z"]),
        (
            "protected-erase",
            cat![CSI, "1\"q", "PP", CSI, "0\"q", "QQ", CSI, "?2J"],
        ),
        ("lineinfo-dwl", cat![ESC, "#6", "ABC"]),
        (
            "lineinfo-dhl",
            cat![ESC, "#3", "ABC", "\r\n", ESC, "#4", "DEF"],
        ),
        ("nothing", cat![""]),
    ]
}

pub(super) fn run(rows: &mut Rows) {
    let scripts = scripts();
    let sizes = [Damage::Cell, Damage::Row, Damage::Screen, Damage::Scroll];
    for (merge, size) in (0..).zip(sizes) {
        for (name, script) in &scripts {
            for (want, moves) in [(false, "nomv"), (true, "mv")] {
                let setup = Setup::screen()
                    .damage(size)
                    .altscreen(true)
                    .want_moverect(want);
                let mut term = Term::new(setup);
                term.write(script);
                let label = format!("v9/m{merge}/{name}/{moves}");
                rows.screen(label, &term, &format!("merge={merge}"));
            }
        }
    }
}
