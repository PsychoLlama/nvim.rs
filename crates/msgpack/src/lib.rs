//! A streaming MessagePack codec.
//!
//! Four layers, each usable without the next:
//!
//! - **A token.** [`Token`] is one item of the wire format with its value;
//!   [`decode`] reads one from the head of a buffer and [`Token::encode`]
//!   writes one, always in the shortest form the format has.
//! - **A stream.** [`Reader`] and [`Writer`] do the same over input and
//!   output that arrive in pieces of any size, and hand the body of a
//!   string across without copying it.
//! - **A walk.** [`Parser`] drives a [`Decode`] or [`Encode`] walker down
//!   and back up a document with an explicit stack, suspending wherever
//!   the bytes run out.
//! - **An envelope.** [`rpc::Session`] reads and writes the `[type, id,
//!   ...]` head of a msgpack-RPC message and matches a response to what
//!   its request left behind.
//!
//! ```
//! use msgpack::{Event, Reader, Stop, Token};
//!
//! // ["hi", -3], arriving in two pieces that split the string.
//! let mut reader = Reader::new();
//! let mut seen = Vec::new();
//! for mut piece in [&b"\x92\xa2h"[..], &b"i\xfd"[..]] {
//!     loop {
//!         match reader.read(&mut piece) {
//!             Ok(Event::Token(token)) => seen.push(format!("{token:?}")),
//!             Ok(Event::Chunk(bytes)) => seen.push(format!("{bytes:?}")),
//!             Err(Stop::Pending) => break,
//!             Err(stop) => panic!("{stop:?}"),
//!         }
//!     }
//! }
//! assert_eq!(seen, ["Array(2)", "Str(2)", "[104]", "[105]", "Int(-3)"]);
//! assert_eq!(Token::int(-3).encode().as_bytes(), [0xfd]);
//! ```
//!
//! Ported from libmpack, Copyright (c) 2016 Thiago de Arruda, under the
//! MIT license; the notice is reproduced in licenses/libmpack-LICENSE.txt.

pub mod claim;
mod narrow;
mod object;
pub mod rpc;
mod stream;
mod token;

pub use object::{DEFAULT_DEPTH, Decode, Encode, Node, Parser, skip};
pub use stream::{Event, Reader, Stop, Writer};
pub use token::{DecodeError, Encoded, Kind, MAX_TOKEN_LEN, Token, decode};
