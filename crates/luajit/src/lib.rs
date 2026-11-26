//! LuaJIT, as a Rust program reaches it.
//!
//! - [`abi`]: the C API's types -- the opaque `lua_State` and the scalars
//!   that cross.
//! - [`ffi`]: the C API declared, one declaration per symbol, with luv's and
//!   lpeg's entry points; this crate links all three archives.
//! - [`stack`]: [`stack::Stack`], a typed view of a state's stack that owns
//!   the slots above its base and checks every operation that consumes one,
//!   with userdata ([`stack::Userdata`]) and C-function dispatch
//!   ([`lua_functions!`]) built on it. Code outside this crate needs no
//!   `unsafe` to use a `Stack`, only to make one from a raw state.

#![deny(unsafe_op_in_unsafe_fn)]

pub mod abi;
pub mod ffi;
pub mod stack;
