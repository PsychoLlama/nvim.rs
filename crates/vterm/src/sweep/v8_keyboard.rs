//! v8: the key encoders. Every named key, function key and keypad key, and
//! a set of characters, under each modifier combination and the modes that
//! change the answer (DECCKM, DECKPAM, LNM, the kitty disambiguation flag),
//! plus bracketed paste.
//!
//! The cursor and keypad keys must answer different escapes across the
//! `plain`/`ckm`/`kpam`/`both` setups: this section is the only gate on the
//! encoder, which is pure and has no other observable.

#![forbid(unsafe_code)]

use super::Rows;
use super::term::{CSI, ESC, Setup, Term, cat};
use crate::keycodes::VTermKey;
use crate::vterm::{VTERM_KEY_FUNCTION_0, VTERM_KEY_KP_0};

const NAMED_KEYS: [&str; 15] = [
    "NONE",
    "ENTER",
    "TAB",
    "BACKSPACE",
    "ESCAPE",
    "UP",
    "DOWN",
    "LEFT",
    "RIGHT",
    "INS",
    "DEL",
    "HOME",
    "END",
    "PAGEUP",
    "PAGEDOWN",
];

const KEYPAD_NAMES: [&str; 18] = [
    "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "MULT", "PLUS", "COMMA", "MINUS", "PERIOD",
    "DIVIDE", "ENTER", "EQUAL",
];

const CHARS: [(&str, u32); 24] = [
    ("a", 97),
    ("A", 65),
    ("z", 122),
    ("sp", 32),
    ("at", 64),
    ("lbr", 91),
    ("bsl", 92),
    ("rbr", 93),
    ("caret", 94),
    ("us", 95),
    ("grave", 96),
    ("q", 63),
    ("digit0", 48),
    ("digit9", 57),
    ("nul", 0),
    ("tab", 9),
    ("cr", 13),
    ("esc", 27),
    ("del", 127),
    ("eacute", 0xe9),
    ("cjk", 0x4e2d),
    ("emoji", 0x1f600),
    ("max", 0x0010_ffff),
    ("past-max", 0x0011_0000),
];

/// Every key the encoder knows, and one past the keypad's end.
fn keys() -> Vec<(String, VTermKey)> {
    let mut keys: Vec<(String, VTermKey)> = Vec::new();
    keys.extend(
        (0..)
            .zip(NAMED_KEYS)
            .map(|(key, name)| (name.to_owned(), key)),
    );
    keys.extend((1..=20).map(|number| (format!("F{number}"), VTERM_KEY_FUNCTION_0 + number)));
    let keypad = (VTERM_KEY_KP_0..).zip(KEYPAD_NAMES);
    keys.extend(keypad.map(|(key, name)| (format!("KP_{name}"), key)));
    keys.push(("PAST_END".to_owned(), 1024));
    keys
}

pub(super) fn run(rows: &mut Rows) {
    let keys = keys();
    for (setup_name, before) in [
        ("plain", cat![""]),
        ("ckm", cat![CSI, "?1h"]),
        ("kpam", cat![ESC, "="]),
        ("both", cat![CSI, "?1h", ESC, "="]),
    ] {
        for (key_name, key) in &keys {
            for mods in 0..=7 {
                let mut term = Term::new(Setup::state());
                term.write(&before);
                term.forget();
                term.vt.keyboard_key(*key, mods);
                let label = format!("v8/key/{setup_name}/{key_name}/m{mods}");
                rows.state(label, &term, "");
            }
        }
    }
    for (setup_name, before) in [
        ("plain", cat![""]),
        ("lnm", cat![CSI, "20h"]),
        ("kitty", cat![CSI, ">1u"]),
    ] {
        for (char_name, codepoint) in CHARS {
            for mods in 0..=7 {
                let mut term = Term::new(Setup::state());
                term.write(&before);
                term.forget();
                term.vt.keyboard_unichar(codepoint, mods);
                let label = format!("v8/uni/{setup_name}/{char_name}/m{mods}");
                rows.state(label, &term, "");
            }
        }
    }
    for (name, before) in [
        ("default", cat![""]),
        ("bp-on", cat![CSI, "?2004h"]),
        ("bp-off", cat![CSI, "?2004l"]),
    ] {
        let mut term = Term::new(Setup::state());
        term.write(before);
        term.forget();
        term.vt.keyboard_start_paste();
        term.vt.keyboard_unichar(97, 0);
        term.vt.keyboard_end_paste();
        rows.state(format!("v8/paste/{name}"), &term, "");
    }
}
