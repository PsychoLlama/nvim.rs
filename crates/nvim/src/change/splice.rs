//! Who has to be told that lines changed, and what they are told.
//!
//! One splice -- lines `lnum`..`lnume` replaced, `xtra` lines net -- reaches
//! five audiences, and this file is the fan-out:
//!
//! | audience | reached by |
//! | --- | --- |
//! | the redraw area (`b_mod_*`) | [`changed_lines_redraw_buf`] |
//! | the modified flag and `b:changedtick` | [`changed`] |
//! | the `'.` mark, the change list, folds, 'cursorline' | [`changed_common`] |
//! | every window's `w_lines` display cache | [`changed_lines_invalidate_win`] |
//! | the extmark tree, the buffer-update RPC and Lua callbacks | the callers |
//!
//! The last row is why this family has no cheap test:
//! `lua/buffer_updates_spec` is its real gate, not any key-sequence sweep.
//! Every `buf_updates_send_changes` argument here is an *event payload*, and
//! getting one wrong is invisible to the buffer text.
//!
//! [`changed_bytes`] is the one-line case, [`changed_lines`] the general one,
//! and `appended_lines`/`deleted_lines` the two that also move marks. The
//! `_buf` suffix means "a buffer that may not be the current one" and the
//! `_mark` suffix "adjust the marks first".

#![forbid(unsafe_code)]

use crate::extmark::EXTMARK_NOOP;
use crate::extmark::EXTMARK_UNDO;
use crate::mark::JUMPLISTSIZE;
use crate::mark::defs::FileMark;
use crate::mcursor::mc_replaying;
use core::ffi::c_int;

use super::*;
use crate::ex_docmd::cmdmod_has;
use crate::memline::MlFlags;
use crate::normal::visual_active;
use crate::option::cpo_has;
use crate::option::defs::CpoFlag;
use crate::winlayer::{Buf, TabPage, Win, tab_windows, windows};

/// Resets `w_skipcol` if the topline is within `line1..=line2` and has
/// become so short that nothing would be visible, allowing for the
/// 'smoothscroll' `<<<` or 'listchars' "precedes" marker.
pub(crate) fn changed_topline_skipcol(window: Win, line1: LineNr, line2: LineNr) {
    if window.w_skipcol() > ColNr::ZERO
        && window.w_topline() >= line1
        && window.w_topline() <= line2
        && linetabsize_disp_eol(window, window.w_topline())
            <= (window.w_skipcol() + sms_marker_overlap(window, -1)).get()
    {
        window.set_w_skipcol(ColNr::ZERO);
    }
}

/// Drop the cached display information one window holds about the lines a
/// change covered, and shift what is below it by `xtra`.
pub(crate) fn changed_lines_invalidate_win(
    window: Win,
    lnum: LineNr,
    col: ColNr,
    mut lnume: LineNr,
    xtra: i32,
) {
    if window.cursor().lnum() <= lnum {
        let below =
            find_wl_entry(window, lnum).is_some_and(|entry| window.cursor().lnum() > entry.wl_lnum);
        if below {
            changed_line_abv_curs_win(window);
        }
    }
    if window.cursor().lnum() > lnum {
        changed_line_abv_curs_win(window);
    } else if window.cursor().lnum() == lnum && window.cursor().col() >= col {
        changed_cline_bef_curs(window);
    }
    if window.w_botline() >= lnum {
        if xtra < 0 {
            invalidate_botline_win(window);
        } else {
            approximate_botline_win(window);
        }
    }

    // Inline virtual text under 'wrap', and virtual lines, make the line
    // after the change part of it as far as the display cache goes.
    let widen =
        xtra < 0 && window.wo_wrap() != 0 && buf_meta_total(window.buffer(), MT_META_INLINE) != 0
            || xtra != 0 && buf_meta_total(window.buffer(), MT_META_LINES) != 0;
    if widen {
        lnume += 1;
    }

    let valid = usize::try_from(window.w_lines_valid()).unwrap_or(0);
    for (i, wl) in window.edit().w_lines[..valid].iter_mut().enumerate() {
        if !wl.wl_valid {
            continue;
        }
        if wl.wl_lnum >= lnum {
            // Index zero's wl_lnum is compared against w_topline, so it is
            // invalidated rather than shifted.
            if i == 0 || wl.wl_lnum < lnume {
                wl.wl_valid = false; // inside the change
            } else if xtra != 0 {
                wl.wl_lnum += xtra; // below the change
                wl.wl_foldend += xtra;
                wl.wl_lastlnum += xtra;
            }
        } else if wl.wl_lastlnum >= lnum {
            // The change is inside this run of folded or concealed lines.
            wl.wl_valid = false;
        }
    }
}

/// [`changed_lines_invalidate_win`] for every window displaying `buffer`.
///
pub fn changed_lines_invalidate_buf(
    buffer: Buf,
    lnum: LineNr,
    col: ColNr,
    lnume: LineNr,
    xtra: i32,
) {
    for wp in tab_windows() {
        if wp.w_buffer() == buffer {
            changed_lines_invalidate_win(wp, lnum, col, lnume, xtra);
        }
    }
}

/// Set the `'.` mark to the change, and (`changelist`) add it to the change
/// list unless it continues the last entry.
///
/// A new entry is only made for a new undo-able change (`b_new_change`), and
/// then only if it is far enough from the last one -- otherwise typing
/// `xxxxx` would fill the list. "Far enough" is a 'textwidth' away, or 79
/// columns when 'textwidth' is 0.
fn record_change_mark(buffer: Buf, lnum: LineNr, col: ColNr, changelist: bool) {
    // Only record the view if the changed line is on screen: a change can
    // be made outside the current window's view.
    let mut view = FileMarkView {
        topline_offset: MAXLNUM.get(),
        skipcol: ColNr::ZERO,
    };
    let win = Win::current();
    if win.w_buffer() == buffer && lnum >= win.w_topline() && lnum <= win.w_botline() {
        let at = win.w_cursor();
        view = mark_view_make(win, at);
    }

    // RESET_FMARK: the old mark's extra data goes with it.
    let handle = buffer.handle();
    let at = Pos {
        lnum,
        col,
        coladd: 0,
    };
    buffer.edit().b_last_change = FileMark::fresh(at, Some(handle), view);
    if !changelist {
        return;
    }

    if buffer.b_new_change() || buffer.b_changelistlen() == 0 {
        let add = if buffer.b_changelistlen() == 0 {
            true
        } else {
            let last = usize::try_from(buffer.b_changelistlen() - 1)
                .expect("a non-empty changelist has a last entry");
            let p = buffer.read().b_changelist[last].mark;
            if p.lnum != lnum {
                true
            } else {
                let mut cols = comp_textwidth(false);
                if cols == 0 {
                    cols = 79;
                }
                p.col + cols < col || col + cols < p.col
            }
        };
        if add {
            // The first of a new sequence of undo-able changes, far enough
            // from the last one to deserve its own entry.
            buffer.set_b_new_change(false);

            if buffer.b_changelistlen() == JUMPLISTSIZE {
                // The list is full: drop the oldest entry, and pull every
                // window's index back with it.
                buffer.set_b_changelistlen(JUMPLISTSIZE - 1);
                // Upstream `memmove`s the rest down and leaves the last
                // slot a copy of the one before it; rotating puts the
                // oldest there instead, and the new entry below overwrites
                // it either way.
                buffer.edit().b_changelist.rotate_left(1);
                for wp in tab_windows() {
                    if wp.w_buffer() == buffer && wp.w_changelistidx() > 0 {
                        wp.set_w_changelistidx(wp.w_changelistidx() - 1);
                    }
                }
            }
            // A window sitting at the end of the list stays at the end.
            for wp in tab_windows() {
                if wp.w_buffer() == buffer && wp.w_changelistidx() == buffer.b_changelistlen() {
                    wp.set_w_changelistidx(wp.w_changelistidx() + 1);
                }
            }
            buffer.set_b_changelistlen(buffer.b_changelistlen() + 1);
        }
    }
    // A plain copy: the mark was made just above and carries no extra data.
    let last = crate::mark::defs::SavedMark::of(&buffer.read().b_last_change).to_mark();
    let at = usize::try_from(buffer.b_changelistlen() - 1)
        .expect("the changelist has at least the entry just added");
    buffer.edit().b_changelist[at] = last;
    // The current window is always *after* the last change, so that `g,`
    // takes you back to it.
    let len = buffer.b_changelistlen();
    if Win::current().w_buffer() == buffer {
        Win::current().set_w_changelistidx(len);
    }
}

/// Bring one window's fold, scroll and cursor-line state up to date with a
/// change that covered `lnum`..`lnume` and moved what follows by `xtra`.
fn redraw_win_for_change(window: Win, mut lnum: LineNr, col: ColNr, lnume: LineNr, xtra: i32) {
    if !REDRAW_NOT_ALLOWED.get() && window.w_redr_type() < UPD_VALID {
        window.set_w_redr_type(UPD_VALID);
    }
    // Adding or removing lines invalidates a pending w_redraw_top/bot
    // range, so redraw everything instead.
    if xtra != 0 && window.w_redraw_top() != LineNr::ZERO {
        window.redraw_later(UPD_NOT_VALID);
    }

    let mut last = lnume + xtra - 1; // last line after the change

    if last < window.w_topline() {
        window.set_w_skipcol(ColNr::ZERO);
    }
    changed_topline_skipcol(window, lnum, lnume - 1);

    // Can't postpone the fold update: a following operator might work on
    // the whole fold, as `>>dd` does.
    fold_update(window, lnum, last);

    // The change may pull the lines above or below it into a fold, so widen
    // lnum/last to what might now be displayed differently. Setting
    // w_cline_folded here is the cheap way to keep it right when inserting
    // just above a closed fold.
    // Only `firstp` is asked for, and it is a local.
    let mut folded = window.has_folding_with(lnum, Some(&mut lnum), None, false, None);
    if window.cursor().lnum() == lnum {
        window.set_w_cline_folded(folded);
    }
    // As above, for `lastp`.
    folded = window.has_folding_with(last, None, Some(&mut last), false, None);
    if window.cursor().lnum() == last {
        window.set_w_cline_folded(folded);
    }

    changed_lines_invalidate_win(window, lnum, col, lnume, xtra);

    // Setting w_topline has side effects once the folds have changed --
    // especially when the buffer was changed in another window.
    if window.has_any_folding() {
        let top = window.w_topline();
        set_topline(window, top);
    }

    // 'relativenumber' always needs a redraw when lines came or went, even
    // if the cursor did not move.
    if window.wo_rnu() != 0 && xtra != 0 {
        window.set_w_last_cursor_lnum_rnu(LineNr::ZERO);
    }

    if window.wo_cul() != 0 && window.w_last_cursorline() >= lnum {
        if window.w_last_cursorline() < lnume {
            // 'cursorline' was inside the change: the loop above has
            // already invalidated it in w_lines[].
            window.set_w_last_cursorline(LineNr::ZERO);
        } else {
            // Below the change: shift it.
            window.set_w_last_cursorline(window.w_last_cursorline() + xtra);
        }
    }
}

/// Everything a change does besides marking the redraw area: the modified
/// flag, the diff windows, the `'.` mark and change list, and every window's
/// cached display state.
///
/// See [`changed_lines`] for the arguments.
fn changed_common(buffer: Buf, lnum: LineNr, col: ColNr, lnume: LineNr, xtra: i32) {
    changed(buffer);

    for win in windows() {
        if win.w_buffer() != buffer {
            continue;
        }
        if win.wo_diff() != 0 && diff_internal() != 0 {
            TabPage::current().set_tp_diff_update(1);
            diff_update_line(lnum);
        }
        // A changed line count invalidates the 'statusline' and
        // 'rulerformat' items that read it (`%P`, `%L`) in every window
        // on the buffer, not only the first one (8b6bdb79e6).
        if xtra != 0 {
            win.set_w_redr_status(true);
        }
    }

    if !cmdmod_has(CmdModFlags::KEEPJUMPS) {
        // A multicursor replay sets its cursor's own `'.`; the change list is
        // the primary's.
        record_change_mark(buffer, lnum, col, !mc_replaying());
    }

    if Win::current().w_buffer() == buffer && visual_active() {
        check_visual_pos();
    }

    for wp in tab_windows() {
        if wp.w_buffer() == buffer {
            redraw_win_for_change(wp, lnum, col, lnume, xtra);
        }
        if wp.is_current() && xtra != 0 && SEARCH_HL_HAS_CURSOR_LNUM.get() >= lnum {
            SEARCH_HL_HAS_CURSOR_LNUM.set(SEARCH_HL_HAS_CURSOR_LNUM.get() + xtra);
        }
    }

    // update_screen() works out what to redraw from b_mod_set / b_mod_*.
    set_must_redraw(UPD_VALID);

    // A change on the cursor line always triggers CursorMoved.
    let win = Win::current();
    if LAST_CURSORMOVED_WIN.get() == Some(win.id())
        && win.w_buffer() == buffer
        && lnum <= win.cursor().lnum()
        && lnume + xtra.abs() > win.cursor().lnum()
    {
        LAST_CURSORMOVED.set(LAST_CURSORMOVED.get().with_lnum(LineNr::ZERO));
    }
}

/// Changed bytes within a single line of the current buffer.
pub fn changed_bytes(lnum: LineNr, col: ColNr) {
    changed_lines_redraw_buf(Buf::current(), lnum, lnum + 1, 0);
    changed_common(Buf::current(), lnum, col, lnum + 1, 0);

    // Changing the end of a line can add or remove SpellCap on the start of
    // the next one, so schedule that line too -- but not when a `$` is
    // being displayed at the end of the changed text.
    let spell_next = spell_check_window(Win::current())
        && lnum < Buf::current().line_count()
        && !cpo_has(CpoFlag::DOLLAR);
    if spell_next {
        redraw_win_line(Win::current(), lnum + 1);
    }

    // Notify any channels that are watching.
    buf_updates_send_changes(Buf::current(), lnum, 1, 1);

    // Diff highlighting in the other diff windows may need updating too.
    if Win::current().wo_diff() != 0 {
        for wp in windows() {
            if wp.wo_diff() != 0 && !wp.is_current() {
                wp.redraw_later(UPD_VALID);
                let wlnum = diff_lnum_win(lnum, wp);
                if wlnum > LineNr::ZERO {
                    changed_lines_redraw_buf(wp.buffer(), wlnum, wlnum + 1, 0);
                }
            }
        }
    }
}

/// [`changed_bytes`], plus the extmark splice for the bytes that came and went.
pub fn inserted_bytes(lnum: LineNr, start_col: ColNr, old_col: c_int, new_col: c_int) {
    if CURBUF_SPLICE_PENDING.get() == 0 {
        let cb = Buf::current();
        extmark_splice_cols(
            cb,
            (lnum - 1).get(),
            start_col,
            ColNr::new(old_col),
            ColNr::new(new_col),
            EXTMARK_UNDO,
        );
    }
    changed_bytes(lnum, start_col);
}

/// `count` lines were appended below line `lnum` of `buffer`.
///
/// Call AFTER the change and after `mark_adjust()`.
pub fn appended_lines_buf(buffer: Buf, lnum: LineNr, count: i32) {
    changed_lines(buffer, lnum + 1, ColNr::ZERO, lnum + 1, count, true);
}

/// [`appended_lines_buf`] for the current buffer.
pub fn appended_lines(lnum: LineNr, count: i32) {
    appended_lines_buf(Buf::current(), lnum, count);
}

/// [`appended_lines`], adjusting the marks first.
pub fn appended_lines_mark(lnum: LineNr, count: c_int) {
    let max = MAXLNUM;
    let cb = Buf::current();
    mark_adjust(lnum + 1, max, count, 0, EXTMARK_UNDO);
    changed_lines(cb, lnum + 1, ColNr::ZERO, lnum + 1, count, true);
}

/// `count` lines were deleted at line `lnum` of `buffer`.
///
/// Call AFTER the change and after `mark_adjust()`.
pub fn deleted_lines_buf(buffer: Buf, lnum: LineNr, count: i32) {
    changed_lines(buffer, lnum, ColNr::ZERO, lnum + count, -count, true);
}

/// [`deleted_lines_buf`] for the current buffer.
pub fn deleted_lines(lnum: LineNr, count: i32) {
    deleted_lines_buf(Buf::current(), lnum, count);
}

/// [`deleted_lines`], adjusting the marks first.
///
/// Make sure the cursor is on a valid line before calling: a UI callback may
/// be triggered to display it.
pub fn deleted_lines_mark(lnum: LineNr, count: c_int) {
    let made_empty = count > 0 && Buf::current().ml_flags().has(MlFlags::EMPTY);
    let cb = Buf::current();
    let last = lnum + count - 1;
    let max = MAXLNUM;
    // Deleting the whole buffer implicitly adds one empty line back.
    let back = -count + i32::from(made_empty);
    mark_adjust(lnum, last, max.get(), -count, EXTMARK_NOOP);
    extmark_adjust(cb, lnum, last, max.get(), back, EXTMARK_UNDO);
    changed_lines(cb, lnum, ColNr::ZERO, lnum + count, -count, true);
}

/// Widen `buffer`'s pending redraw area (`b_mod_*`) to cover a change.
///
/// Consider also calling [`changed_lines_invalidate_buf`].
///
/// `lnum` is the first changed line, `lnume` the line below the last changed
/// one *before* the change, and `xtra` the net number of lines added
/// (negative when deleting).
///
pub fn changed_lines_redraw_buf(buffer: Buf, lnum: LineNr, mut lnume: LineNr, xtra: i32) {
    // A decoration whose mark moved has to be re-measured and redrawn at
    // wherever it moved to, so widen by one line; a virt_line mark may be
    // drawn two lines below, so a deletion widens by one more.
    if xtra != 0 && buffer.read().b_marktree.len() > 0 {
        let lines = buf_meta_total(buffer, MT_META_LINES);
        lnume += 1 + i32::from(xtra < 0 && lines != 0);
    }

    if buffer.b_mod_set() {
        // Widen to the maximum area that must be redisplayed.
        buffer.set_b_mod_top(buffer.b_mod_top().min(lnum));
        if lnum < buffer.b_mod_bot() {
            // Adjust the old bottom for the lines that came or went.
            buffer.set_b_mod_bot(buffer.b_mod_bot() + xtra);
            buffer.set_b_mod_bot(buffer.b_mod_bot().max(lnum));
        }
        buffer.set_b_mod_bot(buffer.b_mod_bot().max(lnume + xtra));
        buffer.set_b_mod_xlines(buffer.b_mod_xlines() + xtra);
    } else {
        buffer.set_b_mod_set(true);
        buffer.set_b_mod_top(lnum);
        buffer.set_b_mod_bot(lnume + xtra);
        buffer.set_b_mod_xlines(xtra);
    }
}

/// Lines of `buffer` changed.
///
/// Call AFTER the change and after `mark_adjust()`. `lnum` is the first line
/// that needs displaying, `lnume` the first line below the changed ones
/// *before* the change (so the two are equal when only inserting), and `xtra`
/// the net number of lines added.
///
/// `do_buf_event` exists for undo/redo, which call this and then bump
/// `b:changedtick` *again*; those callers send the `nvim_buf_lines_event`
/// themselves once they are done.
///
/// May trigger autocommands that reload `buffer`, so the caller must not go on
/// using it across this call without re-deriving it from its handle.
pub fn changed_lines(
    buffer: Buf,
    lnum: LineNr,
    col: ColNr,
    lnume: LineNr,
    xtra: i32,
    do_buf_event: bool,
) {
    changed_lines_redraw_buf(buffer, lnum, lnume, xtra);

    let diff_same_lines = xtra == 0
        && Win::current().wo_diff() != 0
        && Win::current().w_buffer() == buffer
        && diff_internal() == 0;
    if diff_same_lines {
        // With the line count unchanged, mark_adjust() is never called, so
        // the other diff buffers still have to be marked for display.
        for wp in windows() {
            if wp.wo_diff() != 0 && !wp.is_current() {
                wp.redraw_later(UPD_VALID);
                let wlnum = diff_lnum_win(lnum, wp);
                if wlnum > LineNr::ZERO {
                    let bot = wlnum + (lnume - lnum);
                    changed_lines_redraw_buf(wp.buffer(), wlnum, bot, 0);
                }
            }
        }
    }

    changed_common(buffer, lnum, col, lnume, xtra);

    if do_buf_event {
        let num_added = int64_t::from(lnume + xtra - lnum);
        let num_removed = int64_t::from(lnume - lnum);
        buf_updates_send_changes(buffer, lnum, num_added, num_removed);
    }
}
