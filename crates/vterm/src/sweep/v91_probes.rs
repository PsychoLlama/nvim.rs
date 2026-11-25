//! v91: the inputs that could end the process -- degenerate sizes, counts
//! at the edge of an `int`, floods of arguments, intermediates and combining
//! characters, strings far past every buffer, and events from outside the
//! screen.
//!
//! The first implementation ran each in a child process, because an abort
//! would have taken the sweep with it, and its row was the child's exit
//! status. Here a probe runs in place: its row says it answered (`r` is how
//! many bytes its last write took, or 1 for a probe that ends on an event),
//! and a panic fails the test.

#![forbid(unsafe_code)]

use super::Rows;
use super::sig::{Json, canon};
use super::term::{CSI, ESC, ST, Setup, Term, cat};
use crate::host::GlyphTable;
use crate::keyboard::{Key, Modifiers};
use crate::vterm::{OutputSink, Terminal};

type Probe = fn() -> usize;

const PROBES: [(&str, Probe); 32] = [
    ("huge-size", || {
        let mut term = Term::new(Setup::screen());
        term.set_size(2000, 2000);
        term.write("x")
    }),
    ("zero-size", || {
        let mut term = Term::new(Setup::screen());
        term.vt.set_size(0, 0);
        term.write("x")
    }),
    ("negative-size", || {
        let mut term = Term::new(Setup::screen());
        term.vt.set_size(-1, -1);
        term.write("x")
    }),
    ("one-by-one", || {
        let mut term = Term::new(Setup::screen().size(1, 1));
        term.write("中".repeat(20))
    }),
    ("csi-arg-overflow", || {
        let mut term = Term::new(Setup::screen());
        term.write(cat![CSI, "9".repeat(40), "H"])
    }),
    ("csi-many-args", || {
        let mut term = Term::new(Setup::screen());
        term.write(cat![CSI, "1;".repeat(200), "1H"])
    }),
    ("csi-many-intermed", || {
        let mut term = Term::new(Setup::screen());
        term.write(cat![CSI, " ".repeat(200), "q"])
    }),
    ("csi-many-leader", || {
        let mut term = Term::new(Setup::screen());
        term.write(cat![CSI, "?".repeat(200), "1h"])
    }),
    ("esc-many-intermed", || {
        let mut term = Term::new(Setup::screen());
        term.write(cat![ESC, "#".repeat(200), "8"])
    }),
    ("osc-huge", || {
        let mut term = Term::new(Setup::screen());
        term.write(cat![ESC, "]0;", "a".repeat(200_000), ST])
    }),
    ("dcs-huge", || {
        let mut term = Term::new(Setup::screen());
        term.write(cat![ESC, "P", "b".repeat(200_000), ST])
    }),
    ("sel-huge", || {
        let mut term = Term::new(Setup::screen().selection(8));
        term.write(cat![ESC, "]52;c;", "YQ==".repeat(20_000), ST])
    }),
    ("sel-nobuffer", || {
        let mut term = Term::new(Setup::state().selection(0));
        term.write(cat![ESC, "]52;c;aGVsbG8=", ST])
    }),
    ("scroll-huge", || {
        let mut term = Term::new(Setup::screen());
        term.write(cat![CSI, "2147483647S"])
    }),
    ("scroll-region-inverted", || {
        let mut term = Term::new(Setup::screen());
        term.write(cat![CSI, "6;1r"]);
        term.write("x\r\n".repeat(20))
    }),
    ("margins-inverted", || {
        let mut term = Term::new(Setup::screen());
        term.write(cat![CSI, "?69h", CSI, "15;2s"]);
        term.write("x".repeat(40))
    }),
    ("insert-huge", || {
        let mut term = Term::new(Setup::screen());
        term.write(cat!["abc", CSI, "2147483647@"])
    }),
    ("delete-huge", || {
        let mut term = Term::new(Setup::screen());
        term.write(cat!["abc", CSI, "2147483647P"])
    }),
    ("erase-huge", || {
        let mut term = Term::new(Setup::screen());
        term.write(cat!["abc", CSI, "2147483647X"])
    }),
    ("repeat-huge", || {
        let mut term = Term::new(Setup::screen());
        term.write(cat!["a", CSI, "2147483647b"])
    }),
    ("tab-huge", || {
        let mut term = Term::new(Setup::screen());
        term.write(cat![CSI, "2147483647I", CSI, "2147483647Z"])
    }),
    ("kitty-overflow", || {
        let mut term = Term::new(Setup::state());
        for _ in 0..200 {
            term.write(cat![CSI, ">31u"]);
        }
        term.write(cat![CSI, "<200u"])
    }),
    ("palette-out-of-range", || {
        let mut term = Term::new(Setup::screen());
        term.write(cat![ESC, "]4;99999;#ff0000", ST])
    }),
    ("combining-flood", || {
        let mut term = Term::new(Setup::screen());
        term.write(cat!["a", "\u{301}".repeat(500)])
    }),
    ("grapheme-buf-overflow", || {
        let mut term = Term::new(Setup::screen());
        term.write(cat!["\u{1f468}\u{200d}".repeat(40), "\u{1f4bb}"])
    }),
    ("wide-at-last-col", || {
        let mut term = Term::new(Setup::screen().size(2, 2));
        term.write("x中")
    }),
    ("reflow-to-one-col", || {
        let mut term = Term::new(Setup::screen().reflow(true));
        term.write("abcdefghij".repeat(6));
        term.vt.set_size(6, 1);
        term.write("z")
    }),
    ("sb-pop-empty", || {
        let mut term = Term::new(Setup::screen().size(3, 8));
        term.set_size(20, 8);
        term.write("z")
    }),
    ("mouse-negative", || {
        let mut term = Term::new(Setup::state());
        term.write(cat![CSI, "?1003h", CSI, "?1006h"]);
        term.vt.mouse_move(-5, -5, Modifiers::NONE);
        term.vt.mouse_button(-1, true, Modifiers::NONE);
        term.vt.mouse_button(99, true, Modifiers::NONE);
        1
    }),
    ("key-past-max", || {
        let mut term = Term::new(Setup::state());
        let all = Modifiers::from_bits(7);
        if let Some(key) = Key::from_code(u32::MAX) {
            term.vt.keyboard_key(key, all);
        }
        term.vt.keyboard_key(Key::Function(u8::MAX), all);
        term.vt.keyboard_unichar(u32::MAX, all);
        1
    }),
    ("output-overflow", || {
        // No sink: the replies collect in the terminal's own buffer, and
        // those that no longer fit are dropped.
        let mut term = Term::new(Setup::state());
        term.vt.set_output_sink(OutputSink::Buffer);
        for _ in 0..5000 {
            term.write(cat![CSI, "5n"]);
        }
        1
    }),
    ("no-callbacks", || {
        let mut vt = Terminal::new(6, 20, Box::new(GlyphTable::shared()));
        vt.set_utf8(true);
        vt.state_reset(true);
        let input = cat!["abc", CSI, "2J", ESC, "]0;t", ST];
        vt.write(&input);
        input.len()
    }),
];

pub(super) fn run(rows: &mut Rows) {
    for (name, probe) in PROBES {
        let taken = probe().to_string();
        let json = canon(vec![("r", Json::Text(taken.as_bytes()))]);
        rows.answer(
            format!("v91/{name}"),
            &[format!("answered r={taken}")],
            json,
        );
    }
}
