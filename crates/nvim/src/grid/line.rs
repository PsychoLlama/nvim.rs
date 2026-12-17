#![forbid(unsafe_code)]

//! Building one screen line and pushing it to the grid.
//!
//! Drawing a line is a batch: `grid_line_start` claims the shared line
//! buffer (a [`Line`], reached through [`with_linebuf`]), any number of
//! `grid_line_puts`/`_fill`/`_put_schar` calls fill columns in, and
//! `grid_line_flush` hands the result to [`grid_put_linebuf`], which
//! has the grid compare it against what it already holds and sends the UI only
//! the cells that actually changed. One batch at a time, process-wide -- that
//! is what [`BATCH`] is.

use super::*;
use crate::log::logmsg;
use crate::mbyte::Codepoint;
use crate::mbyte::{c_cells_at, c_cluster_schar};
use crate::narrow::as_index;
use crate::narrow::count_as_int;
use screengrid::{Cluster, Line, Put, Span, Vcols, Written};

/// The one line under construction: what each screen column holds, its
/// highlight attribute, and the virtual column of the buffer line it came
/// from (`-1` for a cell that is not buffer text). As wide as the widest
/// grid: see `grid_alloc`.
static LINEBUF: GlobalCell<Line> = GlobalCell::new(Line::empty());

/// `f` over the shared scratch line buffers.
///
/// A borrow for one closure, never one per cell: `grid_put_linebuf` and the
/// `drawline` writers run per cell of every redraw, and each takes the
/// buffers once around its loop. Nothing a writer calls inside reaches the
/// buffers again -- drawing a line calls out to the decoration providers
/// and to the UI, but only *between* these borrows -- and a debug build's
/// borrow tracker holds every caller to that.
#[inline(always)]
pub(crate) fn with_linebuf<R>(f: impl FnOnce(&mut Line) -> R) -> R {
    LINEBUF.with_mut(f)
}

/// The line batch in progress. Only one exists at a time; `grid` being
/// `None` means there is none.
#[derive(Clone, Debug)]
struct LineBatch {
    grid: Option<GridRef>,
    row: c_int,
    /// Column on the grid that batch column 0 maps to.
    coloff: c_int,
    /// One past the last batch column that fits on the grid.
    maxcol: c_int,
    /// The batch columns written so far.
    written: Written,
    /// Blended into the line and the cleared columns.
    bg_attr: c_int,
    clear_attr: c_int,
    /// The width of the 'rightleft' window to mirror it in.
    mirror_in: Option<c_int>,
}

impl LineBatch {
    const fn new() -> Self {
        LineBatch {
            grid: None,
            row: -1,
            coloff: 0,
            maxcol: 0,
            written: Written::nothing(0),
            bg_attr: 0,
            clear_attr: 0,
            mirror_in: None,
        }
    }
}

/// The batch in progress. A `Copy` record behind a cell: each entry point
/// reads it, works on its copy and writes it back before anything that
/// could re-enter -- `grid_line_flush` hands the batch to
/// `grid_put_linebuf`, which draws, and drawing re-enters this module
/// through the compositor.
static BATCH: GlobalCell<LineBatch> = GlobalCell::new(LineBatch::new());

/// The two attributes [`grid_put_linebuf`] applies.
#[derive(Debug)]
pub struct LineAttrs {
    /// Combined into every cell of the line and of the cleared columns.
    pub bg: c_int,
    /// Combined into the cleared columns only.
    pub clear: c_int,
}

/// Begin a batch on `row` of `view`.
///
/// Must be matched with a [`grid_line_flush`] before moving to another line.
pub fn grid_line_start(view: GridView, mut row: c_int) {
    let mut col = 0;
    let grid = grid_adjust(view, &mut row, &mut col);
    screengrid_line_start(grid, row, col);
}

/// [`grid_line_start`] against a `ScreenGrid` directly, for the callers that
/// have no `GridView` (float borders, the popup menu, the statusline).
pub fn screengrid_line_start(grid: GridRef, row: c_int, col: c_int) {
    debug_assert!(BATCH.with(|b| b.grid.is_none()), "grid_line_grid == NULL");
    let poison = RDB_FLAGS.get() & OPT_RDB_FLAG_INVALID != 0;
    let width = with_linebuf(|buf| {
        if poison {
            // This batch must not depend on the previous line's contents.
            // Poison the buffers so that any such dependency trips an
            // assertion further down.
            buf.poison();
        }
        buf.width()
    });
    let b = LineBatch {
        grid: Some(grid),
        row,
        coloff: col,
        maxcol: grid.cols().min(grid.cols() - col),
        written: Written::nothing(width),
        bg_attr: 0,
        clear_attr: 0,
        mirror_in: None,
    };
    debug_assert!(
        as_index(b.maxcol) <= width,
        "(size_t)grid_line_maxcol <= linebuf_size"
    );
    BATCH.set(b);
}

/// The glyph currently *on screen* at `col` -- not what the pending batch has
/// put there -- with its attribute. A space and no attribute when `col` is
/// off the end of the line. A batch must be in progress.
pub fn grid_line_getchar(mut col: c_int) -> (ScreenChar, Option<c_int>) {
    let (maxcol, coloff, grid, row) = BATCH.with(|b| (b.maxcol, b.coloff, b.grid, b.row));
    if col >= maxcol {
        // NUL is a very special value (right half of a double-width
        // cell); a space is True Neutral.
        return (ScreenChar::ascii(b' '), None);
    }
    col += coloff;
    let grid = grid.expect("a batch is in progress");
    (grid.glyph(row, col), Some(grid.attr(row, col)))
}

/// Put one glyph at `col`. A no-op when no batch is open.
pub fn grid_line_put_schar(col: c_int, schar: ScreenChar, attr: c_int) {
    let maxcol = BATCH.with(|b| {
        debug_assert!(b.grid.is_some(), "grid_line_grid");
        b.maxcol
    });
    if col >= maxcol {
        return;
    }

    let col = as_index(col);
    with_linebuf(|buf| buf.set(col, schar, attr, ColNr::NONE));

    // TODO(bfredl): Y U NO DOUBLEWIDTH?
    BATCH.with_mut(|b| b.written.take_in(col..col + 1));
}

/// Put `text` at `col`, answering the number of cells used. Only ever writes
/// within the one row, and stops at a NUL as well as at the end of `text`.
///
/// Draws into the batch in progress; with none there is no room
/// (`maxcol` is zero) and nothing is drawn.
pub fn grid_line_puts(col: c_int, text: &[u8], attr: c_int) -> c_int {
    BATCH.with_mut(|b| {
        debug_assert!(b.grid.is_some(), "grid_line_grid");
        if col >= b.maxcol {
            return 0;
        }
        let (start, limit) = (as_index(col), as_index(b.maxcol));
        let end =
            with_linebuf(|buf| buf.put_text(&mut b.written, start, limit, text, attr, cluster_at));
        count_as_int(end - start)
    })
}

/// The cluster `rest` starts with: [`grid_line_puts`]'s slow path, out of
/// line so the ASCII loop stays small. A cluster that is not a glyph, or
/// wider than two cells, is drawn as U+FFFD.
#[inline(never)]
fn cluster_at(rest: &[u8]) -> Cluster {
    // How many bytes is this character, composing marks included?
    let len = cluster_len(rest).min(rest.len()).max(1);
    let char_bytes = &rest[..len];
    let (glyph, _firstc) = c_cluster_schar(char_bytes);
    let cells = c_cells_at(char_bytes);
    if cells > 2 || glyph == ScreenChar::EMPTY {
        let glyph = ScreenChar::from_char(Codepoint::new(0xfffd));
        return Cluster {
            glyph,
            cells: 1,
            len,
        };
    }
    Cluster {
        glyph,
        cells: as_index(cells),
        len,
    }
}

/// Fill `start_col..end_col` with one glyph, answering where it stopped.
pub fn grid_line_fill(start_col: c_int, mut end_col: c_int, sc: ScreenChar, attr: c_int) -> c_int {
    end_col = end_col.min(BATCH.with(|b| b.maxcol));
    if start_col >= end_col {
        return end_col;
    }

    let cols = as_index(start_col)..as_index(end_col);
    with_linebuf(|buf| buf.fill(cols.clone(), sc, attr));
    BATCH.with_mut(|b| b.written.take_in(cols));
    end_col
}

/// Declare that the batch clears `start_col..end_col` on flush.
///
/// `bg_attr` applies to both the buffered line and the cleared columns;
/// `clear_attr` only to the cleared columns.
pub fn grid_line_clear_end(start_col: c_int, end_col: c_int, bg_attr: c_int, clear_attr: c_int) {
    BATCH.with_mut(|b| {
        b.written.blank(as_index(start_col)..as_index(end_col));
        b.bg_attr = bg_attr;
        b.clear_attr = clear_attr;
    });
}

/// Move the cursor to a column of the line being rendered.
pub fn grid_line_cursor_goto(col: c_int) {
    let (grid, row) = BATCH.with(|b| (b.grid, b.row));
    let grid = grid.expect("a batch is in progress");
    ui_grid_cursor_goto(grid.handle(), row, col);
}

/// Have the batch, when it is flushed, mirrored in `width` columns for a
/// 'rightleft' window.
pub fn grid_line_mirror(width: c_int) {
    BATCH.with_mut(|b| b.mirror_in = Some(width));
}

/// End the batch and send the line to the UI.
pub fn grid_line_flush() {
    // Ended here, whether or not there turns out to be anything to send:
    // the batch keeps its bounds, the snapshot is what gets sent.
    let (grid, b) = BATCH.with_mut(|b| (b.grid.take(), b.clone()));
    let Some(mut span) = b.written.span() else {
        return;
    };
    debug_assert!(
        span.blank().end <= as_index(b.maxcol),
        "grid_line_clear_to <= grid_line_maxcol"
    );
    if let Some(width) = b.mirror_in.map(as_index) {
        with_linebuf(|line| line.mirror(span.text(), width));
        span = span.mirrored(width);
    }

    grid_put_linebuf(
        grid.expect("a batch is in progress"),
        b.row,
        b.coloff,
        span,
        LineAttrs {
            bg: b.bg_attr,
            clear: b.clear_attr,
        },
        Vcols::All(ColNr::NONE),
        false,
    );
}

/// Flush the batch, but only if it is on a row the grid really has.
///
/// A stopgap until message.c has been refactored to behave.
pub fn grid_line_flush_if_valid_row() {
    let (row, grid) = BATCH.with(|b| (b.row, b.grid));
    if row < 0 || row >= grid.expect("a batch is in progress").rows() {
        if RDB_FLAGS.get() & OPT_RDB_FLAG_INVALID != 0 {
            std::process::abort();
        }
        BATCH.with_mut(|b| b.grid = None);
        return;
    }
    grid_line_flush();
}

/// Clear a rectangle of `grid` to `attr`.
pub fn grid_clear(
    view: GridView,
    start_row: c_int,
    end_row: c_int,
    start_col: c_int,
    mut end_col: c_int,
    attr: c_int,
) {
    let mut row = start_row;
    while row < end_row {
        grid_line_start(view, row);
        let (maxcol, batch_row, grid) = BATCH.with(|b| (b.maxcol, b.row, b.grid));
        end_col = end_col.min(maxcol);
        if batch_row >= grid.expect("a batch is in progress").rows() || start_col >= end_col {
            // TODO(bfredl): make callers behave instead.
            BATCH.with_mut(|b| b.grid = None);
            return;
        }
        grid_line_clear_end(start_col, end_col, attr, 0);
        grid_line_flush();
        row += 1;
    }
}

/// Move one buffered line to the window grid, writing only the cells that
/// actually changed, and tell the UI about them.
///
/// `span` is the columns of the scratch buffers that count, `vcols` what the
/// blank ones among them are recorded as, and `wrap` a hint to the UI that
/// `row` holds a line wrapped into the next row.
///
/// `row` must be within `grid` and the scratch buffers must hold the line; a
/// row or column outside them panics rather than writing past the grid.
pub fn grid_put_linebuf(
    grid: GridRef,
    row: c_int,
    coloff: c_int,
    span: Span,
    attrs: LineAttrs,
    vcols: Vcols,
    wrap: bool,
) {
    debug_assert!(
        0 <= row && row < grid.rows(),
        "0 <= row && row < grid->rows"
    );
    // Safety check; avoids clang warnings down the call stack.
    if !grid.is_allocated() || row >= grid.rows() || coloff >= grid.cols() {
        logmsg!(
            LOGLVL_DBG,
            c"grid_put_linebuf",
            line!(),
            "invalid state, skipped"
        );
        return;
    }

    let invalid_row = !grid.same(default_grid_ref()) && grid.invalid_row(row) && span.start() == 0;
    let clear_attr = hl_combine_attr(attrs.bg, attrs.clear);
    let redraw_all = RDB_FLAGS.get() & OPT_RDB_FLAG_NODELTA != 0;
    // The buffers and the grid row are borrowed for the copy only: the UI
    // calls below draw, and drawing re-enters the line code.
    let runs = with_linebuf(|line| {
        let span = grid.fit_line(row, coloff, span, line);
        let text = span.text();
        if p_arshape() && !p_tbidi() && !text.is_empty() {
            line_do_arabic_shape(&mut line.glyphs_mut()[text.clone()]);
        }
        if attrs.bg != 0 {
            for cell in &mut line.attrs_mut()[text] {
                *cell = hl_combine_attr(attrs.bg, *cell);
            }
        }
        let put = Put {
            row: as_index(row),
            left: as_index(coloff),
            span,
            blank_attr: clear_attr,
            blank_vcols: vcols,
            redraw_all,
            in_one: grid.throttled(),
        };
        grid.put_line(line, &put)
    });

    for run in runs.into_iter().flatten() {
        let clear_to = count_as_int(run.clear_to);
        if !grid.throttled() {
            let (start, end) = (count_as_int(run.start), count_as_int(run.end));
            ui_line(
                grid,
                row,
                invalid_row,
                start,
                end,
                clear_to,
                clear_attr,
                wrap,
            );
        } else if grid.tracks_unsent() {
            // TODO(bfredl): really get rid of the extra pseudo terminal
            // in message.c by using a line-buffer copy for the
            // "throttled message line".
            grid.note_unsent(row, clear_to);
        }
    }
}
