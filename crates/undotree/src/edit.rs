//! The lines that a change replaced.

use pos::LineNr;

/// Lines that are to be put back, and where.
///
/// The lines between `top` and `bot` were `lines`. Who swaps these, and sets
/// `bot` for what is in the text then, has the edit for going the other way.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Edit<L> {
    /// The line above, zero at the top.
    pub top: LineNr,
    /// The line below, zero for the end of the text.
    pub bot: LineNr,
    /// How many lines the text had, when `bot` is still to be found.
    pub line_count: LineNr,
    /// The lines that were there.
    pub lines: Vec<L>,
}

impl<L> Edit<L> {
    /// An edit of the lines below `top`.
    pub fn new(top: LineNr, lines: Vec<L>) -> Self {
        Self {
            top,
            bot: LineNr::ZERO,
            line_count: LineNr::ZERO,
            lines,
        }
    }

    /// How many lines there were.
    pub fn size(&self) -> i32 {
        i32::try_from(self.lines.len()).unwrap_or(i32::MAX)
    }
}

/// The edits of one change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edits<L> {
    /// In the order that they were made.
    list: Vec<Edit<L>>,
    /// The one that has a `bot` that is still to be found.
    unsettled: Option<usize>,
}

impl<L> Default for Edits<L> {
    fn default() -> Self {
        Self {
            list: Vec::new(),
            unsettled: None,
        }
    }
}

impl<L> Edits<L> {
    /// How many there are.
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Are there none?
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// The last edit.
    pub fn last(&self) -> Option<&Edit<L>> {
        self.list.last()
    }

    /// The edits in the order to undo them.
    pub fn newest_first(&self) -> impl Iterator<Item = &Edit<L>> {
        self.list.iter().rev()
    }

    /// The edits from a file, which has the last one first.
    pub fn from_newest_first(mut list: Vec<Edit<L>>) -> Self {
        list.reverse();
        Self {
            list,
            unsettled: None,
        }
    }

    /// Apply the edits, the last one first, and turn them around so that applying
    /// them again goes the other way. `apply` gets an edit, and whether it is the
    /// last to be applied. It answers `None` when that cannot be done.
    ///
    /// That ends it. What was applied cannot be taken back then, and only the
    /// first edit that was is kept, or all when none was.
    pub fn apply(&mut self, mut apply: impl FnMut(&mut Edit<L>, bool) -> Option<()>) -> Option<()> {
        let count = self.list.len();
        for at in (0..count).rev() {
            if apply(&mut self.list[at], at == 0).is_some() {
                continue;
            }
            if at + 1 < count {
                self.unsettled = self.unsettled.filter(|&at| at == count - 1).map(|_| 0);
                self.list.drain(..count - 1);
            }
            return None;
        }
        self.list.reverse();
        self.unsettled = self.unsettled.map(|at| count - 1 - at);
        Some(())
    }

    /// Were lines added or taken away since the edit `at` was made?
    pub(crate) fn is_resized(&self, at: usize, line_count: LineNr) -> bool {
        let edit = &self.list[at];
        if self.unsettled == Some(at) {
            return edit.line_count != line_count;
        }
        let below = if edit.bot == LineNr::ZERO {
            line_count + 1
        } else {
            edit.bot
        };
        edit.top + edit.size() + 1 != below
    }

    /// Add an edit, for lines that are about to change.
    pub(crate) fn push(&mut self, edit: Edit<L>, bot: LineNr, new_bot: LineNr, count: LineNr) {
        self.list.push(edit);
        self.set_bottom(self.list.len() - 1, bot, new_bot, count);
    }

    /// Take the last edit away.
    pub(crate) fn pop(&mut self) {
        self.list.pop();
        self.unsettled = self.unsettled.filter(|&at| at < self.list.len());
    }

    /// Look at the last ten edits for one of just the line below `top`. That is
    /// for typing in a line, no search. There is none to be used when the lines
    /// moved since, or an edit of several has this one in it.
    pub(crate) fn find_line(&self, top: LineNr, line_count: LineNr) -> Option<usize> {
        for (at, edit) in self.list.iter().enumerate().rev().take(10) {
            let is_inside =
                edit.size() > 1 && top >= edit.top && top + 2 <= edit.top + edit.size() + 1;
            if is_inside || self.is_resized(at, line_count) {
                return None;
            }
            if edit.size() == 1 && edit.top == top {
                return Some(at);
            }
        }
        None
    }

    /// Make the edit `at` the last.
    pub(crate) fn move_to_end(&mut self, at: usize) {
        self.list[at..].rotate_left(1);
        let last = self.list.len() - 1;
        self.unsettled = self.unsettled.map(|other| match other {
            other if other == at => last,
            other if other > at => other - 1,
            other => other,
        });
    }

    /// Say where the edit `at` ends once the lines have changed: at `new_bot` if
    /// that is known, else at the end of the text if `bot` is below that, and else
    /// [`settle`](Self::settle) finds out.
    pub(crate) fn set_bottom(&mut self, at: usize, bot: LineNr, new_bot: LineNr, count: LineNr) {
        let edit = &mut self.list[at];
        if new_bot != LineNr::ZERO {
            edit.bot = new_bot;
        } else if bot > count {
            edit.bot = LineNr::ZERO;
        } else {
            edit.line_count = count;
            self.unsettled = Some(at);
        }
    }

    /// Find the `bot` that is still to be found, from how much the text has grown.
    /// Answers whether that is a line of the text.
    pub(crate) fn settle(&mut self, line_count: LineNr) -> bool {
        let Some(at) = self.unsettled.take() else {
            return true;
        };
        let edit = &mut self.list[at];
        edit.bot = edit.top + edit.size() + 1 + (line_count - edit.line_count);
        let is_line = edit.bot >= LineNr::ONE && edit.bot <= line_count;
        if !is_line {
            edit.bot = edit.top + 1;
        }
        is_line
    }
}
