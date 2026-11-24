//! What the emulator tells whoever drives it, in Rust's terms.
//!
//! libvterm reports through tables of C function pointers, each handed a
//! `void *` of the consumer's. Those tables are still the interface a C
//! consumer installs (see [`super::abi`]); inside the emulator every report
//! goes through the traits here instead, and a C table is just one more
//! implementation of them. `:terminal` implements them directly.
//!
//! Each trait mirrors one of libvterm's tables. A table slot can be empty,
//! and the emulator behaves differently when it is (a scroll the consumer
//! does not take whole is driven out of moves and erases; a missing
//! scrollback callback means rows are not pushed at all), so every method
//! answers `None` for "no such slot" and `Some` with what the callback
//! returned otherwise.
//!
//! Ported from libvterm, Copyright (c) 2008 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libvterm-LICENSE.txt.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int, c_long};

use crate::types::{
    VTermAttr, VTermColor, VTermGlyphInfo, VTermLineInfo, VTermPos, VTermProp, VTermRect,
    VTermScreenCell, VTermSelectionMask, VTermTerminator,
};

use super::state::StateCx;

pub use crate::glyphs::GlyphTable;
pub use crate::parser::{CSI_ARG_FLAG_MORE, CSI_ARG_MASK, CSI_ARG_MISSING};

/// The handle a screen cell holds its text under: whatever
/// [`Glyphs::intern`] answered for the cell's grapheme cluster.
///
/// Three values are the emulator's own. `0` is a blank cell; a single ASCII
/// byte is its own glyph (the alignment test fills the screen with
/// `Glyph::from(b'E')` without asking); and [`Glyph::MAX`] marks the second
/// cell of a double-width glyph. An interner has to agree with all three.
pub type Glyph = u32;

/// What the emulator has to ask about text, and cannot answer itself: how
/// codepoints gather into grapheme clusters, how many columns a cluster
/// takes, and what a cell stores for one. All three are Unicode tables and
/// the policy of whoever draws the screen (the width of an ambiguous or
/// emoji character is a setting, not a fact), so they are the host's.
pub trait Glyphs: ::core::fmt::Debug {
    /// Does `next` join the cluster that `prev` ended? `state` is the
    /// host's own, carried from one pair to the next along a cluster and
    /// zero at its start (a grapheme-break automaton's state, say).
    fn joins(&self, prev: u32, next: u32, state: &mut i32) -> bool;
    /// How many columns the cluster's UTF-8 `bytes` take on the screen.
    fn width(&self, bytes: &[u8]) -> usize;
    /// What a cell showing the cluster stores: see [`Glyph`].
    fn intern(&self, bytes: &[u8]) -> Glyph;
}

/// The plainest [`Glyphs`]: every codepoint is a cluster of its own, one
/// column wide, and a glyph is its UTF-8 bytes packed into the handle, first
/// byte lowest (four
/// at most, which is every codepoint Unicode has). Enough to drive the
/// emulator where no wide or combining text is expected, and for its tests.
#[derive(Clone, Copy, Debug, Default)]
pub struct PlainGlyphs;

impl Glyphs for PlainGlyphs {
    fn joins(&self, _prev: u32, _next: u32, _state: &mut i32) -> bool {
        false
    }
    fn width(&self, _bytes: &[u8]) -> usize {
        1
    }
    fn intern(&self, bytes: &[u8]) -> Glyph {
        let mut packed = [0u8; 4];
        for (to, from) in packed.iter_mut().zip(bytes) {
            *to = *from;
        }
        Glyph::from_le_bytes(packed)
    }
}

/// A piece of a control string's payload, as the parser hands it on.
///
/// `initial` marks the first piece of a string and `last` the one its
/// terminator ended. A fragment can carry no bytes at all; one the selection
/// decoder sends to clear a selection carries no *buffer* either, which a C
/// consumer sees as a null pointer rather than an empty run.
#[derive(Copy, Clone, Debug)]
pub struct Fragment<'a> {
    bytes: Option<&'a [u8]>,
    pub initial: bool,
    pub last: bool,
    pub terminator: VTermTerminator,
}

impl<'a> Fragment<'a> {
    pub fn new(bytes: &'a [u8], initial: bool, last: bool, terminator: VTermTerminator) -> Self {
        Fragment {
            bytes: Some(bytes),
            initial,
            last,
            terminator,
        }
    }

    /// A fragment with no buffer behind it.
    pub fn absent(initial: bool, last: bool) -> Self {
        Fragment {
            bytes: None,
            initial,
            last,
            terminator: 0,
        }
    }

    /// The payload, empty for a fragment with no buffer.
    pub fn bytes(&self) -> &'a [u8] {
        self.bytes.unwrap_or_default()
    }

    /// The payload, `None` for a fragment with no buffer.
    pub fn buffer(&self) -> Option<&'a [u8]> {
        self.bytes
    }
}

/// The value a terminal property or a pen attribute is set to.
///
/// libvterm passes a union and lets the property or attribute say which arm
/// is live; here the arm is the variant.
#[derive(Copy, Clone, Debug)]
pub enum Value<'a> {
    Bool(bool),
    Int(c_int),
    Str(Fragment<'a>),
    Color(VTermColor),
}

impl Value<'_> {
    /// The `int` libvterm's union would hold: a flag is 0 or 1. A string or
    /// colour has no `int` arm, and reads as 0.
    pub fn int(&self) -> c_int {
        match *self {
            Value::Bool(flag) => c_int::from(flag),
            Value::Int(number) => number,
            Value::Str(_) | Value::Color(_) => 0,
        }
    }

    /// The colour, or the default colour for a value that is not one.
    pub fn color(&self) -> VTermColor {
        match *self {
            Value::Color(color) => color,
            _ => crate::color::UNSET,
        }
    }
}

/// A complete control sequence, as the parser gathered it.
#[derive(Debug)]
pub struct Csi<'a> {
    /// The private-marker bytes ahead of the parameters, if any.
    pub leader: Option<&'a CStr>,
    pub args: &'a [c_long],
    /// The intermediate bytes before the final one, if any.
    pub intermed: Option<&'a CStr>,
    pub command: u8,
}

/// The parser's consumer: libvterm's `VTermParserCallbacks`.
pub trait ParserHandler {
    /// Ordinary text; answers how many bytes it consumed.
    fn text(&mut self, bytes: &[u8]) -> Option<c_int>;
    fn control(&mut self, control: u8) -> Option<c_int>;
    /// An escape sequence: its intermediates then its final byte.
    fn escape(&mut self, sequence: &[u8]) -> Option<c_int>;
    fn csi(&mut self, csi: &Csi<'_>) -> Option<c_int>;
    fn osc(&mut self, command: c_int, frag: Fragment<'_>) -> Option<c_int>;
    fn dcs(&mut self, command: &[u8], frag: Fragment<'_>) -> Option<c_int>;
    fn apc(&mut self, frag: Fragment<'_>) -> Option<c_int>;
    fn pm(&mut self, frag: Fragment<'_>) -> Option<c_int>;
    fn sos(&mut self, frag: Fragment<'_>) -> Option<c_int>;
    fn resize(&mut self, rows: c_int, cols: c_int) -> Option<c_int>;
}

/// A parser with no consumer: every event is dropped.
#[derive(Debug)]
pub struct NoParserHandler;

impl ParserHandler for NoParserHandler {
    fn text(&mut self, _: &[u8]) -> Option<c_int> {
        None
    }
    fn control(&mut self, _: u8) -> Option<c_int> {
        None
    }
    fn escape(&mut self, _: &[u8]) -> Option<c_int> {
        None
    }
    fn csi(&mut self, _: &Csi<'_>) -> Option<c_int> {
        None
    }
    fn osc(&mut self, _: c_int, _: Fragment<'_>) -> Option<c_int> {
        None
    }
    fn dcs(&mut self, _: &[u8], _: Fragment<'_>) -> Option<c_int> {
        None
    }
    fn apc(&mut self, _: Fragment<'_>) -> Option<c_int> {
        None
    }
    fn pm(&mut self, _: Fragment<'_>) -> Option<c_int> {
        None
    }
    fn sos(&mut self, _: Fragment<'_>) -> Option<c_int> {
        None
    }
    fn resize(&mut self, _: c_int, _: c_int) -> Option<c_int> {
        None
    }
}

/// The sequences the state machine does not recognise, offered to whoever
/// drives it: libvterm's `VTermStateFallbacks`.
///
/// An OSC is offered with the state machine itself, so that a consumer can
/// act on it at once -- `:terminal` applies a hyperlink to the pen before the
/// next glyph is printed.
pub trait Fallbacks: ::core::fmt::Debug {
    fn control(&mut self, _control: u8) -> Option<c_int> {
        None
    }
    fn csi(&mut self, _csi: &Csi<'_>) -> Option<c_int> {
        None
    }
    fn osc(
        &mut self,
        _command: c_int,
        _frag: Fragment<'_>,
        _state: &mut StateCx<'_>,
    ) -> Option<c_int> {
        None
    }
    fn dcs(&mut self, _command: &[u8], _frag: Fragment<'_>) -> Option<c_int> {
        None
    }
    fn apc(&mut self, _frag: Fragment<'_>) -> Option<c_int> {
        None
    }
    fn pm(&mut self, _frag: Fragment<'_>) -> Option<c_int> {
        None
    }
    fn sos(&mut self, _frag: Fragment<'_>) -> Option<c_int> {
        None
    }
}

/// OSC 52 traffic: libvterm's `VTermSelectionCallbacks`.
pub trait SelectionHost: ::core::fmt::Debug {
    /// Whether the consumer takes writes at all; the decoder does not run
    /// otherwise.
    fn takes_set(&self) -> bool;
    fn set(&mut self, mask: VTermSelectionMask, frag: Fragment<'_>) -> Option<c_int>;
    fn query(&mut self, mask: VTermSelectionMask) -> Option<c_int>;
}

/// What the screen reports to whoever drives it: libvterm's
/// `VTermScreenCallbacks`.
///
/// The screen asks [`ScreenHost::takes_moves`] and
/// [`ScreenHost::takes_scrollback`] before it does the work a move or a
/// pushed line needs, so those two answer for their slots ahead of time.
pub trait ScreenHost: ::core::fmt::Debug {
    fn takes_moves(&self) -> bool {
        false
    }
    fn takes_scrollback(&self) -> bool {
        false
    }
    fn damage(&mut self, _rect: VTermRect) -> Option<c_int> {
        None
    }
    fn moverect(&mut self, _dest: VTermRect, _src: VTermRect) -> Option<c_int> {
        None
    }
    fn movecursor(&mut self, _pos: VTermPos, _oldpos: VTermPos, _visible: c_int) -> Option<c_int> {
        None
    }
    fn settermprop(&mut self, _prop: VTermProp, _val: &Value<'_>) -> Option<c_int> {
        None
    }
    fn bell(&mut self) -> Option<c_int> {
        None
    }
    fn resize(&mut self, _rows: c_int, _cols: c_int) -> Option<c_int> {
        None
    }
    fn theme(&mut self, _dark: &mut bool) -> Option<c_int> {
        None
    }
    fn sb_pushline(&mut self, _cells: &[VTermScreenCell]) -> Option<c_int> {
        None
    }
    fn sb_popline(&mut self, _cells: &mut [VTermScreenCell]) -> Option<c_int> {
        None
    }
    fn sb_clear(&mut self) -> Option<c_int> {
        None
    }
}

/// What the state machine reports to a host that keeps its own screen: the
/// layer below [`ScreenHost`], where the terminal says what to draw and
/// where instead of keeping the cells itself. Installed with
/// `VTerm::set_state_host`, in place of the terminal's own screen.
///
/// As with the other host traits, `None` is "not listening" and `Some(0)`
/// "heard it and declined". Two of the answers steer the terminal: a
/// declined [`scrollrect`](StateHost::scrollrect) is replayed as
/// [`moverect`](StateHost::moverect) and [`erase`](StateHost::erase), and a
/// declined [`setlineinfo`](StateHost::setlineinfo) leaves the line as it
/// was.
pub trait StateHost: ::core::fmt::Debug {
    /// Whether [`erase`](StateHost::erase) is listening; a host that
    /// declines scrolls has to be.
    fn takes_erase(&self) -> bool {
        true
    }
    /// Draw one glyph at `pos`.
    fn putglyph(&mut self, _info: &VTermGlyphInfo, _pos: VTermPos) -> Option<c_int> {
        None
    }
    fn movecursor(&mut self, _pos: VTermPos, _oldpos: VTermPos, _visible: c_int) -> Option<c_int> {
        None
    }
    /// Scroll `rect` whole, by rows and columns; decline to have it replayed
    /// as moves and erases.
    fn scrollrect(
        &mut self,
        _rect: VTermRect,
        _downward: c_int,
        _rightward: c_int,
    ) -> Option<c_int> {
        None
    }
    fn moverect(&mut self, _dest: VTermRect, _src: VTermRect) -> Option<c_int> {
        None
    }
    /// Blank `rect`; `selective` spares protected cells.
    fn erase(&mut self, _rect: VTermRect, _selective: bool) -> Option<c_int> {
        None
    }
    /// Return the host's own pen to its defaults.
    fn initpen(&mut self) -> Option<c_int> {
        None
    }
    fn setpenattr(&mut self, _attr: VTermAttr, _val: &Value<'_>) -> Option<c_int> {
        None
    }
    fn settermprop(&mut self, _prop: VTermProp, _val: &Value<'_>) -> Option<c_int> {
        None
    }
    fn bell(&mut self) -> Option<c_int> {
        None
    }
    /// The terminal is now `rows` by `cols`. The host may move the cursor
    /// (`pos`) and rewrite the line marks of the primary and alternate
    /// screens, which already have `rows` entries each.
    fn resize(
        &mut self,
        _rows: c_int,
        _cols: c_int,
        _pos: &mut VTermPos,
        _lineinfos: &mut [Vec<VTermLineInfo>; 2],
    ) -> Option<c_int> {
        None
    }
    fn theme(&mut self, _dark: &mut bool) -> Option<c_int> {
        None
    }
    /// Row `row` is changing its double-width/height marks from `old` to
    /// `new`.
    fn setlineinfo(
        &mut self,
        _row: c_int,
        _new: &VTermLineInfo,
        _old: &VTermLineInfo,
    ) -> Option<c_int> {
        None
    }
    fn sb_clear(&mut self) -> Option<c_int> {
        None
    }
}
