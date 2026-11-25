#![deny(unsafe_op_in_unsafe_fn)]

//! The Lua runtime: the LuaJIT FFI bindings, the `vim.*` stdlib, and the
//! bridge between Lua values and the editor's own.

pub mod abi;
pub mod api_wrappers;
pub mod base64;
pub mod converter;
pub mod executor;
pub mod ffi;
pub mod mpack;
pub mod secure;
pub mod spell;
pub mod stack;
pub(crate) mod state;
pub mod stdlib;
pub mod treesitter;
pub mod xdiff;
