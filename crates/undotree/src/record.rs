//! Adding to the tree.

use crate::{Change, Edit, Link, Links, Tree};
use pos::LineNr;

/// The tree does not go with the text.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    /// The last change has no edits.
    NoEdits,
    /// The end of an edit is no line of the text.
    NoLine,
}

impl<L, T> Tree<L, T> {
    /// Start a change. It comes after the one that the text is at now, as a branch
    /// of its own if others do. The oldest changes go when there are more than
    /// `limit`, not counting this one.
    pub fn start(&mut self, limit: i64, time: i64, data: T) -> Link {
        let mut fork = self.current;
        if let Some(change) = self.change(fork) {
            self.newest = change.links.older;
            self.current = Link::NONE;
        }
        self.trim(limit.max(0), fork);
        if !self.contains(fork) {
            fork = Link::NONE;
        }

        self.last_number = self.last_number.max(0).saturating_add(1);
        self.number = self.last_number;
        let links = Links {
            older: self.newest,
            newer: Link::NONE,
            next_branch: fork,
            previous_branch: self.links(fork).previous_branch,
        };
        let change = Change::new(self.number, links, time, data);
        let link = change.link();
        if let Some(previous) = self.change_mut(links.previous_branch) {
            previous.links.next_branch = link;
        }
        if let Some(fork) = self.change_mut(fork) {
            fork.links.previous_branch = link;
        }
        if let Some(older) = self.change_mut(links.older) {
            older.links.newer = link;
        }
        if self.oldest == fork {
            self.oldest = link;
        }
        self.changes.insert(change.number, Box::new(change));
        self.newest = link;
        self.time = time.saturating_add(1);
        link
    }

    /// The text changes and that is not recorded. Nothing can be undone then.
    pub fn skip_change(&mut self) {
        self.changes.clear();
        self.oldest = Link::NONE;
        self.newest = Link::NONE;
        self.current = Link::NONE;
        self.is_closed = false;
    }

    /// Add lines that are about to change to the newest change. The lines are those
    /// above `bot`, which is `new_bot` after that, or is yet to be found if that is
    /// zero. The text has `line_count` lines now.
    ///
    /// # Panics
    ///
    /// When there is no change.
    pub fn record(&mut self, edit: Edit<L>, bot: LineNr, new_bot: LineNr, line_count: LineNr) {
        let newest = self.change_mut(self.newest);
        let newest = newest.expect("an edit is recorded after a change was started");
        newest.edits.push(edit, bot, new_bot, line_count);
        self.is_closed = false;
    }

    /// The line below `top` is about to change. Answers whether that was recorded
    /// before in the newest change, so that there is nothing to record now.
    ///
    /// # Errors
    ///
    /// When the end of the edit before this was no line. There is nothing to record
    /// then either.
    pub fn record_again(
        &mut self,
        top: LineNr,
        new_bot: LineNr,
        line_count: LineNr,
    ) -> Result<bool, Fault> {
        let Some(change) = self.change_mut(self.newest) else {
            return Ok(false);
        };
        let edits = &mut change.edits;
        let Some(at) = edits.find_line(top, line_count) else {
            return Ok(false);
        };
        let mut is_line = true;
        let last = edits.len() - 1;
        if at != last {
            // The last edit ends where the lines are now.
            is_line = edits.settle(line_count);
            edits.move_to_end(at);
        }
        edits.set_bottom(last, top + 2, new_bot, line_count);
        if is_line {
            Ok(true)
        } else {
            Err(Fault::NoLine)
        }
    }

    /// Find where the last edit ends, now that the lines have changed. The change
    /// is closed then.
    ///
    /// # Errors
    ///
    /// When that is no line. It is one below the top then.
    pub fn settle(&mut self, line_count: LineNr) -> Result<(), Fault> {
        let newest = self.change_mut(self.newest);
        let Some(change) = newest.filter(|change| !change.edits.is_empty()) else {
            return Err(Fault::NoEdits);
        };
        let is_line = change.edits.settle(line_count);
        self.is_closed = true;
        if is_line { Ok(()) } else { Err(Fault::NoLine) }
    }

    /// The change is done, the next edit needs a new one.
    ///
    /// # Errors
    ///
    /// As [`settle`](Self::settle).
    pub fn close(&mut self, line_count: LineNr) -> Result<(), Fault> {
        let settled = self.settle(line_count);
        self.current = Link::NONE;
        settled
    }

    /// Say that the next edit needs a new change, or that it does not.
    pub fn set_closed(&mut self, is_closed: bool) {
        self.is_closed = is_closed;
    }

    /// Take the last edit of the newest change away, because nothing has changed
    /// there. If it was the only one, the change is [forgotten](Self::forget).
    pub fn drop_last_edit(&mut self) {
        let newest = self.newest;
        if let Some(change) = self.change_mut(newest) {
            change.edits.pop();
            if change.edits.is_empty() {
                self.forget(newest);
            }
        }
    }

    /// The text was written to its file.
    pub fn set_saved(&mut self) {
        self.last_save += 1;
        self.save = self.last_save;
        let save = self.save;
        if let Some(change) = self.change_mut(self.above()) {
            change.save = save;
        }
    }
}
