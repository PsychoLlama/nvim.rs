//! A rectangle of cells.
//!
//! Derived from Neovim's `src/nvim/grid.c`. Copyright Neovim contributors;
//! see `LICENSE.txt`.

use core::ops::Range;

use cells::Glyph;
use pos::ColNr;

use crate::{Attr, SPACE, UNSHOWN};

/// A rectangle of cells.
///
/// Positions are a row and a column of it, from 0. One outside it panics.
#[derive(Debug, Default)]
pub struct Grid {
    glyphs: Vec<Glyph>,
    attrs: Vec<Attr>,
    vcols: Vec<ColNr>,
    /// Where each row starts in the three above. Scrolling whole rows moves
    /// these and no cells.
    starts: Vec<usize>,
    rows: usize,
    cols: usize,
}

/// Whether blanks put into a grid are on show.
#[derive(Debug, PartialEq, Eq)]
pub enum Blank {
    /// They are: the place is known to be blank already, with no attributes.
    Shown,
    /// They are not, and drawing a blank there is a change.
    Unshown,
}

impl Blank {
    fn attr(&self) -> Attr {
        match self {
            Blank::Shown => 0,
            Blank::Unshown => UNSHOWN,
        }
    }
}

/// Some cells of one row, to look at.
#[derive(Debug)]
pub struct Cells<'a> {
    /// What each holds.
    pub glyphs: &'a [Glyph],
    /// The attributes of each, as long as `glyphs`.
    pub attrs: &'a [Attr],
}

/// Some cells of one row, to write to. All as long as each other.
#[derive(Debug)]
pub(crate) struct CellsMut<'a> {
    pub(crate) glyphs: &'a mut [Glyph],
    pub(crate) attrs: &'a mut [Attr],
    pub(crate) vcols: &'a mut [ColNr],
}

impl Grid {
    /// A grid with no size and no cells.
    pub const fn empty() -> Grid {
        Grid {
            glyphs: Vec::new(),
            attrs: Vec::new(),
            vcols: Vec::new(),
            starts: Vec::new(),
            rows: 0,
            cols: 0,
        }
    }

    /// How many rows it was last given. [`free`](Grid::free) keeps it.
    #[inline]
    pub fn rows(&self) -> usize {
        self.rows
    }

    /// How many columns it was last given. [`free`](Grid::free) keeps it.
    #[inline]
    pub fn cols(&self) -> usize {
        self.cols
    }

    /// Whether it has any cells.
    #[inline]
    pub fn is_allocated(&self) -> bool {
        !self.glyphs.is_empty()
    }

    /// Give it new cells, `rows` by `cols` of them, all blank.
    ///
    /// With `keep`, the old contents stay as far as they fit.
    pub fn resize(&mut self, rows: usize, cols: usize, keep: bool, blank: Blank) {
        let count = rows * cols;
        let mut new = Grid {
            glyphs: vec![SPACE; count],
            attrs: vec![blank.attr(); count],
            vcols: vec![ColNr::NONE; count],
            starts: (0..rows).map(|row| row * cols).collect(),
            rows,
            cols,
        };
        if keep && self.is_allocated() {
            let width = cols.min(self.cols);
            for row in 0..rows.min(self.rows) {
                let (to, from) = (new.span(row, 0..width), self.span(row, 0..width));
                new.glyphs[to.clone()].copy_from_slice(&self.glyphs[from.clone()]);
                new.attrs[to.clone()].copy_from_slice(&self.attrs[from.clone()]);
                new.vcols[to].copy_from_slice(&self.vcols[from]);
            }
        }
        *self = new;
    }

    /// Give the cells up. The size stays what it was.
    pub fn free(&mut self) {
        *self = Grid {
            rows: self.rows,
            cols: self.cols,
            ..Grid::empty()
        };
    }

    /// Where `cols` of `row` are in the three vectors.
    #[inline]
    fn span(&self, row: usize, cols: Range<usize>) -> Range<usize> {
        debug_assert!(cols.end <= self.cols, "columns of the grid");
        let start = self.starts[row];
        start + cols.start..start + cols.end
    }

    #[inline]
    fn index(&self, row: usize, col: usize) -> usize {
        debug_assert!(col < self.cols, "a column of the grid");
        self.starts[row] + col
    }

    /// What the cell holds.
    #[inline]
    pub fn glyph(&self, row: usize, col: usize) -> Glyph {
        self.glyphs[self.index(row, col)]
    }

    /// The cell's attributes.
    #[inline]
    pub fn attr(&self, row: usize, col: usize) -> Attr {
        self.attrs[self.index(row, col)]
    }

    /// The column of the text that the cell shows.
    #[inline]
    pub fn vcol(&self, row: usize, col: usize) -> ColNr {
        self.vcols[self.index(row, col)]
    }

    /// The cells at `cols` of `row`.
    #[inline]
    pub fn cells(&self, row: usize, cols: Range<usize>) -> Cells<'_> {
        let span = self.span(row, cols);
        Cells {
            glyphs: &self.glyphs[span.clone()],
            attrs: &self.attrs[span],
        }
    }

    #[inline]
    pub(crate) fn cells_mut(&mut self, row: usize, cols: Range<usize>) -> CellsMut<'_> {
        let span = self.span(row, cols);
        CellsMut {
            glyphs: &mut self.glyphs[span.clone()],
            attrs: &mut self.attrs[span.clone()],
            vcols: &mut self.vcols[span],
        }
    }

    /// Blank a whole row.
    pub fn clear_row(&mut self, row: usize, blank: Blank) {
        self.clear(row, 0..self.cols, blank);
    }

    fn clear(&mut self, row: usize, cols: Range<usize>, blank: Blank) {
        let cells = self.cells_mut(row, cols);
        cells.glyphs.fill(SPACE);
        cells.attrs.fill(blank.attr());
        cells.vcols.fill(ColNr::NONE);
    }

    /// Take it that nothing of the grid is on show any more.
    pub fn forget_shown(&mut self) {
        self.attrs.fill(UNSHOWN);
    }

    /// Take it that one cell is not on show any more.
    pub fn forget_shown_at(&mut self, row: usize, col: usize) {
        let at = self.index(row, col);
        self.attrs[at] = UNSHOWN;
    }

    /// Whether the first cell of `row` is not on show.
    pub fn is_unshown(&self, row: usize) -> bool {
        self.attr(row, 0) < 0
    }

    /// Move what is at `rows` and `cols` up by `count` rows. The rows left
    /// behind are blank and unshown.
    pub fn scroll_up(&mut self, rows: Range<usize>, cols: Range<usize>, count: usize) {
        let count = count.min(rows.len());
        if cols == (0..self.cols) {
            self.starts[rows.clone()].rotate_left(count);
        } else {
            for row in rows.start + count..rows.end {
                self.copy_row(row - count, row, cols.clone());
            }
        }
        for row in rows.end - count..rows.end {
            self.clear(row, cols.clone(), Blank::Unshown);
        }
    }

    /// Move what is at `rows` and `cols` down by `count` rows. The rows left
    /// behind are blank and unshown.
    pub fn scroll_down(&mut self, rows: Range<usize>, cols: Range<usize>, count: usize) {
        let count = count.min(rows.len());
        if cols == (0..self.cols) {
            self.starts[rows.clone()].rotate_right(count);
        } else {
            for row in (rows.start + count..rows.end).rev() {
                self.copy_row(row, row - count, cols.clone());
            }
        }
        for row in rows.start..rows.start + count {
            self.clear(row, cols.clone(), Blank::Unshown);
        }
    }

    fn copy_row(&mut self, to: usize, from: usize, cols: Range<usize>) {
        let (to, from) = (self.index(to, cols.start), self.span(from, cols));
        self.glyphs.copy_within(from.clone(), to);
        self.attrs.copy_within(from.clone(), to);
        self.vcols.copy_within(from, to);
    }
}
