//! libvterm's own test suite, run against the crate's Rust interface.
//!
//! The cases are the upstream `t/*.test` scripts as neovim carried them
//! (`test/unit/vterm_spec.lua`), translated statement for statement; the
//! decoder's case sits beside the decoder (`src/encoding_spec.rs`), which
//! has no public face.

mod harness;

mod parser;
mod restore;
mod screen;
mod state_a;
mod state_a2;
mod state_b;
mod state_c;
mod vttest;
