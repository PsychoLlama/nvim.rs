//! The terminal's modes: the ANSI ones, the DEC private ones, the kitty
//! key-encoding stack, and the reset that puts them all back.
//!
//! Ported from libvterm, Copyright (c) 2008 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libvterm-LICENSE.txt.

#![forbid(unsafe_code)]

use core::fmt::Write;

use crate::internal::{KeyEncodingFlags, KeyEncodingStack, MouseProtocol};
use crate::output::EscapeSeq;
use crate::state::{PenChange, StateCx};
use crate::text::save_cursor;
use crate::types::{CursorShape, DoubleHeight, MouseMode, Prop, Rect};
use crate::vterm::{VERSION_MAJOR, VERSION_MINOR};

/// The progressive-enhancement bits of the kitty keyboard protocol.
/// <https://sw.kovidgoyal.net/kitty/keyboard-protocol/#progressive-enhancement>
pub(crate) const KEY_ENCODING_DISAMBIGUATE: i32 = 0x1;
pub(crate) const KEY_ENCODING_REPORT_EVENTS: i32 = 0x2;
pub(crate) const KEY_ENCODING_REPORT_ALTERNATE: i32 = 0x4;
pub(crate) const KEY_ENCODING_REPORT_ALL_KEYS: i32 = 0x8;
pub(crate) const KEY_ENCODING_REPORT_ASSOCIATED: i32 = 0x10;

// ---------------------------------------------------------------- ANSI modes

/// `SM` / `RM`: the two ANSI modes this terminal implements.
pub(super) fn set_ansi_mode(state: &mut StateCx<'_>, num: i32, on: bool) {
    match num {
        4 => state.mode.insert = on,   // IRM - ECMA-48 7.2.10
        20 => state.mode.newline = on, // LNM - ANSI X3.4-1977
        _ => {}
    }
}

// ----------------------------------------------------------- DEC private modes

/// `CSI ? … h` / `CSI ? … l`: the DEC private modes.
pub(super) fn set_dec_mode(state: &mut StateCx<'_>, num: i32, on: bool) {
    match num {
        1 => state.mode.cursor = on, // DECCKM - cursor keys
        5 => {
            state.set_termprop(Prop::Reverse(on));
        }
        6 => {
            // DECOM - origin mode. Switching it homes the cursor into
            // whichever origin now applies.
            let oldpos = state.pos;
            state.mode.origin = on;
            state.pos.row = if on { state.scrollregion_top } else { 0 };
            state.pos.col = if on { state.scroll_left() } else { 0 };
            state.update_cursor(oldpos, true);
        }
        7 => state.mode.autowrap = on,
        12 => {
            state.set_termprop(Prop::CursorBlink(on));
        }
        25 => {
            state.set_termprop(Prop::CursorVisible(on));
        }
        69 => {
            // DECVSSM / DECLRMM - left and right margins. Turning them on
            // must clear every line's double-width and double-height marks.
            state.mode.leftrightmargin = on;
            if on {
                for row in 0..state.rows {
                    state.set_lineinfo(row, true, false, DoubleHeight::Off);
                }
            }
        }
        1000 | 1002 | 1003 => {
            let level = match (on, num) {
                (false, _) => MouseMode::None,
                (true, 1000) => MouseMode::Click,
                (true, 1002) => MouseMode::Drag,
                (true, _) => MouseMode::Move,
            };
            state.set_termprop(Prop::Mouse(level));
        }
        1004 => {
            state.set_termprop(Prop::FocusReport(on));
            state.mode.report_focus = on;
        }
        1005 => {
            state.mouse_protocol = if on {
                MouseProtocol::Utf8
            } else {
                MouseProtocol::X10
            }
        }
        1006 => {
            state.mouse_protocol = if on {
                MouseProtocol::Sgr
            } else {
                MouseProtocol::X10
            }
        }
        1015 => {
            state.mouse_protocol = if on {
                MouseProtocol::Rxvt
            } else {
                MouseProtocol::X10
            }
        }
        1047 => {
            state.set_termprop(Prop::AltScreen(on));
        }
        1048 => save_cursor(state, on),
        1049 => {
            state.set_termprop(Prop::AltScreen(on));
            save_cursor(state, on);
        }
        2004 => state.mode.bracketpaste = on,
        2026 => {
            state.set_termprop(Prop::SyncOutput(on));
        }
        2031 => {
            state.set_termprop(Prop::ThemeUpdates(on));
        }
        _ => {}
    }
}

/// `CSI ? … $ p` (DECRQM): report whether a DEC private mode is set. A mode
/// this terminal does not know reports as "not recognised".
pub(super) fn request_dec_mode(state: &mut StateCx<'_>, num: i32) {
    let set = match num {
        1 => Some(state.mode.cursor),
        5 => Some(state.mode.screen),
        6 => Some(state.mode.origin),
        7 => Some(state.mode.autowrap),
        12 => Some(state.mode.cursor_blink),
        25 => Some(state.mode.cursor_visible),
        69 => Some(state.mode.leftrightmargin),
        1000 => Some(state.mouse_mode == MouseMode::Click),
        1002 => Some(state.mouse_mode == MouseMode::Drag),
        1003 => Some(state.mouse_mode == MouseMode::Move),
        1004 => Some(state.mode.report_focus),
        1005 => Some(state.mouse_protocol == MouseProtocol::Utf8),
        1006 => Some(state.mouse_protocol == MouseProtocol::Sgr),
        1015 => Some(state.mouse_protocol == MouseProtocol::Rxvt),
        1047 => Some(state.mode.alt_screen),
        2004 => Some(state.mode.bracketpaste),
        2026 => Some(state.mode.synchronized_output),
        2031 => Some(state.mode.theme_updates),
        _ => None,
    };
    let reply = match set {
        Some(true) => 1,
        Some(false) => 2,
        None => 0,
    };
    let mut seq = EscapeSeq::csi(state.ctrl8bit());
    let _ = write!(seq, "?{num};{reply}$y");
    state.reply(&seq);
}

/// `CSI > q` (XTVERSION): name the terminal and its version.
pub(super) fn request_version_string(state: &mut StateCx<'_>) {
    let ctrl8bit = state.ctrl8bit();
    let mut seq = EscapeSeq::dcs(ctrl8bit);
    let _ = write!(seq, ">|libvterm({VERSION_MAJOR}.{VERSION_MINOR})");
    seq.terminate(ctrl8bit);
    state.reply(&seq);
}

// ------------------------------------------------------ key-encoding flags

/// Every enhancement turned off.
fn no_flags() -> KeyEncodingFlags {
    KeyEncodingFlags::default()
}

/// The flag stack for the screen that is currently showing. The two screens
/// keep separate stacks so that a full-screen program cannot leak its key
/// encoding back to the shell.
fn flag_stack<'s>(state: &'s mut StateCx<'_>) -> &'s mut KeyEncodingStack {
    let screen = state.active_buffer();
    &mut state.key_encoding_stacks[screen]
}

/// `CSI ? u`: report the flags on top of the stack.
pub(super) fn request_key_encoding_flags(state: &mut StateCx<'_>) {
    let stack = flag_stack(state);
    debug_assert!(stack.size > 0);
    let flags = stack.items[usize::from(stack.size - 1)];
    let mut reply = 0;
    for (bit, set) in [
        (KEY_ENCODING_DISAMBIGUATE, flags.disambiguate),
        (KEY_ENCODING_REPORT_EVENTS, flags.report_events),
        (KEY_ENCODING_REPORT_ALTERNATE, flags.report_alternate),
        (KEY_ENCODING_REPORT_ALL_KEYS, flags.report_all_keys),
        (KEY_ENCODING_REPORT_ASSOCIATED, flags.report_associated),
    ] {
        if set {
            reply |= bit;
        }
    }
    let mut seq = EscapeSeq::csi(state.ctrl8bit());
    let _ = write!(seq, "?{reply}u");
    state.reply(&seq);
}

/// `CSI = u`: replace the flags on top of the stack.
///
/// Mode 1 is meant to set exactly the bits in `arg`, mode 2 to add them and
/// mode 3 to remove them. Upstream builds a fresh set of flags whatever the
/// mode and replaces the top of the stack with it, so 2 and 3 do not really
/// add to or subtract from what was there; a bit `arg` does not name always
/// ends up clear, and only the meaning of a named bit varies.
pub(super) fn set_key_encoding_flags(state: &mut StateCx<'_>, arg: i32, mode: i32) {
    let set = mode != 3;
    let named = |bit: i32| arg & bit != 0 && set;
    let mut flags = no_flags();
    flags.disambiguate = named(KEY_ENCODING_DISAMBIGUATE);
    flags.report_events = named(KEY_ENCODING_REPORT_EVENTS);
    flags.report_alternate = named(KEY_ENCODING_REPORT_ALTERNATE);
    flags.report_all_keys = named(KEY_ENCODING_REPORT_ALL_KEYS);
    flags.report_associated = named(KEY_ENCODING_REPORT_ASSOCIATED);

    let stack = flag_stack(state);
    debug_assert!(stack.size > 0);
    let top = usize::from(stack.size - 1);
    stack.items[top] = flags;
}

/// `CSI > u`: push a new set of flags, evicting the oldest when the stack is
/// already full.
pub(super) fn push_key_encoding_flags(state: &mut StateCx<'_>, arg: i32) {
    let stack = flag_stack(state);
    let depth = stack.items.len();
    debug_assert!(usize::from(stack.size) <= depth);
    if usize::from(stack.size) == depth {
        stack.items.rotate_left(1);
    } else {
        stack.size += 1;
    }
    set_key_encoding_flags(state, arg, 1);
}

/// `CSI < u`: pop `arg` entries. Popping the stack empty resets the flags.
pub(super) fn pop_key_encoding_flags(state: &mut StateCx<'_>, arg: i32) {
    let stack = flag_stack(state);
    match u8::try_from(arg) {
        Ok(pop) if pop < stack.size => stack.size -= pop,
        Err(_) if arg < 0 => {}
        _ => {
            stack.size = 1;
            stack.items[0] = no_flags();
        }
    }
}

// ---------------------------------------------------------------------- reset

/// Returns the terminal to its power-on settings. A hard reset also homes the
/// cursor and clears the screen; a soft one (DECSTR) leaves both alone.
pub(super) fn reset(state: &mut StateCx<'_>, hard: bool) {
    state.scrollregion_top = 0;
    state.scrollregion_bottom = -1;
    state.scrollregion_left = 0;
    state.scrollregion_right = -1;

    state.mode.keypad = false;
    state.mode.cursor = false;
    state.mode.autowrap = true;
    state.mode.insert = false;
    state.mode.newline = false;
    state.mode.alt_screen = false;
    state.mode.origin = false;
    state.mode.leftrightmargin = false;
    state.mode.bracketpaste = false;
    state.mode.report_focus = false;
    state.mouse_mode = MouseMode::None;
    state.set_ctrl8bit(false);

    state.reset_tabstops();
    for row in 0..state.rows {
        state.set_lineinfo(row, true, false, DoubleHeight::Off);
    }

    state.init_consumer_pen();
    state.change_pen(PenChange::Reset);
    state.reset_charsets();
    state.gl_set = 0;
    state.gr_set = 1;
    state.gsingle_set = 0;
    state.protected_cell = false;

    state.set_termprop(Prop::CursorVisible(true));
    state.set_termprop(Prop::CursorBlink(true));
    state.set_termprop(Prop::CursorShape(CursorShape::Block));

    if hard {
        state.pos.row = 0;
        state.pos.col = 0;
        state.at_phantom = false;
        let rect = Rect {
            start_row: 0,
            end_row: state.rows,
            start_col: 0,
            end_col: state.cols,
        };
        state.erase(rect, false);
    }
}
