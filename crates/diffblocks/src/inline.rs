//! What has changed inside lines.

use crate::block::{Block, Blocks};
use crate::rules::{byte_at, white_len};
use crate::token::{Token, Tokens};
use crate::{Engine, EngineError, MAX_SIDES, Rules, Sides, Texts};
use pos::{ColNr, LineNr};
use unicode::CLASS_WORD;

/// How to look for what has changed inside lines.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Inline {
    /// Do not.
    None,
    /// From the first difference to the last.
    Simple,
    /// Compare the characters.
    Chars,
    /// Compare the words.
    Words,
}

/// More bytes than this between two words are not taken for part of a change.
const WORD_GAP: usize = 5;

/// A place in the lines of a block.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
struct Place {
    /// The offset of the line.
    line: i32,
    col: ColNr,
}

impl Place {
    /// Below all the lines.
    const BELOW: Self = Self {
        line: i32::MAX,
        col: ColNr::MAX,
    };
}

/// Text that differs: from where to where that is in each of the texts. A text
/// that has nothing there, or no lines in the block, has it below all its lines.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Change([(Place, Place); MAX_SIDES]);

/// What has changed in one line.
///
/// This has the number of a block, and answers nothing any more when that is not
/// right. So it can be kept while the blocks may change.
#[derive(Copy, Clone, Debug, Default)]
pub struct LineChanges {
    side: usize,
    /// The offset of the line in the block.
    line: i32,
    found: Found,
}

#[derive(Copy, Clone, Debug, Default)]
enum Found {
    #[default]
    Nothing,
    /// From the first difference to the last.
    Simple(Range),
    /// `count` changes of a block, from `first`.
    In {
        shape: u32,
        block: usize,
        first: usize,
        count: usize,
    },
}

/// Columns of a line.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Range {
    /// The first column.
    pub start: ColNr,
    /// The column after the last one.
    pub end: ColNr,
    /// Do other texts have nothing here? With [`Inline::Simple`] this is not
    /// known, and false.
    pub is_added: bool,
}

impl Range {
    /// Nothing, after all columns.
    const NOWHERE: Self = Self {
        start: ColNr::MAX,
        end: ColNr::MAX,
        is_added: false,
    };
}

impl LineChanges {
    /// How many changes there are.
    pub fn len(&self) -> usize {
        match self.found {
            Found::Nothing => 0,
            Found::Simple(_) => 1,
            Found::In { count, .. } => count,
        }
    }

    /// Are there no changes?
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Look up a change in the blocks that this comes from.
    fn get(&self, number: usize, blocks: &Blocks) -> Option<Change> {
        let Found::In {
            shape,
            block,
            first,
            count,
        } = self.found
        else {
            return None;
        };
        if number >= count || shape != blocks.shape() {
            return None;
        }
        let changes = blocks.list.get(block)?.changes.as_ref()?;
        changes.get(first + number).copied()
    }

    /// Where a change starts, in the line that it starts in. After all columns
    /// when the change is not there any more.
    pub fn start(&self, number: usize, blocks: &Blocks) -> ColNr {
        match self.found {
            Found::Simple(range) => range.start,
            _ => self
                .get(number, blocks)
                .map_or(ColNr::MAX, |change| change.0[self.side].0.col),
        }
    }

    /// What of the line is in a change. After all columns when the change is not
    /// there any more.
    pub fn range(&self, number: usize, blocks: &Blocks) -> Range {
        if let Found::Simple(range) = self.found {
            return range;
        }
        let Some(Change(sides)) = self.get(number, blocks) else {
            return Range::NOWHERE;
        };
        let (start, end) = sides[self.side];
        let mut others = (0..MAX_SIDES).filter(|&side| side != self.side);
        Range {
            start: if start.line < self.line {
                ColNr::ZERO
            } else {
                start.col
            },
            end: if end.line > self.line {
                ColNr::MAX
            } else {
                end.col
            },
            is_added: others.all(|side| sides[side].0 == sides[side].1),
        }
    }
}

impl Blocks {
    /// Find what has changed inside a line that is [`Changed`], and whether all
    /// of the line was added.
    ///
    /// With [`Inline::Chars`] and [`Inline::Words`] this is remembered for the
    /// block, see [`forget_inside`](Self::forget_inside). An error is for the
    /// whole block, and only there the first time.
    ///
    /// [`Changed`]: crate::LineKind::Changed
    pub fn look_inside<T: Texts>(
        &mut self,
        texts: &T,
        rules: Rules,
        inline: Inline,
        engine: impl FnOnce() -> Engine,
        side: usize,
        lnum: LineNr,
    ) -> Result<(LineChanges, bool), EngineError> {
        let nothing = (LineChanges::default(), false);
        let Some(number) = self.list.iter().position(|block| lnum < block[side].end()) else {
            return Ok(nothing);
        };
        let shape = self.shape();
        let block = &mut self.list[number];
        if !block.is_sane(texts) {
            return Ok(nothing);
        }
        let line = lnum - block[side].first;
        let words = match inline {
            Inline::None | Inline::Simple => {
                let (range, is_added) =
                    look_simply(block, texts, rules, inline == Inline::Simple, side, lnum);
                let found = Found::Simple(range);
                return Ok((LineChanges { side, line, found }, is_added));
            }
            Inline::Chars => false,
            Inline::Words => true,
        };

        if block.changes.is_none() {
            let changes = compare(block, texts, rules, words, &engine());
            block.changes = Some(changes.as_ref().map_or(Vec::new(), Clone::clone));
            changes?;
        }
        let changes = block.changes.as_deref().unwrap_or_default();
        // A change can go on over several lines. This line has a part of them.
        let is_part = |change: &&Change| change.0[side].1.line >= line;
        let first = changes.iter().position(|change| is_part(&change));
        let first = first.unwrap_or(changes.len());
        let count = changes[first..]
            .iter()
            .take_while(|change| change.0[side].0.line <= line)
            .filter(is_part)
            .count();
        let found = Found::In {
            shape,
            block: number,
            first,
            count,
        };

        // Only lines at the end can be lines that the others do not have.
        let is_added = count == 1
            && first + count == changes.len()
            && is_whole_line(&changes[first], texts, side, line, lnum);
        Ok((LineChanges { side, line, found }, is_added))
    }

    /// Forget what has changed inside the lines of the block at a line, as that
    /// line is not the same any more.
    pub fn forget_inside(&mut self, side: usize, lnum: LineNr) {
        let mut blocks = self.list.iter_mut();
        if let Some(block) = blocks.find(|block| lnum <= block[side].end()) {
            block.changes = None;
        }
    }
}

/// Does no other text have what is in the last change, and is that all of the
/// line?
fn is_whole_line<T: Texts>(
    change: &Change,
    texts: &T,
    side: usize,
    line: i32,
    lnum: LineNr,
) -> bool {
    let mut others = texts.sides().without(side).iter();
    let start = change.0[side].0;
    others.all(|other| change.0[other].0.line == i32::MAX)
        // White space at the start may be ignored, and is not in a change then.
        && (start.line != line
            || texts.with_line(side, lnum, |text| start.col.as_usize() <= white_len(text)))
}

/// Find the first and the last difference in a line, with `has_range`, and
/// whether no other text has the line. With more than two texts this is from the
/// first to the last of all of them.
fn look_simply<T: Texts>(
    block: &Block,
    texts: &T,
    rules: Rules,
    has_range: bool,
    side: usize,
    lnum: LineNr,
) -> (Range, bool) {
    let offset = lnum - block[side].first;
    let (mut start, mut end) = (None, 0);
    let others = texts.sides().without(side);
    let others: Vec<usize> = others
        .iter()
        .filter(|&other| offset < block[other].count)
        .collect();
    if has_range && !others.is_empty() {
        texts.with_line(side, lnum, |line| {
            for &other in &others {
                texts.with_line(other, block[other].first + offset, |other| {
                    let (at, at_other) = rules.first_difference(line, other);
                    let from = start.map_or(at, |start: usize| start.min(at));
                    start = Some(from);
                    if byte_at(line, at) != 0 || byte_at(other, at_other) != 0 {
                        end = rules
                            .end_of_difference(line, other, from, at_other)
                            .max(end);
                    }
                });
            }
        });
    }
    let range = Range {
        start: start.map_or(ColNr::MAX, ColNr::from_index),
        end: ColNr::from_index(end),
        is_added: false,
    };
    (range, others.is_empty())
}

/// Compare the characters or words in the lines of a block.
fn compare<T: Texts>(
    block: &Block,
    texts: &T,
    rules: Rules,
    words: bool,
    engine: &Engine,
) -> Result<Vec<Change>, EngineError> {
    let sides = texts.sides();
    let sides = Sides::from_fn(|side| sides.contains(side) && block[side].count != 0);
    let mut tokens: [Tokens; MAX_SIDES] = Default::default();
    let Some(base) = sides.iter().next() else {
        return Ok(Vec::new());
    };
    // All the texts are split in the same way.
    let word_set = words.then(|| texts.words(base));

    let mut parts = Blocks::default();
    for side in sides.iter() {
        let lines = block[side];
        for (offset, lnum) in (0..).zip(lines.first.up_to(lines.end())) {
            texts.with_line(side, lnum, |line| {
                tokens[side].add(line, offset, rules, word_set.as_ref());
            });
        }
        if side != base {
            let hunks = engine.hunks(rules, &tokens[base].text, &tokens[side].text)?;
            parts.merge(sides, base, side, hunks);
        }
    }

    match &word_set {
        Some(word_set) => {
            let is_word_in = |token: &Token, gap: core::ops::Range<usize>| {
                texts.with_line(base, block[base].first + token.line, |line| {
                    let end = gap.end.min(line.len());
                    (gap.start..end).any(|at| word_set.class_at(&line[at..]) == CLASS_WORD)
                })
            };
            join_words(&mut parts.list, &tokens, base, is_word_in);
        }
        None => join_chars(&mut parts.list, &tokens, base),
    }
    Ok(parts
        .iter()
        .map(|part| change_of(part, sides, &tokens))
        .collect())
}

/// Join parts where there is little between them that is not a change: no more
/// than three characters, and four times as much changed.
fn join_chars(parts: &mut Vec<Block>, tokens: &[Tokens; MAX_SIDES], base: usize) {
    for _ in 0..4 {
        let mut is_refused = false;
        let has_joined = join(parts, &tokens[base].list, base, 0, |part, next, _, _| {
            let gap = next[base].first - part[base].end();
            if gap > 3 {
                return false;
            }
            let changed = (0..MAX_SIDES).map(|side| part[side].count + next[side].count);
            let is_small = changed.max().unwrap_or(0) >= gap * 4;
            is_refused |= !is_small;
            is_small
        });
        // Joined parts are longer, so there can be more to join.
        if !has_joined || !is_refused {
            break;
        }
    }
}

/// Join parts where there is little between them: some characters that are not in
/// a word, and at least twice as much changed.
fn join_words(
    parts: &mut Vec<Block>,
    tokens: &[Tokens; MAX_SIDES],
    base: usize,
    is_word_in: impl Fn(&Token, core::ops::Range<usize>) -> bool,
) {
    for _ in 0..4 {
        join(
            parts,
            &tokens[base].list,
            base,
            1,
            |part, next, last, first| {
                let gap = last.end()..first.start;
                if gap.is_empty() || gap.len() > WORD_GAP || is_word_in(last, gap.clone()) {
                    return false;
                }
                let len_in = |part: &Block, side: usize| -> usize {
                    let lines = part[side];
                    let tokens = &tokens[side].list;
                    let numbers = lines.first.up_to(lines.end());
                    numbers
                        .filter_map(|number| tokens.get(number.index()))
                        .map(|token| token.len)
                        .sum()
                };
                let changed: usize = (0..MAX_SIDES)
                    .map(|side| len_in(part, side) + len_in(next, side))
                    .sum();
                changed >= gap.len() * 2
            },
        );
    }
}

/// Join each part with the next one if `is_wanted`. That gets both parts, the
/// token `back` before the one that follows the first part, and the first token
/// of the second part. When these are in different lines, or not there, the parts
/// stay apart. Answers whether any were joined.
fn join(
    parts: &mut Vec<Block>,
    tokens: &[Token],
    base: usize,
    back: usize,
    mut is_wanted: impl FnMut(&Block, &Block, &Token, &Token) -> bool,
) -> bool {
    let before = parts.len();
    let mut at = 0;
    while let Some([part, next]) = parts.get(at..at + 2) {
        let after = part[base].end().index();
        let first = tokens.get(next[base].first.index());
        // Nothing follows the last token.
        let last = after.checked_sub(back).filter(|_| after < tokens.len());
        let is_joined = last
            .and_then(|last| tokens.get(last))
            .zip(first)
            .is_some_and(|(last, first)| {
                last.line == first.line && is_wanted(part, next, last, first)
            });
        if !is_joined {
            at += 1;
            continue;
        }
        let next = parts.remove(at + 1);
        for side in 0..MAX_SIDES {
            parts[at][side].count = next[side].end() - parts[at][side].first;
        }
    }
    parts.len() != before
}

/// Where a part is in the lines.
fn change_of(part: &Block, sides: Sides, tokens: &[Tokens; MAX_SIDES]) -> Change {
    let mut change = Change([(Place::BELOW, Place::BELOW); MAX_SIDES]);
    for side in sides.iter() {
        let lines = part[side];
        let token = |lnum: LineNr| tokens[side].list.get(lnum.index());
        let start = token(lines.first).map_or(Place::BELOW, |token| Place {
            line: token.line,
            col: ColNr::from_index(token.start),
        });
        let end = match lines.count {
            0 => start,
            _ => token(lines.end() - 1).map_or(Place::BELOW, |token| Place {
                line: token.line,
                col: ColNr::from_index(token.end()),
            }),
        };
        change.0[side] = (start, end);
    }
    change
}
