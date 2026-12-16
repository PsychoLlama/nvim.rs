//! Making a tree of what is in an undo file.

use crate::{Change, KeptLine, Link, Links, Tree};
use std::collections::HashMap;

/// What a [`Tree`] is made of.
#[derive(Debug)]
pub struct Parts<L, T> {
    /// The changes. A link to a change that is not here is a link to none.
    pub changes: Vec<Change<L, T>>,
    /// See [`Tree::oldest`].
    pub oldest: Link,
    /// See [`Tree::newest`].
    pub newest: Link,
    /// See [`Tree::current`].
    pub current: Link,
    /// See [`Tree::number`].
    pub number: i32,
    /// See [`Tree::last_number`]. May be too low.
    pub last_number: i32,
    /// See [`Tree::last_save`]. The text is at that one.
    pub last_save: i32,
    /// See [`Tree::time`].
    pub time: i64,
    /// See [`Tree::line`].
    pub line: KeptLine<L>,
}

/// Why changes are no tree.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Defect {
    /// Two changes have one number.
    DuplicateNumber,
    /// The links do not go together.
    Shape,
}

impl<L, T> Tree<L, T> {
    /// Make a tree.
    ///
    /// # Errors
    ///
    /// When the changes are no tree. Going through one with links in a circle would
    /// never end.
    pub fn restore(parts: Parts<L, T>) -> Result<Self, Defect> {
        let mut changes = parts.changes;
        let mut places = HashMap::with_capacity(changes.len());
        for (at, change) in changes.iter().enumerate() {
            if change.number <= 0 {
                return Err(Defect::Shape);
            }
            if places.insert(change.number, at).is_some() {
                return Err(Defect::DuplicateNumber);
            }
        }
        let known = |link: Link| match places.get(&link.number()) {
            Some(_) => link,
            None => Link::NONE,
        };
        for change in &mut changes {
            let number = change.number;
            let other = |link: Link| match link.number() == number {
                true => Link::NONE,
                false => known(link),
            };
            change.links = Links {
                older: other(change.links.older),
                newer: other(change.links.newer),
                next_branch: other(change.links.next_branch),
                previous_branch: other(change.links.previous_branch),
            };
        }
        let (oldest, newest) = (known(parts.oldest), known(parts.newest));
        if !is_tree(&changes, &places, oldest, newest) {
            return Err(Defect::Shape);
        }

        let highest = changes.iter().map(Change::number).max().unwrap_or(0);
        Ok(Self {
            oldest,
            newest,
            current: known(parts.current),
            is_closed: true,
            number: parts.number,
            last_number: parts.last_number.max(highest),
            save: parts.last_save,
            last_save: parts.last_save,
            time: parts.time,
            last_mark: 0,
            line: parts.line,
            changes: changes
                .into_iter()
                .map(|change| (change.number, Box::new(change)))
                .collect(),
        })
    }
}

/// Is every change reached once from the oldest, and does it link back to where
/// that was from?
fn is_tree<L, T>(
    changes: &[Change<L, T>],
    places: &HashMap<i32, usize>,
    oldest: Link,
    newest: Link,
) -> bool {
    if changes.is_empty() {
        return true;
    }
    let find = |link: Link| places.get(&link.number()).copied();
    if find(newest).is_none_or(|at| changes[at].links.newer.is_some()) {
        return false;
    }
    let mut is_reached = vec![false; changes.len()];
    let mut count = 0;
    // A change, and what it has to have as `older` and `previous_branch`.
    let mut todo = vec![(oldest, Link::NONE, Link::NONE)];
    while let Some((link, older, previous_branch)) = todo.pop() {
        let Some(at) = find(link) else {
            return false;
        };
        let links = changes[at].links;
        if is_reached[at] || links.older != older || links.previous_branch != previous_branch {
            return false;
        }
        is_reached[at] = true;
        count += 1;
        if links.next_branch.is_some() {
            todo.push((links.next_branch, older, link));
        }
        if links.newer.is_some() {
            todo.push((links.newer, link, Link::NONE));
        }
    }
    count == changes.len()
}
