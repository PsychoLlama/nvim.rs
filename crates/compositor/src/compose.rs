//! Making lines of the screen from the layers over them, and the events
//! that a line, a scroll or a move of the program's turns into.

use core::ops::Range;

use cells::Glyph;
use logmsg::{LOGLVL_DBG, logmsg};

use crate::flat::{Area, Edges, topmost};
use crate::{Compositor, Host, LineFlags, Overlay, ScreenLine};

/// A screen column as an index into a line, which composing never makes
/// negative.
fn index(col: i32) -> usize {
    usize::try_from(col).expect("a composed column is on the screen")
}

/// A place in a line as a screen column: a line is as wide as the screen,
/// whose width is an `i32`.
fn column(at: usize) -> i32 {
    i32::try_from(at).expect("a line is as wide as the screen")
}

impl<G: Copy + Eq> Compositor<G> {
    /// Where `grid` is shown: the smaller of its size and of what it is to
    /// show, for a resize that was asked for and has not landed yet must
    /// not show cells it gave up.
    fn shown<H: Host<Grid = G>>(host: &H, grid: G) -> Area {
        let (rows, cols) = host.size(grid);
        let at = host.placement(grid);
        Area {
            rows: rows.min(at.rows),
            cols: cols.min(at.cols),
            ..at
        }
    }

    /// The size of the screen's own grid.
    fn screen_grid_size<H: Host<Grid = G>>(&self, host: &H) -> (i32, i32) {
        host.size(self.screen())
    }

    /// Make `cols` of `row` again from every layer over it, and send it.
    ///
    /// Always right, but sometimes more than the UI needed: see
    /// [`Compositor::line`], which sends a line as it is when nothing
    /// covers it.
    fn compose_line<H: Host<Grid = G>>(
        &mut self,
        host: &H,
        row: i32,
        cols: Range<i32>,
        mut flags: LineFlags,
    ) {
        let (rows, width) = self.screen_grid_size(host);
        // A grid can hang over any edge of the screen, and no layer has what
        // is out there.
        let (mut start, mut end) = (cols.start.max(0), cols.end.min(width));
        if !(0..rows).contains(&row) || start >= end {
            return;
        }
        // The line may start on the right half of a double-width character,
        // so take in the left half too -- and skip it when sending if it
        // was not one. Every line, not only an invalid one: a valid line's
        // redraw can start in a float's double-width character too.
        let edges = Edges {
            left: start > 0,
            right: end < width,
        };
        start -= i32::from(edges.left);
        end += i32::from(edges.right);

        let (top, wanted) = self.compose_into(host, row, start..end, edges);
        debug_assert!(end <= self.checked.0, "a line is no wider than the screen");
        debug_assert!(row < self.checked.1, "a line is on the screen");

        // A line goes on into the next only when it came from a layer as
        // wide as the screen.
        if top != self.screen()
            && (host.placement(top).col != 0 || host.size(top).1 != host.screen_size().1)
        {
            flags.wrap = false;
        }

        let (first, last) = (start + column(wanted.start), start + column(wanted.end));
        host.line(ScreenLine {
            row,
            start: first,
            end: last,
            clear: last,
            clear_attr: 0,
            flags,
            cells: self.flat.cells(wanted.start),
        });
    }

    /// Flatten `cols` of `row` into the line, answering the grid that was
    /// on top at the end and the part of the line that is to be sent.
    fn compose_into<H: Host<Grid = G>>(
        &mut self,
        host: &H,
        row: i32,
        cols: Range<i32>,
        edges: Edges,
    ) -> (G, Range<usize>) {
        let screen = self.screen();
        let message = self.message.grid;
        let separator = self.message.separator;
        let separator_glyph = self.message.separator_glyph;
        let message_index = message.map_or(0, |grid| self.index(grid));
        let mut top = screen;
        let mut line = self.flat.begin(index(cols.end - cols.start), edges);
        let mut col = cols.start;
        while col < cols.end {
            let shown = self
                .layers
                .iter()
                .copied()
                .filter(|&layer| Some(layer) != self.hidden);
            let found = topmost(
                shown.map(|layer| (layer, Self::shown(host, layer))),
                row,
                col,
            );
            // The screen's own grid covers every cell of the screen, and is
            // the bottom layer.
            let (mut grid, until) = found.expect("a layer covers every column");
            top = grid;
            let until = until.min(cols.end);
            debug_assert!(until > col, "a layer covers at least one column");
            let at = index(col - cols.start)..index(until - cols.start);

            let below_messages = || {
                self.layers
                    .iter()
                    .position(|&layer| layer == grid)
                    .unwrap_or(0)
                    <= message_index
            };
            if separator == Some(row)
                && let Some(message) = message
                && below_messages()
            {
                // Upstream's TODO: once floats have borders, the separator
                // can be one around the message grid.
                grid = message;
                line.fill(at.clone(), separator_glyph, host.separator_attr());
            } else {
                let placement = host.placement(grid);
                let (grid_row, left) = (row - placement.row, placement.col);
                let end = until - left;
                let is_cut =
                    end < host.size(grid).1 && host.glyph(grid, grid_row, end) == Glyph::EMPTY;
                host.with_cells(grid, grid_row, col - left..end, |cells| {
                    line.copy(at.clone(), &cells, is_cut);
                });
            }

            if host.blending(grid) {
                // The backdrop a see-through layer blends with.
                host.with_cells(screen, row, cols.clone(), |below| {
                    line.blend(at.clone(), &below, |below, above, through| {
                        host.blend(below, above, through)
                    });
                });
            }
            line.mend(at);
            col = until;
        }

        let wanted = line.finish();
        // Cells never drawn have a negative attribute, which a UI cannot
        // show.
        if self.flat.hide_unshown(wanted.clone()) {
            host.unshown();
        }
        (top, wanted)
    }

    /// Paint an area with an overlay, so the work done there can be seen.
    fn overlay<H: Host<Grid = G>>(
        &self,
        host: &H,
        rows: Range<i32>,
        cols: Range<i32>,
        overlay: Overlay,
        pause: bool,
    ) {
        if !host.overlays() {
            return;
        }
        let (screen_rows, screen_cols) = self.screen_grid_size(host);
        let rows = rows.start.max(0)..rows.end.min(screen_rows);
        let cols = cols.start.max(0)..cols.end.min(screen_cols);
        if cols.is_empty() {
            return;
        }
        let attr = host.overlay_attr(overlay);
        let height = rows.end - rows.start;
        if pause {
            host.pause(height);
        }
        for row in rows {
            // No cells: only the clear out to the end reaches the UI.
            host.line(ScreenLine {
                row,
                start: cols.start,
                end: cols.start,
                clear: cols.end,
                clear_attr: attr,
                flags: LineFlags::default(),
                cells: screengrid::Cells {
                    glyphs: &[],
                    attrs: &[],
                },
            });
        }
        if pause {
            host.pause(height);
        }
    }

    /// Make every row of an area again.
    pub(crate) fn compose_area<H: Host<Grid = G>>(
        &mut self,
        host: &H,
        rows: Range<i32>,
        cols: Range<i32>,
    ) {
        self.overlay(host, rows.clone(), cols.clone(), Overlay::Recomposed, true);
        let (screen_rows, screen_cols) = self.screen_grid_size(host);
        let rows = rows.start..rows.end.min(screen_rows);
        let cols = cols.start..cols.end.min(screen_cols);
        if cols.is_empty() {
            return;
        }
        let invalid = LineFlags {
            wrap: false,
            invalid: true,
        };
        for row in rows {
            self.compose_line(host, row, cols.clone(), invalid);
        }
    }

    /// Make the area under `grid` again.
    pub(crate) fn compose_under<H: Host<Grid = G>>(&mut self, host: &H, grid: G) {
        let (rows, cols) = host.size(grid);
        let at = host.placement(grid);
        self.compose_area(host, at.row..at.row + rows, at.col..at.col + cols);
    }

    /// Whether a layer above the current grid meets the screen's rows
    /// `top..=bot` and columns `left..=right`. A layer elsewhere does not
    /// make the current grid's lines be composed, so a message float leaves
    /// scrolling to a scroll. The message grid's separator row counts as
    /// part of it.
    fn covered_above<H: Host<Grid = G>>(
        &self,
        host: &H,
        rows: (i32, i32),
        cols: (i32, i32),
    ) -> bool {
        let message = self.message.grid;
        let above = self.index(self.current()) + 1;
        self.layers.iter().skip(above).any(|&layer| {
            let at = host.placement(layer);
            let separator = Some(layer) == message && self.message.scrolled;
            let top = at.row - i32::from(separator);
            let bot = at.row + at.rows - 1;
            let (left, right) = (at.col, at.col + at.cols - 1);
            cols.1 >= left && cols.0 <= right && rows.1 >= top && rows.0 <= bot
        })
    }

    /// A line drawn into the grid the program knows as `number`: forwarded
    /// as it is, or made again when something covers it. Its columns are the
    /// grid's.
    pub fn line<H: Host<Grid = G>>(&mut self, host: &H, number: i32, line: ScreenLine<'_>) {
        if !self.should_draw() || !self.select(host, number) {
            return;
        }
        let current = self.current();
        let at = host.placement(current);
        let row = line.row + at.row;
        let start = line.start + at.col;
        let mut end = line.end + at.col;
        let mut clear = line.clear + at.col;
        let mut flags = line.flags;
        if current != self.screen() {
            flags.wrap = false;
        }
        debug_assert!(end <= clear, "the cells end before the clear does");

        // Upstream's TODO: this should not be needed, but on some resize
        // paths a window is drawn against the older, larger screen.
        let (rows, cols) = self.screen_grid_size(host);
        if !(0..rows).contains(&row) {
            invalid_geometry("row", row, number);
            return;
        }
        if clear > cols {
            invalid_geometry("last column", clear, number);
            if start >= cols {
                return;
            }
            clear = cols;
            end = end.min(clear);
        }

        let covered = self.covered_above(host, (row, row), (start, clear));
        // Upstream's TODO: composing should learn to respect clearing, and
        // be quicker for lines nothing covers.
        if flags.invalid || covered || host.blending(current) || start < 0 {
            self.overlay(host, row..row + 1, start..clear, Overlay::Composed, true);
            self.compose_line(host, row, start..clear, flags);
        } else {
            let pause = end >= clear;
            self.overlay(host, row..row + 1, start..end, Overlay::Forwarded, pause);
            self.overlay(host, row..row + 1, end..clear, Overlay::Cleared, true);
            let drawn = index((end - start).max(0));
            debug_assert!(
                line.cells.attrs[..drawn].iter().all(|&attr| attr >= 0),
                "a forwarded cell was drawn"
            );
            host.line(ScreenLine {
                row,
                start,
                end,
                clear,
                flags,
                ..line
            });
        }
    }

    /// The cells at `rows` and `cols` of the grid the program knows as
    /// `number` moved up by `by_rows` (down for a negative one), and right
    /// by `by_cols`.
    pub fn scroll<H: Host<Grid = G>>(
        &mut self,
        host: &H,
        number: i32,
        rows: Range<i32>,
        cols: Range<i32>,
        by_rows: i32,
        by_cols: i32,
    ) {
        if !self.should_draw() || !self.select(host, number) {
            return;
        }
        let current = self.current();
        let at = host.placement(current);
        let rows = rows.start + at.row..rows.end + at.row;
        let cols = cols.start + at.col..cols.end + at.col;
        let covered = self.covered_above(host, (rows.start, rows.end), (cols.start, cols.end));

        // A UI has nothing to scroll in from beyond the edge of the screen.
        let (screen_rows, screen_cols) = self.screen_grid_size(host);
        let on_screen = 0 <= rows.start
            && rows.end <= screen_rows
            && 0 <= cols.start
            && cols.end <= screen_cols;
        if covered || host.blending(current) || !on_screen {
            // Upstream's TODO: check whether the rectangles meet at all, and
            // work out the parts that could still scroll.
            self.overlay(host, rows.clone(), cols.clone(), Overlay::Recomposed, true);
            for row in rows.start + (-by_rows).max(0)..rows.end - by_rows.max(0) {
                // Upstream's TODO: a workaround for the window being
                // scrolled twice in a row, the second time over what the
                // first made invalid.
                if host.attr(current, row - at.row, cols.start - at.col) >= 0 {
                    self.compose_line(host, row, cols.clone(), LineFlags::default());
                }
            }
        } else {
            host.scroll(rows, cols, by_rows, by_cols);
            if host.overlays() {
                host.pause(2);
            }
        }
    }
}

/// C's `DLOG` for a line drawn outside the screen.
fn invalid_geometry(what: &str, value: i32, grid: i32) {
    logmsg!(
        LOGLVL_DBG,
        c"ui_comp_raw_line",
        0,
        "compositor: invalid {what} {value} on grid {grid}"
    );
}
