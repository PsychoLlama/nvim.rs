//! The screen: the grid of cells the terminal state paints onto.
//!
//! The state reports what changed — a glyph here, a scroll there — and the
//! screen keeps the resulting cells, batches the damage at whatever
//! granularity the host asked for, and hands cells back on demand. This
//! module holds the cell grids, the damage bookkeeping and the interface the
//! state and the host use; the state's reports arrive in
//! [`callbacks`], and the resize, which is where the
//! interesting work is, lives in [`resize`].
//!
//! The host's callbacks may run anything, but they reach only the host: the
//! screen calls them with itself borrowed, and nothing a host is handed leads
//! back into the emulator.
//!
//! Ported from libvterm, Copyright (c) 2008 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libvterm-LICENSE.txt.

#![forbid(unsafe_code)]

mod callbacks;
pub(crate) mod resize;

use crate::narrow::as_index;
use crate::narrow::count_as_int;

use crate::cell::{SCHAR_CONTINUATION, blank_cells, erased_pen, export_pen};
use crate::color::UNSET;
use crate::damage::{Merged, NO_RECT, follow_scroll, intersects, merge_damage};
use crate::host::ScreenHost;
use crate::internal::{ScreenCell, ScreenPen};
use crate::types::{Cell, Damage, LineInfo, Pos, Rect};
use crate::vterm::{ScrollTarget, scroll_rect};

/// The terminal's own screen: the grid of cells the state machine paints
/// on, the alternate grid beside it, and the damage it owes its host.
///
/// A [`Terminal`](crate::Terminal) makes one on first ask
/// ([`Terminal::obtain_screen`](crate::Terminal::obtain_screen)); its cells
/// are read through the terminal ([`Terminal::cell`](crate::Terminal::cell),
/// [`Terminal::screen_row`](crate::Terminal::screen_row)).
#[derive(Debug)]
pub(crate) struct Screen {
    /// How far damage is merged before the host hears of it.
    pub(crate) damage_merge: Damage,
    /// The damage held back; `start_row` is [`NO_RECT`] when there is none.
    pub(crate) damaged: Rect,
    /// The scroll held back, likewise.
    pub(crate) pending_scrollrect: Rect,
    pub(crate) pending_scroll_downward: i32,
    pub(crate) pending_scroll_rightward: i32,
    pub(crate) rows: i32,
    pub(crate) cols: i32,
    /// DECSCNM: every cell is reported with its colours swapped.
    pub(crate) global_reverse: bool,
    /// A resize rewraps the lines.
    pub(crate) reflow: bool,
    /// The grids, the scrollback row and the host.
    pub(crate) owned: Box<ScreenOwned>,
    /// The pen glyphs are stamped with.
    pub(crate) pen: ScreenPen,
}

/// Which of the screen's two cell buffers a call means: the one the child
/// normally paints into, or the alternate one `Prop::AltScreen` swaps
/// in.
pub(crate) const BUFIDX_PRIMARY: usize = 0;
pub(crate) const BUFIDX_ALTSCREEN: usize = 1;

/// A cell with every byte zero, as libvterm's zeroed allocations started.
const ZERO_CELL: ScreenCell = ScreenCell {
    schar: 0,
    pen: erased_pen(UNSET, UNSET),
};

/// What a screen owns that C does not read.
#[derive(Debug)]
pub(crate) struct ScreenOwned {
    /// The cells, row-major, `rows * cols` of them: the primary screen's at
    /// [`BUFIDX_PRIMARY`], the alternate screen's at [`BUFIDX_ALTSCREEN`]
    /// (empty until enabled).
    buffers: [Vec<ScreenCell>; 2],
    /// Whether the alternate screen has been enabled.
    has_altscreen: bool,
    /// Which of `buffers` is showing.
    active: usize,
    /// One row of reported cells, carried to and from the host's scrollback.
    sb_buffer: Vec<Cell>,
    pub(crate) host: Option<Box<dyn ScreenHost>>,
}

impl Screen {
    /// A screen `rows` by `cols`.
    pub(crate) fn new(rows: i32, cols: i32) -> Self {
        let mut screen = Screen {
            damage_merge: Damage::Cell,
            damaged: Rect {
                start_row: NO_RECT,
                end_row: 0,
                start_col: 0,
                end_col: 0,
            },
            pending_scrollrect: Rect {
                start_row: NO_RECT,
                end_row: 0,
                start_col: 0,
                end_col: 0,
            },
            pending_scroll_downward: 0,
            pending_scroll_rightward: 0,
            rows,
            cols,
            global_reverse: false,
            reflow: false,
            owned: Box::new(ScreenOwned {
                buffers: [Vec::new(), Vec::new()],
                has_altscreen: false,
                active: BUFIDX_PRIMARY,
                sb_buffer: Vec::new(),
                host: None,
            }),
            pen: ZERO_CELL.pen,
        };
        screen.owned.buffers[BUFIDX_PRIMARY] = new_buffer(screen.pen, rows, cols);
        screen.realloc_sb_buffer(cols);
        screen
    }

    // ---------------------------------------------------------- the cells

    /// The cells of the buffer showing.
    fn grid(&self) -> &[ScreenCell] {
        &self.owned.buffers[self.owned.active]
    }

    fn grid_mut(&mut self) -> &mut [ScreenCell] {
        let owned = &mut *self.owned;
        &mut owned.buffers[owned.active]
    }

    /// Where the cell at `row`/`col` is in a grid, or `None` outside it.
    fn index(&self, row: i32, col: i32) -> Option<usize> {
        if row < 0 || row >= self.rows || col < 0 || col >= self.cols {
            return None;
        }
        Some(as_index(self.cols * row + col))
    }

    /// The cell at `row`/`col`, to write through; `None` outside the grid.
    pub(crate) fn cell_mut(&mut self, row: i32, col: i32) -> Option<&mut ScreenCell> {
        let at = self.index(row, col)?;
        self.grid_mut().get_mut(at)
    }

    /// Whether the buffer showing is the primary one.
    fn on_primary(&self) -> bool {
        self.owned.active == BUFIDX_PRIMARY
    }

    // ------------------------------------------------- the host's callbacks

    /// Installs the host's callbacks.
    pub(crate) fn set_host(&mut self, host: Option<Box<dyn ScreenHost>>) {
        self.owned.host = host;
    }

    fn host(&mut self) -> Option<&mut (dyn ScreenHost + 'static)> {
        self.owned.host.as_deref_mut()
    }

    /// Tells the host `rect` has to be redrawn.
    fn report_damage(&mut self, rect: Rect) {
        if let Some(host) = self.host() {
            let _ = host.damage(rect);
        }
    }

    /// Offers the host a move it may be able to perform itself. False if it
    /// did not, and the destination has to be reported as damaged instead.
    fn report_moverect(&mut self, dest: Rect, src: Rect) -> bool {
        if !self
            .owned
            .host
            .as_ref()
            .is_some_and(|host| host.takes_moves())
        {
            return false;
        }
        // Flushing under scroll merging would recurse back into here.
        if self.damage_merge != Damage::Scroll {
            self.flush_damage();
        }
        self.host().and_then(|host| host.move_rect(dest, src)) == Some(true)
    }

    /// Whether the host takes rows scrolled off the top.
    fn takes_scrollback(&self) -> bool {
        self.owned
            .host
            .as_ref()
            .is_some_and(|host| host.takes_scrollback())
    }

    // -------------------------------------------------------------- damage

    /// Records damage to `rect`, telling the host at once or holding it back,
    /// according to the merge level.
    fn damage(&mut self, rect: Rect) {
        let merge = self.damage_merge;
        let emit = match merge_damage(&mut self.damaged, rect, merge) {
            Merged::Pending => return,
            Merged::Emit(pending) => pending,
            Merged::FlushFirst(pending) => {
                self.flush_damage();
                pending
            }
        };
        self.report_damage(emit);
    }

    /// Records damage to every cell.
    fn damage_screen(&mut self) {
        let whole = Rect {
            start_row: 0,
            end_row: self.rows,
            start_col: 0,
            end_col: self.cols,
        };
        self.damage(whole);
    }

    /// Hands the host everything held back by the merge level.
    pub(crate) fn flush_damage(&mut self) {
        if self.pending_scrollrect.start_row != NO_RECT {
            let (region, downward) = (self.pending_scrollrect, self.pending_scroll_downward);
            let rightward = self.pending_scroll_rightward;
            scroll_rect(region, downward, rightward, &mut ReportMoves(self));
            self.pending_scrollrect.start_row = NO_RECT;
        }
        if self.damaged.start_row != NO_RECT {
            let damaged = self.damaged;
            self.report_damage(damaged);
            self.damaged.start_row = NO_RECT;
        }
    }

    /// Forgets the damage held back, as a reset does before repainting.
    pub(crate) fn discard_damage(&mut self) {
        self.damaged.start_row = NO_RECT;
        self.pending_scrollrect.start_row = NO_RECT;
    }

    /// Changes how damage is batched, handing over what the old level held
    /// back first.
    pub(crate) fn set_damage_merge(&mut self, size: Damage) {
        self.flush_damage();
        self.damage_merge = size;
    }

    // ------------------------------------------- painting, moving, erasing

    /// Copies the screen's row `row` into the scrollback staging buffer and
    /// hands it over to the host.
    fn push_line(&mut self, row: i32) {
        let cols = as_index(self.cols.max(0));
        let reverse = self.global_reverse;
        let start = self.index(row, 0);
        let ScreenOwned {
            buffers,
            active,
            sb_buffer,
            host,
            ..
        } = &mut *self.owned;
        let grid: &[ScreenCell] = &buffers[*active];
        // A row outside the grid exports nothing, leaving the staging
        // buffer as it was.
        if let Some(start) = start {
            let line = &grid[start..start + cols];
            for (col, out) in sb_buffer[..cols].iter_mut().enumerate() {
                *out = export_at(line, col, reverse);
            }
        }
        if let Some(host) = host {
            let _ = host.sb_push_line(&sb_buffer[..cols]);
        }
    }

    /// Moves cells within the grid. Rows scrolled off the top of the primary
    /// buffer go out to scrollback on the way.
    fn move_cells(&mut self, dest: Rect, src: Rect) {
        let full_width_from_top = dest.start_row == 0
            && dest.start_col == 0
            && dest.end_col == self.cols
            && self.on_primary();
        if full_width_from_top && self.takes_scrollback() {
            for row in 0..src.start_row {
                self.push_line(row);
            }
        }
        let width = as_index(src.end_col - src.start_col);
        let downward = src.start_row - dest.start_row;
        // Overlapping ranges: copy away from the direction of travel.
        let (mut row, limit, step) = if downward < 0 {
            (dest.end_row - 1, dest.start_row - 1, -1)
        } else {
            (dest.start_row, dest.end_row, 1)
        };
        while row != limit {
            let to = self
                .index(row, dest.start_col)
                .expect("a move lands inside the grid");
            let from = self
                .index(row + downward, src.start_col)
                .expect("a move starts inside the grid");
            self.grid_mut().copy_within(from..from + width, to);
            row += step;
        }
    }

    /// Blanks the cells in `rect`, keeping the screen's current colours. A
    /// selective erase spares cells the host marked protected. `lines` are the
    /// state's line marks, the first `state_rows` of which are live.
    fn erase_cells(&mut self, rect: Rect, selective: bool, state_rows: i32, lines: &[LineInfo]) {
        let (fg, bg) = (self.pen.fg, self.pen.bg);
        // The columns of `rect` that are inside the grid; the rows are
        // checked one at a time below.
        let (first, last) = (rect.start_col.max(0), rect.end_col.min(self.cols));
        let mut row = rect.start_row;
        while row < state_rows && row < rect.end_row {
            let info = lines[as_index(row)];
            let (dwl, dhl) = (info.double_width, info.double_height);
            if let Some(start) = self.index(row, first).filter(|_| first < last) {
                let width = as_index(last - first);
                for cell in &mut self.grid_mut()[start..start + width] {
                    if selective && cell.pen.attrs.protected() {
                        continue;
                    }
                    cell.schar = 0;
                    cell.pen = erased_pen(fg, bg);
                    cell.pen.attrs.set_double_width(dwl);
                    cell.pen.attrs.set_double_height(dhl);
                }
            }
            row += 1;
        }
    }

    // ------------------------------------------------------- the interface

    /// The reported form of the cell at `pos` into `out`. Returns 0 for a
    /// position outside the screen, leaving `out` alone.
    pub(crate) fn export_cell(&self, pos: Pos) -> Option<Cell> {
        let at = self.index(pos.row, pos.col)?;
        let end = at + as_index(self.cols - pos.col);
        let line = &self.grid()[at..end];
        Some(export_at(line, 0, self.global_reverse))
    }

    /// Turns reflow on resize on or off.
    pub(crate) fn enable_reflow(&mut self, reflow: bool) {
        self.reflow = reflow;
    }

    /// Allocates the alternate screen buffer, which the terminal starts
    /// without, at the terminal's size.
    pub(crate) fn enable_altscreen(&mut self, rows: i32, cols: i32) {
        if !self.owned.has_altscreen {
            self.owned.buffers[BUFIDX_ALTSCREEN] = new_buffer(self.pen, rows, cols);
            self.owned.has_altscreen = true;
        }
    }

    /// Resizes the one-row staging buffer that carries cells to and from the
    /// host's scrollback.
    fn realloc_sb_buffer(&mut self, cols: i32) {
        self.owned.sb_buffer = vec![Cell::BLANK; as_index(cols.max(0))];
    }
}

/// One row of the screen, to read cells out of in their reported form
/// without finding the row again for each.
#[derive(Debug)]
pub struct ScreenRow<'a> {
    line: &'a [ScreenCell],
    global_reverse: bool,
}

impl ScreenRow<'_> {
    /// The cell at `col` as a host draws it; `None` outside the row.
    pub fn cell(&self, col: i32) -> Option<Cell> {
        let col = usize::try_from(col)
            .ok()
            .filter(|&col| col < self.line.len())?;
        Some(export_at(self.line, col, self.global_reverse))
    }
}

impl Screen {
    /// Row `row`, or `None` outside the grid.
    pub(crate) fn row(&self, row: i32) -> Option<ScreenRow<'_>> {
        let start = self.index(row, 0)?;
        Some(ScreenRow {
            line: &self.grid()[start..start + as_index(self.cols)],
            global_reverse: self.global_reverse,
        })
    }
}

/// The reported form of cell `col` of `line`, a whole row of the grid.
fn export_at(line: &[ScreenCell], col: usize, global_reverse: bool) -> Cell {
    let cell = &line[col];
    let mut out = Cell::BLANK;
    out.glyph = if cell.schar == SCHAR_CONTINUATION {
        0
    } else {
        cell.schar
    };
    export_pen(&cell.pen, global_reverse, &mut out);
    let followed_by_gap = line
        .get(col + 1)
        .is_some_and(|next| next.schar == SCHAR_CONTINUATION);
    out.width = if followed_by_gap { 2 } else { 1 };
    out
}

/// A freshly allocated, fully blanked cell grid.
fn new_buffer(pen: ScreenPen, rows: i32, cols: i32) -> Vec<ScreenCell> {
    let mut cells = vec![ZERO_CELL; as_index(rows.max(0)) * as_index(cols.max(0))];
    blank_cells(&mut cells, &pen);
    cells
}

/// How many leading cells of `row` are non-blank, i.e. where its trailing run
/// of blanks starts.
fn line_popcount(row: &[ScreenCell]) -> i32 {
    let filled = row
        .iter()
        .rposition(|cell| cell.schar != 0)
        .map_or(0, |last| last + 1);
    count_as_int(filled)
}

/// A scroll as the host sees it: a move it may perform itself, and damage.
#[derive(Debug)]
struct ReportMoves<'a>(&'a mut Screen);

impl ScrollTarget for ReportMoves<'_> {
    fn move_rect(&mut self, dest: Rect, src: Rect) {
        if !self.0.report_moverect(dest, src) {
            self.0.damage(dest);
        }
    }

    fn erase(&mut self, rect: Rect) {
        self.0.damage(rect);
    }
}

/// A scroll as the cells see it: moved and blanked.
#[derive(Debug)]
struct MoveCells<'a> {
    screen: &'a mut Screen,
    state_rows: i32,
    lines: &'a [LineInfo],
}

impl ScrollTarget for MoveCells<'_> {
    fn move_rect(&mut self, dest: Rect, src: Rect) {
        self.screen.move_cells(dest, src);
    }

    fn erase(&mut self, rect: Rect) {
        self.screen
            .erase_cells(rect, false, self.state_rows, self.lines);
    }
}

impl Screen {
    /// Scrolls a region. Under cell or row merging the move happens at once,
    /// in two passes so that the host sees the cells settle before it is
    /// told. Under scroll merging the move is coalesced with whatever is
    /// already pending.
    pub(crate) fn scroll_rect(
        &mut self,
        region: Rect,
        downward: i32,
        rightward: i32,
        state_rows: i32,
        lines: &[LineInfo],
    ) {
        if self.damage_merge != Damage::Scroll {
            let mut cells = MoveCells {
                screen: self,
                state_rows,
                lines,
            };
            scroll_rect(region, downward, rightward, &mut cells);
            self.flush_damage();
            scroll_rect(region, downward, rightward, &mut ReportMoves(self));
            return;
        }
        if self.damaged.start_row != NO_RECT && !intersects(&region, &self.damaged) {
            self.flush_damage();
        }
        let pending_matches = self.pending_scrollrect == region
            && (self.pending_scroll_downward == 0 && downward == 0
                || self.pending_scroll_rightward == 0 && rightward == 0);
        if self.pending_scrollrect.start_row != NO_RECT && pending_matches {
            self.pending_scroll_downward += downward;
            self.pending_scroll_rightward += rightward;
        } else {
            if self.pending_scrollrect.start_row != NO_RECT {
                self.flush_damage();
            }
            self.pending_scrollrect = region;
            self.pending_scroll_downward = downward;
            self.pending_scroll_rightward = rightward;
        }
        let mut cells = MoveCells {
            screen: self,
            state_rows,
            lines,
        };
        scroll_rect(region, downward, rightward, &mut cells);
        if self.damaged.start_row != NO_RECT {
            follow_scroll(&mut self.damaged, &region, downward, rightward);
        }
    }
}
