//! One change.

use crate::{Edits, Link, Links};

/// What one undo takes back.
#[derive(Clone, Debug)]
pub struct Change<L, T> {
    pub(crate) number: i32,
    pub(crate) links: Links,
    /// What the last [`Tree::seek`](crate::Tree::seek) left here.
    pub(crate) mark: u64,
    /// When it was made, in seconds.
    pub time: i64,
    /// The lines.
    pub edits: Edits<L>,
    /// The number of the file write that came after this, zero for none.
    pub save: i32,
    /// What else there is to be put back.
    pub data: T,
}

impl<L, T> Change<L, T> {
    /// A change from an undo file, for [`Tree::restore`](crate::Tree::restore).
    pub fn new(number: i32, links: Links, time: i64, data: T) -> Self {
        Self {
            number,
            links,
            mark: 0,
            time,
            edits: Edits::default(),
            save: 0,
            data,
        }
    }

    /// Counts up from one, in the order that changes were made.
    pub fn number(&self) -> i32 {
        self.number
    }

    /// What names this change.
    pub fn link(&self) -> Link {
        Link::new(self.number)
    }

    /// Where this is in the tree.
    pub fn links(&self) -> Links {
        self.links
    }

    /// Were lines added or taken away since the last edit was made? No when there
    /// is no edit.
    pub fn is_resized(&self, line_count: pos::LineNr) -> bool {
        let last = self.edits.len().checked_sub(1);
        last.is_some_and(|last| self.edits.is_resized(last, line_count))
    }
}
