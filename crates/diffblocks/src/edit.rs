//! Keeping the blocks in step with a text that is edited.

use crate::block::{Block, Blocks};
use crate::{Rules, Texts};
use pos::LineNr;

/// A change of the lines of a text.
#[derive(Copy, Clone, Debug)]
pub struct Edit {
    /// The first line that was changed.
    pub first: LineNr,
    /// The last one, or [`LineNr::MAX`] when lines were inserted above `first`
    /// and nothing else.
    pub last: LineNr,
    /// How many lines were inserted, when `last` is [`LineNr::MAX`].
    pub amount: i32,
    /// How many lines the text got longer, or shorter when negative, for other
    /// changes.
    pub amount_after: i32,
}

impl Edit {
    /// How many lines were inserted, and how many were deleted.
    fn counts(self) -> (i32, i32) {
        if self.last == LineNr::MAX {
            (self.amount, 0)
        } else {
            (self.amount_after.max(0), -self.amount_after.min(0))
        }
    }
}

/// What of an [`Edit`] is not in the blocks yet.
#[derive(Debug)]
struct Rest {
    inserted: i32,
    deleted: i32,
    /// The first line that was deleted.
    deleted_from: LineNr,
}

impl Blocks {
    /// Change only the line numbers, for who takes care of the blocks itself.
    pub fn move_lines<T: Texts>(&mut self, texts: &T, side: usize, edit: Edit) {
        for block in &mut self.list {
            if block[side].first > edit.last && block[side].end() >= edit.first {
                block[side].first += edit.amount_after;
            }
        }
        self.drop_empty(texts);
    }

    /// Lines of `side` were changed, in `texts` that is already so. What was
    /// changed becomes part of a block, or a new one.
    pub fn change_lines<T: Texts>(&mut self, texts: &T, rules: Rules, side: usize, edit: Edit) {
        let (inserted, deleted) = edit.counts();
        let mut rest = Rest {
            inserted,
            deleted,
            deleted_from: edit.first,
        };

        let mut at = 0;
        // Blocks above this one do not matter any more, but for the last one.
        let mut above: Option<usize> = None;
        loop {
            let is_below = self.list.get(at).is_none_or(|block| {
                block[side].first - 1 > edit.last
                    || edit.last == LineNr::MAX && block[side].first > edit.first
            });
            let is_free = above.is_none_or(|above| self.list[above][side].end() < edit.first);
            if is_below && is_free {
                let block = new_block(
                    texts,
                    above.map(|above| &self.list[above]),
                    side,
                    edit.first,
                    &rest,
                );
                self.list.insert(at, block);
                self.set_reshaped();
                at += 1;
            }

            let next = self.list.get(at + 1).map(|next| next[side].first);
            let Some(block) = self.list.get_mut(at) else {
                break;
            };
            if block[side].end() >= edit.first {
                let slack = i32::from(rest.deleted + rest.inserted != 0);
                if block[side].first - slack > edit.last {
                    if edit.amount_after == 0 {
                        break;
                    }
                    block[side].first += edit.amount_after;
                } else if rest.apply(texts, block, side, edit, next) {
                    block.trim(texts, rules);
                }
            }

            match above {
                Some(above)
                    if !self.list[at].is_aligned
                        && self.list[above][side].end() == self.list[at][side].first =>
                {
                    let block = self.list.remove(at);
                    self.set_reshaped();
                    for side in texts.sides().iter() {
                        self.list[above][side].count += block[side].count;
                    }
                }
                _ => {
                    above = Some(at);
                    at += 1;
                }
            }
        }
        self.drop_empty(texts);
    }

    /// Take away the blocks where no text has lines.
    fn drop_empty<T: Texts>(&mut self, texts: &T) {
        let sides = texts.sides();
        self.reshape(|list| list.retain(|block| sides.iter().any(|side| block[side].count != 0)));
    }
}

/// A block for an edit that touches no other. `above` is the block above it.
fn new_block<T: Texts>(
    texts: &T,
    above: Option<&Block>,
    side: usize,
    first: LineNr,
    rest: &Rest,
) -> Block {
    let mut block = Block::default();
    block[side].first = first;
    block[side].count = rest.inserted;
    for other in texts.sides().without(side).iter() {
        // The texts are the same since the block above.
        let ahead = above.map_or(0, |above| above[other].end() - above[side].end());
        block[other].first = first + ahead;
        block[other].count = rest.deleted;
    }
    block
}

impl Rest {
    /// Apply this to a block that the edit touches. `next` is where the next
    /// block starts. True when lines at the start or end of the block may be
    /// the same now.
    fn apply<T: Texts>(
        &mut self,
        texts: &T,
        block: &mut Block,
        side: usize,
        edit: Edit,
        next: Option<LineNr>,
    ) -> bool {
        let lines = block[side];
        // Below zero when lines were changed as well, and more of those are above
        // this block than were deleted.
        if self.deleted <= 0 {
            if lines.first > edit.first {
                block[side].first += self.inserted;
                return false;
            }
            block[side].count += self.inserted;
            return true;
        }

        let last = lines.end() - 1;
        // When lines of the next block are deleted as well, only those above it
        // are for this block.
        let next = next.filter(|&next| next - 1 <= edit.last);
        // How many lines above the block and around it are deleted. The other
        // texts still have these, so there they are in the block now.
        let (mut above, around);
        above = 0;
        if lines.first >= edit.first {
            if last <= edit.last {
                // The whole block.
                around = self.take_until(next) - lines.count;
                block[side].count = 0;
            } else {
                // The start of it.
                above = lines.first - self.deleted_from;
                around = above;
                block[side].count -= edit.last + 1 - lines.first;
            }
            block[side].first = edit.first;
        } else if last < edit.last {
            // The end of it.
            block[side].count -= last + 1 - self.deleted_from;
            around = match next {
                Some(next) => {
                    self.take_until(Some(next));
                    next - 1 - last
                }
                None => edit.last - last,
            };
        } else {
            // Lines in the middle.
            around = 0;
            block[side].count -= self.deleted;
        }
        for other in texts.sides().without(side).iter() {
            block[other].first = (block[other].first - above).max(LineNr::ONE);
            block[other].count += around;
        }
        // With the whole block gone nothing is left to compare.
        lines.first < edit.first && last < edit.last
            || lines.first >= edit.first && last > edit.last
    }

    /// Take the lines above `next` from those that are deleted, or all of them.
    /// Answers how many.
    fn take_until(&mut self, next: Option<LineNr>) -> i32 {
        match next {
            None => self.deleted,
            Some(next) => {
                let taken = next - self.deleted_from;
                self.deleted -= taken;
                self.deleted_from = next;
                taken
            }
        }
    }
}

impl Block {
    /// Take lines off the start and the end that are the same in all the texts.
    /// An edit may have made them so.
    fn trim<T: Texts>(&mut self, texts: &T, rules: Rules) {
        let Some(first_side) = texts.sides().iter().next() else {
            return;
        };
        if !self.is_sane(texts) {
            return;
        }
        for from_end in [false, true] {
            let lnum_in = |block: &Self, side: usize| {
                let lines = block[side];
                let lnum = if from_end {
                    lines.end() - 1
                } else {
                    lines.first
                };
                (lines.count > 0).then_some(lnum)
            };
            while let Some(lnum) = lnum_in(self, first_side) {
                let others = texts.sides().without(first_side);
                let is_same = texts.with_line(first_side, lnum, |line| {
                    others.iter().all(|side| {
                        lnum_in(self, side).is_some_and(|lnum| {
                            texts.with_line(side, lnum, |other| rules.are_equal(line, other))
                        })
                    })
                });
                if !is_same {
                    break;
                }
                for side in texts.sides().iter() {
                    self[side].count -= 1;
                    if !from_end {
                        self[side].first += 1;
                    }
                }
            }
        }
    }
}
