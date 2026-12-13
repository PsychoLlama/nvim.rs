//! Whole-page movement and `'cursorbind'` -- `pagescroll()` and
//! `do_check_cursorbind()`.
//!
//! [`pagescroll`] is CTRL-F/CTRL-B and the `'smoothscroll'`-aware half-page
//! forms: a page is a window's worth of *screen* lines, so it walks folds and
//! wrapped lines rather than counting buffer lines.
//! [`do_check_cursorbind`] propagates the cursor to every other
//! `'cursorbind'` window, which is a movement decision made once per command
//! rather than per window.
//!
//! Original: `src/nvim/move.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::types::Key;
use crate::winlayer::WinId;
use core::ffi::c_int;

use super::*;
use crate::buffer::buf_get_changedtick;
use crate::cursor::check_cursor;
use crate::diff::diff_get_corresponding_line;
use crate::drawscreen::UPD_VALID;
use crate::global_cell::GlobalCell;
use crate::input::beep_flush;
use crate::insert::{BeginlineOpts, beginline, cursor_down_inner, cursor_up_inner};
use crate::mbyte::mb_adjust_cursor;
use crate::narrow::number_as_int;
use crate::normal::defs::CmdArg;
use crate::normal::{
    nv_g_home_m_cmd, nv_screengo, set_visual_active, set_visual_select, visual_active,
    visual_select, with_scratch_cmd,
};
use crate::ops::Op;
use crate::option::vars::{p_sol, p_window};
use crate::pos::equalpos;
use crate::search::FORWARD;
use crate::state::mode::RESTART_EDIT;
use crate::types::{ColNr, Direction, Handle, LineNr, OptInt, Pos, VarNumber};
use crate::ui::state::ROWS;
use crate::winlayer::graph::{FIRSTWIN, LASTWIN};
use crate::winlayer::{Buf, Win, windows};

/// What `pagescroll` measured before it scrolled: the buffer's length, and
/// the cursor position a half-page scroll puts back before moving it itself.
#[derive(Clone, Copy, Debug)]
struct Saved {
    buflen: LineNr,
    cursor: Pos,
    curswant: ColNr,
}

/// Move the screen `count` (half) pages backwards (`dir` is `BACKWARD`) or
/// forwards (`FORWARD`) and update the screen, moving the cursor with it and
/// -- for the half-page CTRL-D/CTRL-U -- not revealing lines past the end of
/// the buffer. Answers whether the viewport or the cursor moved.
pub fn pagescroll(dir: Direction, count: c_int, half: bool) -> bool {
    let win = Win::current();
    let saved = Saved {
        buflen: win.buffer().line_count(),
        cursor: win.w_cursor(),
        curswant: win.w_curswant(),
    };
    // One operator and one command, shared by both arms as upstream shares
    // them: `nv_screengo()` fills in the operator that `nv_g_home_m_cmd()`
    // reads back through the command.
    with_scratch_cmd(|cmd_arg| pagescroll_with(cmd_arg, win, dir, count, half, saved))
}

/// [`pagescroll`] with the command it shares between its arms. Answers
/// whether the viewport or the cursor moved.
fn pagescroll_with(
    cmd_arg: &mut CmdArg,
    win: Win,
    dir: Direction,
    count: c_int,
    half: bool,
    saved: Saved,
) -> bool {
    let mut did_move = if half {
        half_page(win, dir, count, saved, cmd_arg.op())
    } else {
        whole_page(win, dir, count)
    };

    if win.scrolloff() > 0 {
        win.cursor_correct();
    }
    // Move the cursor to the first line of a closed fold.
    win.fold_adjust_cursor();

    did_move = did_move
        || saved.cursor.col != win.cursor().col()
        || saved.cursor.lnum != win.cursor().lnum();

    // An error when neither the viewport nor the cursor changed.
    if !did_move {
        beep_flush();
    } else if win.wo_sms() == 0 {
        beginline(BeginlineOpts::SOL | BeginlineOpts::FIX);
    } else if p_sol() {
        nv_g_home_m_cmd(cmd_arg);
    }
    did_move
}

/// CTRL-D/CTRL-U: scroll 'scroll' screen lines without revealing lines past
/// the end of the buffer, and move the cursor by as many screen lines.
fn half_page(win: Win, dir: Direction, count: c_int, saved: Saved, op: Op) -> bool {
    // Scroll [count], 'scroll', or the window height in lines.
    let mut count = count;
    if count != 0 {
        win.set_wo_scr(OptInt::from(win.w_view_height().min(count)));
    }
    count = win.w_view_height().min(number_as_int(win.wo_scr()));

    let mut curscount = count;
    // Adjust the count so as not to reveal lines past the end of the buffer.
    if dir == FORWARD
        && (win.w_topline() + win.w_view_height() + count > saved.buflen || win.lines_concealed())
    {
        let mut n = win.corrected_plines(win.w_topline(), false).0;
        if n - count < win.w_view_height() && win.w_topline() < saved.buflen {
            n += win.plines_range(
                win.w_topline() + 1,
                saved.buflen,
                win.w_view_height() + count,
            );
        }
        if n < win.w_view_height() + count {
            count = n - win.w_view_height();
        }
    }

    // (Try to) scroll the window unless already at the end of the buffer.
    let mut did_move = false;
    if count > 0 {
        did_move = scroll_with_sms(win, dir, count, &mut curscount);
        win.cursor().set_lnum(saved.cursor.lnum);
        win.cursor().set_col(saved.cursor.col);
        win.set_w_curswant(saved.curswant);
    }

    // Move the cursor by the same number of screen lines, skipping over
    // concealed lines as those were not counted in `curscount` either.
    if win.wo_wrap() != 0 {
        nv_screengo(op, dir, curscount, true);
    } else if dir == FORWARD {
        cursor_down_inner(win, curscount, true);
    } else {
        cursor_up_inner(win, curscount, true);
    }
    did_move
}

/// CTRL-F/CTRL-B: scroll `count` times 'window' or the window height in
/// lines, and put the cursor at the top or bottom of the new view.
fn whole_page(win: Win, dir: Direction, count: c_int) -> bool {
    // With a single window and a 'window' smaller than the screen, that is
    // the page; otherwise a page is the window less its overlap.
    let page = if FIRSTWIN.get() == LASTWIN.get()
        && p_window() > 0
        && p_window() < OptInt::from(ROWS.get() - 1)
    {
        (number_as_int(p_window()) - 2).max(1)
    } else {
        get_scroll_overlap(win, dir)
    };
    // `scroll_with_sms` corrects the count it was given, which upstream
    // aliases with the count itself here. A count of pages past `int`
    // lines (`999999999<C-f>`) scrolls as far as `int` does: to the end.
    let mut count = count.saturating_mul(page);
    let did_move = scroll_with_sms(win, dir, count, &mut count);

    if did_move {
        // Place the cursor at the top or bottom of the window.
        win.validate_botline();
        let lnum = if dir == FORWARD {
            win.w_topline()
        } else {
            win.w_botline() - 1
        };
        // In silent Ex mode `w_botline - 1` may be 0, but the cursor's line
        // number has to be at least 1.
        win.cursor().set_lnum(lnum.max(LineNr::ONE));
    }
    did_move
}

/// Give every 'cursorbind' window in this tab page the current window's cursor
/// position, adjusted for 'diff' where the two buffers disagree.
pub fn do_check_cursorbind() {
    /// The window, buffer, text state and cursor the last check saw.
    type Seen = (Option<WinId>, Option<Handle>, VarNumber, Pos);
    static PREV: GlobalCell<Seen> = GlobalCell::new((None, None, 0, Pos::NOWHERE));

    // Nothing to do when the cursor didn't move and the text didn't change.
    // After a change the corresponding line in a diff may be different.
    let old_curwin = Win::current();
    let curbuf = Buf::current();
    let seen = (
        Some(old_curwin.id()),
        Some(curbuf.handle()),
        buf_get_changedtick(curbuf),
        old_curwin.w_cursor(),
    );
    let prev = PREV.get();
    if prev.0 == seen.0 && prev.1 == seen.1 && prev.2 == seen.2 && equalpos(prev.3, seen.3) {
        return;
    }
    PREV.set(seen);

    let cursor = old_curwin.w_cursor();
    let curswant = old_curwin.w_curswant();
    let set_curswant = old_curwin.w_set_curswant();
    let old_curbuf = Buf::current();
    let old_visual_select = visual_select();
    let old_visual_active = visual_active();

    // Loop through the cursorbound windows.
    set_visual_active(false);
    set_visual_select(false);
    // Upstream asks the tab page for its window list, but the *current* tab
    // page's windows always hang off `FIRSTWIN` -- `tp_firstwin` is only
    // filled in when a tab page is left.
    for win in windows() {
        win.make_current();
        win.buffer().make_current();
        // Skip the original window, and the ones with 'nocursorbind'.
        if win != old_curwin && win.wo_crb() != 0 {
            win.cursor().set_lnum(if win.wo_diff() != 0 {
                diff_get_corresponding_line(old_curbuf, cursor.lnum)
            } else {
                cursor.lnum
            });
            win.cursor().set_col(cursor.col);
            win.cursor().set_coladd(cursor.coladd);
            win.set_w_curswant(curswant);
            win.set_w_set_curswant(set_curswant);

            // Make sure the cursor is in a valid position. `RESTART_EDIT` is
            // set for the duration so that it may sit beyond the end of line.
            let restart_edit_save = RESTART_EDIT.get();
            RESTART_EDIT.set(Key::from_raw(1));
            check_cursor(win);
            // Avoid a scroll here for the cursor position: 'scrollbind' is
            // more important.
            if win.wo_scb() == 0 {
                win.validate_cursor();
            }
            RESTART_EDIT.set(restart_edit_save);

            // Correct the cursor for a multi-byte character.
            mb_adjust_cursor();
            win.redraw_later(UPD_VALID);

            // Only scroll when 'scrollbind' has not done it already.
            if win.wo_scb() == 0 {
                win.update_topline();
            } else {
                // A later view query must not scroll an already bound view.
                win.check_cursor_moved();
                win.set_w_valid(win.w_valid() | WinValid::TOPLINE);
            }
            win.set_w_redr_status(true);
        }
    }

    set_visual_select(old_visual_select);
    set_visual_active(old_visual_active);
    old_curwin.make_current();
    old_curbuf.make_current();
}
