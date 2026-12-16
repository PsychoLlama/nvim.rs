//! The list of blocks.

use crate::inline::Change;
use crate::{MAX_SIDES, Rules, Sides, Texts};
use core::ops::{Index, IndexMut};
use pos::LineNr;

/// Some lines of one text.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Span {
    /// The first line, or the one after where the lines would be when there are
    /// none.
    pub first: LineNr,
    /// How many lines there are.
    pub count: i32,
}

impl Span {
    /// The line below the last one.
    #[inline]
    pub fn end(self) -> LineNr {
        self.first + self.count
    }
}

/// A place where not all the texts are the same.
#[derive(Debug, Default)]
pub struct Block {
    /// The lines that each text has here.
    spans: [Span; MAX_SIDES],
    /// Did [`Blocks::align`] make this? Then the blocks around it are not for
    /// merging.
    pub(crate) is_aligned: bool,
    /// What differs inside the lines, once that was asked for.
    pub(crate) changes: Option<Vec<Change>>,
}

impl Index<usize> for Block {
    type Output = Span;

    #[inline]
    fn index(&self, side: usize) -> &Span {
        &self.spans[side]
    }
}

impl IndexMut<usize> for Block {
    #[inline]
    fn index_mut(&mut self, side: usize) -> &mut Span {
        &mut self.spans[side]
    }
}

impl Block {
    /// A block that [`Blocks::align`] makes.
    pub(crate) fn aligned() -> Self {
        Self {
            is_aligned: true,
            ..Self::default()
        }
    }

    /// The lines that each text has here. A text that is not compared has none.
    pub fn spans(&self) -> [Span; MAX_SIDES] {
        self.spans
    }

    /// How many lines high this is when the texts are shown next to each other.
    pub(crate) fn height(&self, sides: Sides) -> i32 {
        let counts = sides.iter().map(|side| self[side].count);
        counts.max().unwrap_or(0)
    }

    /// Do all the texts have the lines that this is about? They may have lost
    /// some, and a diff program can make up others.
    pub(crate) fn is_sane<T: Texts>(&self, texts: &T) -> bool {
        texts.sides().iter().all(|side| {
            let lines = self[side];
            lines.end() - 1 <= texts.line_count(side)
                && (lines.count <= 0 || lines.first >= LineNr::ONE)
        })
    }

    /// Are the lines of two texts equal here?
    pub(crate) fn are_equal<T: Texts>(&self, texts: &T, rules: Rules, a: usize, b: usize) -> bool {
        let (a_lines, b_lines) = (self[a], self[b]);
        a_lines.count == b_lines.count
            && self.is_sane(texts)
            && (0..a_lines.count).all(|offset| {
                texts.with_line(a, a_lines.first + offset, |a| {
                    let lnum = b_lines.first + offset;
                    texts.with_line(b, lnum, |b| rules.are_equal(a, b))
                })
            })
    }
}

/// The places where the texts differ, from top to bottom.
#[derive(Debug, Default)]
pub struct Blocks {
    pub(crate) list: Vec<Block>,
    /// See [`Blocks::shape`].
    shape: u32,
}

impl Blocks {
    /// How many blocks there are.
    #[inline]
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Are there no blocks at all?
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// The block with number `at`.
    pub fn get(&self, at: usize) -> Option<&Block> {
        self.list.get(at)
    }

    /// The blocks, from top to bottom.
    pub fn iter(&self) -> impl Iterator<Item = &Block> {
        self.list.iter()
    }

    /// A number that is different once blocks were added or taken away. Until
    /// then the number of a block stays right.
    #[inline]
    pub fn shape(&self) -> u32 {
        self.shape
    }

    /// Blocks were added or taken away.
    pub(crate) fn set_reshaped(&mut self) {
        self.shape = self.shape.wrapping_add(1);
    }

    /// Change the list in a way that may add blocks or take some away.
    pub(crate) fn reshape<R>(&mut self, change: impl FnOnce(&mut Vec<Block>) -> R) -> R {
        let before = self.list.len();
        let answer = change(&mut self.list);
        if self.list.len() != before {
            self.set_reshaped();
        }
        answer
    }

    /// Take all the blocks away.
    pub fn clear(&mut self) {
        self.list.clear();
        self.set_reshaped();
    }

    /// Take a block away.
    ///
    /// # Panics
    ///
    /// When there is no block `at`.
    pub fn remove(&mut self, at: usize) -> Block {
        self.reshape(|list| list.remove(at))
    }

    /// Say how many lines `side` has in a block, for who changes those lines.
    ///
    /// # Panics
    ///
    /// When there is no block `at`.
    pub fn set_count(&mut self, at: usize, side: usize, count: i32) {
        self.list[at][side].count = count;
    }

    /// Does every text but `except` have the same lines as `side` in a block?
    ///
    /// # Panics
    ///
    /// When there is no block `at`.
    pub fn is_settled<T: Texts>(
        &self,
        at: usize,
        texts: &T,
        rules: Rules,
        side: usize,
        except: usize,
    ) -> bool {
        let others = texts.sides().without(side).without(except);
        let block = &self.list[at];
        others
            .iter()
            .all(|other| block.are_equal(texts, rules, side, other))
    }

    /// Take all the blocks out, for [`put_above`](Self::put_above).
    pub fn take(&mut self) -> Vec<Block> {
        self.reshape(core::mem::take)
    }

    /// Put `above` above the blocks that are here. These are from a part of each
    /// text that starts at a line of `starts`, or at the top if that is zero,
    /// and had that line as line one.
    pub fn put_above(&mut self, above: Vec<Block>, starts: [LineNr; MAX_SIDES]) {
        self.reshape(|list| {
            for block in &mut *list {
                for (span, start) in block.spans.iter_mut().zip(starts) {
                    if start > LineNr::ZERO {
                        span.first += start - LineNr::ONE;
                    }
                }
            }
            list.splice(0..0, above);
        });
    }
}
