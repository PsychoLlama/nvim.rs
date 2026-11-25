#![forbid(unsafe_code)]

//! The terminal's reports -- mouse, cursor position and mode -- cut down to
//! the widths libtermkey keeps them in.
//!
//! libtermkey packs each report into the four bytes a key's `code` union
//! sets aside for it, and so keeps twelve bits of a column, eleven of a
//! line, sixteen of a mode number and a byte of everything else. The packing
//! is gone -- a key carries its report as fields -- but the widths are what
//! a program downstream has always seen, so the numbers are cut to them
//! here exactly as the packing cut them.
//!
//! Ported from libtermkey, Copyright (c) 2007-2011 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libtermkey-LICENSE.txt.

use crate::key::MouseEvent;

/// The low byte of `n`, as the C's `(char)` store keeps it.
pub(crate) fn low_byte(n: i32) -> u8 {
    n.to_le_bytes()[0]
}

/// The low two bytes of `n`.
fn low_word(n: i32) -> u16 {
    let bytes = n.to_le_bytes();
    u16::from_le_bytes([bytes[0], bytes[1]])
}

/// A screen position, counted from 1 as the terminal counts.
#[derive(PartialEq, Eq, Debug)]
pub(crate) struct Position {
    pub(crate) line: u16,
    pub(crate) col: u16,
}

impl Position {
    /// Twelve bits of column and eleven of line: anything past that is
    /// clamped rather than wrapped, and a negative number (a parameter that
    /// was left out reads as -1) keeps its low bits.
    ///
    /// Two upstream slips, neither of which any caller could have noticed:
    /// the parameters were named the other way round -- its `line` was
    /// written where its reader looked for the column, and every caller
    /// passed them in this order -- and it packed only two of the line's
    /// three high bits although the reader unpacked three, so a line past
    /// 1023 came back truncated (line 1024 read as line 0) despite the
    /// clamp promising 2047.
    pub(crate) fn new(col: i32, line: i32) -> Self {
        Self {
            line: low_word(line.min(0x7ff) & 0x7ff),
            col: low_word(col.min(0xfff) & 0xfff),
        }
    }
}

/// A mouse report: the button code with the modifier bits lifted out of
/// it, where it happened, and whether it was an SGR release (`CSI < ... m`),
/// which is otherwise indistinguishable from the press that shares its
/// button code.
#[derive(PartialEq, Eq, Debug)]
pub(crate) struct Mouse {
    pub(crate) code: u8,
    pub(crate) position: Position,
    pub(crate) sgr_release: bool,
}

/// Bits 2-4 of a button code are the modifiers held with it.
const BUTTON_MODIFIERS: u8 = 0x1c;

impl Mouse {
    /// Split a button code as the terminal sent it into the report's code
    /// and the modifiers.
    pub(crate) fn split_code(code: u8) -> (u8, i32) {
        (
            code & !BUTTON_MODIFIERS,
            i32::from(code & BUTTON_MODIFIERS) >> 2,
        )
    }

    /// The (event, button) the button code stands for. Button 0 means the
    /// event carries none, as for a release under the X10 protocol.
    pub(crate) fn decode(&self) -> (MouseEvent, u8) {
        let dragging = self.code & 0x20 != 0;
        let moving = if dragging {
            MouseEvent::Drag
        } else {
            MouseEvent::Press
        };
        // Clearing bits 2-5 drops the modifiers and the drag bit, leaving
        // the button group in bits 6-7 and the button within it in bits
        // 0-1.
        let code = self.code & !0x3c;
        let (mut event, button) = match code {
            // Left, middle, right.
            0..=2 => (moving, code + 1),
            3 => (MouseEvent::Release, 0),
            // Wheel up/down and horizontal wheel.
            64..=67 => (moving, code - 64 + 4),
            // The first two extended buttons. Upstream recognises no more,
            // so buttons 10 and 11 report as unknown.
            128..=129 => (moving, code - 128 + 8),
            _ => (MouseEvent::Unknown, 0),
        };
        if self.sgr_release {
            event = MouseEvent::Release;
        }
        (event, button)
    }
}

/// A DECRPM mode report: which mode, its value, and the private-mode
/// introducer (`?`, or 0 for an ANSI mode).
#[derive(PartialEq, Eq, Debug)]
pub(crate) struct Mode {
    pub(crate) initial: u8,
    pub(crate) mode: u16,
    pub(crate) value: u8,
}

impl Mode {
    pub(crate) fn new(initial: u8, mode: i32, value: i32) -> Self {
        Self {
            initial,
            mode: low_word(mode),
            value: low_byte(value),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn position(col: i32, line: i32) -> (u16, u16) {
        let position = Position::new(col, line);
        (position.line, position.col)
    }

    fn decode(code: u8) -> (MouseEvent, u8) {
        Mouse {
            code,
            position: Position::new(0, 0),
            sgr_release: false,
        }
        .decode()
    }

    #[test]
    fn a_position_is_kept_as_it_was_sent() {
        assert_eq!(position(1, 1), (1, 1));
        assert_eq!(position(30, 30), (30, 30));
        assert_eq!(position(500, 300), (300, 500));
    }

    #[test]
    fn positions_past_the_kept_width_clamp() {
        assert_eq!(position(0x1000, 0x800), (0x7ff, 0xfff));
        assert_eq!(position(4095, 2047), (2047, 4095));
        assert_eq!(position(1, 1024), (1024, 1));
    }

    #[test]
    fn an_omitted_coordinate_keeps_its_low_bits() {
        // What upstream's packing made of -1.
        assert_eq!(position(-1, -1), (0x7ff, 0xfff));
    }

    #[test]
    fn an_sgr_release_is_a_release_whatever_its_button() {
        let report = Mouse {
            code: 0,
            position: Position::new(500, 300),
            sgr_release: true,
        };
        assert_eq!(report.decode().0, MouseEvent::Release);
        assert_eq!((report.position.line, report.position.col), (300, 500));
    }

    #[test]
    fn button_groups_decode_to_their_numbers() {
        assert_eq!(decode(0), (MouseEvent::Press, 1));
        assert_eq!(decode(2), (MouseEvent::Press, 3));
        assert_eq!(decode(3), (MouseEvent::Release, 0));
        assert_eq!(decode(0x40), (MouseEvent::Press, 4));
        assert_eq!(decode(0x42), (MouseEvent::Press, 6));
        assert_eq!(decode(0x80), (MouseEvent::Press, 8));
        assert_eq!(decode(0x81), (MouseEvent::Press, 9));
    }

    #[test]
    fn the_drag_bit_turns_a_press_into_a_drag_but_not_a_release() {
        assert_eq!(decode(0x20), (MouseEvent::Drag, 1));
        assert_eq!(decode(0x23), (MouseEvent::Release, 0));
    }

    #[test]
    fn upstream_reports_no_button_past_the_ninth() {
        // Codes 0x82/0x83 would be buttons 10 and 11.
        assert_eq!(decode(0x82), (MouseEvent::Unknown, 0));
    }

    #[test]
    fn the_modifiers_ride_in_the_button_code() {
        assert_eq!(Mouse::split_code(0x10), (0, 4));
        assert_eq!(Mouse::split_code(0x3f), (0x23, 7));
    }

    #[test]
    fn a_mode_report_keeps_sixteen_bits_of_mode_and_eight_of_value() {
        let report = Mode::new(b'?', 1, 2);
        assert_eq!((report.initial, report.mode, report.value), (b'?', 1, 2));
        // Mode numbers use both bytes.
        assert_eq!(Mode::new(0, 2026, 1).mode, 2026);
        assert_eq!(Mode::new(0, 0x1_0001, 0x102).mode, 1);
        assert_eq!(Mode::new(0, 0x1_0001, 0x102).value, 2);
    }
}
