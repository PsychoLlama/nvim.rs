//! The info window and the selection that feeds it.
//!
//! [`pum_set_selected`] scrolls the menu to the new selection and, when
//! `'completeopt'` asks for it, fills a preview window (a split, or a
//! float under `popup`) with the item's `info` text.
//!
//! The float and the split are two different windows with two different
//! lifetimes: the float is found or created by `winfloat`'s preview helpers
//! and only hidden when it is not wanted, while the split is opened by
//! `prepare_tagpreview` and edited into a scratch buffer. Both end up in
//! [`pum_preview_set_text`].

#![forbid(unsafe_code)]

use super::*;
use crate::ex_cmds::EcmdFlags;
use crate::ex_cmds::newlnum;
use crate::guard::{Allow, Suppress};
use crate::message::emsg;
use crate::option::defs::OptionSetFlags;
use crate::optionstr::OptString;
use crate::types::{ColNr, WinKind};
use crate::winlayer::Win;
use crate::winlayer::{Buf, TabId, TabPage, WinId};

/// How tall a preview split starts out.
const PUM_PREVIEW_HEIGHT: c_int = 3;

/// The selected item's `info` text, if it has one.
///
/// Answers `None` for "nothing selected" as well; upstream reads
/// `PUM_ARRAY[PUM_SELECTED]` after testing only the lower bound, which is out
/// of range whenever a caller passes an index past the end. A copy: showing
/// it runs autocommands, which may replace the menu's rows.
fn pum_selected_info() -> Option<XString> {
    let selected = usize::try_from(PUM_SELECTED.get()).ok()?;
    pum_items().get(selected)?.pum_info.clone()
}

/// Fill `win`'s buffer with `info`, one buffer line per `\n`-separated line.
///
/// Answers the number of lines written and the widest of them in cells,
/// which is what the caller sizes the window with. A trailing empty line is
/// dropped; empty lines anywhere else are kept.
fn pum_preview_set_text(win: Win, info: &[u8]) -> (LineNr, c_int) {
    let buf = win.buffer();
    buf.set_b_p_ma(true);

    let mut line_count = 0usize;
    let mut max_width = 0;
    let mut parts = info.split(|&byte| byte == b'\n').peekable();
    while let Some(line) = parts.next() {
        // An empty line is only dropped when it is the last one.
        if line.is_empty() && parts.peek().is_none() {
            break;
        }

        // 'wrap' off while measuring: 'showbreak'/'linebreak' would
        // inflate the answer in a narrow window.
        let save_wrap = win.wo_wrap();
        win.set_wo_wrap(false);
        max_width = max_width.max(win_linetabsize(win, LineNr::ZERO, line, ColNr::MAX));
        win.set_wo_wrap(save_wrap);

        line_count += 1;
    }

    let lnum = LineNr::try_from(line_count).unwrap_or(LineNr::MAX);
    // The API splits the text the same way: a final NL ends the last line.
    let replacement = Object::string(ApiString::from_bytes(info));

    // Setting the lines is the editor's own doing, not a plugin's.
    let unlocked = Allow::text_changes();
    let set = nvim_buf_set_lines(0, buf.handle() as BufferHandle, 0, -1, false, replacement);
    drop(unlocked);
    if let Err(mut err) = set {
        emsg(err.message_or_empty());
        err.clear();
    }
    buf.set_b_p_ma(false);

    (lnum, max_width)
}

/// Place the floating info window beside the menu.
///
/// It goes to the right when the text fits there, otherwise to the left,
/// otherwise on whichever side has more room. Answers false — with the
/// window hidden — when neither side has enough space to be worth it.
fn pum_adjust_info_position(window: Win, width: c_int) -> bool {
    let border_width = pum_border_width();
    let col = PUM_COL.get() + PUM_WIDTH.get() + 1 + border_width.max(PUM_SCROLLBAR.get());
    // TODO(glepnir): support config align border by using completepopup
    // align menu
    let right_extra = COLUMNS.get() - col;
    let left_extra = PUM_COL.get() - 2;

    // TODO(glepnir): Replace the hardcoded value (10) with values from the
    // 'completepopup' width/height options.
    let max_extra = right_extra.max(left_extra);
    if max_extra < 10 {
        window.set_config_hide(true);
        return false;
    }

    if right_extra > width {
        window.set_config_width(width);
        window.set_config_col(f64::from(col - 1));
    } else if left_extra > width {
        window.set_config_width(width);
        window.set_config_col(f64::from(PUM_COL.get() - width - 1));
    } else {
        // Neither side fits the text; take the bigger one.
        window.set_config_width(max_extra);
        window.set_config_col(f64::from(if right_extra > left_extra {
            col - 1
        } else {
            PUM_COL.get() - max_extra - 1
        }));
    }

    window.set_config_anchor(0); // NW: align its top with the menu's top
    let count = window.w_buffer().line_count();
    window.set_w_view_width(window.config_width());
    window.set_config_height(plines_m_win(window, window.w_topline(), count, ROWS.get()));
    window.set_config_row(f64::from(PUM_ROW.get()));
    window.set_config_hide(false);
    win_config_float(window, window.config());
    true
}

/// Set the info text of the current item, for `nvim__complete_set`.
///
/// Answers the info window, or null when the menu is down, the item is not
/// the selected one, or there is no room for the window.
///
pub fn pum_set_info(selected: c_int, info: &[u8]) -> Option<Win> {
    if !PUM_IS_VISIBLE.get() || !compl_match_curr_select(selected) {
        return None;
    }
    block_autocmds();
    REDRAWING_DISABLED.set(REDRAWING_DISABLED.get() + 1);
    NO_U_SYNC.set(NO_U_SYNC.get() + 1);

    let wp = match win_float_find(WinKind::Info) {
        Some(wp) => wp,
        None => {
            // NOTE: a failure here leaves autocmds blocked and the two
            // counters raised, as upstream does.
            let fresh = win_float_special(false, true, WinKind::Info).ok()?;
            fresh.set_w_topline(LineNr::ONE);
            fresh.set_wo_wfb(true);
            fresh
        }
    };

    let (_lnum, max_info_width) = pum_preview_set_text(wp, info);
    NO_U_SYNC.set(NO_U_SYNC.get() - 1);
    REDRAWING_DISABLED.set(REDRAWING_DISABLED.get() - 1);
    redraw_later(wp, UPD_NOT_VALID);

    // `unblock_autocmds` has to run whichever way the placement went, so
    // the answer is settled before it rather than after -- as an id, since
    // the autocommands it lets through may close the window.
    let placed = pum_adjust_info_position(wp, max_info_width).then(|| wp.id());
    unblock_autocmds();
    placed.and_then(WinId::get)
}

/// Scroll the menu so that `PUM_SELECTED` is visible, with context around it.
///
/// A jump of more than a few items is treated as a PageUp/PageDown and
/// scrolls a whole page; a small step keeps three lines of context.
fn pum_scroll_to_selected() {
    let (selected, height, size) = (PUM_SELECTED.get(), PUM_HEIGHT.get(), PUM_SIZE.get());
    let scroll_offset = selected - height;
    let mut first = PUM_FIRST.get();

    if first > selected - 4 {
        // Scroll up towards the selection; a jump means a PageUp.
        if first > selected - 2 {
            first = (first - (height - 2)).max(0).min(selected);
        } else {
            first = selected;
        }
    } else if first < scroll_offset + 5 {
        // Scroll down towards the selection; a jump means a PageDown.
        if first < scroll_offset + 3 {
            first = (first + height - 2).max(scroll_offset + 1);
        } else {
            first = scroll_offset + 1;
        }
    }

    // A few lines of context around the selection, when the menu is tall
    // enough for any to fit.
    let context = (height / 2).min(3);
    if height > 2 {
        if first > selected - context {
            first = (selected - context).max(0);
        } else if first < selected + context - height + 1 {
            first = selected + context - height + 1;
        }
    }

    PUM_FIRST.set(first.min(size - height));
}

/// Whether `'completeopt'` wants an info window for this call.
///
/// Skipped when the screen is too short, when the placement is being redone
/// (`repeat` above 1), and — for the split, not the float — inside the
/// command-line window.
fn wants_info_window(cot_flags: c_uint, repeat: c_int) -> bool {
    ROWS.get() > 10
        && repeat <= 1
        && cot_flags & (OPT_COT_FLAG_PREVIEW | OPT_COT_FLAG_POPUP) != 0
        && !(cot_flags & OPT_COT_FLAG_PREVIEW != 0 && CMDWIN_BUF.get().is_some())
}

/// Open (or reuse) the preview window and put the item's `info` in it.
///
/// Answers whether a window was resized, which is what makes `pum_display`
/// redo the whole placement. Autocommands run from here, which is why `info`
/// is the caller's own copy.
fn pum_show_info(info: &[u8], repeat: c_int, use_float: bool, prev_selected: c_int) -> bool {
    let mut resized = false;
    // The identities, taken while both are live: opening the preview window
    // fires autocommands that can free either, which is what every
    // re-validation below asks about.
    let curwin_save = Win::current().id();
    let curtab_save = TabPage::current().id();

    if use_float {
        block_autocmds();
    }

    // A preview split is 3 lines by default, less if 'previewheight' is.
    G_DO_TAGPREVIEW.set(PUM_PREVIEW_HEIGHT);
    if p_pvh() > 0 && p_pvh() < OptInt::from(G_DO_TAGPREVIEW.get()) {
        G_DO_TAGPREVIEW.set(c_int::try_from(p_pvh()).unwrap_or(c_int::MAX));
    }
    let redraw_off = Suppress::redraw();
    // An autocommand that syncs undo here does weird things to the tree.
    let no_sync = Suppress::undo_sync();

    if !use_float {
        resized = prepare_tagpreview(false, false);
    } else {
        if let Some(wp) = win_float_find(WinKind::Info) {
            win_enter(wp, false);
        } else if win_float_special(true, true, WinKind::Info).is_ok() {
            resized = true;
        }
    }

    drop(no_sync);
    drop(redraw_off);
    G_DO_TAGPREVIEW.set(0);

    if Win::current().wo_pvw() || Win::current().w_kind() == WinKind::Info {
        let mut res = Ok(());
        if !resized
            && Buf::current().b_nwindows() == 1
            && Buf::current().read().name.is_unnamed()
            && buf_is_nofile(Buf::current_or_none())
            && Buf::current().read().b_p_bh.first_byte() == b'w'
        {
            // Already a "wipeout" buffer: just empty it.
            buf_clear();
        } else {
            let no_sync = Suppress::undo_sync();
            res = do_ecmd(None, None, None, None, newlnum::ONE, EcmdFlags::NONE, None);
            drop(no_sync);

            if res.is_ok() {
                // A new, empty, throwaway buffer.
                for (option, value) in [
                    (OPT_SWAPFILE, OptVal::Boolean(Some(false))),
                    (OPT_BUFLISTED, OptVal::Boolean(Some(false))),
                    (OPT_BUFTYPE, OptVal::static_string(c"nofile")),
                    (OPT_BUFHIDDEN, OptVal::static_string(c"wipe")),
                    (OPT_DIFF, OptVal::Boolean(Some(false))),
                ] {
                    set_option_value_give_err(option, value, OptionSetFlags::LOCAL);
                }
            }
        }

        if res.is_ok() {
            resized = pum_fill_info(info, repeat, use_float, prev_selected, resized, curwin_save);
            resized = pum_restore_window(curwin_save, curtab_save, resized);
        }
    }

    if use_float {
        unblock_autocmds();
    }
    resized
}

/// Put the info text in the window `pum_show_info` just entered -- the
/// current one, the preview window -- and size it.
fn pum_fill_info(
    info: &[u8],
    repeat: c_int,
    use_float: bool,
    prev_selected: c_int,
    mut resized: bool,
    curwin_save: WinId,
) -> bool {
    // `curwin_save` is the window completion started in and is re-validated.
    let (lnum, max_info_width) = pum_preview_set_text(Win::current(), info);

    // Grow a preview split to fit the text, up to 'previewheight'.
    if repeat == 0 && !use_float {
        let lnum = lnum.min(LineNr::try_from(p_pvh()).unwrap_or(LineNr::MAX));
        if LineNr::new(Win::current().w_height()) < lnum {
            win_setheight(lnum.get());
            resized = true;
        }
    }

    Buf::current().set_b_changed(false);
    Buf::current().set_b_p_ma(false);
    if PUM_SELECTED.get() != prev_selected {
        Win::current().set_w_topline(LineNr::ONE);
    } else if Win::current().w_topline() > Buf::current().line_count() {
        Win::current().set_w_topline(Buf::current().line_count());
    }
    Win::current().cursor().set_lnum(LineNr::ONE);
    Win::current().cursor().set_col(ColNr::ZERO);

    if use_float
        && !pum_adjust_info_position(Win::current(), max_info_width)
        && let Some(saved) = valid_win(curwin_save)
    {
        win_enter(saved, false);
    }
    resized
}

/// Go back to the window the completion started in, redrawing on the way.
///
/// Does nothing when opening the preview did not leave that window, which is
/// the float case once the float already existed.
fn pum_restore_window(curwin_save: WinId, curtab_save: TabId, resized: bool) -> bool {
    // Both identities are resolved to a live object before either is entered.
    let saved_tab = valid_tab(curtab_save);
    let left_window = Win::current_or_none().map(Win::id) != Some(curwin_save)
        && valid_win(curwin_save).is_some();
    let left_tab = TabPage::current_or_none().map(TabPage::id) != Some(curtab_save);
    if !left_window && !(left_tab && saved_tab.is_some()) {
        return resized;
    }
    if let Some(tp) = saved_tab.filter(|_| left_tab) {
        goto_tab(tp, false, false);
    }

    // On the first completion, with the preview window not resized, skip
    // its status line redraw.
    if ins_compl_active() && !resized {
        Win::current().set_w_redr_status(false);
    }

    Win::current().validate_cursor();
    redraw_later(Win::current(), UPD_SOME_VALID);

    // A resized preview window needs the buffer view updated, which only
    // happens in the window itself.
    if resized && let Some(saved) = valid_win(curwin_save) {
        let no_sync = Suppress::undo_sync();
        win_enter(saved, true);
        drop(no_sync);
        Win::current().update_topline();
    }

    // Draw the screen before the menu goes back on top of it, with the
    // status lines enabled again -- and as if no menu were drawn, so the
    // redraw does not take the menu's own cells for drawn.
    // TODO(bfredl): can simplify, get rid of the flag munging? or at
    // least eliminate the extra redraw before win_enter()?
    let save_pum_is_drawn = PUM_IS_DRAWN.get();
    let update_without_pum = || {
        PUM_IS_VISIBLE.set(false);
        PUM_IS_DRAWN.set(false);
        let _ = update_screen();
        PUM_IS_VISIBLE.set(true);
        PUM_IS_DRAWN.set(save_pum_is_drawn);
    };
    update_without_pum();

    if !resized && let Some(saved) = valid_win(curwin_save) {
        let _no_sync = Suppress::undo_sync();
        win_enter(saved, true);
    }

    // Autocommands may have changed it again.
    update_without_pum();
    resized
}

/// Select item `n`, scrolling the menu and updating the info window.
///
/// `repeat` counts how often `pum_display` has already redone the placement:
/// 0 opens the preview window normally, 1 opens it without setting its size,
/// 2 does not open it at all.
///
/// Answers true when a window was resized, so the caller must recompute the
/// menu's placement.
pub(crate) fn pum_set_selected(n: c_int, repeat: c_int) -> bool {
    let prev_selected = PUM_SELECTED.replace(n);
    let cot_flags = completeopt_flags();
    let use_float = cot_flags & OPT_COT_FLAG_POPUP != 0;
    let info = pum_selected_info();

    // Back to no selection, or to one with nothing to show: hide the
    // float rather than closing it, so the next item can reuse it.
    if use_float
        && info.is_none()
        && let Some(wp) = win_float_find(WinKind::Info)
    {
        wp.set_config_hide(true);
        win_config_float(wp, wp.config());
    }

    if PUM_SELECTED.get() < 0 || PUM_SELECTED.get() >= PUM_SIZE.get() {
        return false;
    }
    pum_scroll_to_selected();

    match info {
        Some(info) if wants_info_window(cot_flags, repeat) => {
            pum_show_info(&info, repeat, use_float, prev_selected)
        }
        _ => false,
    }
}
