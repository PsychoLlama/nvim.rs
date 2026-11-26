//! The editor's event queues.
//!
//! The queues themselves are the `multiqueue` crate's (`nvim-multiqueue`):
//! parents and children, where an event put on a child is seen from its
//! parent too. This module is the editor's one table of them, [`QUEUES`],
//! and what the editor adds: the [`Event`] they hold and how one is run,
//! the loop's two queues, and the owners and job helpers the rest of the
//! tree queues work through.
//!
//! The table is borrowed for one step at a time and never across a call
//! out: a handler, a parent's `on_put` or an event's destructor runs with
//! nothing borrowed, because each can reach a queue again.
//!
//! What an [`Event`] *is* belongs to `event/`: running one may call a
//! C-shaped handler, which is `event/loop.rs`'s [`Event::run`]. The editor's
//! loop owns two queues for its whole life, [`MAIN`] (the deferred queue the
//! main state machine drains) and [`FAST`] (its child, drained after every
//! poll), made first by [`create_loop_queues`].

#![forbid(unsafe_code)]

use core::cell::Cell;
use std::rc::Rc;

use crate::event::objects::Event;
use crate::global_cell::GlobalCell;
use multiqueue::Queues;

pub use multiqueue::QueueId;

/// The editor loop's deferred queue.
pub const MAIN: QueueId = QueueId::reserved(0);
/// The editor loop's fast queue, a child of [`MAIN`].
pub const FAST: QueueId = QueueId::reserved(1);

/// Every queue the editor has made. The first two slots are [`MAIN`]'s and
/// [`FAST`]'s.
static QUEUES: GlobalCell<Queues<Event>> = GlobalCell::new(Queues::with_reserved(2));

/// A queue with no parent; `on_put` runs after every put onto one of its
/// children.
pub fn new_parent(on_put: Option<fn()>) -> QueueId {
    QUEUES.with_mut(|queues| queues.new_parent(on_put))
}

/// A child of `parent`. Nesting stops here: a child may not have children.
pub fn new_child(parent: QueueId) -> QueueId {
    QUEUES.with_mut(|queues| queues.new_child(parent))
}

/// Release `id` and unlink whatever it still holds from its parent. Its
/// events are dropped unrun, after the table is released: a job's captures
/// may free a queue of their own.
pub fn free(id: QueueId) {
    let dropped = QUEUES.with_mut(|queues| queues.free(id));
    drop(dropped);
}

/// The editor loop's two queues, [`MAIN`] and [`FAST`]: made once, at
/// startup. `wake` is run after every put onto a child of the main queue.
pub(crate) fn create_loop_queues(wake: fn()) {
    QUEUES.with_mut(|queues| {
        queues.open_reserved(MAIN, None, Some(wake));
        queues.open_reserved(FAST, Some(MAIN), None);
    });
}

/// Release the editor loop's two queues, on the way out.
pub(crate) fn free_loop_queues() {
    for id in [FAST, MAIN] {
        let dropped = QUEUES.with_mut(|queues| queues.close_reserved(id));
        drop(dropped);
    }
}

/// Append `event` to `id`, and to its parent if it has one.
pub fn put(id: QueueId, event: Event) {
    let on_put = QUEUES.with_mut(|queues| queues.put(id, event));
    if let Some(on_put) = on_put {
        on_put();
    }
}

/// The next event on `id`, taken off it (and its parent or child), or
/// `None` when it is empty.
pub fn take(id: QueueId) -> Option<Event> {
    QUEUES.with_mut(|queues| queues.take(id))
}

/// Whether `id` holds no event.
pub fn is_empty(id: QueueId) -> bool {
    QUEUES.with(|queues| queues.is_empty(id))
}

/// How many events `id` holds -- plus, for a parent, one per child.
pub fn size(id: QueueId) -> usize {
    QUEUES.with(|queues| queues.size(id))
}

/// Move every event on `src` to `dest`, in order.
pub fn move_events(dest: QueueId, src: QueueId) {
    while let Some(event) = take(src) {
        put(dest, event);
    }
}

/// Run every queued handler, including any the handlers queue themselves.
pub fn process(id: QueueId) {
    while let Some(event) = take(id) {
        event.run();
    }
}

/// Drop every queued event without running it.
pub fn purge(id: QueueId) {
    while let Some(event) = take(id) {
        drop(event);
    }
}

/// Re-home an empty child under `new_parent`.
pub fn replace_parent(id: QueueId, new_parent: QueueId) {
    QUEUES.with_mut(|queues| queues.replace_parent(id, new_parent));
}

// ---------------------------------------------------------------------------
// Owners
// ---------------------------------------------------------------------------

/// A child of the editor loop's main queue, freed when dropped: what a
/// channel, a timer or a cell outside `event/` holds (`RESIZE_EVENTS`,
/// `DEFERRED_EVENTS`, `CH_BEFORE_BLOCKING_EVENTS`).
#[derive(Debug)]
pub(crate) struct ChildQueue(QueueId);

impl ChildQueue {
    /// A new child of the main loop's queue. The loop's queues are made at
    /// startup, before anything that asks for a child runs.
    pub(crate) fn of_main_loop() -> Self {
        Self(new_child(MAIN))
    }

    /// The queue, for a callee that takes one. It lives as long as `self`.
    pub(crate) fn id(&self) -> QueueId {
        self.0
    }
}

impl Drop for ChildQueue {
    fn drop(&mut self) {
        free(self.0);
    }
}

/// A parent queue a frame owns, freed when dropped. Its children must have
/// been handed back to another parent first.
///
/// [`ParkingQueue::on_main_loop`] is the one `jobwait()` parks the jobs'
/// queues on, so that only their events run while it blocks;
/// [`ParkingQueue::detached`] wakes nobody, for a terminal's pending
/// events.
#[derive(Debug)]
pub(crate) struct ParkingQueue(QueueId);

impl ParkingQueue {
    /// A new parent queue whose children's puts wake the editor's loop.
    pub(crate) fn on_main_loop() -> Self {
        Self(new_parent(Some(crate::event::r#loop::wake_main_loop)))
    }

    /// A new parent queue nobody is woken for.
    pub(crate) fn detached() -> Self {
        Self(new_parent(None))
    }

    /// The queue, for a callee that takes one. It lives as long as `self`.
    pub(crate) fn id(&self) -> QueueId {
        self.0
    }
}

impl Drop for ParkingQueue {
    fn drop(&mut self) {
        free(self.0);
    }
}

/// The queue `cell` holds, or `None` before it is made.
pub(crate) fn queue_in(cell: &GlobalCell<Option<ChildQueue>>) -> Option<QueueId> {
    cell.with(|queue| queue.as_ref().map(ChildQueue::id))
}

// ---------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------

/// Queue `job` on the queue `cell` holds, to run once when that queue is
/// processed. A job the queue never runs is dropped unrun.
///
/// # Panics
/// If the cell holds no queue yet.
pub(crate) fn put_job_in(cell: &GlobalCell<Option<ChildQueue>>, job: impl FnOnce() + 'static) {
    put_event_in(cell, Event::Job(Box::new(job)));
}

/// [`put_job_in`]'s queue step, kept apart from the generic front so the
/// cell is read in one place.
#[inline(never)]
fn put_event_in(cell: &GlobalCell<Option<ChildQueue>>, event: Event) {
    let queue = queue_in(cell).expect("a job is queued after its queue is made");
    put(queue, event);
}

/// [`put_job_in`] the main loop's own queue.
pub(crate) fn put_job_on_main_loop(job: impl FnOnce() + 'static) {
    put(MAIN, Event::Job(Box::new(job)));
}

/// [`put_job_in`] the main loop's *fast* queue, which the loop drains while
/// it polls.
pub(crate) fn put_job_on_fast_events(job: impl FnOnce() + 'static) {
    put(FAST, Event::Job(Box::new(job)));
}

/// Queue `job` on `queue`, to run once when that queue is processed: the
/// spelling [`put_job_in`] has for a queue the caller holds (a channel's).
pub(crate) fn put_job(queue: &ChildQueue, job: impl FnOnce() + 'static) {
    put(queue.id(), Event::Job(Box::new(job)));
}

/// Queue `job` on `first` and on the queue `second` holds; it runs once, on
/// whichever of the two is processed first, and the other's copy finds
/// nothing to run.
///
/// # Panics
/// If `second` holds no queue yet.
pub(crate) fn put_job_on_either(
    first: &ChildQueue,
    second: &GlobalCell<Option<ChildQueue>>,
    job: impl FnOnce() + 'static,
) {
    let other = queue_in(second).expect("a job is queued after its queue is made");
    let shared: Rc<SharedJob> = Rc::new(Cell::new(Some(Box::new(job))));
    let first_copy = Rc::clone(&shared);
    put(
        first.id(),
        Event::Job(Box::new(move || run_shared(&first_copy))),
    );
    put(other, Event::Job(Box::new(move || run_shared(&shared))));
}

/// A job two queues hold, taken by whichever runs it first.
type SharedJob = Cell<Option<Box<dyn FnOnce()>>>;

/// Run the job [`put_job_on_either`] shared, if the other queue has not.
fn run_shared(shared: &SharedJob) {
    if let Some(job) = shared.take() {
        job();
    }
}

/// Queue `handler(a, b)` on the main loop's *fast* queue, which the loop
/// drains while it polls: [`put_id_event`] for work that must not wait for
/// the editor to be idle.
pub(crate) fn put_id_event_on_fast_events(handler: fn(u64, u64), a: u64, b: u64) {
    put(FAST, Event::Ids(handler, a, b));
}

/// Queue `handler(a, b)` on `queue`, to run once when that queue is
/// processed: the allocation-free spelling of a job whose state is two ids
/// (a channel's id and what to do with it). The handler finds its record
/// again by id, so an event that outlives the record runs harmlessly.
pub(crate) fn put_id_event(queue: &ChildQueue, handler: fn(u64, u64), a: u64, b: u64) {
    put(queue.id(), Event::Ids(handler, a, b));
}

/// [`put_id_event`] on the main loop's own queue.
pub(crate) fn put_id_event_on_main_loop(handler: fn(u64, u64), a: u64, b: u64) {
    put(MAIN, Event::Ids(handler, a, b));
}

/// [`process`] over the queue `cell` holds, if it holds one: the editor's
/// own child queues, which live as long as their cell.
pub(crate) fn process_events_in(cell: &GlobalCell<Option<ChildQueue>>) {
    if let Some(queue) = queue_in(cell) {
        process(queue);
    }
}
