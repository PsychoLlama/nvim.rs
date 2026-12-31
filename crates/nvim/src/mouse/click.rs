//! What a click on a statusline, tabline or winbar item does --
//! `%@Func@` click definitions and the popup menu.
//!
//! [`call_click_def_func`] turns a recorded click definition back into a call:
//! it rebuilds the `<LeftMouse>`-style modifier prefix, the click count and the
//! mouse position the handler is documented to receive, and either switches or
//! closes a tab page or calls the user's function.  [`do_popup`] is the
//! `'mousemodel'=popup` right-click path, and [`get_fpos_of_mouse`] the
//! position lookup both of them and the `v:mouse_*` variables share.
//!
//! Original: `src/nvim/mouse.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::eval::typval::TV_INITIAL_VALUE;
use crate::window::global_stl_height;

use super::*;
use crate::cstr;
use crate::drawscreen::{UPD_INVERTED, UPD_VALID, redraw_curbuf_later, setcursor, update_screen};
use crate::eval::call_vim_function;
use crate::eval::typval::tv_clear;
use crate::input::state::MOD_MASK;
use crate::menu::show_popupmenu;
use crate::mouse::state::{MOUSE_GRID, MOUSE_ROW};
use crate::normal::{visual_active, visual_anchor, visual_mode};
use crate::option::vars::p_ch;
use crate::plines::getvcol;
use crate::pos::ltoreq;
use crate::types::{OptInt, TypVal};
use crate::ui::state::ROWS;
use crate::ui::ui_flush;

/// Call the click definition function recorded for column `col` in
/// `click_defs`, for button `which_button`.
pub(crate) fn call_click_def_func(click_defs: ClickDefs, col: c_int, which_button: c_int) {
    let CellClick::Call { argument, .. } = click_defs.at(col) else {
        return;
    };
    let modifiers = modifier_letters(MOD_MASK.get());
    // Upstream builds these argument slots `VAR_FIXED`; an argument vector's
    // lock is never read, and with the lock on the slot there is none to set.
    // The two strings are copies the array owns and releases.
    let argv = [
        TypVal::Number(VarNumber::from(argument)),
        TypVal::Number(click_count(MOD_MASK.get())),
        TypVal::string_from(button_name(which_button).to_bytes()),
        TypVal::string_from(cstr::in_bytes(&modifiers).to_bytes()),
    ];
    let mut rettv = TV_INITIAL_VALUE;

    // A copy of the name, so the handler may redraw the line and replace
    // the definitions it was read from.
    if let Some(func) = click_defs.func_at(col) {
        let _ = call_vim_function(&func, &argv, &mut rettv);
    }
    tv_clear(&mut rettv);

    // Make sure next click does not register as drag when callback absorbs
    // the release event.
    GOT_CLICK.set(false);
}

/// Translate window coordinates to a buffer position without any side effects.
///
/// Returns `MouseHit::BUFFER` and sets `mpos` (zero-based column) when in the
/// current window's buffer text.
pub(crate) fn get_fpos_of_mouse(mpos: &mut Pos) -> MouseHit {
    fpos_of_mouse(mpos, false).0
}

/// [`get_fpos_of_mouse`] over any window, not just the current one; also
/// answers the window the mouse is over.
pub(crate) fn get_fpos_of_mouse_any(mpos: &mut Pos) -> (MouseHit, Option<Win>) {
    fpos_of_mouse(mpos, true)
}

/// Whether the mouse is on the global status line (`'laststatus'` 3).
pub(crate) fn mouse_in_global_stl() -> bool {
    let below_screen = OptInt::from(ROWS.get()) - p_ch();
    let row = OptInt::from(MOUSE_ROW.get());
    MOUSE_GRID.get() <= 1
        && row < below_screen
        && row >= below_screen - OptInt::from(global_stl_height())
}

fn fpos_of_mouse(mpos: &mut Pos, any_window: bool) -> (MouseHit, Option<Win>) {
    let mut pos = MousePos::current();
    if pos.row < 0 || pos.col < 0 {
        return (MouseHit::NONE, None); // check if it makes sense
    }

    // Find the window where the row is in.
    let Some(win) = find_win_inner(&mut pos) else {
        return (MouseHit::NONE, None);
    };
    let (winrow, wincol) = (pos.row, pos.col);
    // Columns outside the view are the vertical separator or a float border.
    let in_view_col = wincol >= 0 && wincol < win.w_view_width();

    // Compute the position in the buffer line from the position on the screen.
    let (lnum, below_buffer) = comp_pos(win, &mut pos.row, &mut pos.col);
    mpos.lnum = lnum;

    let flag = if !below_buffer
        && in_view_col
        && winrow >= 0
        && winrow < win.w_view_height()
        && !win.statuscolumn_empty()
        && win.in_statuscolumn(wincol)
    {
        MouseHit::STATUSCOL
    } else if winrow >= win.w_view_height() + win.w_status_height() {
        // Below the window (winpos and height may change in win_enter()!);
        // the global status line spans the whole screen.
        if mouse_in_global_stl() {
            MouseHit::STATUS_LINE
        } else {
            MouseHit::NONE
        }
    } else if winrow >= win.w_view_height() {
        MouseHit::STATUS_LINE // In window status line
    } else if in_view_col && winrow < 0 && winrow + win.w_winbar_height() >= 0 {
        MouseHit::WINBAR // In winbar
    } else if wincol >= win.w_view_width() {
        MouseHit::SEP_LINE // In vertical separator line
    } else if (!any_window && !win.is_current()) || below_buffer {
        MouseHit::NONE
    } else {
        (mpos.col, mpos.coladd) = vcol_to_col(win, mpos.lnum, ColNr::new(pos.col));
        MouseHit::BUFFER
    };
    (flag, Some(win))
}

/// Show the `'mousemodel'` popup menu, having first moved the cursor there if
/// the model asks for it and the click landed outside the selection.
pub(crate) fn do_popup(which_button: c_int, m_pos_flag: MouseHit, m_pos: Pos) -> MouseHit {
    // First set the cursor position before showing the popup menu.
    let mut hit = MouseHit::NONE;
    if mouse_model_popup_setpos() && leaves_selection(m_pos_flag, m_pos) {
        hit = jump_to_mouse(MouseJump::MAY_STOP_VIS, None, which_button);
        let redraw = if visual_active() {
            UPD_INVERTED
        } else {
            UPD_VALID
        };
        redraw_curbuf_later(redraw);
        let _ = update_screen();
        setcursor();
        ui_flush(); // Update before showing popup menu
    }

    show_popupmenu();
    GOT_CLICK.set(false); // ignore release events
    hit
}

/// Whether the click at `m_pos` is outside the Visual selection or the current
/// window, so that showing the popup menu should end Visual mode.
///
/// Upstream notes that this "might have false negative here".
fn leaves_selection(m_pos_flag: MouseHit, mut m_pos: Pos) -> bool {
    if !visual_active() {
        return true;
    }
    if m_pos_flag != MouseHit::BUFFER {
        return true;
    }

    let win = Win::current();
    let cursor = win.w_cursor();
    let visual = visual_anchor();

    if visual_mode().is_line() {
        return (cursor.lnum <= visual.lnum
            && (m_pos.lnum < cursor.lnum || visual.lnum < m_pos.lnum))
            || (visual.lnum < cursor.lnum
                && (m_pos.lnum < visual.lnum || cursor.lnum < m_pos.lnum));
    }
    if (ltoreq(cursor, visual) && (m_pos.is_before(cursor) || visual.is_before(m_pos)))
        || (visual.is_before(cursor) && (m_pos.is_before(visual) || cursor.is_before(m_pos)))
    {
        return true;
    }
    if visual_mode().is_block() {
        let (leftcol, rightcol) = vcols_between(win, cursor, visual);
        // The click's own virtual column, as the cursor would show it.
        m_pos.col = getvcol(win, &mut m_pos).1;
        return m_pos.col < leftcol || m_pos.col > rightcol;
    }
    false
}
