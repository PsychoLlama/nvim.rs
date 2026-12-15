//! The main thread's event loop: a libuv loop plus the queues it drains.
//!
//! The loop drains two queues of [`queue`]'s: [`queue::MAIN`], the deferred
//! queue its owner drains from its own state machine, and [`queue::FAST`],
//! its child, drained as soon as `uv_run` returns. Other threads post jobs
//! to an inbox behind a mutex, which the async handle moves onto the fast
//! queue. [`timer`] and [`signal`] are the two kinds of watcher whose
//! expiries and deliveries arrive as events.
//!
//! There is one loop per process, a static: libuv keeps its address in every
//! handle registered with it, so it never moves, and its few words are read
//! and written by place. Nothing holds a borrow across `uv_run`, which
//! re-enters this crate. Whoever registers a handle of their own with
//! [`uv_loop`] closes it before [`close`].
//!
//! Everything here but the inbox ([`schedule_fast_job`],
//! [`schedule_deferred_job`]) is the main thread's alone.

#![deny(unsafe_op_in_unsafe_fn)]
// Unsafe perimeter: the `crates/eventloop/src/` row in docs/perimeter.md.
#![allow(unsafe_code)]

use core::ffi::c_void;
use core::mem::MaybeUninit;
use core::ptr;
use uv::UV_EBUSY;
use uv::{UV_RUN_DEFAULT, UV_RUN_NOWAIT, UV_RUN_ONCE};

use crate::queue::QueueId;
use ::libc::abort;
use globalcell::RawStatic;
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use uv::{
    uv_async_init, uv_async_send, uv_close, uv_hrtime, uv_is_closing, uv_loop_close, uv_loop_init,
    uv_run, uv_stop, uv_timer_init, uv_timer_start, uv_timer_stop, uv_walk,
};

pub mod queue;
pub mod signal;
pub mod timer;
use uv::{uv_async_t, uv_handle_t, uv_loop_t, uv_timer_t};

/// Field writers for a handle over an object libuv holds by address.
///
/// Such a handle is a `Copy` wrapper of a raw pointer and is not `DerefMut`:
/// a `&mut` to a registered stream, child or watcher is what `mem::swap`
/// needs to move one out from under libuv, and two copies of a handle would
/// each hand one out. A writer stores one field in place through the wrapped
/// pointer instead, so no `&mut` to the object exists. Reads still go
/// through `Deref`.
///
/// `$handle` is a tuple struct over `*mut T` built by an `unsafe fn new`
/// whose promise is that `T` is live; each line names the writer, its
/// visibility, the field path and its type.
#[macro_export]
macro_rules! field_writers {
    ($handle:ty { $($vis:vis fn $name:ident => $($field:ident).+ : $ty:ty;)* }) => {
        impl $handle {
            $(
                #[doc = concat!("Store `", stringify!($($field).+), "` in place.")]
                $vis fn $name(self, value: $ty) {
                    // SAFETY: the promise made at construction: the object
                    // is live. A place write through the wrapped pointer
                    // makes no reference to it.
                    unsafe { (*self.0).$($field).+ = value }
                }
            )*
        }
    };
}

/// The loop: libuv's, and the two handles of its own.
///
/// libuv keeps the address of the loop in every handle registered with it,
/// and the addresses of the two handles here, so none of this ever moves: it
/// is a static, and its fields are read and written by place.
struct Loop {
    uv: uv_loop_t,
    /// The handle other threads wake the loop with.
    wakeup: uv_async_t,
    /// The timer that bounds one [`poll`].
    poll_timer: uv_timer_t,
    /// The main thread is inside `uv_run`.
    running: bool,
    /// The loop is being taken down: nothing new may be scheduled onto it.
    closing: bool,
    /// Whether the last [`poll`] ran out its whole timeout; written
    /// by `timer_cb` from inside `uv_run`.
    timeout_expired: bool,
}

/// All-zero until [`init`], which fills in every part before
/// anything reads it.
static MAIN_LOOP: RawStatic<Loop> = RawStatic::new(
    // SAFETY: libuv's objects are plain C data -- pointers, integers and
    // `Option`s of function pointers -- and so are the three words beside
    // them; all-zero is a value of each.
    unsafe { MaybeUninit::zeroed().assume_init() },
);

/// [`init`] has run: libuv's loop is one it may be handed. Never cleared; a
/// closed loop is still libuv's to refuse.
static INITIALISED: AtomicBool = AtomicBool::new(false);

/// When [`poll`] last returned from libuv ([`now`]'s clock): what
/// `line_breakcheck()` measures "time without polling" from. Not libuv's
/// cached loop time, which `timer_start()` and friends update without
/// polling. Main-thread only; `Relaxed` is a plain load and store.
static POLL_TIME: AtomicU64 = AtomicU64::new(0);

/// When the loop last polled (nanoseconds, [`uv_hrtime`]'s clock).
#[inline]
pub fn poll_time() -> u64 {
    POLL_TIME.load(Ordering::Relaxed)
}

/// The loop, for a place read or write of one of its parts.
fn main_loop() -> *mut Loop {
    MAIN_LOOP.ptr()
}

/// The libuv loop, for a caller that registers a handle of its own with it.
/// It is a static, so it lives for the process and never moves; it is
/// libuv's to use from [`init`] until [`close`].
pub fn uv_loop() -> *mut uv_loop_t {
    // SAFETY: a field of the static, by place.
    unsafe { &raw mut (*main_loop()).uv }
}

/// [`uv_loop`], for a caller in this crate about to hand it to libuv.
///
/// # Panics
/// Before [`init`]: the loop is all-zero until then, which libuv would
/// follow as a null list.
fn live_uv_loop() -> *mut uv_loop_t {
    assert!(
        INITIALISED.load(Ordering::Relaxed),
        "the event loop is used after `init`"
    );
    uv_loop()
}

fn wakeup_handle() -> *mut uv_async_t {
    // SAFETY: a field of the static, by place.
    unsafe { &raw mut (*main_loop()).wakeup }
}

fn poll_timer() -> *mut uv_timer_t {
    // SAFETY: a field of the static, by place.
    unsafe { &raw mut (*main_loop()).poll_timer }
}

/// Whether the main thread is inside `uv_run` (upstream's
/// `main_loop.recursive`): an api-fast request or a libuv callback is
/// running, and polling again would abort.
pub fn is_running() -> bool {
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
pub fn init() {
    set_running(false);
    // SAFETY: the static's own loop and handles, not initialised before.
    unsafe {
        (*main_loop()).closing = false;
        uv_loop_init(uv_loop());
    }
    INITIALISED.store(true, Ordering::Relaxed);
    POLL_TIME.store(now(), Ordering::Relaxed);
    queue::create_loop_queues(wake);
    // SAFETY: as above; each handle is registered with that loop.
    unsafe {
        uv_async_init(uv_loop(), wakeup_handle(), Some(async_cb));
        uv_timer_init(uv_loop(), poll_timer());
    }
    // Other threads wake the loop through this handle from now on.
    WAKEUP.store(wakeup_handle(), Ordering::Release);
}

/// Run the next event on the main queue, if it holds one, and
/// answer whether the queue is empty afterwards: one step of the main
/// loop's `K_EVENT` drain, which checks for input between steps.
pub fn run_next_main_event() -> bool {
    if let Some(event) = queue::take(queue::MAIN) {
        event.run();
    }
    queue::is_empty(queue::MAIN)
}

/// How many jobs other threads have posted to the loop and it has
/// not moved onto its fast queue yet.
pub fn inbox_len() -> usize {
    inbox().len()
}

/// Drop everything posted to the loop but not yet processed: the
/// other threads' jobs and the fast queue.
pub fn purge() {
    inbox().clear();
    queue::purge(queue::FAST);
}

/// Whether [`init`] has run: the loop's queues exist.
pub fn is_up() -> bool {
    !WAKEUP.load(Ordering::Acquire).is_null()
}

/// Whether the loop is running a callback of its own right now —
/// code reached from there must not re-enter it.
pub fn is_recursing() -> bool {
    is_running()
}

/// Whether the loop is being taken down: nothing new may be
/// scheduled onto it.
pub fn is_closing() -> bool {
    // SAFETY: a word only the main thread reads and writes, by value.
    unsafe { (*main_loop()).closing }
}

/// Run what is already queued on the loop, then poll it once
/// without waiting -- the drain before the loop is taken down.
pub fn drain() {
    queue::process(queue::MAIN);
    poll(0);
}

/// Close the loop's own handles and release its queues. `wait` gives libuv
/// up to two seconds to finish; returns false if it did not, with the loop
/// still readable ([`uv_loop`]) for a caller that wants to say what holds
/// it.
///
/// Once, on the way out: nothing may use the loop afterwards, and whoever
/// else registered a handle with it has closed that first.
pub fn close(wait: bool) -> bool {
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
    queue::free_loop_queues();
    rv
}

/// Run libuv until it lets go of the loop, stopping and walking its handles
/// if a first pass does not. Returns false if it was still busy after two
/// seconds; `wait` false gives it a single pass.
fn drain_until_closed(wait: bool) -> bool {
    let uv_loop = uv_loop();
    let start = if wait { now() } else { 0 };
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
        if now().wrapping_sub(start).wrapping_div(1_000_000_000) >= 2 {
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
/// A non-blocking poll nested in `uv_run` (an api-fast request, a libuv
/// callback) is a no-op: the outer `uv_run` polls once the callback returns.
/// Any other recursion is a bug rather than a supported mode -- a wait
/// cannot make progress from in there -- and the process aborts on it.
pub fn poll(ms: i64) -> bool {
    if is_running() && ms == 0 {
        return false;
    }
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
    // SAFETY: the loop, initialised; whatever its ready handles reach is
    // theirs to keep alive until their close callbacks.
    unsafe { uv_run(live_uv_loop(), mode) };
    if ms > 0 {
        // SAFETY: the timer started above.
        unsafe { uv_timer_stop(poll_timer()) };
    }
    set_running(false);
    // Before the fast queue, else its breakchecks would count the wait as
    // time without polling.
    POLL_TIME.store(now(), Ordering::Relaxed);

    // Read before the queue is drained: a handler may poll again.
    // SAFETY: a word only the main thread reads and writes, by value.
    let expired = unsafe { (*main_loop()).timeout_expired };
    queue::process(queue::FAST);
    expired
}

/// The monotonic clock, in nanoseconds.
fn now() -> u64 {
    uv_hrtime()
}

/// One pass of upstream's `LOOP_PROCESS_EVENTS`: drain `queue` if it has
/// anything, otherwise let the loop poll for `timeout` milliseconds.
pub fn process_events(queue: Option<QueueId>, timeout: i64) {
    match queue {
        Some(queue) if !queue::is_empty(queue) => queue::process(queue),
        _ => {
            poll(timeout);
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
///
/// `done` is checked once more after the last pass, which may have run past
/// the timeout: an event in it may be what made `done` true.
pub fn process_events_until(queue: Option<QueueId>, ms: i64, mut done: impl FnMut() -> bool) {
    let mut budget = Budget::new(ms, now);
    let mut expired = false;
    while !done() && !expired {
        process_events(queue, budget.remaining());
        expired = !budget.charge(now);
    }
}

/// What a wait on the loop drains between polls.
#[derive(Debug)]
pub enum Drain {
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

/// [`process_events_until`] on the loop: the safe spelling for
/// a frame that waits on its own condition, `done`, which may read anything
/// the events it lets run have changed.
pub fn wait(drain: Drain, ms: i64, done: impl FnMut() -> bool) {
    process_events_until(drain.queue(), ms, done);
}

impl Drain {
    /// The queue this drains, which lives at least as long as `self`.
    pub fn queue(&self) -> Option<QueueId> {
        match self {
            Drain::Events => Some(queue::MAIN),
            Drain::FastOnly => Some(queue::FAST),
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
    timeout: i64,
    remaining: i64,
    /// The reading the wait started at: `remaining` is always measured from
    /// it, so passes shorter than a millisecond still add up.
    start: u64,
}

impl Budget {
    pub fn new(ms: i64, now: impl FnOnce() -> u64) -> Self {
        Budget {
            timeout: ms,
            remaining: ms,
            start: if ms > 0 { now() } else { 0 },
        }
    }

    pub fn remaining(&self) -> i64 {
        self.remaining
    }

    /// Charge the time elapsed since the start. Returns false once the
    /// budget is spent and the loop should stop.
    pub fn charge(&mut self, now: impl FnOnce() -> u64) -> bool {
        if self.remaining == 0 {
            return false;
        }
        if self.remaining < 0 {
            return true;
        }
        let elapsed = now().wrapping_sub(self.start).wrapping_div(1_000_000);
        self.remaining = self.timeout - elapsed.cast_signed();
        self.remaining > 0
    }
}

/// The poll timer fired, so [`poll`] waited out its whole timeout.
///
/// # Safety
/// libuv's timer callback, on the loop's own poll timer.
unsafe extern "C" fn timer_cb(_handle: *mut uv_timer_t) {
    set_timeout_expired(true);
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

/// One queued event, run once when its queue reaches it.
///
/// Not `Clone`: an event owns what it runs with, so it is run -- and
/// therefore delivered -- exactly once.
pub enum Event {
    /// A C-shaped handler and the argument word it is run with. Building
    /// one is the unsafe step ([`RawEvent::event`]); running one is not.
    Raw(RawEvent),
    /// Work that owns what it needs.
    Job(Box<dyn FnOnce()>),
    /// `handler(a, b)`: work whose state is two ids, which finds its record
    /// again by them.
    Ids(fn(u64, u64), u64, u64),
}
// By hand: a job is a closure, which has no `Debug`.
impl core::fmt::Debug for Event {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Raw(raw) => f.debug_tuple("Raw").field(raw).finish(),
            Self::Job(_) => f
                .debug_tuple("Job")
                .field(&format_args!("<closure>"))
                .finish(),
            Self::Ids(handler, a, b) => f
                .debug_tuple("Ids")
                .field(handler)
                .field(a)
                .field(b)
                .finish(),
        }
    }
}

/// A C-shaped event: a handler and the one argument word it is run with --
/// upstream's `Event`, which a watcher posts with its own address as the
/// argument.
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

/// The handle another thread wakes the loop with: null before
/// [`init`] and after [`close`].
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
        // SAFETY: the loop's async handle, open from `init` until
        // `close` clears the pointer; `uv_async_send` is the one
        // libuv call that may be made from any thread.
        unsafe { uv_async_send(wakeup) };
    }
}

/// Run `job` once, soon, from the loop's fast queue: what a thread
/// that is not the main one -- or a callback that must not run the editor
/// inline -- posts.
pub fn schedule_fast_job(job: ThreadJob) {
    post(Lane::Fast, job);
}

/// Run `job` once, later, from the main loop's deferred queue.
///
/// For a caller that cannot do the work where it is -- an error raised
/// where it cannot be shown, say, or another thread. A job the loop never
/// runs is dropped unrun with the process.
pub fn schedule_deferred_job(job: ThreadJob) {
    post(Lane::Deferred, job);
}

/// Break out of `uv_run` when an event lands on a child of the main queue
/// while the loop is running, so the caller gets a chance to process it.
pub fn wake() {
    if is_running() {
        // SAFETY: the loop is live and this thread is inside its `uv_run`.
        unsafe { uv_stop(uv_loop()) };
    }
}

/// Another thread posted to the inbox: move the lot to the fast queue. A
/// deferred job travels through the fast queue to get to the main one --
/// only the main thread may touch that -- as upstream's did.
///
/// # Safety
/// libuv's async callback, on the handle [`init`] registered.
unsafe extern "C" fn async_cb(_handle: *mut uv_async_t) {
    let posted: Vec<_> = inbox().drain(..).collect();
    for (lane, job) in posted {
        let event = match lane {
            Lane::Fast => Event::Job(job),
            Lane::Deferred => Event::Job(Box::new(move || {
                queue::put(queue::MAIN, Event::Job(job));
            })),
        };
        queue::put(queue::FAST, event);
    }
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
        // Charging is against the start, not the previous reading.
        assert!(budget.charge(|| 1_005_900_000));
        assert_eq!(budget.remaining(), 5);
    }

    #[test]
    fn passes_shorter_than_a_millisecond_add_up() {
        let mut budget = Budget::new(2, || 0);
        assert!(budget.charge(|| 600_000));
        assert!(budget.charge(|| 1_200_000));
        assert_eq!(budget.remaining(), 1);
        assert!(!budget.charge(|| 2_400_000));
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

// ---------------------------------------------------------------------------
// An error code's text.

/// libuv's text for the error code `error` -- upstream's `os_strerror`.
pub fn strerror(error: core::ffi::c_int) -> &'static core::ffi::CStr {
    // SAFETY: `uv_strerror` answers a static NUL-terminated string for any
    // code, a code it does not know included.
    unsafe { core::ffi::CStr::from_ptr(uv::uv_strerror(error)) }
}

/// libuv's name for the error code `error` (`"ENOENT"`), as `uv_err_name`
/// spells it.
pub fn err_name(error: core::ffi::c_int) -> &'static core::ffi::CStr {
    // SAFETY: `uv_err_name` answers a static NUL-terminated string for any
    // code; one it does not know it names from a leaked allocation that is
    // never freed.
    unsafe { core::ffi::CStr::from_ptr(uv::uv_err_name(error)) }
}
