//! Floating windows: creating one, turning its config into geometry, and the
//! walks over the floats of a tab page.
//!
//! A float is a window that is not in the frame tree. It sits at the end of
//! its tab page's window list -- which is why every walk here runs backwards
//! from `lastwin` while `w_floating` holds -- and its size and screen position
//! come from a [`WinConfig`] instead of from a parent frame.
//! [`win_config_float`] is where that config becomes geometry; window.rs's
//! `ui_ext_win_position` is its other half, applying the `anchor` and the
//! on-screen clamp when the float is drawn.
//!
//! Every entry point keeps the C's raw signature and wraps its window in
//! [`Win`] on the first line, so the bodies below are ordinary field access.
//! The neighbours this file reaches into are all still transpiled `unsafe fn`s
//! over raw pointers, and each is reached through
//! exactly one wrapper below rather than through an `unsafe` at every call
//! site; those wrappers are safe because their whole precondition is "a live
//! window, tab page or buffer", which [`Win`], [`TabPage`] and [`Buf`] carry.
//!
//! Original: `src/nvim/winfloat.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::narrow::{float_as_int, number_as_int, number_as_lnum};
use crate::state::MODE_CMDLINE;
use crate::state::mode::STATE;
use crate::types::api::ERROR_TYPE_EXCEPTION;
use crate::types::{ColNr, Handle};
use crate::window::{Z_INDEX_FLOAT_DEFAULT, Z_INDEX_MESSAGES};
use crate::winlayer::graph::CMDLINE_WIN;
use crate::winlayer::prev_window;
use core::ffi::{CStr, c_int};

use crate::api::private::helpers::{find_buffer_by_handle, find_window_by_handle};
use crate::api::vim::nvim_create_buf;
use crate::api::win_config::{BORDER_TEXT_TITLE, parse_winborder, set_border_text};
use crate::autocmd::{block_autocmds, unblock_autocmds};
use crate::cstr;
use crate::decoration::defs::VirtText;
use crate::drawscreen::{UPD_NOT_VALID, UPD_VALID, set_must_redraw};
use crate::fileio::shorten_buf_fname;
use crate::memory::XString;
use crate::message::E_INVARG;
use crate::message::emsg;
use crate::mouse::{MousePos, find_win_inner};
use crate::r#move::{textpos2screenpos, validate_cursor};
use crate::option::defs::{OptVal, OptionSetFlags};
use crate::option::vars::{p_ch, p_ls};
use crate::option::vars::{p_pvp, p_winborder};
use crate::option::{OptionTarget, parse_winhl_opt, set_option_direct_for};
use crate::options::OPT_BUFHIDDEN;
use crate::optionstr::OptKeys;
use crate::optionstr::OptStringRef;
use crate::os::cshim::gettext;
use crate::os::fs::dirname_within;
use crate::path::MAXPATHL;
use crate::plines::{linetabsize, plines_m_win};
use crate::types::Failed;
use crate::types::buffer::ALIGN_CENTER;
use crate::types::{
    AlignTextPos, ApiString, BufferHandle, Error, FLOAT_ANCHOR_EAST, FLOAT_ANCHOR_SOUTH,
    FLOAT_RELATIVE_CURSOR, FLOAT_RELATIVE_EDITOR, FLOAT_RELATIVE_LASTSTATUS, FLOAT_RELATIVE_MOUSE,
    FLOAT_RELATIVE_WINDOW, FloatAnchor, LPos, LineNr, Object, OptInt, Pos, ScreenChar, WinConfig,
    WinKind, WinSplit, WinStyle, WindowHandle,
};
use crate::ui::state::UI_MULTIGRID;
use crate::ui::state::{COLUMNS, ROWS};
use crate::ui::ui_has;
use crate::window::{
    NotClosed, STATUS_HEIGHT, last_status, lastwin_nofloating, merge_win_config, win_alloc,
    win_append, win_close, win_comp_pos, win_enter, win_find_tabpage, win_free, win_init,
    win_remove, win_remove_status_line, win_set_buf, win_set_inner_size, winframe_remove,
};
use crate::winlayer::{
    Buf, TabPage, Win, WinId, first_window, last_window, windows, windows_back, windows_in_tab,
};

pub(crate) const ALIGN_LEFT: AlignTextPos = 0;
pub(crate) const WIN_STYLE_UNUSED: WinStyle = 0;
pub(crate) const WIN_STYLE_MINIMAL: WinStyle = 1;

/// An unset title/footer.
const NO_VIRT_TEXT: VirtText = VirtText::new();

/// `WIN_CONFIG_INIT`, the config a float starts from before the caller sets
/// the fields it cares about. (`popupmenu/draw.rs` keeps its own copy of the
/// same C macro, for the border it draws without a window.)
pub(crate) const WIN_CONFIG_INIT: WinConfig = WinConfig {
    window: Handle::NONE,
    bufpos: LPos {
        lnum: LineNr::new(-1),
        col: ColNr::ZERO,
    },
    height: 0,
    width: 0,
    row: 0.0,
    col: 0.0,
    anchor: 0,
    relative: FLOAT_RELATIVE_EDITOR,
    external: false,
    focusable: true,
    mouse: true,
    split: WinSplit::Left,
    zindex: Z_INDEX_FLOAT_DEFAULT,
    style: WIN_STYLE_UNUSED,
    border: false,
    shadow: false,
    border_chars: [[0; 32]; 8],
    border_hl_ids: [0; 8],
    border_attr: [0; 8],
    title: false,
    title_pos: ALIGN_LEFT,
    title_chunks: NO_VIRT_TEXT,
    title_width: 0,
    footer: false,
    footer_pos: ALIGN_LEFT,
    footer_chunks: NO_VIRT_TEXT,
    footer_width: 0,
    noautocmd: false,
    fixed: false,
    hide: false,
    _cmdline_offset: c_int::MAX,
};

// ---------------------------------------------------------------------------
// The tab page

fn current_tab() -> TabPage {
    TabPage::current()
}

fn current_win() -> Win {
    Win::current()
}

// ---------------------------------------------------------------------------
// The walks

/// The floats of the current tab page, topmost first -- upstream's
/// `for (wp = lastwin; wp && wp->w_floating; wp = wp->w_prev)`. Floats live at
/// the end of the window list, so walking back from `lastwin` while
/// `w_floating` holds visits exactly them. Lazy, as the C's is.
fn floats() -> impl Iterator<Item = Win> {
    windows_back().take_while(|win| win.w_floating())
}

// ---------------------------------------------------------------------------
// Window-local string options
//
// A string option holds null, the shared empty string every option set to ""
// points at, or a NUL-terminated allocation the window owns. That is the
// whole invariant these five need.

/// The first byte of a string option's value, NUL when it is null. Upstream
/// spells the same test three ways -- `*p != NUL`, `p && *p != NUL` and
/// `p[0] != 'a'`; the unconditional forms would be undefined on a null
/// option, and answering NUL for one lands on the same arm they do.
/// A window-local string option's value followed by `tail`, which is what
/// `win_set_minimal_style` appends to 'fillchars' and 'winhighlight'.
fn with_tail(value: &Option<XString>, tail: &'static CStr) -> XString {
    let mut joined = value.clone().unwrap_or_default();
    joined.push_cstr(tail);
    joined
}

// ---------------------------------------------------------------------------
// window.rs and the API helpers, wrapped
//
// Each of these is still an `unsafe fn` over raw pointers, and all
// any of them needs is a live window, tab page or buffer -- which the argument
// types below already carry. So the obligation is discharged once here, and
// every call site in this file is ordinary code. They collapse to nothing when
// window.rs is itself rewritten.

fn last_nofloat(tabpage: Option<TabPage>) -> Win {
    lastwin_nofloating(tabpage)
}
fn tabpage_of(win: Win) -> Option<TabPage> {
    win_find_tabpage(win.id())
}

/// A fresh window appended after `after`, not hidden.
fn alloc_window(after: Win) -> Win {
    win_alloc(Some(after), false)
}
fn init_window(win: Win) {
    win_init(win, current_win(), 0);
}

/// Take `win` out of `tabpage`'s frame tree, handing its space to a neighbour. The
/// direction it answers is unused here, as it is upstream.
fn remove_from_frame(win: Win, tabpage: Option<TabPage>) {
    winframe_remove(win, tabpage, false);
}

/// `XFREE_CLEAR(wp->w_frame)`.
fn release_frame(win: &mut Win) {
    win.frame().free();
    win.set_w_frame(None);
}
fn remove_window(win: Win, tabpage: Option<TabPage>) {
    win_remove(win, tabpage);
}
fn append_window(after: Win, win: Win, tabpage: Option<TabPage>) {
    win_append(Some(after), win, tabpage);
}
fn free_window(win: Win, tabpage: Option<TabPage>) {
    win_free(win, tabpage);
}
fn update_last_status(morewin: bool) {
    last_status(morewin);
}
fn recompute_positions() {
    win_comp_pos();
}
fn remove_status_line(win: Win) {
    win_remove_status_line(win, false);
}
fn set_inner_size(win: Win) {
    win_set_inner_size(win, true);
}
fn merge_config(win: &mut Win, fconfig: WinConfig) {
    merge_win_config(&mut win.edit().w_config, fconfig);
}

/// Whether `win` is still a window of the current tab page.
///
/// The pointer may already have been freed -- that is what the check is for --
/// so it stays raw until the answer is yes. Neither `win_valid` nor
/// `tabpage_win_valid` reads it; they walk the list comparing addresses.
fn valid_window(win: WinId) -> Option<Win> {
    windows().find(|wp| wp.id() == win)
}
/// Close a float, keeping its buffer and without forcing.
///
/// Fires `WinClosed`/`WinLeave` and can re-enter this module, so nothing may
/// be borrowed across it.
fn close_window(win: Win) -> Result<(), NotClosed> {
    win_close(win, false, false)
}
fn enter_window(win: Win) {
    win_enter(win, false);
}
fn set_window_buf(win: Win, buffer: Buf) -> Result<(), Error> {
    win_set_buf(win, buffer)
}
fn make_error(msg: &'static CStr) -> Error {
    Error::from_message(ERROR_TYPE_EXCEPTION, msg)
}

fn report_error(err: &Error) {
    // SAFETY: a set error's message is a string the API allocated.
    emsg(err.message_or_empty());
}
fn suppress_autocmds() {
    block_autocmds();
}
fn resume_autocmds() {
    unblock_autocmds();
}
fn parse_winhl(win: Win) {
    // SAFETY: a live window; a null pattern means "use the window's option".
    parse_winhl_opt(None, Some(win));
}
/// Fold `win`'s view offsets into `row`/`col`. Only the offsets: the view
/// may not be resolved to a grid yet (a float anchored to a window that has
/// none).
fn adjust_for_grid(win: &mut Win, row: &mut c_int, col: &mut c_int) {
    *row += win.w_grid().row_offset;
    *col += win.w_grid().col_offset;
}
fn screen_pos_of(win: Win, pos: &mut Pos) -> (c_int, c_int) {
    let (row, scol, _, _) = textpos2screenpos(win, pos, true);
    (row, scol)
}
fn create_scratch_buffer() -> Result<BufferHandle, Error> {
    nvim_create_buf(false, true)
}
fn set_bufhidden_wipe(buffer: Buf) {
    let wipe = OptVal::static_string(c"wipe");
    let target = OptionTarget::Buf(buffer);
    set_option_direct_for(OPT_BUFHIDDEN, wipe, OptionSetFlags::LOCAL, 0, target);
}

// ---------------------------------------------------------------------------
// Creating a float

/// Creates a new float, or turns an existing window into one.
///
/// `win` is `None` to allocate a new window. `last` makes it the last window
/// in the list, which only the autocommand window asks for. `fconfig` must
/// already have been validated.
fn new_float(win: Option<Win>, last: bool, fconfig: WinConfig) -> Result<Option<Win>, Error> {
    let win = match win {
        None => match alloc_new_float(last, &fconfig)? {
            Some(win) => win,
            None => return Ok(None),
        },
        Some(win) => {
            debug_assert!(!last, "!last");
            debug_assert!(!win.w_floating(), "!wp->w_floating");
            unfloat_to_float(win)?
        }
    };
    win.set_w_floating(true);
    let has_stl = !win.read().w_onebuf_opt.wo_stl.bytes().is_empty();
    win.set_w_status_height(if has_stl && show_statusline() {
        STATUS_HEIGHT
    } else {
        0
    });
    win.set_w_winbar_height(0);
    win.set_w_hsep_height(0);
    win.set_w_vsep_width(0);

    win_config_float(win, fconfig);
    win.redraw_later(UPD_VALID);
    Ok(Some(win))
}

/// The `wp == NULL` arm of `win_new_float`: allocate a window at the end of
/// the right tab page's list and make it float-shaped.
fn alloc_new_float(last: bool, fconfig: &WinConfig) -> Result<Option<Win>, Error> {
    let mut tp_last = if last {
        last_window().expect("the editor always has a window")
    } else {
        last_nofloat(None)
    };
    if fconfig.window != Handle::NONE {
        debug_assert!(!last, "!last");
        let Some(parent) = find_window_by_handle(fconfig.window)? else {
            return Ok(None);
        };
        let Some(parent_tp) = tabpage_of(parent) else {
            return Ok(None);
        };
        tp_last = last_nofloat(parent_tp.into_other());
    }
    let win = alloc_window(tp_last);
    init_window(win);
    // A one-line float has no room for a window bar, and a float never draws
    // the global 'statusline'.
    if fconfig.height == 1 {
        win.edit().w_onebuf_opt.wo_wbr = None;
    }
    win.edit().w_onebuf_opt.wo_stl = None;
    Ok(Some(win))
}

/// The `wp != NULL` arm of `win_new_float`: take an existing window out of
/// the frame tree and re-append it as a float.
fn unfloat_to_float(win: Win) -> Result<Win, Error> {
    let win_tp = tabpage_of(win);
    debug_assert!(win_tp.is_some(), "win_tp");
    let win_tp = win_tp.expect("a window is always in a tab page");
    let first_in_tab = match win_tp.is_current() {
        true => first_window(),
        false => win_tp.tp_firstwin().and_then(WinId::get),
    };
    if first_in_tab == Some(win) && last_nofloat(win_tp.into_other()) == win {
        return Err(make_error(c"Cannot change last window into float"));
    }
    let tp = win_tp.into_other();
    let mut win = win;
    remove_from_frame(win, tp);
    release_frame(&mut win);
    remove_window(win, tp);
    if win_tp.is_current() {
        update_last_status(false); // may need to remove last status line
        recompute_positions(); // recompute window positions
    }
    append_window(last_nofloat(tp), win, tp);
    Ok(win)
}

/// The two 'laststatus' values under which a float draws its own 'statusline'.
fn show_statusline() -> bool {
    p_ls() == 1 as OptInt || p_ls() == 2 as OptInt
}

pub(crate) fn win_new_float(
    window: Option<Win>,
    last: bool,
    fconfig: WinConfig,
) -> Result<Option<Win>, Error> {
    new_float(window, last, fconfig)
}

// ---------------------------------------------------------------------------
// 'style' = "minimal"

/// Strip a float of everything that decorates a normal window.
pub(crate) fn win_set_minimal_style(win: Win) {
    win.set_wo_nu(0);
    win.set_wo_rnu(0);
    win.set_wo_cul(0);
    win.set_wo_cuc(0);
    win.set_wo_spell(0);
    win.set_wo_list(0);

    // Hide EOB region: use " " fillchar and cleared highlighting
    if win.fcs_eob() != ScreenChar::ascii(b' ') {
        let mut edit = win.edit();
        let fcs = &edit.w_onebuf_opt.wo_fcs;
        let new = if fcs.bytes().is_empty() {
            XString::from_cstr(c"eob: ")
        } else {
            with_tail(fcs, c",eob: ")
        };
        edit.w_onebuf_opt.wo_fcs = Some(new);
    }

    // TODO(bfredl): this could use a highlight namespace directly,
    // and avoid peculiarities around window options
    {
        let mut edit = win.edit();
        let winhl = &edit.w_onebuf_opt.wo_winhl;
        let new = if winhl.bytes().is_empty() {
            XString::from_cstr(c"EndOfBuffer:")
        } else {
            with_tail(winhl, c",EndOfBuffer:")
        };
        edit.w_onebuf_opt.wo_winhl = Some(new);
    }
    parse_winhl(win);

    // signcolumn: use 'auto'
    let scl_auto = {
        let held = win.read();
        let scl = held.w_onebuf_opt.wo_scl.bytes();
        let out = scl.first() == Some(&b'a') && scl.len() < 8;
        drop(held);
        out
    };
    if !scl_auto {
        win.edit().w_onebuf_opt.wo_scl = Some(XString::from_cstr(c"auto"));
    }

    // foldcolumn: use '0'
    if win.read().w_onebuf_opt.wo_fdc.bytes().first() != Some(&b'0') {
        win.edit().w_onebuf_opt.wo_fdc = Some(XString::from_cstr(c"0"));
    }

    // colorcolumn: cleared
    if !win.read().w_onebuf_opt.wo_cc.bytes().is_empty() {
        win.edit().w_onebuf_opt.wo_cc = Some(XString::new());
    }

    // statuscolumn: cleared
    win.edit().w_onebuf_opt.wo_stc = None;

    // statusline: cleared (for floating windows)
    if win.w_floating() && !win.read().w_onebuf_opt.wo_stl.bytes().is_empty() {
        win.edit().w_onebuf_opt.wo_stl = None;
        if win.w_status_height() > 0 {
            win_config_float(win, win.config());
        }
    }
}

// ---------------------------------------------------------------------------
// Config to geometry

/// Rows and columns the border adds around the text area.
pub(crate) fn win_border_height(win: Win) -> c_int {
    win.w_border_adj()[0] + win.w_border_adj()[2]
}
pub(crate) fn win_border_width(win: Win) -> c_int {
    win.w_border_adj()[1] + win.w_border_adj()[3]
}

/// The rows at the bottom of the screen -- the command line and message area
/// -- that float `win` must not overlay.
pub(crate) fn win_float_above_ch(win: Win) -> c_int {
    if win.config_zindex() >= Z_INDEX_MESSAGES {
        return 0; // The message layer may overlay the command line.
    }
    let rows = number_as_int(p_ch());
    // In Cmdline mode the ext_cmdline window (ui2) may overlay beyond
    // 'cmdheight'.
    match CMDLINE_WIN.get().and_then(WinId::get) {
        Some(cmdline) if STATE.get() & MODE_CMDLINE != 0 && !cmdline.read().w_config.hide => {
            rows.max(cmdline.w_height_outer())
        }
        _ => rows,
    }
}

/// Apply `fconfig` to `win`: its size, its screen position and everything
/// that has to be redrawn because they changed.
pub(crate) fn win_config_float(win: Win, mut fconfig: WinConfig) {
    let mut win = win;
    // Process statusline changes before applying new height from config
    let show_stl = !win.read().w_onebuf_opt.wo_stl.bytes().is_empty() && show_statusline();
    if win.w_status_height() != 0 && !show_stl {
        remove_status_line(win);
    } else if win.w_status_height() == 0 && show_stl {
        win.set_w_status_height(STATUS_HEIGHT);
    }

    win.set_w_width(fconfig.width.max(1));
    win.set_w_height(fconfig.height.max(1));

    if fconfig.relative == FLOAT_RELATIVE_CURSOR {
        let cur = current_win();
        // The cursor may have moved since the last redraw: `w_wrow`/`w_wcol`
        // are only current once validated.
        validate_cursor(cur);
        fconfig.relative = FLOAT_RELATIVE_WINDOW;
        fconfig.row += f64::from(cur.w_wrow());
        fconfig.col += f64::from(cur.w_wcol());
        fconfig.window = cur.handle() as WindowHandle;
    } else if fconfig.relative == FLOAT_RELATIVE_MOUSE {
        let mut pos = MousePos::current();
        if let Some(mouse_win) = find_win_inner(&mut pos) {
            fconfig.relative = FLOAT_RELATIVE_WINDOW;
            fconfig.row += f64::from(pos.row);
            fconfig.col += f64::from(pos.col);
            fconfig.window = mouse_win.handle() as WindowHandle;
        }
    }

    let change_external = fconfig.external != win.config_external();
    let mut change_border = fconfig.border != win.config_border()
        || fconfig.border_hl_ids != win.read().w_config.border_hl_ids;

    merge_config(&mut win, fconfig.clone());

    let has_border = win.w_floating() && win.read().w_config.border;
    for i in 0..4 {
        let new_adj =
            c_int::from(has_border && win.read().w_config.border_chars[2 * i + 1][0] != 0);
        if new_adj != win.w_border_adj()[i] {
            change_border = true;
            win.edit().w_border_adj[i] = new_adj;
        }
    }

    if !ui_has(UI_MULTIGRID) {
        win.set_w_height(
            win.w_height()
                .min(ROWS.get() - win_border_height(win) - win_float_above_ch(win)),
        );
        win.set_w_width(win.w_width().min(COLUMNS.get() - win_border_width(win)));
    }

    set_inner_size(win);
    set_must_redraw(UPD_VALID);
    win.set_w_redr_status(win.w_status_height() != 0);
    win.set_w_pos_changed(true);
    if change_external || change_border {
        win.set_w_hl_needs_update(true);
        win.redraw_later(UPD_NOT_VALID);
    }

    // compute initial position
    if win.config_relative() == FLOAT_RELATIVE_WINDOW {
        let (row, col) = anchored_position(win);
        win.set_w_winrow(row);
        win.set_w_wincol(col);
    } else {
        win.set_w_winrow(float_as_int(fconfig.row));
        win.set_w_wincol(float_as_int(fconfig.col));
    }

    // changing border style while keeping border only requires redrawing border
    if fconfig.border {
        win.set_w_redr_border(true);
        win.redraw_later(UPD_VALID);
    }
}

/// Where a `relative='win'` float's config puts it on its parent's grid, with
/// `bufpos` resolved to a screen position when it is set. A parent that has
/// gone away leaves the config's own row and column, which is why the
/// lookup's refusal is thrown away.
fn anchored_position(win: Win) -> (c_int, c_int) {
    let mut row = float_as_int(win.config_row());
    let mut col = float_as_int(win.config_col());
    let parent = find_window_by_handle(win.config_window()).unwrap_or_default();
    if let Some(parent) = parent {
        let mut parent = parent;
        row += parent.w_winrow();
        col += parent.w_wincol();
        adjust_for_grid(&mut parent, &mut row, &mut col);
        if win.read().w_config.bufpos.lnum >= LineNr::ZERO {
            // Widened: `bufpos={2147483647, ...}` reaches here and the C's
            // `lnum + 1` overflows before the clamp can catch it.
            let lnum = (i64::from(win.read().w_config.bufpos.lnum) + 1)
                .min(i64::from(parent.buffer().line_count()));
            let mut pos = Pos {
                lnum: number_as_lnum(lnum),
                col: win.read().w_config.bufpos.col,
                coladd: 0,
            };
            let (trow, tcol) = screen_pos_of(parent, &mut pos);
            row += trow - 1;
            col += tcol - 1;
        }
    }
    (row, col)
}

// ---------------------------------------------------------------------------
// Closing floats

pub(crate) fn win_float_remove(bang: bool, mut count: c_int) {
    // The whole list is collected before anything is closed: `win_close`
    // fires autocommands that can close further floats, which is what the
    // `win_valid` re-check below is for.
    // Highest `zindex` first, which is what makes `:fclose` close the
    // topmost float first. Stable, as glibc's `qsort` is for an array this
    // size (a merge sort), so floats of equal z-index keep the list's order.
    // A hidden or pinned float is passed by.
    let mut floats: Vec<Win> = floats()
        .filter(|wp| !wp.config_hide() && wp.wo_wp() == 0)
        .collect();
    floats.sort_by_key(|win| core::cmp::Reverse(win.config_zindex()));
    // Identities, held across the closes: `win_close` may free a later one.
    let ids: Vec<WinId> = floats.iter().map(|win| win.id()).collect();
    for id in ids {
        if let Some(win) = valid_window(id)
            && close_window(win).is_err()
        {
            break;
        }
        if !bang {
            count -= 1;
            if count == 0 {
                break;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Keeping floats in step with what they hang off, and finding one

pub(crate) fn win_check_anchored_floats(win: Win) {
    let handle = win.handle();
    for wp in floats() {
        // float might be anchored to moved window
        if wp.config_relative() == FLOAT_RELATIVE_WINDOW && wp.read().w_config.window == handle {
            wp.set_w_pos_changed(true);
        }
    }
}

pub(crate) fn win_float_update_statusline() {
    for wp in floats() {
        let has_status = wp.w_status_height() > 0;
        let should_show = !wp.read().w_onebuf_opt.wo_stl.bytes().is_empty() && show_statusline();
        if should_show != has_status {
            win_config_float(wp, wp.config());
        }
    }
}

pub(crate) fn win_float_anchor_laststatus() {
    for win in windows_in_tab(current_tab()) {
        if win.config_relative() == FLOAT_RELATIVE_LASTSTATUS {
            win.set_w_pos_changed(true);
        }
    }
}

pub(crate) fn win_reconfig_floats() {
    for wp in floats() {
        win_config_float(wp, wp.config());
    }
}

impl Win {
    /// The window's special role (`w_kind`).
    pub(crate) fn w_kind(self) -> WinKind {
        self.read().w_kind
    }
    pub(crate) fn set_w_kind(self, kind: WinKind) {
        self.edit().w_kind = kind;
    }
}

/// The float of the given special `kind` in the current tab page.
pub(crate) fn win_float_find(kind: WinKind) -> Option<Win> {
    floats().find(|wp| wp.w_kind() == kind)
}

/// Select an alternative window to `win` (assumed floating) in tabpage `tabpage`,
/// which is `win`'s original tabpage or `None` for the current one -- the
/// window to switch to when `win` is current and is then closed or moved
/// away. `None` when there is no window to fall back to.
pub(crate) fn win_float_find_altwin(win: Win, tabpage: Option<TabPage>) -> Option<Win> {
    let Some(tp) = tabpage else {
        return prev_window()
            .and_then(|w| valid_window(w.id()))
            .filter(|wp| *wp != win)
            .filter(|wp| wp.config_focusable() && !wp.config_hide())
            .or_else(first_window);
    };

    debug_assert!(!tp.is_current(), "tp != curtab");
    let wp = windows_in_tab(tp).find(|wp| tp.tp_prevwin() == Some(wp.id()));
    let first = tp
        .tp_firstwin()
        .and_then(WinId::get)
        .expect("a window list has a head");
    let wp = wp.unwrap_or(first);
    // Not the window being closed itself: it may be the other tab's
    // `tp_prevwin`.
    if wp != win && wp.read().w_config.focusable && !wp.config_hide() {
        Some(wp)
    } else {
        Some(first)
    }
}

// ---------------------------------------------------------------------------
// The preview float

/// Report `err`, release a half-built float and let autocommands run again:
/// `win_float_special`'s one failure path.
fn handle_error_and_cleanup(win: Option<Win>, err: Option<Error>) -> Result<Win, Failed> {
    if let Some(err) = err {
        report_error(&err);
    }
    if let Some(win) = win {
        remove_window(win, None);
        free_window(win, None);
    }
    resume_autocmds();
    Err(Failed)
}

/// Anchor a 'previewpopup' preview to the current cursor's screen cell.
/// Called before the preview is entered, when it becomes the current window.
pub(crate) fn win_float_anchor_preview(win: Win) {
    let cur = current_win();
    let mut edit = win.edit();
    edit.w_wantline = cur.w_winrow() + cur.w_wrow();
    edit.w_wantcol = cur.w_wincol() + cur.w_wcol();
    drop(edit);
}

/// Create a special float: a 'previewpopup' preview or the completion info
/// popup. `enter` makes it current; `new_buf` gives it a scratch buffer of
/// its own. A preview with an unusable 'previewpopup' is `E474`.
pub(crate) fn win_float_special(enter: bool, new_buf: bool, kind: WinKind) -> Result<Win, Failed> {
    let mut config = WIN_CONFIG_INIT;
    let cur = current_win();
    config.col = f64::from(cur.w_wcol());
    config.row = f64::from(cur.w_wrow());
    config.relative = FLOAT_RELATIVE_EDITOR;
    config.focusable = false;
    config.mouse = true;
    config.anchor = 0 as FloatAnchor; // NW
    config.noautocmd = true;
    config.hide = true;
    config.style = WIN_STYLE_MINIMAL;
    let preview = kind == WinKind::Preview;
    if preview && !p_pvp(|value| win_previewpopup_config(value.to_bytes(), &mut config)) {
        emsg(gettext(E_INVARG));
        return Err(Failed);
    }
    suppress_autocmds();
    let win = match new_float(None, false, config) {
        Ok(Some(win)) => win,
        Ok(None) => return handle_error_and_cleanup(None, None),
        Err(e) => return handle_error_and_cleanup(None, Some(e)),
    };

    if new_buf {
        let b = match create_scratch_buffer() {
            Ok(b) => b,
            Err(e) => return handle_error_and_cleanup(Some(win), Some(e)),
        };
        let buf = match find_buffer_by_handle(b) {
            Ok(buf) => buf,
            Err(e) => return handle_error_and_cleanup(Some(win), Some(e)),
        };
        let Some(buf) = buf else {
            return handle_error_and_cleanup(Some(win), None);
        };
        buf.edit().b_p_bl = 0; // unlist
        set_bufhidden_wipe(buf);
        if let Err(e) = set_window_buf(win, buf) {
            return handle_error_and_cleanup(Some(win), Some(e));
        }
    }
    resume_autocmds();
    win.set_wo_diff(0);
    win.set_wo_wrap(1); // 'wrap' is default on
    win.set_wo_so(0 as OptInt); // 'scrolloff' zero
    if preview {
        win.set_wo_pvw(1);
        // Don't take over 'scrollbind' and 'cursorbind'.
        win.set_wo_scb(0);
        win.set_wo_crb(0);
        win_float_anchor_preview(win);
    }
    win.set_w_kind(kind);
    if enter {
        enter_window(win);
    }
    Ok(win)
}

/// Close the float of the given special `kind`, if there is one.
pub(crate) fn win_float_close(kind: WinKind) {
    if let Some(win) = win_float_find(kind) {
        let _ = close_window(win);
    }
}

/// Lay a 'previewpopup' preview out again for what it now shows: its title
/// (the file name), its size and where it sits relative to its anchor.
/// Nothing for any other window.
pub(crate) fn win_float_update_preview(win: Win) {
    if win.w_kind() != WinKind::Preview || !win.w_floating() {
        return;
    }
    let buffer = win.buffer();

    // The title is the previewed file's name, only known once it is loaded.
    if win.config().border && buffer.read().name.shown().is_some() {
        let dirname = dirname_within(MAXPATHL as usize).unwrap_or_else(|left| left);
        shorten_buf_fname(buffer, &dirname, false);
        let name = buffer
            .read()
            .name
            .shown()
            .map(|name| name.to_bytes().to_vec());
        if let Some(name) = name {
            let mut config = win.config();
            config.title_chunks.clear();
            let title = Object::string(ApiString::from_bytes(&name));
            // A file name is always a string the title accepts.
            let _ = set_border_text(&mut config, BORDER_TEXT_TITLE, &title);
            config.title_pos = ALIGN_CENTER;
            win.edit().w_config = config;
        }
    }

    let border_h = win_border_height(win);
    let border_w = win_border_width(win);
    let (rows, columns) = (ROWS.get(), COLUMNS.get());
    let (wantline, wantcol) = {
        let held = win.read();
        let anchor = (held.w_wantline, held.w_wantcol);
        drop(held);
        anchor
    };
    let row = wantline.max(0).min(rows - 1);
    let col = wantcol.max(0).min(columns - 1);

    let (mut want_w, mut want_h) = p_pvp(|value| {
        let keys = OptKeys::parse(value.to_bytes());
        (
            keys.int(b"width").unwrap_or(0),
            keys.int(b"height").unwrap_or(0),
        )
    });

    // A dimension 'previewpopup' does not give is sized to the content.
    let last = buffer.line_count();
    if want_w == 0 {
        // The widest line, measured only until one fills the screen
        // (`win_max_displaywidth`).
        let mut widest = 0;
        let mut lnum = LineNr::new(1);
        while lnum <= last && widest < columns {
            widest = widest.max(linetabsize(win, lnum));
            lnum += 1;
        }
        want_w = widest.min(columns).max(1);
    }
    want_w = want_w.min(columns);
    if want_h == 0 {
        let saved_view_width = win.w_view_width();
        win.set_w_view_width(want_w);
        want_h = plines_m_win(win, LineNr::new(1), last, rows).max(1);
        win.set_w_view_width(saved_view_width);
    }
    want_h = want_h.min(rows);

    let need_h = want_h + border_h;
    let need_w = want_w + border_w;
    let space_below = rows - row - 1 - number_as_int(p_ch());
    let space_above = row - 1;
    let space_right = columns - col - 1;
    let space_left = col;
    // Prefer below and right; flip only when that side cannot fit and the
    // other can.
    let below = space_below >= need_h || space_above < need_h;
    let right = space_right >= need_w || space_left < need_w;
    let max_height = if below { space_below } else { space_above } - border_h;
    let max_width = if right { space_right } else { space_left } - border_w;

    let mut config = win.config();
    config.height = want_h.min(max_height).max(1);
    config.width = want_w.min(max_width).max(1);
    config.anchor =
        (if below { 0 } else { FLOAT_ANCHOR_SOUTH }) | (if right { 0 } else { FLOAT_ANCHOR_EAST });
    config.row = f64::from(row + c_int::from(below));
    config.col = f64::from(col + c_int::from(right));
    config.hide = false;
    win_config_float(win, config);
}

/// Apply a 'previewpopup' value ("height:N,width:N,border:style") to
/// `config`. `false` for a value that gives no usable popup: a size below
/// one cell, or a border ('winborder' standing in when it names none) a
/// float would refuse.
pub(crate) fn win_previewpopup_config(value: &[u8], config: &mut WinConfig) -> bool {
    let keys = OptKeys::parse(value);
    let height = keys.int(b"height");
    let width = keys.int(b"width");
    if height.is_some_and(|n| n < 1) || width.is_some_and(|n| n < 1) {
        return false;
    }
    config.height = height.unwrap_or(0);
    config.width = width.unwrap_or(0);

    let border = match keys.str(b"border") {
        Some(border) => Some(border.to_vec()),
        None => p_winborder(|v| (!v.is_empty()).then(|| v.to_bytes().to_vec())),
    };
    if let Some(border) = border {
        let border = cstr::owned(&border);
        if !matches!(parse_winborder(config, border.as_c_str()), Ok(true)) {
            return false;
        }
    }
    if !config.border {
        config.title = false;
    }
    true
}
