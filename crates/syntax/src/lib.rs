//! Vim's syntax highlighting engine.
//!
//! A [`Block`] holds the items one `:syntax` configuration defines --
//! keywords, match and region patterns, clusters, the sync settings -- and
//! the cache of parse states the engine keeps beside them. A [`SynState`]
//! is the parser: where it is, what it is inside, what it found ahead.
//! It parses a buffer's lines with a block, both of which belong to its
//! [`Host`], and answers per cell which highlight group the text is in.
//!
//! The engine owns neither the lines nor the block, compiles no pattern
//! and draws nothing: the host lends it the block by counted borrows, the
//! lines by visit, and runs its patterns. Defining items (`:syntax match`
//! and friends), listing them and reporting `:syntime` are the editor's.

#![forbid(unsafe_code)]

mod attr;
mod block;
mod containment;
mod endpos;
mod flags;
mod host;
mod items;
mod keytable;
mod narrow;
mod parser;
mod stack;
mod state;
mod sync;
#[cfg(test)]
mod testing;

pub use self::block::*;
pub use self::endpos::*;
pub use self::flags::*;
pub use self::host::*;
pub use self::keytable::*;
pub use self::parser::*;
pub use self::stack::*;
