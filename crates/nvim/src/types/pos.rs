//! Positions: line numbers, columns and the pairs made of them. The types
//! are the `pos` crate's (`crates/pos`), so that a crate the editor depends
//! on can speak them; everything in the editor names them through here.

#![forbid(unsafe_code)]

pub use ::pos::{ColNr, LPos, LineNr, Pos};
