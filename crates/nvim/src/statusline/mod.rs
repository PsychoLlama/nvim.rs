//! The status line, the tab line, the winbar, the ruler and the status
//! column.
//!
//! Carved by what is being drawn:
//!
//! | child | what |
//! | --- | --- |
//! | [`status`] | the default status line and `stl_connected()` |
//! | [`custom`] | `'statusline'`/`'winbar'`/`'rulerformat'` rendering |
//! | [`tabline`] | `draw_tabline()` and its `ext_tabline` form |
//! | [`expand`] | `build_stl_str_hl()`, which expands a `%` format |
//! | [`values`] | what the items of a format say |
//!
//! The format language itself is the `statusline` crate's.
//!
//! What stays here is [`build_statuscol_str`] (`'statuscolumn'`, which is the
//! same language with a different item set) and [`fillchar_status_of`], which
//! the drawing layer calls in, and the pieces the children share:
//!
//! * [`StlJob`] gathers everything one call into [`Win::build_stl_str_hl`] is
//!   parameterised by, so the callers each spell one `run()`, which answers
//!   the text and the records about it, owned.
//! * The click-definition functions keep a window's (or the tab line's)
//!   `%@Func@` click definitions: one entry per screen cell, sized to the
//!   line's width.
//! * [`GridRef`] is the screen grid a line is painted on, and the `paint_*`
//!   family below is the one-line batch API with its "a batch is in
//!   progress" obligation discharged once here.
//!
//! Original: `src/nvim/statusline.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

pub(crate) mod state;
use crate::cstr;
use crate::narrow::{as_index, len_as_int};
use crate::statusline::state::TAB_PAGE_CLICK_DEFS;
use crate::types::DictBuilder;
use ::statusline::Click;
use core::ffi::{CStr, c_int};

use crate::charset::strnsize;
use crate::drawscreen::redrawing;
use crate::eval::vars::set_vim_var_nr;
use crate::grid::defs::GridView;
use crate::grid::{
    GridRef, grid_adjust, grid_line_fill, grid_line_flush, grid_line_put_schar, grid_line_puts,
    grid_line_start, screengrid_line_start,
};
use crate::highlight::Hlf;
pub(crate) use crate::highlight::namespace::hl_attr;
use crate::highlight::{hl_combine_attr, win_hl_attr};
use crate::highlight_group::{HLF_S, HLF_SNC};
use crate::option::defs::{OptIndex, OptionSetFlags};
use crate::options::OPT_STATUSCOLUMN;
use crate::optionstr::OptStringRef;
use crate::path::MAXPATHL;
use crate::sign::SignTextAttrs;
use crate::statusline::defs::{CellClick, ClickLine, StatusCol};
use crate::types::{LineNr, Object, ScreenChar, Vv};
use crate::window::global_stl_height;
use crate::winlayer::Win;

// The carve of the transpiled module; see each child's docs.
mod custom;
pub mod defs;
mod expand;
mod status;
mod tabline;
mod values;

pub use self::custom::*;
pub use self::expand::{FmtSource, StlOutput};
pub use self::status::*;
pub use self::tabline::*;
pub use self::values::StcLine;

/// Most sign columns `'signcolumn'` will ever ask for.
pub const SIGN_SHOW_MAX: ::core::ffi::c_int = 9;
pub const TMPLEN: ::core::ffi::c_int = 70 as ::core::ffi::c_int;

// ---------------------------------------------------------------------------
// The format expander, wrapped
// ---------------------------------------------------------------------------

/// One expansion of a `%`-format: everything `build_stl_str_hl()` takes.
#[derive(Debug)]
pub(crate) struct StlJob<'a> {
    /// The window the items describe. For `'tabline'` this is `curwin`.
    pub win: Win,
    /// The format itself, the caller's own copy: expanding a format can run
    /// a function that `:set`s the very option the format came from.
    pub fmt: Vec<u8>,
    /// Which option the format came from, and in which scope. `OPT_INVALID`
    /// means "no option", which is also what switches the sandbox off --
    /// `nvim_eval_statusline()` can therefore never reach it.
    pub opt: (OptIndex, OptionSetFlags),
    /// What to pad with, and how many cells there are to fill.
    pub fillchar: ScreenChar,
    pub maxwidth: c_int,
    /// The size of the buffer the expansion works in, which is where the
    /// text is cut: `MAXPATHL` for everything drawn.
    pub room: usize,
    /// The `'statuscolumn'` line, when that is what is being built.
    pub stc: Option<StcLine<'a>>,
}

impl StlJob<'_> {
    /// Expand the format. This re-enters the editor -- a `%{}` item
    /// evaluates arbitrary Vim script -- so nothing may be held across it.
    pub(crate) fn run(self) -> StlOutput {
        let (opt_idx, opt_scope) = self.opt;
        let from = FmtSource { opt_idx, opt_scope };
        self.win.build_stl_str_hl(
            self.room,
            self.fmt,
            from,
            self.fillchar,
            self.maxwidth,
            self.stc,
        )
    }
}

// ---------------------------------------------------------------------------
// The click definitions
// ---------------------------------------------------------------------------

/// Blank every definition, and forget the handler names they referred to.
pub(crate) fn clear_click_defs(line: &mut ClickLine) {
    line.cells.fill(CellClick::Nothing);
    line.funcs.clear();
}

/// Make room for `width` cells, replacing the definitions when there are
/// fewer: a cleared line's are blank, and so are the new ones.
pub(crate) fn reserve_click_defs(line: &mut ClickLine, width: c_int) {
    let width = usize::try_from(width).unwrap_or(0);
    if line.cells.len() < width {
        line.cells = vec![CellClick::Nothing; width];
    }
}

/// Claim `cols` for `click`, the tab line's own way of filling its
/// definitions.
///
/// An empty or backwards range claims nothing, which is what upstream's
/// `while (scol < col)` does when the line is already full.
pub(crate) fn set_click_defs(
    line: &mut ClickLine,
    cols: core::ops::Range<c_int>,
    click: CellClick,
) {
    if line.cells.is_empty() || cols.start >= cols.end {
        return;
    }
    line.cells[as_index(cols.start)..as_index(cols.end)].fill(click);
}

/// Spread `clicks` over the first `width` cells.
///
/// `text` is the expanded line the regions name bytes of; each region goes
/// up to the start of the next one, measured in screen cells rather than bytes. A handler name is kept only
/// when its region claims at least one cell.
///
/// `tabline` keeps the tab-page kinds; everywhere else only a click
/// *function* is honoured, because nothing else has a tab to name.
pub(crate) fn fill_click_defs(
    line: &mut ClickLine,
    clicks: Vec<(usize, Click)>,
    text: &[u8],
    width: c_int,
    tabline: bool,
) {
    if line.cells.is_empty() {
        return;
    }
    let mut col = 0;
    let mut len = 0;
    let mut from = 0;
    let mut cur = Click::Nothing;
    // The slice bounds below are C's `assert(len <= width)` made real:
    // upstream writes past the array when a region claims more cells than
    // the line has, and the reserve before the expansion guarantees `width`
    // of them.
    for (start, click) in clicks {
        // A region before `from` measures nothing, as a negative length did.
        let bytes = len_as_int(start.saturating_sub(from));
        len += strnsize(text.get(from..).unwrap_or_default(), bytes);
        debug_assert!(len <= width, "len <= width");
        let claimed = core::mem::replace(&mut cur, click);
        if col < len {
            claim(line, col..len, claimed, tabline);
            col = len;
        }
        from = start;
    }
    if col < width {
        claim(line, col..width, cur, tabline);
    }
}

/// Fill `cols` with what `click` does. Only in the `tabline` there are tab
/// pages to click on.
fn claim(line: &mut ClickLine, cols: core::ops::Range<c_int>, click: Click, tabline: bool) {
    let cell = match click {
        Click::SwitchTab(number) if tabline => CellClick::SwitchTab(number),
        Click::CloseTab(number) if tabline => CellClick::CloseTab(number),
        Click::Nothing | Click::SwitchTab(_) | Click::CloseTab(_) => CellClick::Nothing,
        Click::Call { function, argument } => {
            line.funcs.push(cstr::owned(&function));
            CellClick::Call {
                function: line.funcs.len() - 1,
                argument,
            }
        }
    };
    line.cells[as_index(cols.start)..as_index(cols.end)].fill(cell);
}

/// Run `f` over the tab page line's definitions, which the screen resize
/// sizes to `COLUMNS`.
pub(crate) fn with_tab_click_defs<R>(f: impl FnOnce(&mut ClickLine) -> R) -> R {
    TAB_PAGE_CLICK_DEFS.with_mut(f)
}

// ---------------------------------------------------------------------------
// Painting
// ---------------------------------------------------------------------------

/// Begin a batch on `row` of a window-relative view.
///
/// The batch API underneath is a global: this (or [`screengrid_line_start`]
/// for the callers that already hold the grid) opens the one batch there is
/// and [`paint_flush`] closes it. Everything between the two addresses cells
/// of that line by column, which is why the `paint_*` family is free
/// functions rather than methods on the grid.
pub(crate) fn view_line_start(view: GridView, row: c_int) {
    grid_line_start(view, row);
}

/// Put one glyph in the open batch.
pub(crate) fn paint_schar(col: c_int, sc: ScreenChar, attr: c_int) {
    grid_line_put_schar(col, sc, attr);
}

/// Put `text` in the open batch, answering how many cells it took.
pub(crate) fn paint_text(col: c_int, text: &[u8], attr: c_int) -> c_int {
    grid_line_puts(col, text, attr)
}

/// Fill `col..end_col` with one glyph, answering where it stopped.
pub(crate) fn paint_fill(col: c_int, end_col: c_int, sc: ScreenChar, attr: c_int) -> c_int {
    grid_line_fill(col, end_col, sc, attr)
}

/// Close the batch, sending the line to the UI.
pub(crate) fn paint_flush() {
    grid_line_flush();
}

/// Whether the screen may be redrawn right now -- C's `redrawing()`, which
/// only reads globals.
pub(crate) fn is_redrawing() -> bool {
    redrawing()
}

/// The attribute `group` has in `win`, i.e. C's `win_hl_attr` -- [`hl_attr`]
/// unless the window carries a `'winhighlight'` override.
pub(crate) fn win_hl(win: Win, group: c_int) -> c_int {
    win_hl_attr(win, group)
}

/// Two attributes layered, i.e. C's `hl_combine_attr`.
pub(crate) fn combine_attr(under: c_int, over: c_int) -> c_int {
    hl_combine_attr(under, over)
}

/// Whether `'laststatus'` puts one status line at the bottom of the screen
/// instead of one per window.
pub(crate) fn stl_is_global() -> bool {
    global_stl_height() > 0
}

/// C's `PUT_C`: put `key` in a dictionary that was sized up front.
///
/// Safe because every caller in this module sizes the dictionary from the
/// same expression that decides how many keys it puts; the debug assertion
/// inside catches a mismatch.
pub(crate) fn put(dict: &mut DictBuilder, key: &'static CStr, value: Object) {
    dict.insert(key, value);
}

/// C's `ADD_C`. See [`put`].
pub(crate) fn push(array: &mut Vec<Object>, value: Object) {
    array.push(value);
}

// ---------------------------------------------------------------------------
// The entry points the drawing layer calls in
// ---------------------------------------------------------------------------

/// The fill character and highlight group of `win`'s status line.
pub(crate) fn fillchar_status_of(win: Win) -> (Hlf, ScreenChar) {
    if win.is_current() {
        (HLF_S, win.fcs_stl())
    } else {
        (HLF_SNC, win.fcs_stlnc())
    }
}

/// Build the `'statuscolumn'` string for row `virtnum` of line `lnum`.
///
/// `relnum` of -1 means the caller has already set `v:lnum`/`v:relnum` and
/// only wants the text. `stcp` is this line's status-column state, whose
/// `fold_vcol` the expansion writes, and `signs` the line's signs. The
/// answer's `hl` is the highlight runs over its text. A row with click items
/// files its click definitions under `lnum` and `virtnum`.
pub(crate) fn build_statuscol_str(
    window: Win,
    lnum: LineNr,
    relnum: LineNr,
    virtnum: c_int,
    stcp: &mut StatusCol,
    signs: &[SignTextAttrs],
) -> StlOutput {
    let win = window;
    if relnum >= LineNr::ZERO {
        set_vim_var_nr(Vv::Lnum, i64::from(lnum));
        set_vim_var_nr(Vv::Relnum, i64::from(relnum));
    }
    set_vim_var_nr(Vv::Virtnum, i64::from(virtnum));

    let job = StlJob {
        win,
        fmt: win.read().w_onebuf_opt.wo_stc.bytes().to_vec(),
        opt: (OPT_STATUSCOLUMN, OptionSetFlags::LOCAL),
        fillchar: ScreenChar::EMPTY,
        maxwidth: stcp.width,
        room: MAXPATHL as usize,
        stc: Some(StcLine {
            foldinfo: stcp.foldinfo,
            lnum: stcp.lnum,
            sign_cul_id: stcp.sign_cul_id,
            signs,
            fold_vcol: core::cell::Cell::new(stcp.fold_vcol),
        }),
    };
    // The expander re-enters the editor; nothing is held across it.
    let mut built = job.run();
    if let Some(fold_vcol) = built.fold_vcol {
        stcp.fold_vcol = fold_vcol;
    }

    if !built.clicks.is_empty() {
        let mut edit = win.edit();
        let defs = edit
            .w_click_defs
            .statuscol
            .entry((lnum.get(), virtnum))
            .or_default();
        clear_click_defs(defs);
        reserve_click_defs(defs, built.width);
        let clicks = core::mem::take(&mut built.clicks);
        fill_click_defs(defs, clicks, &built.text, built.width, false);
        drop(edit);
    }
    built
}
