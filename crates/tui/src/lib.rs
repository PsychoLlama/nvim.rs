//! The terminal UI: a client of an Nvim server, drawing on a terminal.
//!
//! `nvim` in a terminal is two processes. A headless server edits; this
//! one, its client, owns the terminal. What the server sends are `redraw`
//! events, which a [`redraw::Decoder`] takes out of the channel's bytes and
//! [`client::apply`] puts on the screen. What the client sends are API
//! calls: the keys that were typed, the size the terminal has, what the
//! terminal said about itself.
//!
//! The channel is not this crate's, nor is starting a server, and neither
//! is the rest of the program around it. All of that is a [`Host`], which
//! the program hands to [`client::run`].
//!
//! # Inside
//!
//! [`client`] knows only the protocol. The terminal is the private modules'
//! business: `lifecycle` brings it up and puts it back, `paint` and `attrs`
//! turn the screen into capabilities, `output` writes them, and `input`
//! reads the terminal back. Four files touch libuv (`lifecycle`, `input`,
//! `output` and `events`); the rest forbid unsafe code.

#![deny(unsafe_op_in_unsafe_fn)]

mod attrs;
pub mod client;
mod cursor;
mod describe;
mod events;
mod glyphs;
mod host;
mod input;
mod keys;
mod lifecycle;
mod negotiate;
mod num;
mod output;
mod paint;
pub mod redraw;
mod state;
mod ugrid;

pub use host::Host;
