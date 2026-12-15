//! Streams, sockets and child processes on the Nvim event loop.
//!
//! The loop itself, its queues, timers and signal watchers are the
//! `eventloop` crate (`nvim-eventloop`); what is here registers handles of
//! its own with that loop:
//!
//! - [`stream`], [`rstream`], [`wstream`]: a libuv pipe, TTY, TCP or idle
//!   handle, and its reading and writing halves.
//! - [`socket`]: listening on and connecting to a pipe or a TCP address.
//! - [`proc`], [`libuv_proc`], [`pty`]: children, spawned through libuv or
//!   on a pseudo-terminal, their exit and their teardown.
//! - [`objects`]: the structs libuv holds by address.
//! - [`host`]: what all of it asks of the program it runs in.
//!
//! Every module here is written the same way: the `*mut T` libuv threads
//! through a handle's `data` field is wrapped once — `Conn`, `Reader`,
//! `Child`, `Watcher` — so the field
//! reads beneath are ordinary Rust and the `unsafe` is paid at
//! construction. Writes go through `eventloop::field_writers!`: no handle
//! is `DerefMut`, since a `&mut` to an object libuv holds by address is all
//! `mem::swap` needs to move it. The `extern "C"` callbacks libuv is handed
//! keep their ABI; they unwrap the pointer and hand a handle to a safe
//! function.

pub mod argv;
pub mod host;
pub mod libuv_proc;
pub mod objects;
pub mod proc;
pub mod pty;
pub mod rstream;
pub mod socket;
pub mod stream;
pub mod wstream;

pub use host::{Host, install};
pub use rstream::ARENA_BLOCK_SIZE;
