//! Going to any state that the text had.
//!
//! A state is named by a number, a time or a file write, and need not be there.
//! The one nearest to it is taken then. [`Tree::seek`] goes over the whole tree
//! from where the text is, and leaves a mark on each change. On the way to what
//! it finds these are one number, and on all that led nowhere they are another.

use crate::{Change, Link, Links, Tree};

/// Where to go.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Goal {
    /// The state after the change with a number, zero for before all changes.
    Number(i32),
    /// As many changes later, or earlier if below zero, in the order that they were
    /// made.
    Changes(i32),
    /// As many seconds later or earlier.
    Seconds(i32),
    /// As many file writes later or earlier.
    Saves(i32),
}

/// Why there is nowhere to go.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum NotFound {
    /// There is no change with this number.
    Number(i32),
    /// There is nothing earlier.
    AtOldest,
    /// There is nothing later.
    AtNewest,
}

/// The way to a state. First undo what [`Tree::next_undo`] answers, until there is
/// no more, then redo what [`Tree::next_redo`] answers.
#[derive(Copy, Clone, Debug)]
pub struct Path {
    /// The number of the change that this leads to, zero for before all changes.
    target: i32,
    marks: Marks,
    /// The state is the one before that change.
    is_before: bool,
}

/// Where [`Tree::advance`] got to.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    /// There is more to redo.
    More,
    /// This is the state.
    Done,
    /// There is more to redo, but it is not there.
    Lost,
}

/// What [`Tree::seek`] leaves on the changes.
#[derive(Copy, Clone, Debug, Default)]
struct Marks {
    /// On the way.
    on: u64,
    /// Led nowhere.
    off: u64,
}

/// What the numbers of an [`Aim`] are.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Unit {
    Number,
    Time,
    Save,
}

#[derive(Copy, Clone, Debug)]
struct Aim {
    target: i64,
    unit: Unit,
}

impl Aim {
    fn value_of<L, T>(self, change: &Change<L, T>) -> i64 {
        match self.unit {
            Unit::Number => i64::from(change.number),
            Unit::Time => change.time,
            Unit::Save => i64::from(change.save),
        }
    }
}

/// The change that is nearest to the target so far.
#[derive(Debug)]
struct Closest {
    /// What it has in the unit of the aim. `None` is for no change yet.
    value: Option<i64>,
    number: i32,
    /// The number of the change that the text is at, to know what is earlier.
    from: i32,
    is_back: bool,
}

impl Closest {
    /// Take this change if it is nearer, or as near. The time of several can be the
    /// same. It is the last of these in the direction to go then.
    fn consider(&mut self, aim: Aim, value: i64, number: i32) {
        let is_never_saved = aim.unit == Unit::Save && value == 0;
        if is_never_saved || (number <= self.from) != self.is_back {
            return;
        }
        let is_nearer = match self.value {
            None => true,
            Some(old) if aim.unit == Unit::Time && old == value => {
                (number < self.number) == self.is_back && number != self.number
            }
            // An undo file can have any time.
            Some(old) => value.abs_diff(aim.target) <= old.abs_diff(aim.target),
        };
        if is_nearer {
            self.value = Some(value);
            self.number = number;
        }
    }
}

impl<L, T> Tree<L, T> {
    /// Find the way to a state. `now` is the time, in seconds.
    ///
    /// # Errors
    ///
    /// When that is no state, and there is none that is near.
    pub fn seek(&mut self, goal: Goal, now: i64) -> Result<Path, NotFound> {
        let aim = self.aim(goal, now);
        if aim.target == 0 {
            return Ok(Path {
                target: 0,
                marks: Marks::default(),
                is_before: false,
            });
        }
        let is_back = matches!(
            goal,
            Goal::Number(step) | Goal::Changes(step) | Goal::Seconds(step) | Goal::Saves(step)
                if step < 0
        );
        let mut closest = Closest {
            value: None,
            number: self.number,
            from: self.number,
            is_back,
        };
        if let Some((target, marks)) = self.mark_way(aim, Some(&mut closest)) {
            return Ok(Path {
                target,
                marks,
                is_before: false,
            });
        }
        if let Goal::Number(number) = goal {
            return Err(NotFound::Number(number));
        }
        // To the nearest instead. Going back that is to before it.
        let nearest = Aim {
            target: i64::from(closest.number),
            unit: Unit::Number,
        };
        let way = closest.value.and_then(|_| self.mark_way(nearest, None));
        let (target, marks) = way.ok_or(if is_back {
            NotFound::AtOldest
        } else {
            NotFound::AtNewest
        })?;
        Ok(Path {
            target,
            marks,
            is_before: is_back,
        })
    }

    fn aim(&self, goal: Goal, now: i64) -> Aim {
        let number = |target| Aim {
            target,
            unit: Unit::Number,
        };
        let (step, aim) = match goal {
            Goal::Number(target) => return number(i64::from(target)),
            Goal::Changes(step) => (step, number(i64::from(self.number) + i64::from(step))),
            Goal::Seconds(step) => {
                let target = self.time.saturating_add(i64::from(step));
                let unit = Unit::Time;
                (step, Aim { target, unit })
            }
            Goal::Saves(step) => (step, self.aim_at_save(i64::from(step))),
        };
        if step < 0 {
            let target = aim.target.max(0);
            return Aim { target, ..aim };
        }
        let highest = match aim.unit {
            Unit::Number => i64::from(self.last_number) + 1,
            Unit::Time => now,
            Unit::Save => i64::from(self.last_save) + 1,
        };
        let target = aim.target.min(highest);
        Aim { target, ..aim }
    }

    /// Outside of the writes there are the changes before the first and after the
    /// last.
    fn aim_at_save(&self, step: i64) -> Aim {
        let mut target = i64::from(self.save) + step;
        let mut unit = Unit::Save;
        if step < 0 {
            // What was changed since the last write counts as one.
            let above = self.change(self.above());
            if above.is_none_or(|change| change.save == 0) {
                target += 1;
            }
            if target <= 0 {
                unit = Unit::Number;
            }
        } else if target > i64::from(self.last_save) {
            target = i64::from(self.last_number) + 1;
            unit = Unit::Number;
        }
        Aim { target, unit }
    }

    /// Go over the tree until the target is found, and mark the way. Answers the
    /// number of the change. For a time that does not stop, as a later change can
    /// have the same.
    fn mark_way(&mut self, aim: Aim, mut closest: Option<&mut Closest>) -> Option<(i32, Marks)> {
        let marks = Marks {
            on: self.last_mark + 1,
            off: self.last_mark + 2,
        };
        self.last_mark = marks.off;
        let mut at = self.nearest();
        while let Some(change) = self.change_mut(at) {
            change.mark = marks.on;
            let (value, number, links) = (aim.value_of(change), change.number, change.links);
            if let Some(closest) = closest.as_deref_mut() {
                closest.consider(aim, value, number);
            }
            if value == aim.target && aim.unit != Unit::Time {
                return Some((number, marks));
            }
            at = self.next_to_mark(at, links, marks);
        }
        None
    }

    /// Where to go after `here`: to what was made after it, to the next branch, or
    /// back up once all branches are done.
    fn next_to_mark(&mut self, here: Link, links: Links, marks: Marks) -> Link {
        let is_new = |tree: &Self, link: Link| {
            let change = tree.change(link);
            change.is_some_and(|change| change.mark != marks.on && change.mark != marks.off)
        };
        for link in [links.newer, links.next_branch] {
            if is_new(self, link) {
                return link;
            }
        }
        let is_first = links.previous_branch.is_none();
        let is_up = is_first && is_new(self, links.older);
        // The text is before the current change, so the way up is not through it.
        if (!is_up || here == self.current)
            && let Some(change) = self.change_mut(here)
        {
            change.mark = marks.off;
        }
        if is_first {
            links.older
        } else {
            links.previous_branch
        }
    }

    /// The change to undo next on the way to a state, if any. It is
    /// [`current`](Self::current) then.
    pub fn next_undo(&mut self, path: &Path) -> Option<Link> {
        let above = self.above();
        let change = self.change_mut(above)?;
        let is_at_fork = path.target > 0 && change.mark != path.marks.on;
        if is_at_fork || change.number == path.target && !path.is_before {
            return None;
        }
        // Do not come back down here.
        change.mark = path.marks.off;
        self.current = above;
        Some(above)
    }

    /// The change to redo next on the way to a state, if any. It is
    /// [`current`](Self::current) then, and the first of its branches, so that undo
    /// and redo stay on it. Say with [`advance`](Self::advance) that it was redone.
    pub fn next_redo(&mut self, path: &Path) -> Option<Link> {
        if path.target == 0 || !self.contains(self.current) {
            return None;
        }
        let link = self.take_marked_branch(self.current, path.marks.on);
        self.current = link;
        let change = self.change(link)?;
        if change.mark != path.marks.on {
            return None;
        }
        if change.number == path.target && path.is_before {
            self.number = path.target - 1;
            return None;
        }
        Some(link)
    }

    /// The change `link` that [`next_redo`](Self::next_redo) answered was redone.
    pub fn advance(&mut self, path: &Path, link: Link) -> Progress {
        let newer = self.links(link).newer;
        if newer.is_none() {
            self.newest = link;
        }
        self.current = newer;
        if link.number() == path.target {
            Progress::Done
        } else if self.is_marked(newer, path.marks.on) {
            Progress::More
        } else {
            Progress::Lost
        }
    }

    fn is_marked(&self, link: Link, mark: u64) -> bool {
        self.change(link).is_some_and(|change| change.mark == mark)
    }

    /// The last change that `step` leads to, all with `mark`.
    fn far_marked(&self, from: Link, mark: u64, step: impl Fn(&Links) -> Link) -> Link {
        let mut link = from;
        loop {
            let next = step(&self.links(link));
            if !self.is_marked(next, mark) {
                return link;
            }
            link = next;
        }
    }

    /// Of the branches with `fork` take the last that has `mark`, and make it the
    /// first.
    fn take_marked_branch(&mut self, fork: Link, mark: u64) -> Link {
        let head = self.far_marked(fork, mark, |links| links.previous_branch);
        let last = self.far_marked(head, mark, |links| links.next_branch);
        if last == head {
            return head;
        }
        let first = self.far_end(head, |links| links.previous_branch);
        let links = self.links(last);
        if let Some(next) = self.change_mut(links.next_branch) {
            next.links.previous_branch = links.previous_branch;
        }
        if let Some(previous) = self.change_mut(links.previous_branch) {
            previous.links.next_branch = links.next_branch;
        }
        if let Some(change) = self.change_mut(last) {
            change.links.previous_branch = Link::NONE;
            change.links.next_branch = first;
        }
        if let Some(first) = self.change_mut(first) {
            first.links.previous_branch = last;
        }
        if self.oldest == first {
            self.oldest = last;
        }
        if let Some(older) = self.change_mut(links.older) {
            older.links.newer = last;
        }
        last
    }
}
