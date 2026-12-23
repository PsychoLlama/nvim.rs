//! Vimscript values as text and bytes, and back.
//!
//! Four formats, each in a module of its own:
//!
//! - [`text`]: `string()` and `:echo`, the source text of a value;
//! - [`json`]: `json_encode()` and `json_decode()`;
//! - [`msgpack`]: `msgpackdump()`, `msgpackparse()`, ShaDa's variables;
//! - [`lines`]: bytes as a list of lines, `readfile()`'s shape.
//!
//! Every encoder is a [`Sink`] under one [`walk()`], which visits a value's
//! containers without recursing and notices the ones that hold themselves.
//! A program with another target (Lua's stack, an API object) implements
//! [`Sink`] and gets the same walk.
//!
//! JSON and msgpack can say things Vimscript has no type for. Those decode
//! to a *special dictionary*, `{_TYPE: v:msgpack_types.x, _VAL: ...}`, which
//! the encoders read back; see [`special`].
//!
//! Nothing here shows a message. A refusal is an error whose `Display` is
//! Vim's message, translated; what a dump completes in spite of is listed
//! beside its text ([`text::Complaint`]).
//!
//! ```
//! # #[global_allocator]
//! # static GLOBAL: memory::Malloc = memory::Malloc;
//! let value = codec::json::decode(br#"{"a": [1, 2.5, null]}"#).unwrap();
//! assert_eq!(codec::text::string(&value).bytes, b"{'a': [1, 2.5, v:null]}");
//!
//! let refused = codec::json::decode(b"[1,]").unwrap_err();
//! assert_eq!(refused.to_string(), "E474: Trailing comma: ]");
//! ```

#![forbid(unsafe_code)]

pub mod json;
pub mod lines;
pub mod msgpack;
mod place;
mod sink;
pub mod special;
mod stack;
mod string;
pub mod text;
mod walk;

pub use place::Place;
pub use sink::{Container, Flow, Frame, Frames, PartialStage, Refused, Sink};
pub use string::{string_or_blob, string_or_blob_from_vec};
pub use walk::walk;
