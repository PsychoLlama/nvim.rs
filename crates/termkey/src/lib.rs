//! Terminal input, read: the bytes a terminal sends for keys, mouse events
//! and the answers to queries, turned into [`Key`]s.
//!
//! This is libtermkey in Rust, with the reading it does of the newer
//! protocols it grew inside Neovim: `CSI u` and the kitty keyboard
//! protocol's key events, SGR mouse reports, mode reports, and the control
//! strings (DCS, OSC, APC) a terminal answers queries with. A sequence it
//! has no reading of comes out whole, as [`Key::UnknownCsi`], for the
//! program to interpret.
//!
//! The crate reads no terminal and owns no file descriptor. A [`Reader`]
//! is fed bytes ([`Reader::push_bytes`]) and asked for keys
//! ([`Reader::read`]); what to do while a sequence is half arrived -- how
//! long an escape may wait to become the Escape key -- is the caller's
//! policy, which [`Read::Again`] and [`Reader::read_forced`] exist to
//! serve.
//!
//! ```
//! use termkey::{Flags, Format, Key, MouseEvent, Read, Reader};
//!
//! let mut reader = Reader::new(Flags::UTF8);
//! // Ctrl-A, Shift-Left, an SGR mouse press at line 5, column 10, and the
//! // first byte of a two-byte character.
//! reader.push_bytes(b"\x01\x1b[1;2D\x1b[<0;10;5M\xc3");
//!
//! let mut seen = Vec::new();
//! let waiting = loop {
//!     match reader.read() {
//!         Read::Key(Key::Mouse {
//!             event: MouseEvent::Press,
//!             button,
//!             line,
//!             col,
//!             ..
//!         }) => seen.push(format!("button {button} at {line},{col}")),
//!         Read::Key(key) => {
//!             let text = key.format(Format::WRAPBRACKET);
//!             seen.push(String::from_utf8_lossy(&text).into_owned());
//!         }
//!         Read::Again => break true,
//!         Read::None => break false,
//!     }
//! };
//! assert_eq!(seen, ["<C-a>", "<S-Left>", "button 1 at 5,10"]);
//! // The character's second byte has not arrived yet.
//! assert!(waiting);
//! reader.push_bytes(b"\xa9");
//! assert_eq!(
//!     reader.read(),
//!     Read::Key(Key::Char {
//!         codepoint: 0xe9,
//!         utf8: termkey::Utf8::encode(0xe9),
//!         modifiers: termkey::Modifiers::NONE,
//!         event: termkey::EventKind::Press,
//!     })
//! );
//! ```
//!
//! # The terminal's own keys
//!
//! A terminal's terminfo description names the sequences its special keys
//! send, and those are matched before the generic ones:
//! [`Reader::for_terminal`] loads them from a [`terminfo::Entry`], and
//! [`Reader::for_terminal_with`] lets the program overrule the description
//! one capability at a time.
//!
//! ```
//! use termkey::{Flags, Key, Read, Reader, Sym};
//!
//! let entry = terminfo::Entry::builtin("xterm");
//! // The description says backspace sends ^H; this terminal's sends DEL.
//! let mut reader = Reader::for_terminal_with(Some(&entry), Flags::UTF8, |name, described| {
//!     match name {
//!         "key_backspace" => Some(b"\x7f".to_vec()),
//!         _ => described.map(<[u8]>::to_vec),
//!     }
//! });
//! reader.push_bytes(b"\x7f");
//! assert!(matches!(
//!     reader.read(),
//!     Read::Key(Key::Sym {
//!         sym: Sym::Backspace,
//!         ..
//!     })
//! ));
//! ```
//!
//! # Keys borrow the reader
//!
//! A control string's payload and an unrecognised sequence's parameters are
//! handed out as slices of the reader's own buffers, so a [`Key`] borrows
//! the [`Reader`] it came from and has to be let go before the next read.
//! libtermkey gives each control string a serial number so that a key held
//! too long reads nothing rather than its successor's payload; here the
//! borrow checker refuses to build the program that would.
//!
//! # Licence
//!
//! Ported from libtermkey, Copyright (c) 2007-2011 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libtermkey-LICENSE.txt.

#![forbid(unsafe_code)]

mod csi;
mod driver_csi;
mod driver_ti;
mod flags;
mod format;
mod key;
mod keyinfo;
mod keynames;
mod keytables;
mod raw;
mod reader;
mod report;
mod trie;
mod utf8;

pub use flags::{Canon, Flags, Format};
pub use key::{EventKind, Key, Modifiers, MouseEvent, Read, Sym, UnknownCsi, Utf8};
pub use reader::Reader;
