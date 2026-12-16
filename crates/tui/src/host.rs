//! The program the client runs in.

#![forbid(unsafe_code)]

use apivalue::{ApiDict, ApiString, Array, Integer, Object};
use cells::HlAttrs;
use core::ffi::{CStr, c_int};
use std::ffi::CString;
use std::sync::OnceLock;

/// What the client asks of the program it runs in, and what the program
/// tells it once, as it starts.
#[derive(Debug)]
pub struct Host {
    /// Whether the process was started with a terminal for its stdin. With
    /// anything else there, the server is handed it to read.
    pub stdin_is_tty: bool,
    /// Whether it was for its stdout.
    pub stdout_is_tty: bool,
    /// `'ttimeout'` until the server sends its own.
    pub ttimeout: bool,
    /// `'ttimeoutlen'` until the server sends its own.
    pub ttimeoutlen: Integer,
    /// Whether a test suite is driving the program, and reads its log.
    pub testing: bool,

    /// Call API function `method` on the server at the other end of
    /// `channel`, without waiting for an answer.
    pub notify: fn(channel: u64, method: &'static CStr, args: Array),
    /// Open a channel to the server listening at an address, or say why it
    /// could not be.
    pub connect: fn(address: &CStr) -> Result<u64, &'static CStr>,
    /// Start a server, from a program and its arguments, and open a channel
    /// to it.
    pub start_server: fn(program: &CStr, argv: &[CString]) -> Option<u64>,
    /// Whether the program is on its way out.
    pub exiting: fn() -> bool,
    /// End the program with `status`.
    pub exit: fn(status: c_int) -> !,

    /// The program's version, as `nvim_set_client_info` takes it.
    pub version: fn() -> ApiDict,
    /// The attributes a highlight's dictionary describes, in its RGB half or
    /// its cterm one, and the link it names. The attributes' own `url` is
    /// the client's to fill in.
    pub highlight: fn(dict: ApiDict, rgb: bool) -> (HlAttrs, Option<ApiString>),
    /// The terminal capabilities the user overrides in `$NVIM_TERMDEFS`.
    /// Asked only when it is set.
    pub termdefs: fn() -> Option<Object>,
    /// `text` the way it is shown, with what is not printable escaped.
    pub printable: fn(text: &[u8]) -> Vec<u8>,
    /// A step of the startup is done, for `--startuptime`.
    pub startup_step: fn(step: &'static CStr),
    /// The whole startup is.
    pub startup_done: fn(),
}

static HOST: OnceLock<Host> = OnceLock::new();

/// Make `host` the program this client runs in.
///
/// # Panics
/// When there is one: a process is one client.
pub(crate) fn install(host: Host) {
    HOST.set(host).expect("a client is run once");
}

/// The program this client runs in.
///
/// # Panics
/// Before [`client::run`](crate::client::run), which installs it.
pub(crate) fn host() -> &'static Host {
    HOST.get().expect("the client is running")
}
