#![forbid(unsafe_code)]

//! The emulator's value types: positions and rectangles, colours, cells and
//! the attributes they are drawn with, and the properties and pen attributes
//! a host is told about.

// These are libvterm's types, Copyright (c) 2008 Paul Evans, under the MIT
// license; the notice is reproduced in licenses/libvterm-LICENSE.txt.
use core::ops::{BitOr, BitOrAssign};

use crate::host::{Fragment, Glyph};

/// A cell of the screen: row and column, both from zero at the top left.
///
/// Signed, as every coordinate here is: a scroll is a signed distance and a
/// rectangle's arithmetic runs through zero.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub struct Pos {
    /// The row, zero at the top.
    pub row: i32,
    /// The column, zero at the left.
    pub col: i32,
}

/// A rectangle of cells, each end exclusive: rows `start_row..end_row` by
/// columns `start_col..end_col`.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub struct Rect {
    /// The first row.
    pub start_row: i32,
    /// One past the last row.
    pub end_row: i32,
    /// The first column.
    pub start_col: i32,
    /// One past the last column.
    pub end_col: i32,
}

// ------------------------------------------------------------------ colours

/// Set on a colour that names a palette slot rather than its channels.
const COLOR_INDEXED: u8 = 1;
/// Set on a colour that *is* the terminal's default foreground.
const COLOR_DEFAULT_FG: u8 = 2;
/// Set on a colour that *is* the terminal's default background.
const COLOR_DEFAULT_BG: u8 = 4;

/// A colour a cell is drawn in: either three literal channels or a slot of
/// the 256-entry palette ([`Color::kind`]), and beside that whether it is
/// the terminal's default foreground or background.
///
/// The default marks ride along with a real colour: a cell nobody coloured
/// carries the default foreground's channels *and*
/// [`is_default_fg`](Color::is_default_fg), so a host can draw it either as
/// given or in its own default. Four bytes, since every cell stores two.
#[derive(Copy, Clone, PartialEq, Eq)]
pub struct Color {
    flags: u8,
    red: u8,
    green: u8,
    blue: u8,
}

/// What a [`Color`] names.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum ColorKind {
    /// A literal colour: red, green, blue.
    Rgb(u8, u8, u8),
    /// A slot of the palette: 0-15 the ANSI colours, 16-231 the colour
    /// cube, 232-255 the grey ramp.
    Indexed(u8),
}

impl Color {
    /// A literal colour.
    pub const fn rgb(red: u8, green: u8, blue: u8) -> Self {
        Color {
            flags: 0,
            red,
            green,
            blue,
        }
    }

    /// Palette slot `index`.
    pub const fn indexed(index: u8) -> Self {
        // The index sits where a literal colour keeps its red channel.
        Color {
            flags: COLOR_INDEXED,
            red: index,
            green: 0,
            blue: 0,
        }
    }

    /// What the colour names: its channels or its palette slot.
    pub const fn kind(self) -> ColorKind {
        if self.flags & COLOR_INDEXED != 0 {
            ColorKind::Indexed(self.red)
        } else {
            ColorKind::Rgb(self.red, self.green, self.blue)
        }
    }

    /// The channels of a literal colour; `None` for a palette slot.
    pub const fn as_rgb(self) -> Option<(u8, u8, u8)> {
        match self.kind() {
            ColorKind::Rgb(red, green, blue) => Some((red, green, blue)),
            ColorKind::Indexed(_) => None,
        }
    }

    /// The palette slot; `None` for a literal colour.
    pub const fn as_indexed(self) -> Option<u8> {
        match self.kind() {
            ColorKind::Indexed(index) => Some(index),
            ColorKind::Rgb(..) => None,
        }
    }

    /// Whether this is the terminal's default foreground.
    pub const fn is_default_fg(self) -> bool {
        self.flags & COLOR_DEFAULT_FG != 0
    }

    /// Whether this is the terminal's default background.
    pub const fn is_default_bg(self) -> bool {
        self.flags & COLOR_DEFAULT_BG != 0
    }

    /// The same colour, marked as the terminal's default foreground (and not
    /// as its default background).
    #[must_use]
    pub const fn as_default_fg(self) -> Self {
        Color {
            flags: self.flags & COLOR_INDEXED | COLOR_DEFAULT_FG,
            ..self
        }
    }

    /// The same colour, marked as the terminal's default background (and not
    /// as its default foreground).
    #[must_use]
    pub const fn as_default_bg(self) -> Self {
        Color {
            flags: self.flags & COLOR_INDEXED | COLOR_DEFAULT_BG,
            ..self
        }
    }

    /// The same colour with neither default mark.
    #[must_use]
    pub const fn unmarked(self) -> Self {
        Color {
            flags: self.flags & COLOR_INDEXED,
            ..self
        }
    }
}

/// Literal black, unmarked: what a colour nobody has set holds.
impl Default for Color {
    fn default() -> Self {
        Color::rgb(0, 0, 0)
    }
}

/// Prints what the colour names and the default marks it carries.
impl core::fmt::Debug for Color {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let mut out = f.debug_struct("Color");
        match self.kind() {
            ColorKind::Indexed(index) => out.field("index", &index),
            ColorKind::Rgb(red, green, blue) => out.field("rgb", &(red, green, blue)),
        };
        if self.is_default_fg() {
            out.field("default_fg", &true);
        }
        if self.is_default_bg() {
            out.field("default_bg", &true);
        }
        out.finish()
    }
}

// ----------------------------------------------------------- pen attributes

/// The underline a cell is drawn with.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub enum Underline {
    /// None.
    #[default]
    Off,
    /// One line (SGR 4).
    Single,
    /// Two lines (SGR 21, or 4:2).
    Double,
    /// A wavy line (SGR 4:3).
    Curly,
}

/// Where a cell's glyph sits against the line: superscript, subscript or
/// neither.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub enum Baseline {
    /// On the line.
    #[default]
    Normal,
    /// Raised: superscript (SGR 73).
    Raise,
    /// Lowered: subscript (SGR 74).
    Lower,
}

/// Which half of a double-height line (DECDHL) a row is.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub enum DoubleHeight {
    /// An ordinary row.
    #[default]
    Off,
    /// The top half of the glyphs.
    Top,
    /// The bottom half of the glyphs.
    Bottom,
}

/// One attribute of the pen and the value it was set to: what a host that
/// keeps its own screen hears as the pen changes
/// ([`StateHost::set_pen_attr`](crate::host::StateHost::set_pen_attr)), and what
/// a fallback sets on it ([`StateCx::set_pen`](crate::host::StateCx::set_pen)).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Attr {
    /// Bold (SGR 1/22).
    Bold(bool),
    /// The underline style (SGR 4/21/24).
    Underline(Underline),
    /// Italic (SGR 3/23).
    Italic(bool),
    /// Blinking (SGR 5/25).
    Blink(bool),
    /// Foreground and background swapped (SGR 7/27).
    Reverse(bool),
    /// Concealed (SGR 8/28).
    Conceal(bool),
    /// Struck through (SGR 9/29).
    Strike(bool),
    /// The alternate font, 0 to 9 (SGR 10-19).
    Font(u8),
    /// The foreground colour.
    Foreground(Color),
    /// The background colour.
    Background(Color),
    /// Drawn small, as super- and subscripts are (SGR 73-75).
    Small(bool),
    /// Raised or lowered against the line (SGR 73-75).
    Baseline(Baseline),
    /// The hyperlink the text belongs to: a number of the host's own, 0 for
    /// none.
    Uri(i32),
    /// Dim (SGR 2/22).
    Dim(bool),
    /// A line above (SGR 53/55).
    Overline(bool),
}

/// The attributes a cell is drawn with, other than its colours: three bytes
/// of flags, since every cell stores them.
#[derive(Copy, Clone, PartialEq, Eq, Default)]
pub struct CellAttrs {
    /// The flag word, low byte first: see the `ATTR_*` layout below.
    bits: [u8; 3],
}

// The flag word's layout: a bit each, or a shift and a width.
const ATTR_BOLD: u32 = 0;
const ATTR_UNDERLINE: (u32, u32) = (1, 2);
const ATTR_ITALIC: u32 = 3;
const ATTR_BLINK: u32 = 4;
const ATTR_REVERSE: u32 = 5;
const ATTR_CONCEAL: u32 = 6;
const ATTR_STRIKE: u32 = 7;
const ATTR_FONT: (u32, u32) = (8, 4);
const ATTR_SMALL: u32 = 12;
const ATTR_BASELINE: (u32, u32) = (13, 2);
const ATTR_DIM: u32 = 15;
const ATTR_OVERLINE: u32 = 16;
const ATTR_DOUBLE_WIDTH: u32 = 17;
const ATTR_DOUBLE_HEIGHT: (u32, u32) = (18, 2);
/// Kept by the screen's own cells only: a reported cell never carries it.
const ATTR_PROTECTED: u32 = 20;

impl CellAttrs {
    /// No attribute set.
    pub const NONE: CellAttrs = CellAttrs { bits: [0; 3] };

    const fn word(self) -> u32 {
        let [low, mid, high] = self.bits;
        u32::from_le_bytes([low, mid, high, 0])
    }

    const fn set_word(&mut self, word: u32) {
        let [low, mid, high, _] = word.to_le_bytes();
        self.bits = [low, mid, high];
    }

    const fn flag(self, bit: u32) -> bool {
        self.word() >> bit & 1 != 0
    }

    const fn set_flag(&mut self, bit: u32, on: bool) {
        let word = self.word();
        self.set_word(if on {
            word | 1 << bit
        } else {
            word & !(1 << bit)
        });
    }

    const fn field(self, (shift, width): (u32, u32)) -> u8 {
        (self.word() >> shift & ((1 << width) - 1)).to_le_bytes()[0]
    }

    /// Stores the low `width` bits of `value`.
    const fn set_field(&mut self, (shift, width): (u32, u32), value: u8) {
        let mask = ((1 << width) - 1) << shift;
        // Widened by hand: `From` is not const.
        let value = u32::from_le_bytes([value, 0, 0, 0]);
        self.set_word(self.word() & !mask | value << shift & mask);
    }

    /// Whether the cell is bold.
    pub const fn bold(self) -> bool {
        self.flag(ATTR_BOLD)
    }
    /// Sets whether the cell is bold.
    pub const fn set_bold(&mut self, on: bool) {
        self.set_flag(ATTR_BOLD, on);
    }

    /// The cell's underline.
    pub const fn underline(self) -> Underline {
        match self.field(ATTR_UNDERLINE) {
            0 => Underline::Off,
            1 => Underline::Single,
            2 => Underline::Double,
            _ => Underline::Curly,
        }
    }
    /// Sets the cell's underline.
    pub const fn set_underline(&mut self, underline: Underline) {
        self.set_field(ATTR_UNDERLINE, underline as u8);
    }

    /// Whether the cell is italic.
    pub const fn italic(self) -> bool {
        self.flag(ATTR_ITALIC)
    }
    /// Sets whether the cell is italic.
    pub const fn set_italic(&mut self, on: bool) {
        self.set_flag(ATTR_ITALIC, on);
    }

    /// Whether the cell blinks.
    pub const fn blink(self) -> bool {
        self.flag(ATTR_BLINK)
    }
    /// Sets whether the cell blinks.
    pub const fn set_blink(&mut self, on: bool) {
        self.set_flag(ATTR_BLINK, on);
    }

    /// Whether the cell's colours are swapped. A reported cell has the
    /// screen-wide reverse video mode folded in.
    pub const fn reverse(self) -> bool {
        self.flag(ATTR_REVERSE)
    }
    /// Sets whether the cell's colours are swapped.
    pub const fn set_reverse(&mut self, on: bool) {
        self.set_flag(ATTR_REVERSE, on);
    }

    /// Whether the cell is concealed.
    pub const fn conceal(self) -> bool {
        self.flag(ATTR_CONCEAL)
    }
    /// Sets whether the cell is concealed.
    pub const fn set_conceal(&mut self, on: bool) {
        self.set_flag(ATTR_CONCEAL, on);
    }

    /// Whether the cell is struck through.
    pub const fn strike(self) -> bool {
        self.flag(ATTR_STRIKE)
    }
    /// Sets whether the cell is struck through.
    pub const fn set_strike(&mut self, on: bool) {
        self.set_flag(ATTR_STRIKE, on);
    }

    /// The cell's alternate font: 0 for the primary one, up to 9.
    pub const fn font(self) -> u8 {
        self.field(ATTR_FONT)
    }
    /// Sets the cell's alternate font; only the low four bits are kept.
    pub const fn set_font(&mut self, font: u8) {
        self.set_field(ATTR_FONT, font);
    }

    /// Whether the cell is drawn small, as a super- or subscript is.
    pub const fn small(self) -> bool {
        self.flag(ATTR_SMALL)
    }
    /// Sets whether the cell is drawn small.
    pub const fn set_small(&mut self, on: bool) {
        self.set_flag(ATTR_SMALL, on);
    }

    /// Whether the cell's glyph is raised or lowered.
    pub const fn baseline(self) -> Baseline {
        match self.field(ATTR_BASELINE) {
            0 => Baseline::Normal,
            1 => Baseline::Raise,
            _ => Baseline::Lower,
        }
    }
    /// Sets whether the cell's glyph is raised or lowered.
    pub const fn set_baseline(&mut self, baseline: Baseline) {
        self.set_field(ATTR_BASELINE, baseline as u8);
    }

    /// Whether the cell is dim.
    pub const fn dim(self) -> bool {
        self.flag(ATTR_DIM)
    }
    /// Sets whether the cell is dim.
    pub const fn set_dim(&mut self, on: bool) {
        self.set_flag(ATTR_DIM, on);
    }

    /// Whether the cell has a line above it.
    pub const fn overline(self) -> bool {
        self.flag(ATTR_OVERLINE)
    }
    /// Sets whether the cell has a line above it.
    pub const fn set_overline(&mut self, on: bool) {
        self.set_flag(ATTR_OVERLINE, on);
    }

    /// Whether the cell is on a double-width line (DECDWL).
    pub const fn double_width(self) -> bool {
        self.flag(ATTR_DOUBLE_WIDTH)
    }
    /// Sets whether the cell is on a double-width line.
    pub const fn set_double_width(&mut self, on: bool) {
        self.set_flag(ATTR_DOUBLE_WIDTH, on);
    }

    /// Which half of a double-height line (DECDHL) the cell is on.
    pub const fn double_height(self) -> DoubleHeight {
        match self.field(ATTR_DOUBLE_HEIGHT) {
            0 => DoubleHeight::Off,
            1 => DoubleHeight::Top,
            _ => DoubleHeight::Bottom,
        }
    }
    /// Sets which half of a double-height line the cell is on.
    pub const fn set_double_height(&mut self, half: DoubleHeight) {
        self.set_field(ATTR_DOUBLE_HEIGHT, half as u8);
    }

    /// Whether a selective erase (DECSCA) spares the cell.
    pub(crate) const fn protected(self) -> bool {
        self.flag(ATTR_PROTECTED)
    }
    pub(crate) const fn set_protected(&mut self, on: bool) {
        self.set_flag(ATTR_PROTECTED, on);
    }
}

impl core::fmt::Debug for CellAttrs {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CellAttrs")
            .field("bold", &self.bold())
            .field("underline", &self.underline())
            .field("italic", &self.italic())
            .field("blink", &self.blink())
            .field("reverse", &self.reverse())
            .field("conceal", &self.conceal())
            .field("strike", &self.strike())
            .field("font", &self.font())
            .field("small", &self.small())
            .field("baseline", &self.baseline())
            .field("dim", &self.dim())
            .field("overline", &self.overline())
            .field("double_width", &self.double_width())
            .field("double_height", &self.double_height())
            .finish()
    }
}

/// One cell of the screen as a host reads it
/// ([`Terminal::cell`](crate::Terminal::cell)) and as scrollback carries it.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Cell {
    /// The text the cell shows, as the host's [`Glyphs`](crate::host::Glyphs)
    /// interned it; 0 for a blank cell, and for the second cell of a
    /// double-width glyph.
    pub glyph: Glyph,
    /// How many columns the glyph takes: 1, or 2 for the first cell of a
    /// double-width glyph.
    pub width: u8,
    /// The attributes the cell is drawn with.
    pub attrs: CellAttrs,
    /// The foreground colour.
    pub fg: Color,
    /// The background colour.
    pub bg: Color,
    /// The hyperlink the cell belongs to: the number a host set with
    /// [`Attr::Uri`], 0 for none.
    pub uri: i32,
}

impl Cell {
    /// A cell with nothing in it: no glyph, no width, no attributes, both
    /// colours literal black.
    pub const BLANK: Cell = Cell {
        glyph: 0,
        width: 0,
        attrs: CellAttrs::NONE,
        fg: Color::rgb(0, 0, 0),
        bg: Color::rgb(0, 0, 0),
        uri: 0,
    };
}

/// [`Cell::BLANK`].
impl Default for Cell {
    fn default() -> Self {
        Cell::BLANK
    }
}

/// The pen: the colours and attributes the next glyph is stamped with.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Pen {
    /// The foreground colour.
    pub fg: Color,
    /// The background colour.
    pub bg: Color,
    /// The hyperlink text is being written under, 0 for none.
    pub uri: i32,
    /// Everything else. The double-width and double-height marks belong to
    /// a line, not the pen, and are never set here.
    pub attrs: CellAttrs,
}

/// The marks a whole row carries.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub struct LineInfo {
    /// The row is double-width (DECDWL): each glyph takes two cells' room.
    pub double_width: bool,
    /// The row is half of a double-height line (DECDHL).
    pub double_height: DoubleHeight,
    /// The row continues the one above it: the text wrapped rather than
    /// broke, which is what reflow joins back up.
    pub continuation: bool,
}

/// One glyph to draw, as the state machine hands it to a host that keeps its
/// own screen ([`StateHost::put_glyph`](crate::host::StateHost::put_glyph)).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct GlyphInfo {
    /// The text, as the host's [`Glyphs`](crate::host::Glyphs) interned it.
    pub glyph: Glyph,
    /// How many columns it takes.
    pub width: i32,
    /// Whether a selective erase (DECSCA) spares it.
    pub protected: bool,
    /// Whether its row is double-width.
    pub double_width: bool,
    /// Which half of a double-height line its row is.
    pub double_height: DoubleHeight,
}

// ------------------------------------------------------ terminal properties

/// The shape the cursor is drawn in (DECSCUSR).
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub enum CursorShape {
    /// No shape was ever chosen. A terminal that has been reset reports
    /// [`Block`](CursorShape::Block); this is what restoring a cursor that
    /// was never saved (DECRC with no DECSC before it) reports, and a host
    /// does best to keep the shape it has.
    #[default]
    Unset,
    /// A block over the cell.
    Block,
    /// A line under the cell.
    Underline,
    /// A bar at the cell's left edge.
    BarLeft,
}

/// How much of the pointer the program asked to hear about.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub enum MouseMode {
    /// Nothing.
    #[default]
    None,
    /// Button presses and releases (DEC mode 1000).
    Click,
    /// Those, and motion while a button is held (DEC mode 1002).
    Drag,
    /// Those, and all motion (DEC mode 1003).
    Move,
}

/// A property of the terminal and the value it changed to: what a host
/// hears through
/// [`ScreenHost::set_termprop`](crate::host::ScreenHost::set_termprop), and
/// what [`Terminal::set_termprop`](crate::Terminal::set_termprop) sets from
/// outside.
#[derive(Copy, Clone, Debug)]
pub enum Prop<'a> {
    /// Whether the cursor is shown (DEC mode 25).
    CursorVisible(bool),
    /// Whether the cursor blinks (DEC mode 12, DECSCUSR).
    CursorBlink(bool),
    /// Whether the alternate screen is the one showing (DEC modes 1047,
    /// 1049).
    AltScreen(bool),
    /// A piece of the window title (OSC 0, OSC 2).
    Title(Fragment<'a>),
    /// A piece of the icon name (OSC 0, OSC 1).
    IconName(Fragment<'a>),
    /// Whether the whole screen is in reverse video (DEC mode 5).
    Reverse(bool),
    /// The cursor's shape (DECSCUSR).
    CursorShape(CursorShape),
    /// Which pointer events the program wants (DEC modes 1000-1003).
    Mouse(MouseMode),
    /// Whether the program wants focus reports (DEC mode 1004).
    FocusReport(bool),
    /// Whether the program wants to hear the colour scheme change (DEC mode
    /// 2031).
    ThemeUpdates(bool),
    /// Whether the program is holding output back until it has a whole
    /// frame (DEC mode 2026).
    SyncOutput(bool),
}

/// How much of the screen one damaged cell is reported as: how far the
/// screen merges damage before it tells its host
/// ([`Terminal::set_damage_merge`](crate::Terminal::set_damage_merge)).
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub enum Damage {
    /// Every cell is reported as it changes.
    #[default]
    Cell,
    /// Damage is gathered while it stays on one row.
    Row,
    /// Damage is gathered into one rectangle until it is flushed.
    Screen,
    /// As [`Screen`](Damage::Screen), and scrolls are gathered too.
    Scroll,
}

/// How a control string was ended.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub enum Terminator {
    /// By BEL (0x07), as xterm allows.
    #[default]
    Bel,
    /// By the string terminator, `ESC \` or 0x9c.
    St,
}

/// Which selections an OSC 52 names: any of the clipboard, the primary and
/// secondary selections, the "select" buffer and the eight cut buffers.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub struct SelectionMask(u16);

impl SelectionMask {
    /// No selection.
    pub const NONE: SelectionMask = SelectionMask(0);
    /// The clipboard (`c`).
    pub const CLIPBOARD: SelectionMask = SelectionMask(1);
    /// The primary selection (`p`).
    pub const PRIMARY: SelectionMask = SelectionMask(2);
    /// The secondary selection (`q`).
    pub const SECONDARY: SelectionMask = SelectionMask(4);
    /// The select buffer (`s`).
    pub const SELECT: SelectionMask = SelectionMask(8);
    /// The first cut buffer (`0`); see [`SelectionMask::cut`] for the rest.
    pub const CUT0: SelectionMask = SelectionMask(16);

    /// Cut buffer `n`, 0 to 7; `None` past them.
    pub const fn cut(n: u8) -> Option<SelectionMask> {
        if n < 8 {
            Some(SelectionMask(16 << n))
        } else {
            None
        }
    }

    /// The mask as libvterm numbers it: a bit a selection, from the
    /// clipboard's at the bottom.
    pub const fn bits(self) -> u16 {
        self.0
    }

    /// The mask libvterm numbers `bits`.
    pub(crate) const fn from_bits(bits: u16) -> Self {
        SelectionMask(bits)
    }

    /// Whether every selection of `other` is named here.
    pub const fn contains(self, other: SelectionMask) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether no selection is named.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl BitOr for SelectionMask {
    type Output = SelectionMask;
    fn bitor(self, other: SelectionMask) -> SelectionMask {
        SelectionMask(self.0 | other.0)
    }
}

impl BitOrAssign for SelectionMask {
    fn bitor_assign(&mut self, other: SelectionMask) {
        self.0 |= other.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_colour_keeps_its_payload_under_the_default_marks() {
        let fg = Color::rgb(9, 8, 7).as_default_fg();
        assert_eq!(fg.kind(), ColorKind::Rgb(9, 8, 7));
        assert!(fg.is_default_fg() && !fg.is_default_bg());
        // One mark replaces the other.
        let bg = fg.as_default_bg();
        assert!(bg.is_default_bg() && !bg.is_default_fg());
        assert_eq!(bg.unmarked(), Color::rgb(9, 8, 7));

        let slot = Color::indexed(200).as_default_bg();
        assert_eq!(slot.as_indexed(), Some(200));
        assert_eq!(slot.as_rgb(), None);
    }

    #[test]
    fn attributes_do_not_disturb_their_neighbours() {
        let mut attrs = CellAttrs::NONE;
        attrs.set_underline(Underline::Curly);
        attrs.set_font(9);
        attrs.set_baseline(Baseline::Lower);
        attrs.set_double_height(DoubleHeight::Bottom);
        attrs.set_protected(true);
        assert!(!attrs.bold() && !attrs.italic() && !attrs.small() && !attrs.dim());
        assert!(!attrs.overline() && !attrs.double_width() && !attrs.strike());
        assert_eq!(attrs.underline(), Underline::Curly);
        assert_eq!(attrs.font(), 9);
        assert_eq!(attrs.baseline(), Baseline::Lower);
        assert_eq!(attrs.double_height(), DoubleHeight::Bottom);
        assert!(attrs.protected());

        attrs.set_underline(Underline::Off);
        attrs.set_double_height(DoubleHeight::Off);
        assert_eq!(attrs.font(), 9);
        assert_eq!(attrs.baseline(), Baseline::Lower);
        assert!(attrs.protected());
    }

    #[test]
    fn a_font_keeps_its_low_four_bits() {
        let mut attrs = CellAttrs::NONE;
        attrs.set_font(0x1f);
        assert_eq!(attrs.font(), 0xf);
        assert!(!attrs.small());
    }

    #[test]
    fn a_cell_is_twenty_bytes() {
        // Scrollback is rows of these.
        assert_eq!(size_of::<Cell>(), 20);
    }

    #[test]
    fn cut_buffers_follow_the_named_selections() {
        assert_eq!(SelectionMask::cut(0), Some(SelectionMask::CUT0));
        assert_eq!(SelectionMask::cut(7).map(SelectionMask::bits), Some(0x800));
        assert_eq!(SelectionMask::cut(8), None);
        let both = SelectionMask::CLIPBOARD | SelectionMask::PRIMARY;
        assert!(both.contains(SelectionMask::PRIMARY));
        assert!(!both.contains(SelectionMask::SELECT));
    }
}
