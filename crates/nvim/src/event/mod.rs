//! The streams and processes on the event loop.
//!
//! The loop itself, its queues, timers and signal watchers are the
//! `eventloop` crate (`nvim-eventloop`); what is here registers handles of
//! its own with that loop.
//!
//! Every module here is written the same way: the `*mut T` libuv threads
//! through a handle's `data` field is wrapped once — `Conn`, `Reader`,
//! `Child`, `Watcher` — so the field
//! reads beneath are ordinary Rust and the `unsafe` is paid at
//! construction. Writes go through `eventloop::field_writers!`: no handle
//! is `DerefMut`, since a `&mut` to an object libuv holds by address is all
//! `mem::swap` needs to move it. The handles are visible only inside
//! `event/`. The `extern "C"` callbacks libuv is handed keep their ABI;
//! they unwrap the pointer and hand a handle to a safe function.
//!
//! Both denies are on this module and so reach every file below it, which is
//! why this file was the last of the batch to take them.

#![deny(unsafe_op_in_unsafe_fn)]

pub mod channel;
pub mod libuv_proc;
pub mod r#loop;
pub mod objects;
pub mod proc;
pub mod rstream;
pub mod socket;
pub mod stream;
pub mod wstream;
