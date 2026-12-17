//! One line on its way to a grid.
//!
//! Derived from Neovim's `src/nvim/grid.c`. Copyright Neovim contributors;
//! see `LICENSE.txt`.

use core::ops::Range;

use cells::Glyph;
use pos::ColNr;

use crate::{Attr, UNSHOWN, Written};

/// One line being drawn, to be [`put`](crate::Grid::put) into a grid.
///
/// It keeps what it held, so one line can serve a whole program. Whoever
/// draws says which of its columns count.
#[derive(Debug, Default)]
pub struct Line {
    glyphs: Vec<Glyph>,
    attrs: Vec<Attr>,
    vcols: Vec<ColNr>,
    /// A copy of the part that [`mirror`](Line::mirror) turns round.
    before: Before,
}

#[derive(Debug, Default)]
struct Before {
    glyphs: Vec<Glyph>,
    attrs: Vec<Attr>,
    vcols: Vec<ColNr>,
}

/// The character some text starts with, as a screen shows it.
#[derive(Debug)]
pub struct Cluster {
    /// What its cell holds.
    pub glyph: Glyph,
    /// How many cells it takes, 1 or 2.
    pub cells: usize,
    /// How many bytes of the text it is, at least 1.
    pub len: usize,
}

impl Line {
    /// A line with no columns.
    pub const fn empty() -> Line {
        Line {
            glyphs: Vec::new(),
            attrs: Vec::new(),
            vcols: Vec::new(),
            before: Before {
                glyphs: Vec::new(),
                attrs: Vec::new(),
                vcols: Vec::new(),
            },
        }
    }

    /// How many columns it has.
    pub fn width(&self) -> usize {
        self.glyphs.len()
    }

    /// Give it `width` columns if it has fewer.
    pub fn widen(&mut self, width: usize) {
        if self.width() < width {
            self.glyphs.resize(width, Glyph::EMPTY);
            self.attrs.resize(width, 0);
            self.vcols.resize(width, ColNr::ZERO);
        }
    }

    /// What each column holds. [`Glyph::EMPTY`] is the right half of the
    /// double-width character before it.
    #[inline]
    pub fn glyphs(&self) -> &[Glyph] {
        &self.glyphs
    }

    /// [`glyphs`](Line::glyphs), to change.
    #[inline]
    pub fn glyphs_mut(&mut self) -> &mut [Glyph] {
        &mut self.glyphs
    }

    /// The attributes of each column.
    #[inline]
    pub fn attrs(&self) -> &[Attr] {
        &self.attrs
    }

    /// [`attrs`](Line::attrs), to change.
    #[inline]
    pub fn attrs_mut(&mut self) -> &mut [Attr] {
        &mut self.attrs
    }

    /// The column of the text that each column shows.
    #[inline]
    pub fn vcols(&self) -> &[ColNr] {
        &self.vcols
    }

    /// [`vcols`](Line::vcols), to change.
    #[inline]
    pub fn vcols_mut(&mut self) -> &mut [ColNr] {
        &mut self.vcols
    }

    /// All three to change at once.
    #[inline]
    pub fn parts_mut(&mut self) -> (&mut [Glyph], &mut [Attr], &mut [ColNr]) {
        (&mut self.glyphs, &mut self.attrs, &mut self.vcols)
    }

    /// Set one column.
    #[inline]
    pub fn set(&mut self, col: usize, glyph: Glyph, attr: Attr, vcol: ColNr) {
        self.glyphs[col] = glyph;
        self.attrs[col] = attr;
        self.vcols[col] = vcol;
    }

    /// Set `cols` to the same glyph, which shows no column of a text.
    pub fn fill(&mut self, cols: Range<usize>, glyph: Glyph, attr: Attr) {
        self.glyphs[cols.clone()].fill(glyph);
        self.attrs[cols.clone()].fill(attr);
        self.vcols[cols].fill(ColNr::NONE);
    }

    /// Fill it with what no line can hold, to find out who relies on what
    /// was there before.
    pub fn poison(&mut self) {
        self.glyphs.fill(Glyph::INVALID);
        self.attrs.fill(UNSHOWN);
    }

    /// Write `text` at `col`, up to `limit` or a NUL in it, and answer the
    /// column after it. `written` takes in the columns.
    ///
    /// `cluster` is asked for the character that the rest of the text starts
    /// with, wherever that may be more than one ASCII byte. A double-width
    /// character with one column left for it becomes a `>`, and so does one
    /// among the `written` whose right half the text overwrites.
    #[inline]
    pub fn put_text(
        &mut self,
        written: &mut Written,
        col: usize,
        limit: usize,
        text: &[u8],
        attr: Attr,
        mut cluster: impl FnMut(&[u8]) -> Cluster,
    ) -> usize {
        let start = col;
        let (mut col, mut at) = (col, 0);
        while col < limit && at < text.len() && text[at] != b'\0' {
            let rest = &text[at..];
            let (mut glyph, mut cells, len) =
                if rest[0] < 0x80 && rest.get(1).is_none_or(|&next| next < 0x80) {
                    // Nothing follows that could be composed onto it.
                    (Glyph::ascii(rest[0]), 1, 1)
                } else {
                    let found = cluster(rest);
                    (found.glyph, found.cells, found.len)
                };
            if col + cells > limit {
                (glyph, cells) = (CUT_RIGHT, 1);
            }
            if at == 0 && written.is_inside(col) && self.glyphs[col] == Glyph::EMPTY {
                self.glyphs[col - 1] = CUT_RIGHT;
            }
            self.set(col, glyph, attr, ColNr::NONE);
            if cells == 2 {
                self.set(col + 1, Glyph::EMPTY, attr, ColNr::NONE);
            }
            col += cells;
            at += len;
        }
        if col > start {
            written.take_in(start..col);
        }
        col
    }

    /// Turn `cols` round as in a mirror that stands in the middle of `width`
    /// columns. The halves of a double-width character keep their order.
    pub fn mirror(&mut self, cols: Range<usize>, width: usize) {
        let before = &mut self.before;
        before.glyphs.clear();
        before.glyphs.extend_from_slice(&self.glyphs[cols.clone()]);
        before.attrs.clear();
        before.attrs.extend_from_slice(&self.attrs[cols.clone()]);
        before.vcols.clear();
        before.vcols.extend_from_slice(&self.vcols[cols.clone()]);

        let mirrored = |at: usize| width - 1 - cols.start - at;
        let mut at = 0;
        while at < before.glyphs.len() {
            let to = mirrored(at);
            if before.glyphs.get(at + 1) == Some(&Glyph::EMPTY) {
                self.glyphs[to - 1] = before.glyphs[at];
                self.glyphs[to] = Glyph::EMPTY;
                at += 2;
            } else {
                self.glyphs[to] = before.glyphs[at];
                at += 1;
            }
        }
        // Both halves of a character have the same of these.
        for (at, (&attr, &vcol)) in before.attrs.iter().zip(&before.vcols).enumerate() {
            self.attrs[mirrored(at)] = attr;
            self.vcols[mirrored(at)] = vcol;
        }
    }
}

/// What stands for a double-width character that lost its right half.
pub(crate) const CUT_RIGHT: Glyph = Glyph::ascii(b'>');
