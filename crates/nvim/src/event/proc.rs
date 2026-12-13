//! Child processes: spawning them, waiting on them, stopping them, and
//! tearing the whole set down at exit.
//!
//! A [`Proc`] is the part of a child that does not depend on how it was
//! started. The two concrete kinds embed it as their first field —
//! `LibuvProc` (a `uv_process_t`) and `PtyProc` (a `forkpty` child) — so a
//! `*mut Proc` casts to and from either, and the `type_0` field says which.
//! That cast is the reason `Proc`, `LibuvProc` and `PtyProc` are all
//! `repr(C)`: `Channel` embeds all three in a union, by value.
//!
//! # Lifetime
//!
//! A spawned child is refcounted: one reference per open standard stream,
//! plus one for the child itself. libuv drops them by calling back — a
//! stream's close callback and the child's exit callback both land in
//! [`decref`] — and the last drop unlinks the child from [`CHILDREN`]
//! and queues the caller's exit callback. Nothing here frees a `Proc`; the
//! owner (a `Channel`, or a stack frame in `os/system.rs`) does that.
//!
//! # Aliasing
//!
//! libuv and the stream layer both hold the address of a `Proc` (or of a
//! field inside it) in a `data` pointer for as long as the child lives, so a
//! `Proc` must not move once spawned, and the callbacks reached from
//! [`proc_close_handles`] may re-enter this module while a caller further up
//! the stack still holds a `*mut Proc` to the same child.
//!
//! That is what [`Child`] is for: a child is always reached through a raw
//! pointer that outlives any borrow of it, so the pointer is wrapped once —
//! paying the `unsafe` at construction — and every field access below is
//! ordinary Rust. `rstream`'s [`Reader`] is the same wrapper for one of the
//! child's two output streams.

#![deny(unsafe_op_in_unsafe_fn)]
// Unsafe perimeter: the `event/` row in docs/perimeter.md.
#![allow(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::event::libuv_proc::LibuvProc;
use crate::event::libuv_proc::{libuv_proc_close, libuv_proc_spawn};
use crate::event::objects::{Command, Proc, ProcType, Stream};
use crate::event::rstream::{Reader, deliver_eof, rstream_may_close};
use crate::event::stream::{stream_init, stream_may_close};
use crate::global_cell::{GlobalCell, RawStatic};
use crate::input::state::GOT_INT;
use crate::log::{LOGLVL_DBG, LOGLVL_INF, logmsg};
use crate::message_fmt::msg_cstr_opt;
use crate::os::proc::os_proc_tree_kill;
use crate::os::pty_proc_unix::PtyProc;
use crate::os::pty_proc_unix::{pty_proc_close_master, pty_proc_flush_master, pty_proc_spawn};
use crate::os::time::os_hrtime;
use crate::startup::{EXITING, UI_CLIENT_CHANNEL_ID, os_exit, preserve_exit};
use crate::types::Refcount;
use core::ffi::{c_int, c_void};
use core::mem::MaybeUninit;
use core::ops::Deref;
use eventloop::Event;
use eventloop::queue::{self as event_queue, QueueId};
use eventloop::{RawEvent, process_events, process_events_until};
use uv::{
    uv_close, uv_pipe_init, uv_recv_buffer_size, uv_signal_init, uv_signal_start, uv_signal_stop,
    uv_timer_init, uv_timer_start, uv_timer_stop, uv_unref, uv_update_time,
};
use uv::{uv_signal_t, uv_timer_t};

/// A child started through libuv's process API.
pub const PROC_TYPE_UV: ProcType = 0;
/// A child started through `forkpty`.
pub const PROC_TYPE_PTY: ProcType = 1;

/// How long a stopped child has to exit cleanly before it is killed. A pty
/// child is sent SIGTERM at this point (SIGHUP having already failed) and
/// gets another interval before SIGKILL.
const KILL_TIMEOUT_MS: u64 = 2000;

/// Set for the whole of [`proc_teardown`]. Relaxes the "a child is closed
/// exactly once" assertion, because a detached or pty child can die while
/// being torn down and be closed a second time from its exit callback.
static PROC_IS_TEARING_DOWN: GlobalCell<bool> = GlobalCell::new(false);

/// Non-zero while [`proc_close_handles`] is draining a child's output.
/// Exiting in the middle of that deadlocks, so [`exit_with`] reschedules
/// itself instead.
static EXIT_NEED_DELAY: GlobalCell<c_int> = GlobalCell::new(0);

/// Every spawned child that has not been unlinked yet, in spawn order.
///
/// Borrowed for one step at a time: closing a child's handles re-enters the
/// list, so it is walked by index and never held across a call out.
static CHILDREN: GlobalCell<Vec<*mut Proc>> = GlobalCell::new(Vec::new());

/// Job control's own handles on the editor's loop, which libuv holds by
/// address from [`job_control_init`] to [`job_control_close`].
struct JobHandles {
    /// `SIGCHLD`, which reaps the children libuv did not spawn itself.
    children_watcher: uv_signal_t,
    /// The one timer that kills every child that outstayed [`proc_stop`].
    kill_timer: uv_timer_t,
    /// Retries an exit that had to wait for [`proc_close_handles`].
    exit_delay_timer: uv_timer_t,
}

static JOB_HANDLES: RawStatic<JobHandles> = RawStatic::new(
    // SAFETY: libuv's handles are plain C data -- pointers, integers and
    // `Option`s of function pointers -- for all of which all-zero is a
    // value, and the one their `init` starts from.
    unsafe { MaybeUninit::zeroed().assume_init() },
);

fn job_handles() -> *mut JobHandles {
    JOB_HANDLES.ptr()
}

fn children_watcher() -> *mut uv_signal_t {
    // SAFETY: a field of the static, by place.
    unsafe { &raw mut (*job_handles()).children_watcher }
}

fn kill_timer() -> *mut uv_timer_t {
    // SAFETY: a field of the static, by place.
    unsafe { &raw mut (*job_handles()).kill_timer }
}

fn exit_delay_timer() -> *mut uv_timer_t {
    // SAFETY: a field of the static, by place.
    unsafe { &raw mut (*job_handles()).exit_delay_timer }
}

/// Register job control's handles with the editor's loop. Once, at startup,
/// after the loop is up.
pub(crate) fn job_control_init() {
    // SAFETY: the static's own handles, not registered before, on the
    // editor's loop.
    unsafe {
        uv_signal_init(eventloop::uv_loop(), children_watcher());
        uv_timer_init(eventloop::uv_loop(), kill_timer());
        uv_timer_init(eventloop::uv_loop(), exit_delay_timer());
    }
}

/// Close job control's handles, on the way out: the loop cannot close while
/// they are open.
pub(crate) fn job_control_close() {
    // SAFETY: the static's own handles, each still open.
    unsafe {
        uv_close(children_watcher().cast(), None);
        uv_close(kill_timer().cast(), None);
        uv_close(exit_delay_timer().cast(), None);
    }
}

/// Arm the `SIGCHLD` watcher with `on_child`: what reaps the children libuv
/// did not spawn itself (the pty ones). Starting it again replaces the
/// callback.
pub(crate) fn start_children_watcher(on_child: unsafe extern "C" fn(*mut uv_signal_t, c_int)) {
    // SAFETY: the static's own watcher, registered by `job_control_init`.
    unsafe { uv_signal_start(children_watcher(), Some(on_child), libc::SIGCHLD) };
}

/// The `i`th live child, or `None` once the list runs out: how a caller
/// walks a list that changes under it.
pub(crate) fn nth_child_ptr(i: usize) -> Option<*mut Proc> {
    CHILDREN.with(|children| children.get(i).copied())
}

// ---------------------------------------------------------------------------
// Handles
// ---------------------------------------------------------------------------

/// A child this module is working with, plus the promise that the pointer
/// behind it stays live for as long as the handle does. See the module's
/// aliasing note.
#[derive(Copy, Clone, Debug)]
struct Child(*mut Proc);

impl Child {
    /// # Safety
    /// `proc` is non-null and points at a live `Proc` for the whole life of
    /// the handle and of everything derived from it.
    unsafe fn new(proc: *mut Proc) -> Self {
        debug_assert!(!proc.is_null());
        Child(proc)
    }

    /// The pointer back, for the C-shaped callees that still want one.
    fn as_ptr(self) -> *mut Proc {
        self.0
    }

    /// The same child as a `LibuvProc`. `Proc` is its first field.
    fn as_libuv(self) -> *mut LibuvProc {
        self.0.cast()
    }

    /// The same child as a `PtyProc`, for a pty child. `Proc` is its first
    /// field.
    ///
    /// # Safety
    /// The child is a pty child, live for `'a`, and nothing else borrows
    /// its `PtyProc` meanwhile (the borrow is the caller's one call into
    /// the pty layer, which reads and writes its plain fields only).
    unsafe fn pty<'a>(self) -> &'a mut PtyProc {
        debug_assert!(self.is_pty());
        // SAFETY: the caller's promise; a pty child is a `PtyProc`.
        unsafe { &mut *self.0.cast::<PtyProc>() }
    }

    /// Drop the parts of the child's command only the spawn reads.
    fn spawn_done(self) {
        // SAFETY: a field of the live child, by place; the spawn that read
        // the command has returned, and nothing else borrows it.
        if let Some(command) = unsafe { (*self.0).command.as_deref_mut() } {
            command.spawned();
        }
    }

    /// Was the child started by `forkpty` rather than by libuv?
    fn is_pty(self) -> bool {
        self.type_0 == PROC_TYPE_PTY
    }

    /// The child's standard input.
    fn stdin(self) -> *mut Stream {
        // SAFETY: a field of the live child.
        unsafe { &raw mut (*self.0).in_0 }
    }

    /// The child's three standard streams, in descriptor order.
    fn stdio(self) -> [*mut Stream; 3] {
        // SAFETY: the two output streams embed a `Stream` as their first
        // field, and both are fields of the live child.
        let outputs = unsafe { [&raw mut (*self.0).out.s, &raw mut (*self.0).err.s] };
        [self.stdin(), outputs[0], outputs[1]]
    }

    /// The child's standard output.
    fn stdout(self) -> Reader {
        // SAFETY: a field of the live child, so it inherits this handle's
        // promise.
        unsafe { Reader::new(&raw mut (*self.0).out) }
    }

    /// The child's standard error.
    fn stderr(self) -> Reader {
        // SAFETY: as above.
        unsafe { Reader::new(&raw mut (*self.0).err) }
    }
}

impl Deref for Child {
    type Target = Proc;

    fn deref(&self) -> &Proc {
        // SAFETY: the promise made at construction.
        unsafe { &*self.0 }
    }
}

crate::event::stream::field_writers!(Child {
    fn set_status => status: c_int;
    fn set_exit_signal => exit_signal: u8;
    fn set_stopped_time => stopped_time: u64;
    fn set_internal_exit_cb => internal_exit_cb: crate::event::objects::internal_proc_cb;
    fn set_internal_close_cb => internal_close_cb: crate::event::objects::internal_proc_cb;
    fn set_closed => closed: bool;
});

/// A signal number as `exit_signal` records it.
///
/// Every signal the editor sends a child is one of the four named below, so
/// the narrowing the C wrote as `(uint8_t)` cannot lose anything.
fn as_exit_signal(signal: c_int) -> u8 {
    u8::try_from(signal).expect("the editor only ever sends a small signal number")
}

// ---------------------------------------------------------------------------
// Starting, waiting, stopping
// ---------------------------------------------------------------------------

/// A fresh, unspawned child of the given kind.
///
/// Every field of `Proc` is a pointer, an integer, a `bool`, an
/// `Option<fn>` or an `Option<Box>`, for all of which all-zeroes is the
/// "unset" value the field-by-field initialiser upstream spelled out; only
/// the three fields below differ from it.
pub fn proc_init(kind: ProcType, data: *mut c_void) -> Proc {
    // SAFETY: see above — `Proc` is inhabited by the all-zero bit pattern.
    let mut proc: Proc = unsafe { core::mem::zeroed() };
    proc.type_0 = kind;
    proc.data = data;
    proc.status = -1;
    proc.out.s.fd = 1; // STDOUT_FILENO
    proc.err.s.fd = 2; // STDERR_FILENO
    proc
}

/// Whether a child has exited, or has been asked to and is being waited out.
pub fn proc_is_stopped(proc: &Proc) -> bool {
    proc.status >= 0 || proc.stopped_time != 0
}

/// Start `proc`, optionally with each of the three standard streams piped.
///
/// Returns zero, or a negative error code — in which case `proc` has already
/// been closed and freed and its status set to -1.
///
/// # Safety
/// `proc` is a live, unspawned child built by [`proc_init`] on a live loop.
pub unsafe fn proc_spawn(proc: *mut Proc, has_in: bool, has_out: bool, has_err: bool) -> c_int {
    // SAFETY: the caller's promise.
    let child = unsafe { Child::new(proc) };

    // Forwarding stderr contradicts processing it internally.
    debug_assert!(!(has_err && child.fwd_err));

    let stdio = child.stdio();
    let wanted = [has_in, has_out, has_err];

    // A stream the caller did not ask for starts out closed; the rest get a
    // pipe handle now, which the spawn hooks below fill with a descriptor.
    for (stream, wanted) in stdio.into_iter().zip(wanted) {
        if wanted {
            // SAFETY: a field of the live child, on the child's own loop.
            unsafe { uv_pipe_init(eventloop::uv_loop(), &raw mut (*stream).uv.pipe, 0) };
        } else {
            // SAFETY: a field of the live child.
            unsafe { (*stream).closed = true };
        }
    }

    let status = if child.is_pty() {
        // SAFETY: a pty child, live, and borrowed for this one call.
        pty_proc_spawn(unsafe { child.pty() })
    } else {
        // SAFETY: a libuv child is a `LibuvProc`, and is not yet spawned.
        unsafe { libuv_proc_spawn(child.as_libuv()) }
    };

    if status != 0 {
        for (stream, wanted) in stdio.into_iter().zip(wanted) {
            if wanted {
                // SAFETY: the handle this function initialised above.
                unsafe { uv_close((&raw mut (*stream).uv.pipe).cast(), None) };
            }
        }
        if child.type_0 == PROC_TYPE_UV {
            // The process handle was never started, so it is dropped
            // directly rather than through `proc_close`, which would run the
            // close callbacks of a child that does not exist.
            // SAFETY: the handle `libuv_proc_spawn` initialised.
            unsafe { uv_close((&raw mut (*child.as_libuv()).uv).cast(), None) };
        } else {
            proc_close(child);
        }
        child.spawn_done();
        child.set_status(-1);
        return status;
    }

    // One reference per piped stream, plus one for the child itself.
    for (stream, wanted) in stdio.into_iter().zip(wanted) {
        if !wanted {
            continue;
        }
        // SAFETY: a field of the live child, whose pipe the spawn filled in.
        unsafe {
            stream_init(stream, -1, (&raw mut (*stream).uv.pipe).cast());
            (*stream).internal_data = child.as_ptr().cast();
            (*stream).internal_close_cb = Some(on_proc_stream_close);
        }
        child.refcount.retain();
    }
    child.set_internal_exit_cb(Some(on_proc_exit));
    child.set_internal_close_cb(Some(decref));
    child.refcount.retain();

    CHILDREN.with_mut(|children| children.push(child.as_ptr()));

    let pid = child.pid;
    logmsg!(
        LOGLVL_DBG,
        c"proc_spawn",
        127,
        "new: pid={} exepath=[{}]",
        pid,
        msg_cstr_opt(child.command.as_deref().map(Command::program))
    );
    child.spawn_done();
    0
}

/// Stop every child and wait for the loop to be free of them.
///
/// Detached and pty children are not killed — their handles are closed and
/// they are left to run — but everything else is asked to terminate. The
/// editor's own loop, once, on the way out.
pub(crate) fn proc_teardown() {
    PROC_IS_TEARING_DOWN.set(true);
    // Re-read the list each pass: closing a child's handles can run its exit
    // callback inline, which unlinks it from this very list.
    let mut i = 0;
    while let Some(child) = nth_child(i) {
        if child.detach || child.is_pty() {
            let arg = child.as_ptr().cast();
            // SAFETY: the loop's own queue, and the child the handler wants.
            unsafe { create_event(Some(event_queue::MAIN), proc_close_handles, arg) };
        } else {
            // SAFETY: a live child.
            unsafe { proc_stop(child.as_ptr()) };
        }
        i += 1;
    }

    let drained = || CHILDREN.with(Vec::is_empty) && event_queue::is_empty(event_queue::MAIN);
    process_events_until(Some(event_queue::MAIN), -1, drained);
    // SAFETY: the static's own watcher, open until `job_control_close`.
    unsafe { uv_signal_stop(children_watcher()) };
}

/// Close all three of a child's standard streams.
///
/// # Safety
/// `proc` is a live child.
pub unsafe fn proc_close_streams(proc: *mut Proc) {
    // SAFETY: the caller's promise.
    let child = unsafe { Child::new(proc) };
    // SAFETY: the child's own streams, which live as long as it does.
    unsafe { stream_may_close(child.stdin()) };
    // SAFETY: as above.
    unsafe { rstream_may_close(child.stdout().as_ptr()) };
    // SAFETY: as above.
    unsafe { rstream_may_close(child.stderr().as_ptr()) };
}

/// Wait for `proc` to finish, for at most `ms` milliseconds.
///
/// `ms` of 0 polls once and returns; -1 waits indefinitely. `events`, if
/// given, is drained instead of the child's own queue.
///
/// Returns the child's exit status, -1 if the wait timed out with the child
/// still running, or -2 if the user interrupted it.
///
/// # Safety
/// `proc` is a live child.
pub unsafe fn proc_wait(proc: *mut Proc, ms: c_int, events: Option<QueueId>) -> c_int {
    // SAFETY: the caller's promise.
    let child = unsafe { Child::new(proc) };

    if child.refcount == Refcount::zero() {
        // Read the status before draining: an event may free the child.
        let status = child.status;
        process_events(child.events, 0);
        return status;
    }

    let events = events.or(child.events);

    // Hold a reference of our own so the exit callback cannot free the child
    // before its status has been read.
    child.refcount.retain();
    let interrupted_or_last = move || GOT_INT.get() || child.refcount == Refcount::one();
    process_events_until(events, i64::from(ms), interrupted_or_last);

    // A user hitting CTRL-C is assumed not to like the current job.
    if GOT_INT.get() {
        GOT_INT.set(false);
        // SAFETY: a live child.
        unsafe { proc_stop(child.as_ptr()) };
        if ms == -1 {
            // Returning is only safe once every handle is closed too.
            let last = move || child.refcount == Refcount::one();
            process_events_until(events, -1, last);
        } else {
            process_events(events, 0);
        }
        // A child sent SIGINT may handle it: keep its own status.
        if !child.interrupt {
            child.set_status(-2);
        }
    }

    if child.refcount == Refcount::one() {
        // SAFETY: a live child holding the reference taken above.
        unsafe { decref(child.as_ptr()) };
        if let Some(events) = child.events {
            // `decref` queued the exit event; run it now.
            event_queue::process(events);
        }
    } else {
        child.refcount.release();
    }
    child.status
}

/// Ask `proc` to terminate, and arm the timer that kills it if it does not.
///
/// # Safety
/// `proc` is a live child.
pub unsafe fn proc_stop(proc: *mut Proc) {
    // SAFETY: the caller's promise.
    let child = unsafe { Child::new(proc) };
    if proc_is_stopped(&child) {
        return;
    }
    child.set_stopped_time(os_hrtime());

    if child.is_pty() {
        // Closing every stream is what sends SIGHUP to a pty child.
        child.set_exit_signal(as_exit_signal(libc::SIGHUP));
        // SAFETY: a live child.
        unsafe { proc_close_streams(child.as_ptr()) };
        // SAFETY: a pty child, live, and borrowed for this one call.
        pty_proc_close_master(unsafe { child.pty() });
    } else {
        let signal = if child.interrupt {
            libc::SIGINT
        } else {
            libc::SIGTERM
        };
        child.set_exit_signal(as_exit_signal(signal));
        os_proc_tree_kill(child.pid, signal);
    }

    arm_kill_timer();
}

/// Self-exit, because the primary RPC channel was closed.
pub fn exit_on_closed_chan(status: c_int) {
    logmsg!(
        LOGLVL_DBG,
        c"exit_on_closed_chan",
        440,
        "self-exit triggered by closed RPC channel..."
    );
    event_queue::put(event_queue::FAST, exit_event(status));
}

// ---------------------------------------------------------------------------
// The list of live children
// ---------------------------------------------------------------------------

/// The `i`th child on the list, or `None` once the list runs out.
///
/// The borrow is momentary on purpose: the list is re-entered while a child
/// is being closed, so a caller walks it by index rather than by iterator.
fn nth_child(i: usize) -> Option<Child> {
    let proc = nth_child_ptr(i)?;
    // SAFETY: everything on the list is a live child, until it unlinks itself.
    Some(unsafe { Child::new(proc) })
}

/// Remove `proc` from `children`, preserving the order of the rest.
fn remove_child(children: &mut Vec<*mut Proc>, proc: *mut Proc) {
    let i = children
        .iter()
        .position(|&child| child == proc)
        .expect("a child that is being closed is on the child list");
    children.remove(i);
}

// ---------------------------------------------------------------------------
// Event-loop plumbing
// ---------------------------------------------------------------------------

/// Queue `handler` on `queue`, or run it immediately if there is no queue.
///
/// Upstream's `CREATE_EVENT`. A child without an event queue is one that is
/// driven synchronously, so the handler simply runs on the spot.
///
/// # Safety
/// `queue`, if non-null, is a live queue, and `arg` is what `handler` expects
/// to find in the first slot of its argv.
unsafe fn create_event(
    queue: Option<QueueId>,
    handler: unsafe extern "C" fn(*mut *mut c_void),
    arg: *mut c_void,
) {
    // SAFETY: the caller's promise about `arg`.
    let event = unsafe { RawEvent::event(handler, arg) };
    match queue {
        None => event.run(),
        Some(queue) => event_queue::put(queue, event),
    }
}

/// (Re)arm the kill timer, which fires [`children_kill_cb`] once
/// `KILL_TIMEOUT_MS` has passed. There is one timer, not one per child.
fn arm_kill_timer() {
    // libuv counts the timeout from the loop's cached time, taken when the
    // loop last woke; after blocking code (a script that ran a while before
    // `jobstop()`) the timer would SIGKILL before the grace period is over.
    // Refresh it first, as the timer watchers do.
    // SAFETY: the main loop, live from startup until exit, and the static's
    // own timer, registered by `job_control_init`.
    unsafe {
        uv_update_time(eventloop::uv_loop());
        uv_timer_start(kill_timer(), Some(children_kill_cb), KILL_TIMEOUT_MS, 0);
    }
}

// ---------------------------------------------------------------------------
// Callbacks
// ---------------------------------------------------------------------------

/// The kill timer: SIGKILL anything that did not exit after [`proc_stop`].
///
/// A pty child (SIGHUP having already been sent by closing its streams) and
/// an `interrupt` child (sent SIGINT, which it may handle) get SIGTERM first
/// and the timer is restarted; `stopped_time` is set to `u64::MAX` to record
/// that.
///
/// # Safety
/// libuv's timer callback, on the kill timer.
unsafe extern "C" fn children_kill_cb(_handle: *mut uv_timer_t) {
    let mut i = 0;
    while let Some(child) = nth_child(i) {
        i += 1;
        let exited = child.status >= 0;
        if exited || child.stopped_time == 0 {
            continue;
        }
        let term_sent = child.stopped_time == u64::MAX;
        if (!child.is_pty() && !child.interrupt) || term_sent {
            child.set_exit_signal(as_exit_signal(libc::SIGKILL));
            os_proc_tree_kill(child.pid, libc::SIGKILL);
        } else {
            child.set_exit_signal(as_exit_signal(libc::SIGTERM));
            os_proc_tree_kill(child.pid, libc::SIGTERM);
            child.set_stopped_time(u64::MAX);
            arm_kill_timer();
        }
    }
}

/// The last thing that happens to a child: hand it to its owner's callback,
/// which is responsible for freeing it.
///
/// # Safety
/// Queued by [`decref`]: `argv[0]` is a live child that has been unlinked.
unsafe extern "C" fn proc_close_event(argv: *mut *mut c_void) {
    // SAFETY: the caller's promise about the argv.
    let child = unsafe { Child::new((*argv).cast()) };
    if let Some(notify) = child.cb {
        // SAFETY: the owner's callback, given the child it was registered for.
        unsafe { notify(child.as_ptr(), child.status, child.data) };
    }
}

/// Drop one reference to `proc`; unlink and report it when the last one goes.
///
/// # Safety
/// `proc` is a live child holding at least one reference.
unsafe fn decref(proc: *mut Proc) {
    // SAFETY: the caller's promise.
    let child = unsafe { Child::new(proc) };
    if child.refcount.release() != 0 {
        return;
    }
    CHILDREN.with_mut(|children| remove_child(children, child.as_ptr()));
    // SAFETY: the child's own queue; `proc_close_event` wants the child.
    unsafe { create_event(child.events, proc_close_event, child.as_ptr().cast()) };
}

/// Close the child's own handle (the process or the pty master).
fn proc_close(child: Child) {
    if PROC_IS_TEARING_DOWN.get() && child.closed && (child.detach || child.is_pty()) {
        // A detached or pty child that dies while being torn down gets here
        // twice: once from the teardown, once from its own exit callback.
        return;
    }
    debug_assert!(!child.closed);
    child.set_closed(true);

    if child.detach && child.type_0 == PROC_TYPE_UV {
        // Let the loop exit without waiting for a child we no longer own.
        // SAFETY: a libuv child's process handle lives as long as it does.
        unsafe { uv_unref((&raw mut (*child.as_libuv()).uv).cast()) };
    }

    if child.is_pty() {
        // Dropping the master is the pty child's close; tell the owner.
        // SAFETY: a pty child, live, and borrowed for this one call.
        pty_proc_close_master(unsafe { child.pty() });
        if let Some(notify) = child.internal_close_cb {
            // SAFETY: the child's own close callback.
            unsafe { notify(child.as_ptr()) };
        }
    } else {
        // SAFETY: a libuv child is a `LibuvProc`.
        unsafe { libuv_proc_close(child.as_libuv()) };
    }
}

/// Read whatever a dead child left in one of its output streams.
///
/// The read is bounded so that a child which keeps its output open — or a
/// grandchild that inherited it — cannot block teardown forever. The bound is
/// the system receive buffer size on top of what has already been read, which
/// is the most a terminated process can still have queued.
fn flush_stream(child: Child, stream: Reader) {
    if stream.s.closed {
        return;
    }

    let mut max_bytes = usize::MAX;
    // A pty master is exempt until teardown: on Linux it can hold far more
    // than one system buffer's worth. #3030
    if !child.is_pty() || PROC_IS_TEARING_DOWN.get() {
        // Upstream reuses `ARENA_BLOCK_SIZE` for this; it is a read-ahead
        // bound, not an allocation size, and libuv only fails to answer for
        // a handle that has no socket underneath it.
        const FALLBACK_READ_AHEAD: usize = 4096;
        let mut system_buffer_size: c_int = 0;
        let size = &raw mut system_buffer_size;
        // SAFETY: the stream's own libuv handle.
        let err = unsafe { uv_recv_buffer_size(stream.conn().uv_handle(), size) };
        let read_ahead = match err {
            // libuv reports a byte count, never a negative one.
            0 => usize::try_from(system_buffer_size).unwrap_or(FALLBACK_READ_AHEAD),
            _ => FALLBACK_READ_AHEAD,
        };
        max_bytes = stream.num_bytes + read_ahead;
    }

    // Not immutable: the events processed in the body reach the stream's own
    // callbacks, which are what advance `num_bytes` and can close it. An
    // interrupt stops the drain: a detached child of an exited pty process
    // can keep writing forever.
    #[allow(clippy::while_immutable_condition)]
    while !stream.s.closed && stream.num_bytes < max_bytes && !GOT_INT.get() {
        let num_bytes = stream.num_bytes;

        if child.is_pty() && !stream.did_eof {
            // SAFETY: a pty child, live, and borrowed for this one call.
            pty_proc_flush_master(unsafe { child.pty() });
        }
        eventloop::poll(0);

        if num_bytes != stream.num_bytes {
            continue;
        }
        // Nothing arrived, so the stream is empty. A child that keeps it open
        // would otherwise deny the reader its end-of-file.
        if !stream.did_eof {
            deliver_eof(stream);
        }
        break;
    }
}

/// Drain and close everything belonging to a child that has exited.
///
/// # Safety
/// Queued by [`on_proc_exit`] or [`proc_teardown`]: `argv[0]` is a live child.
unsafe extern "C" fn proc_close_handles(argv: *mut *mut c_void) {
    // SAFETY: the caller's promise about the argv.
    let child = unsafe { Child::new((*argv).cast()) };

    EXIT_NEED_DELAY.with_mut(|pending| *pending += 1);
    flush_stream(child, child.stdout());
    flush_stream(child, child.stderr());
    // SAFETY: a live child.
    unsafe { proc_close_streams(child.as_ptr()) };
    proc_close(child);
    EXIT_NEED_DELAY.with_mut(|pending| *pending -= 1);
}

/// The exit status an exit that had to wait for [`proc_close_handles`]
/// replays once [`exit_delay_cb`] fires.
static DELAYED_EXIT_STATUS: GlobalCell<c_int> = GlobalCell::new(0);

/// Retry an exit that had to wait for [`proc_close_handles`] to finish.
///
/// # Safety
/// libuv's timer callback, on the exit-delay timer.
unsafe extern "C" fn exit_delay_cb(handle: *mut uv_timer_t) {
    // SAFETY: the main loop's own timer, which libuv handed back.
    unsafe { uv_timer_stop(handle) };
    event_queue::put(event_queue::FAST, exit_event(DELAYED_EXIT_STATUS.get()));
}

/// The event that exits the editor with `status`, once the fast queue
/// reaches it.
fn exit_event(status: c_int) -> Event {
    Event::Ids(exit_with, u64::from(status.cast_unsigned()), 0)
}

/// Exit the editor with `status` (a C int, widened by [`exit_event`]), or
/// wait for [`proc_close_handles`] to let go first.
fn exit_with(status: u64, _: u64) {
    let status = u32::try_from(status)
        .expect("`exit_event` widens a C int")
        .cast_signed();
    if EXIT_NEED_DELAY.get() != 0 {
        DELAYED_EXIT_STATUS.set(status);
        // SAFETY: the static's own timer, registered by `job_control_init`.
        unsafe { uv_timer_start(exit_delay_timer(), Some(exit_delay_cb), 0, 0) };
        return;
    }

    if !EXITING.get() {
        if UI_CLIENT_CHANNEL_ID.get() != 0 {
            os_exit(status);
        } else {
            // The only other caller is `rpc_close`, which passes 0.
            debug_assert!(status == 0);
            preserve_exit(None);
        }
    }
}

/// libuv told us the child exited.
///
/// There may still be output to read, but we are inside the libuv loop and
/// cannot poll for more from here — so the draining is queued as an event.
///
/// # Safety
/// `proc` is the live child whose exit callback fired.
unsafe fn on_proc_exit(proc: *mut Proc) {
    // SAFETY: the caller's promise.
    let child = unsafe { Child::new(proc) };
    // The stray "lu" is upstream's: the C source concatenated PRIu64 onto a
    // format that had already consumed the argument with %d.
    let (pid, status) = (child.pid, child.status);
    logmsg!(
        LOGLVL_INF,
        c"on_proc_exit",
        447,
        "child exited: pid={} status={}lu",
        pid,
        status
    );

    let queue = child.events.unwrap_or(event_queue::MAIN);
    // SAFETY: the child's queue, and `proc_close_handles` wants the child.
    unsafe { create_event(Some(queue), proc_close_handles, child.as_ptr().cast()) };
}

/// One of the child's streams finished closing.
///
/// # Safety
/// `data` is the `*mut Proc` [`proc_spawn`] stored in the stream.
unsafe fn on_proc_stream_close(_stream: *mut Stream, data: *mut c_void) {
    // SAFETY: the caller's promise.
    unsafe { decref(data.cast()) };
}

#[cfg(test)]
mod tests {
    use super::{Proc, as_exit_signal, remove_child};
    use core::ptr;

    /// Distinct, never-dereferenced `*mut Proc` stand-ins. `remove_child`
    /// only ever compares them.
    fn token(n: usize) -> *mut Proc {
        ptr::without_provenance_mut(n * size_of::<usize>() + size_of::<usize>())
    }

    #[test]
    fn removing_a_child_keeps_the_others_in_order() {
        let mut children: Vec<*mut Proc> = (0..4).map(token).collect();
        remove_child(&mut children, token(1));
        assert_eq!(children, vec![token(0), token(2), token(3)]);
        remove_child(&mut children, token(3));
        assert_eq!(children, vec![token(0), token(2)]);
        remove_child(&mut children, token(0));
        assert_eq!(children, vec![token(2)]);
        remove_child(&mut children, token(2));
        assert!(children.is_empty());
    }

    #[test]
    #[should_panic(expected = "on the child list")]
    fn removing_a_child_that_is_not_there_is_a_bug() {
        let mut children: Vec<*mut Proc> = vec![token(0)];
        remove_child(&mut children, token(1));
    }

    #[test]
    fn a_signal_number_fits_in_the_exit_signal_byte() {
        assert_eq!(as_exit_signal(libc::SIGHUP), 1);
        assert_eq!(as_exit_signal(libc::SIGINT), 2);
        assert_eq!(as_exit_signal(libc::SIGKILL), 9);
        assert_eq!(as_exit_signal(libc::SIGTERM), 15);
        assert_eq!(as_exit_signal(0), 0);
    }
}
