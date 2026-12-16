//! The tree, finding changes in it and taking them out.

use crate::{Change, Link, Links};
use pos::{ColNr, LineNr};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

/// Numbers count up, so any bit of them may be the only one that differs. This
/// mixes them all into the highest, which a [`HashMap`] looks at first. An undo
/// file can have numbers that collide, which is no worse than a slow file.
#[derive(Default, Debug)]
pub(crate) struct NumberHasher(u64);

impl Hasher for NumberHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_i32(i32::from(byte));
        }
    }
    fn write_i32(&mut self, number: i32) {
        let mixed =
            (self.0 ^ u64::from(number.cast_unsigned())).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        self.0 = mixed ^ mixed >> 32;
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

type Changes<L, T> = HashMap<i32, Box<Change<L, T>>, BuildHasherDefault<NumberHasher>>;

/// The line that was changed last, as it was before the changes to it began. The
/// tree only keeps this, because it goes where the changes go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeptLine<L> {
    /// Which line it is, zero for none.
    pub lnum: LineNr,
    /// Where the cursor was.
    pub col: ColNr,
    /// What was in it.
    pub text: Option<L>,
}

impl<L> Default for KeptLine<L> {
    fn default() -> Self {
        Self {
            lnum: LineNr::ZERO,
            col: ColNr::ZERO,
            text: None,
        }
    }
}

/// The changes that a text went through, and where it is now.
#[derive(Debug)]
pub struct Tree<L, T> {
    pub(crate) changes: Changes<L, T>,
    pub(crate) oldest: Link,
    pub(crate) newest: Link,
    pub(crate) current: Link,
    pub(crate) is_closed: bool,
    pub(crate) number: i32,
    pub(crate) last_number: i32,
    pub(crate) save: i32,
    pub(crate) last_save: i32,
    pub(crate) time: i64,
    pub(crate) last_mark: u64,
    /// For undoing all changes in one line.
    pub line: KeptLine<L>,
}

impl<L, T> Default for Tree<L, T> {
    fn default() -> Self {
        Self {
            changes: HashMap::default(),
            oldest: Link::NONE,
            newest: Link::NONE,
            current: Link::NONE,
            is_closed: true,
            number: 0,
            last_number: 0,
            save: 0,
            last_save: 0,
            time: 0,
            last_mark: 0,
            line: KeptLine::default(),
        }
    }
}

/// A change, as [`Tree::iter`] gets to it.
#[derive(Debug)]
pub struct Visit<'a, L, T> {
    /// The change.
    pub change: &'a Change<L, T>,
    /// How many changes it takes to get here, this one included.
    pub depth: i32,
}

impl<L, T> Tree<L, T> {
    /// How many changes there are.
    pub fn len(&self) -> usize {
        self.changes.len()
    }

    /// Are there no changes?
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// The change that `link` names, unless it is gone.
    pub fn change(&self, link: Link) -> Option<&Change<L, T>> {
        self.changes.get(&link.number()).map(|change| &**change)
    }

    /// The change that `link` names, unless it is gone.
    pub fn change_mut(&mut self, link: Link) -> Option<&mut Change<L, T>> {
        let change = self.changes.get_mut(&link.number());
        change.map(|change| &mut **change)
    }

    /// Where a change is in the tree, nowhere if it is gone.
    pub(crate) fn links(&self, link: Link) -> Links {
        self.change(link).map(Change::links).unwrap_or_default()
    }

    pub(crate) fn contains(&self, link: Link) -> bool {
        self.changes.contains_key(&link.number())
    }

    /// The first change.
    pub fn oldest(&self) -> Link {
        self.oldest
    }

    /// The last change of the branch that the text is on. With an undo that is the
    /// last one that was not undone, after [`set_redone`](Self::set_redone) or a
    /// new change.
    pub fn newest(&self) -> Link {
        self.newest
    }

    /// The change that was undone last, which is the next to redo. There is none
    /// when there is nothing to redo.
    pub fn current(&self) -> Link {
        self.current
    }

    /// The change that the text is at: the last that was undone, else the last
    /// that was made.
    pub fn nearest(&self) -> Link {
        if self.contains(self.current) {
            self.current
        } else {
            self.newest
        }
    }

    /// The change that the next undo takes back.
    pub fn above(&self) -> Link {
        match self.change(self.current) {
            Some(change) => change.links.older,
            None => self.newest,
        }
    }

    /// Does the next edit need a new change?
    pub fn is_closed(&self) -> bool {
        self.is_closed
    }

    /// The number of the change that made the text what it is, zero for none. After
    /// going back to a time or a file write it can be a later change, of another
    /// branch.
    pub fn number(&self) -> i32 {
        self.number
    }

    /// The highest number that a change got.
    pub fn last_number(&self) -> i32 {
        self.last_number
    }

    /// The number of the file write that the text is at or after.
    pub fn save(&self) -> i32 {
        self.save
    }

    /// How many times the file was written.
    pub fn last_save(&self) -> i32 {
        self.last_save
    }

    /// When the text became what it is, in seconds.
    pub fn time(&self) -> i64 {
        self.time
    }

    /// All changes. Each comes before those that were made after it, and the
    /// branches from the last to the first.
    pub fn iter(&self) -> impl Iterator<Item = Visit<'_, L, T>> {
        let mut todo = vec![(self.oldest, 1)];
        core::iter::from_fn(move || {
            loop {
                let (link, depth) = todo.pop()?;
                if let Some(change) = self.change(link) {
                    todo.push((change.links.next_branch, depth));
                    todo.push((change.links.newer, depth + 1));
                    return Some(Visit { change, depth });
                }
            }
        })
    }

    /// All changes, in any order.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut Change<L, T>> {
        self.changes.values_mut().map(|change| &mut **change)
    }

    /// The change that `link` names and those it was made after, back to the first.
    pub fn back_from(&self, link: Link) -> impl Iterator<Item = &Change<L, T>> {
        core::iter::successors(self.change(link), |change| self.change(change.links.older))
    }

    /// The last change that `step` leads to.
    pub(crate) fn far_end(&self, from: Link, step: impl Fn(&Links) -> Link) -> Link {
        let mut link = from;
        while let Some(change) = self.change(step(&self.links(link))) {
            link = change.link();
        }
        link
    }

    /// Take the tree out. What is left has no changes and goes on counting where
    /// this was.
    pub fn take(&mut self) -> Self {
        let rest = Self {
            number: self.number,
            last_number: self.last_number,
            save: self.save,
            last_save: self.last_save,
            time: self.time,
            ..Self::default()
        };
        core::mem::replace(self, rest)
    }

    /// Forget a change and all that were made after it. Another branch that starts
    /// at the same place is what can be redone now, if there is one.
    ///
    /// The text must be as it was before this change.
    pub fn forget(&mut self, link: Link) {
        let Some(change) = self.change(link) else {
            return;
        };
        let (number, links) = (change.number, change.links);
        if let Some(next) = self.change_mut(links.next_branch) {
            next.links.previous_branch = links.previous_branch;
        }
        if let Some(previous) = self.change_mut(links.previous_branch) {
            previous.links.next_branch = links.next_branch;
        }
        if let Some(older) = self.change_mut(links.older) {
            older.links.newer = links.next_branch;
        }
        if self.oldest == link {
            self.oldest = links.next_branch;
        }
        // The other branches stay.
        if let Some(change) = self.change_mut(link) {
            change.links.next_branch = Link::NONE;
            change.links.previous_branch = Link::NONE;
        }
        self.newest = links.older;
        self.current = links.next_branch;
        self.number = self.change(links.older).map_or(0, Change::number);
        if self.last_number == number {
            self.last_number -= 1;
        }
        self.is_closed = true;
        self.remove_branch(link);
    }

    /// Take out the oldest changes until there are no more than `limit`. That is
    /// one at a time. Where there are branches the first go first. If `keep` is the
    /// oldest change, all go.
    pub(crate) fn trim(&mut self, limit: i64, keep: Link) {
        while i64::try_from(self.len()).is_ok_and(|len| len > limit) {
            let Some(oldest) = self.change(self.oldest) else {
                break;
            };
            let link = oldest.link();
            if link == keep {
                self.remove_branch(link);
            } else if oldest.links.next_branch.is_none() {
                self.remove_oldest();
            } else {
                self.remove_branch(self.far_end(link, |links| links.next_branch));
            }
        }
    }

    /// Take out the oldest change, which has no other branches.
    fn remove_oldest(&mut self) {
        let link = self.oldest;
        let Links { older, newer, .. } = self.links(link);
        self.oldest = newer;
        if newer.is_none() {
            self.newest = older;
        }
        let mut next = newer;
        while let Some(change) = self.change_mut(next) {
            change.links.older = older;
            next = change.links.next_branch;
        }
        self.discard(link);
    }

    /// Take out a change, all that were made after it, and all the next branches.
    fn remove_branch(&mut self, link: Link) {
        if link == self.oldest {
            self.changes.clear();
            self.oldest = Link::NONE;
            self.newest = Link::NONE;
            self.current = Link::NONE;
            return;
        }
        let previous = self.links(link).previous_branch;
        if let Some(previous) = self.change_mut(previous) {
            previous.links.next_branch = Link::NONE;
        }
        let mut todo = vec![link];
        while let Some(link) = todo.pop() {
            if let Some(change) = self.discard(link) {
                todo.extend([change.links.next_branch, change.links.newer]);
            }
        }
    }

    fn discard(&mut self, link: Link) -> Option<Box<Change<L, T>>> {
        for held in [&mut self.current, &mut self.newest] {
            if *held == link {
                *held = Link::NONE;
            }
        }
        self.changes.remove(&link.number())
    }
}
