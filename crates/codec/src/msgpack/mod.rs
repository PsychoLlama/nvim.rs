//! msgpack: `msgpackdump()`, `msgpackparse()` and ShaDa's variables.
//!
//! A String is packed as `bin` and a dictionary's key as `str`. Coming back,
//! either is a String, or a Blob when it holds a NUL.

#![forbid(unsafe_code)]

mod decode;
mod encode;

pub use decode::{Decoder, decode};
pub use encode::{EncodeError, encode};
