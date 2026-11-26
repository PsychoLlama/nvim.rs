//! The editor's layer over its queue table: events run, moved and purged,
//! and a parent's hook run once the table is released. The queue's own
//! ordering is `nvim-multiqueue`'s to test (`crates/multiqueue/tests`).
//! An event is labelled by the first id of an id event.

use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(miri)]
use std::sync::{Mutex, MutexGuard};

use neovim::event::objects::Event;
use neovim::event_queue::{
    QueueId, free, is_empty, move_events, new_child, new_parent, process, purge, put, size, take,
};

/// The queue table is the editor's, process-wide, and `cargo test` runs
/// cases in parallel: every case here holds this for its whole length.
#[cfg(not(miri))]
fn exclusive() -> impl Sized {
    crate::support::editor_lock()
}

/// Under Miri nothing brings the editor up, and only these cases reach the
/// queue table.
#[cfg(miri)]
fn exclusive() -> MutexGuard<'static, ()> {
    static QUEUES: Mutex<()> = Mutex::new(());
    QUEUES.lock().unwrap_or_else(|e| e.into_inner())
}

/// An id event that does nothing when run, labelled `label`.
fn labelled(label: u64) -> Event {
    fn ignore(_: u64, _: u64) {}
    Event::Ids(ignore, label, 0)
}

/// The labels a fixture has put, by the number its events carry.
struct Labels(Vec<&'static str>);

impl Labels {
    fn new() -> Self {
        Labels(Vec::new())
    }

    fn put(&mut self, queue: QueueId, label: &'static str) {
        self.0.push(label);
        put(queue, labelled(self.0.len() as u64 - 1));
    }

    /// The label of the next event on `queue`.
    fn get(&self, queue: QueueId) -> &'static str {
        match take(queue) {
            Some(Event::Ids(_, label, _)) => self.0[usize::try_from(label).unwrap()],
            Some(_) => panic!("not a labelled event"),
            None => panic!("queue was empty"),
        }
    }
}

/// Counts how many times [`count`] ran.
static CALLS: AtomicUsize = AtomicUsize::new(0);

fn count(_: u64, _: u64) {
    CALLS.fetch_add(1, Ordering::Relaxed);
}

#[test]
fn processing_reaches_what_the_handlers_queue() {
    let _exclusive = exclusive();
    let queue = new_parent(None);
    CALLS.store(0, Ordering::Relaxed);
    /// Queues one more copy of itself, up to four runs in all: draining a
    /// queue has to reach what the draining itself put there.
    fn requeue(queue: QueueId) {
        if CALLS.fetch_add(1, Ordering::Relaxed) < 3 {
            put(queue, Event::Job(Box::new(move || requeue(queue))));
        }
    }
    put(queue, Event::Job(Box::new(move || requeue(queue))));
    process(queue);
    assert_eq!(CALLS.load(Ordering::Relaxed), 4);
    assert!(is_empty(queue));
    free(queue);
}

#[test]
fn moving_events_preserves_their_order() {
    let _exclusive = exclusive();
    let mut labels = Labels::new();
    let from = new_parent(None);
    let to = new_parent(None);
    for label in ["a", "b", "c"] {
        labels.put(from, label);
    }
    move_events(to, from);
    assert!(is_empty(from));
    assert_eq!(size(from), 0);
    assert_eq!(size(to), 3);
    for expected in ["a", "b", "c"] {
        assert_eq!(labels.get(to), expected);
    }
    free(from);
    free(to);
}

/// Counts the runs of the parent's `on_put` hook.
static WAKES: AtomicUsize = AtomicUsize::new(0);

fn wake() {
    WAKES.fetch_add(1, Ordering::Relaxed);
}

#[test]
fn a_put_to_a_child_wakes_the_parent_and_a_put_to_it_does_not() {
    let _exclusive = exclusive();
    let parent = new_parent(Some(wake));
    let child = new_child(parent);
    WAKES.store(0, Ordering::Relaxed);
    put(child, labelled(0));
    assert_eq!(WAKES.load(Ordering::Relaxed), 1);
    put(parent, labelled(1));
    assert_eq!(WAKES.load(Ordering::Relaxed), 1);
    purge(parent);
    free(child);
    free(parent);
}

#[test]
fn processing_runs_every_handler_once() {
    let _exclusive = exclusive();
    let queue = new_parent(None);
    let child = new_child(queue);
    for _ in 0..4 {
        put(child, Event::Ids(count, 0, 0));
    }
    CALLS.store(0, Ordering::Relaxed);
    process(queue);
    assert_eq!(CALLS.load(Ordering::Relaxed), 4);
    assert!(is_empty(queue));
    assert!(is_empty(child));
    free(child);
    free(queue);
}

#[test]
fn purging_drops_everything_reachable_from_the_parent() {
    let _exclusive = exclusive();
    let parent = new_parent(None);
    let children = [new_child(parent), new_child(parent)];
    for (label, child) in (0..).zip([children[0], children[1], children[0]]) {
        put(child, labelled(label));
    }
    purge(parent);
    assert!(is_empty(parent));
    for child in children {
        assert!(is_empty(child));
        free(child);
    }
    free(parent);
}
