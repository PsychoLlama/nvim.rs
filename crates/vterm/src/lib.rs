//! A terminal emulator: libvterm, ported to Rust.
//!
//! Bytes a program wrote for a terminal go in ([`Terminal::write`]); what
//! comes out is a screen of cells ([`Terminal::cell`]), the damage to it,
//! scrollback, and the replies the program is owed. The host hears about it
//! through the traits of [`host`], and answers the one family of questions
//! the emulator cannot -- how text clusters, how wide it is, what a cell
//! stores for it -- through [`host::Glyphs`].
//!
//! ```
//! use vterm::host::PlainGlyphs;
//! use vterm::{Pos, Terminal};
//!
//! let mut term = Terminal::new(24, 80, Box::new(PlainGlyphs));
//! term.set_utf8(true);
//! term.obtain_screen();
//! term.screen_reset(true);
//!
//! // What the terminal answers goes to the output sink.
//! let replies = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
//! let sink = replies.clone();
//! term.set_output(move |bytes| sink.borrow_mut().extend_from_slice(bytes));
//!
//! // "hi", then a move to row 2, column 5 and a cursor position query.
//! term.write(b"hi\x1b[2;5H\x1b[6n");
//!
//! let cell = term.cell(Pos { row: 0, col: 1 }).expect("a cell of the screen");
//! assert_eq!(cell.glyph, u32::from(b'i'));
//! assert_eq!(term.cell(Pos { row: 24, col: 0 }), None);
//! assert_eq!(*replies.borrow(), b"\x1b[2;5R");
//! ```
//!
//! The emulator is three layers, and a host may take over at any of them:
//! the parser alone ([`Terminal::set_parser_handler`]), the state machine
//! painting through the host's own screen ([`Terminal::set_state_host`]), or
//! -- the usual choice -- the terminal's own screen reporting damage
//! ([`Terminal::set_screen_host`]). [`host::GlyphTable`] is a ready-made
//! [`host::Glyphs`] for a host with no text model of its own.
//!
//! There is no unsafe code here, and no C interface: libvterm's own test
//! suite runs against these methods (`tests/libvterm`).
//!
//! Ported from libvterm, Copyright (c) 2008 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libvterm-LICENSE.txt.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod deref;
mod narrow;

mod cell;
mod color;
mod csi;
mod damage;
mod dcs;
mod encoding;
mod geometry;
mod glyphs;
pub mod host;
mod internal;
mod keyboard;
mod mode;
mod mouse;
mod output;
mod parser;
mod pen;
mod screen;
mod selection;
mod state;
#[cfg(test)]
mod sweep;
mod text;
mod types;
mod vterm;

pub use crate::keyboard::{Key, Keypad, Modifiers};
pub use crate::screen::ScreenRow;
pub use crate::types::{
    Attr, Baseline, Cell, CellAttrs, Color, ColorKind, CursorShape, Damage, DoubleHeight,
    GlyphInfo, LineInfo, MouseMode, Pen, Pos, Prop, Rect, SelectionMask, Terminator, Underline,
};
pub use crate::vterm::Terminal;
