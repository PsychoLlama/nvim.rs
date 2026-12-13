#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

pub mod state;
use crate::autocmd::defs::AutoEvent;
use crate::mbyte::Codepoint;
use crate::message::state::NO_WAIT_RETURN;
use crate::narrow::number_as_int;
use crate::normal::SHOWCMD_COLS;
use crate::option::MIN_COLUMNS;
use crate::ui::ui_active;
use core::ffi::c_int;

use crate::buffer::{buf_meta_total, maketitle};
use crate::charset::{vim_isprintc, vim_strsize_cstr};
use crate::cmdexpand::cmdline_pum_display;
use crate::decoration::defs::{DecorVirtText, DecorVirtText_data, VirtTextChunk};
use crate::decoration::{
    MT_META_SIGN_TEXT, SCL_NUM, buf_signcols_count_range, decor_conceal_line, decor_range_add_virt,
    win_lines_concealed,
};
use crate::decoration_provider::{
    decor_providers_invoke_buf, decor_providers_invoke_end, decor_providers_invoke_win,
    decor_providers_start,
};
use crate::diff::diff_redraw;
use crate::diff::state::NEED_DIFF_REDRAW;
use crate::digraph::keymap_str;
use crate::drawline::{SpellVars, win_line};
use crate::drawscreen::state::{
    CLEAR_CMDLINE, CMDLINE_ROW, DO_REDRAW, DOLLAR_VCOL, MODE_DISPLAYED, MUST_REDRAW,
    NEED_MAKETITLE, REDRAW_CMDLINE, REDRAW_MODE, REDRAW_NOT_ALLOWED, REDRAW_TABLINE,
    REDRAWING_DISABLED, RESIZING_SCREEN, RU_COL, RU_WID, SC_COL, SCREEN_SEARCH_HL,
    SEARCH_HL_HAS_CURSOR_LNUM, UPDATING_SCREEN, WIN_EXTMARK_ARR, display_tick,
};
use crate::eval::vars::set_vim_var_nr;
use crate::ex_docmd::state::GLOBAL_BUSY;
use crate::ex_getln::Cc;
use crate::ex_getln::state::CMDLINE_WAS_LAST_DRAWN;
use crate::ex_getln::{cmdline_screen_cleared, compute_cmdrow, redrawcmdline};
use crate::fold::FoldInfo;
use crate::fold::{fold_info, foldmethod_is_syntax, has_any_folding};
use crate::global_cell::GlobalCell;
use crate::grid::{
    default_grid_ref, default_gridview, grid_adjust, grid_alloc, grid_clear, grid_del_lines,
    grid_draw_border, grid_ins_lines, grid_line_clear_end, grid_line_fill, grid_line_flush,
    grid_line_getchar, grid_line_mirror, grid_line_put_schar, grid_line_start,
    schar_cache_clear_if_full, schar_from_ascii, win_grid_alloc,
};
use crate::highlight::Hlf;
use crate::highlight::state::{NEED_HIGHLIGHT_CHANGED, NS_HL_FAST};
use crate::highlight::{
    hl_combine_attr, update_window_hl, win_bg_attr, win_check_ns_hl, win_hl_attr,
};
use crate::highlight_group::{
    HLF_AT, HLF_C, HLF_CM, HLF_COUNT, HLF_EOB, HLF_FC, HLF_MSG, HLF_N, HLF_SC, highlight_changed,
};
use crate::input::char_avail;
use crate::input::state::{GOT_INT, KEY_TYPED, REG_RECORDING};
use crate::insexpand::ins_compl_show_pum;
use crate::r#match::prepare_search_hl;
use crate::mbyte::{c_cells_at, c_char_info};
use crate::memline::ml_get_buf_len;
use crate::message::state::{
    LINES_LEFT, MSG_COL, MSG_DID_SCROLL, MSG_DIDANY, MSG_DIDOUT, MSG_GRID_SCROLL_DISCOUNT,
    MSG_NO_MORE, MSG_ROW, MSG_SCROLLED, MSG_SCROLLED_AT_FLUSH, MSG_SILENT, NEED_WAIT_RETURN,
};
use crate::message::{
    msg_check_for_delay, msg_clr_cmdline, msg_clr_eos, msg_ext_flush_showmode, msg_ext_ui_flush,
    msg_grid_ref, msg_grid_set_pos, msg_grid_validate, msg_reset_scroll, msg_scrollsize,
    msg_str_hl, msg_use_grid, repeat_message,
};
use crate::r#move::{
    changed_line_abv_curs, changed_line_abv_curs_win, curs_columns, invalidate_botline_win,
    plines_correct_topline, set_empty_rows, update_curswant, update_topline, validate_cursor,
    validate_virtcol, win_col_off2,
};
use crate::normal::{clear_showcmd, do_check_scrollbind};
use crate::option::vars::{
    DY_FLAGS, P_CH, P_COLUMNS, P_LINES, p_ch, p_hls, p_icon, p_lz, p_paste, p_rdt, p_ri, p_ru,
    p_sc, p_smd, p_title, p_wmw,
};
use crate::option::{get_ve_flags, shortmess};
use crate::options::{
    OPT_DY_FLAG_LASTLINE, OPT_DY_FLAG_TRUNCATE, OPT_VE_FLAG_ALL, OPT_VE_FLAG_BLOCK,
};
use crate::os::libc::int64_t;
use crate::plines::{getvcols, getvvcol, plines_m_win, plines_win, win_get_fill, win_may_fill};
use crate::popupmenu::state::MUST_REDRAW_PUM;
use crate::popupmenu::{pum_check_clear, pum_drawn, pum_invalidate, pum_redraw};
use crate::pos::MAXLNUM;
use crate::profile::profile_setlimit;
use crate::search::last_pat_prog;
use crate::search::state::NO_HLSEARCH;
use crate::spell::spell_check_window;
use crate::startup::{EXITING, starting};
use crate::state::mode::{
    EDIT_SUBMODE, EDIT_SUBMODE_EXTRA, EDIT_SUBMODE_HIGHL, EDIT_SUBMODE_PRE, RESTART_EDIT, STATE,
};
use crate::state::{
    MODE_ASKMORE, MODE_CMDLINE, MODE_EXTERNCMD, MODE_HITRETURN, MODE_INSERT, MODE_LANGMAP,
    MODE_NORMAL, MODE_SETWSIZE, MODE_TERMINAL, MODE_VISUAL, REPLACE_FLAG, VREPLACE_FLAG,
    get_real_state,
};
use crate::statusline::state::{STL_SYNTAX, TAB_PAGE_CLICK_DEFS};
use crate::statusline::{draw_tabline, redraw_ruler, win_redr_status, win_redr_winbar};
use crate::syntax::{
    syn_set_timeout, syn_stack_apply_changes, syntax_check_changed, syntax_end_parsing,
    syntax_present,
};
use crate::terminal::{buf_terminal_check_size, buf_terminal_suspended};
use crate::types::{
    ColNr, Failed, Handle, Integer, LineNr, OptInt, Pos, ProfTime, ScreenChar, VarNumber,
    WindowHandle,
};
use crate::ui::state::{COLUMNS, ROWS};
use crate::ui::state::{UI_CMDLINE, UI_MESSAGES, UI_MULTIGRID};
use crate::ui::{
    ui_call_grid_clear, ui_call_grid_resize, ui_call_msg_clear, ui_call_win_extmark, ui_flush,
    ui_grid_cursor_goto, ui_has,
};
use crate::ui_compositor::ui_comp_set_screen_valid;
use crate::version::{intro_message, may_show_intro};
use crate::window::{
    global_stl_height, last_stl_height, min_cols_for_all_tabpages, min_rows,
    min_rows_for_all_tabpages, win_fdccol_count, win_new_screensize, win_ui_flush,
};
use crate::winlayer::{self, Win};

// The carve of the transpiled module; see each child's docs.
mod conceal;
pub(crate) use self::conceal::*;
mod resize;
pub use self::resize::*;
mod mode;
pub use self::mode::*;
mod separators;
pub use self::separators::*;
mod redraw;
pub use self::redraw::*;
mod winupdate;
pub(crate) use self::winupdate::*;
mod winlines;
pub use self::winlines::*;
use crate::optionstr::OptString;
/// How much of a window has to be redrawn, ordered by severity. Each value
/// implies every lower one.
pub type RedrawType = ::core::ffi::c_int;
pub const UPD_CLEAR: RedrawType = 50;
pub const UPD_NOT_VALID: RedrawType = 40;
pub const UPD_SOME_VALID: RedrawType = 35;
pub const UPD_REDRAW_TOP: RedrawType = 30;
pub const UPD_INVERTED_ALL: RedrawType = 25;
pub const UPD_INVERTED: RedrawType = 20;
pub const UPD_VALID: RedrawType = 10;
static REDRAW_POPUPMENU: GlobalCell<bool> = GlobalCell::new(false);
static MSG_GRID_INVALID: GlobalCell<bool> = GlobalCell::new(false);
static RESIZING_AUTOCMD: GlobalCell<bool> = GlobalCell::new(false);
static CONCEAL_CURSOR_USED: GlobalCell<bool> = GlobalCell::new(false);
/// The screen row below window `window`'s last one -- `W_ENDROW`.
///
/// That is where its horizontal separator or status line goes.
pub(crate) fn win_endrow(window: Win) -> c_int {
    window.w_winrow() + window.w_height()
}

/// The screen column right of window `window`'s last one -- `W_ENDCOL`.
///
/// That is where its vertical separator goes.
pub(crate) fn win_endcol(window: Win) -> c_int {
    window.w_wincol() + window.w_width()
}

/// Redraw the cursor line if `'concealcursor'` changed what it does to it.
///
/// When the cursor also moved, both the old and the new line are redrawn
/// anyway, so this only matters when it did not.
pub fn conceal_check_cursor_line() {
    conceal_check_visual();

    let wp = Win::current();
    let should_conceal = conceal_cursor_line(wp);
    if wp.wo_cole() <= 0 || CONCEAL_CURSOR_USED.get() == should_conceal {
        return;
    }

    conceal_redraw_cursor_line(wp);
    // The cursor column has to be recomputed, e.g. when entering Visual
    // mode stops the line being concealed.
    curs_columns(wp, c_int::from(true)); // may_scroll
}

/// Whether redrawing should happen right now.
///
/// `'lazyredraw'` postpones it while there is input waiting that was not typed
/// -- i.e. inside a mapping or a script -- unless something asked for a redraw
/// explicitly.
pub fn redrawing() -> bool {
    REDRAWING_DISABLED.get() == 0
        && !(p_lz() && char_avail() && !KEY_TYPED.get() && !DO_REDRAW.get())
}

/// Put the screen back together after messages scrolled it up.
///
/// The message area grew over the windows below it; this clears the rows it
/// used and marks everything that reached into them for a redraw. With
/// multigrid the message grid is a grid of its own, so there is nothing on the
/// default grid to repair -- which is what the `UI_MULTIGRID` test is for.
fn restore_scrolled_messages(redr_type: c_int, is_stl_global: bool) {
    CLEAR_CMDLINE.set(true);

    // `msg_scrollsize` is a pure function of `MSG_SCROLLED` and 'cmdheight',
    // neither of which changes until the end of this function.
    let scrollsize = msg_scrollsize();
    let valid = (ROWS.get() - scrollsize).max(0);

    // The part of the message grid that is not displayed is invalid.
    let mg = msg_grid_ref();
    if mg.is_allocated() {
        for i in 0..scrollsize.min(mg.rows()) {
            let (off, cols) = (mg.row_start(i), mg.cols());
            mg.clear_line(off, cols, OptInt::from(i) < p_ch());
        }
    }
    mg.set_throttled(false);

    let mut was_invalidated = false;
    // UPD_CLEAR is already handled by the caller.
    if redr_type == UPD_NOT_VALID && !ui_has(UI_MULTIGRID) && MSG_SCROLLED.get() != 0 {
        was_invalidated = ui_comp_set_screen_valid(false);
        let dg = default_grid_ref();
        let mut row = valid;
        while OptInt::from(row) < OptInt::from(ROWS.get()) - p_ch() {
            let off = dg.row_start(row);
            dg.clear_line(off, COLUMNS.get(), false);
            row += 1;
        }
        for wp in winlayer::windows() {
            if wp.w_floating() {
                continue;
            }
            if win_endrow(wp) > valid {
                // Pessimistic: `redr_type` could be UPD_NOT_VALID only
                // because of windows above the separator.
                wp.set_w_redr_type(wp.w_redr_type().max(UPD_NOT_VALID));
            }
            if !is_stl_global && win_endrow(wp) + wp.w_status_height() > valid {
                wp.set_w_redr_status(true);
            }
        }
        if is_stl_global && OptInt::from(ROWS.get()) - p_ch() - 1 > OptInt::from(valid) {
            Win::current().set_w_redr_status(true);
        }
    }

    msg_grid_set_pos(ROWS.get() - number_as_int(p_ch()), false);
    MSG_GRID_INVALID.set(false);
    if was_invalidated {
        // Only the message area was invalid, not the floats.
        ui_comp_set_screen_valid(true);
    }

    MSG_SCROLLED.set(0);
    MSG_SCROLLED_AT_FLUSH.set(0);
    MSG_GRID_SCROLL_DISCOUNT.set(0);
    NEED_WAIT_RETURN.set(false);
}

/// Bring every displayed buffer's cached syntax and decoration state up to date
/// with the changes made since the last redraw.
///
/// Each buffer is done once however many windows show it, which is what the two
/// `display_tick` stamps are for.
fn update_buffer_state(redr_type: c_int, hl_changed: bool) {
    for wp in winlayer::windows() {
        if skips_redraw(wp) {
            continue;
        }
        update_window_hl(wp, redr_type >= UPD_NOT_VALID || hl_changed);

        let buf = wp.buffer();
        if !buf.b_mod_set() {
            continue;
        }
        if buf.b_mod_tick_syn() < display_tick.get() && syntax_present(wp) {
            syn_stack_apply_changes(buf);
            buf.set_b_mod_tick_syn(display_tick.get());
        }
        if buf.b_mod_tick_decor() < display_tick.get() {
            decor_providers_invoke_buf(buf);
            buf.set_b_mod_tick_decor(display_tick.get());
        }
    }
}

/// A hidden window is not redrawn, unless its grid was never allocated
/// (253378f86a).
fn skips_redraw(window: Win) -> bool {
    window.config_hide() && window.grid_alloc().is_allocated()
}

/// Redraw the parts of the screen that are marked for redraw.
///
/// Most code should not call this directly: [`redraw_later`] and
/// [`redraw_all_later`] mark what changed and the main loop gets here.
///
/// Answers `Err` when nothing was drawn -- the screen is not ready, redrawing
/// is disabled, or this is a recursive call.
pub fn update_screen() -> Result<(), Failed> {
    // The intro message is shown until something else claims the screen.
    static STILL_MAY_INTRO: GlobalCell<bool> = GlobalCell::new(true);

    if STILL_MAY_INTRO.get() && !may_show_intro() {
        if let Some(win) = winlayer::first_window() {
            win.redraw_later(UPD_NOT_VALID);
        }
        STILL_MAY_INTRO.set(false);
    }

    let is_stl_global = global_stl_height() > 0;

    // A VimResized autocommand can redraw in the middle of a resize, which
    // would bypass the checks in `screen_resize`.
    if RESIZING_AUTOCMD.get() || !default_grid_ref().is_allocated() {
        return Err(Failed);
    }

    // May have postponed updating diffs.
    if NEED_DIFF_REDRAW.get() {
        diff_redraw(true);
    }

    // Postpone redrawing when it's not needed and when called recursively.
    // Also at the hit-enter prompt, or with one deferred to the end of the
    // command: a redraw would clear the messages. Not without a UI, where
    // the prompt is never shown and would postpone redrawing for good.
    if !redrawing()
        || UPDATING_SCREEN.get()
        || cmdline_number_prompt()
        || STATE.get() == MODE_HITRETURN
        || STATE.get() == MODE_SETWSIZE
        || (MSG_SCROLLED.get() != 0
            && NEED_WAIT_RETURN.get()
            && NO_WAIT_RETURN.get() != 0
            && ui_active() != 0)
    {
        return Err(Failed);
    }

    // Inside a context switch the screen is drawn from the window the user
    // is really in.
    let real_curwin = crate::context::switch::ctx_saved_curwin().map(winlayer::graph::switch_to);

    let (redr_type, hl_changed) = begin_redraw(is_stl_global);
    draw_global_elements(redr_type);
    update_buffer_state(redr_type, hl_changed);

    // Top to bottom through the windows, redrawing the ones that need it.
    let mut did_one = false;
    SearchHl::current().forget_regprog();

    for wp in winlayer::windows() {
        if skips_redraw(wp) {
            // The current window's status is still the global status line.
            if wp == Win::current() && is_stl_global {
                win_redr_status(wp);
            }
            wp.set_w_redr_type(0);
            continue;
        }
        if wp.w_redr_type() == UPD_CLEAR && wp.w_floating() && wp.grid_alloc().is_allocated() {
            wp.grid_alloc().invalidate();
            wp.set_w_redr_type(UPD_NOT_VALID);
        }

        win_check_ns_hl(Some(wp));
        win_grid_alloc(wp);

        if wp.w_redr_border() || wp.w_redr_type() >= UPD_NOT_VALID {
            let hl_attr = wp.w_ns_hl_attr().map(GlobalCell::get);
            grid_draw_border(
                wp.grid_alloc(),
                &wp.read().w_config,
                Some(wp.w_border_adj()),
                number_as_int(wp.wo_winbl()),
                hl_attr.as_ref().map(|table| &table[..]),
                wp.w_hl_attr_normal(),
            );
        }

        if wp.w_redr_type() != 0 {
            if !did_one {
                did_one = true;
                start_search_hl();
            }
            win_update(wp);
        }

        // The status line and window bar go after the window, to minimise
        // cursor movement.
        if wp.w_redr_status() {
            win_redr_winbar(wp);
            win_redr_status(wp);
        }
    }

    // Separator connectors go after every window update, so that a
    // connector is never overwritten by a neighbour's separator.
    if did_one {
        for wp in winlayer::windows() {
            draw_sep_connectors_win(wp);
        }
    }

    end_search_hl();

    if pum_drawn() && MUST_REDRAW_PUM.get() {
        win_check_ns_hl(Win::current_or_none());
        pum_redraw();
    } else if STATE.get() & MODE_CMDLINE != 0 {
        pum_check_clear();
    }

    win_check_ns_hl(None);

    // Reset `b_mod_set`. Going through the windows is probably faster than
    // going through every buffer.
    for wp in winlayer::windows() {
        wp.w_buffer().set_b_mod_set(false);
    }

    UPDATING_SCREEN.set(false);

    if NEED_MAKETITLE.get() {
        maketitle();
    }

    // Last, because scrolling may mess the command line up.
    if CLEAR_CMDLINE.get() || REDRAW_CMDLINE.get() || REDRAW_MODE.get() {
        showmode();
    }

    if STILL_MAY_INTRO.get() {
        intro_message(false);
    }
    repeat_message();

    decor_providers_invoke_end();

    // Either the cmdline was cleared, not drawn, or the mode was drawn last.
    // This does not necessarily overwrite an external cmdline.
    if !ui_has(UI_CMDLINE) {
        CMDLINE_WAS_LAST_DRAWN.set(false);
    }
    if let Some(saved) = real_curwin {
        saved.restore();
    }
    Ok(())
}

/// Take the pending redraw type, mark the redraw as started and bring the
/// default grid to where the windows can be drawn on it: the scrolled
/// messages taken back, a CLEAR done (after which the type is
/// UPD_NOT_VALID), the message area cleared. Answers the type the rest of
/// [`update_screen`] works to and whether the highlights changed.
fn begin_redraw(is_stl_global: bool) -> (c_int, bool) {
    let mut redr_type = MUST_REDRAW.get();
    // Reset now, so that a redraw asked for while redrawing -- by
    // asynchronous scrolling, by `update_topline` in `win_update`, or by a
    // decoration provider -- happens later rather than being lost.
    MUST_REDRAW.set(0);

    UPDATING_SCREEN.set(true);
    display_tick.set(display_tick.get().wrapping_add(1));

    // Glyph cache full, very rare. The screen buffers cannot be compared
    // against their previous contents after this, so it has to be a CLEAR.
    if schar_cache_clear_if_full() {
        redr_type = redr_type.max(UPD_CLEAR);
    }

    // Tricky: other code can reset `MSG_SCROLLED` behind our back, so this
    // is bookkept separately.
    if MSG_DID_SCROLL.get() {
        MSG_DID_SCROLL.set(false);
        MSG_SCROLLED_AT_FLUSH.set(0);
    }

    if redr_type >= UPD_CLEAR || !default_grid_ref().valid() {
        ui_comp_set_screen_valid(false);
    }

    if MSG_SCROLLED.get() != 0 || MSG_GRID_INVALID.get() {
        restore_scrolled_messages(redr_type, is_stl_global);
    }

    win_ui_flush(true);

    // `CMDLINE_ROW` may have been moved temporarily.
    compute_cmdrow();

    let mut hl_changed = false;
    if NEED_HIGHLIGHT_CHANGED.get() {
        highlight_changed();
        hl_changed = true;
    }

    if redr_type == UPD_CLEAR {
        // Resets `CLEAR_CMDLINE` and sets UPD_NOT_VALID on every window.
        screenclear();
        cmdline_screen_cleared();
        if ui_has(UI_MESSAGES) {
            ui_call_msg_clear();
        }
        redr_type = UPD_NOT_VALID;
        // `MUST_REDRAW` may have been set indirectly; avoid another redraw.
        MUST_REDRAW.set(0);
    } else if !default_grid_ref().valid() {
        default_grid_ref().revalidate();
    }

    // May need to clear space on the default grid for the message area.
    if redr_type == UPD_NOT_VALID && CLEAR_CMDLINE.get() && !ui_has(UI_MESSAGES) {
        grid_clear(
            default_gridview(),
            ROWS.get() - number_as_int(p_ch()),
            ROWS.get(),
            0,
            COLUMNS.get(),
            0,
        );
    }

    ui_comp_set_screen_valid(true);
    (redr_type, hl_changed)
}

/// Start the decoration providers and draw what belongs to no window: the
/// current window's redraw type settled first, then the tab line.
fn draw_global_elements(redr_type: c_int) {
    decor_providers_start();

    // The "start" callback may have changed highlights used by the global
    // elements.
    if win_check_ns_hl(None) {
        REDRAW_CMDLINE.set(true);
        REDRAW_TABLINE.set(true);
    }

    if CLEAR_CMDLINE.get() {
        msg_check_for_delay(false);
    }

    // Force a redraw when the width of the number column changed.
    //
    // Upstream special-cases `curwin` here and says so in a comment; either
    // every window should be checked or none should. Reproduced.
    let wp = Win::current();
    // `number_width` is NOT pure -- it caches its answer in the window and
    // resets the 'statuscolumn' width estimate -- so it stays behind the
    // `w_redr_type` test, where upstream's `&&` puts it.
    if wp.w_redr_type() < UPD_NOT_VALID {
        let nrwidth = if wp.wo_nu() != 0
            || wp.wo_rnu() != 0
            || wp.read().w_onebuf_opt.wo_stc.first_byte() != 0
        {
            number_width(wp)
        } else {
            0
        };
        if wp.w_nrwidth() != nrwidth {
            wp.set_w_redr_type(UPD_NOT_VALID);
        }
    }

    if wp.w_redr_type() == UPD_INVERTED {
        // So the end of the Visual selection is right.
        update_curswant();
    }

    if REDRAW_TABLINE.get() || redr_type >= UPD_NOT_VALID {
        update_window_hl(Win::current(), redr_type >= UPD_NOT_VALID);
        for tp in winlayer::tabs() {
            if !tp.is_current()
                && let Some(w) = tp.current_window()
            {
                update_window_hl(w, redr_type >= UPD_NOT_VALID);
            }
        }
        draw_tabline();
    }
}

/// The search-highlight matcher the whole redraw shares: a name for the
/// `SCREEN_SEARCH_HL` cell, each method one short borrow of it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SearchHl;

impl SearchHl {
    /// The redraw's matcher.
    pub(crate) fn current() -> Self {
        SearchHl
    }

    /// Can the compiled `'hlsearch'` pattern match a line break? False when
    /// there is none.
    pub(crate) fn is_multiline(self) -> bool {
        SCREEN_SEARCH_HL.with(|hl| hl.rm.is_multiline())
    }

    /// Drop the compiled pattern, if there is one.
    pub(crate) fn forget_regprog(self) {
        let old = SCREEN_SEARCH_HL.with_mut(|hl| hl.rm.regprog.take());
        drop(old);
    }

    /// Bound the matching by `'redrawtime'`.
    fn set_time_limit(self, tm: ProfTime) {
        SCREEN_SEARCH_HL.with_mut(|hl| hl.tm = tm);
    }
}

/// Compile the `'hlsearch'` pattern for the redraw that is starting.
pub fn start_search_hl() {
    if !p_hls() || NO_HLSEARCH.get() {
        return;
    }
    end_search_hl(); // just in case it was not called before
    let hl = SearchHl::current();
    // Compiled outside the cell: the compile reports through the message
    // machinery, which must not find the cell borrowed.
    let mut rm = SCREEN_SEARCH_HL.with_mut(|hl| core::mem::take(&mut hl.rm));
    last_pat_prog(&mut rm);
    SCREEN_SEARCH_HL.with_mut(|hl| hl.rm = rm);
    // Bound the search by 'redrawtime'.
    hl.set_time_limit(profile_setlimit(p_rdt() as int64_t));
}

/// Free the compiled `'hlsearch'` pattern.
pub fn end_search_hl() {
    SearchHl::current().forget_regprog();
}

/// Put the terminal cursor where the cursor is in the current window.
pub fn setcursor() {
    setcursor_mayforce(Win::current(), false)
}

/// Put the terminal cursor where the cursor is in window `window`.
///
/// `force` positions it even when not redrawing.
pub fn setcursor_mayforce(window: Win, force: bool) {
    if !force && !redrawing() {
        return;
    }
    validate_cursor(window);

    let mut row = window.w_wrow();
    let mut col = window.w_wcol();
    if window.wo_rl() != 0 {
        // With 'rightleft' and the cursor on a double-width character, the
        // cursor goes on its leftmost column.
        let mut lines = window.buffer().lines();
        let line = lines.line(window.cursor().lnum());
        let cursor = line
            .get(usize::try_from(window.cursor().col()).unwrap_or(0)..)
            .unwrap_or_default();
        let cells = if c_cells_at(cursor) == 2
            && vim_isprintc(Codepoint::new(c_char_info(cursor, 0).value))
        {
            2
        } else {
            1
        };
        drop(line);
        col = window.w_view_width() - window.w_wcol() - cells;
    }

    // A window whose view is not resolved yet has no cursor to place.
    if window.w_grid().target.is_some() {
        let grid = grid_adjust(window.w_grid(), &mut row, &mut col);
        ui_grid_cursor_goto(grid.handle(), row, col);
    }
}

/// The width of window `window`'s fold column, given `col` columns are already
/// spoken for.
///
/// `'foldcolumn'` asks for a width; what it gets is bounded by the room left
/// beside the text, which must be at least one column ('winminwidth' of 0 still
/// leaves one for the current window).
pub fn compute_foldcolumn(window: Win, col: c_int) -> c_int {
    let fdc = win_fdccol_count(window);
    let min_width = if window.raw() == Win::current_raw() && p_wmw() == 0 {
        1
    } else {
        number_as_int(p_wmw())
    };
    fdc.min(window.w_view_width() - (col + min_width))
}

/// The width of window `window`'s `'number'`/`'relativenumber'` column.
///
/// Callers check whether either option is set; this only decides how wide the
/// column would be. The answer is cached against the line count it was computed
/// for, since it only changes when that crosses a power of ten.
pub fn number_width(window: Win) -> c_int {
    // With 'relativenumber' alone the largest number shown is the window
    // height (the cursor line shows "0"); otherwise it is the line count.
    let largest = if window.wo_rnu() != 0 && window.wo_nu() == 0 {
        LineNr::new(window.w_view_height())
    } else {
        window.w_buffer().line_count()
    };

    if largest == window.w_nrwidth_line_count() {
        return window.w_nrwidth_width();
    }
    window.set_w_nrwidth_line_count(largest);

    if window.read().w_onebuf_opt.wo_stc.first_byte() != 0 {
        // 'statuscolumn' draws the number itself, so all that is reserved
        // here is 'numberwidth'; the real width is re-estimated from the
        // expression's output.
        window.set_w_statuscol_line_count(LineNr::ZERO);
        window.set_w_nrwidth_width(
            c_int::from(window.wo_nu() != 0 || window.wo_rnu() != 0)
                * number_as_int(window.wo_nuw()),
        );
        return window.w_nrwidth_width();
    }

    // Digits in `largest`, at least one -- upstream's do-while, which
    // answers 1 for a line count of 0.
    let mut n = 0;
    let mut rest = largest.get();
    loop {
        rest /= 10;
        n += 1;
        if rest <= 0 {
            break;
        }
    }

    // 'numberwidth' is the minimal width plus one.
    n = n.max(number_as_int(window.wo_nuw()) - 1);

    // With `'signcolumn'` "number" and a sign to show, the number column
    // needs room for the two-cell sign text.
    if n < 2
        && buf_meta_total(window.buffer(), MT_META_SIGN_TEXT) != 0
        && window.w_minscwidth() == SCL_NUM
    {
        n = 2;
    }

    window.set_w_nrwidth_width(n);
    n
}

/// Whether the cursor line in window `window` may be concealed, per
/// `'concealcursor'`.
pub fn conceal_cursor_line(window: Win) -> bool {
    if window.read().w_onebuf_opt.wo_cocu.first_byte() == 0 {
        return false;
    }
    let mode = if get_real_state() & MODE_VISUAL != 0 {
        b'v'
    } else if STATE.get() & MODE_INSERT != 0 {
        b'i'
    } else if STATE.get() & MODE_NORMAL != 0 {
        b'n'
    } else if STATE.get() & MODE_CMDLINE != 0 {
        b'c'
    } else {
        return false;
    };
    window.read().w_onebuf_opt.wo_cocu.has_byte(mode)
}

/// Whether the cursor line of window `window` is drawn differently from any other.
///
/// When it is, moving the cursor within the window means redrawing both the old
/// cursor line and the new one.
pub fn win_cursorline_standout(window: Win) -> bool {
    window.wo_cul() != 0
        || (window == Win::current() && window.wo_cole() > 0 && !conceal_cursor_line(window))
}

/// Update `w_cursorline`, and answer the cursor line's fold info through
/// `foldinfo`.
///
/// On a closed fold the whole fold is the cursor line, so `w_cursorline` is
/// moved to its first line -- otherwise the fold would not be redrawn when the
/// cursor moves onto it.
pub fn win_update_cursorline(window: Win, foldinfo: &mut FoldInfo) {
    window.set_w_cursorline(if win_cursorline_standout(window) {
        window.cursor().lnum()
    } else {
        LineNr::ZERO
    });
    if window.wo_cul() != 0 {
        *foldinfo = fold_info(window, window.cursor().lnum());
        if foldinfo.fi_level != 0 && foldinfo.fi_lines > 0 {
            window.set_w_cursorline(foldinfo.fi_lnum);
        }
    }
}

pub const NO_SCREEN: ::core::ffi::c_int = 2 as ::core::ffi::c_int;
