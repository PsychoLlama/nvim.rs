//! The compositor's place in the editor: the stack of grids a UI without
//! `ext_multigrid` sees as one screen.
//!
//! Stacking the grids and making lines from them is the `nvim-compositor`
//! crate's. Here is what it is given: the editor's grids ([`GridRef`]),
//! where they are (each grid keeps its `comp_*` placement, which the UIs
//! with grids of their own are told too), the highlights it blends and
//! overlays with, and the composed UIs its lines go to. The stack lives in
//! [`COMPOSITOR`]; every entry point borrows it for the one call, and what
//! the call reaches through the host -- the grids, the highlights, the
//! remote UIs -- never comes back to it.
//!
//! Derived from Neovim's `src/nvim/ui_compositor.c`. Copyright Neovim
//! contributors; licensed under the Apache License, Version 2.0, as recorded
//! in `LICENSE.txt`.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int};
use core::ops::Range;

use compositor::{Area, Compositor, Host, LineFlags as Flags, Overlay, ScreenLine};
use screengrid::Cells;

use crate::global_cell::GlobalCell;
use crate::grid::{GridRef, default_grid_ref, schar_from_buf};
use crate::highlight::hl_blend_attrs;
use crate::highlight::namespace::hl_attr;
use crate::highlight_group::{HLF_MSGSEP, syn_check_group, syn_id2attr};
use crate::message::msg_grid_ref;
use crate::narrow::number_as_int;
use crate::option::vars::{RDB_FLAGS, p_wd};
use crate::options::{OPT_RDB_FLAG_COMPOSITOR, OPT_RDB_FLAG_INVALID};
use crate::os::time::os_sleep;
use crate::types::{ApiString, Boolean, Integer, ScreenAttr, ScreenChar};
use crate::ui::state::{COLUMNS, ROWS};
use crate::ui::state::{LINE_FLAG_INVALID, LINE_FLAG_WRAP, UI_MULTIGRID};
use crate::ui::state::{LineFlags, RemoteUI};
use crate::ui::{
    ui_call_flush, ui_composed_call_grid_cursor_goto, ui_composed_call_grid_resize,
    ui_composed_call_grid_scroll, ui_composed_call_raw_line, ui_has,
};
use crate::winlayer::Win;
use crate::winlayer::windows as windows_in_curtab;

/// The stack of grids, and the line it is making.
static COMPOSITOR: GlobalCell<Compositor<GridRef>> = GlobalCell::new(Compositor::new());

/// Highlight ids for the `'redrawdebug'` overlays, in [`overlay_slot`]'s
/// order.
static OVERLAY_GROUPS: GlobalCell<[c_int; 4]> = GlobalCell::new([0; 4]);

/// Where an overlay's highlight id is kept.
fn overlay_slot(overlay: Overlay) -> usize {
    match overlay {
        Overlay::Forwarded => 0,
        Overlay::Cleared => 1,
        Overlay::Composed => 2,
        Overlay::Recomposed => 3,
    }
}

/// The editor, as the compositor sees it.
struct Editor;

/// A wire flag word as the compositor's flags.
fn flags_from_wire(flags: LineFlags) -> Flags {
    Flags {
        wrap: flags & LINE_FLAG_WRAP != 0,
        invalid: flags & LINE_FLAG_INVALID != 0,
    }
}

/// The compositor's flags as a wire flag word.
fn flags_to_wire(flags: Flags) -> LineFlags {
    let wrap = if flags.wrap { LINE_FLAG_WRAP } else { 0 };
    let invalid = if flags.invalid { LINE_FLAG_INVALID } else { 0 };
    wrap | invalid
}

impl Host for Editor {
    type Grid = GridRef;

    fn number(&self, grid: GridRef) -> i32 {
        grid.handle().get()
    }

    fn size(&self, grid: GridRef) -> (i32, i32) {
        (grid.rows(), grid.cols())
    }

    fn placement(&self, grid: GridRef) -> Area {
        Area {
            row: grid.comp_row(),
            col: grid.comp_col(),
            rows: grid.comp_height(),
            cols: grid.comp_width(),
        }
    }

    fn place(&self, grid: GridRef, area: Area) {
        grid.set_comp_row(area.row);
        grid.set_comp_col(area.col);
        grid.set_comp_height(area.rows);
        grid.set_comp_width(area.cols);
    }

    fn zindex(&self, grid: GridRef) -> i32 {
        grid.zindex()
    }

    fn blending(&self, grid: GridRef) -> bool {
        grid.blending()
    }

    fn restacked(&self, grid: GridRef, index: usize) {
        grid.set_comp_index(index);
    }

    fn glyph(&self, grid: GridRef, row: i32, col: i32) -> ScreenChar {
        grid.glyph(row, col)
    }

    fn attr(&self, grid: GridRef, row: i32, col: i32) -> ScreenAttr {
        grid.attr(row, col)
    }

    fn with_cells<R>(
        &self,
        grid: GridRef,
        row: i32,
        cols: Range<i32>,
        f: impl FnOnce(Cells<'_>) -> R,
    ) -> R {
        grid.with_cells(row, cols, f)
    }

    fn screen_size(&self) -> (i32, i32) {
        (ROWS.get(), COLUMNS.get())
    }

    fn blend(&self, below: ScreenAttr, above: ScreenAttr, through: &mut bool) -> ScreenAttr {
        hl_blend_attrs(below, above, through)
    }

    fn separator_attr(&self) -> ScreenAttr {
        hl_attr(HLF_MSGSEP)
    }

    fn line(&self, line: ScreenLine<'_>) {
        ui_composed_call_raw_line(
            1,
            line.row.into(),
            line.start.into(),
            line.end.into(),
            line.clear.into(),
            line.clear_attr.into(),
            flags_to_wire(line.flags),
            line.cells.glyphs,
            line.cells.attrs,
        );
    }

    fn scroll(&self, rows: Range<i32>, cols: Range<i32>, by_rows: i32, by_cols: i32) {
        ui_composed_call_grid_scroll(
            1,
            rows.start.into(),
            rows.end.into(),
            cols.start.into(),
            cols.end.into(),
            by_rows.into(),
            by_cols.into(),
        );
    }

    fn cursor_goto(&self, row: i32, col: i32) {
        ui_composed_call_grid_cursor_goto(1, row.into(), col.into());
    }

    fn resize(&self, width: i32, height: i32) {
        ui_composed_call_grid_resize(1, width.into(), height.into());
    }

    fn overlays(&self) -> bool {
        RDB_FLAGS.get() & OPT_RDB_FLAG_COMPOSITOR != 0
    }

    fn overlay_attr(&self, overlay: Overlay) -> ScreenAttr {
        syn_id2attr(OVERLAY_GROUPS.get()[overlay_slot(overlay)])
    }

    /// Flush, and sleep for `'writedelay'` once per row, up to five.
    fn pause(&self, rows: i32) {
        ui_call_flush();
        let factor = u64::from(rows.clamp(1, 5).unsigned_abs());
        os_sleep(factor * p_wd().unsigned_abs());
    }

    /// With `'redrawdebug'`'s `invalid`, a cell sent before it was drawn
    /// ends the editor, so the bug that did it can be caught in the act.
    fn unshown(&self) {
        if RDB_FLAGS.get() & OPT_RDB_FLAG_INVALID != 0 {
            std::process::abort();
        }
    }
}

/// Run `f` on the compositor and the editor around it.
fn with_compositor<R>(f: impl FnOnce(&mut Compositor<GridRef>, &Editor) -> R) -> R {
    COMPOSITOR.with_mut(|compositor| f(compositor, &Editor))
}

pub fn ui_comp_init() {
    with_compositor(|compositor, _| compositor.init(default_grid_ref()));
}

pub fn ui_comp_syn_init() {
    let names = [
        c"RedrawDebugNormal",
        c"RedrawDebugClear",
        c"RedrawDebugComposed",
        c"RedrawDebugRecompose",
    ];
    OVERLAY_GROUPS.set(names.map(syn_group));
}

/// The id of a highlight group, defining it if it is new.
fn syn_group(name: &'static CStr) -> c_int {
    syn_check_group(name.to_bytes())
}

/// Starts drawing for `ui` from the flattened grid.
pub fn ui_comp_attach(ui: &mut RemoteUI) {
    with_compositor(|compositor, _| compositor.attach());
    ui.composed = true;
}

/// Stops drawing for `ui`, if it was drawn for.
pub fn ui_comp_detach(ui: &mut RemoteUI) {
    if ui.composed {
        with_compositor(|compositor, _| compositor.detach());
        ui.composed = false;
    }
}

pub fn ui_comp_should_draw() -> bool {
    COMPOSITOR.with(Compositor::should_draw)
}

/// Moves `grid`, a layer whose `zindex` changed, up (`raise`) or down the
/// stack until it is in order again.
pub fn ui_comp_layers_adjust(grid: GridRef, raise: bool) {
    with_compositor(|compositor, editor| compositor.restack(editor, grid, raise));
}

/// Places `grid` at (`col`, `row`) with a `width` × `height` size, adding it
/// as a new layer if it is not one already. Answers whether it moved.
///
/// A new grid with the current window's `zindex` goes under that window,
/// unless it is to be `on_top`.
pub fn ui_comp_put_grid(
    grid: GridRef,
    row: c_int,
    col: c_int,
    height: c_int,
    width: c_int,
    valid: bool,
    on_top: bool,
) -> bool {
    let beneath = if on_top {
        None
    } else {
        Win::current_or_none().map(Win::grid_alloc)
    };
    let area = Area {
        row,
        col,
        rows: height,
        cols: width,
    };
    with_compositor(|compositor, editor| compositor.put(editor, grid, area, valid, beneath))
}

/// Take `grid` off the layer stack, if it is on it.
pub fn ui_comp_remove_grid(grid: GridRef) {
    with_compositor(|compositor, editor| compositor.remove(editor, grid));
}

pub fn ui_comp_grid_cursor_goto(grid: Integer, row: Integer, col: Integer) {
    let (grid, row, col) = (number_as_int(grid), number_as_int(row), number_as_int(col));
    with_compositor(|compositor, editor| compositor.cursor_goto(editor, grid, row, col));
}

/// The grid that owns screen cell (`row`, `col`) for mouse purposes, if any
/// does.
pub(crate) fn ui_comp_mouse_focus(row: c_int, col: c_int) -> Option<GridRef> {
    let enabled = |grid: GridRef| grid.mouse_enabled();
    if let Some(grid) = COMPOSITOR.with(|stack| stack.topmost_at(&Editor, row, col, enabled)) {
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
    if let Some(grid) = COMPOSITOR.with(|stack| stack.topmost_at(&Editor, row, col, |_| true)) {
        return grid;
    }
    for wp in windows_in_curtab() {
        let grid = wp.grid_alloc();
        let hidden = wp.config_hide();
        if grid.covers(row, col) && !hidden {
            return grid;
        }
    }
    default_grid_ref()
}

/// Recompose the area `grid` covers, after its layer moved in the stack.
pub(crate) fn ui_comp_compose_grid(grid: GridRef) {
    with_compositor(|compositor, editor| compositor.compose_grid(editor, grid));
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
    flags: LineFlags,
    chunk: &[ScreenChar],
    attrs: &[ScreenAttr],
) {
    let line = ScreenLine {
        row: number_as_int(row),
        start: number_as_int(startcol),
        end: number_as_int(endcol),
        clear: number_as_int(clearcol),
        clear_attr: number_as_int(clearattr),
        flags: flags_from_wire(flags),
        cells: Cells {
            glyphs: chunk,
            attrs,
        },
    };
    let grid = number_as_int(grid);
    with_compositor(|compositor, editor| compositor.line(editor, grid, line));
}

/// Marks the screen invalid — it is about to be cleared, and floats must not
/// be redrawn until it has been. Answers the previous state.
pub fn ui_comp_set_screen_valid(valid: bool) -> bool {
    with_compositor(|compositor, _| compositor.set_screen_valid(valid))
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
    let separator = (!sep_char.data().is_null()).then(|| schar_from_buf(sep_char.as_bytes()));
    let row = number_as_int(row);
    let grid = msg_grid_ref();
    with_compositor(|compositor, editor| {
        compositor.message_at(editor, grid, row, scrolled, separator);
    });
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
    let grid = number_as_int(grid);
    let rows_at = number_as_int(top)..number_as_int(bot);
    let cols_at = number_as_int(left)..number_as_int(right);
    let (by_rows, by_cols) = (number_as_int(rows), number_as_int(cols));
    with_compositor(|compositor, editor| {
        compositor.scroll(editor, grid, rows_at, cols_at, by_rows, by_cols);
    });
}

/// Resizes the composed screen, and with it the scratch line.
pub fn ui_comp_grid_resize(grid: Integer, width: Integer, height: Integer) {
    if grid == 1 {
        let (width, height) = (number_as_int(width), number_as_int(height));
        with_compositor(|compositor, editor| compositor.resize(editor, width, height));
    }
}
