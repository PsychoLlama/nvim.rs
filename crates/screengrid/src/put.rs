//! Putting a line into a grid and telling what that changed.
//!
//! Derived from Neovim's `src/nvim/grid.c`. Copyright Neovim contributors;
//! see `LICENSE.txt`.
//!
//! [`Grid::put`] looks at every cell of every line that is redrawn. Plain
//! loops here.

use core::ops::Range;

use cells::Glyph;
use pos::ColNr;

use crate::grid::CellsMut;
use crate::line::CUT_RIGHT;
use crate::{Attr, Grid, Line, SPACE, Span};

/// How to put a line into a grid.
#[derive(Debug)]
pub struct Put {
    /// The row it goes to.
    pub row: usize,
    /// The column of the grid that the line's first column goes to.
    pub left: usize,
    /// The columns of the line that count, as [`Grid::fit`] answered them.
    pub span: Span,
    /// The attributes of the blanks.
    pub blank_attr: Attr,
    /// The columns of the text that the blanks show.
    pub blank_vcols: Vcols,
    /// Take every column for a changed one.
    pub redraw_all: bool,
    /// Answer one run at most.
    pub in_one: bool,
}

/// The columns of a text that the blanks beside it show.
#[derive(Debug)]
pub enum Vcols {
    /// All the same one.
    All(ColNr),
    /// The ones after this, counted away from the text.
    After(ColNr),
}

/// Columns of a grid's row that changed.
#[derive(Debug, PartialEq, Eq)]
pub struct Run {
    /// The first one.
    pub start: usize,
    /// One past the last that has to be sent cell by cell.
    pub end: usize,
    /// From `end` to here all are blank, with [`Put::blank_attr`].
    pub clear_to: usize,
}

impl Grid {
    /// Make a span of `line` fit at column `left` of `row`.
    ///
    /// What is past the grid is cut off. If the span starts on the right half
    /// of a double-width character that the grid holds, it takes in the left
    /// half, which becomes a `>` or, where the span starts with blanks, one
    /// of those.
    ///
    /// The text can still be changed after this, before it is
    /// [`put`](Grid::put) there.
    pub fn fit(&self, row: usize, left: usize, mut span: Span, line: &mut Line) -> Span {
        let width = self.cols().saturating_sub(left);
        span.clip(width);
        let start = span.start();
        if start > 0 && start < width && self.glyph(row, left + start) == Glyph::EMPTY {
            span.extend_left();
            if !span.is_mirrored() {
                let half = left + start - 1;
                let (attr, vcol) = (self.attr(row, half), self.vcol(row, half));
                line.set(start - 1, CUT_RIGHT, attr, vcol);
            }
        }
        span
    }

    /// Copy a line into the grid, and answer which columns changed.
    ///
    /// That is one run, the second answer, unless the first is worth it:
    /// blanks to the left of the text, if there are a few columns between
    /// the changes.
    ///
    /// # Panics
    ///
    /// If the span does not [fit](Grid::fit).
    pub fn put(&mut self, line: &Line, put: &Put) -> [Option<Run>; 2] {
        let (text, blank) = (put.span.text(), put.span.blank());
        let mut row = self.cells_mut(put.row, put.left..self.cols());
        let mut changed = copy_text(line, &mut row, text.clone(), put.redraw_all);

        // A double-width character that lost its left half to the text.
        if changed.end == text.end
            && !changed.is_empty()
            && let Some(half) = row.glyphs.get_mut(text.end)
            && *half == Glyph::EMPTY
        {
            *half = SPACE;
            changed.end += 1;
        }
        // One that loses its left half to the blanks.
        let ends_in_half = row.glyphs.get(blank.end) == Some(&Glyph::EMPTY);
        let blank = blank.start..blank.end + usize::from(ends_in_half);
        let cleared = clear(&mut row, blank, put);

        let run = |start, end, clear_to| {
            Some(Run {
                start: put.left + start,
                end: put.left + end,
                clear_to: put.left + clear_to,
            })
        };
        if changed.is_empty() {
            if cleared.is_empty() {
                return [None, None];
            }
            return [None, run(cleared.start, cleared.start, cleared.end)];
        }
        if put.span.is_mirrored() && !cleared.is_empty() {
            // With few columns between them, a run of its own costs more than
            // it saves.
            if put.in_one || cleared.start + 5 >= changed.start {
                return [None, run(cleared.start, changed.end, changed.end)];
            }
            return [
                run(cleared.start, cleared.start, cleared.end),
                run(changed.start, changed.end, changed.end),
            ];
        }
        if cleared.end < changed.end {
            return [None, run(changed.start, changed.end, changed.end)];
        }
        [None, run(changed.start, text.end, cleared.end)]
    }
}

/// No columns, for the first change to set both ends of.
const NONE: Range<usize> = Range {
    start: usize::MAX,
    end: 0,
};

/// Whether the character at `col` of the line, which ends at `end`, is not
/// the one in the row. The second half of a double-width one counts.
#[inline]
fn differs(line: &Cols<'_>, row: &CellsMut<'_>, col: usize, all: bool) -> bool {
    let end = line.glyphs.len();
    col < end
        && (line.glyphs[col] != row.glyphs[col]
            || line.attrs[col] != row.attrs[col]
            || (col + 1 < end
                && line.glyphs[col + 1] == Glyph::EMPTY
                && row.glyphs[col + 1] != Glyph::EMPTY)
            || all)
}

/// The columns of a line up to the end of its text.
struct Cols<'a> {
    glyphs: &'a [Glyph],
    attrs: &'a [Attr],
    vcols: &'a [ColNr],
}

/// Copy `text` of the line into the row, as far as it is different, and
/// answer from where to where it was.
///
/// The columns of the text are copied everywhere: no one is shown them.
fn copy_text(line: &Line, row: &mut CellsMut<'_>, text: Range<usize>, all: bool) -> Range<usize> {
    let end = text.end;
    let line = Cols {
        glyphs: &line.glyphs()[..end],
        attrs: &line.attrs()[..end],
        vcols: &line.vcols()[..end],
    };
    let mut changed = NONE;
    let mut col = text.start;
    let mut redraw_next = differs(&line, row, col, all);
    while col < end {
        let is_wide = col + 1 < end && line.glyphs[col + 1] == Glyph::EMPTY;
        let next = col + 1 + usize::from(is_wide);
        let redraw = redraw_next;
        // Before this one is written, which can be over the next one's left
        // half.
        redraw_next = differs(&line, row, next, all);
        if redraw {
            changed.start = changed.start.min(col);
            changed.end = next;
            row.glyphs[col] = line.glyphs[col];
            row.attrs[col] = line.attrs[col];
            if is_wide {
                row.glyphs[col + 1] = Glyph::EMPTY;
                row.attrs[col + 1] = line.attrs[col];
            }
        }
        row.vcols[col] = line.vcols[col];
        if is_wide {
            row.vcols[col + 1] = line.vcols[col + 1];
        }
        col = next;
    }
    changed
}

/// Blank `cols` of the row and answer from where to where it was not.
fn clear(row: &mut CellsMut<'_>, cols: Range<usize>, put: &Put) -> Range<usize> {
    let vcols = &mut row.vcols[cols.clone()];
    match put.blank_vcols {
        Vcols::All(vcol) => vcols.fill(vcol),
        Vcols::After(mut vcol) => {
            let mut number = |cell: &mut ColNr| {
                vcol += 1;
                *cell = vcol;
            };
            if put.span.is_mirrored() {
                vcols.iter_mut().rev().for_each(&mut number);
            } else {
                vcols.iter_mut().for_each(&mut number);
            }
        }
    }
    let mut changed = NONE;
    let start = cols.start;
    let cells = row.glyphs[cols.clone()]
        .iter_mut()
        .zip(&mut row.attrs[cols]);
    for (at, (glyph, attr)) in cells.enumerate() {
        if *glyph != SPACE || *attr != put.blank_attr || put.redraw_all {
            (*glyph, *attr) = (SPACE, put.blank_attr);
            changed.start = changed.start.min(start + at);
            changed.end = start + at + 1;
        }
    }
    changed
}
