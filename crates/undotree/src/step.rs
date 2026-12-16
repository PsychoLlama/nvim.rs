//! One change back or forward.

use crate::{Change, Link, Tree};

impl<L, T> Tree<L, T> {
    /// Go to the change to undo next, which is [`current`](Self::current) then. If
    /// `is_multiple` is not set that is the one that was undone last, so that undo
    /// and redo take turns. Answers whether there is one.
    pub fn step_back(&mut self, is_multiple: bool) -> bool {
        if self.current.is_none() {
            self.current = self.newest;
        } else if is_multiple {
            self.current = self.links(self.current).older;
        }
        if self.current.is_some() {
            return true;
        }
        self.current = self.oldest;
        false
    }

    /// Is there a change to redo? It is [`current`](Self::current).
    pub fn step_forward(&self) -> bool {
        self.current.is_some()
    }

    /// The current change was redone, the next is the one after that.
    pub fn set_redone(&mut self) {
        let Some(change) = self.change(self.current) else {
            return;
        };
        let newer = change.links.newer;
        if newer.is_none() {
            self.newest = self.current;
        }
        self.current = newer;
    }

    /// The text is before the change `link` now if that `was_undone`, else after it.
    pub fn set_moved(&mut self, link: Link, was_undone: bool) {
        let Some(change) = self.change(link) else {
            return;
        };
        let (number, older) = (change.number, change.links.older);
        let (save, time) = (change.save, change.time);
        self.number = if was_undone {
            self.change(older).map_or(0, Change::number)
        } else {
            number
        };
        if save != 0 {
            self.save = if was_undone { save - 1 } else { save };
        }
        // Not the time of the older change, so that going back a second from here
        // works.
        self.time = time;
    }
}
