#![forbid(unsafe_code)]

//! A grid as the editor has it: the cells ([`screengrid::Grid`]), and where
//! the compositor puts them.

use core::cell::Cell;
use core::ffi::c_int;
use core::ops::Range;

use screengrid::{Area, Blank, Cells, Grid, Line, Put, Run, Span, Unsent};

use crate::narrow::{as_index, count_as_int};
use crate::os::libc::size_t;
use crate::types::{ColNr, Handle, ScreenAttr, ScreenChar};
use crate::winlayer::GridRef;

#[derive(Copy, Clone, Debug)]
pub struct GridView {
    pub target: Option<GridRef>,
    pub row_offset: c_int,
    pub col_offset: c_int,
}

/// Not `Copy` and not `Clone`: a grid owns its cells outright. Resizing one
/// is [`ScreenGrid::alloc`], which replaces them in place.
///
/// Rows and columns are the editor's `int`s here. One outside the grid
/// panics.
#[derive(Debug)]
pub struct ScreenGrid {
    pub handle: Handle,
    cells: Grid,
    /// What a throttled grid has not sent. Only the message grid keeps it.
    unsent: Unsent,
    pub valid: bool,
    pub throttled: bool,
    pub blending: bool,
    pub mouse_enabled: bool,
    pub zindex: c_int,
    pub comp_row: c_int,
    pub comp_col: c_int,
    pub comp_width: c_int,
    pub comp_height: c_int,
    pub comp_index: size_t,
    pub comp_disabled: bool,
    pub pending_comp_index_update: bool,
    /// How many `GridRef::with_cells` loans of the cells are out: every
    /// write through a handle refuses while it is not zero. Only the handle
    /// touches it.
    pub(crate) lent: Cell<u32>,
}

/// Whether blanks are what the UI has there already.
fn blank(valid: bool) -> Blank {
    if valid { Blank::Shown } else { Blank::Unshown }
}

impl ScreenGrid {
    /// A grid with no cells: what one is before its first
    /// [`alloc`](ScreenGrid::alloc).
    pub(crate) const fn empty() -> ScreenGrid {
        ScreenGrid {
            handle: Handle::NONE,
            cells: Grid::empty(),
            unsent: Unsent::untracked(),
            valid: false,
            throttled: false,
            blending: false,
            mouse_enabled: true,
            zindex: 0,
            comp_row: 0,
            comp_col: 0,
            comp_width: 0,
            comp_height: 0,
            comp_index: 0,
            comp_disabled: false,
            pending_comp_index_update: true,
            lent: Cell::new(0),
        }
    }

    /// Back to [`empty`](ScreenGrid::empty), cells and all.
    pub(crate) fn reset(&mut self) {
        *self = ScreenGrid::empty();
    }

    /// How many rows it has, or had when it was freed.
    pub(crate) fn rows(&self) -> c_int {
        count_as_int(self.cells.rows())
    }

    /// How many columns it has, or had when it was freed.
    pub(crate) fn cols(&self) -> c_int {
        count_as_int(self.cells.cols())
    }

    /// Whether the grid has cells. The C spelling was `!grid->chars`, and it
    /// means "nothing may be drawn here yet".
    pub(crate) fn is_allocated(&self) -> bool {
        self.cells.is_allocated()
    }

    /// The glyph in a cell.
    pub(crate) fn glyph(&self, row: c_int, col: c_int) -> ScreenChar {
        self.cells.glyph(as_index(row), as_index(col))
    }

    /// The highlight attribute of a cell.
    pub(crate) fn attr(&self, row: c_int, col: c_int) -> ScreenAttr {
        self.cells.attr(as_index(row), as_index(col))
    }

    /// Which virtual column of the buffer line a cell came from, for the
    /// mouse.
    pub(crate) fn vcol(&self, row: c_int, col: c_int) -> ColNr {
        self.cells.vcol(as_index(row), as_index(col))
    }

    /// Some cells of a row, lent to `f`: what the compositor and the UI layer
    /// read (through `GridRef::with_cells`, which counts the loan).
    pub(crate) fn with_cells<R>(
        &self,
        row: c_int,
        cols: Range<c_int>,
        f: impl FnOnce(Cells<'_>) -> R,
    ) -> R {
        let cols = as_index(cols.start)..as_index(cols.end);
        f(self.cells.cells(as_index(row), cols))
    }

    /// Whether screen cell (`row`, `col`) falls inside this grid where the
    /// compositor has placed it.
    pub(crate) fn covers(&self, row: c_int, col: c_int) -> bool {
        let area = Area {
            row: self.comp_row,
            col: self.comp_col,
            rows: self.rows(),
            cols: self.cols(),
        };
        area.contains(row, col)
    }

    /// Where the compositor shows it.
    ///
    /// Composing can run after a shrink was requested but before the resize
    /// landed, so this is the smaller of the allocated and the composed size:
    /// cells the resize invalidated must not be shown.
    pub(crate) fn composed_area(&self) -> Area {
        Area {
            row: self.comp_row,
            col: self.comp_col,
            rows: self.rows().min(self.comp_height),
            cols: self.cols().min(self.comp_width),
        }
    }

    /// Record the grid's new position in the compositor's layer stack. The
    /// flag travels with the index: it is what makes the next flush
    /// re-announce it to the UI, so the two may never be written apart.
    pub(crate) fn set_comp_index(&mut self, index: size_t) {
        self.comp_index = index;
        self.pending_comp_index_update = true;
    }

    /// Blank `row`. `valid` is whether the UI has it blank already.
    pub(crate) fn clear_row(&mut self, row: c_int, valid: bool) {
        self.cells.clear_row(as_index(row), blank(valid));
    }

    /// Mark every cell as not matching what the UI has.
    pub(crate) fn invalidate(&mut self) {
        self.cells.forget_shown();
    }

    /// Mark the first cell of `row` as not matching what the UI has.
    pub(crate) fn invalidate_row_start(&mut self, row: c_int) {
        self.cells.forget_shown_at(as_index(row), 0);
    }

    /// Put the grid back in use with nothing on it the UI is known to have.
    ///
    /// The two writes are one step: a grid marked valid while its cells
    /// still claim to match the UI would have the next redraw skip them.
    pub(crate) fn revalidate(&mut self) {
        self.invalidate();
        self.valid = true;
    }

    /// Whether `row` was invalidated and never redrawn.
    pub(crate) fn invalid_row(&self, row: c_int) -> bool {
        self.cells.is_unshown(as_index(row))
    }

    /// (Re)size the grid to `rows` x `cols`, replacing its cells.
    ///
    /// With `copy`, as much of the old contents as still fits is carried
    /// over and the rest cleared -- what a resize at the "--more--" prompt or
    /// around an external command wants. `valid` is whether the UI has the
    /// cleared cells blank already.
    pub(crate) fn alloc(&mut self, rows: c_int, cols: c_int, copy: bool, valid: bool) {
        self.cells
            .resize(as_index(rows), as_index(cols), copy, blank(valid));
    }

    /// Release the grid's cells. Everything else about it is kept.
    pub(crate) fn free(&mut self) {
        self.cells.free();
    }

    /// Move the cells at `rows` and `cols` by `count` rows, up for a positive
    /// one and down for a negative one, and blank the ones left behind.
    pub(crate) fn scroll(&mut self, rows: Range<c_int>, cols: Range<c_int>, count: c_int) {
        let rows = as_index(rows.start)..as_index(rows.end);
        let cols = as_index(cols.start)..as_index(cols.end);
        let distance = as_index(count.abs());
        if count > 0 {
            self.cells.scroll_up(rows, cols, distance);
        } else {
            self.cells.scroll_down(rows, cols, distance);
        }
    }

    /// [`Grid::fit`] for a line at `left` of `row`.
    pub(crate) fn fit_line(&self, row: c_int, left: c_int, span: Span, line: &mut Line) -> Span {
        self.cells.fit(as_index(row), as_index(left), span, line)
    }

    /// [`Grid::put`].
    pub(crate) fn put_line(&mut self, line: &Line, put: &Put) -> [Option<Run>; 2] {
        self.cells.put(line, put)
    }

    /// Whether this grid keeps what it has not sent.
    pub(crate) fn tracks_unsent(&self) -> bool {
        self.unsent.is_tracked()
    }

    /// Start keeping what is not sent of every row; nothing is yet.
    pub(crate) fn track_unsent(&mut self) {
        self.unsent = Unsent::tracked(self.cells.rows());
    }

    /// Stop keeping it.
    pub(crate) fn forget_unsent(&mut self) {
        self.unsent = Unsent::untracked();
    }

    /// `row` has unsent changes before column `end`.
    pub(crate) fn note_unsent(&mut self, row: c_int, end: c_int) {
        self.unsent.note(as_index(row), as_index(end));
    }

    /// How far into `row` there are unsent changes, which are sent now.
    pub(crate) fn take_unsent(&mut self, row: c_int) -> c_int {
        count_as_int(self.unsent.take(as_index(row)))
    }

    /// The whole grid scrolled up by one row, and what is unsent with it.
    pub(crate) fn scroll_unsent(&mut self) {
        self.unsent.scroll_up();
    }
}
