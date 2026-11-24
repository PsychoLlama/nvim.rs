//! A terminal emulator: libvterm, ported to Rust.
//!
//! Bytes a program wrote for a terminal go in ([`types::VTerm`]'s
//! `input_write`); what comes out is a screen of cells, the damage to it,
//! scrollback, and the replies the program is owed. The host hears about it
//! through the traits of [`host`], and answers the one family of questions
//! the emulator cannot -- how text clusters, how wide it is, what a cell
//! stores for it -- through [`host::Glyphs`].
//!
//! [`abi`] is libvterm's C interface over the same emulator, and the only
//! unsafe code here.
//!
//! Ported from libvterm, Copyright (c) 2008 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libvterm-LICENSE.txt.

#![deny(unsafe_op_in_unsafe_fn)]

mod bitfield;
mod deref;
mod narrow;

pub mod abi;
mod cell;
pub mod color;
mod csi;
mod damage;
mod dcs;
mod encoding;
mod geometry;
pub mod host;
pub mod internal;
mod keyboard;
pub mod keycodes;
mod mode;
mod mouse;
mod output;
mod parser;
pub mod pen;
pub mod screen;
mod selection;
pub mod state;
mod text;
pub mod types;
pub mod vterm;
