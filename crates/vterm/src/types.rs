#![forbid(unsafe_code)]
// c2rust's names for `VTermState`'s anonymous members.
#![allow(non_camel_case_types)]

//! The emulator's types: the terminal, its state machine and screen, cells,
//! pens and colours. The names and the packed flag words are libvterm's.

// These are libvterm's types, Copyright (c) 2008 Paul Evans, under the MIT
// license; the notice is reproduced in licenses/libvterm-LICENSE.txt.
use crate::host::Glyph;
use crate::internal::{VTermEncodingInstance, VTermKeyEncodingStack, VTermParserState, VTermPen};

#[derive(Copy, Clone, Debug)]
pub struct ScreenCell {
    pub schar: Glyph,
    pub pen: ScreenPen,
}
#[derive(Copy, Clone, Debug)]
pub struct ScreenPen {
    pub fg: VTermColor,
    pub bg: VTermColor,
    pub uri: ::core::ffi::c_int,
    pub bold_underline_italic_blink_reverse_conceal_strike_font_small_baseline_dim_overline_protected_cell_dwl_dhl:
        [u8; 3],
}
crate::bitfield::bitfield_accessors! {
    impl ScreenPen.bold_underline_italic_blink_reverse_conceal_strike_font_small_baseline_dim_overline_protected_cell_dwl_dhl {
        0..=0 => bold, set_bold: ::core::ffi::c_uint;
        1..=2 => underline, set_underline: ::core::ffi::c_uint;
        3..=3 => italic, set_italic: ::core::ffi::c_uint;
        4..=4 => blink, set_blink: ::core::ffi::c_uint;
        5..=5 => reverse, set_reverse: ::core::ffi::c_uint;
        6..=6 => conceal, set_conceal: ::core::ffi::c_uint;
        7..=7 => strike, set_strike: ::core::ffi::c_uint;
        8..=11 => font, set_font: ::core::ffi::c_uint;
        12..=12 => small, set_small: ::core::ffi::c_uint;
        13..=14 => baseline, set_baseline: ::core::ffi::c_uint;
        15..=15 => dim, set_dim: ::core::ffi::c_uint;
        16..=16 => overline, set_overline: ::core::ffi::c_uint;
        17..=17 => protected_cell, set_protected_cell: ::core::ffi::c_uint;
        18..=18 => dwl, set_dwl: ::core::ffi::c_uint;
        19..=20 => dhl, set_dhl: ::core::ffi::c_uint;
    }
}
/// A terminal: its size, the mode bits and the parser's block; the rest of
/// what it owns is behind `inner`.
#[derive(Debug)]
pub struct VTerm {
    pub rows: ::core::ffi::c_int,
    pub cols: ::core::ffi::c_int,
    pub mode: VTerm_mode,
    pub parser: VTerm_parser,
    pub(crate) inner: Box<crate::vterm::VTermInner>,
}
pub type VTermAttr = ::core::ffi::c_uint;
/// A colour: a type byte (`VTERM_COLOR_RGB` or `VTERM_COLOR_INDEXED`, and the
/// default-foreground/background marks above it), then either three channels
/// or -- in the first of them -- a palette index.
#[derive(Copy, Clone)]
pub struct VTermColor {
    kind: u8,
    red: u8,
    green: u8,
    blue: u8,
}

impl VTermColor {
    /// A literal colour, `kind` being its whole type byte.
    pub const fn rgb(kind: u8, red: u8, green: u8, blue: u8) -> Self {
        Self {
            kind,
            red,
            green,
            blue,
        }
    }

    /// The type byte.
    pub const fn type_byte(&self) -> u8 {
        self.kind
    }

    /// The palette index an indexed colour names: it is kept where a literal
    /// colour keeps its red channel.
    pub const fn index(&self) -> u8 {
        self.red
    }

    /// The red, green and blue channels of a literal colour.
    pub const fn channels(&self) -> (u8, u8, u8) {
        (self.red, self.green, self.blue)
    }
}

/// The type byte says how the rest reads, so this prints that reading and no
/// other.
impl ::core::fmt::Debug for VTermColor {
    fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
        use crate::vterm::{VTERM_COLOR_INDEXED, VTERM_COLOR_TYPE_MASK};
        let flags = self.type_byte();
        let mut out = f.debug_struct("VTermColor");
        out.field("type", &flags);
        if flags & VTERM_COLOR_TYPE_MASK == VTERM_COLOR_INDEXED {
            out.field("index", &self.index());
        } else {
            out.field("rgb", &self.channels());
        }
        out.finish()
    }
}
pub type VTermDamageSize = ::core::ffi::c_uint;
#[derive(Debug)]
pub struct VTermGlyphInfo {
    pub schar: Glyph,
    pub width: ::core::ffi::c_int,
    pub protected_cell_dwl_dhl: [u8; 1],
}
crate::bitfield::bitfield_accessors! {
    impl VTermGlyphInfo.protected_cell_dwl_dhl {
        0..=0 => protected_cell, set_protected_cell: ::core::ffi::c_uint;
        1..=1 => dwl, set_dwl: ::core::ffi::c_uint;
        2..=3 => dhl, set_dhl: ::core::ffi::c_uint;
    }
}
#[derive(Copy, Clone, Debug)]
pub struct VTermLineInfo {
    pub doublewidth_doubleheight_continuation: [u8; 1],
}
crate::bitfield::bitfield_accessors! {
    impl VTermLineInfo.doublewidth_doubleheight_continuation {
        0..=0 => doublewidth, set_doublewidth: ::core::ffi::c_uint;
        1..=2 => doubleheight, set_doubleheight: ::core::ffi::c_uint;
        3..=3 => continuation, set_continuation: ::core::ffi::c_uint;
    }
}
#[derive(Copy, Clone, Debug)]
pub struct VTermPos {
    pub row: ::core::ffi::c_int,
    pub col: ::core::ffi::c_int,
}
pub type VTermProp = ::core::ffi::c_uint;
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct VTermRect {
    pub start_row: ::core::ffi::c_int,
    pub end_row: ::core::ffi::c_int,
    pub start_col: ::core::ffi::c_int,
    pub end_col: ::core::ffi::c_int,
}
/// A terminal's screen; the cell grids and the host it reports to are behind
/// `owned`.
#[derive(Debug)]
pub struct VTermScreen {
    pub damage_merge: VTermDamageSize,
    pub damaged: VTermRect,
    pub pending_scrollrect: VTermRect,
    pub pending_scroll_downward: ::core::ffi::c_int,
    pub pending_scroll_rightward: ::core::ffi::c_int,
    pub rows: ::core::ffi::c_int,
    pub cols: ::core::ffi::c_int,
    pub global_reverse_reflow: [u8; 1],
    pub(crate) owned: Box<crate::screen::ScreenOwned>,
    pub pen: ScreenPen,
}
crate::bitfield::bitfield_accessors! {
    impl VTermScreen.global_reverse_reflow {
        0..=0 => global_reverse, set_global_reverse: ::core::ffi::c_uint;
        1..=1 => reflow, set_reflow: ::core::ffi::c_uint;
    }
}
#[derive(Copy, Clone, Debug)]
pub struct VTermScreenCell {
    pub schar: Glyph,
    pub width: ::core::ffi::c_char,
    pub attrs: VTermScreenCellAttrs,
    pub fg: VTermColor,
    pub bg: VTermColor,
    pub uri: ::core::ffi::c_int,
}
#[derive(Copy, Clone, Debug)]
pub struct VTermScreenCellAttrs {
    pub bold_underline_italic_blink_reverse_conceal_strike_font_dwl_dhl_small_baseline_dim_overline:
        [u8; 3],
}
crate::bitfield::bitfield_accessors! {
    impl VTermScreenCellAttrs.bold_underline_italic_blink_reverse_conceal_strike_font_dwl_dhl_small_baseline_dim_overline {
        0..=0 => bold, set_bold: ::core::ffi::c_uint;
        1..=2 => underline, set_underline: ::core::ffi::c_uint;
        3..=3 => italic, set_italic: ::core::ffi::c_uint;
        4..=4 => blink, set_blink: ::core::ffi::c_uint;
        5..=5 => reverse, set_reverse: ::core::ffi::c_uint;
        6..=6 => conceal, set_conceal: ::core::ffi::c_uint;
        7..=7 => strike, set_strike: ::core::ffi::c_uint;
        8..=11 => font, set_font: ::core::ffi::c_uint;
        12..=12 => dwl, set_dwl: ::core::ffi::c_uint;
        13..=14 => dhl, set_dhl: ::core::ffi::c_uint;
        15..=15 => small, set_small: ::core::ffi::c_uint;
        16..=17 => baseline, set_baseline: ::core::ffi::c_uint;
        18..=18 => dim, set_dim: ::core::ffi::c_uint;
        19..=19 => overline, set_overline: ::core::ffi::c_uint;
    }
}
pub type VTermSelectionMask = ::core::ffi::c_uint;
/// The state machine. What it owns on the heap (the tab stops, the line
/// marks, the selection buffer and the hosts it reports to) is behind
/// `owned`.
#[derive(Debug)]
pub struct VTermState {
    pub rows: ::core::ffi::c_int,
    pub cols: ::core::ffi::c_int,
    pub pos: VTermPos,
    pub at_phantom: ::core::ffi::c_int,
    pub scrollregion_top: ::core::ffi::c_int,
    pub scrollregion_bottom: ::core::ffi::c_int,
    pub scrollregion_left: ::core::ffi::c_int,
    pub scrollregion_right: ::core::ffi::c_int,
    pub(crate) owned: Box<crate::state::StateOwned>,
    pub mouse_col: ::core::ffi::c_int,
    pub mouse_row: ::core::ffi::c_int,
    pub mouse_buttons: ::core::ffi::c_int,
    pub mouse_flags: ::core::ffi::c_int,
    pub mouse_protocol: VTermState_mouse_protocol,
    pub grapheme_buf: [::core::ffi::c_char; 32],
    pub grapheme_len: usize,
    pub grapheme_last: u32,
    pub grapheme_state: i32,
    pub combine_width: ::core::ffi::c_int,
    pub combine_pos: VTermPos,
    pub mode: VTermState_mode,
    pub encoding: [VTermEncodingInstance; 4],
    pub encoding_utf8: VTermEncodingInstance,
    pub gl_set: ::core::ffi::c_int,
    pub gr_set: ::core::ffi::c_int,
    pub gsingle_set: ::core::ffi::c_int,
    pub pen: VTermPen,
    pub default_fg: VTermColor,
    pub default_bg: VTermColor,
    pub colors: [VTermColor; 16],
    pub bold_is_highbright: ::core::ffi::c_int,
    pub protected_cell: [u8; 1],
    pub saved: VTermState_saved,
    pub tmp: VTermState_tmp,
    pub selection: VTermState_selection,
    pub key_encoding_stacks: [VTermKeyEncodingStack; 2],
}
crate::bitfield::bitfield_accessors! {
    impl VTermState.protected_cell {
        0..=0 => protected_cell, set_protected_cell: ::core::ffi::c_uint;
    }
}
#[derive(Copy, Clone, Debug)]
pub struct VTermState_mode {
    pub keypad_cursor_autowrap_insert_newline_cursor_visible_cursor_blink_cursor_shape_alt_screen_origin_screen_leftrightmargin_bracketpaste_report_focus_theme_updates_synchronized_output:
        [u8; 3],
}
crate::bitfield::bitfield_accessors! {
    impl VTermState_mode.keypad_cursor_autowrap_insert_newline_cursor_visible_cursor_blink_cursor_shape_alt_screen_origin_screen_leftrightmargin_bracketpaste_report_focus_theme_updates_synchronized_output {
        0..=0 => keypad, set_keypad: ::core::ffi::c_uint;
        1..=1 => cursor, set_cursor: ::core::ffi::c_uint;
        2..=2 => autowrap, set_autowrap: ::core::ffi::c_uint;
        3..=3 => insert, set_insert: ::core::ffi::c_uint;
        4..=4 => newline, set_newline: ::core::ffi::c_uint;
        5..=5 => cursor_visible, set_cursor_visible: ::core::ffi::c_uint;
        6..=6 => cursor_blink, set_cursor_blink: ::core::ffi::c_uint;
        7..=8 => cursor_shape, set_cursor_shape: ::core::ffi::c_uint;
        9..=9 => alt_screen, set_alt_screen: ::core::ffi::c_uint;
        10..=10 => origin, set_origin: ::core::ffi::c_uint;
        11..=11 => screen, set_screen: ::core::ffi::c_uint;
        12..=12 => leftrightmargin, set_leftrightmargin: ::core::ffi::c_uint;
        13..=13 => bracketpaste, set_bracketpaste: ::core::ffi::c_uint;
        14..=14 => report_focus, set_report_focus: ::core::ffi::c_uint;
        15..=15 => theme_updates, set_theme_updates: ::core::ffi::c_uint;
        16..=16 => synchronized_output, set_synchronized_output: ::core::ffi::c_uint;
    }
}
pub type VTermState_mouse_protocol = ::core::ffi::c_uint;
#[derive(Debug)]
pub struct VTermState_saved {
    pub pos: VTermPos,
    pub pen: VTermPen,
    pub mode: VTermState_saved_mode,
}
#[derive(Copy, Clone, Debug)]
pub struct VTermState_saved_mode {
    pub cursor_visible_cursor_blink_cursor_shape: [u8; 1],
}
crate::bitfield::bitfield_accessors! {
    impl VTermState_saved_mode.cursor_visible_cursor_blink_cursor_shape {
        0..=0 => cursor_visible, set_cursor_visible: ::core::ffi::c_uint;
        1..=1 => cursor_blink, set_cursor_blink: ::core::ffi::c_uint;
        2..=3 => cursor_shape, set_cursor_shape: ::core::ffi::c_uint;
    }
}
#[derive(Debug)]
pub struct VTermState_selection {
    pub buflen: usize,
}
/// What a control string being read in pieces has got to: an OSC 52's
/// selection progress, or -- in the same first four bytes, as libvterm's
/// union had it -- a DECRQSS request's name.
#[derive(Copy, Clone, Debug)]
pub struct VTermState_tmp {
    pub selection: VTermState_tmp_selection,
}
#[derive(Copy, Clone, Debug)]
pub struct VTermState_tmp_selection {
    pub mask: u16,
    pub state: [u8; 1],
    /// The fourth byte of a DECRQSS request; the selection decoder has no
    /// use for it.
    pub request_tail: [u8; 1],
    pub recvpartial: u32,
    pub sendpartial: u32,
}
crate::bitfield::bitfield_accessors! {
    impl VTermState_tmp_selection.state {
        0..=7 => state, set_state: VTermState_tmp_selection_state;
    }
}
pub type VTermState_tmp_selection_state = ::core::ffi::c_uint;
pub type VTermTerminator = ::core::ffi::c_uint;
pub type VTermValueType = ::core::ffi::c_uint;
#[derive(Copy, Clone, Debug)]
pub struct VTerm_mode {
    pub utf8_ctrl8bit: [u8; 1],
}
crate::bitfield::bitfield_accessors! {
    impl VTerm_mode.utf8_ctrl8bit {
        0..=0 => utf8, set_utf8: ::core::ffi::c_uint;
        1..=1 => ctrl8bit, set_ctrl8bit: ::core::ffi::c_uint;
    }
}
#[derive(Copy, Clone, Debug)]
pub struct VTerm_parser {
    pub state: VTermParserState,
    pub in_esc: [u8; 1],
    pub intermedlen: ::core::ffi::c_int,
    pub intermed: [u8; 16],
    pub v: ParserScratch,
    pub string_initial: bool,
    pub emit_nul: bool,
}
crate::bitfield::bitfield_accessors! {
    impl VTerm_parser.in_esc {
        0..=0 => in_esc, set_in_esc: bool;
    }
}
/// What the parser has gathered of the sequence in progress.
///
/// libvterm kept this as a union of three views; they overlap the same way
/// here, as one struct. A control sequence uses all of it: the private
/// marker bytes (`leader`, `leaderlen` of them), then the parameters. An OSC
/// keeps its command number in `leaderlen`; a DCS keeps its command bytes in
/// `leader` and their count in `leaderlen`.
#[derive(Copy, Clone, Debug)]
pub struct ParserScratch {
    pub leaderlen: ::core::ffi::c_int,
    pub leader: [u8; 16],
    pub argi: ::core::ffi::c_int,
    pub args: [::core::ffi::c_long; 32],
}
