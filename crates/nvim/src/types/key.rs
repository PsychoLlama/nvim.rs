//! [`Key`]: one key of input, the value `vgetc` answers. The types are the
//! `keys` crate's (`crates/keys`), so that a crate the editor depends on
//! can speak them; everything in the editor names them through here.

#![forbid(unsafe_code)]

pub use ::keys::{Key, KeyKind, Pseudo};
