//! A terminal emulator: libvterm, ported to Rust.
//!
//! Bytes a program wrote for a terminal go in ([`VTerm::input_write`]); what comes out is a screen of cells, the damage to it,
//! scrollback, and the replies the program is owed. The host hears about it
//! through the traits of [`host`], and answers the one family of questions
//! the emulator cannot -- how text clusters, how wide it is, what a cell
//! stores for it -- through [`host::Glyphs`].
//!
//! ```
//! use vterm::host::PlainGlyphs;
//! use vterm::{VTerm, VTermPos, ZERO_SCREEN_CELL};
//!
//! let mut term = VTerm::new(24, 80, Box::new(PlainGlyphs));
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
//! term.input_write(b"hi\x1b[2;5H\x1b[6n");
//!
//! let mut cell = ZERO_SCREEN_CELL;
//! assert!(term.get_cell(VTermPos { row: 0, col: 1 }, &mut cell));
//! assert_eq!(cell.schar, u32::from(b'i'));
//! assert_eq!(*replies.borrow(), b"\x1b[2;5R");
//! ```
//!
//! The emulator is three layers, and a host may take over at any of them:
//! the parser alone ([`VTerm::set_parser_handler`]), the state machine
//! painting through the host's own screen ([`VTerm::set_state_host`]), or
//! -- the usual choice -- the terminal's own screen reporting damage
//! ([`VTerm::set_screen_host`]). [`host::GlyphTable`] is a ready-made
//! [`host::Glyphs`] for a host with no text model of its own.
//!
//! There is no unsafe code here, and no C interface: libvterm's own test
//! suite runs against these methods (`tests/libvterm`).
//!
//! Ported from libvterm, Copyright (c) 2008 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libvterm-LICENSE.txt.

#![forbid(unsafe_code)]

mod bitfield;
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
mod keycodes;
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

pub use crate::internal::VTermPen;
pub use crate::keycodes::{VTermKey, VTermModifier};
pub use crate::pen::set_pen_attr;
pub use crate::screen::{ScreenRow, ZERO_SCREEN_CELL};
pub use crate::state::StateCx;
pub use crate::types::*;
pub use crate::vterm::*;
