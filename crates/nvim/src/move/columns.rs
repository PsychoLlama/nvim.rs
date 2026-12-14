//! Where a position is on the screen -- `curs_columns()` and the
//! `screenpos()`/`virtcol2col()` builtins.
//!
//! [`curs_columns`] is the horizontal half of the viewport: it computes the
//! cursor's screen column from its virtual column, applies `'sidescroll'` and
//! `'sidescrolloff'` to `w_leftcol`, and picks `w_skipcol` when the line wraps.
//! `textpos2screenpos` answers the same question for an arbitrary position on
//! behalf of `screenpos()`, and `virtcol2col` inverts it.
//!
//! Original: `src/nvim/move.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::cstr;
use crate::narrow::number_as_lnum;
use crate::narrow::{len_as_int, number_as_col, number_as_int};
use core::ffi::c_int;

use super::*;
use crate::drawscreen::state::DOLLAR_VCOL;
use crate::drawscreen::{UPD_NOT_VALID, UPD_SOME_VALID, win_scroll_lines};
use crate::eval::funcs::builtin::EvalFuncData;
use crate::eval::typval::{
    tv_check_for_number_arg, tv_dict_alloc_ret, tv_get_number, tv_get_number_chk,
};
use crate::eval::window::find_win_by_nr_or_id;
use crate::mbyte::head_off;
use crate::mouse::vcol_to_col;
use crate::option::vars::p_ss;
use crate::os::libc::int64_t;
use crate::plines::getvcol_disp;
use crate::semsg;
use crate::types::{ColNr, LineNr, Pos, TypVal, VarNumber};
use crate::winlayer::Win;

impl Win {
    /// Scroll the window's own grid by `lines`, so that a `w_skipcol` change
    /// does not have to redraw everything.
    fn scroll_grid_lines(self, lines: c_int) {
        win_scroll_lines(self, 0, lines);
    }
}

/// [`Win::curs_columns`], for the callers still holding a raw window.
pub fn curs_columns(window: Win, may_scroll: c_int) {
    window.curs_columns(may_scroll != 0);
}

impl Win {
    /// Compute `w_wcol` and `w_virtcol`, and with them `w_wrow`,
    /// `w_cline_row` and `w_leftcol`. `may_scroll` allows a horizontal
    /// scroll.
    pub(super) fn curs_columns(self, may_scroll: bool) {
        curs_columns_win(self, may_scroll);
    }
}

fn curs_columns_win(win: Win, may_scroll: bool) {
    // First make sure `w_topline` is valid (the cursor may have moved).
    win.update_topline();
    // Then that `w_cline_row` is.
    if !win.w_valid().has(WinValid::CROW) {
        curs_rows(win);
    }

    let (startcol, mut endcol) = if win.w_cline_folded() {
        // In a folded line the cursor is always in the first column.
        win.set_w_virtcol(win.w_leftcol());
        (win.w_leftcol(), win.w_leftcol())
    } else {
        let (start, cursor, end) = win.virtual_vcol_triple(win.cursor());
        win.set_w_virtcol(cursor);
        (start, end)
    };

    // Remove the `$` of a change command once the cursor moves onto it.
    if startcol > DOLLAR_VCOL.get() {
        DOLLAR_VCOL.set(ColNr::NONE);
    }

    let extra = win.col_off();
    let cursor_col = if win.w_cline_folded() {
        win.w_virtcol()
    } else {
        cursor_disp_vcol(win)
    };
    win.set_w_wcol((cursor_col + extra).get());
    endcol += extra;

    // Now `w_wrow`, counting screen lines from `w_cline_row`.
    win.set_w_wrow(win.w_cline_row());

    let width1 = win.w_view_width() - extra;
    let mut width2 = 0;
    let mut did_sub_skipcol = false;
    if width1 <= 0 {
        // No room for text: put the cursor in the last column of the window,
        // and without 'wrap' on the last non-empty line.
        win.set_w_wcol(win.w_view_width() - 1);
        win.set_w_wrow(if win.wo_wrap() != 0 {
            win.w_view_height() - 1
        } else {
            win.w_view_height() - 1 - win.w_empty_rows()
        });
    } else if win.wo_wrap() != 0 && win.w_view_width() != 0 {
        width2 = width1 + win.col_off2();
        let (wcol, wrow, subbed) = arith::wrap_cursor_cell(
            win.w_wcol(),
            win.w_wrow(),
            win.w_skipcol(),
            win.cursor().lnum() == win.w_topline(),
            width1,
            width2,
            win.w_view_width(),
        );
        win.set_w_wcol(wcol);
        win.set_w_wrow(wrow);
        did_sub_skipcol = subbed;
    } else if may_scroll && !win.w_cline_folded() {
        // No line wrapping: compute `w_leftcol` if scrolling is on and the
        // line is not folded. With scrolling off `w_leftcol` is assumed 0.
        let scrolled = arith::sidescroll_leftcol(
            startcol,
            endcol,
            win.w_leftcol(),
            win.w_wcol(),
            extra,
            win.w_view_width(),
            width1,
            win.sidescrolloff(),
            p_ss(),
        );
        if let Some(new_leftcol) = scrolled
            && new_leftcol != win.w_leftcol().get()
        {
            win.set_w_leftcol(ColNr::new(new_leftcol));
            win.check_anchored_floats();
            // The screen has to be redrawn with the new `w_leftcol`.
            win.redraw_later(UPD_NOT_VALID);
        }
        let leftcol = win.w_leftcol().get();
        win.set_w_wcol(win.w_wcol() - leftcol);
    } else if win.w_wcol() > win.w_leftcol().get() {
        let leftcol = win.w_leftcol().get();
        win.set_w_wcol(win.w_wcol() - leftcol);
    } else {
        win.set_w_wcol(0);
    }

    // Skip over filler lines. At the top `w_topfill` counts the ones drawn
    // above the window's first line.
    let fill = if win.cursor().lnum() == win.w_topline() {
        win.w_topfill()
    } else {
        win.fill_above(win.cursor().lnum())
    };
    win.set_w_wrow(win.w_wrow() + fill);

    let mut plines = 0;
    let so = win.scrolloff();
    let prev_skipcol = win.w_skipcol();
    // A single line that does not fit on the screen: find a `w_skipcol` that
    // shows the text around the cursor, without scrolling all the time.
    let too_tall = win.w_wrow() >= win.w_view_height()
        || (prev_skipcol > ColNr::ZERO
            || int64_t::from(win.w_wrow()) + so >= int64_t::from(win.w_view_height()))
            && {
                plines = win.plines_nofill(win.cursor().lnum(), false);
                // The C spells this `plines - 1 >= w_view_height`; `plines` is a
                // screen-line count, so the two never differ.
                plines > win.w_view_height()
            };
    if too_tall
        && win.w_view_height() != 0
        && win.cursor().lnum() == win.w_topline()
        && width2 > 0
        && win.w_view_width() != 0
    {
        if plines == 0 {
            plines = win.plines(win.cursor().lnum(), false);
        }
        win.set_w_skipcol(arith::skipcol_for_tall_line(
            win.w_skipcol(),
            cursor_col,
            so,
            width1,
            width2,
            win.w_view_height(),
            win.w_wrow(),
            plines,
        ));
        let (skipcol, wrow, scrolled) = arith::fit_skipcol_to_window(
            win.w_skipcol(),
            prev_skipcol,
            win.w_wrow(),
            did_sub_skipcol,
            width2,
            win.w_view_height(),
        );
        win.set_w_skipcol(skipcol);
        win.set_w_wrow(wrow);
        // TODO(bfredl): this is very suspicious when not called by
        // `win_update()`. We should not randomly alter screen state outside
        // of `update_screen()` :(
        // A window due for a full redraw is not scrolled: its grid offsets
        // may be stale (after a resize, until `win_grid_alloc()`).
        if win.w_grid().target.is_some() && win.w_redr_type() < UPD_NOT_VALID {
            win.scroll_grid_lines(scrolled);
        }
    } else if win.wo_sms() == 0 {
        win.set_w_skipcol(ColNr::ZERO);
    }
    if prev_skipcol != win.w_skipcol() {
        win.redraw_later(UPD_SOME_VALID);
    }

    redraw_for_cursorcolumn(win);

    // `w_leftcol` and `w_skipcol` are valid now; keep `check_cursor_moved()`
    // from thinking otherwise.
    win.set_w_valid_leftcol(win.w_leftcol());
    win.set_w_valid_skipcol(win.w_skipcol());
    win.set_w_valid(win.w_valid() | (WinValid::WCOL | WinValid::WROW | WinValid::VIRTCOL));
}

/// The screen position of the character at `pos` in window `win`, as
/// `(row, start col, cursor col, end col)`. The answers are one-based, and
/// zero when the character is not visible.
///
/// `pos` is written back: the column walk clamps a column past the end of
/// the line, as upstream's did through its pointer.
pub fn textpos2screenpos(win: Win, pos: &mut Pos, local: bool) -> (c_int, c_int, c_int, c_int) {
    let (mut scol, mut ccol, mut ecol): (ColNr, ColNr, ColNr) =
        (ColNr::ZERO, ColNr::ZERO, ColNr::ZERO);
    let mut coloff: i32 = 0;
    let mut visible_row = false;
    let mut is_folded = false;

    let mut lnum = pos.lnum;
    let mut row = if lnum >= win.w_topline() && lnum <= win.w_botline() {
        let fold_start = win.fold_first(lnum);
        is_folded = fold_start.is_some();
        lnum = fold_start.unwrap_or(lnum);
        // The screen line line `lnum` begins on, which can be negative when
        // it is the top line and `w_skipcol` is set.
        let mut row = win.plines_range(win.w_topline(), lnum - 1, c_int::MAX);
        row -= adjust_plines_for_skipcol(win);
        // Filler lines drawn above this buffer line.
        row += if lnum == win.w_topline() {
            win.w_topfill()
        } else {
            win.fill_above(lnum)
        };
        visible_row = true;
        row
    } else if !local || lnum < win.w_topline() {
        0
    } else {
        win.w_view_height() - 1
    };

    let existing_row = lnum > LineNr::ZERO && lnum <= win.buffer().line_count();
    if (local || visible_row) && existing_row {
        let off = win.col_off();
        if is_folded {
            row += if local {
                0
            } else {
                win.w_winrow() + win.w_winrow_off()
            } + 1;
            coloff = if local {
                0
            } else {
                win.w_wincol() + win.w_wincol_off()
            } + 1
                + off;
        } else {
            debug_assert!(lnum == pos.lnum, "lnum == pos->lnum");
            (scol, ccol, ecol) = getvcol_disp(win, pos);
            // A character fully hidden by extmark-conceal ends where it
            // starts.
            ecol = ecol.max(scol);

            // As in `validate_cursor_col()`. The cursor's row: inline virtual
            // text or a tab may start the character on a row above, or left
            // of the window; then `col` is the row's first cell.
            let mut col = ccol + off;
            let width = win.w_view_width() - off + win.col_off2();
            let mut row_vcol = win.w_leftcol();
            // Long line wrapping, adjusting the row.
            if win.wo_wrap() != 0 && col >= ColNr::new(win.w_view_width()) && width > 0 {
                let rowoff = if visible_row {
                    arith::wrap_rowoff(col, win.w_view_width(), width)
                } else {
                    0
                };
                col -= rowoff * width;
                row += rowoff;
                row_vcol += rowoff * width - win.col_off2();
            }
            col -= win.w_leftcol().get();
            scol = scol.max(row_vcol);

            if col >= ColNr::ZERO
                && col < ColNr::new(win.w_view_width())
                && row >= 0
                && row < win.w_view_height()
            {
                coloff = col - ccol
                    + if local {
                        0
                    } else {
                        win.w_wincol() + win.w_wincol_off()
                    }
                    + 1;
                row += if local {
                    0
                } else {
                    win.w_winrow() + win.w_winrow_off()
                } + 1;
            } else {
                // The character is left of, right of or below the window.
                scol = ColNr::ZERO;
                ccol = ColNr::ZERO;
                ecol = ColNr::ZERO;
                if local {
                    coloff = if col < ColNr::ZERO {
                        -1
                    } else {
                        win.w_view_width() + 1
                    };
                } else {
                    row = 0;
                }
            }
        }
    }
    (
        row,
        (scol + coloff).get(),
        (ccol + coloff).get(),
        (ecol + coloff).get(),
    )
}

/// `screenpos({winid}, {lnum}, {col})`.
pub fn f_screenpos(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    tv_dict_alloc_ret(result);
    let Some(wp) = find_win_by_nr_or_id(&args[0]) else {
        return;
    };
    // The builtin table checks for three arguments.
    let (lnum, col) = (tv_get_number(&args[1]), tv_get_number(&args[2]));
    let mut pos = Pos {
        lnum: number_as_lnum(lnum),
        col: number_as_col(col).saturating_sub(1).max(ColNr::ZERO),
        coladd: 0,
    };
    if pos.lnum > wp.buffer().line_count() {
        semsg!("E966: Invalid line number: {}", pos.lnum);
        return;
    }
    let (row, scol, ccol, ecol) = textpos2screenpos(wp, &mut pos, false);
    let mut dict = result.dict_mut().expect("just allocated");
    for (name, value) in [
        (c"row", row),
        (c"col", scol),
        (c"curscol", ccol),
        (c"endcol", ecol),
    ] {
        let _ = dict.add_number(name.to_bytes(), VarNumber::from(value));
    }
}

/// The character column that shows at virtual (screen) column `vcol`. The
/// first column is one; for a multibyte character the column of its first
/// byte is answered.
fn virtcol2col(win: Win, lnum: LineNr, vcol: c_int) -> c_int {
    let (offset, _) = vcol_to_col(win, lnum, ColNr::new(vcol - 1));
    let mut lines = win.buffer().lines();
    let line = lines.line(lnum);
    if cstr::byte_at(&line, offset.as_usize()) != 0 {
        return (offset + 1).get();
    }
    if offset == ColNr::ZERO {
        // An empty line.
        return 0;
    }
    // Move back onto the first byte of the last character.
    (offset - len_as_int(head_off(&line, (offset - 1).as_usize()))).get()
}

/// `virtcol2col({winid}, {lnum}, {col})`.
pub fn f_virtcol2col(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    result.write_number(-1);
    let typed = (0..3).all(|n| tv_check_for_number_arg(args, n).is_ok());
    if !typed {
        return;
    }
    let Some(win) = find_win_by_nr_or_id(&args[0]) else {
        return;
    };
    let Ok(lnum) = tv_get_number_chk(&args[1]) else {
        return;
    };
    let lnum = number_as_lnum(lnum);
    if lnum < LineNr::ZERO || lnum > win.buffer().line_count() {
        return;
    }
    let Ok(screencol) = tv_get_number_chk(&args[2]) else {
        return;
    };
    let screencol = number_as_int(screencol);
    if screencol < 0 {
        return;
    }
    let col = virtcol2col(win, lnum, screencol);
    result.write_number(VarNumber::from(col));
}
