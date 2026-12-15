//! The editor's side of the event loop's streams and processes.
//!
//! The loop itself, its queues, timers and signal watchers are the
//! `eventloop` crate (`nvim-eventloop`); the streams, sockets and children
//! registered with it are the `streams` crate (`nvim-streams`), re-exported
//! here under the paths the tree has always used. What is defined here is
//! the editor's: a channel's transport ([`channel`]), the loop's debug
//! dump (`loop`), and the editor as the streams' [`host`].
//!
//! Both denies are on this module and so reach every file below it.

#![deny(unsafe_op_in_unsafe_fn)]

pub mod channel;
pub mod host;
pub mod r#loop;

pub use streams::{libuv_proc, objects, proc, rstream, socket, stream, wstream};
