//! The colours a terminal pen can name.
//!
//! An indexed colour resolves through a 256-entry palette. Its first sixteen
//! slots are the ANSI colours, which the host may repaint at runtime, so they
//! live in the terminal state; everything above them is fixed — a 6x6x6 RGB
//! cube followed by 24 greys.
//!
//! Ported from libvterm, Copyright (c) 2008 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libvterm-LICENSE.txt.

#![forbid(unsafe_code)]

use crate::types::Color;

/// A colour with all four of its bytes zero: what libvterm's zeroed
/// allocations held before anything set one.
pub(crate) const UNSET: Color = Color::rgb(0, 0, 0);

/// A literal grey of the given level.
const fn grey(level: u8) -> Color {
    Color::rgb(level, level, level)
}

/// The ANSI colours a terminal starts with: eight base colours, then their
/// high-intensity counterparts. The base white is 0xe0 rather than 0xff so
/// that high-intensity white still reads as brighter.
const ANSI_DEFAULTS: [Color; 16] = [
    Color::rgb(0, 0, 0),       // black
    Color::rgb(224, 0, 0),     // red
    Color::rgb(0, 224, 0),     // green
    Color::rgb(224, 224, 0),   // yellow
    Color::rgb(0, 0, 224),     // blue
    Color::rgb(224, 0, 224),   // magenta
    Color::rgb(0, 224, 224),   // cyan
    Color::rgb(224, 224, 224), // white, i.e. light grey
    Color::rgb(128, 128, 128), // bright black
    Color::rgb(255, 64, 64),   // bright red
    Color::rgb(64, 255, 64),   // bright green
    Color::rgb(255, 255, 64),  // bright yellow
    Color::rgb(64, 64, 255),   // bright blue
    Color::rgb(255, 64, 255),  // bright magenta
    Color::rgb(64, 255, 255),  // bright cyan
    Color::rgb(255, 255, 255), // bright white, for real
];

/// The six levels one axis of the 216-colour cube steps through.
const CUBE_LEVELS: [u8; 6] = [0x00, 0x33, 0x66, 0x99, 0xcc, 0xff];

/// The 24 greys that follow the colour cube. Neither end is pure black or
/// pure white — those are reachable through the cube.
const GREYS: [u8; 24] = [
    0x00, 0x0b, 0x16, 0x21, 0x2c, 0x37, 0x42, 0x4d, 0x58, 0x63, 0x6e, 0x79, 0x85, 0x90, 0x9b, 0xa6,
    0xb1, 0xbc, 0xc7, 0xd2, 0xdd, 0xe8, 0xf3, 0xff,
];

/// The colour ANSI palette slot `index` holds before the host repaints it,
/// or `None` outside the sixteen ANSI slots.
pub(crate) fn ansi_default(index: i64) -> Option<Color> {
    usize::try_from(index)
        .ok()
        .and_then(|i| ANSI_DEFAULTS.get(i))
        .copied()
}

/// The colour of palette slot `index`, for the part of the palette the host
/// cannot repaint: the 6x6x6 cube at 16-231 and the grey ramp at 232-255.
/// Slots 0-15 live in the terminal state, so they are not answered here.
pub(crate) fn fixed_palette(index: i64) -> Option<Color> {
    match index {
        16..=231 => {
            let cube = usize::try_from(index - 16).expect("the arm bounds it to 0..=215");
            Some(Color::rgb(
                CUBE_LEVELS[cube / 36],
                CUBE_LEVELS[cube / 6 % 6],
                CUBE_LEVELS[cube % 6],
            ))
        }
        232..=255 => {
            let step = usize::try_from(index - 232).expect("the arm bounds it to 0..=23");
            Some(grey(GREYS[step]))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi_slots_are_the_sixteen_defaults() {
        assert_eq!(ansi_default(0), Some(Color::rgb(0, 0, 0)));
        assert_eq!(ansi_default(7), Some(Color::rgb(224, 224, 224)));
        assert_eq!(ansi_default(15), Some(Color::rgb(255, 255, 255)));
        assert_eq!(ansi_default(16), None);
        assert_eq!(ansi_default(-1), None);
    }

    #[test]
    fn ansi_slots_are_not_part_of_the_fixed_palette() {
        for index in -1..16 {
            assert_eq!(fixed_palette(index), None, "slot {index}");
        }
    }

    #[test]
    fn cube_steps_blue_fastest_and_red_slowest() {
        assert_eq!(fixed_palette(16), Some(Color::rgb(0, 0, 0)));
        assert_eq!(fixed_palette(17), Some(Color::rgb(0, 0, 0x33)));
        assert_eq!(fixed_palette(22), Some(Color::rgb(0, 0x33, 0)));
        assert_eq!(fixed_palette(52), Some(Color::rgb(0x33, 0, 0)));
        assert_eq!(fixed_palette(231), Some(Color::rgb(0xff, 0xff, 0xff)));
    }

    #[test]
    fn grey_ramp_spans_the_last_24_slots() {
        assert_eq!(fixed_palette(232), Some(Color::rgb(0, 0, 0)));
        assert_eq!(fixed_palette(243), Some(Color::rgb(0x79, 0x79, 0x79)));
        assert_eq!(fixed_palette(255), Some(Color::rgb(0xff, 0xff, 0xff)));
        assert_eq!(fixed_palette(256), None);
    }

    #[test]
    fn every_slot_from_16_to_255_resolves() {
        for index in 16..256 {
            assert!(fixed_palette(index).is_some(), "slot {index}");
        }
    }
}
