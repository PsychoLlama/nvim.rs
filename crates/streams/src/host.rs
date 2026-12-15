//! What the streams and children ask of the program they run in.
//!
//! A child is waited on until the user interrupts; a stream that still has
//! bytes queued says so unless the program is on its way out; the last
//! child's exit can be what ends the program. None of that state is this
//! crate's, so the program [`install`]s a [`Host`] before it opens its
//! first stream.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int};
use std::sync::OnceLock;

/// The program the streams and children run in.
#[derive(Debug)]
pub struct Host {
    /// Whether the user has interrupted (CTRL-C) since the flag was last
    /// cleared: a wait on a child ends early on it.
    pub interrupted: fn() -> bool,
    /// Clear the interrupt, which the wait has now acted on.
    pub clear_interrupt: fn(),
    /// Whether the program is exiting, and closing every stream as it goes.
    pub exiting: fn() -> bool,
    /// End the program with `status`: its link to the outside (a UI
    /// client's server, an embedder's channel) is gone and every child's
    /// handles are closed.
    pub exit: fn(status: c_int),
    /// Whether a spawned child inherits the program's stdin on descriptor
    /// 3, as a UI client's server does.
    pub forward_stdin: fn() -> bool,
    /// Signal `pid` and everything below it.
    pub kill_tree: fn(pid: c_int, signal: c_int),
    /// An empty block of [`ARENA_BLOCK_SIZE`](crate::ARENA_BLOCK_SIZE) capacity to
    /// read into, from the program's pool.
    pub take_block: fn() -> Vec<u8>,
    /// Give a block back to the pool.
    pub recycle_block: fn(Vec<u8>),
    /// A message in the user's language.
    pub translate: fn(&'static CStr) -> &'static CStr,
}

static HOST: OnceLock<&'static Host> = OnceLock::new();

/// Make `host` the program every stream and child runs in. The first call
/// decides; a later one changes nothing.
pub fn install(host: &'static Host) {
    HOST.get_or_init(|| host);
}

/// The host.
///
/// # Panics
/// Before [`install`]: a program installs its host before its first stream.
pub(crate) fn host() -> &'static Host {
    HOST.get()
        .expect("the streams' host is installed before the first stream is opened")
}
