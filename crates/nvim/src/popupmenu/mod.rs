#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

pub(crate) mod state;
use crate::grid::DEFAULT_GRID_HANDLE;
use crate::winlayer::cmdline_window;
use core::ffi::{CStr, c_int, c_uint};
use std::rc::Rc;

use crate::api::buffer::nvim_buf_set_lines;
use crate::api::win_config::{BORDER_NONE, BORDER_SHADOW, parse_winborder};
use crate::autocmd::{block_autocmds, unblock_autocmds};
use crate::buffer::{buf_clear, buf_is_nofile, current_buf};
use crate::charset::{ptr2cells_at, strsize, transstr_owned};
use crate::cmdexpand::{cmdline_compl_is_fuzzy, cmdline_compl_pattern};
use crate::drawscreen::state::{CMDLINE_ROW, REDRAWING_DISABLED};
use crate::drawscreen::{
    UPD_NOT_VALID, UPD_SOME_VALID, conceal_cursor_line, redraw_later, setcursor_mayforce,
    update_screen,
};
use crate::ex_cmds::{do_ecmd, prepare_tagpreview};
use crate::fuzzy::fuzzy_match_str_with_pos;
use crate::global_cell::GlobalCell;
use crate::grid::{
    GridRef, default_grid_ref, get_win_by_grid_handle, grid_alloc, grid_assign_handle,
    grid_draw_border, grid_line_fill, grid_line_flush, grid_line_put_schar, grid_line_puts,
    grid_of_view, schar_from_ascii, schar_from_str, screengrid_line_start,
};
use crate::highlight::Hlf;
use crate::highlight::{hl_combine_attr, hl_get_ui_attr, win_hl_attr};
use crate::highlight_group::{
    HLF_PBR, HLF_PMNI, HLF_PMSI, HLF_PNI, HLF_PNK, HLF_PNX, HLF_PSB, HLF_PSI, HLF_PSK, HLF_PST,
    HLF_PSX, syn_check_group,
};
use crate::input::{vgetc, vungetc};
use crate::insexpand::{
    compl_match_curr_select, get_cot_flags, ins_compl_active, ins_compl_leader_str,
};
use crate::mbyte::{c_cells_at, c_cluster_len, c_string_cells, strnicmp_in};
use crate::memory::XString;
use crate::menu::VimMenu;
use crate::menu::{execute_menu, get_menu_mode_flag, menu_find};
use crate::message::{E_MENU_ONLY_EXISTS_IN_ANOTHER_MODE, emsg};
use crate::mouse::state::{MOUSE_COL, MOUSE_GRID, MOUSE_ROW};
use crate::mouse::{MousePos, find_win_outer};
use crate::r#move::{update_topline, validate_cheight, validate_cursor, validate_cursor_col};
use crate::option::defs::OptVal;
use crate::option::set_option_value_give_err;
use crate::option::vars::{CIA_FLAGS, p_mousemev, p_pb, p_ph, p_pmw, p_pumborder, p_pvh, p_pw};
use crate::options::{
    OPT_BUFHIDDEN, OPT_BUFLISTED, OPT_BUFTYPE, OPT_COT_FLAG_FUZZY, OPT_COT_FLAG_POPUP,
    OPT_COT_FLAG_PREVIEW, OPT_DIFF, OPT_SWAPFILE,
};
use crate::os::cshim::gettext;
use crate::os::libc::uint32_t;
use crate::plines::{plines_m_win, win_linetabsize};
use crate::popupmenu::state::PumItem;
use crate::popupmenu::state::{MUST_REDRAW_PUM, PUM_GRID, PUM_WANT, PumWant};
use crate::state::MODE_CMDLINE;
use crate::state::mode::STATE;
use crate::statusline::hl_attr;
use crate::strings::reversed_text;
use crate::tag::state::G_DO_TAGPREVIEW;
use crate::types::{
    ApiString, BOOL_VAR_FALSE, BOOL_VAR_TRUE, BufferHandle, Dict, Float, Handle, Integer, LineNr,
    Object, OptInt, ScreenAttr, ScreenChar, VarNumber, WinConfig, WinKind,
};
use crate::ui::state::{COLUMNS, ROWS};
use crate::ui::state::{UI_CMDLINE, UI_MULTIGRID, UI_POPUPMENU, UI_WILDMENU};
use crate::ui::{
    ui_call_grid_destroy, ui_call_grid_resize, ui_call_option_set, ui_call_popupmenu_hide,
    ui_call_popupmenu_select, ui_call_popupmenu_show, ui_call_win_close, ui_call_win_float_pos,
    ui_has, ui_pum_get_height, ui_pum_get_pos,
};
use crate::ui_compositor::{ui_comp_put_grid, ui_comp_remove_grid};
use crate::undo::NO_U_SYNC;
use crate::window::{goto_tabpage_tp, valid_tab, valid_win, win_enter, win_setheight};
use crate::winfloat::{win_config_float, win_float_close, win_float_find, win_float_special};
use crate::winlayer::graph::CMDWIN_BUF;
use crate::winlayer::{Win, windows};

// The carve of the transpiled module; see each child's docs.
mod layout;
pub(crate) use self::layout::*;
mod draw;
pub use self::draw::*;
mod preview;
pub use self::preview::*;
mod menu;
pub use self::menu::*;

pub const Z_INDEX_CMDLINE_POPUP_MENU: ::core::ffi::c_int = 250;
pub const Z_INDEX_POPUP_MENU: ::core::ffi::c_int = 100;
pub(crate) use crate::insexpand::{CPT_ABBR, CPT_KIND, CPT_MENU};

// The menu's state. Every one of these is written by one of the placement
// steps in `layout` and read by `draw`; they are separate cells rather than
// one struct because `pum_set_selected` re-enters the editor (autocommands,
// `update_screen`) between writes, and no borrow may span that.

/// The items being shown: the rows [`pum_display`] was handed, shared with
/// whoever built them, or `pum_show_popupmenu`'s own; `None` while the menu
/// is down.
static PUM_ARRAY: GlobalCell<Option<Rc<[PumItem]>>> = GlobalCell::new(None);
/// Number of items in `PUM_ARRAY`.
static PUM_SIZE: GlobalCell<c_int> = GlobalCell::new(0);
/// Index of the selected item, or -1.
static PUM_SELECTED: GlobalCell<c_int> = GlobalCell::new(0);
/// Index of the item on the menu's top row.
static PUM_FIRST: GlobalCell<c_int> = GlobalCell::new(0);

/// Number of rows the menu shows.
static PUM_HEIGHT: GlobalCell<c_int> = GlobalCell::new(0);
/// Cells the item text may use, excluding padding and the scrollbar.
static PUM_WIDTH: GlobalCell<c_int> = GlobalCell::new(0);
/// Width of the widest `word`.
static PUM_BASE_WIDTH: GlobalCell<c_int> = GlobalCell::new(0);
/// Width of the `kind` column, including its separating space.
static PUM_KIND_WIDTH: GlobalCell<c_int> = GlobalCell::new(0);
/// Width of the `menu` column, including its separating space.
static PUM_EXTRA_WIDTH: GlobalCell<c_int> = GlobalCell::new(0);
/// One when there is a scrollbar, zero when there is not.
static PUM_SCROLLBAR: GlobalCell<c_int> = GlobalCell::new(0);
/// The menu is drawn `'rightleft'`.
static PUM_RL: GlobalCell<bool> = GlobalCell::new(false);

/// Handle of the grid the position below is relative to.
static PUM_ANCHOR_GRID: GlobalCell<c_int> = GlobalCell::new(0);
/// Top row of the menu.
static PUM_ROW: GlobalCell<c_int> = GlobalCell::new(0);
/// Left column of the menu, or its right column under `'rightleft'`.
static PUM_COL: GlobalCell<c_int> = GlobalCell::new(0);
/// Offsets from grid coordinates back to window-relative ones.
static PUM_WIN_ROW_OFFSET: GlobalCell<c_int> = GlobalCell::new(0);
static PUM_WIN_COL_OFFSET: GlobalCell<c_int> = GlobalCell::new(0);
/// Left column before padding and the scrollbar, and the column after them.
static PUM_LEFT_COL: GlobalCell<c_int> = GlobalCell::new(0);
static PUM_RIGHT_COL: GlobalCell<c_int> = GlobalCell::new(0);
/// The menu is above the cursor line rather than below it.
static PUM_ABOVE: GlobalCell<bool> = GlobalCell::new(false);

/// The menu is wanted on screen.
static PUM_IS_VISIBLE: GlobalCell<bool> = GlobalCell::new(false);
/// The menu's grid (or the external UI's menu) is still up.
pub(super) static PUM_IS_DRAWN: GlobalCell<bool> = GlobalCell::new(false);
/// The UI draws the menu itself; nothing here paints anything.
static PUM_EXTERNAL: GlobalCell<bool> = GlobalCell::new(false);
/// The screen was cleared, so the whole grid has to be sent again.
static PUM_INVALID: GlobalCell<bool> = GlobalCell::new(false);

/// The items the menu is showing, empty while it is down.
///
/// A share of the cell's rows rather than a borrow of it: drawing a row and
/// filling the info window both run code that may take the menu down or
/// replace it (`pum_set_selected` fires autocommands), and the rows this
/// answers stay good across that -- they own their text.
#[inline]
fn pum_items() -> Rc<[PumItem]> {
    PUM_ARRAY
        .with(|rows| rows.clone())
        .unwrap_or_else(|| Rc::from([]))
}

/// Cells `'pumborder'` costs on each side of the menu.
///
/// Zero for no border, one for the shadow style — which only darkens the
/// right and bottom edges — and two for any of the box styles.
#[inline]
fn pum_border_width() -> c_int {
    p_pumborder(|border| {
        if border.is_empty() || border == BORDER_NONE {
            0
        } else if border == BORDER_SHADOW {
            1
        } else {
            2
        }
    })
}

/// Where the menu is anchored: the position the placement is computed from.
#[derive(Debug)]
struct PumAnchor {
    /// The window the menu belongs to. `None` only for a cmdline menu with
    /// no cmdline window, which is why the placement code guards on it.
    target_win: Option<Win>,
    /// Grid row of the line the menu hangs off.
    win_row: c_int,
    /// Grid column the menu is aligned with.
    cursor_col: c_int,
    /// Rows the menu may not draw above/below.
    above_row: c_int,
    below_row: c_int,
}

/// Work out the anchor, and set `PUM_ANCHOR_GRID` and the two offsets.
///
/// `cmd_startcol` is the column of the completed match, and only means
/// anything for a cmdline menu.
fn pum_compute_anchor(cmd_startcol: c_int) -> PumAnchor {
    let win = Win::current();
    let cmdline = STATE.get() & MODE_CMDLINE != 0;
    let target_win = if cmdline { cmdline_window() } else { Some(win) };
    let mut above_row = 0;
    let mut below_row = if cmdline {
        CMDLINE_ROW.get()
    } else {
        CMDLINE_ROW.get().max(win.w_winrow() + win.w_view_height())
    };

    PUM_WIN_ROW_OFFSET.set(0);
    PUM_WIN_COL_OFFSET.set(0);

    let (mut win_row, mut cursor_col);
    if cmdline {
        // wildoptions=pum
        let cw = cmdline_window();
        win_row = match cw {
            Some(cw) => cw.w_wrow(),
            None if ui_has(UI_CMDLINE) => 0,
            None => CMDLINE_ROW.get(),
        };
        cursor_col = cw.map_or(0, |cw| cw.read().w_config._cmdline_offset) + cmd_startcol;
        cursor_col %= cw.map_or_else(|| COLUMNS.get(), |cw| cw.w_view_width());
        PUM_ANCHOR_GRID.set(if ui_has(UI_CMDLINE) {
            -1
        } else {
            DEFAULT_GRID_HANDLE.get()
        });
    } else {
        // The start of the completed word.
        win_row = win.w_wrow();
        let mut wcol = win.w_wcol();
        // `w_wcol` does not account for text concealed before the cursor:
        // shift by the offset `win_line` recorded for the cursor line so the
        // menu lines up with the visible text.
        if win.wo_cole() > 0 && conceal_cursor_line(win) {
            wcol = (wcol - win.w_wcol_conceal_off()).max(0);
        }
        cursor_col = if PUM_RL.get() {
            win.w_view_width() - wcol - 1
        } else {
            wcol
        };
    }

    if let Some(target) = target_win {
        PUM_ANCHOR_GRID.set(grid_of_view(target.w_grid()).handle().get());
        win_row += target.w_grid().row_offset;
        cursor_col += target.w_grid().col_offset;
        if !target
            .w_grid()
            .target
            .is_some_and(|g| g.same(default_grid_ref()))
        {
            win_row += target.w_winrow();
            cursor_col += target.w_wincol();
            if ui_has(UI_MULTIGRID) {
                PUM_WIN_ROW_OFFSET.set(target.w_winrow());
                PUM_WIN_COL_OFFSET.set(target.w_wincol());
            } else {
                // ext_popupmenu always anchors to the default grid when
                // multigrid is off.
                PUM_ANCHOR_GRID.set(DEFAULT_GRID_HANDLE.get());
            }
        }
    }

    // A preview window takes its space away from the menu.
    if let Some(pvwin) = windows().find(|wp| wp.wo_pvw() != 0) {
        if pvwin.w_winrow() < win.w_winrow() {
            above_row = pvwin.w_winrow() + pvwin.w_height();
        } else if pvwin.w_winrow() > win.w_winrow() + win.w_height() {
            below_row = pvwin.w_winrow();
        }
    }

    PumAnchor {
        target_win,
        win_row,
        cursor_col,
        above_row,
        below_row,
    }
}

/// Hand the whole item list to a UI that draws the menu itself.
fn pum_publish_external(items: &[PumItem], selected: c_int, anchor: &PumAnchor) {
    let text = |text: Option<&XString>| {
        Object::string(text.map_or(ApiString::NULL, |text| ApiString::from_bytes(text)))
    };
    let mut arr = Vec::with_capacity(items.len());
    for src in items {
        let item = vec![
            text(Some(&src.pum_text)),
            text(src.pum_kind.as_ref()),
            text(src.pum_extra.as_ref()),
            text(src.pum_info.as_ref()),
        ];
        arr.push(Object::array(item));
    }
    ui_call_popupmenu_show(
        arr.into(),
        Integer::from(selected),
        Integer::from(anchor.win_row - PUM_WIN_ROW_OFFSET.get()),
        Integer::from(anchor.cursor_col - PUM_WIN_COL_OFFSET.get()),
        Integer::from(PUM_ANCHOR_GRID.get()),
    );
}

/// Show the popup menu with `items`.
///
/// The menu keeps a share of `items` until [`pum_undisplay`]. `selected` is
/// the initially selected item, or -1 for none; `array_changed` says whether
/// the items differ from the last call, which is all an external UI needs to
/// know to redraw. `cmd_startcol` is the column of the completed match and
/// only applies in cmdline mode. Autocommands run from here.
pub fn pum_display(
    items: Rc<[PumItem]>,
    selected: c_int,
    array_changed: bool,
    cmd_startcol: c_int,
) {
    let size = c_int::try_from(items.len()).expect("a menu fits a c_int");
    if !PUM_IS_VISIBLE.get() {
        // The draw mode may only change while the menu is down, which
        // keeps everything below from having to handle both.
        PUM_EXTERNAL
            .set(ui_has(UI_POPUPMENU) || (STATE.get() & MODE_CMDLINE != 0 && ui_has(UI_WILDMENU)));
    }
    PUM_RL.set(STATE.get() & MODE_CMDLINE == 0 && Win::current().wo_rl() != 0);
    let border_width = pum_border_width();

    // Placing the menu can resize a window, which invalidates the
    // placement. Redo it at most twice: with little room the size keeps
    // changing.
    for redo_count in 0..=2 {
        // Mark the menu visible up front, so that `'cursorcolumn'` does
        // not set `MUST_REDRAW` under us.
        PUM_IS_VISIBLE.set(true);
        PUM_IS_DRAWN.set(true);
        validate_cursor_col(Win::current());

        let anchor = pum_compute_anchor(cmd_startcol);

        if PUM_EXTERNAL.get() {
            if !array_changed {
                ui_call_popupmenu_select(Integer::from(selected));
                return;
            }
            pum_publish_external(&items, selected, &anchor);
        }

        pum_compute_vertical_placement(
            size,
            anchor.target_win,
            anchor.win_row,
            anchor.above_row,
            anchor.below_row,
            border_width,
        );

        // Do not display when there is only room for one line.
        if border_width == 0 && (PUM_HEIGHT.get() < 1 || (PUM_HEIGHT.get() == 1 && size > 1)) {
            return;
        }

        PUM_ARRAY.set(Some(items.clone()));
        // Set before returning, so `pum_set_event_info` sees the size.
        PUM_SIZE.set(size);
        if PUM_EXTERNAL.get() {
            return;
        }

        pum_compute_size();
        // More items than room means a scrollbar.
        PUM_SCROLLBAR.set(c_int::from(PUM_HEIGHT.get() < size));
        pum_compute_horizontal_placement(anchor.target_win, anchor.cursor_col, border_width);

        if !pum_set_selected(selected, redo_count) {
            break;
        }
    }

    pum_grid_ref().set_zindex(if STATE.get() & MODE_CMDLINE != 0 {
        Z_INDEX_CMDLINE_POPUP_MENU
    } else {
        Z_INDEX_POPUP_MENU
    });
    pum_redraw();
}

/// The popup menu's own grid, as a handle.
///
/// One acquisition per path. The grid is registered with the compositor and
/// reached from there while it is being drawn on, so it is named rather than
/// borrowed -- see [`GridRef`] for why that matters.
pub(crate) fn pum_grid_ref() -> GridRef {
    PUM_GRID.grid()
}

/// Take the menu down.
///
/// `immediate` tears the grid down now rather than at the next
/// [`pum_check_clear`], which is what a caller that is about to draw
/// something else in its place wants.
pub fn pum_undisplay(immediate: bool) {
    PUM_IS_VISIBLE.set(false);
    PUM_ARRAY.set(None);
    MUST_REDRAW_PUM.set(false);

    if immediate {
        pum_check_clear();
    }
}

/// Free the menu's grid once it is no longer wanted.
///
/// Split from [`pum_undisplay`] because the menu is taken down in the middle
/// of a redraw, where the grid may not be freed yet.
pub fn pum_check_clear() {
    let grid = pum_grid_ref();
    if PUM_IS_VISIBLE.get() || !PUM_IS_DRAWN.get() {
        return;
    }
    if PUM_EXTERNAL.get() {
        ui_call_popupmenu_hide();
    } else {
        ui_comp_remove_grid(grid);
        if ui_has(UI_MULTIGRID) {
            ui_call_win_close(Integer::from(grid.handle()));
            ui_call_grid_destroy(Integer::from(grid.handle()));
        }
        // TODO(bfredl): consider keeping float grids allocated.
        grid.free();
    }
    PUM_IS_DRAWN.set(false);
    PUM_EXTERNAL.set(false);

    win_float_close(WinKind::Info);
}

/// Scroll the menu back to the top. Nothing else is reset.
pub fn pum_clear() {
    PUM_FIRST.set(0);
}

/// Whether the menu is wanted on screen.
pub fn pum_visible() -> bool {
    PUM_IS_VISIBLE.get()
}

/// Whether the menu is on screen *and* drawn here rather than by the UI.
pub fn pum_drawn() -> bool {
    pum_visible() && !PUM_EXTERNAL.get()
}

/// The screen was cleared: the whole grid has to be sent again.
pub fn pum_invalidate() {
    PUM_INVALID.set(true);
}

/// Ask for an item to be selected, from a UI that draws the menu itself.
///
/// The request is picked up by `insexpand` on the next key.
pub fn pum_ext_select_item(item: c_int, insert: bool, finish: bool) {
    if !pum_visible() || item < -1 || item >= PUM_SIZE.get() {
        return;
    }
    PUM_WANT.set(PumWant {
        active: true,
        item,
        insert,
        finish,
    });
}

/// The request in `PUM_WANT` has been answered: stop offering it.
///
/// C's `PUM_WANT.active = false`, written where the request is consumed --
/// in `edit`'s `check_pum` and in the cmdline loop.
pub(crate) fn pum_ext_want_done() {
    let want = PUM_WANT.get();
    PUM_WANT.set(PumWant {
        active: false,
        ..want
    });
}

/// Rows the menu shows. Only meaningful while [`pum_visible`].
pub fn pum_get_height() -> c_int {
    if PUM_EXTERNAL.get() {
        let ui_pum_height = ui_pum_get_height();
        if ui_pum_height != 0 {
            return ui_pum_height;
        }
    }
    PUM_HEIGHT.get()
}

/// Add the menu's geometry to `dict`, for `v:event` of `CompleteChanged`.
///
/// An external UI's own geometry wins when it has one.
pub fn pum_set_event_info(dict: &mut Dict) {
    if !pum_visible() {
        return;
    }
    let [w, h, r, c] = ui_pum_get_pos().unwrap_or_else(|| {
        [
            PUM_WIDTH.get(),
            PUM_HEIGHT.get(),
            PUM_ROW.get(),
            PUM_COL.get(),
        ]
        .map(f64::from)
    });
    for (key, value) in [(c"height", h), (c"width", w), (c"row", r), (c"col", c)] {
        let _ = dict.add_float(key.to_bytes(), value as Float);
    }
    let _ = dict.add_number(b"size", VarNumber::from(PUM_SIZE.get()));
    let scrollbar = if PUM_SCROLLBAR.get() != 0 {
        BOOL_VAR_TRUE
    } else {
        BOOL_VAR_FALSE
    };
    let _ = dict.add_bool(b"scrollbar", scrollbar);
}

/// Tell a multigrid UI where the menu's grid sits.
///
/// The anchor is the corner the menu grows away from the anchor row: a menu
/// drawn above the cursor line is anchored by its bottom-left corner, so the
/// row reported is its last one.
fn pum_send_float_pos() {
    let grid = pum_grid_ref();
    let above = PUM_ABOVE.get();
    let anchor = if above { c"SW" } else { c"NW" };
    let row_off = if above { -PUM_HEIGHT.get() } else { 0 };
    let anchor = ApiString::from_cstr(anchor);
    ui_call_win_float_pos(
        Integer::from(grid.handle()),
        Handle::new(-1),
        anchor,
        Integer::from(PUM_ANCHOR_GRID.get()),
        Float::from(PUM_ROW.get() - row_off - PUM_WIN_ROW_OFFSET.get()),
        Float::from(PUM_LEFT_COL.get() - PUM_WIN_COL_OFFSET.get()),
        false,
        Integer::from(grid.zindex()),
        crate::narrow::len_as_integer(grid.comp_index()),
        Integer::from(grid.comp_row()),
        Integer::from(grid.comp_col()),
    );
}

/// Send the menu's float position: always when `force`d (a redraw of the
/// menu), otherwise only if the compositor moved it since the last one.
/// Either way the compositor's pending move has then been told.
pub fn pum_pos_ui_flush(force: bool) {
    let grid = pum_grid_ref();
    if force
        || (ui_has(UI_MULTIGRID)
            && PUM_IS_DRAWN.get()
            && !PUM_EXTERNAL.get()
            && grid.handle() != Handle::NONE
            && grid.pending_comp_index_update())
    {
        pum_send_float_pos();
        grid.set_pending_comp_index_update(false);
    }
}
