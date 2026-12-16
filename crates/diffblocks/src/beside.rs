//! Which lines belong next to each other, and where the next block is.

use crate::block::{Block, Blocks};
use crate::{Sides, Span};
use pos::LineNr;

/// A way through the text.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Direction {
    /// To the first line.
    Up,
    /// To the last line.
    Down,
}

/// What is at the top of a window.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Top {
    /// The first line.
    pub line: LineNr,
    /// How many free lines are shown above it.
    pub filler: i32,
}

impl Blocks {
    /// The first block that is not above a line.
    fn reaching(&self, side: usize, lnum: LineNr) -> Option<usize> {
        self.list.iter().position(|block| lnum <= block[side].end())
    }

    /// Is there no block at a line, nor below it?
    pub fn is_below_all(&self, side: usize, lnum: LineNr) -> bool {
        self.reaching(side, lnum).is_none()
    }

    /// The line of `to` next to a line of `from`. `None` when there is no block
    /// at that line or below it: then both texts are the same from there on.
    pub fn beside(&self, from: usize, to: usize, lnum: LineNr) -> Option<LineNr> {
        let block = &self.list[self.reaching(from, lnum)?];
        let line = lnum + (block[to].first - block[from].first);
        Some(line.min(block[to].end()))
    }

    /// The line of `to` that has the place that a line has in `from`. When `to`
    /// has lines there that `from` does not have, that is `current` if it is one
    /// of those.
    pub fn counterpart(&self, from: usize, to: usize, lnum: LineNr, current: LineNr) -> LineNr {
        let mut ahead = 0;
        for block in &self.list {
            let (lines, others) = (block[from], block[to]);
            if lines.first > lnum {
                break;
            }
            if lines.end() > lnum {
                return others.first + (lnum - lines.first).min(others.count);
            }
            if lines.first == lnum
                && lines.count == 0
                && (others.first..others.end()).contains(&current)
            {
                return current;
            }
            ahead = lines.end() - others.end();
        }
        lnum - ahead
    }

    /// Go from a line to the start of a block, `count` times. Where there are no
    /// more blocks this stays.
    pub fn jump(
        &self,
        side: usize,
        mut lnum: LineNr,
        direction: Direction,
        count: usize,
    ) -> LineNr {
        for _ in 0..count {
            let mut starts = self.list.iter().map(|block| block[side].first);
            let start = match direction {
                Direction::Down => starts.find(|&start| start > lnum),
                Direction::Up => starts.take_while(|&start| start < lnum).last(),
            };
            match start {
                Some(start) => lnum = start,
                None => break,
            }
        }
        lnum
    }

    /// What is at the top of a window with `to` next to one that has `top` of
    /// `from`, so that the same blocks are next to each other. `None` when there
    /// is no block at that line or below it.
    pub fn top_beside(&self, sides: Sides, from: usize, to: usize, top: Top) -> Option<Top> {
        let block = &self.list[self.reaching(from, top.line)?];
        if top.line < block[from].first {
            let line = top.line + (block[to].first - block[from].first);
            return Some(Top { line, filler: 0 });
        }

        // Blocks that touch are shown as one. All texts take the same room there,
        // with the free lines.
        let (start, run) = self.run_around(from, top.line)?;
        let height = |block: &Block| block.height(sides);

        // How much of that is above the top?
        let mut hidden: i32 = 0;
        for block in run {
            if block[from].end() > top.line {
                hidden += top.line - block[from].first;
                break;
            }
            hidden += height(block);
        }
        let hidden = (hidden - top.filler).max(0);

        // Go down as much in the other text.
        let mut line = run[0][to].first;
        let mut left = hidden;
        for block in run {
            if left <= 0 {
                break;
            }
            line += left.min(block[to].count);
            left -= left.min(height(block));
        }

        // The other text may have fewer lines, so that takes less room.
        let mut room = 0;
        for block in &self.list[start..] {
            let Span { first, .. } = block[to];
            if block[to].end() <= line {
                room += height(block);
                continue;
            }
            room += (line - first).max(0);
            break;
        }
        Some(Top {
            line,
            filler: room - hidden,
        })
    }

    /// The blocks around the one at a line that touch each other, and the number
    /// of the first.
    fn run_around(&self, side: usize, lnum: LineNr) -> Option<(usize, &[Block])> {
        let mut start = 0;
        for run in self
            .list
            .chunk_by(|block, next| block[side].end() == next[side].first)
        {
            let has_line = |block: &Block| (block[side].first..=block[side].end()).contains(&lnum);
            if run.iter().any(has_line) {
                return Some((start, run));
            }
            start += run.len();
        }
        None
    }
}
