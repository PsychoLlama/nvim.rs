//! Splitting a block, so that lines that are alike are next to each other.

use crate::block::{Block, Blocks};
use crate::{Rules, Texts};
use linematch::Decision;

impl Blocks {
    /// Split a block so that lines that are alike are next to each other. That is
    /// done once for a block, when there are no more than `limit` lines in it in
    /// all the texts together: the work grows with the product of these numbers.
    pub fn align<T: Texts>(&mut self, at: usize, texts: &T, rules: Rules, limit: i32) {
        let sides = texts.sides();
        let block = &self.list[at];
        let counts = || sides.iter().map(|side| block[side].count);
        if block.is_aligned
            || counts().any(|count| count < 0)
            || counts().sum::<i32>() > limit
            || !block.is_sane(texts)
        {
            return;
        }

        let parts: Vec<(Vec<u8>, usize)> = sides
            .iter()
            .map(|side| {
                let mut text = Vec::new();
                let lines = block[side];
                for lnum in lines.first.up_to(lines.end()) {
                    texts.with_line(side, lnum, |line| rules.write_line(line, &mut text));
                }
                (text, usize::try_from(lines.count).expect("not negative"))
            })
            .collect();
        let (images, counts): (Vec<&[u8]>, Vec<usize>) = parts
            .iter()
            .map(|(text, count)| (text.as_slice(), *count))
            .unzip();
        let ignore_white = rules.ignore_white || rules.ignore_white_amount;
        let decisions = linematch::align(&images, &counts, ignore_white);
        self.split(at, &sides.iter().collect::<Vec<_>>(), &decisions);
    }

    /// Make a block of each run of equal `decisions`, which say what `sides` have
    /// a line.
    fn split(&mut self, at: usize, sides: &[usize], decisions: &[Decision]) {
        let mut next_lines = self.list[at].spans();
        for lines in &mut next_lines {
            lines.count = 0;
        }
        let parts: Vec<Block> = decisions
            .chunk_by(|one, other| one == other)
            .map(|run| {
                let height = i32::try_from(run.len()).expect("no more than the limit");
                let mut part = Block::aligned();
                for (number, &side) in sides.iter().enumerate() {
                    part[side] = next_lines[side];
                    if run[0].takes(number) {
                        part[side].count = height;
                        next_lines[side].first += height;
                    }
                }
                part
            })
            .collect();
        if parts.is_empty() {
            self.list[at].is_aligned = true;
        } else {
            self.reshape(|list| list.splice(at..=at, parts).for_each(drop));
        }
    }
}
