//! The editor's event loop: a libuv loop plus the multi-level event queue.
//!
//! The loop drains two queues of [`crate::event_queue`]'s: [`event_queue::MAIN`],
//! the deferred queue the editor drains from its main state machine, and
//! [`event_queue::FAST`], its child, drained as soon as `uv_run` returns. Other
//! threads post jobs to an inbox behind a mutex, which the async handle
//! moves onto the fast queue.
//!
//! There is one loop, a static: libuv keeps its address in every handle
//! registered with it, so it never moves, and its few words are read and
//! written by place. Nothing holds a borrow across `uv_run`, which re-enters
//! this module.

#![deny(unsafe_op_in_unsafe_fn)]
// Unsafe perimeter: the `event/` row in docs/perimeter.md.
#![allow(unsafe_code)]

use core::ffi::c_void;
use core::mem::MaybeUninit;
use core::ptr;
use uv::UV_EBUSY;
use uv::{UV_RUN_DEFAULT, UV_RUN_NOWAIT, UV_RUN_ONCE};

use crate::event::objects::Event;
use crate::event_queue::{self, QueueId};
use crate::global_cell::RawStatic;
use crate::log::{LOGLVL_ERR, log_file_path, logmsg, with_log_lock};
use crate::os::cshim::stderr;
use crate::os::time::os_hrtime;
use ::libc::{abort, fclose, fopen};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicPtr, Ordering};
use uv::{
    uv_async_init, uv_async_send, uv_close, uv_is_closing, uv_loop_close, uv_loop_init,
    uv_print_all_handles, uv_run, uv_stop, uv_timer_init, uv_timer_start, uv_timer_stop, uv_walk,
};
use uv::{uv_async_t, uv_handle_t, uv_loop_t, uv_timer_t};

/// The editor's loop: libuv's, and the two handles of its own.
///
/// libuv keeps the address of the loop in every handle registered with it,
/// and the addresses of the two handles here, so none of this ever moves: it
/// is a static, and its fields are read and written by place.
struct Loop {
    uv: uv_loop_t,
    /// The handle other threads wake the loop with.
    wakeup: uv_async_t,
    /// The timer that bounds one [`poll_main_loop`].
    poll_timer: uv_timer_t,
    /// The main thread is inside `uv_run`.
    running: bool,
    /// The loop is being taken down: nothing new may be scheduled onto it.
    closing: bool,
    /// Whether the last [`poll_main_loop`] ran out its whole timeout; written
    /// by `timer_cb` from inside `uv_run`.
    timeout_expired: bool,
}

/// All-zero until [`main_loop_init`], which fills in every part before
/// anything reads it.
static MAIN_LOOP: RawStatic<Loop> = RawStatic::new(
    // SAFETY: libuv's objects are plain C data -- pointers, integers and
    // `Option`s of function pointers -- and so are the three words beside
    // them; all-zero is a value of each.
    unsafe { MaybeUninit::zeroed().assume_init() },
);

/// The loop, for a place read or write of one of its parts.
fn main_loop() -> *mut Loop {
    MAIN_LOOP.ptr()
}

/// The libuv loop every handle `event/` registers belongs to. It is a
/// static, so it lives for the process and never moves.
pub(crate) fn main_uv_loop() -> *mut uv_loop_t {
    // SAFETY: a field of the static, by place.
    unsafe { &raw mut (*main_loop()).uv }
}

fn wakeup_handle() -> *mut uv_async_t {
    // SAFETY: a field of the static, by place.
    unsafe { &raw mut (*main_loop()).wakeup }
}

fn poll_timer() -> *mut uv_timer_t {
    // SAFETY: a field of the static, by place.
    unsafe { &raw mut (*main_loop()).poll_timer }
}

/// Whether the main thread is inside `uv_run`.
fn is_running() -> bool {
    // SAFETY: a word only the main thread reads and writes, by value.
    unsafe { (*main_loop()).running }
}

fn set_running(running: bool) {
    // SAFETY: as [`is_running`], by place.
    unsafe { (*main_loop()).running = running };
}

fn set_timeout_expired(expired: bool) {
    // SAFETY: as [`is_running`], by place.
    unsafe { (*main_loop()).timeout_expired = expired };
}

// ---------------------------------------------------------------------------
// Lifetime
// ---------------------------------------------------------------------------

/// Bring the loop up: the libuv loop, the two queues, and the handles that
/// wake it and bound a poll. Once, at startup, before anything else uses
/// it.
pub(crate) fn main_loop_init() {
    set_running(false);
    // SAFETY: the static's own loop and handles, not initialised before.
    unsafe {
        (*main_loop()).closing = false;
        uv_loop_init(main_uv_loop());
    }
    event_queue::create_loop_queues(wake_main_loop);
    // SAFETY: as above; each handle is registered with that loop.
    unsafe {
        uv_async_init(main_uv_loop(), wakeup_handle(), Some(async_cb));
        uv_timer_init(main_uv_loop(), poll_timer());
    }
    // Other threads wake the loop through this handle from now on.
    WAKEUP.store(wakeup_handle(), Ordering::Release);
}

/// Run the next event on the editor's main queue, if it holds one, and
/// answer whether the queue is empty afterwards: one step of the main
/// loop's `K_EVENT` drain, which checks for input between steps.
pub(crate) fn run_next_main_event() -> bool {
    if let Some(event) = event_queue::take(event_queue::MAIN) {
        event.run();
    }
    event_queue::is_empty(event_queue::MAIN)
}

/// How many jobs other threads have posted to the editor's loop and it has
/// not moved onto its fast queue yet.
pub(crate) fn main_loop_size() -> usize {
    inbox().len()
}

/// Drop everything posted to the editor's loop but not yet processed: the
/// other threads' jobs and the fast queue.
pub(crate) fn main_loop_purge() {
    inbox().clear();
    event_queue::purge(event_queue::FAST);
}

/// Whether [`main_loop_init`] has run: the loop's queues exist.
pub(crate) fn main_loop_is_up() -> bool {
    !WAKEUP.load(Ordering::Acquire).is_null()
}

/// Whether the editor's loop is running a callback of its own right now —
/// code reached from there must not re-enter it.
pub(crate) fn main_loop_is_recursing() -> bool {
    is_running()
}

/// Whether the editor's loop is being taken down: nothing new may be
/// scheduled onto it.
pub(crate) fn main_loop_is_closing() -> bool {
    // SAFETY: a word only the main thread reads and writes, by value.
    unsafe { (*main_loop()).closing }
}

/// Run what is already queued on the editor's loop, then poll it once
/// without waiting -- the drain before the loop is taken down.
pub(crate) fn main_loop_drain() {
    event_queue::process(event_queue::MAIN);
    poll_main_loop(0);
}

/// Close the loop's own handles and release its queues. `wait` gives libuv
/// up to two seconds to finish; returns false if it did not.
///
/// Once, on the way out: nothing may use the loop afterwards, and whoever
/// else registered a handle with it has closed that first.
pub(crate) fn main_loop_close(wait: bool) -> bool {
    // SAFETY: a word only the main thread reads and writes, by place.
    unsafe { (*main_loop()).closing = true };
    WAKEUP.store(ptr::null_mut(), Ordering::Release);
    // SAFETY: the loop's own handles, each still open.
    unsafe {
        uv_close(poll_timer().cast(), None);
        uv_close(wakeup_handle().cast(), None);
    }

    let rv = drain_until_closed(wait);

    inbox().clear();
    event_queue::free_loop_queues();
    rv
}

/// Run libuv until it lets go of the loop, stopping and walking its handles
/// if a first pass does not. Returns false if it was still busy after two
/// seconds; `wait` false gives it a single pass.
fn drain_until_closed(wait: bool) -> bool {
    let uv_loop = main_uv_loop();
    let start = if wait { os_hrtime() } else { 0 };
    let mut didstop = false;
    loop {
        let mode = if didstop {
            UV_RUN_DEFAULT
        } else {
            UV_RUN_NOWAIT
        };
        // SAFETY: the loop is live until `uv_loop_close` accepts it, and this
        // is the pass that lets its handles finish closing.
        let busy = unsafe {
            uv_run(uv_loop, mode);
            uv_loop_close(uv_loop) == UV_EBUSY
        };
        if !busy || !wait {
            return true;
        }
        if os_hrtime().wrapping_sub(start).wrapping_div(1_000_000_000) >= 2 {
            logmsg!(LOGLVL_ERR, c"loop_close", 172, "uv_loop_close() hang?");
            // SAFETY: the loop is still readable, and `log_uv_handles` takes
            // the log's lock around the write.
            unsafe { log_uv_handles(uv_loop) };
            return false;
        }
        if !didstop {
            // SAFETY: as above; `loop_walk_cb` closes what it is handed.
            unsafe {
                uv_stop(uv_loop);
                uv_walk(uv_loop, Some(loop_walk_cb), ptr::null_mut());
            }
            didstop = true;
        }
    }
}

/// Close every handle libuv still knows about, so `uv_loop_close` can succeed.
///
/// # Safety
/// libuv's walk callback: `handle` is one of the loop's own.
unsafe extern "C" fn loop_walk_cb(handle: *mut uv_handle_t, _arg: *mut c_void) {
    // SAFETY: libuv hands back a handle of the loop being walked.
    unsafe {
        if uv_is_closing(handle) == 0 {
            uv_close(handle, None);
        }
    }
}

// ---------------------------------------------------------------------------
// Polling
// ---------------------------------------------------------------------------

/// Run libuv once (for up to `ms` milliseconds; negative waits for an
/// event, zero does not wait), then drain the fast queue. Returns true if
/// `ms` elapsed before anything else woke the loop.
///
/// Recursion is a bug rather than a supported mode: nvim aborts on it.
pub(crate) fn poll_main_loop(ms: i64) -> bool {
    if is_running() {
        // SAFETY: `abort` does not return.
        unsafe { abort() };
    }
    set_running(true);

    set_timeout_expired(false);
    let mut mode = UV_RUN_ONCE;
    if ms > 0 {
        // SAFETY: the loop's own timer; `ms` is positive, so the cast is
        // exact.
        unsafe {
            uv_timer_start(
                poll_timer(),
                Some(timer_cb),
                ms.cast_unsigned(),
                ms.cast_unsigned(),
            );
        }
    } else if ms == 0 {
        mode = UV_RUN_NOWAIT;
    }
    // SAFETY: the editor's loop, up from startup to exit; whatever its ready
    // handles reach is theirs to keep alive until their close callbacks.
    unsafe { uv_run(main_uv_loop(), mode) };
    if ms > 0 {
        // SAFETY: the timer started above.
        unsafe { uv_timer_stop(poll_timer()) };
    }
    set_running(false);

    // Read before the queue is drained: a handler may poll again.
    // SAFETY: a word only the main thread reads and writes, by value.
    let expired = unsafe { (*main_loop()).timeout_expired };
    event_queue::process(event_queue::FAST);
    expired
}

/// One pass of upstream's `LOOP_PROCESS_EVENTS`: drain `queue` if it has
/// anything, otherwise let the loop poll for `timeout` milliseconds.
pub(crate) fn process_events(queue: Option<QueueId>, timeout: i64) {
    match queue {
        Some(queue) if !event_queue::is_empty(queue) => event_queue::process(queue),
        _ => {
            poll_main_loop(timeout);
        }
    }
}

/// Upstream's `LOOP_PROCESS_EVENTS_UNTIL`: run passes until `done` holds or
/// the millisecond budget runs out.
///
/// `done` is re-evaluated between passes and may observe state that the pass
/// itself changed, which is the whole point — a child's refcount reaching one,
/// or input arriving, is what ends most of these waits.
///
/// So what `done` reads must be something the compiler knows can change
/// under it: a `Cell` (or a cell, or a handle that dereferences anew).
/// A plain local captured by the closure is a shared borrow, which promises
/// the value does not change for the borrow's life; a callback writing it
/// through an address handed to libuv breaks that promise, and a release
/// build reads the local once and waits for ever (`nvim --listen` did).
pub(crate) fn process_events_until(
    queue: Option<QueueId>,
    ms: i64,
    mut done: impl FnMut() -> bool,
) {
    let mut budget = Budget::new(ms, os_hrtime);
    while !done() {
        process_events(queue, budget.remaining());
        if !budget.charge(os_hrtime) {
            break;
        }
    }
}

/// What a wait on the editor's own loop drains between polls.
#[derive(Debug)]
pub(crate) enum Drain {
    /// The main queue: everything the editor has deferred.
    Events,
    /// Only the fast queue, which the poll itself drains.
    FastOnly,
    /// Nothing but what the poll itself runs.
    Nothing,
    /// A queue of the caller's own, such as a channel's, which it keeps
    /// alive for the wait. The id is generation-checked, so a queue freed
    /// under the wait anyway fails that check rather than reading freed
    /// memory.
    Queue(QueueId),
}

/// [`process_events_until`] on the editor's own loop: the safe spelling for
/// a frame that waits on its own condition, `done`, which may read anything
/// the events it lets run have changed.
pub(crate) fn wait_on_main_loop(drain: Drain, ms: i64, done: impl FnMut() -> bool) {
    process_events_until(drain.queue(), ms, done);
}

impl Drain {
    /// The queue this drains, which lives at least as long as `self`.
    pub(crate) fn queue(&self) -> Option<QueueId> {
        match self {
            Drain::Events => Some(event_queue::MAIN),
            Drain::FastOnly => Some(event_queue::FAST),
            Drain::Nothing => None,
            Drain::Queue(queue) => Some(*queue),
        }
    }
}

/// The millisecond budget of a wait loop.
///
/// A budget of zero means "one pass, then stop"; a negative one is unlimited.
/// The clock is only read when the budget is finite, which is why `now` is
/// taken as a closure rather than a value.
#[derive(Debug)]
pub struct Budget {
    remaining: i64,
    /// The reading `remaining` was last charged against.
    before: u64,
}

impl Budget {
    pub fn new(ms: i64, now: impl FnOnce() -> u64) -> Self {
        Budget {
            remaining: ms,
            before: if ms > 0 { now() } else { 0 },
        }
    }

    pub fn remaining(&self) -> i64 {
        self.remaining
    }

    /// Charge the time elapsed since the last call. Returns false once the
    /// budget is spent and the loop should stop.
    pub fn charge(&mut self, now: impl FnOnce() -> u64) -> bool {
        if self.remaining == 0 {
            return false;
        }
        if self.remaining < 0 {
            return true;
        }
        let now = now();
        self.remaining -= now
            .wrapping_sub(self.before)
            .wrapping_div(1_000_000)
            .cast_signed();
        self.before = now;
        self.remaining > 0
    }
}

/// The poll timer fired, so [`poll_main_loop`] waited out its whole timeout.
///
/// # Safety
/// libuv's timer callback, on the loop's own poll timer.
unsafe extern "C" fn timer_cb(_handle: *mut uv_timer_t) {
    set_timeout_expired(true);
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

/// A C-shaped event: a handler and the one argument word it is run with --
/// upstream's `Event`, which the stream, process, timer and signal watchers
/// here still post with their own address as the argument.
#[derive(Debug)]
pub struct RawEvent {
    handler: unsafe extern "C" fn(*mut *mut c_void),
    arg: *mut c_void,
}

impl RawEvent {
    /// The event that runs `handler` with an argv whose one word is `arg`.
    ///
    /// # Safety
    /// `handler` is safe to call, once, with that argv, whenever the queue
    /// the event is put on reaches it: whatever `arg` names outlives the
    /// event, or is released by the handler.
    pub unsafe fn event(
        handler: unsafe extern "C" fn(*mut *mut c_void),
        arg: *mut c_void,
    ) -> Event {
        Event::Raw(RawEvent { handler, arg })
    }
}

impl Event {
    /// Run the event, once.
    pub fn run(self) {
        match self {
            Event::Raw(raw) => {
                let mut argv = [raw.arg];
                // SAFETY: `RawEvent::event`'s contract; the argv is this
                // frame's own.
                unsafe { (raw.handler)(argv.as_mut_ptr()) };
            }
            Event::Job(job) => job(),
            Event::Ids(handler, a, b) => handler(a, b),
        }
    }
}

/// What another thread posts: work it hands over whole.
type ThreadJob = Box<dyn FnOnce() + Send>;

/// Which of the editor's queues a [`ThreadJob`] is for.
#[derive(Debug)]
enum Lane {
    Fast,
    Deferred,
}

/// The jobs other threads have posted and the loop has not moved onto its
/// fast queue yet. The one piece of the loop other threads touch.
static INBOX: Mutex<VecDeque<(Lane, ThreadJob)>> = Mutex::new(VecDeque::new());

/// The handle another thread wakes the editor's loop with: null before
/// [`main_loop_init`] and after [`main_loop_close`].
static WAKEUP: AtomicPtr<uv_async_t> = AtomicPtr::new(ptr::null_mut());

/// The inbox, locked. A panic while it was held cannot leave it half-made:
/// every critical section is one push, one drain or one clear.
fn inbox() -> std::sync::MutexGuard<'static, VecDeque<(Lane, ThreadJob)>> {
    INBOX
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Post `job` from any thread, and wake the loop to take it.
fn post(lane: Lane, job: ThreadJob) {
    inbox().push_back((lane, job));
    let wakeup = WAKEUP.load(Ordering::Acquire);
    if !wakeup.is_null() {
        // SAFETY: the loop's async handle, open from `main_loop_init` until
        // `main_loop_close` clears the pointer; `uv_async_send` is the one
        // libuv call that may be made from any thread.
        unsafe { uv_async_send(wakeup) };
    }
}

/// Run `job` once, soon, from the editor loop's fast queue: what a thread
/// that is not the main one -- or a callback that must not run the editor
/// inline -- posts.
pub(crate) fn schedule_fast_job(job: ThreadJob) {
    post(Lane::Fast, job);
}

/// Run `job` once, later, from the main loop's deferred queue.
///
/// For a caller that cannot do the work where it is -- an error raised
/// where it cannot be shown, say, or another thread. A job the loop never
/// runs is dropped unrun with the process.
pub(crate) fn schedule_deferred_job(job: ThreadJob) {
    post(Lane::Deferred, job);
}

/// Break out of `uv_run` when an event lands on a child of the main queue
/// while the loop is running, so the caller gets a chance to process it.
pub(crate) fn wake_main_loop() {
    if is_running() {
        // SAFETY: the loop is live and this thread is inside its `uv_run`.
        unsafe { uv_stop(main_uv_loop()) };
    }
}

/// Another thread posted to the inbox: move the lot to the fast queue. A
/// deferred job travels through the fast queue to get to the main one --
/// only the main thread may touch that -- as upstream's did.
///
/// # Safety
/// libuv's async callback, on the handle [`main_loop_init`] registered.
unsafe extern "C" fn async_cb(_handle: *mut uv_async_t) {
    let posted: Vec<_> = inbox().drain(..).collect();
    for (lane, job) in posted {
        let event = match lane {
            Lane::Fast => Event::Job(job),
            Lane::Deferred => Event::Job(Box::new(move || {
                event_queue::put(event_queue::MAIN, Event::Job(job));
            })),
        };
        event_queue::put(event_queue::FAST, event);
    }
}

/// Dump libuv's handle table to the log — the `:checkhealth`-adjacent view
/// of what the event loop is still holding.
///
/// This is the one caller that needs the log as a `FILE *`, because
/// `uv_print_all_handles` takes one; `log.rs` writes bytes and hands out only
/// the path. It sat there for that reason and now sits here, on the side of
/// the boundary that already makes libuv calls.
///
/// # Safety
/// `uv_loop` is a live `uv_loop_t *`.
pub(crate) unsafe fn log_uv_handles(uv_loop: *mut uv_loop_t) {
    with_log_lock(|| {
        let path = log_file_path();
        // SAFETY: a NUL-terminated path held alive by `path`; the handle is
        // closed below and never escapes.
        let opened = path
            .as_ref()
            .map(|path| unsafe { fopen(path.as_ptr(), c"a".as_ptr()) })
            .filter(|file| !file.is_null());
        // SAFETY: `stderr` is open for the life of the process.
        let out = opened.unwrap_or(unsafe { stderr });
        // SAFETY: the caller's loop, and a handle open for writing.
        unsafe { uv_print_all_handles(uv_loop, out) };
        if let Some(file) = opened {
            // SAFETY: the handle this call opened, closed once.
            unsafe { fclose(file) };
        }
    });
}

#[cfg(test)]
mod tests {
    use super::Budget;

    #[test]
    fn an_unlimited_budget_never_expires() {
        let mut budget = Budget::new(-1, || panic!("the clock is not read"));
        assert_eq!(budget.remaining(), -1);
        assert!(budget.charge(|| panic!("the clock is not read")));
        assert!(budget.charge(|| panic!("the clock is not read")));
    }

    #[test]
    fn a_zero_budget_stops_after_one_pass() {
        let mut budget = Budget::new(0, || panic!("the clock is not read"));
        assert_eq!(budget.remaining(), 0);
        assert!(!budget.charge(|| panic!("the clock is not read")));
    }

    #[test]
    fn a_finite_budget_is_charged_in_whole_milliseconds() {
        let mut budget = Budget::new(10, || 1_000_000_000);
        // 2.9ms rounds down to 2.
        assert!(budget.charge(|| 1_002_900_000));
        assert_eq!(budget.remaining(), 8);
        // Charging is against the previous reading, not the start.
        assert!(budget.charge(|| 1_005_900_000));
        assert_eq!(budget.remaining(), 5);
    }

    #[test]
    fn a_finite_budget_stops_when_it_reaches_zero() {
        let mut budget = Budget::new(5, || 0);
        assert!(!budget.charge(|| 5_000_000));
        assert_eq!(budget.remaining(), 0);
    }

    #[test]
    fn an_overspent_budget_stops_rather_than_wrapping() {
        let mut budget = Budget::new(5, || 0);
        assert!(!budget.charge(|| 50_000_000));
        assert_eq!(budget.remaining(), -45);
    }
}
