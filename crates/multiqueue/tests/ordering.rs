//! The queue's ordering, after Neovim's `test/unit/multiqueue_spec.lua`:
//! one parent, three children, nine events put in a fixed interleaving,
//! and what each side then sees.

use multiqueue::{QueueId, Queues};

/// The parent and three children the spec builds before each case.
struct Fixture {
    queues: Queues<&'static str>,
    parent: QueueId,
    child1: QueueId,
    child2: QueueId,
    child3: QueueId,
}

impl Fixture {
    fn new() -> Self {
        let mut queues = Queues::new();
        let parent = queues.new_parent(None);
        let child1 = queues.new_child(parent);
        let child2 = queues.new_child(parent);
        let child3 = queues.new_child(parent);
        let mut f = Fixture {
            queues,
            parent,
            child1,
            child2,
            child3,
        };
        for (queue, label) in [
            (child1, "c1i1"),
            (child1, "c1i2"),
            (child2, "c2i1"),
            (child1, "c1i3"),
            (child2, "c2i2"),
            (child2, "c2i3"),
            (child2, "c2i4"),
            (child3, "c3i1"),
            (child3, "c3i2"),
        ] {
            f.put(queue, label);
        }
        f
    }

    fn put(&mut self, queue: QueueId, label: &'static str) {
        assert!(self.queues.put(queue, label).is_none(), "no hook was set");
    }

    /// The next event on `queue`.
    fn get(&mut self, queue: QueueId) -> &'static str {
        self.queues.take(queue).expect("queue was empty")
    }

    fn drain(&mut self, queue: QueueId) -> Vec<&'static str> {
        std::iter::from_fn(|| self.queues.take(queue)).collect()
    }
}

#[test]
fn counts_added_events() {
    let f = Fixture::new();
    assert_eq!(f.queues.size(f.child1), 3);
    assert_eq!(f.queues.size(f.child2), 4);
    assert_eq!(f.queues.size(f.child3), 2);
    // The parent holds a link per child event.
    assert_eq!(f.queues.size(f.parent), 9);
}

#[test]
fn counts_removed_events() {
    let mut f = Fixture::new();
    for remaining in [2, 1, 0] {
        f.queues.take(f.child1);
        assert_eq!(f.queues.size(f.child1), remaining);
    }
    f.put(f.child1, "c2ixx");
    assert_eq!(f.queues.size(f.child1), 1);
    f.queues.take(f.child1);
    assert_eq!(f.queues.size(f.child1), 0);
    // Reading an empty queue yields nothing and leaves the count alone.
    assert!(f.queues.take(f.child1).is_none());
    assert_eq!(f.queues.size(f.child1), 0);
}

#[test]
fn a_take_from_either_side_counts_on_both() {
    let mut f = Fixture::new();
    // Taken from the parent, the event leaves the child's count too.
    assert_eq!(f.get(f.parent), "c1i1");
    assert_eq!((f.queues.size(f.child1), f.queues.size(f.parent)), (2, 8));
    // Taken from the child, it leaves the parent's.
    assert_eq!(f.get(f.child2), "c2i1");
    assert_eq!((f.queues.size(f.child2), f.queues.size(f.parent)), (3, 7));
    // A new child is no item of the parent's.
    let _child4 = f.queues.new_child(f.parent);
    assert_eq!(f.queues.size(f.parent), 7);
}

#[test]
fn removing_from_the_parent_removes_from_the_child() {
    let mut f = Fixture::new();
    for expected in ["c1i1", "c1i2", "c2i1", "c1i3", "c2i2", "c2i3", "c2i4"] {
        assert_eq!(f.get(f.parent), expected);
    }
    let sizes = [f.child1, f.child2, f.child3, f.parent].map(|q| f.queues.size(q));
    assert_eq!(sizes, [0, 0, 2, 2]);
    assert!(f.queues.is_empty(f.child1));
    assert!(f.queues.is_empty(f.child2));
    assert_eq!(f.drain(f.child3), ["c3i1", "c3i2"]);
    assert!(f.queues.is_empty(f.parent));
}

#[test]
fn removing_from_a_child_removes_from_the_parent() {
    let mut f = Fixture::new();
    assert_eq!(f.get(f.child2), "c2i1");
    assert_eq!(f.get(f.child2), "c2i2");
    assert_eq!(f.get(f.child1), "c1i1");
    let sizes = [f.child1, f.child2, f.parent].map(|q| f.queues.size(q));
    assert_eq!(sizes, [2, 2, 6]);
    for expected in ["c1i2", "c1i3", "c2i3", "c2i4"] {
        assert_eq!(f.get(f.parent), expected);
    }
    let sizes = [f.child1, f.child2, f.parent].map(|q| f.queues.size(q));
    assert_eq!(sizes, [0, 0, 2]);
}

#[test]
fn removing_from_a_child_at_the_head_of_the_parent() {
    let mut f = Fixture::new();
    assert_eq!(f.get(f.child1), "c1i1");
    assert_eq!(f.get(f.child1), "c1i2");
    assert_eq!(f.get(f.parent), "c2i1");
}

#[test]
fn putting_to_a_child_after_draining_the_parent() {
    let mut f = Fixture::new();
    for expected in [
        "c1i1", "c1i2", "c2i1", "c1i3", "c2i2", "c2i3", "c2i4", "c3i1",
    ] {
        assert_eq!(f.get(f.parent), expected);
    }
    f.put(f.child1, "c1i11");
    f.put(f.child1, "c1i22");
    assert_eq!(f.drain(f.parent), ["c3i2", "c1i11", "c1i22"]);
}

#[test]
fn putting_to_a_child_after_draining_the_children() {
    let mut f = Fixture::new();
    assert_eq!(f.get(f.child1), "c1i1");
    assert_eq!(f.get(f.child1), "c1i2");
    assert_eq!(f.get(f.child2), "c2i1");
    assert_eq!(f.get(f.child1), "c1i3");
    assert_eq!(f.get(f.child2), "c2i2");
    assert_eq!(f.get(f.child2), "c2i3");
    assert_eq!(f.get(f.child2), "c2i4");
    assert_eq!(f.get(f.child3), "c3i1");
    assert_eq!(f.get(f.parent), "c3i2");
    f.put(f.child1, "c1i11");
    f.put(f.child2, "c2i11");
    f.put(f.child1, "c1i12");
    assert_eq!(f.get(f.child2), "c2i11");
    assert_eq!(f.drain(f.parent), ["c1i11", "c1i12"]);
}

#[test]
fn putting_after_draining_a_child_at_the_tail_of_the_parent() {
    let mut f = Fixture::new();
    assert_eq!(f.get(f.child3), "c3i1");
    assert_eq!(f.get(f.child3), "c3i2");
    f.put(f.child1, "c1i11");
    f.put(f.child2, "c2i11");
    assert_eq!(
        f.drain(f.parent),
        [
            "c1i1", "c1i2", "c2i1", "c1i3", "c2i2", "c2i3", "c2i4", "c1i11", "c2i11"
        ]
    );
}

#[test]
fn freeing_a_child_answers_its_events_and_unlinks_them_from_the_parent() {
    let mut f = Fixture::new();
    assert_eq!(f.queues.free(f.child2), ["c2i1", "c2i2", "c2i3", "c2i4"]);
    assert_eq!(f.queues.size(f.parent), 5);
    for expected in ["c1i1", "c1i2", "c1i3"] {
        assert_eq!(f.get(f.parent), expected);
    }
    assert_eq!(f.drain(f.child3), ["c3i1", "c3i2"]);
    assert!(f.queues.is_empty(f.parent));
}

#[test]
#[should_panic(expected = "a queue used after it was freed")]
fn a_freed_queue_is_refused_even_once_its_slot_is_reused() {
    let mut queues = Queues::<()>::new();
    let first = queues.new_parent(None);
    queues.free(first);
    // The second queue sits in the first one's slot; the first id must not
    // reach it.
    let second = queues.new_parent(None);
    assert_ne!(first, second);
    let _ = queues.is_empty(first);
}

#[test]
#[should_panic(expected = "a queue freed twice")]
fn a_queue_is_freed_once() {
    let mut queues = Queues::<()>::new();
    let queue = queues.new_parent(None);
    queues.free(queue);
    queues.free(queue);
}

#[test]
#[should_panic(expected = "queues nest only one level deep")]
fn a_child_has_no_children() {
    let mut queues = Queues::<()>::new();
    let parent = queues.new_parent(None);
    let child = queues.new_child(parent);
    queues.new_child(child);
}

#[test]
fn a_parentless_queue_is_plain_fifo() {
    let mut queues = Queues::new();
    let queue = queues.new_parent(None);
    assert!(queues.is_empty(queue));
    for label in ["a", "b", "c"] {
        let _ = queues.put(queue, label);
    }
    assert!(!queues.is_empty(queue));
    assert_eq!(queues.size(queue), 3);
    for expected in ["a", "b", "c"] {
        assert_eq!(queues.take(queue), Some(expected));
    }
    assert!(queues.is_empty(queue));
    assert!(queues.free(queue).is_empty());
}

#[test]
fn an_empty_child_can_be_re_homed() {
    let mut queues = Queues::new();
    let first = queues.new_parent(None);
    let second = queues.new_parent(None);
    let child = queues.new_child(first);
    queues.replace_parent(child, second);
    let _ = queues.put(child, "after");
    // The event reaches the new parent and not the old one.
    assert!(queues.is_empty(first));
    assert_eq!(queues.take(second), Some("after"));
}

fn wake() {}
fn other() {}

#[test]
fn a_put_to_a_child_answers_the_parents_hook_and_a_put_to_the_parent_does_not() {
    let mut queues = Queues::new();
    let parent = queues.new_parent(Some(wake));
    let child = queues.new_child(parent);
    let hook = queues.put(child, 0).expect("the parent has a hook");
    assert!(std::ptr::fn_addr_eq(hook, wake as fn()));
    assert!(queues.put(parent, 1).is_none());
}

#[test]
fn reserved_queues_keep_their_ids_across_closing() {
    const MAIN: QueueId = QueueId::reserved(0);
    const FAST: QueueId = QueueId::reserved(1);
    let mut queues = Queues::with_reserved(2);
    // Another queue made first does not take a reserved slot.
    let early = queues.new_parent(None);
    assert!(early != MAIN && early != FAST);

    queues.open_reserved(MAIN, None, Some(other));
    queues.open_reserved(FAST, Some(MAIN), None);
    assert!(queues.put(FAST, "f1").is_some());
    let _ = queues.put(MAIN, "m1");
    assert_eq!(queues.take(MAIN), Some("f1"));

    let _ = queues.put(FAST, "f2");
    // Closing the child takes its link out of the parent with it.
    assert_eq!(queues.close_reserved(FAST), ["f2"]);
    assert_eq!(queues.take(MAIN), Some("m1"));
    assert_eq!(queues.take(MAIN), None);
    assert!(queues.close_reserved(MAIN).is_empty());
    assert!(queues.close_reserved(MAIN).is_empty());

    // The same ids open again.
    queues.open_reserved(MAIN, None, None);
    queues.open_reserved(FAST, Some(MAIN), None);
    let _ = queues.put(FAST, "again");
    assert_eq!(queues.take(MAIN), Some("again"));
}

#[test]
#[should_panic(expected = "not a reserved queue")]
fn only_a_reserved_id_opens_in_place() {
    let mut queues = Queues::<()>::with_reserved(1);
    queues.open_reserved(QueueId::reserved(1), None, None);
}

#[test]
#[should_panic(expected = "a reserved queue opened twice")]
fn a_reserved_queue_opens_once() {
    let mut queues = Queues::<()>::with_reserved(1);
    queues.open_reserved(QueueId::reserved(0), None, None);
    queues.open_reserved(QueueId::reserved(0), None, None);
}
