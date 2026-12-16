//! What a diff answers, and how that becomes blocks.

use crate::Sides;
use crate::block::{Block, Blocks, Span};
use pos::LineNr;
use std::io::BufRead;

/// Lines of one text that are other lines in a second text.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    /// The lines of the first text.
    pub from: Span,
    /// What they are in the second.
    pub to: Span,
}

impl Hunk {
    /// Check that the lines have a number that can be.
    fn checked(from: Span, to: Span) -> Option<Self> {
        let is_sane = |span: Span| {
            let end = span.first.checked_add(span.count);
            span.first >= LineNr::ONE && end.is_some_and(|end| end <= MAX_LINE)
        };
        (is_sane(from) && is_sane(to)).then_some(Self { from, to })
    }

    /// Is this below `other` in both texts?
    fn is_below(self, other: Self) -> bool {
        self.from.first >= other.from.end() && self.to.first >= other.to.end()
    }
}

/// The highest line that a diff program may name. With this the numbers that are
/// made from those in a hunk stay far away from the highest there is.
const MAX_LINE: LineNr = LineNr::new(1 << 27);

/// Where [`Blocks::merge`] is.
#[derive(Debug)]
struct Walk {
    at: usize,
    /// Does the block `at` have the lines of the second text yet?
    is_filled: bool,
}

impl Walk {
    fn step(&mut self, list: &mut [Block], from: usize, to: usize) {
        if !self.is_filled {
            copy_span(list, self.at, from, to);
        }
        self.at += 1;
        self.is_filled = false;
    }
}

/// `to` is the same as `from` in the block `at`, so it has the lines there that
/// are as far below the block before it.
fn copy_span(list: &mut [Block], at: usize, from: usize, to: usize) {
    let ahead = match at.checked_sub(1) {
        Some(before) => list[before][from].end() - list[before][to].end(),
        None => 0,
    };
    let span = list[at][from];
    list[at][to] = Span {
        first: span.first - ahead,
        count: span.count,
    };
}

impl Blocks {
    /// Add what is different between the texts `from` and `to`. The sides
    /// between these were added before, or have no text.
    pub fn merge(
        &mut self,
        sides: Sides,
        from: usize,
        to: usize,
        hunks: impl IntoIterator<Item = Hunk>,
    ) {
        let mut walk = Walk {
            at: 0,
            is_filled: false,
        };
        self.reshape(|list| {
            for hunk in hunks {
                merge_hunk(list, sides, &mut walk, from, to, hunk);
            }
            while walk.at < list.len() {
                walk.step(list, from, to);
            }
        });
    }
}

fn merge_hunk(
    list: &mut Vec<Block>,
    sides: Sides,
    walk: &mut Walk,
    from: usize,
    to: usize,
    hunk: Hunk,
) {
    while list
        .get(walk.at)
        .is_some_and(|block| hunk.from.first > block[from].end())
    {
        walk.step(list, from, to);
    }

    let at = walk.at;
    let reaches = |block: &Block| hunk.from.end() >= block[from].first;
    walk.is_filled = match list.get(at).filter(|block| reaches(block)) {
        None => {
            let mut block = Block::default();
            block[from] = hunk.from;
            block[to] = hunk.to;
            list.insert(at, block);
            for side in sides.iter().filter(|side| (from + 1..to).contains(side)) {
                copy_span(list, at, from, side);
            }
            true
        }
        Some(_) => {
            widen(list, sides, walk, from, to, hunk);
            true
        }
    };
}

/// Make the block where `walk` is, and all others that `hunk` reaches, one block
/// that has the hunk in it.
fn widen(list: &mut Vec<Block>, sides: Sides, walk: &Walk, from: usize, to: usize, hunk: Hunk) {
    let at = walk.at;
    let reached = list[at + 1..]
        .iter()
        .take_while(|next| hunk.from.end() >= next[from].first);
    let last = at + reached.count();
    let between = || sides.iter().filter(|side| (from..to).contains(side));

    let block = &mut list[at];
    let above = block[from].first - hunk.from.first;
    if above > 0 {
        // It starts above the block, so there are lines in all the texts that
        // are not in the block yet.
        for side in between() {
            block[side].first -= above;
            block[side].count += above;
        }
        block[to] = hunk.to;
    } else if !walk.is_filled {
        block[to] = Span {
            first: hunk.to.first + above,
            count: hunk.to.count - above,
        };
    } else {
        // There was a hunk in this block before.
        let covered = hunk.from.count.min(block[from].end() - hunk.from.first);
        block[to].count += hunk.to.count - covered;
        block[to].count += (hunk.to.end() - block[to].end()).max(0);
    }

    // The last block may be the one that has just changed.
    let last_spans = list[last].spans();
    let below = hunk.from.end() - last_spans[from].end();
    let block = &mut list[at];
    if below < 0 && (!walk.is_filled || at != last) {
        block[to].count -= below;
    }
    for side in between() {
        block[side].count = last_spans[side].end() - block[side].first + below.max(0);
    }
    list.drain(at + 1..=last);
}

/// How a diff program writes what it has found.
#[derive(Copy, Clone, Debug)]
enum Style {
    /// `2,4c2,4`.
    Plain,
    /// `@@ -2,3 +2,3 @@`.
    Unified,
}

/// The hunks in the output of a diff program: that of `diff` without options, or
/// a unified diff. Lines that start no hunk are passed over, and so are hunks
/// that are not below the one before them.
pub fn read_hunks(output: impl BufRead) -> impl Iterator<Item = Hunk> {
    let mut output = output;
    let mut style = None;
    let mut last: Option<Hunk> = None;
    core::iter::from_fn(move || {
        loop {
            let mut line = next_line(&mut output)?;
            if style.is_none() {
                if line.starts_with(b"--- ") {
                    // The names of the files, before the first hunk.
                    if !next_line(&mut output)?.starts_with(b"+++ ") {
                        continue;
                    }
                    line = next_line(&mut output)?;
                } else if line.first().is_some_and(u8::is_ascii_digit) {
                    style = Some(Style::Plain);
                }
                if line.starts_with(b"@@ ") {
                    style = Some(Style::Unified);
                }
            }
            let hunk = match style {
                None => None,
                Some(Style::Plain) => parse_plain(&line),
                Some(Style::Unified) => parse_unified(&line),
            };
            if let Some(hunk) = hunk
                && last.is_none_or(|last| hunk.is_below(last))
            {
                last = Some(hunk);
                return last;
            }
        }
    })
}

/// The next line of the output. An error ends it too.
fn next_line(output: &mut impl BufRead) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    output
        .read_until(b'\n', &mut line)
        .is_ok_and(|len| len > 0)
        .then_some(line)
}

/// Take a number from the start of `text`. No digits are a zero, too many are
/// the highest number there is.
fn take_number(text: &mut &[u8]) -> i32 {
    let digits = text.iter().take_while(|byte| byte.is_ascii_digit()).count();
    let (number, rest) = text.split_at(digits);
    *text = rest;
    number.iter().fold(0i32, |number, digit| {
        number
            .saturating_mul(10)
            .saturating_add(i32::from(digit - b'0'))
    })
}

/// Take `,` and a number from the start of `text`.
fn take_second_number(text: &mut &[u8]) -> Option<i32> {
    *text = text.strip_prefix(b",")?;
    Some(take_number(text))
}

/// `{first}[,{last}]{a, c or d}{first}[,{last}]`. With `a` the lines are added
/// after the first one, so there are none in the first text. With `d` there are
/// none in the second.
fn parse_plain(mut line: &[u8]) -> Option<Hunk> {
    let take_lines = |line: &mut &[u8]| {
        let first = take_number(line);
        (first, take_second_number(line).unwrap_or(first))
    };
    let from = take_lines(&mut line);
    let (&kind, mut line) = line.split_first()?;
    let to = take_lines(&mut line);
    let span = |(first, last): (i32, i32), is_empty: bool| {
        let span = if is_empty {
            (first.checked_add(1)?, 0)
        } else {
            (first, (last - first).checked_add(1)?)
        };
        (first <= last).then_some(Span {
            first: LineNr::new(span.0),
            count: span.1,
        })
    };
    if !matches!(kind, b'a' | b'c' | b'd') {
        return None;
    }
    Hunk::checked(span(from, kind == b'a')?, span(to, kind == b'd')?)
}

/// `@@ -{first}[,{count}] +{first}[,{count}] @@`. When there are no lines, the
/// first one is that above.
fn parse_unified(line: &[u8]) -> Option<Hunk> {
    let mut line = line.strip_prefix(b"@@ -")?;
    let take_span = |line: &mut &[u8]| {
        let first = take_number(line);
        let count = take_second_number(line).unwrap_or(1);
        let first = first.checked_add(i32::from(count == 0))?;
        Some(Span {
            first: LineNr::new(first),
            count,
        })
    };
    let from = take_span(&mut line)?;
    let mut line = line.strip_prefix(b" +")?;
    let mut to = take_span(&mut line)?;
    // `+0,0` when there is nothing in the text.
    to.first = to.first.max(LineNr::ONE);
    Hunk::checked(from, to)
}
