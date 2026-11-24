//! v7: the mouse encoders. X10, UTF-8, rxvt and SGR reports of clicks, drags
//! and motion under every modifier, positions out to where each encoding
//! runs out of room, and the order the protocol modes displace each other.
//!
//! The four protocols must answer four different `out=` encodings for the
//! same gesture: this section is the only gate on the encoder, which is pure
//! and has no other observable.

#![forbid(unsafe_code)]

use super::Rows;
use super::term::{CSI, Setup, Term, cat};
use crate::keycodes::VTermModifier;
use crate::vterm::{VTERM_MOD_ALT, VTERM_MOD_CTRL, VTERM_MOD_NONE, VTERM_MOD_SHIFT};

const PROTOCOLS: [(&str, &str); 4] = [
    ("x10", ""),
    ("utf8", "\x1b[?1005h"),
    ("rxvt", "\x1b[?1015h"),
    ("sgr", "\x1b[?1006h"),
];

const REPORTING: [(&str, &str); 4] = [
    ("click", "?1000h"),
    ("drag", "?1002h"),
    ("move", "?1003h"),
    ("off", "?1000l"),
];

const MODIFIERS: [(&str, VTermModifier); 5] = [
    ("none", VTERM_MOD_NONE),
    ("shift", VTERM_MOD_SHIFT),
    ("alt", VTERM_MOD_ALT),
    ("ctrl", VTERM_MOD_CTRL),
    ("all", 7),
];

/// The order the protocol modes are switched in.
const ORDERS: [(&str, &[&str]); 9] = [
    ("1005then1006", &["?1005h", "?1006h"]),
    ("1006then1005", &["?1006h", "?1005h"]),
    ("1015then1006", &["?1015h", "?1006h"]),
    ("1006then1015", &["?1006h", "?1015h"]),
    ("1006on-off", &["?1006h", "?1006l"]),
    ("1005on-off", &["?1005h", "?1005l"]),
    ("1015on-off", &["?1015h", "?1015l"]),
    ("all-on", &["?1005h", "?1006h", "?1015h"]),
    (
        "all-off",
        &["?1005h", "?1006h", "?1015h", "?1005l", "?1006l", "?1015l"],
    ),
];

pub(super) fn run(rows: &mut Rows) {
    for (protocol, select) in PROTOCOLS {
        for (reporting, mode) in REPORTING {
            for (modifier, mods) in MODIFIERS {
                for button in [1, 2, 3, 4, 5, 8] {
                    let mut term = Term::new(Setup::state());
                    term.write(cat![CSI, mode, select]);
                    term.vt.mouse_move(2, 3, VTERM_MOD_NONE);
                    term.forget();
                    term.vt.mouse_button(button, true, mods);
                    term.vt.mouse_button(button, false, mods);
                    let label = format!("v7/btn/{protocol}/{reporting}/{modifier}/{button}");
                    let held = format!("mouse={}", term.state().mouse_buttons);
                    rows.state(label, &term, &held);
                }
                let mut term = Term::new(Setup::state());
                term.write(cat![CSI, mode, select]);
                term.vt.mouse_move(1, 1, VTERM_MOD_NONE);
                term.forget();
                term.vt.mouse_move(4, 9, mods);
                let label = format!("v7/move/{protocol}/{reporting}/{modifier}");
                rows.state(label, &term, "");

                let mut term = Term::new(Setup::state());
                term.write(cat![CSI, mode, select]);
                term.vt.mouse_move(1, 1, VTERM_MOD_NONE);
                term.vt.mouse_button(1, true, VTERM_MOD_NONE);
                term.forget();
                term.vt.mouse_move(3, 7, mods);
                term.vt.mouse_button(1, false, mods);
                let label = format!("v7/drag/{protocol}/{reporting}/{modifier}");
                rows.state(label, &term, "");
            }
        }
        // Positions: the encodings differ in exactly how they run out of
        // room.
        for at in [0, 1, 32, 93, 94, 200, 222, 223, 1000, 65535] {
            let mut term = Term::new(Setup::state().size(6, 20));
            term.write(cat![CSI, "?1003h", select]);
            term.forget();
            term.vt.mouse_move(at, at, VTERM_MOD_NONE);
            term.vt.mouse_button(1, true, VTERM_MOD_NONE);
            rows.state(format!("v7/pos/{protocol}/{at}_{at}"), &term, "");
        }
    }
    // Protocol selection order: 1005/1006/1015 are mutually exclusive, and
    // turning one off does not restore the one it displaced.
    for (name, order) in ORDERS {
        let mut term = Term::new(Setup::state());
        term.write(cat![CSI, "?1000h"]);
        for seq in order {
            term.write(cat![CSI, seq]);
        }
        term.forget();
        term.vt.mouse_move(5, 5, VTERM_MOD_NONE);
        term.vt.mouse_button(1, true, VTERM_MOD_NONE);
        rows.state(format!("v7/proto/{name}"), &term, "");
    }
}
