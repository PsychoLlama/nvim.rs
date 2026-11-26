//! A two-level event queue.
//!
//! There are parent queues and their children. An event put on a child is
//! visible from both: from the child in the order that child saw it, and
//! from the parent interleaved with the other children's events in the
//! order the parent saw them. Taking an event from either side removes it
//! from both. Nesting stops at one level -- a child may not have children
//! of its own.
//!
//! That is what an event loop with several sources wants: each source
//! (a channel, a timer) owns a child and can drain just its own events
//! while it blocks, and the loop drains the parent and gets everyone's, in
//! the order they arrived.
//!
//! ```
//! use multiqueue::Queues;
//!
//! let mut queues = Queues::new();
//! let all = queues.new_parent(None);
//! let (keys, timers) = (queues.new_child(all), queues.new_child(all));
//! queues.put(keys, "k1");
//! queues.put(timers, "t1");
//! queues.put(keys, "k2");
//!
//! // A child sees its own, and what it takes is gone from the parent.
//! assert_eq!(queues.take(timers), Some("t1"));
//! assert_eq!(queues.take(all), Some("k1"));
//! assert_eq!(queues.take(all), Some("k2"));
//! assert_eq!(queues.take(all), None);
//! ```
//!
//! # Shape
//!
//! Every queue lives in one table, [`Queues`], and is named by a
//! [`QueueId`]: an index into the table and the generation of the slot it
//! names, so an id that outlived its queue is refused rather than reaching
//! whatever took the slot over. Each queue owns a [`list::List`]. An event
//! put on a child appends the event to the child and a *link* to the
//! parent; the event remembers the handle of its link, so that taking it
//! from the child unlinks it from the parent in constant time, and the
//! link stands for whichever event is at the head of that child when the
//! parent reaches it. Both lists are FIFO, so the parent's earliest link to
//! a child always names that child's earliest remaining event.
//!
//! # Calling out
//!
//! The table calls nothing. A parent may carry a hook to run after a put
//! to one of its children -- waking a loop, typically -- and [`Queues::put`]
//! *answers* that hook instead of running it; [`Queues::free`] answers the
//! events it dropped from the queue instead of dropping them. Both exist
//! for a table kept behind a lock or a cell: the hook and an event's
//! destructor can each reach the table again, so the caller releases its
//! borrow first.
//!
//! # Reserved queues
//!
//! A table made with [`Queues::with_reserved`] holds its first few slots
//! back for queues whose ids are constants ([`QueueId::reserved`]): a
//! loop's own queues, named before the table exists. They are opened and
//! closed in place and their ids never go stale.

pub mod list;

use core::num::NonZeroU64;
use list::{Handle, List};

/// A queue in a [`Queues`]: its slot's index and the generation of the
/// queue that holds it. One word, so an `Option<QueueId>` is too.
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub struct QueueId(NonZeroU64);

impl QueueId {
    /// The id of reserved queue `index`, in any table that reserves at
    /// least `index + 1` ([`Queues::with_reserved`]).
    pub const fn reserved(index: u32) -> Self {
        Self::new(index, 0)
    }

    const fn new(index: u32, generation: u32) -> Self {
        // Widening, in a `const fn`, where `From` cannot be called.
        let bits = (generation as u64) << 32 | (index as u64 + 1);
        match NonZeroU64::new(bits) {
            Some(bits) => QueueId(bits),
            None => panic!("an id is never zero"),
        }
    }

    fn slot(self) -> u32 {
        let low = self.0.get() & u64::from(u32::MAX);
        u32::try_from(low - 1).expect("the low half is 32 bits")
    }

    fn index(self) -> usize {
        usize::try_from(self.slot()).expect("a queue index fits a usize")
    }

    fn generation(self) -> u32 {
        u32::try_from(self.0.get() >> 32).expect("the high half is 32 bits")
    }
}

/// What a queue's list holds.
#[derive(Debug)]
enum Item<E> {
    /// An event on the queue it was put on. `parent_slot` names the link
    /// standing for it in the parent's list, when there is a parent.
    Event {
        event: E,
        parent_slot: Option<Handle>,
    },
    /// A placeholder in a parent's list, standing for the head event of
    /// `child` at the time the parent reaches it.
    Link { child: QueueId },
}

/// One queue's state.
#[derive(Debug)]
struct Queue<E> {
    parent: Option<QueueId>,
    /// Answered by a put to one of this queue's children.
    on_put: Option<fn()>,
    /// See [`Queues::size`].
    size: usize,
    items: List<Item<E>>,
}

impl<E> Queue<E> {
    fn new(parent: Option<QueueId>, on_put: Option<fn()>) -> Self {
        Queue {
            parent,
            on_put,
            size: 0,
            items: List::new(),
        }
    }
}

#[derive(Debug)]
struct Slot<E> {
    generation: u32,
    queue: Option<Queue<E>>,
}

/// A table of queues of `E`, by [`QueueId`].
///
/// # Panics
/// Every method that takes an id panics on one whose queue has been freed
/// (or, for a reserved id, is not open). An id is a capability the caller
/// was handed and is expected to give back once; using it afterwards is a
/// bug in the caller, and is caught here rather than reaching a stranger's
/// queue.
#[derive(Debug)]
pub struct Queues<E> {
    slots: Vec<Slot<E>>,
    /// Slots holding no queue, for the next one made.
    vacant: Vec<u32>,
    reserved: u32,
}

impl<E> Default for Queues<E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<E> Queues<E> {
    /// An empty table.
    pub const fn new() -> Self {
        Self::with_reserved(0)
    }

    /// An empty table whose first `reserved` slots are held back for the
    /// queues [`QueueId::reserved`] names.
    pub const fn with_reserved(reserved: u32) -> Self {
        Queues {
            slots: Vec::new(),
            vacant: Vec::new(),
            reserved,
        }
    }

    fn get(&self, id: QueueId) -> &Queue<E> {
        let slot = &self.slots[id.index()];
        assert!(
            slot.generation == id.generation(),
            "a queue used after it was freed"
        );
        slot.queue
            .as_ref()
            .expect("a queue used after it was freed")
    }

    #[inline]
    fn get_mut(&mut self, id: QueueId) -> &mut Queue<E> {
        let slot = &mut self.slots[id.index()];
        assert!(
            slot.generation == id.generation(),
            "a queue used after it was freed"
        );
        slot.queue
            .as_mut()
            .expect("a queue used after it was freed")
    }

    /// The reserved slots, made on first use: `with_reserved` is `const`
    /// and cannot allocate them.
    fn hold_reserved(&mut self) {
        while self.slots.len() < self.reserved as usize {
            self.slots.push(Slot {
                generation: 0,
                queue: None,
            });
        }
    }

    fn insert(&mut self, queue: Queue<E>) -> QueueId {
        self.hold_reserved();
        match self.vacant.pop() {
            Some(index) => {
                let slot = &mut self.slots[index as usize];
                slot.queue = Some(queue);
                QueueId::new(index, slot.generation)
            }
            None => {
                let index = u32::try_from(self.slots.len()).expect("fewer than 2^32 queues");
                self.slots.push(Slot {
                    generation: 0,
                    queue: Some(queue),
                });
                QueueId::new(index, 0)
            }
        }
    }

    /// Count a new child in `parent`, which must be able to have one.
    fn adopt(&mut self, parent: QueueId) {
        let parent = self.get_mut(parent);
        assert!(parent.parent.is_none(), "queues nest only one level deep");
        parent.size = parent.size.wrapping_add(1);
    }

    /// A queue with no parent. `on_put` is answered by every put to one of
    /// its children.
    pub fn new_parent(&mut self, on_put: Option<fn()>) -> QueueId {
        self.insert(Queue::new(None, on_put))
    }

    /// A child of `parent`.
    ///
    /// # Panics
    /// If `parent` is itself a child.
    pub fn new_child(&mut self, parent: QueueId) -> QueueId {
        self.adopt(parent);
        self.insert(Queue::new(Some(parent), None))
    }

    /// Open the reserved queue `id`, as [`Queues::new_parent`] or (with a
    /// `parent`) [`Queues::new_child`] would make it.
    ///
    /// # Panics
    /// If `id` is not one of this table's reserved ids, or is open already.
    pub fn open_reserved(&mut self, id: QueueId, parent: Option<QueueId>, on_put: Option<fn()>) {
        assert!(
            id.slot() < self.reserved && id.generation() == 0,
            "not a reserved queue"
        );
        self.hold_reserved();
        assert!(
            self.slots[id.index()].queue.is_none(),
            "a reserved queue opened twice"
        );
        if let Some(parent) = parent {
            self.adopt(parent);
        }
        self.slots[id.index()].queue = Some(Queue::new(parent, on_put));
    }

    /// Close the reserved queue `id`: [`Queues::free`], but the id stays
    /// good for the next [`Queues::open_reserved`]. Closing one that is not
    /// open answers nothing.
    pub fn close_reserved(&mut self, id: QueueId) -> Vec<E> {
        assert!(
            id.slot() < self.reserved && id.generation() == 0,
            "not a reserved queue"
        );
        self.hold_reserved();
        match self.slots[id.index()].queue.take() {
            Some(queue) => self.unlink_all(queue),
            None => Vec::new(),
        }
    }

    /// Release `id`. Answers the events it still held, unlinked from its
    /// parent, for the caller to drop -- see the crate docs for why they
    /// are not dropped here.
    ///
    /// Freeing a *parent* leaves its children naming a freed queue; free or
    /// re-home ([`Queues::replace_parent`]) the children first.
    pub fn free(&mut self, id: QueueId) -> Vec<E> {
        let slot = &mut self.slots[id.index()];
        assert!(slot.generation == id.generation(), "a queue freed twice");
        let queue = slot.queue.take().expect("a queue freed twice");
        slot.generation = slot.generation.wrapping_add(1);
        self.vacant.push(id.slot());
        self.unlink_all(queue)
    }

    /// The events of a queue that has left the table, each unlinked from
    /// the parent.
    fn unlink_all(&mut self, mut queue: Queue<E>) -> Vec<E> {
        let mut events = Vec::new();
        while let Some(item) = queue.items.pop_front() {
            if let Item::Event { event, parent_slot } = item {
                if let Some(slot) = parent_slot {
                    let parent = queue
                        .parent
                        .expect("an event with a parent slot has a parent");
                    // A parent closed before its child is gone already.
                    if let Some(parent) = self.slots[parent.index()].queue.as_mut() {
                        parent.items.remove(slot);
                    }
                }
                events.push(event);
            }
        }
        events
    }

    /// Append `event` to `id`, and to its parent if it has one.
    ///
    /// Answers the parent's hook, for the caller to run. Only a child's
    /// put answers one: a put straight to a parent wakes nobody.
    #[must_use = "the parent's hook is the caller's to run"]
    pub fn put(&mut self, id: QueueId, event: E) -> Option<fn()> {
        let parent = self.get(id).parent;
        let (parent_slot, on_put) = match parent {
            Some(parent) => {
                let parent = self.get_mut(parent);
                (
                    Some(parent.items.push_back(Item::Link { child: id })),
                    parent.on_put,
                )
            }
            None => (None, None),
        };
        let queue = self.get_mut(id);
        queue.items.push_back(Item::Event { event, parent_slot });
        queue.size = queue.size.wrapping_add(1);
        on_put
    }

    /// The next event on `id`, taken off it and off the other side, or
    /// `None` when it is empty.
    pub fn take(&mut self, id: QueueId) -> Option<E> {
        let queue = self.get_mut(id);
        let item = queue.items.pop_front()?;
        queue.size = queue.size.wrapping_sub(1);
        let parent = queue.parent;
        Some(match item {
            // Reached from a parent: the link stands for the child's head
            // event. The child's own count is left alone -- see `size`.
            Item::Link { child } => match self.get_mut(child).items.pop_front() {
                Some(Item::Event { event, .. }) => event,
                _ => panic!("a link names an event of a non-empty child"),
            },
            // Reached from the queue the event was put on.
            Item::Event { event, parent_slot } => {
                if let Some(slot) = parent_slot {
                    let parent = parent.expect("an event with a parent slot has a parent");
                    self.get_mut(parent).items.remove(slot);
                }
                event
            }
        })
    }

    /// Whether `id` holds no event.
    pub fn is_empty(&self, id: QueueId) -> bool {
        self.get(id).items.is_empty()
    }

    /// Neovim's `multiqueue_size`, kept as it counts: puts to `id` less
    /// takes from `id`, plus one per child ever made under it.
    ///
    /// It is the number of events held only for a queue that is drained
    /// from one side. A parent's count does not fall when a child takes
    /// its own event, and a child's does not fall when the parent takes
    /// it. Use [`Queues::is_empty`] to ask whether anything is waiting.
    pub fn size(&self, id: QueueId) -> usize {
        self.get(id).size
    }

    /// Re-home a child under `new_parent`. The child must be empty: its
    /// events' links would stay behind in the old parent.
    pub fn replace_parent(&mut self, id: QueueId, new_parent: QueueId) {
        let queue = self.get_mut(id);
        debug_assert!(queue.items.is_empty());
        queue.parent = Some(new_parent);
    }
}
