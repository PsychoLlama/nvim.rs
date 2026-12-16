//! What to show for a line.

use crate::block::{Block, Blocks};
use crate::{Rules, Texts};
use pos::LineNr;

/// How a line is different from the other texts.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum LineKind {
    /// It is not.
    #[default]
    Same,
    /// It is another line in some text.
    Changed,
    /// Some text has no line here, and the others have the same.
    Added,
}

/// What to show for a line.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// How many lines to leave free above the line, where other texts have more
    /// lines than this one.
    pub filler: i32,
    /// How the line itself is different.
    pub line: LineKind,
}

impl Blocks {
    /// What to show for a line, or for the one below the last line.
    ///
    /// With `align_up_to`, a block with no more lines than that in all the texts
    /// is split first, see [`align`](Self::align).
    pub fn status<T: Texts>(
        &mut self,
        texts: &T,
        rules: Rules,
        align_up_to: Option<i32>,
        side: usize,
        lnum: LineNr,
    ) -> Status {
        // The line below a block can have filler.
        let at = self.list.iter().position(|block| lnum <= block[side].end());
        let Some(mut at) = at.filter(|&at| lnum >= self.list[at][side].first) else {
            return Status::default();
        };
        if let Some(limit) = align_up_to {
            self.align(at, texts, rules, limit);
        }

        let sides = texts.sides();
        let mut filler = 0;
        while lnum == self.list[at][side].end() {
            let block = &self.list[at];
            filler += block.height(sides) - block[side].count;
            // There can be a block with no lines of this text next.
            let touches = |next: &Block| lnum >= next[side].first && lnum <= next[side].end();
            if !self.list.get(at + 1).is_some_and(touches) {
                break;
            }
            at += 1;
        }

        let block = &self.list[at];
        let others = || sides.without(side).iter();
        let count = block[side].count;
        let line = if lnum >= block[side].end() {
            LineKind::Same
        } else if others().any(|other| ![0, count].contains(&block[other].count))
            || others()
                .any(|other| block[other].count != 0 && !block.are_equal(texts, rules, side, other))
        {
            LineKind::Changed
        } else if others().any(|other| block[other].count == 0) {
            LineKind::Added
        } else {
            LineKind::Same
        };
        Status { filler, line }
    }

    /// Are there `distance` lines or more between a line and all the blocks?
    pub fn is_far_from(&self, side: usize, lnum: LineNr, distance: i32) -> bool {
        // Folding asks this for every line, so it does not go over all the blocks.
        let is_above = |block: &Block| block[side].end().saturating_add(distance) <= lnum;
        let at = self.list.partition_point(is_above);
        self.list
            .get(at)
            .is_none_or(|block| block[side].first.saturating_sub(distance) > lnum)
    }
}
