//! What the emulator tells whoever drives it, in Rust's terms.
//!
//! One trait for each layer a host can listen at: the parser
//! ([`ParserHandler`]), the state machine ([`StateHost`], [`Fallbacks`],
//! [`SelectionHost`]) and the terminal's own screen ([`ScreenHost`]).
//!
//! The emulator behaves differently where nobody is listening (a scroll the
//! host does not take whole is driven out of moves and erases; with no
//! scrollback rows are not pushed at all), so a method answers `None` for
//! "not listening" and `Some` with its answer otherwise.
//!
//! Ported from libvterm, Copyright (c) 2008 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libvterm-LICENSE.txt.

#![forbid(unsafe_code)]

use crate::types::{Attr, Cell, GlyphInfo, LineInfo, Pos, Prop, Rect, SelectionMask, Terminator};

pub use crate::glyphs::GlyphTable;
pub use crate::parser::{CSI_ARG_FLAG_MORE, CSI_ARG_MASK, CSI_ARG_MISSING};
pub use crate::state::StateCx;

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
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Fragment<'a> {
    bytes: Option<&'a [u8]>,
    /// This is the first piece of its string.
    pub initial: bool,
    /// This is the last piece of its string.
    pub last: bool,
    /// How the string was ended; meaningful on the last piece.
    pub terminator: Terminator,
}

impl<'a> Fragment<'a> {
    /// A fragment carrying `bytes`.
    pub fn new(bytes: &'a [u8], initial: bool, last: bool, terminator: Terminator) -> Self {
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
            terminator: Terminator::Bel,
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

/// A complete control sequence, as the parser gathered it.
#[derive(Debug)]
pub struct Csi<'a> {
    /// The private-marker bytes ahead of the parameters (`?` in `CSI ? 25
    /// h`); empty when there are none.
    pub leader: &'a [u8],
    /// The parameters. One the sender left empty is [`CSI_ARG_MISSING`];
    /// one followed by a sub-parameter (`:`) has [`CSI_ARG_FLAG_MORE`] set
    /// above its [`CSI_ARG_MASK`] value bits.
    pub args: &'a [i64],
    /// The intermediate bytes before the final one; empty when there are
    /// none.
    pub intermed: &'a [u8],
    /// The final byte, which names the sequence.
    pub command: u8,
}

/// The parser's consumer: every sequence the input holds, undigested.
/// Installed with [`Terminal::set_parser_handler`](crate::Terminal::set_parser_handler)
/// in place of the terminal's own state machine.
///
/// Every answer but [`text`](ParserHandler::text)'s is `Some(true)` for a
/// sequence the handler took, `Some(false)` for one it declined and `None`
/// where it is not listening at all; the parser itself goes on the same way
/// whichever it hears.
pub trait ParserHandler {
    /// Ordinary text, up to the next control byte. Answers how many bytes
    /// were consumed: the parser offers the rest again, and `None` or
    /// `Some(0)` drops the run.
    fn text(&mut self, bytes: &[u8]) -> Option<usize>;
    /// A C0 or C1 control byte.
    fn control(&mut self, control: u8) -> Option<bool>;
    /// An escape sequence: its intermediates then its final byte.
    fn escape(&mut self, sequence: &[u8]) -> Option<bool>;
    /// A control sequence (CSI).
    fn csi(&mut self, csi: &Csi<'_>) -> Option<bool>;
    /// A piece of an operating system command. `command` is the number it
    /// opened with, `-1` when it had none.
    fn osc(&mut self, command: i32, frag: Fragment<'_>) -> Option<bool>;
    /// A piece of a device control string; `command` is its intermediates
    /// and final byte.
    fn dcs(&mut self, command: &[u8], frag: Fragment<'_>) -> Option<bool>;
    /// A piece of an application program command.
    fn apc(&mut self, frag: Fragment<'_>) -> Option<bool>;
    /// A piece of a privacy message.
    fn pm(&mut self, frag: Fragment<'_>) -> Option<bool>;
    /// A piece of a start-of-string sequence.
    fn sos(&mut self, frag: Fragment<'_>) -> Option<bool>;
    /// The terminal is now `rows` by `cols`.
    fn resize(&mut self, rows: i32, cols: i32) -> Option<bool>;
}

/// A parser with no consumer: every event is dropped.
#[derive(Debug)]
pub struct NoParserHandler;

impl ParserHandler for NoParserHandler {
    fn text(&mut self, _: &[u8]) -> Option<usize> {
        None
    }
    fn control(&mut self, _: u8) -> Option<bool> {
        None
    }
    fn escape(&mut self, _: &[u8]) -> Option<bool> {
        None
    }
    fn csi(&mut self, _: &Csi<'_>) -> Option<bool> {
        None
    }
    fn osc(&mut self, _: i32, _: Fragment<'_>) -> Option<bool> {
        None
    }
    fn dcs(&mut self, _: &[u8], _: Fragment<'_>) -> Option<bool> {
        None
    }
    fn apc(&mut self, _: Fragment<'_>) -> Option<bool> {
        None
    }
    fn pm(&mut self, _: Fragment<'_>) -> Option<bool> {
        None
    }
    fn sos(&mut self, _: Fragment<'_>) -> Option<bool> {
        None
    }
    fn resize(&mut self, _: i32, _: i32) -> Option<bool> {
        None
    }
}

/// The sequences the state machine does not recognise, offered to whoever
/// drives it. Installed with
/// [`Terminal::set_fallbacks`](crate::Terminal::set_fallbacks).
///
/// An OSC is offered with the state machine itself, so that a consumer can
/// act on it at once -- `:terminal` applies a hyperlink to the pen before the
/// next glyph is printed.
pub trait Fallbacks: ::core::fmt::Debug {
    /// A control byte the state machine has no meaning for.
    fn control(&mut self, _control: u8) -> Option<bool> {
        None
    }
    /// A control sequence it has none for.
    fn csi(&mut self, _csi: &Csi<'_>) -> Option<bool> {
        None
    }
    /// A piece of an operating system command it does not act on; `command`
    /// is the number it opened with, `-1` when it had none. `state` is the
    /// state machine, mid-sequence.
    fn osc(
        &mut self,
        _command: i32,
        _frag: Fragment<'_>,
        _state: &mut StateCx<'_>,
    ) -> Option<bool> {
        None
    }
    /// A piece of a device control string it does not act on; `command` is
    /// the string's intermediates and final byte.
    fn dcs(&mut self, _command: &[u8], _frag: Fragment<'_>) -> Option<bool> {
        None
    }
    /// A piece of an application program command.
    fn apc(&mut self, _frag: Fragment<'_>) -> Option<bool> {
        None
    }
    /// A piece of a privacy message.
    fn pm(&mut self, _frag: Fragment<'_>) -> Option<bool> {
        None
    }
    /// A piece of a start-of-string sequence.
    fn sos(&mut self, _frag: Fragment<'_>) -> Option<bool> {
        None
    }
}

/// OSC 52 traffic: a program reading or writing the host's selections.
/// Installed with
/// [`Terminal::set_selection_host`](crate::Terminal::set_selection_host).
pub trait SelectionHost: ::core::fmt::Debug {
    /// Whether the consumer takes writes at all; the decoder does not run
    /// otherwise.
    fn takes_set(&self) -> bool;
    /// A piece of the decoded text a program is writing to the selections
    /// of `mask`. A fragment with no buffer clears them.
    fn set(&mut self, mask: SelectionMask, frag: Fragment<'_>) -> Option<bool>;
    /// A program asked for the contents of the selections of `mask`.
    fn query(&mut self, mask: SelectionMask) -> Option<bool>;
}

/// What the terminal's own screen reports to whoever draws it. Installed
/// with [`Terminal::set_screen_host`](crate::Terminal::set_screen_host).
///
/// Every method has a default that is not listening (`None`), so a host
/// implements only what it draws from. `Some(true)` is "done" and
/// `Some(false)` "declined", which matters where the method says so.
///
/// The screen asks [`ScreenHost::takes_moves`] and
/// [`ScreenHost::takes_scrollback`] before it does the work a move or a
/// pushed line needs, so those two answer for their methods ahead of time.
pub trait ScreenHost: ::core::fmt::Debug {
    /// Whether [`move_rect`](ScreenHost::move_rect) is listening.
    fn takes_moves(&self) -> bool {
        false
    }
    /// Whether [`sb_push_line`](ScreenHost::sb_push_line) and
    /// [`sb_pop_line`](ScreenHost::sb_pop_line) are listening.
    fn takes_scrollback(&self) -> bool {
        false
    }
    /// The cells of `rect` changed and want redrawing.
    fn damage(&mut self, _rect: Rect) -> Option<bool> {
        None
    }
    /// The cells of `src` moved to `dest`. A host that declines gets
    /// `dest` as damage instead.
    fn move_rect(&mut self, _dest: Rect, _src: Rect) -> Option<bool> {
        None
    }
    /// The cursor went from `oldpos` to `pos`; `visible` is whether it is
    /// shown.
    fn move_cursor(&mut self, _pos: Pos, _oldpos: Pos, _visible: bool) -> Option<bool> {
        None
    }
    /// A terminal property changed.
    fn set_termprop(&mut self, _prop: Prop<'_>) -> Option<bool> {
        None
    }
    /// The bell rang.
    fn bell(&mut self) -> Option<bool> {
        None
    }
    /// The screen is now `rows` by `cols`, and wholly damaged.
    fn resize(&mut self, _rows: i32, _cols: i32) -> Option<bool> {
        None
    }
    /// A program asked whether the host's colour scheme is dark. The inner
    /// answer is that: `Some(true)` dark, `Some(false)` light, `None` for a
    /// host that cannot say, and then the program gets no reply. A screen
    /// whose host is not listening replies light.
    fn theme(&mut self) -> Option<Option<bool>> {
        None
    }
    /// A row scrolled off the top of the screen; `cells` is the whole row.
    fn sb_push_line(&mut self, _cells: &[Cell]) -> Option<bool> {
        None
    }
    /// The screen grew and wants the last row pushed back, into `cells`.
    /// `Some(true)` for a row given, anything else once there is none.
    fn sb_pop_line(&mut self, _cells: &mut [Cell]) -> Option<bool> {
        None
    }
    /// A program asked for the scrollback to be dropped.
    fn sb_clear(&mut self) -> Option<bool> {
        None
    }
}

/// What the state machine reports to a host that keeps its own screen: the
/// layer below [`ScreenHost`], where the terminal says what to draw and
/// where instead of keeping the cells itself. Installed with
/// [`Terminal::set_state_host`](crate::Terminal::set_state_host), in place
/// of the terminal's own screen.
///
/// As with the other host traits, `None` is "not listening" and
/// `Some(false)` "heard it and declined". Two of the answers steer the
/// terminal: a declined [`scroll_rect`](StateHost::scroll_rect) is replayed
/// as [`move_rect`](StateHost::move_rect) and [`erase`](StateHost::erase),
/// and a declined [`set_line_info`](StateHost::set_line_info) leaves the
/// line as it was.
pub trait StateHost: ::core::fmt::Debug {
    /// Whether [`erase`](StateHost::erase) is listening; a host that
    /// declines scrolls has to be.
    fn takes_erase(&self) -> bool {
        true
    }
    /// Draw one glyph at `pos`.
    fn put_glyph(&mut self, _info: &GlyphInfo, _pos: Pos) -> Option<bool> {
        None
    }
    /// The cursor went from `oldpos` to `pos`; `visible` is whether it is
    /// shown.
    fn move_cursor(&mut self, _pos: Pos, _oldpos: Pos, _visible: bool) -> Option<bool> {
        None
    }
    /// Scroll `rect` whole, by rows and columns; decline to have it replayed
    /// as moves and erases.
    fn scroll_rect(&mut self, _rect: Rect, _downward: i32, _rightward: i32) -> Option<bool> {
        None
    }
    /// Copy the cells of `src` to `dest`.
    fn move_rect(&mut self, _dest: Rect, _src: Rect) -> Option<bool> {
        None
    }
    /// Blank `rect`; `selective` spares protected cells.
    fn erase(&mut self, _rect: Rect, _selective: bool) -> Option<bool> {
        None
    }
    /// Return the host's own pen to its defaults.
    fn init_pen(&mut self) -> Option<bool> {
        None
    }
    /// One attribute of the pen changed: what is drawn from here on has
    /// it.
    fn set_pen_attr(&mut self, _attr: Attr) -> Option<bool> {
        None
    }
    /// A terminal property changed. A host that declines one keeps the
    /// terminal from recording it.
    fn set_termprop(&mut self, _prop: Prop<'_>) -> Option<bool> {
        None
    }
    /// The bell rang.
    fn bell(&mut self) -> Option<bool> {
        None
    }
    /// The terminal is now `rows` by `cols`. The host may move the cursor
    /// (`pos`) and rewrite the line marks of the primary and alternate
    /// screens, which already have `rows` entries each.
    fn resize(
        &mut self,
        _rows: i32,
        _cols: i32,
        _pos: &mut Pos,
        _lineinfos: &mut [Vec<LineInfo>; 2],
    ) -> Option<bool> {
        None
    }
    /// A program asked whether the host's colour scheme is dark. The inner
    /// answer is that: `Some(true)` dark, `Some(false)` light, `None` for a
    /// host that cannot say; then, as with one not listening, the program
    /// gets no reply.
    fn theme(&mut self) -> Option<Option<bool>> {
        None
    }
    /// Row `row` is changing its double-width/height marks from `old` to
    /// `new`.
    fn set_line_info(&mut self, _row: i32, _new: &LineInfo, _old: &LineInfo) -> Option<bool> {
        None
    }
    /// A program asked for the scrollback to be dropped.
    fn sb_clear(&mut self) -> Option<bool> {
        None
    }
}
