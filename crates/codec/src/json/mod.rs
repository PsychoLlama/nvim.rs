//! JSON: `json_encode()` and `json_decode()`.

#![forbid(unsafe_code)]

mod decode;
mod encode;
mod error;
mod refusal;
mod scan;
mod stack;

pub use decode::decode;
pub use encode::{Encoded, encode};
pub use error::DecodeError;
pub use refusal::EncodeError;

/// The UTF-16 surrogates: a character past the BMP is a pair of them in a
/// `\u` escape, and none may stand in a string by itself.
const SURROGATE_HI_START: i32 = 0xd800;
const SURROGATE_HI_END: i32 = 0xdbff;
const SURROGATE_LO_START: i32 = 0xdc00;
const SURROGATE_LO_END: i32 = 0xdfff;
/// The first character that takes a pair.
const SURROGATE_FIRST_CHAR: i32 = 0x10000;
