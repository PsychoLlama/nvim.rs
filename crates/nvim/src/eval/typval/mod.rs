//! Vimscript values: the [`typval`](::typval) crate's model, re-exported,
//! with the editor's own helpers beside it ([`editor`]) -- the ones that
//! need the cursor, the echo encoder or the callback builder.

#![forbid(unsafe_code)]

pub use ::typval::*;
mod editor;
pub use self::editor::*;
