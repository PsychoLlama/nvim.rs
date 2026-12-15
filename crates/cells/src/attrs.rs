//! What a cell's text is dressed in: colours and attribute bits.
//!
//! A screen holds a number per cell, and a table of [`HlAttrs`] the number
//! indexes; the editor and the terminal it draws on each keep one.

flags::flag_set! {
    /// The attribute bits of one [`HlAttrs`].
    ///
    /// The sign bit stays clear: a negative attribute value is an invalid
    /// one.
    ///
    /// **Five of these are not bits.** The underline styles share the three
    /// bits of [`UNDERLINE_MASK`](Self::UNDERLINE_MASK) and are an
    /// enumeration inside a flag word: `UNDERDOUBLE` is `UNDERLINE |
    /// UNDERCURL`, so [`has`](Self::has) answers *yes* for a style that is
    /// not set. Ask with `masked(UNDERLINE_MASK) == …`, which is what every
    /// reader does.
    pub struct HlAttrFlags;

    const INVERSE = 0x01;
    const BOLD = 0x02;
    const ITALIC = 0x04;
    /// The three bits the underline styles share: at most one style at a
    /// time.
    const UNDERLINE_MASK = 0x38;
    const UNDERLINE = 0x08;
    const UNDERCURL = 0x10;
    const UNDERDOUBLE = 0x18;
    const UNDERDOTTED = 0x20;
    const UNDERDASHED = 0x28;
    const STANDOUT = 0x40;
    const STRIKETHROUGH = 0x80;
    const ALTFONT = 0x100;
    const DIM = 0x200;
    const NOCOMBINE = 0x400;
    const BG_INDEXED = 0x800;
    const FG_INDEXED = 0x1000;
    const DEFAULT = 0x2000;
    const GLOBAL = 0x4000;
    const BLINK = 0x8000;
    /// The SGR attribute, unrelated to a syntax item's `conceal`.
    const CONCEALED = 0x1_0000;
    const OVERLINE = 0x2_0000;
}

/// A 24-bit colour, or -1 for none.
pub type RgbValue = i32;

/// The attributes one highlight gives a cell, for a terminal that does RGB
/// colours and for one that does not.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct HlAttrs {
    pub rgb_ae_attr: HlAttrFlags,
    pub cterm_ae_attr: HlAttrFlags,
    pub rgb_fg_color: RgbValue,
    pub rgb_bg_color: RgbValue,
    pub rgb_sp_color: RgbValue,
    /// One higher than the palette's number, so that 0 is no colour.
    pub cterm_fg_color: i16,
    /// As [`cterm_fg_color`](Self::cterm_fg_color).
    pub cterm_bg_color: i16,
    /// `0..=100`, or -1 for none.
    pub hl_blend: i32,
    /// Index into the table of links, -1 for none.
    pub url: i32,
    /// Index into the font table, -1 for none.
    pub font: i32,
}

impl HlAttrs {
    /// Nothing set. -1 is "unset" for an RGB colour and 0 for a cterm one,
    /// which is why the two halves do not look alike.
    pub const NONE: Self = Self {
        rgb_ae_attr: HlAttrFlags::NONE,
        cterm_ae_attr: HlAttrFlags::NONE,
        rgb_fg_color: -1,
        rgb_bg_color: -1,
        rgb_sp_color: -1,
        cterm_fg_color: 0,
        cterm_bg_color: 0,
        hl_blend: -1,
        url: -1,
        font: -1,
    };
}
