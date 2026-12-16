//! Making a part of the line as wide as it should be: a group when it is
//! closed, and the whole line at the end.
//!
//! `%<` and `%=` only count for the innermost group around them. What was read
//! points into the text, and is moved along with it.

#![forbid(unsafe_code)]

use crate::Host;
use crate::items::{Entry, Kind};

/// Where to fill up something that has no `%=`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Padding {
    /// Nowhere.
    None,
    /// In front.
    Left,
    /// Behind.
    Right,
}

/// The end of the text from some place on, and what was read for it.
#[derive(Debug)]
pub(crate) struct Stretch<'a> {
    pub(crate) text: &'a mut Vec<u8>,
    /// Where in `text` it starts.
    pub(crate) from: usize,
    pub(crate) entries: &'a mut Vec<Entry>,
    /// The first of `entries` that belongs to it.
    pub(crate) first: usize,
    pub(crate) fill: &'a [u8],
    /// How many cells it takes.
    pub(crate) width: &'a mut usize,
}

impl Stretch<'_> {
    /// Cut it to `max` cells, at its `%<` or else in front. Half of a wide
    /// character may go, so that it is filled up to `min` then.
    pub(crate) fn cut(&mut self, min: usize, max: usize, host: &impl Host) {
        let entries = &self.entries[self.first..];
        let mark = entries
            .iter()
            .position(|entry| matches!(entry.kind, Kind::CutHere))
            .unwrap_or(0);
        let at = entries.get(mark).map_or(self.from, |entry| entry.start);
        let at = at.min(self.text.len());

        // Both sides are measured: the mark can split a character, whose parts
        // take more room than it did.
        let before = host.width(&self.text[self.from..at]);
        if before >= max {
            self.cut_end(max, host);
        } else {
            let mut rest = host.width(&self.text[at..]);
            let mut end = at;
            while before + rest >= max {
                let (cells, bytes) = host.first_char(&self.text[end..]);
                rest -= cells;
                end += bytes;
            }
            *self.width = before + rest;
            self.text.splice(at..end, *b"<");
            for entry in &mut self.entries[self.first + mark..] {
                entry.start = if entry.start >= end {
                    entry.start + 1 - (end - at)
                } else {
                    at
                };
            }
        }

        // The mark.
        *self.width += 1;
        while *self.width < min.min(max) {
            self.text.extend_from_slice(self.fill);
            *self.width += 1;
        }
    }

    /// Keep what fits in front of a `>` in `max` cells.
    fn cut_end(&mut self, max: usize, host: &impl Host) {
        let mut at = self.from;
        *self.width = 0;
        loop {
            let (cells, bytes) = host.first_char(&self.text[at..]);
            if *self.width + cells >= max {
                break;
            }
            *self.width += cells;
            at += bytes;
        }
        self.text.truncate(at);
        self.text.push(b'>');
        let gone = self.entries[self.first..]
            .iter()
            .position(|entry| entry.start > at);
        if let Some(gone) = gone {
            self.entries.truncate(self.first + gone);
        }
    }

    /// Widen it to `target` cells, by dividing what is missing over its `%=`s
    /// or else with `padding`. The text does not get longer than `end`.
    pub(crate) fn widen(&mut self, target: usize, padding: Padding, end: usize) {
        let room = end.saturating_sub(self.text.len()) / self.fill.len();
        let added = (target - *self.width).min(room);
        let entries = &mut self.entries[self.first..];
        let mut left = entries
            .iter()
            .filter(|entry| matches!(entry.kind, Kind::Separator))
            .count();
        if let Some(share) = added.checked_div(left) {
            let mut moved = 0;
            for entry in entries {
                entry.start += moved;
                if matches!(entry.kind, Kind::Separator) {
                    left -= 1;
                    // The last one takes what the division left as well.
                    let cells = if left > 0 {
                        share
                    } else {
                        added - moved / self.fill.len()
                    };
                    let fill = self.fill.repeat(cells);
                    moved += fill.len();
                    self.text.splice(entry.start..entry.start, fill);
                }
            }
        } else {
            let fill = self.fill.repeat(added);
            match padding {
                Padding::None => return,
                Padding::Right => self.text.extend_from_slice(&fill),
                Padding::Left => {
                    for entry in entries {
                        entry.start += fill.len();
                    }
                    self.text.splice(self.from..self.from, fill);
                }
            }
        }
        *self.width += added;
    }
}
