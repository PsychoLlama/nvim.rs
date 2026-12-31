//! `jump_to_mouse()` -- turning a screen position into a buffer position.
//!
//! The other half of the mouse: given a row and column it finds the window,
//! decides whether the click landed in the text, the status line, a vertical
//! separator, the winbar, the sign or fold column or the tabline, scrolls the
//! window when a drag has left it, and moves the cursor to the character under
//! the pointer -- with `'virtualedit'`, folds, `'conceal'` and multibyte
//! widths all taken into account.  Its answer is the [`MouseHit`]
//! bitmask the caller branches on.
//!
//! The stages are [`classify`] (what the click landed on, recorded in the
//! statics the *next* call reads), then one of [`enter_window`] (the caller
//! may change focus) and [`drag_or_extend`] (it may not), and finally the
//! cursor move both of them fall through to.  C reaches the last two through
//! `goto retnomove` and `goto foldclick`.
//!
//! Original: `src/nvim/mouse.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::grid::DEFAULT_GRID_HANDLE;
use crate::types::{Key, Pos};
use core::ffi::c_int;

use super::*;
use crate::drawscreen::state::REDRAW_CMDLINE;
use crate::drawscreen::{UPD_INVERTED, UPD_VALID, redraw_curbuf_later};
use crate::global_cell::GlobalCell;
use crate::message::state::MSG_SILENT;
use crate::mouse::state::{
    MOUSE_COL, MOUSE_DRAGGING, MOUSE_PAST_BOTTOM, MOUSE_PAST_EOL, MOUSE_ROW,
};
use crate::r#move::WinValid;
use crate::normal::VISUAL_RESELECT;
use crate::normal::{
    end_visual_mode, may_start_select, set_visual_active, set_visual_anchor, visual_active,
};
use crate::option::vars::p_smd;

// What the last event that could move focus landed on.  A drag or a release
// must act on the *same* status line or separator the press did, so these
// outlive the call that set them -- which is also what makes `retnomove`
// answerable without looking at the screen again.
static STATUS_LINE_OFFSET: GlobalCell<c_int> = GlobalCell::new(0);
static SEP_LINE_OFFSET: GlobalCell<c_int> = GlobalCell::new(0);
static ON_STATUS_LINE: GlobalCell<bool> = GlobalCell::new(false);
static ON_SEP_LINE: GlobalCell<bool> = GlobalCell::new(false);
static ON_WINBAR: GlobalCell<bool> = GlobalCell::new(false);
static ON_STATUSCOL: GlobalCell<bool> = GlobalCell::new(false);
static PREV_ROW: GlobalCell<c_int> = GlobalCell::new(-1);
static PREV_COL: GlobalCell<c_int> = GlobalCell::new(-1);
/// Whether a drag was noticed, so that the release may still move focus.
static DID_DRAG: GlobalCell<c_int> = GlobalCell::new(0);

/// Move the cursor to the specified row and column on the screen.
/// Change current window if necessary. Returns an integer with the
/// `MouseHit::MOVED` bit set if the cursor has moved or unset otherwise.
///
/// The `MouseHit::FOLD_CLOSE` bit is set when clicked on the '-' in a fold column.
/// The `MouseHit::FOLD_OPEN` bit is set when clicked on the '+' in a fold column.
///
/// If flags has `MouseJump::FOCUS`, then the current window will not be changed, and
/// if the mouse is outside the window then the text will scroll, or if the
/// mouse was previously on a status line, then the status line may be dragged.
///
/// If flags has `MouseJump::MAY_VIS`, then Visual mode will be started before the
/// cursor is moved unless the cursor was on a status line or window bar.
/// This function returns one of `MouseHit::NONE`, `MouseHit::BUFFER`, `MouseHit::STATUS_LINE` or
/// `MouseHit::SEP_LINE` depending on where the cursor was clicked.
///
/// If flags has `MouseJump::MAY_STOP_VIS`, then Visual mode will be stopped, unless
/// the mouse is on the status line or window bar of the same window.
///
/// If flags has `MouseJump::DID_MOVE`, nothing is done if the mouse didn't move
/// since the last call.
///
/// If flags has `MouseJump::SETPOS`, nothing is done, only the current position is
/// remembered.
pub(crate) fn jump_to_mouse(
    mut flags: MouseJump,
    inclusive: Option<&mut bool>,
    which_button: c_int,
) -> MouseHit {
    let keep_focus = flags.has(MouseJump::FOCUS);

    MOUSE_PAST_BOTTOM.set(false);
    MOUSE_PAST_EOL.set(false);

    if flags.has(MouseJump::RELEASED) {
        // On button release we may change window focus if positioned on a
        // status line and no dragging happened.
        if DRAGWIN.get().is_some() && DID_DRAG.get() == 0 {
            flags -= MouseJump::FOCUS | MouseJump::DID_MOVE;
        }
        DRAGWIN.set(None);
        DID_DRAG.set(0);
    }

    if flags.has(MouseJump::DID_MOVE)
        && PREV_ROW.get() == MOUSE_ROW.get()
        && PREV_COL.get() == MOUSE_COL.get()
    {
        return no_move(flags);
    }

    PREV_ROW.set(MOUSE_ROW.get());
    PREV_COL.set(MOUSE_COL.get());

    if flags.has(MouseJump::SETPOS) {
        return no_move(flags);
    }

    let mut pos = MousePos::current();
    if pos.row < 0 || pos.col < 0 {
        return MouseHit::NONE; // check if it makes sense
    }

    // Find the window the row is in and adjust the position to be relative to
    // the top-left of the window inner area.
    let Some(win) = find_win_inner(&mut pos) else {
        return MouseHit::NONE;
    };
    let below_window = classify(pos, win);

    if keep_focus {
        // If we can't change focus, set row, col and grid back to absolute
        // values, since the values relative to the window are only used when
        // keep_focus is false.
        pos = MousePos::current();
    }

    let old_curwin = Win::current();
    let old_cursor = old_curwin.w_cursor();

    let mut resolved = None;
    let answered = if keep_focus {
        drag_or_extend(&mut pos, flags, which_button)
    } else {
        enter_window(
            &mut pos,
            win,
            flags,
            below_window,
            old_curwin,
            &mut resolved,
        )
    };
    if let Some(answer) = answered {
        return answer;
    }

    move_cursor_there(pos, flags, inclusive, old_curwin, old_cursor, resolved)
}

/// The `retnomove` arm: the pointer has not moved (or the caller only wanted
/// the position remembered), so answer from what the last event recorded.
fn no_move(flags: MouseJump) -> MouseHit {
    // Before moving the cursor for a left click which is NOT in a status
    // line, stop Visual mode.
    if STATUS_LINE_OFFSET.get() != 0 {
        return MouseHit::STATUS_LINE;
    }
    if SEP_LINE_OFFSET.get() != 0 {
        return MouseHit::SEP_LINE;
    }
    if ON_WINBAR.get() {
        return MouseHit::OTHER_WIN | MouseHit::WINBAR;
    }
    if ON_STATUSCOL.get() {
        return MouseHit::OTHER_WIN | MouseHit::STATUSCOL;
    }
    if flags.has(MouseJump::MAY_STOP_VIS) {
        stop_visual();
    }
    MouseHit::BUFFER
}

/// Leave Visual mode and delete the inversion.
fn stop_visual() {
    end_visual_mode();
    redraw_curbuf_later(UPD_INVERTED);
}

/// Record what the click landed on.  Answers whether it was at or below the
/// window's last text row.
///
/// The four `on_*` flags outlive the call: `retnomove` and the `keep_focus`
/// arms of a *later* drag or release read them back.
fn classify(pos: MousePos, win: Win) -> bool {
    let below_window =
        pos.grid == DEFAULT_GRID_HANDLE.get() && pos.row + win.w_winbar_height() >= win.w_height();
    ON_STATUS_LINE.set(below_window && pos.row + win.w_winbar_height() - win.w_height() + 1 == 1);
    ON_SEP_LINE.set(
        pos.grid == DEFAULT_GRID_HANDLE.get()
            && pos.col >= win.w_width()
            && pos.col - win.w_width() == 0,
    );
    // Columns outside the view are e.g. the vertical separator or a float
    // border.
    let in_view_col = pos.col >= 0 && pos.col < win.w_view_width();
    ON_WINBAR.set(in_view_col && pos.row < 0 && pos.row + win.w_winbar_height() >= 0);
    ON_STATUSCOL.set(
        in_view_col
            && pos.row >= 0
            && pos.row < win.w_view_height()
            && !win.statuscolumn_empty()
            && in_statuscolumn(pos, win),
    );

    // The rightmost character of the status line might be a vertical
    // separator character if there is no connecting window to the right.
    if ON_STATUS_LINE.get() && ON_SEP_LINE.get() {
        if win.status_line_connected() {
            ON_SEP_LINE.set(false);
        } else {
            ON_STATUS_LINE.set(false);
        }
    }

    below_window
}

/// Whether the column is inside the window's `'statuscolumn'`, which sits on
/// the right in a 'rightleft' window.
fn in_statuscolumn(pos: MousePos, win: Win) -> bool {
    if win.wo_rl() {
        pos.col >= win.w_view_width() - win.col_off()
    } else {
        pos.col < win.col_off()
    }
}

/// The path a press takes: work out what may be dragged, stop Visual mode when
/// the click leaves the selection, and move focus to the window that was hit.
///
/// Answers `Some` when the caller must not go on to move the cursor.  `None`
/// is C's fall-through to `foldclick`, which the `'statuscolumn'` arm reaches
/// by `goto` before any of this runs.
///
/// A click in the text is resolved to a buffer position into `resolved`
/// before Visual mode ends or the window is entered: either can change what
/// is concealed, and so where the click lands.
fn enter_window(
    pos: &mut MousePos,
    win: Win,
    flags: MouseJump,
    below_window: bool,
    old_curwin: Win,
    resolved: &mut Option<MouseResolved>,
) -> Option<MouseHit> {
    if ON_WINBAR.get() {
        return Some(MouseHit::OTHER_WIN | MouseHit::WINBAR);
    }
    if ON_STATUSCOL.get() {
        return None; // straight on to the fold click
    }

    let fdc = win.fdccol_count();
    DRAGWIN.set(None);

    // winpos and height may change in win_enter()!
    if below_window {
        // In (or below) status line
        STATUS_LINE_OFFSET.set(pos.row + win.w_winbar_height() - win.w_height() + 1);
        DRAGWIN.set(Some(win.id()));
    } else {
        STATUS_LINE_OFFSET.set(0);
    }

    if pos.grid == DEFAULT_GRID_HANDLE.get() && pos.col >= win.w_width() {
        // In separator line
        SEP_LINE_OFFSET.set(pos.col - win.w_width() + 1);
        DRAGWIN.set(Some(win.id()));
    } else {
        SEP_LINE_OFFSET.set(0);
    }

    // The rightmost character of the status line might be a vertical
    // separator character if there is no connecting window to the right.
    if STATUS_LINE_OFFSET.get() != 0 && SEP_LINE_OFFSET.get() != 0 {
        if win.status_line_connected() {
            SEP_LINE_OFFSET.set(0);
        } else {
            STATUS_LINE_OFFSET.set(0);
        }
    }

    // Before jumping to another buffer, or moving the cursor for a left
    // click, stop Visual mode.  `old_curwin` is still the current window here.
    let past_columns = if win.wo_rl() {
        pos.col < win.w_view_width() - fdc
    } else {
        pos.col >= fdc
    };
    let stop = visual_active()
        && (win.buffer() != old_curwin.buffer()
            || (STATUS_LINE_OFFSET.get() == 0
                && SEP_LINE_OFFSET.get() == 0
                && past_columns
                && flags.has(MouseJump::MAY_STOP_VIS)));
    if STATUS_LINE_OFFSET.get() == 0 && SEP_LINE_OFFSET.get() == 0 {
        let click = mouse_resolve(win, pos.row, pos.col);
        MOUSE_PAST_BOTTOM.set(click.past_bottom);
        *resolved = Some(click);
    }
    if stop {
        stop_visual();
    }

    // Only change window focus when not clicking on or dragging the status
    // line.  Do change focus when releasing the mouse button (MouseJump::FOCUS was
    // set above if we dragged first).
    if DRAGWIN.get().is_none() || flags.has(MouseJump::RELEASED) {
        win.enter(); // can make `win` invalid!
    }

    let curwin_now = Win::current();
    // Set topline, to be able to check for double click ourselves.
    if curwin_now != old_curwin {
        set_mouse_topline(curwin_now);
    }
    // Don't use start_arrow() if we're in the same window.
    let moved = MouseHit::MOVED.when(curwin_now != old_curwin);
    if STATUS_LINE_OFFSET.get() != 0 {
        // In (or below) status line
        return Some(MouseHit::STATUS_LINE | moved);
    }
    if SEP_LINE_OFFSET.get() != 0 {
        return Some(MouseHit::SEP_LINE | moved);
    }
    None
}

/// The path a drag or a release takes, and a right click: the caller keeps its
/// window, so the event either resizes a window or scrolls the current one.
fn drag_or_extend(pos: &mut MousePos, flags: MouseJump, which_button: c_int) -> Option<MouseHit> {
    if STATUS_LINE_OFFSET.get() != 0 {
        // The window may have closed since the press: a drag of nothing.
        if which_button == MOUSE_LEFT
            && let Some(win) = DRAGWIN.get().and_then(WinId::get)
        {
            // Drag the status line.
            let count = pos.row - win.w_winrow() - win.w_height() + 1 - STATUS_LINE_OFFSET.get();
            win.drag_status_line(count);
            DID_DRAG.set(DID_DRAG.get() | count);
        }
        return Some(MouseHit::STATUS_LINE); // Cursor didn't move
    }
    if SEP_LINE_OFFSET.get() != 0 && which_button == MOUSE_LEFT {
        if let Some(win) = DRAGWIN.get().and_then(WinId::get) {
            // Drag the separator column.
            let count = pos.col - win.w_wincol() - win.w_width() + 1 - SEP_LINE_OFFSET.get();
            win.drag_sep_line(count);
            DID_DRAG.set(DID_DRAG.get() | count);
        }
        return Some(MouseHit::SEP_LINE); // Cursor didn't move
    }
    if ON_STATUS_LINE.get() && which_button == MOUSE_RIGHT {
        return Some(MouseHit::STATUS_LINE);
    }
    if ON_WINBAR.get() && which_button == MOUSE_RIGHT {
        // After a click on the window bar don't start Visual mode.
        return Some(MouseHit::OTHER_WIN | MouseHit::WINBAR);
    }
    if ON_STATUSCOL.get() && which_button == MOUSE_RIGHT {
        // After a click on the status column don't start Visual mode.
        return Some(MouseHit::OTHER_WIN | MouseHit::STATUSCOL);
    }

    // Before moving the cursor for a left click, stop Visual mode.
    if flags.has(MouseJump::MAY_STOP_VIS) {
        stop_visual();
    }

    let win = Win::current();
    if pos.grid == 0 {
        pos.row -= win.grid_alloc().comp_row() + win.w_grid().row_offset;
        pos.col -= win.grid_alloc().comp_col() + win.w_grid().col_offset;
    } else if pos.grid != DEFAULT_GRID_HANDLE.get() {
        pos.row -= win.w_grid().row_offset;
        pos.col -= win.w_grid().col_offset;
    }

    // When clicking beyond the end of the window, scroll the screen.
    // Scroll by however many rows outside the window we are.
    if pos.row < 0 {
        scroll_back(win, pos.row);
        pos.row = 0;
    } else if pos.row >= win.w_view_height() {
        scroll_forward(win, pos.row);
        pos.row = win.w_view_height() - 1;
    } else if pos.row == 0
        && MOUSE_DRAGGING.get() > 0
        && win.cursor().lnum() == win.buffer().line_count()
        && win.cursor().lnum() == win.w_topline()
    {
        // When dragging the mouse, while the text has been scrolled up as far
        // as it goes, moving the mouse in the top line should scroll the text
        // down (done later when recomputing w_topline).
        win.set_w_valid(win.w_valid().without(WinValid::TOPLINE));
    }

    None
}

/// Scroll back until the row `row` screen lines above the window is on screen.
fn scroll_back(win: Win, row: c_int) {
    let mut count = 0;
    let mut first = true;
    while win.w_topline() > LineNr::ONE {
        if win.w_topfill() < win.fill_above(win.w_topline()) {
            count += 1;
        } else {
            count += win.plines(win.w_topline() - 1, true);
        }
        if !first && count > -row {
            break;
        }
        first = false;
        if let Some(fold_start) = win.fold_first(win.w_topline()) {
            win.set_w_topline(fold_start);
        }
        if win.w_topfill() < win.fill_above(win.w_topline()) {
            win.set_w_topfill(win.w_topfill() + 1);
        } else {
            win.set_w_topline(win.w_topline() - 1);
            win.set_w_topfill(0);
        }
    }
    win.check_topfill(false);
    win.set_w_valid(
        win.w_valid()
            .without(WinValid::WROW | WinValid::CROW | WinValid::BOTLINE | WinValid::BOTLINE_AP),
    );
    win.redraw_later(UPD_VALID);
}

/// Scroll forward until row `row` -- which is at or below the window's last
/// text row -- is on screen.
fn scroll_forward(win: Win, row: c_int) {
    let last_line = win.buffer().line_count();
    let mut count = 0;
    let mut first = true;
    while win.w_topline() < last_line {
        if win.w_topfill() > 0 {
            count += 1;
        } else {
            count += win.plines(win.w_topline(), true);
        }
        if !first && count > row - win.w_view_height() + 1 {
            break;
        }
        first = false;

        if win.w_topfill() > 0 {
            win.set_w_topfill(win.w_topfill() - 1);
        } else {
            let (folded, _, fold_end) = win.fold_span(win.w_topline());
            win.set_w_topline(fold_end);
            if folded && fold_end == last_line {
                break;
            }
            win.set_w_topline(win.w_topline() + 1);
            win.set_w_topfill(win.fill_above(win.w_topline()));
        }
    }
    win.check_topfill(false);
    win.redraw_later(UPD_VALID);
    win.set_w_valid(
        win.w_valid()
            .without(WinValid::WROW | WinValid::CROW | WinValid::BOTLINE | WinValid::BOTLINE_AP),
    );
}

/// C's `foldclick:` tail, which both paths above fall into: read the fold
/// markers off the drawn screen, turn the screen position into a buffer
/// position and put the cursor there.
fn move_cursor_there(
    pos: MousePos,
    flags: MouseJump,
    inclusive: Option<&mut bool>,
    old_curwin: Win,
    old_cursor: Pos,
    resolved: Option<MouseResolved>,
) -> MouseHit {
    let win = Win::current();
    // Compute the position in the buffer line from the position on the
    // screen, unless it was resolved before entering the window and the
    // autocommands of entering it neither switched windows nor deleted the
    // line.
    let click = match resolved {
        Some(click) if click.win == win && click.lnum <= win.buffer().line_count() => click,
        _ => {
            let click = mouse_resolve(win, pos.row, pos.col);
            MOUSE_PAST_BOTTOM.set(click.past_bottom);
            click
        }
    };
    let mouse_fold_flags = click.fold_flags;
    win.cursor().set_lnum(click.lnum);

    // Start Visual mode before coladvance(), for when 'sel' != "old"
    if flags.has(MouseJump::MAY_VIS) && !visual_active() {
        set_visual_anchor(old_cursor);
        set_visual_active(true);
        VISUAL_RESELECT.set(1);
        // If 'selectmode' contains "mouse", start Select mode.
        may_start_select(Key::ascii(b'o'));
        setmouse();

        if p_smd() && MSG_SILENT.get() == 0 {
            REDRAW_CMDLINE.set(true); // show visual mode later
        }
    }

    let col = click.vcol;
    win.set_w_curswant(col);
    win.set_w_set_curswant(false); // May still have been true
    let past_eol = !win.coladvance(col);
    if let Some(inclusive) = inclusive {
        *inclusive = past_eol;
    }
    if past_eol {
        // Mouse click beyond end of line.
        MOUSE_PAST_EOL.set(true);
    }

    let mut hit = if ON_STATUSCOL.get() {
        MouseHit::OTHER_WIN | MouseHit::STATUSCOL
    } else {
        MouseHit::BUFFER
    };
    if win != old_curwin
        || win.cursor().lnum() != old_cursor.lnum
        || win.cursor().col() != old_cursor.col
    {
        hit |= MouseHit::MOVED; // Cursor has moved
    }

    hit | mouse_fold_flags
}
