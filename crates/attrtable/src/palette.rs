//! The numbered colours of a terminal, which names some of them.

use core::ffi::CStr;

use cells::RgbValue;

/// A name for a colour of a terminal. Which number it has depends on how many
/// colours the terminal shows.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Name(usize);

/// A colour of a terminal.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Color {
    /// Its number.
    pub number: i32,
    /// Whether text has to be bold to get it, on a terminal that shows the light
    /// colours only that way. `None` on any other.
    pub is_bold: Option<bool>,
}

impl Name {
    /// The name that `name` is, whatever its case. `NONE` is one.
    pub fn find(name: &[u8]) -> Option<Self> {
        let is_it = |known: &&CStr| known.to_bytes().eq_ignore_ascii_case(name);
        NAMES.iter().position(is_it).map(Self)
    }

    /// Its colour on a terminal that shows `count` of them. `None` for `NONE`.
    pub fn color(self, count: i32) -> Option<Color> {
        let Self(index) = self;
        let numbers = match count {
            8 | 16 => &NUMBERS_LIGHT,
            88 => &NUMBERS_88,
            256.. => &NUMBERS_256,
            _ => &NUMBERS_16,
        };
        let &number = numbers.get(index)?;
        // The light half of eight colours is the dark half and bold.
        let (number, is_bold) = if count == 8 {
            (number & 7, Some(number & 8 != 0))
        } else {
            (number, None)
        };
        Some(Color { number, is_bold })
    }
}

/// `NONE`, which is no colour, is the last, and the tables below end before it.
static NAMES: [&CStr; 28] = [
    c"Black",
    c"DarkBlue",
    c"DarkGreen",
    c"DarkCyan",
    c"DarkRed",
    c"DarkMagenta",
    c"Brown",
    c"DarkYellow",
    c"Gray",
    c"Grey",
    c"LightGray",
    c"LightGrey",
    c"DarkGray",
    c"DarkGrey",
    c"Blue",
    c"LightBlue",
    c"Green",
    c"LightGreen",
    c"Cyan",
    c"LightCyan",
    c"Red",
    c"LightRed",
    c"Magenta",
    c"LightMagenta",
    c"Yellow",
    c"LightYellow",
    c"White",
    c"NONE",
];

/// The order of the PC's colours.
static NUMBERS_16: [i32; 27] = [
    0, 1, 2, 3, 4, 5, 6, 6, 7, 7, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13, 14, 14, 15,
];

/// xterm with 88 colours.
static NUMBERS_88: [i32; 27] = [
    0, 4, 2, 6, 1, 5, 32, 72, 84, 84, 7, 7, 82, 82, 12, 43, 10, 61, 14, 63, 9, 74, 13, 75, 11, 78,
    15,
];

/// xterm with 256 colours.
static NUMBERS_256: [i32; 27] = [
    0, 4, 2, 6, 1, 5, 130, 3, 248, 248, 7, 7, 242, 242, 12, 81, 10, 121, 14, 159, 9, 224, 13, 225,
    11, 229, 15,
];

/// The order of ANSI's colours, the light ones 8 above the dark.
static NUMBERS_LIGHT: [i32; 27] = [
    0, 4, 2, 6, 1, 5, 3, 3, 7, 7, 7, 7, 8, 8, 12, 12, 10, 10, 14, 14, 9, 9, 13, 13, 11, 11, 15,
];

/// The colour nearest to `ratio` percent of `a` and the rest of `b`.
pub(crate) fn mix(ratio: i32, a: i16, b: i16) -> i16 {
    let mixed = crate::blend::mix(ratio, rgb(a.into()), rgb(b.into()));
    i16::try_from(nearest(mixed)).expect("below 216")
}

/// A colour from 0 to 215 that comes near an RGB one.
fn nearest(color: RgbValue) -> i32 {
    let level = |shift: i32| ((color >> shift) & 0xff) * 6 / 256;
    level(16) * 36 + level(8) * 6 + level(0)
}

/// What a colour of xterm's 256 looks like. Black for any other number.
pub fn rgb(number: i32) -> RgbValue {
    /// The 216-colour cube's per-channel levels.
    const CUBE: [RgbValue; 6] = [0x00, 0x5f, 0x87, 0xaf, 0xd7, 0xff];
    /// The 24-step greyscale ramp above the cube.
    const GREY: [RgbValue; 24] = [
        0x08, 0x12, 0x1c, 0x26, 0x30, 0x3a, 0x44, 0x4e, 0x58, 0x62, 0x6c, 0x76, 0x80, 0x8a, 0x94,
        0x9e, 0xa8, 0xb2, 0xbc, 0xc6, 0xd0, 0xda, 0xe4, 0xee,
    ];
    /// The 16 ANSI colours: black, the six dark hues, light grey, then the
    /// bright half.
    const ANSI: [[RgbValue; 3]; 16] = [
        [0, 0, 0],
        [224, 0, 0],
        [0, 224, 0],
        [224, 224, 0],
        [0, 0, 224],
        [224, 0, 224],
        [0, 224, 224],
        [224, 224, 224],
        [128, 128, 128],
        [255, 64, 64],
        [64, 255, 64],
        [255, 255, 64],
        [64, 64, 255],
        [255, 64, 255],
        [64, 255, 255],
        [255, 255, 255],
    ];

    // A user can give any number.
    let Ok(nr) = usize::try_from(number) else {
        return 0;
    };
    let [r, g, b] = if nr < 16 {
        ANSI[nr]
    } else if nr < 232 {
        let idx = nr - 16;
        [CUBE[idx / 36 % 6], CUBE[idx / 6 % 6], CUBE[idx % 6]]
    } else if nr < 256 {
        let level = GREY[nr - 232];
        [level, level, level]
    } else {
        [0, 0, 0]
    };
    (r << 16) + (g << 8) + b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_has_the_number_of_the_terminal() {
        let numbers = |name: &[u8]| {
            let name = Name::find(name).expect("a name");
            [8, 16, 88, 256, 1 << 24, 0].map(|count| {
                let color = name.color(count)?;
                Some((color.number, color.is_bold))
            })
        };
        let plain = |number| Some((number, None));
        let blue = [
            Some((4, Some(true))),
            plain(12),
            plain(12),
            plain(12),
            plain(12),
            plain(9),
        ];
        assert_eq!(numbers(b"bLUE"), blue);
        let brown = [
            Some((3, Some(false))),
            plain(3),
            plain(32),
            plain(130),
            plain(130),
            plain(6),
        ];
        assert_eq!(numbers(b"brown"), brown);
        assert_eq!(numbers(b"none"), [None; 6]);
        assert_eq!(Name::find(b"Blu"), None);
        assert_eq!(Name::find(b""), None);
    }

    #[test]
    fn rgb_covers_the_three_ranges() {
        assert_eq!(rgb(1), 0xe00000); // ANSI dark red
        assert_eq!(rgb(16), 0x000000); // first cube entry
        assert_eq!(rgb(231), 0xffffff); // last cube entry
        assert_eq!(rgb(232), 0x080808); // first grey step
        assert_eq!(rgb(255), 0xeeeeee); // last grey step
        assert_eq!(rgb(256), 0); // past the end
        assert_eq!(rgb(-4), 0); // before the start
    }

    #[test]
    fn the_ansi_and_ramp_tables_are_the_xterm_ones() {
        // A one-step change to either table is invisible through
        // `mix`, because `nearest` quantises the mixture back onto
        // the 216-colour cube -- so the tables are pinned here instead.
        let ansi: Vec<RgbValue> = (0..16).map(rgb).collect();
        assert_eq!(
            ansi,
            vec![
                0x000000, 0xe00000, 0x00e000, 0xe0e000, 0x0000e0, 0xe000e0, 0x00e0e0, 0xe0e0e0,
                0x808080, 0xff4040, 0x40ff40, 0xffff40, 0x4040ff, 0xff40ff, 0x40ffff, 0xffffff,
            ]
        );
        let ramp: Vec<RgbValue> = (232..256).map(rgb).collect();
        let steps: Vec<RgbValue> = (0..24)
            .map(|i| 0x08 + i * 0x0a)
            .map(|c| (c << 16) + (c << 8) + c)
            .collect();
        assert_eq!(ramp, steps);
        // The cube's six levels, read off the red channel of its first row.
        let cube: Vec<RgbValue> = (0..6).map(|i| rgb(16 + i * 36) >> 16).collect();
        assert_eq!(cube, vec![0x00, 0x5f, 0x87, 0xaf, 0xd7, 0xff]);
    }

    #[test]
    fn nearest_answers_within_the_colour_cube() {
        assert_eq!(nearest(0x000000), 0);
        assert_eq!(nearest(0xffffff), 5 * 36 + 5 * 6 + 5);
    }
}
