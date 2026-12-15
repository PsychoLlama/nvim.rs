#![forbid(unsafe_code)]
// libuv's callback signatures, and the loop objects `event/` hands the
// library by address.
#![allow(non_camel_case_types)]

//! The streams and processes `event/` registers with libuv by address.

use crate::argv::CStrVec;
use core::ffi::CStr;
use libc::size_t;
use std::ffi::CString;
use uv::{uv_file, uv_idle_t, uv_pipe_t, uv_stream_t, uv_tcp_t};

pub type Proc = proc;
pub type ProcType = ::core::ffi::c_uint;
pub type RStream = rstream;
pub type Stream = stream;
/// How many hold a child: the caller that spawned it, each of its open
/// streams, and whoever is waiting on it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Refcount(core::cell::Cell<u32>);

impl Refcount {
    /// Nobody holds it.
    pub const fn zero() -> Self {
        Self(core::cell::Cell::new(0))
    }

    /// Exactly one holder.
    pub const fn one() -> Self {
        Self(core::cell::Cell::new(1))
    }

    /// One more holder.
    pub fn retain(&self) {
        self.0.set(self.0.get() + 1);
    }

    /// One fewer holder; answers how many are left.
    /// A release without its retain wraps, as upstream's counter does,
    /// and so never reads as the last.
    pub fn release(&self) -> u32 {
        let left = self.0.get().wrapping_sub(1);
        self.0.set(left);
        left
    }
}

pub type internal_proc_cb = Option<unsafe fn(*mut Proc) -> ()>;
#[repr(C)]
#[derive(Debug)]
pub struct proc {
    pub type_0: ProcType,
    pub data: *mut ::core::ffi::c_void,
    pub pid: ::core::ffi::c_int,
    pub status: ::core::ffi::c_int,
    pub refcount: Refcount,
    pub exit_signal: u8,
    pub stopped_time: u64,
    /// What the child runs. Boxed so that an all-zero `Proc` (`proc_init`)
    /// is one without.
    pub command: Option<Box<Command>>,
    pub in_0: Stream,
    pub out: RStream,
    pub err: RStream,
    pub cb: proc_exit_cb,
    pub state_cb: proc_state_cb,
    pub internal_exit_cb: internal_proc_cb,
    pub internal_close_cb: internal_proc_cb,
    pub closed: bool,
    pub detach: bool,
    pub overlapped: bool,
    pub fwd_err: bool,
    /// Send CTRL-C to the process tree as SIGINT (`:!`, `system()`), and
    /// never SIGKILL it on a timer: the child may handle the signal.
    pub interrupt: bool,
    pub stdio_noinherit: bool,
    pub events: Option<eventloop::queue::QueueId>,
}
/// What a child runs: its command line, and where and with which
/// environment it starts.
#[derive(Debug)]
pub struct Command {
    pub argv: CStrVec,
    /// The program, when the caller resolved it; `argv[0]` otherwise.
    pub exepath: Option<CString>,
    /// The directory it starts in; the editor's own otherwise.
    pub cwd: Option<CString>,
    /// Its whole environment; the editor's own otherwise.
    pub env: Option<CStrVec>,
}

impl Command {
    /// A command line run as it is, in the editor's directory and
    /// environment.
    pub fn new(argv: Vec<CString>) -> Self {
        Self {
            argv: CStrVec::new(argv),
            exepath: None,
            cwd: None,
            env: None,
        }
    }

    /// The program to start: `exepath`, or else `argv[0]`.
    pub fn program(&self) -> &CStr {
        self.exepath
            .as_deref()
            .or_else(|| self.argv.first())
            .unwrap_or(c"")
    }

    /// Drop what only the spawn reads: everything but the command line.
    pub fn spawned(&mut self) {
        self.exepath = None;
        self.cwd = None;
        self.env = None;
    }
}

pub type proc_exit_cb =
    Option<unsafe fn(*mut Proc, ::core::ffi::c_int, *mut ::core::ffi::c_void) -> ()>;
pub type proc_state_cb = Option<unsafe fn(*mut Proc, bool, *mut ::core::ffi::c_void) -> ()>;
/// A stream's reading half.
///
/// Not `Copy` and not `Unpin` (its [`stream`] is neither): libuv keeps the
/// address of the handle inside, so a registered one must not move or be
/// duplicated.
#[repr(C)]
#[derive(Debug)]
pub struct rstream {
    pub s: Stream,
    pub did_eof: bool,
    pub want_read: bool,
    pub pending_read: bool,
    pub paused_full: bool,
    pub buf: crate::rstream::ReadBuffer,
    pub read_cb: stream_read_cb,
    pub num_bytes: size_t,
}
/// A stream: a libuv pipe, TTY, TCP or idle handle, and what reads and
/// writes it.
///
/// Not `Copy`, and not `Unpin`: libuv keeps the address of `uv` from the
/// moment the stream is opened until its close callback, so a registered
/// stream must not move or be duplicated. The transports that hold one are
/// reached through `Pin` everywhere outside `event/`.
#[repr(C)]
#[derive(Debug)]
pub struct stream {
    pub closed: bool,
    pub uv: stream_uv,
    pub uvstream: *mut uv_stream_t,
    pub fd: uv_file,
    pub fpos: i64,
    pub cb_data: *mut ::core::ffi::c_void,
    pub before_close_cb: stream_close_cb,
    pub close_cb: stream_close_cb,
    pub internal_close_cb: stream_close_cb,
    pub close_cb_data: *mut ::core::ffi::c_void,
    pub internal_data: *mut ::core::ffi::c_void,
    pub pending_reqs: size_t,
    pub write_cb: stream_write_cb,
    pub curmem: size_t,
    pub maxmem: size_t,
    pub _pinned: ::core::marker::PhantomPinned,
}
pub type stream_close_cb = Option<unsafe fn(*mut Stream, *mut ::core::ffi::c_void) -> ()>;
/// A read stream's consumer: handed what arrived, it answers how many of
/// those bytes it took.
pub type stream_read_cb = Option<fn(&crate::rstream::Arrived<'_>) -> usize>;
#[derive(Copy, Clone)]
#[repr(C)]
pub union stream_uv {
    pub pipe: uv_pipe_t,
    pub tcp: uv_tcp_t,
    pub idle: uv_idle_t,
}
pub type stream_write_cb =
    Option<unsafe fn(*mut Stream, *mut ::core::ffi::c_void, ::core::ffi::c_int) -> ()>;
impl core::fmt::Debug for stream_uv {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("stream_uv").finish_non_exhaustive()
    }
}
