//! Making one line out of several grids.
//!
//! Derived from Neovim's `src/nvim/ui_compositor.c`. Copyright Neovim
//! contributors; licensed under the Apache License, Version 2.0, as recorded
//! in `LICENSE.txt`.

use core::ops::Range;

use cells::Glyph;

use screengrid::{Attr, Cells, SPACE};

/// Where on the screen a grid is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    /// The screen's row that its first row is at.
    pub row: i32,
    /// The screen's column that its first column is at.
    pub col: i32,
    /// How many rows it has.
    pub rows: i32,
    /// How many columns it has.
    pub cols: i32,
}

impl Area {
    /// Whether the cell of the screen is inside.
    #[inline]
    pub fn contains(&self, row: i32, col: i32) -> bool {
        self.has_row(row) && self.col <= col && col < self.col + self.cols
    }

    #[inline]
    fn has_row(&self, row: i32) -> bool {
        self.row <= row && row < self.row + self.rows
    }
}

/// The layer that shows at `col` of `row`, and the column it shows up to.
///
/// `layers` come with the bottom one first.
pub fn topmost<L>(
    layers: impl IntoIterator<Item = (L, Area)>,
    row: i32,
    col: i32,
) -> Option<(L, i32)> {
    let mut top = None;
    for (layer, area) in layers {
        if !area.has_row(row) {
            continue;
        }
        if area.contains(row, col) {
            top = Some((layer, area.col + area.cols));
        } else if area.col > col
            && let Some((_, until)) = &mut top
        {
            *until = area.col.min(*until);
        }
    }
    top
}

/// One line of the screen, made from the layers that show on it.
#[derive(Debug, Default)]
pub struct Flat {
    glyphs: Vec<Glyph>,
    attrs: Vec<Attr>,
}

/// Whether a line was begun one column further out than what is wanted, for
/// the other half of a double-width character that may be there.
#[derive(Debug)]
pub struct Edges {
    /// One column more to the left.
    pub left: bool,
    /// One column more to the right.
    pub right: bool,
}

impl Flat {
    /// A line with no columns.
    pub const fn empty() -> Flat {
        Flat {
            glyphs: Vec::new(),
            attrs: Vec::new(),
        }
    }

    /// Give it room for `width` columns.
    pub fn resize(&mut self, width: usize) {
        if self.glyphs.len() != width {
            self.glyphs = vec![Glyph::EMPTY; width];
            self.attrs = vec![0; width];
        }
    }

    /// The cells from `start` on.
    pub fn cells(&self, start: usize) -> Cells<'_> {
        Cells {
            glyphs: &self.glyphs[start..],
            attrs: &self.attrs[start..],
        }
    }

    /// Begin a line of `width` columns, those at the `edges` included.
    ///
    /// Each stretch of it, from left to right, is to be
    /// [filled](Flattening::fill) or [copied](Flattening::copy), maybe
    /// [blended](Flattening::blend), and then [mended](Flattening::mend).
    pub fn begin(&mut self, width: usize, edges: Edges) -> Flattening<'_> {
        Flattening {
            glyphs: &mut self.glyphs[..width],
            attrs: &mut self.attrs[..width],
            edges,
        }
    }

    /// Give the cells in `cols` that were never drawn no attributes, and
    /// answer whether there were any.
    pub fn hide_unshown(&mut self, cols: Range<usize>) -> bool {
        let mut any = false;
        for attr in &mut self.attrs[cols] {
            any |= *attr < 0;
            *attr = (*attr).max(0);
        }
        any
    }
}

/// A [`Flat`] line in the making.
#[derive(Debug)]
pub struct Flattening<'a> {
    glyphs: &'a mut [Glyph],
    attrs: &'a mut [Attr],
    /// The columns that are still not wanted.
    edges: Edges,
}

impl Flattening<'_> {
    /// Set `cols` to the same.
    pub fn fill(&mut self, cols: Range<usize>, glyph: Glyph, attr: Attr) {
        self.glyphs[cols.clone()].fill(glyph);
        self.attrs[cols].fill(attr);
    }

    /// Set `cols` to the cells of a layer.
    ///
    /// `is_cut` is whether the layer goes on, below another one, with the
    /// right half of a double-width character.
    pub fn copy(&mut self, cols: Range<usize>, cells: &Cells<'_>, is_cut: bool) {
        self.glyphs[cols.clone()].copy_from_slice(cells.glyphs);
        self.attrs[cols.clone()].copy_from_slice(cells.attrs);
        if is_cut {
            self.glyphs[cols.end - 1] = SPACE;
            if cols == (0..1) {
                self.edges.left = false;
            }
        }
    }

    /// Let what is below show through at `cols`. `below` is the whole line
    /// there.
    ///
    /// A blank lets the character below through, unless it was never drawn
    /// or only half of it is below blanks. `mix` is given the attributes
    /// below, those above and whether a character comes through, which it can
    /// take back.
    pub fn blend(
        &mut self,
        cols: Range<usize>,
        below: &Cells<'_>,
        mut mix: impl FnMut(Attr, Attr, &mut bool) -> Attr,
    ) {
        let braille = Glyph::inline("\u{2800}".as_bytes()).expect("three bytes fit in a cell");
        let is_blank = |glyph: Glyph| glyph == SPACE || glyph == braille;
        let mut col = cols.start;
        while col < cols.end {
            let is_wide = below.glyphs.get(col + 1) == Some(&Glyph::EMPTY);
            let next = col + 1 + usize::from(is_wide);
            let mut is_through = below.glyphs[col] != Glyph::EMPTY
                && self.glyphs[col..next].iter().copied().all(is_blank);
            for at in col..next {
                self.attrs[at] = mix(below.attrs[at], self.attrs[at], &mut is_through);
            }
            if is_through {
                self.glyphs[col..next].copy_from_slice(&below.glyphs[col..next]);
            }
            col = next;
        }
    }

    /// Put a space where a layer above covers the left half of a
    /// double-width character that `cols` start with.
    pub fn mend(&mut self, cols: Range<usize>) {
        if self.glyphs[cols.start] == Glyph::EMPTY {
            self.glyphs[cols.start] = SPACE;
            if cols.start + 1 == self.glyphs.len() {
                self.edges.right = false;
            }
        } else if cols.start == 0 && cols.len() > 1 && self.glyphs[1] == Glyph::EMPTY {
            self.edges.left = false;
        }
    }

    /// The columns that are wanted, with one more at an edge that turned out
    /// to have the other half of a double-width character.
    pub fn finish(mut self) -> Range<usize> {
        if self.glyphs.last() == Some(&Glyph::EMPTY) {
            self.edges.right = false;
        }
        usize::from(self.edges.left)..self.glyphs.len() - usize::from(self.edges.right)
    }
}
