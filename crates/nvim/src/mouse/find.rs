//! Which window, row and column a screen position names --
//! `mouse_find_win()` and `mouse_comp_pos()`.
//!
//! [`comp_pos`] converts a window-relative row into a buffer line, walking
//! wrapped lines, folds and diff filler; [`find_win_inner`] and
//! [`find_win_outer`] walk the frame tree for the window containing a
//! screen position (the outer form counts the status line and separator as
//! belonging to the window above/left of them); `find_grid_win` is the
//! `ext_multigrid` half that maps a grid handle plus coordinates onto both.
//! [`vcol_to_col`] is the column half.
//!
//! The C's three `int *` out-parameters are one value, so the finders take a
//! [`MousePos`] and rewrite it in place.
//!
//! Original: `src/nvim/mouse.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::grid::{DEFAULT_GRID_HANDLE, get_win_by_grid_handle};
use crate::window::{FR_LEAF, FR_ROW};
use core::ffi::c_int;

use super::*;
use crate::cstr;
use crate::diff::diff_check_fill;
use crate::eval::vars::set_vim_var_nr;
use crate::mbyte::{c_char_info, c_next_cluster};
use crate::message::state::{MSG_GRID, MSG_GRID_POS};
use crate::plines::{CharsizeArg, disp_vcol2vcol, win_charsize};
use crate::popupmenu::pum_grid_ref;
use crate::types::{Handle, LineNr};
use crate::types::{VarNumber, Vv};
use crate::ui_compositor::ui_comp_mouse_focus;
use crate::winlayer::{current_topframe, first_window, windows};

/// The screen row the first window starts at: the tab page line's height.
pub(crate) fn first_window_row() -> c_int {
    first_window().map_or(0, |wp| wp.w_winrow())
}

// ---------------------------------------------------------------------------
// Screen position to window

/// Find the window at `pos`, rewriting it to be relative to the top-left of
/// that window's inner area.
///
/// Answers `None` when something is wrong -- including a click on the popup
/// menu, which has no window of its own.
pub(crate) fn find_win_inner(pos: &mut MousePos) -> Option<Win> {
    if let Some(win) = find_grid_win(pos) {
        return Some(win);
    } else if pos.grid > 1 {
        return None;
    }

    let mut fp = current_topframe();
    pos.row -= first_window_row();
    while c_int::from(fp.fr_layout()) != FR_LEAF {
        // Upstream dereferences `fr_child` unchecked: a non-leaf frame always
        // has children.  A missing one leaves `fp` non-leaf, whose `fr_win` is
        // null, and the search below then answers None.
        let Some(mut child) = fp.child() else { break };
        let by_column = c_int::from(fp.fr_layout()) == FR_ROW;
        // The last child is taken without a test, as the C's `for` is written.
        while let Some(sibling) = child.next() {
            if by_column {
                if pos.col < child.fr_width() {
                    break;
                }
                pos.col -= child.fr_width();
            } else {
                if pos.row < child.fr_height() {
                    break;
                }
                pos.row -= child.fr_height();
            }
            child = sibling;
        }
        fp = child;
    }

    // When using a timer that closes a window the window might not actually
    // exist.
    let win = windows().find(|wp| Some(wp.id()) == fp.fr_win())?;
    pos.row -= win.w_winbar_height();
    Some(win)
}

/// [`find_win_inner`], with `pos` left relative to the top-left of the whole
/// window rather than of its inner area.
pub(crate) fn find_win_outer(pos: &mut MousePos) -> Option<Win> {
    let win = find_win_inner(pos)?;
    pos.row += win.w_winrow_off();
    pos.col += win.w_wincol_off();
    Some(win)
}

/// The `ext_multigrid` half: map a grid handle plus coordinates onto the
/// window that drew them, rewriting `pos` for the grid it settled on.
fn find_grid_win(pos: &mut MousePos) -> Option<Win> {
    if pos.grid == MSG_GRID.grid().handle().get() {
        pos.row += MSG_GRID_POS.get();
        pos.grid = DEFAULT_GRID_HANDLE.get();
    } else if pos.grid > 1 {
        let wp = get_win_by_grid_handle(Handle::new(pos.grid))?;
        if wp.grid_alloc().is_allocated() && !(wp.w_floating() && !wp.config_mouse()) {
            pos.row = (pos.row - wp.w_grid().row_offset).min(wp.w_view_height() - 1);
            pos.col = (pos.col - wp.w_grid().col_offset).min(wp.w_view_width() - 1);
            return Some(wp);
        }
    } else if pos.grid == 0 {
        let grid = ui_comp_mouse_focus(pos.row, pos.col);
        if let Some(grid) = grid.filter(|grid| grid.same(pum_grid_ref())) {
            pos.grid = grid.handle().get();
            (pos.row, pos.col) = (pos.row - grid.comp_row(), pos.col - grid.comp_col());
            // The popup menu doesn't have a window, so answer None.
            return None;
        }
        for wp in windows() {
            let Some(grid) = grid.filter(|grid| grid.same(wp.grid_alloc())) else {
                continue;
            };
            pos.grid = grid.handle().get();
            pos.row -= wp.w_winrow() + wp.w_grid().row_offset;
            pos.col -= wp.w_wincol() + wp.w_grid().col_offset;
            return Some(wp);
        }

        // No grid found, return the default grid. With multigrid this happens
        // for split separators for example.
        pos.grid = DEFAULT_GRID_HANDLE.get();
    }
    None
}

// ---------------------------------------------------------------------------
// Screen position to buffer position

/// Compute the buffer line position from the screen position `row`/`col` in
/// window `win`, both rewritten to be relative to that line.
///
/// Also sets `v:lnum` and `v:virtnum` to what they were when the
/// `'statuscolumn'` row there was drawn: the click definitions of that row
/// are filed under them, and a click handler may read them.
///
/// Answers the line, and whether the position is below the last one.
pub(crate) fn comp_pos(win: Win, row: &mut c_int, col: &mut c_int) -> (LineNr, bool) {
    let mut screen_col = if win.wo_rl() != 0 {
        win.w_view_width() - 1 - *col
    } else {
        *col
    };
    let mut screen_row = *row;
    let mut below_last = false;
    let last_line = win.buffer().line_count();
    let mut lnum = win.w_topline();

    while screen_row > 0 {
        // Filler lines are counted apart from the line's own rows.
        let filler_lines = if lnum == win.w_topline() {
            win.w_topfill()
        } else {
            win.fill_above(lnum)
        };
        let mut count = win.plines_nofill(lnum, false);

        if win.w_skipcol() > ColNr::ZERO && lnum == win.w_topline() {
            let (width1, width2) = win.text_widths();
            if width1 > 0 {
                // Adjust for 'smoothscroll' clipping the top screen lines.
                count -= skipped_top_lines(win.w_skipcol(), width1, width2);
            }
        }

        if count + filler_lines > screen_row {
            break; // Position is in this buffer line.
        }

        lnum = win.fold_last(lnum);
        if lnum == last_line {
            below_last = true;
            break; // past end of file
        }
        screen_row -= count + filler_lines;
        lnum += 1;
    }

    let mut virt_below = 0;
    let virt_lines = win.virt_lines(
        (lnum - 1).get(),
        lnum.get(),
        Some(&mut virt_below),
        None,
        true,
    );
    let diff_fill = diff_check_fill(win, lnum);
    let skip_fill = if lnum == win.w_topline() {
        virt_lines + diff_fill - win.w_topfill()
    } else {
        0
    };
    let fill_rows = virt_lines + diff_fill - skip_fill;

    // `v:lnum`/`v:virtnum` as they were when the 'statuscolumn' was drawn,
    // which is how `draw_statuscol` numbers the rows.
    let mut virtnum = screen_row - fill_rows;
    if screen_row < virt_below - skip_fill {
        // Clicking a "below" virtual line should interact with the line
        // above, rather than the next line to which it is attached in the
        // decor/draw sense.
        lnum -= 1;
        let mut virt_below_prev = 0;
        let virt_lines_prev = win.virt_lines(
            (lnum - 1).get(),
            lnum.get(),
            Some(&mut virt_below_prev),
            None,
            true,
        );
        let diff_fill_prev = diff_check_fill(win, lnum - 1);
        virtnum = -screen_row - 1 - virt_lines_prev - diff_fill_prev + virt_below_prev;
    } else if screen_row < fill_rows {
        virtnum = -screen_row;
    }
    set_vim_var_nr(Vv::Lnum, VarNumber::from(lnum));
    set_vim_var_nr(Vv::Virtnum, VarNumber::from(virtnum));

    screen_row -= fill_rows;

    // Mouse row reached, adjust lnum for concealed lines.
    while lnum < last_line && win.conceals_line((lnum - 1).get(), false) {
        lnum = win.fold_last(lnum + 1);
    }

    if !below_last {
        // Compute the column without wrapping.
        let off = win.col_off() - win.col_off2();
        screen_col = screen_col.max(off) + screen_row * (win.w_view_width() - off);
        // Add skip column for the topline.
        if lnum == win.w_topline() {
            screen_col += win.w_skipcol().get();
        }
    }

    if win.wo_wrap() == 0 {
        screen_col += win.w_leftcol().get();
    }

    // Skip the line number and fold column in front of the line. The screen
    // shows displayed vcols (see `CharsizeArg::extconceal_off`).
    let disp_col = ColNr::new((screen_col - win.col_off()).max(0));
    *col = disp_vcol2vcol(win, lnum, disp_col).get();
    *row = screen_row;
    (lnum, below_last)
}

/// Convert a virtual (screen) column to a character column, the first column
/// being zero.  Answers the byte index and the columns left over inside the
/// character it landed in.
pub(crate) fn vcol_to_col(win: Win, lnum: LineNr, vcol: ColNr) -> (ColNr, i32) {
    let mut lines = win.buffer().lines();
    let line = lines.line(lnum);
    let (mut csarg, cstype) = CharsizeArg::new(win, lnum, &line);
    let mut at = 0;
    let mut chr = c_char_info(&line, 0);
    let mut cur_vcol: c_int = 0;
    // Try to advance to the specified column, stopping at the line's end.
    while cur_vcol < vcol.get() && cstr::byte_at(&line, at) != 0 {
        let width = win_charsize(cstype, cur_vcol, at, chr.value, &mut csarg).width;
        if cur_vcol + width > vcol.get() {
            break;
        }
        cur_vcol += width;
        (at, chr) = c_next_cluster(&line, at, chr);
    }
    drop(line);
    let col = ColNr::try_from(at).expect("a column of the line");
    (col, (vcol - cur_vcol).get())
}
