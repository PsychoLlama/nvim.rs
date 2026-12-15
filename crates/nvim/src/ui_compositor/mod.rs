//! The compositor: flattens the editor's stack of grids into the single
//! screen a UI without `ext_multigrid` can draw.
//!
//! [`LAYERS`] holds every grid the editor has put on screen — `DEFAULT_GRID`
//! at the bottom, then the floats, the message grid and the popup menu —
//! sorted by `zindex`, and each grid's `comp_index` is its position in that
//! stack. Whenever the editor draws a line into any of them,
//! [`ui_comp_raw_line`] decides whether it can be forwarded untouched or has
//! to be rebuilt from every layer overlapping it ([`compose_line`]). Both
//! paths end in `ui_composed_call_*`, which reaches only the UIs this module
//! draws for.
//!
//! Every grid in the stack is owned by something else — a window, the
//! message area, the popup menu, or the `DEFAULT_GRID` static — so a layer
//! is a bare pointer in C and a [`GridRef`] here: one unsafe constructor
//! carrying the invariant, safe field access afterwards, which is what lets
//! the composing itself be safe code. The scratch line and the stack are
//! reached only through momentary [`GlobalCell`] borrows: composing
//! re-enters this module, so no borrow may span one.
//!
//! Derived from Neovim's `src/nvim/ui_compositor.c`. Copyright Neovim
//! contributors; licensed under the Apache License, Version 2.0, as recorded
//! in `LICENSE.txt`.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

mod scratch;

use crate::narrow::as_index;
use crate::narrow::len_as_integer;
use crate::narrow::number_as_int;
use crate::winlayer::Win;
use core::ffi::{CStr, c_int};

use crate::global_cell::GlobalCell;
use crate::grid::{GridRef, default_grid_ref, schar_from_buf};
use crate::highlight::hl_blend_attrs;
use crate::highlight::namespace::hl_attr;
use crate::highlight_group::{HLF_MSGSEP, syn_check_group, syn_id2attr};
use crate::log::{LOGLVL_DBG, logmsg};
use crate::message::msg_grid_ref;
use crate::option::vars::{RDB_FLAGS, p_wd};
use crate::options::{OPT_RDB_FLAG_COMPOSITOR, OPT_RDB_FLAG_INVALID};
use crate::os::time::os_sleep;
use crate::types::{ApiString, Boolean, Handle, Integer, ScreenAttr, ScreenChar};
use crate::ui::state::{COLUMNS, ROWS};
use crate::ui::state::{LINE_FLAG_INVALID, LINE_FLAG_WRAP, UI_MULTIGRID};
use crate::ui::state::{LineFlags, RemoteUI};
use crate::ui::{
    ui_call_flush, ui_composed_call_grid_cursor_goto, ui_composed_call_grid_resize,
    ui_composed_call_grid_scroll, ui_composed_call_raw_line, ui_has,
};
use crate::winlayer::windows as windows_in_curtab;
use scratch::{Bufs, blend, clear_invalid_attrs};

/// The screen every other layer is composed onto.
fn default_layer() -> GridRef {
    default_grid_ref()
}

/// The message grid, which the `'msgsep'` row is also attributed to.
fn msg_layer() -> GridRef {
    msg_grid_ref()
}

/// How many UIs this module draws for. Zero means nothing is composed.
static COMPOSED_UIS: GlobalCell<c_int> = GlobalCell::new(0);

/// The layer stack, bottom first.
static LAYERS: GlobalCell<Vec<GridRef>> = GlobalCell::new(Vec::new());

static BUFS: GlobalCell<Bufs> = GlobalCell::new(Bufs::EMPTY);

/// The grid the last [`ui_comp_set_grid`] selected: every coordinate the
/// entry points take is relative to it. `None` until [`ui_comp_init`], and
/// only then: nothing clears it once it is set.
static CURGRID: GlobalCell<Option<GridRef>> = GlobalCell::new(None);

/// [`CURGRID`], for the callers that have already established there is one.
///
/// Every one of them reached here through an [`ui_comp_set_grid`] that
/// answered `true`, which is what selects a layer.
fn cur_layer() -> GridRef {
    CURGRID.get().expect("a layer is selected")
}

/// The size the default grid was last resized to, for the assertions that
/// composing stays inside the scratch line. C keeps both under `NDEBUG`.
static CHK_WIDTH: GlobalCell<c_int> = GlobalCell::new(0);
static CHK_HEIGHT: GlobalCell<c_int> = GlobalCell::new(0);

/// False between "the screen is about to be cleared" and the clear, which is
/// when floats must not be redrawn.
static VALID_SCREEN: GlobalCell<bool> = GlobalCell::new(true);

/// Where the message grid sits and whether it was scrolled into place —
/// `INT_MAX` until the first `msg_set_pos`.
static MSG_CURRENT_ROW: GlobalCell<c_int> = GlobalCell::new(c_int::MAX);
static MSG_WAS_SCROLLED: GlobalCell<bool> = GlobalCell::new(false);

/// The `'msgsep'` row drawn just above the message grid, and its fill
/// character. `-1` means there is none.
static MSG_SEP_ROW: GlobalCell<c_int> = GlobalCell::new(-1);
static MSG_SEP_CHAR: GlobalCell<ScreenChar> = GlobalCell::new(ScreenChar::ascii(b' '));

/// Highlight ids for the `'redrawdebug'` overlays: a forwarded line, the
/// cleared tail, a composed line, and a recomposed area.
static DBGHL_NORMAL: GlobalCell<c_int> = GlobalCell::new(0);
static DBGHL_CLEAR: GlobalCell<c_int> = GlobalCell::new(0);
static DBGHL_COMPOSED: GlobalCell<c_int> = GlobalCell::new(0);
static DBGHL_RECOMPOSE: GlobalCell<c_int> = GlobalCell::new(0);

fn layer_count() -> usize {
    LAYERS.with(Vec::len)
}

fn layer_at(index: usize) -> GridRef {
    LAYERS.with(|stack| stack[index])
}

/// The topmost layer above the default grid covering (`row`, `col`) that
/// `accept` takes.
fn topmost_at(row: c_int, col: c_int, accept: impl Fn(GridRef) -> bool) -> Option<GridRef> {
    (1..layer_count())
        .rev()
        .map(layer_at)
        .find(|&layer| accept(layer) && layer.covers(row, col))
}

pub fn ui_comp_init() {
    LAYERS.with_mut(|stack| stack.push(default_layer()));
    CURGRID.set(Some(default_layer()));
}

pub fn ui_comp_syn_init() {
    DBGHL_NORMAL.set(syn_group(c"RedrawDebugNormal"));
    DBGHL_CLEAR.set(syn_group(c"RedrawDebugClear"));
    DBGHL_COMPOSED.set(syn_group(c"RedrawDebugComposed"));
    DBGHL_RECOMPOSE.set(syn_group(c"RedrawDebugRecompose"));
}

/// The id of a highlight group, defining it if it is new.
fn syn_group(name: &'static CStr) -> c_int {
    // SAFETY: a literal name with its own length, C's `S_LEN`.
    syn_check_group(name.to_bytes())
}

/// Starts drawing for `ui` from the flattened grid.
pub fn ui_comp_attach(ui: &mut RemoteUI) {
    COMPOSED_UIS.set(COMPOSED_UIS.get() + 1);
    ui.composed = true;
}

/// Stops drawing for `ui`.
pub fn ui_comp_detach(ui: &mut RemoteUI) {
    COMPOSED_UIS.set(COMPOSED_UIS.get() - 1);
    if COMPOSED_UIS.get() == 0 {
        BUFS.with_mut(|bufs| *bufs = Bufs::EMPTY);
    }
    ui.composed = false;
}

pub fn ui_comp_should_draw() -> bool {
    COMPOSED_UIS.get() != 0 && VALID_SCREEN.get()
}

/// Raises or lowers the layer at `layer_idx`, bringing `comp_index` back in
/// line with `zindex`.
pub fn ui_comp_layers_adjust(mut layer_idx: usize, raise: bool) {
    let size = layer_count();
    let layer = layer_at(layer_idx);
    if raise {
        while layer_idx < size - 1 && layer.zindex() > layer_at(layer_idx + 1).zindex() {
            let above = layer_at(layer_idx + 1);
            LAYERS.with_mut(|stack| stack[layer_idx] = above);
            above.set_comp_index(layer_idx);
            layer_idx += 1;
        }
    } else {
        while layer_idx > 0 && layer.zindex() < layer_at(layer_idx - 1).zindex() {
            let below = layer_at(layer_idx - 1);
            LAYERS.with_mut(|stack| stack[layer_idx] = below);
            below.set_comp_index(layer_idx);
            layer_idx -= 1;
        }
    }
    LAYERS.with_mut(|stack| stack[layer_idx] = layer);
    layer.set_comp_index(layer_idx);
}

/// Places `grid` at (`col`, `row`) with a `width` × `height` size, adding it
/// as a new layer if it is not one already. Answers whether it moved.
pub fn ui_comp_put_grid(
    grid: GridRef,
    row: c_int,
    col: c_int,
    height: c_int,
    width: c_int,
    valid: bool,
    on_top: bool,
) -> bool {
    let moved;
    grid.set_pending_comp_index_update(true);

    if grid.comp_index() != 0 {
        moved = row != grid.comp_row() || col != grid.comp_col();
        if ui_comp_should_draw() {
            // Redraw what the old position covered and the new one does not.
            // Disabling the grid keeps `compose_area` off it.
            let (old_row, old_col) = (grid.comp_row(), grid.comp_col());
            let (old_bot, old_right) = (old_row + grid.comp_height(), old_col + grid.comp_width());
            let (top, bot) = (row.max(old_row), (row + height).min(old_bot));
            grid.set_comp_disabled(true);
            compose_area(old_row, row, old_col, old_right);
            if old_col < col {
                compose_area(top, bot, old_col, col);
            }
            if col + width < old_right {
                compose_area(top, bot, col + width, old_right);
            }
            compose_area(row + height, old_bot, old_col, old_right);
            grid.set_comp_disabled(false);
        }
        grid.set_comp_row(row);
        grid.set_comp_col(col);
    } else {
        moved = true;
        // C guards this scan with `#ifndef NDEBUG`, and so does the port: a
        // grid pushed twice would corrupt the stack silently.
        debug_assert!(
            !LAYERS.with(|stack| stack.iter().any(|layer| layer.same(grid))),
            "grid is not already a layer",
        );

        let mut insert_at = layer_count();
        while insert_at > 0 && layer_at(insert_at - 1).zindex() > grid.zindex() {
            insert_at -= 1;
        }

        // A new grid of the current window's own zindex goes *under* that
        // window unless it asked to be on top. Upstream reads
        // `layers[insert_at - 1]` without checking `insert_at` first; that
        // read needs a grid below `DEFAULT_GRID`'s zindex of 0, which
        // nothing produces.
        if insert_at > 0
            && let Some(win) = Win::current_or_none()
            && !on_top
        {
            let below = layer_at(insert_at - 1);
            let curwin_grid = win.grid_alloc();
            if below.same(curwin_grid) && below.zindex() == grid.zindex() {
                insert_at -= 1;
            }
        }

        LAYERS.with_mut(|stack| stack.insert(insert_at, grid));
        for i in insert_at + 1..layer_count() {
            layer_at(i).set_comp_index(i);
        }

        grid.set_comp_row(row);
        grid.set_comp_col(col);
        grid.set_comp_index(insert_at);
        grid.set_pending_comp_index_update(true);
    }

    grid.set_comp_height(height);
    grid.set_comp_width(width);
    if moved && valid && ui_comp_should_draw() {
        compose_under(grid);
    }
    moved
}

/// Take `grid` off the layer stack, if it is on it.
pub fn ui_comp_remove_grid(grid: GridRef) {
    debug_assert!(!grid.same(default_layer()), "grid != &default_grid");
    if grid.comp_index() == 0 {
        return; // The grid was not a layer.
    }
    if CURGRID.get().is_some_and(|cur| cur.same(grid)) {
        CURGRID.set(Some(default_layer()));
    }

    let removed_at = grid.comp_index();
    LAYERS.with_mut(|stack| {
        stack.remove(removed_at);
    });
    for i in removed_at..layer_count() {
        layer_at(i).set_comp_index(i);
    }
    grid.set_comp_index(0);
    grid.set_pending_comp_index_update(true);

    // Recompose the area the grid was covering. Inefficient when it was
    // itself overlapped: only the layers up to `comp_index` needed it.
    if ui_comp_should_draw() {
        compose_under(grid);
    }
}

/// Selects the layer `handle` names as the one coordinates are relative to.
pub fn ui_comp_set_grid(handle: Handle) -> bool {
    if CURGRID.get().is_some_and(|cur| cur.handle() == handle) {
        return true;
    }
    let found = LAYERS.with(|stack| stack.iter().find(|layer| layer.handle() == handle).copied());
    found.inspect(|&grid| CURGRID.set(Some(grid))).is_some()
}

/// Moves `grid` up to `new_index`, sliding everything it passes down one,
/// then recomposes each overlap it uncovered.
fn raise_grid(grid: GridRef, new_index: usize) {
    let old_index = grid.comp_index();
    for i in old_index..new_index {
        let above = layer_at(i + 1);
        LAYERS.with_mut(|stack| stack[i] = above);
        above.set_comp_index(i);
    }
    LAYERS.with_mut(|stack| stack[new_index] = grid);
    grid.set_comp_index(new_index);

    for i in old_index..new_index {
        let other = layer_at(i);
        let top = grid.comp_row().max(other.comp_row());
        let bot = (grid.comp_row() + grid.rows()).min(other.comp_row() + other.rows());
        let left = grid.comp_col().max(other.comp_col());
        let right = (grid.comp_col() + grid.cols()).min(other.comp_col() + other.cols());
        compose_area(top, bot, left, right);
    }
}

pub fn ui_comp_grid_cursor_goto(grid_handle: Integer, r: Integer, c: Integer) {
    if !ui_comp_set_grid(Handle::new(number_as_int(grid_handle))) {
        return;
    }
    let cursor_row = cur_layer().comp_row() + number_as_int(r);
    let cursor_col = cur_layer().comp_col() + number_as_int(c);

    // Upstream's TODO: for efficiency all grids should be configured before
    // `win_update` runs, rather than here.
    if !cur_layer().same(default_layer()) {
        let mut new_index = layer_count() - 1;
        while new_index > 1 && layer_at(new_index).zindex() > cur_layer().zindex() {
            new_index -= 1;
        }
        if cur_layer().comp_index() < new_index {
            raise_grid(cur_layer(), new_index);
        }
    }

    let default = default_layer();
    if cursor_col >= default.cols() || cursor_row >= default.rows() {
        return; // Upstream's TODO: this happens with 'writedelay'.
    }
    ui_composed_call_grid_cursor_goto(1, cursor_row.into(), cursor_col.into());
}

/// The grid that owns screen cell (`row`, `col`) for mouse purposes, if any
/// does.
pub(crate) fn ui_comp_mouse_focus(row: c_int, col: c_int) -> Option<GridRef> {
    if let Some(grid) = topmost_at(row, col, |grid| grid.mouse_enabled()) {
        return Some(grid);
    }
    if ui_has(UI_MULTIGRID) {
        // With `ext_multigrid` a window's grid is not composed and so has no
        // `comp_row`/`comp_col`; the window's own position stands in.
        for wp in windows_in_curtab() {
            let grid = wp.grid_alloc();
            let (winrow, wincol) = (wp.w_winrow(), wp.w_wincol());
            if grid.mouse_enabled()
                && row >= winrow
                && row < winrow + grid.rows()
                && col >= wincol
                && col < wincol + grid.cols()
            {
                return Some(grid);
            }
        }
    }
    None
}

/// The topmost grid at screen coordinates (`row`, `col`).
pub fn ui_comp_get_grid_at_coord(row: c_int, col: c_int) -> GridRef {
    if let Some(grid) = topmost_at(row, col, |_| true) {
        return grid;
    }
    for wp in windows_in_curtab() {
        let grid = wp.grid_alloc();
        let hidden = wp.config_hide();
        if grid.covers(row, col) && !hidden {
            return grid;
        }
    }
    default_layer()
}

/// Rebuilds `[startcol, endcol)` of `row` from every layer overlapping it,
/// and sends the result on.
///
/// The baseline implementation: always correct, but sometimes more work than
/// the downstream UI needed — see [`ui_comp_raw_line`], which forwards a line
/// untouched when nothing covers it.
fn compose_line(row: Integer, startcol: Integer, endcol: Integer, mut flags: LineFlags) {
    let default = default_layer();
    // With 'rightleft' `startcol` can be -1: no layer overlaps that, and the
    // assertions below would fail on it.
    let mut startcol = startcol.max(0);
    let mut endcol = endcol;
    // We may be starting on the right half of a double-width character, so
    // take in the left half too — and skip it in the output if it was not.
    // Every line, not only an invalid one: a valid line's redraw can start
    // in a float's double-width character too (d3be7d5db4).
    let (mut skipstart, mut skipend) = (0, 0);
    if startcol > 0 {
        startcol -= 1;
        skipstart = 1;
    }
    if endcol < Integer::from(default.cols()) {
        endcol += 1;
        skipend = 1;
    }

    let skips = (skipstart, skipend);
    let (top, skipstart, skipend) =
        BUFS.with_mut(|bufs| compose_into(bufs, row, startcol, endcol, skips));

    debug_assert!(endcol <= CHK_WIDTH.get().into(), "endcol <= chk_width");
    debug_assert!(row < CHK_HEIGHT.get().into(), "row < chk_height");

    // A line keeps its wrap flag only if it came from a full-width layer.
    if !top.is_some_and(|top| {
        top.same(default) || (top.comp_col() == 0 && top.cols() == COLUMNS.get())
    }) {
        flags &= !LINE_FLAG_WRAP;
    }

    let start = startcol + len_as_integer(skipstart);
    let end = endcol - len_as_integer(skipend);
    // `compose_into` filled `endcol - startcol` cells of both buffers, and
    // both skips are inside that range. Sending reaches no compositor state.
    BUFS.with(|bufs| {
        let (chars, attrs) = (&bufs.chars[skipstart..], &bufs.attrs[skipstart..]);
        ui_composed_call_raw_line(1, row, start, end, end, 0, flags, chars, attrs);
    });
}

/// Flattens `[startcol, endcol)` of `row` into `bufs`, answering the topmost
/// grid that contributed and the two skip counts as they ended up.
fn compose_into(
    bufs: &mut Bufs,
    row: Integer,
    startcol: Integer,
    endcol: Integer,
    skips: (usize, usize),
) -> (Option<GridRef>, usize, usize) {
    let default = default_layer();
    let (mut skipstart, mut skipend) = skips;
    let mut top = None;
    // Screen columns: a C `int` on both sides of the wire.
    let (start, end) = (number_as_int(startcol), number_as_int(endcol));
    let width = as_index(end - start);
    let line = &mut bufs.chars[..width];
    let attrbuf = &mut bufs.attrs[..width];
    // The backdrop 'winblend' and 'pumblend' blend against.
    let bg_off = default.row_start(number_as_int(row)) + as_index(start);

    let mut col = start;
    while col < end {
        // How far the topmost layer covering `col` owns.
        let mut until = 0;
        LAYERS.with(|stack| {
            for &g in stack {
                // Composing can run after a shrink was requested but before
                // the resize landed, so trust the smaller of the allocated
                // and the composed size — cells the resize invalidated must
                // not reach the scratch line.
                let grid_width = g.cols().min(g.comp_width());
                let grid_height = g.rows().min(g.comp_height());
                if Integer::from(g.comp_row()) > row
                    || row >= Integer::from(g.comp_row() + grid_height)
                    || g.comp_disabled()
                {
                    continue;
                }
                if g.comp_col() <= col && col < g.comp_col() + grid_width {
                    top = Some(g);
                    until = g.comp_col() + grid_width;
                } else if g.comp_col() > col {
                    until = until.min(g.comp_col());
                }
            }
        });
        until = until.min(end);

        debug_assert!(until > col, "until > col");
        debug_assert!(until <= default.cols(), "until <= default_grid.cols");
        let at = as_index(col - start);
        let n = as_index(until - col);

        // The default grid covers every column of every row it has, and is
        // the bottom layer, so some layer always won the column above.
        let mut grid = top.expect("a layer covers the column");
        if Integer::from(MSG_SEP_ROW.get()) == row && grid.comp_index() <= msg_layer().comp_index()
        {
            // Upstream's TODO: once floats have borders, the separator can
            // just be one around the message grid.
            grid = msg_layer();
            // SAFETY: the highlight table is built before anything draws.
            let sep_attr = hl_attr(HLF_MSGSEP);
            line[at..at + n].fill(MSG_SEP_CHAR.get());
            attrbuf[at..at + n].fill(sep_attr);
        } else {
            let grid_row = row - Integer::from(grid.comp_row());
            let off = grid.row_start(number_as_int(grid_row)) + as_index(col - grid.comp_col());
            grid.with_cells(off, n, |chars, attrs| {
                line[at..at + n].copy_from_slice(chars);
                attrbuf[at..at + n].copy_from_slice(attrs);
            });
            if grid.comp_col() + grid.cols() > until && grid.char_at(off + n) == ScreenChar::EMPTY {
                // The run ends on the left half of a double-width character;
                // show a space instead.
                line[at + n - 1] = ScreenChar::ascii(b' ');
                if at == 0 && n == 1 {
                    skipstart = 0;
                }
            }
        }

        if grid.blending() {
            default.with_cells(bg_off, width, |chars, attrs| {
                blend(
                    line,
                    attrbuf,
                    (chars, attrs),
                    at..at + n,
                    width,
                    blend_attrs,
                );
            });
        }

        // Tricky: an overlap that cut a double-width character in half must
        // show a space for the visible half.
        if line[at] == ScreenChar::EMPTY {
            line[at] = ScreenChar::ascii(b' ');
            if Integer::from(col) == endcol - 1 {
                skipend = 0;
            }
        } else if at == 0 && n > 1 && line[1] == ScreenChar::EMPTY {
            skipstart = 0;
        }

        col = until;
    }
    // A zero-width range leaves both skips at 0 either way, so nothing the
    // upstream read one cell before the buffer could have changed.
    if width > 0 && line[width - 1] == ScreenChar::EMPTY {
        skipend = 0;
    }

    let fatal = RDB_FLAGS.get() & OPT_RDB_FLAG_INVALID != 0;
    clear_invalid_attrs(attrbuf, skipstart..width - skipend, fatal);
    (top, skipstart, skipend)
}

/// C's `hl_blend_attrs`, as [`blend`] wants it.
fn blend_attrs(back: ScreenAttr, front: ScreenAttr, thru: &mut bool) -> ScreenAttr {
    hl_blend_attrs(back, front, thru) as ScreenAttr
}

/// Paints an area in one of the `'redrawdebug'` colours, so the work the
/// compositor did is visible on screen.
fn compose_debug(rows: (Integer, Integer), cols: (Integer, Integer), syn_id: c_int, delay: bool) {
    let ((startrow, mut endrow), (startcol, mut endcol)) = (rows, cols);
    if RDB_FLAGS.get() & OPT_RDB_FLAG_COMPOSITOR == 0 || startcol >= endcol {
        return;
    }
    let default = default_layer();
    endrow = endrow.min(default.rows().into());
    endcol = endcol.min(default.cols().into());
    let attr = Integer::from(syn_id2attr(syn_id));

    if delay {
        debug_delay(endrow - startrow);
    }
    for r in number_as_int(startrow)..number_as_int(endrow) {
        let row = Integer::from(r);
        // The chunk is empty on the wire (`startcol` twice), so only the
        // clear out to `endcol` reaches the UI.
        ui_composed_call_raw_line(1, row, startcol, startcol, endcol, attr, 0, &[], &[]);
    }
    if delay {
        debug_delay(endrow - startrow);
    }
}

/// Flushes and sleeps, so `'redrawdebug'`'s overlay is visible before the
/// real content replaces it. `'writedelay'` is the unit.
fn debug_delay(lines: Integer) {
    ui_call_flush();
    let wd = p_wd().unsigned_abs();
    let factor = lines.clamp(1, 5).cast_unsigned();
    os_sleep(factor * wd);
}

/// Recomposes every row of an area.
fn compose_area<T: Into<Integer>>(startrow: T, endrow: T, startcol: T, endcol: T) {
    let (startrow, startcol) = (startrow.into(), startcol.into());
    let (endrow, endcol) = (endrow.into(), endcol.into());
    let recompose = DBGHL_RECOMPOSE.get();
    compose_debug((startrow, endrow), (startcol, endcol), recompose, true);
    let default = default_layer();
    let endrow = endrow.min(default.rows().into());
    let endcol = endcol.min(default.cols().into());
    if endcol <= startcol {
        return;
    }
    for r in number_as_int(startrow)..number_as_int(endrow) {
        compose_line(r.into(), startcol, endcol, LINE_FLAG_INVALID);
    }
}

/// Recompose the area `grid` covers, after its layer moved in the stack.
pub(crate) fn ui_comp_compose_grid(grid: GridRef) {
    if ui_comp_should_draw() {
        compose_under(grid);
    }
}

/// Recomposes the area under `grid`.
fn compose_under(grid: GridRef) {
    let bot = grid.comp_row() + grid.rows();
    let right = grid.comp_col() + grid.cols();
    compose_area(grid.comp_row(), bot, grid.comp_col(), right);
}

/// C's `DLOG`, for the two geometry complaints below.
fn dlog(line: u32, what: &str, value: Integer, grid: Integer) {
    logmsg!(
        LOGLVL_DBG,
        c"ui_comp_raw_line",
        line,
        "compositor: invalid {what} {value} on grid {grid}"
    );
}

/// One drawn line, straight from the grid the editor drew it into: either
/// forwarded as it is, or recomposed when something covers it. `chunk` and
/// `attrs` hold at least `endcol - startcol` cells each.
#[expect(clippy::too_many_arguments, reason = "one parameter per wire field")]
pub fn ui_comp_raw_line(
    grid: Integer,
    row: Integer,
    startcol: Integer,
    endcol: Integer,
    clearcol: Integer,
    clearattr: Integer,
    mut flags: LineFlags,
    chunk: &[ScreenChar],
    attrs: &[ScreenAttr],
) {
    if !ui_comp_should_draw() || !ui_comp_set_grid(Handle::new(number_as_int(grid))) {
        return;
    }
    let cur = cur_layer();
    let row = row + Integer::from(cur.comp_row());
    let startcol = startcol + Integer::from(cur.comp_col());
    let mut endcol = endcol + Integer::from(cur.comp_col());
    let mut clearcol = clearcol + Integer::from(cur.comp_col());
    if !cur.same(default_layer()) {
        flags &= !LINE_FLAG_WRAP;
    }
    debug_assert!(endcol <= clearcol, "endcol <= clearcol");

    // Upstream's TODO: this should not be necessary, but on some resize paths
    // a window is drawn against the older, larger screen size.
    let default = default_layer();
    if row >= Integer::from(default.rows()) {
        dlog(580, "row", row, grid);
        return;
    }
    if clearcol > Integer::from(default.cols()) {
        dlog(585, "last column", clearcol, grid);
        if startcol >= Integer::from(default.cols()) {
            return;
        }
        clearcol = default.cols().into();
        endcol = endcol.min(clearcol);
    }

    let covered = curgrid_covered_above(
        number_as_int(row),
        number_as_int(row),
        number_as_int(startcol),
        number_as_int(clearcol),
    );
    // Upstream's TODO: `compose_line` should learn to respect clearing, and
    // be optimized for uncovered lines.
    if flags & LINE_FLAG_INVALID != 0 || covered || cur.blending() {
        let composed = DBGHL_COMPOSED.get();
        compose_debug((row, row + 1), (startcol, clearcol), composed, true);
        compose_line(row, startcol, clearcol, flags);
    } else {
        let (normal, clear) = (DBGHL_NORMAL.get(), DBGHL_CLEAR.get());
        compose_debug(
            (row, row + 1),
            (startcol, endcol),
            normal,
            endcol >= clearcol,
        );
        compose_debug((row, row + 1), (endcol, clearcol), clear, true);
        let n = as_index(number_as_int(endcol - startcol).max(0));
        debug_assert!(attrs[..n].iter().all(|&attr| attr >= 0), "attrs[i] >= 0");
        let (cc, ca) = (clearcol, clearattr);
        ui_composed_call_raw_line(1, row, startcol, endcol, cc, ca, flags, chunk, attrs);
    }
}

/// Marks the screen invalid — it is about to be cleared, and floats must not
/// be redrawn until it has been. Answers the previous state.
pub fn ui_comp_set_screen_valid(valid: bool) -> bool {
    let old_val = VALID_SCREEN.get();
    VALID_SCREEN.set(valid);
    if !valid {
        MSG_SEP_ROW.set(-1);
    }
    old_val
}

/// Moves the message grid to `row`, recomposing what it uncovered.
pub fn ui_comp_msg_set_pos(
    _grid: Integer,
    row: Integer,
    scrolled: Boolean,
    sep_char: &ApiString,
    _zindex: Integer,
    _compindex: Integer,
) {
    let msg = msg_layer();
    msg.set_pending_comp_index_update(true);
    msg.set_comp_row(number_as_int(row));
    if scrolled && row > 0 {
        MSG_SEP_ROW.set(number_as_int(row) - 1);
        if !sep_char.data().is_null() {
            MSG_SEP_CHAR.set(schar_from_buf(sep_char.as_bytes()));
        }
    } else {
        MSG_SEP_ROW.set(-1);
    }

    let was_at = MSG_CURRENT_ROW.get();
    if row > Integer::from(was_at) && ui_comp_should_draw() {
        let first_row = Integer::from((was_at - 1).max(0));
        compose_area(first_row, row, 0, default_layer().cols().into());
    } else if row < Integer::from(was_at)
        && ui_comp_should_draw()
        && (was_at < ROWS.get() || (scrolled && !MSG_WAS_SCROLLED.get()))
    {
        let delta = was_at - number_as_int(row);
        if msg.blending() {
            let first_row = (number_as_int(row) - c_int::from(scrolled)).max(0);
            compose_area(first_row, ROWS.get() - delta, 0, COLUMNS.get());
        } else {
            // Scroll the separator together with the message text.
            let first_row = (number_as_int(row) - c_int::from(MSG_WAS_SCROLLED.get())).max(0);
            let (bot, right) = (Integer::from(ROWS.get()), Integer::from(COLUMNS.get()));
            ui_composed_call_grid_scroll(1, first_row.into(), bot, 0, right, delta.into(), 0);
            if scrolled && !MSG_WAS_SCROLLED.get() && row > 0 {
                compose_area(row - 1, row, 0, COLUMNS.get().into());
            }
        }
    }

    MSG_CURRENT_ROW.set(number_as_int(row));
    MSG_WAS_SCROLLED.set(scrolled);
}

/// Whether a layer above `CURGRID` intersects the screen rectangle `top`..=`bot`
/// by `left`..=`right` (73cfc3ca03). A layer elsewhere does not force the
/// covered grid to be recomposed, so ui2's message floats leave scrolling
/// to `grid_scroll`. The message grid's `'msgsep'` row counts as part of it.
fn curgrid_covered_above(top: c_int, bot: c_int, left: c_int, right: c_int) -> bool {
    (cur_layer().comp_index() + 1..layer_count())
        .map(layer_at)
        .any(|layer| {
            let sep_row = layer.same(msg_layer()) && MSG_WAS_SCROLLED.get();
            let layer_top = layer.comp_row() - c_int::from(sep_row);
            let layer_bot = layer.comp_row() + layer.comp_height() - 1;
            let layer_left = layer.comp_col();
            let layer_right = layer.comp_col() + layer.comp_width() - 1;
            right >= layer_left && left <= layer_right && bot >= layer_top && top <= layer_bot
        })
}

pub fn ui_comp_grid_scroll(
    grid: Integer,
    top: Integer,
    bot: Integer,
    left: Integer,
    right: Integer,
    rows: Integer,
    cols: Integer,
) {
    if !ui_comp_should_draw() || !ui_comp_set_grid(Handle::new(number_as_int(grid))) {
        return;
    }
    let cur = cur_layer();
    let top = top + Integer::from(cur.comp_row());
    let bot = bot + Integer::from(cur.comp_row());
    let left = left + Integer::from(cur.comp_col());
    let right = right + Integer::from(cur.comp_col());
    let covered = curgrid_covered_above(
        number_as_int(top),
        number_as_int(bot),
        number_as_int(left),
        number_as_int(right),
    );

    if covered || cur.blending() {
        // Upstream's TODO: check whether the rectangles overlap at all, and
        // work out the subareas that could still scroll.
        let recompose = DBGHL_RECOMPOSE.get();
        compose_debug((top, bot), (left, right), recompose, true);
        for r in number_as_int(top + (-rows).max(0))..number_as_int(bot - rows.max(0)) {
            // Upstream's TODO: a workaround for `win_update` scrolling twice
            // in a row, the second over space the first invalidated.
            let row_off = cur.row_start(r - cur.comp_row());
            let off = row_off + as_index(number_as_int(left)) - as_index(cur.comp_col());
            if cur.attr_at(off) >= 0 {
                compose_line(r.into(), left, right, 0);
            }
        }
    } else {
        ui_composed_call_grid_scroll(1, top, bot, left, right, rows, cols);
        if RDB_FLAGS.get() & OPT_RDB_FLAG_COMPOSITOR != 0 {
            debug_delay(2);
        }
    }
}

/// Resizes the composed screen, and with it the scratch line.
pub fn ui_comp_grid_resize(grid: Integer, width: Integer, height: Integer) {
    if grid == 1 {
        ui_composed_call_grid_resize(1, width, height);
        CHK_WIDTH.set(number_as_int(width));
        CHK_HEIGHT.set(number_as_int(height));
        let new_bufsize = as_index(number_as_int(width));
        BUFS.with_mut(|bufs| {
            if bufs.chars.len() != new_bufsize {
                bufs.chars = vec![ScreenChar::EMPTY; new_bufsize];
                bufs.attrs = vec![0; new_bufsize];
            }
        });
    }
}
