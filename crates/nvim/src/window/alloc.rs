//! Allocating and freeing windows and frames, and the lists they live on.
//!
//! [`win_alloc`] creates a `Window` with its option and variable dictionaries;
//! [`win_free`] tears one down, including the `WinInfo` remembered positions
//! and the autocommand bookkeeping.  [`win_append`]/[`win_remove`] and
//! [`FrameRef::append_sibling`]/[`FrameRef::prepend_sibling`]/[`FrameRef::unlink`] are the linked-list
//! splices for the window list and the frame tree.  The `alloc_firstwin`
//! group builds the very first window and frame at startup, and
//! [`win_alloc_ctx_win`] the hidden window a context switch shows a buffer in.
//!
//! Original: `src/nvim/window.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::arglist::ArgListId;
use crate::buffer::BLN_LISTED;
use crate::decoration::defs::VirtText;
use crate::eval::typval::ScopeDictItem;
use crate::grid::defs::GridView;
use crate::mark::defs::{FileMark, FileMarkView, XFileMark};
use crate::r#move::WinValid;
use crate::statusline::defs::WinClickDefs;
use crate::types::ColNr;
use crate::types::{FcsChars, LcsChars, Pos, PosSave, Taggy, WinKind, Window};
use crate::winfloat::WIN_STYLE_MINIMAL;
use core::ffi::{c_char, c_int};

use super::*;
use crate::arglist::alist_unlink;
use crate::autocmd::state::AUTOCMD_BUSY;
use crate::autocmd::{block_autocmds, unblock_autocmds};
use crate::buffer::buflist_new;
use crate::context::set_ctx_window;
use crate::eval::vars::{new_var_scope, release_var_scope, vars_clear};
use crate::fold::clear_folding;
use crate::grid::OwnedGrid;
use crate::grid::grid_assign_handle;
use crate::mark::free_jumplist;
use crate::r#match::clear_matches;
use crate::option::clear_winopt;
use crate::option::vars::p_ch;
use crate::registry::id_set;
use crate::tag::tagstack_clear_entry;
use crate::types::{
    Failed, Handle, Integer, LineNr, OptInt, VAR_SCOPE, WinConfig, WinInfo, WinOpt,
};
use crate::ui::state::UI_MULTIGRID;
use crate::ui::state::{COLUMNS, ROWS};
use crate::ui::{ui_call_grid_destroy, ui_has};
use crate::winfloat::{WIN_CONFIG_INIT, win_new_float};
use crate::winlayer::graph::{FIRSTWIN, LASTWIN, PREVWIN, TOPFRAME, leave_curbuf};
use crate::winlayer::{
    Buf, FrameRef, TabPage, Win, WinId, buffers, defer_free_window, forget_window, register_window,
    tabs,
};

// ---------------------------------------------------------------------------
// The neighbours only this file reaches

/// A position that is all zero bytes.
const ZERO_POS: Pos = Pos {
    lnum: LineNr::ZERO,
    col: ColNr::ZERO,
    coladd: 0,
};

/// A mark that is all zero bytes -- unlike [`FileMark::UNSET`], whose view
/// says "remember nothing" -- which is what the C's `xcalloc` gave every
/// jump list and tag stack slot.
const ZERO_FILEMARK: FileMark = FileMark {
    mark: ZERO_POS,
    in_buffer: Handle::NONE,
    timestamp: 0,
    view: FileMarkView {
        topline_offset: 0,
        skipcol: ColNr::ZERO,
    },
    extra: None,
};

/// A jump list slot as a fresh window holds it.
const ZERO_XFILEMARK: XFileMark = XFileMark {
    fmark: ZERO_FILEMARK,
    fname: None,
};

/// A tag stack slot as a fresh window holds it.
const ZERO_TAGGY: Taggy = Taggy {
    tagname: None,
    fmark: ZERO_FILEMARK,
    cur_match: 0,
    cur_fnum: None,
    user_data: None,
};

/// A fresh window, every field what upstream's `xcalloc(1, sizeof(win_T))`
/// zero bytes stand for -- an empty grid, set, option block, list, config
/// and string where the field owns one. Unregistered, with handle zero.
fn zeroed_window() -> Win {
    // Written into its block rather than built and moved: a window is
    // several kilobytes, and the move was a `memcpy` of all of it.
    Win::alloc(|place| {
        place.write(Window {
            handle: Handle::NONE,
            w_buffer: Buf::NULL,
            w_s: ::core::ptr::null_mut(),
            w_own_syntax: None,
            w_ns_hl: Handle::NONE,
            w_ns_hl_winhl: 0,
            w_ns_hl_active: Handle::NONE,
            w_ns_hl_attr: None,
            w_ns_set: id_set(),
            w_hl_id_normal: 0,
            w_hl_attr_normal: 0,
            w_hl_attr_normalnc: 0,
            w_hl_needs_update: false,
            w_prev: None,
            w_next: None,
            w_locked: 0,
            w_frame: None,
            w_cursor: ZERO_POS,
            w_curswant: ColNr::ZERO,
            w_set_curswant: false,
            w_cursorline: LineNr::ZERO,
            w_last_cursorline: LineNr::ZERO,
            w_old_visual_mode: 0,
            w_old_cursor_lnum: LineNr::ZERO,
            w_old_cursor_fcol: ColNr::ZERO,
            w_old_cursor_lcol: ColNr::ZERO,
            w_old_visual_lnum: LineNr::ZERO,
            w_old_visual_col: ColNr::ZERO,
            w_old_curswant: ColNr::ZERO,
            w_last_cursor_lnum_rnu: LineNr::ZERO,
            w_p_lcs_chars: LcsChars::default(),
            w_p_fcs_chars: FcsChars::default(),
            w_topline: LineNr::ZERO,
            w_topline_was_set: false,
            w_topfill: 0,
            w_old_topfill: 0,
            w_botfill: false,
            w_old_botfill: false,
            w_leftcol: ColNr::ZERO,
            w_skipcol: ColNr::ZERO,
            w_last_topline: LineNr::ZERO,
            w_last_topfill: 0,
            w_last_leftcol: ColNr::ZERO,
            w_last_skipcol: ColNr::ZERO,
            w_last_width: 0,
            w_last_height: 0,
            w_winrow: 0,
            w_height: 0,
            w_prev_winrow: 0,
            w_prev_height: 0,
            w_status_height: 0,
            w_winbar_height: 0,
            w_wincol: 0,
            w_width: 0,
            w_hsep_height: 0,
            w_vsep_width: 0,
            w_save_cursor: PosSave {
                w_topline_save: 0,
                w_topline_corr: 0,
                w_cursor_save: ZERO_POS,
                w_cursor_corr: ZERO_POS,
            },
            w_do_win_fix_cursor: false,
            w_winrow_off: 0,
            w_wincol_off: 0,
            w_view_height: 0,
            w_view_width: 0,
            w_height_request: 0,
            w_width_request: 0,
            w_border_adj: [0; 4],
            w_height_outer: 0,
            w_width_outer: 0,
            w_valid: WinValid::NONE,
            w_valid_cursor: ZERO_POS,
            w_valid_leftcol: ColNr::ZERO,
            w_valid_skipcol: ColNr::ZERO,
            w_topline_cursor_lnum: LineNr::ZERO,
            w_viewport_invalid: false,
            w_viewport_last_topline: LineNr::ZERO,
            w_viewport_last_botline: LineNr::ZERO,
            w_viewport_last_topfill: 0,
            w_viewport_last_skipcol: ColNr::ZERO,
            w_cline_height: 0,
            w_cline_folded: false,
            w_cline_row: 0,
            w_virtcol: ColNr::ZERO,
            w_wrow: 0,
            w_wcol: 0,
            w_wcol_conceal_off: 0,
            w_botline: LineNr::ZERO,
            w_empty_rows: 0,
            w_filler_rows: 0,
            w_lines_valid: 0,
            w_lines: Vec::new(),
            w_folds: ::folds::Folds::new(),
            w_fold_manual: false,
            w_foldinvalid: false,
            w_nrwidth: 0,
            w_scwidth: 0,
            w_minscwidth: 0,
            w_maxscwidth: 0,
            w_redr_type: 0,
            w_upd_rows: 0,
            w_redraw_top: LineNr::ZERO,
            w_redraw_bot: LineNr::ZERO,
            w_redr_status: false,
            w_redr_border: false,
            w_redr_statuscol: false,
            w_stc_virtnum: crate::statusline::defs::StcVirtnum::default(),
            w_display_tick: 0,
            w_stl_cursor: ZERO_POS,
            w_stl_virtcol: ColNr::ZERO,
            w_stl_topline: LineNr::ZERO,
            w_stl_line_count: LineNr::ZERO,
            w_stl_topfill: 0,
            w_stl_empty: false,
            w_stl_recording: 0,
            w_stl_state: 0,
            w_stl_visual_mode: 0,
            w_stl_visual_pos: ZERO_POS,
            w_alt_fnum: None,
            w_alist: ArgListId::GLOBAL,
            w_arg_idx: 0,
            w_arg_idx_invalid: false,
            w_localdir: None,
            w_prevdir: None,
            w_onebuf_opt: WinOpt::UNSET,
            w_allbuf_opt: WinOpt::UNSET,
            w_p_cc_cols: Vec::new(),
            w_p_culopt_flags: 0,
            w_briopt_min: 0,
            w_briopt_shift: 0,
            w_briopt_sbr: false,
            w_briopt_list: 0,
            w_briopt_vcol: 0,
            w_scbind_pos: 0,
            w_winvar: ScopeDictItem::EMPTY,
            w_pcmark: ZERO_POS,
            w_prev_pcmark: ZERO_POS,
            w_jumplist: [ZERO_XFILEMARK; 100],
            w_jumplistlen: 0,
            w_jumplistidx: 0,
            w_changelistidx: 0,
            w_matches: Vec::new(),
            w_next_match_id: 0,
            w_tagstack: [ZERO_TAGGY; 20],
            w_tagstackidx: 0,
            w_tagstacklen: 0,
            w_grid: GridView {
                target: None,
                row_offset: 0,
                col_offset: 0,
            },
            w_grid_alloc: OwnedGrid::new(),
            w_pos_changed: false,
            w_floating: false,
            w_kind: WinKind::Normal,
            w_wantline: 0,
            w_wantcol: 0,
            w_config: WIN_CONFIG_INIT,
            w_fraction: 0,
            w_prev_fraction_row: 0,
            w_nrwidth_line_count: LineNr::ZERO,
            w_statuscol_line_count: LineNr::ZERO,
            w_nrwidth_width: 0,
            w_llist: None,
            w_llist_ref: None,
            w_click_defs: WinClickDefs::default(),
        })
    })
}

/// A registered window with nothing in it but zeroed fields: [`win_alloc`]'s
/// first three lines and none of its body.
///
/// For `arith`'s tests, which build layout trees of their own. A window that
/// is registered is one a [`FrameRef`] can name, and `fr_win` is a handle —
/// so a frame tree over unregistered windows would read as a tree of empty
/// leaves. Nothing here allocates a dictionary or a fold array, so
/// [`free_bare_window`] gives up the grid and is a `forget` and an `xfree`.
#[cfg(test)]
pub(crate) fn bare_window() -> Win {
    let mut win = zeroed_window();
    LAST_WIN_ID.set(LAST_WIN_ID.get() + 1);
    win.set_handle(Handle::new(LAST_WIN_ID.get()));
    register_window(win);
    win
}

/// Give back what [`bare_window`] made, with the option values a case gave
/// it: the window is freed as a block, which drops none of its fields.
#[cfg(test)]
pub(crate) fn free_bare_window(win: Win) {
    clear_winopt(&mut win.edit().w_onebuf_opt);
    clear_winopt(&mut win.edit().w_allbuf_opt);
    win.release_grid();
    drop(forget_window(win).expect("a bare window is registered"));
}

// ---------------------------------------------------------------------------
// The first window, and the one autocommands run in

pub fn win_alloc_first() {
    if win_alloc_firstwin(None).is_err() {
        std::process::abort();
    }
    let first = alloc_tabpage();
    FIRST_TABPAGE.set(Some(first.id()));
    first.make_current();
    unuse_tabpage(first);
}

/// Give slot `idx` of the context-switch pool its hidden window.
pub fn win_alloc_ctx_win(idx: usize) {
    let fconfig = WinConfig {
        width: COLUMNS.get(),
        height: 5,
        focusable: false,
        mouse: false,
        // Never shown: a redraw from an autocommand run in it would flicker.
        hide: true,
        ..WIN_CONFIG_INIT
    };
    // A hidden float over a fresh scratch buffer; it always answers a window.
    let win = win_new_float(None, true, fconfig)
        .ok()
        .flatten()
        .expect("the hidden context-switch window");
    set_ctx_window(idx, win);
    win.buffer().set_b_nwindows(win.buffer().b_nwindows() - 1);
    win.set_wo_scb(0);
    win.set_wo_crb(0);
}

pub(crate) fn win_alloc_firstwin(oldwin: Option<Win>) -> Result<(), Failed> {
    let win = win_alloc(None, false);
    win.make_current();
    match oldwin {
        None => {
            // Very first window: make a new empty buffer for it.
            let buf = buflist_new(None, None, LineNr::ONE, BLN_LISTED);
            let Some(buf) = buf else {
                leave_curbuf();
                return Err(Failed);
            };
            buf.make_current();
            win.set_w_buffer(buf);
            win.set_w_s(buf.syntax_block());
            buf.set_b_nwindows(1);
            win.set_w_alist(ArgListId::GLOBAL);
            curwin_init();
        }
        Some(oldwin) => {
            // Make the new window a copy of the old one.
            win_init(win, oldwin, 0);
            win.set_wo_scb(0);
            win.set_wo_crb(0);
        }
    }
    let frame = attach_frame(win);
    TOPFRAME.set(Some(frame.id()));
    frame.set_fr_width(COLUMNS.get());
    frame.set_fr_height(
        ROWS.get() - c_int::try_from(p_ch()).unwrap_or(c_int::MAX) - global_stl_rows(),
    );
    Ok(())
}

/// Give `window` a fresh leaf frame of its own.
pub(crate) fn attach_frame(window: Win) -> FrameRef {
    let frp = new_frame();
    window.set_w_frame(Some(frp.id()));
    frp.set_fr_layout(c_char::try_from(FR_LEAF).unwrap_or(0));
    frp.set_fr_win(Some(window.id()));
    frp
}

pub fn win_init_size() {
    let win = first_win();
    let top = current_topframe();
    let rows = OptInt::from(ROWS.get())
        - p_ch()
        - OptInt::from(tabline_rows())
        - OptInt::from(global_stl_rows());
    let rows = c_int::try_from(rows).unwrap_or(c_int::MIN);
    win.set_w_height(rows);
    win.set_w_prev_height(rows);
    win.set_w_view_height(win.w_height() - win.w_winbar_height());
    win.set_w_height_outer(win.w_height());
    win.set_w_winrow_off(win.w_winbar_height());
    top.set_fr_height(rows);
    win.set_w_width(COLUMNS.get());
    win.set_w_view_width(win.w_width());
    win.set_w_width_outer(win.w_width());
    top.set_fr_width(COLUMNS.get());
}

/// The first window of the current tab page, which exists from startup to
/// exit. The fallible form is `winlayer::first_window`.
fn first_win() -> Win {
    crate::winlayer::first_window().expect("the editor always has a window")
}

// ---------------------------------------------------------------------------
// One window's memory

pub(crate) fn win_alloc(after: Option<Win>, hidden: bool) -> Win {
    let mut new_wp = zeroed_window();
    LAST_WIN_ID.set(LAST_WIN_ID.get() + 1);
    new_wp.set_handle(Handle::new(LAST_WIN_ID.get()));
    register_window(new_wp);
    new_wp.grid_alloc().set_mouse_enabled(true);
    grid_assign_handle(new_wp.grid_alloc());
    // The window's `w:` scope.
    new_wp.edit().w_winvar = new_var_scope(VAR_SCOPE);
    block_autocmds();
    if !hidden {
        // A window in another tab page goes on that tab page's list.
        let tp = after.and_then(win_tabpage).and_then(TabPage::into_other);
        win_append(after, new_wp, tp);
    }
    new_wp.set_w_wincol(0);
    new_wp.set_w_width(COLUMNS.get());
    new_wp.set_w_topline(LineNr::ONE);
    new_wp.set_w_topfill(0);
    new_wp.set_w_botline(LineNr::new(2));
    new_wp.cursor().set_lnum(LineNr::ONE);
    new_wp.set_w_scbind_pos(1);
    new_wp.set_w_floating(false);
    new_wp.edit().w_config = WIN_CONFIG_INIT;
    new_wp.set_w_viewport_invalid(true);
    new_wp.set_w_viewport_last_topline(LineNr::ONE);
    new_wp.set_w_ns_hl(Handle::new(-1));
    new_wp.set_wo_so(-1 as OptInt);
    new_wp.edit().w_allbuf_opt.wo_so = new_wp.wo_so();
    new_wp.edit().w_onebuf_opt.wo_sop = -1;
    new_wp.edit().w_allbuf_opt.wo_sop = -1;
    new_wp.set_wo_siso(-1 as OptInt);
    new_wp.edit().w_allbuf_opt.wo_siso = new_wp.wo_siso();
    new_wp.set_w_fraction(0);
    new_wp.set_w_prev_fraction_row(-1);
    unblock_autocmds();
    // Up to 1000 can be picked by the user.
    new_wp.set_w_next_match_id(1000);
    new_wp
}

/// The tab page a window is on, from `win_find_tabpage()`.
fn win_tabpage(win: Win) -> Option<TabPage> {
    win_find_tabpage(win.id())
}

/// Release what a remembered position owns -- the window options and folds
/// saved with it -- before the entry itself is dropped.
pub fn free_wininfo(entry: &mut WinInfo) {
    if entry.wi_optset {
        clear_winopt(&mut entry.wi_opt);
        entry.wi_folds = ::folds::Folds::new();
    }
}

pub(crate) fn win_free(window: Win, tabpage: Option<TabPage>) {
    clear_folding(window);
    alist_unlink(window.w_alist());
    // Don't execute autocommands while the window is halfway deleted.
    block_autocmds();
    // The window's memory goes back with `free` below, which runs no
    // destructor, so the set's own allocation is released here. `take`
    // rather than `drop_in_place`: what is left is a valid empty set, which
    // the deferred-free path may still be handed.
    drop(core::mem::take(&mut window.edit().w_ns_set));
    clear_winopt(&mut window.edit().w_onebuf_opt);
    clear_winopt(&mut window.edit().w_allbuf_opt);
    // Like the set above: the block is freed without its destructors.
    window.edit().w_p_lcs_chars.multispace = None;
    window.edit().w_p_lcs_chars.leadmultispace = None;
    let vars = window.read().w_winvar.di_tv.dict_handle();
    if let Some(vars) = vars {
        vars_clear(&vars);
    }
    release_var_scope(&mut window.edit().w_winvar);
    if PREVWIN.get() == Some(window.id()) {
        PREVWIN.set(None);
    }
    for ttp in tabs() {
        if ttp.tp_prevwin() == Some(window.id()) {
            ttp.set_tp_prevwin(None);
        }
    }
    window.edit().w_lines = Vec::new();
    for i in 0..window.w_tagstacklen() {
        tagstack_clear_entry(
            &mut window.edit().w_tagstack[usize::try_from(i).unwrap_or(usize::MAX)],
        );
    }
    window.edit().w_localdir = None;
    window.edit().w_prevdir = None;
    window.edit().w_click_defs = WinClickDefs::default();

    for buf in buffers() {
        forget_wininfo(buf, window);
    }

    // Free the border text: the window's block is freed without dropping
    // its fields.
    window.edit().w_config.title_chunks = VirtText::new();
    window.edit().w_config.footer_chunks = VirtText::new();
    clear_matches(window);
    free_jumplist(window);
    window.free_location_lists();
    window.edit().w_p_cc_cols = Vec::new();
    free_grid(window, false);
    window.release_grid();
    if win_valid_any_tab(window.id()) {
        win_remove(window, tabpage);
    }
    // Out of the registry only now, *after* the unlink: the list links are
    // handles, so a window that is still on a list has to stay findable or
    // every walk stops at it. Upstream forgets the handle at the top of this
    // function, where a pointer link could not care. Nothing between the two
    // points can look a window up -- `block_autocmds` covers all but the two
    // calls above it, and neither reaches the registry.
    // The block comes back with the handle; dropping it is the free. Every
    // window on a list is registered, so `None` is a window freed twice.
    let block = forget_window(window);
    debug_assert!(block.is_some(), "a window being freed is registered");
    if let Some(block) = block {
        if AUTOCMD_BUSY.get() {
            defer_free_window(block);
        } else {
            drop(block);
        }
    }
    unblock_autocmds();
}

/// Drop `window` from `buffer`'s remembered positions, and with it the older of the
/// two entries that would then have no window: only the first such entry is
/// ever used again.
fn forget_wininfo(buffer: Buf, window: Win) {
    let infos = &mut buffer.edit().b_wininfo;
    let len = infos.len();
    let mut pos_wip = len;
    let mut pos_null = len;
    for (i, entry) in infos.iter().enumerate() {
        if entry.window() == Some(window) {
            pos_wip = i;
        } else if entry.window().is_none() {
            pos_null = i;
        }
    }
    if pos_wip == len {
        return;
    }
    let entry = &mut infos[pos_wip];
    entry.wi_win = None;
    // Discard saved options if the style is minimal.
    if window.config_style() == WIN_STYLE_MINIMAL && entry.wi_optset {
        clear_winopt(&mut entry.wi_opt);
        entry.wi_folds = ::folds::Folds::new();
        entry.wi_optset = false;
    }
    if pos_null < len {
        let mut gone = infos.remove(pos_null.max(pos_wip));
        free_wininfo(&mut gone);
    }
}

pub fn win_free_grid(window: Win, reinit: bool) {
    free_grid(window, reinit);
}

/// Give up the window's own grid, optionally leaving it zeroed for reuse.
pub(crate) fn free_grid(window: Win, reinit: bool) {
    if window.grid_alloc().handle() != Handle::NONE && ui_has(UI_MULTIGRID) {
        ui_call_grid_destroy(Integer::from(window.grid_alloc().handle()));
    }
    window.grid_alloc().free();
    if reinit {
        window.grid_alloc().reset();
    }
}

// ---------------------------------------------------------------------------
// The lists

/// Put `window` in the window list of `tabpage` (or of the current tab page) after
/// `after`, or at the front when there is no `after`.
pub(crate) fn win_append(after: Option<Win>, window: Win, tabpage: Option<TabPage>) {
    debug_assert!(
        tabpage.is_none_or(|tp| !tp.is_current()),
        "tp == NULL || tp != curtab"
    );
    // After `None` is in front of the first.
    let before = match after {
        Some(after) => after.next(),
        None => list_first(tabpage),
    };
    let id = Some(window.id());
    window.set_w_next(before.map(Win::id));
    window.set_w_prev(after.map(Win::id));
    match after {
        Some(after) => after.set_w_next(id),
        None => set_first(tabpage, id),
    }
    match before {
        Some(before) => before.set_w_prev(id),
        None => set_last(tabpage, id),
    }
}

/// Take `window` out of the window list of `tabpage` (or of the current tab page).
pub(crate) fn win_remove(window: Win, tabpage: Option<TabPage>) {
    debug_assert!(
        tabpage.is_none_or(|tp| !tp.is_current()),
        "tp == NULL || tp != curtab"
    );
    let (prev, next) = (window.prev(), window.next());
    match prev {
        Some(prev) => prev.set_w_next(window.w_next()),
        None => {
            set_first(tabpage, window.w_next());
            // Unlike `win_append`, upstream keeps the current tab page's own
            // copy of the head in step here as well.
            sync_tab_first(tabpage, window.w_next());
        }
    }
    match next {
        Some(next) => next.set_w_prev(window.w_prev()),
        None => {
            set_last(tabpage, window.w_prev());
            sync_tab_last(tabpage, window.w_prev());
        }
    }
}

/// The head of `tabpage`'s window list, or of the current tab page's.
fn list_first(tabpage: Option<TabPage>) -> Option<Win> {
    match tabpage {
        Some(tp) => tp.tp_firstwin().and_then(WinId::get),
        None => crate::winlayer::first_window(),
    }
}

/// The current tab page's list head lives in the `FIRSTWIN` global; another
/// tab page's in its own `tp_firstwin`.
fn set_first(tabpage: Option<TabPage>, window: Option<WinId>) {
    match tabpage {
        Some(tp) => tp.set_tp_firstwin(window),
        None => FIRSTWIN.set(window),
    }
}

fn set_last(tabpage: Option<TabPage>, window: Option<WinId>) {
    match tabpage {
        Some(tp) => tp.set_tp_lastwin(window),
        None => LASTWIN.set(window),
    }
}

/// `win_remove`'s extra write, which `win_append` does not make.
fn sync_tab_first(tabpage: Option<TabPage>, window: Option<WinId>) {
    if tabpage.is_none() {
        TabPage::current().set_tp_firstwin(window);
    }
}

fn sync_tab_last(tabpage: Option<TabPage>, window: Option<WinId>) {
    if tabpage.is_none() {
        TabPage::current().set_tp_lastwin(window);
    }
}

impl FrameRef {
    /// Link `frp` in after this frame in its row or column.
    pub(crate) fn append_sibling(self, frp: FrameRef) {
        frp.set_fr_next(self.fr_next());
        self.set_fr_next(Some(frp.id()));
        if let Some(next) = frp.next() {
            next.set_fr_prev(Some(frp.id()));
        }
        frp.set_fr_prev(Some(self.id()));
    }

    /// Link `frp` in before this frame in its row or column.
    pub(crate) fn prepend_sibling(self, frp: FrameRef) {
        frp.set_fr_next(Some(self.id()));
        frp.set_fr_prev(self.fr_prev());
        self.set_fr_prev(Some(frp.id()));
        match frp.prev() {
            Some(prev) => prev.set_fr_next(Some(frp.id())),
            None => {
                let parent = frp.parent().expect("a linked frame has a parent");
                parent.set_fr_child(Some(frp.id()));
            }
        }
    }

    /// Take this frame out of its row or column, leaving its own links alone so
    /// [`append_sibling`](FrameRef::append_sibling)/[`prepend_sibling`](FrameRef::prepend_sibling)
    /// can put it back.
    pub(crate) fn unlink(self) {
        match self.prev() {
            Some(prev) => prev.set_fr_next(self.fr_next()),
            None => {
                let parent = self.parent().expect("a linked frame has a parent");
                parent.set_fr_child(self.fr_next());
            }
        }
        if let Some(next) = self.next() {
            next.set_fr_prev(self.fr_prev());
        }
    }
}
