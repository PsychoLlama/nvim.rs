//! libuv, declared.
//!
//! Three things, all of them the library's own and none of them the
//! editor's: the functions ([`ffi`]), the structs they take, laid out as the
//! library lays them out ([`types`]), and the error codes they answer
//! ([`error`]). Everything is re-exported here under the name `uv.h` gives
//! it, so a caller writes `uv::uv_run` and `uv::uv_loop_t`.
//!
//! Nothing here is a wrapper. A safe signature over a handle belongs with
//! whoever owns that handle's lifetime; this crate is the boundary such a
//! wrapper is built on. The few functions that are safe by themselves --
//! [`uv_handle_size`] and the others that take numbers and answer numbers --
//! are declared `safe`.
//!
//! The layouts are written by hand, for the libuv this tree pins and for
//! Linux. `tests/layout.rs` holds each one to the size the linked library
//! reports for it, so a libuv that grew a field fails a test instead of
//! corrupting a handle.
//!
//! This crate links libuv (`build.rs`).

pub mod error;
pub mod ffi;
pub mod types;

pub use error::*;
pub use ffi::*;
pub use types::*;
