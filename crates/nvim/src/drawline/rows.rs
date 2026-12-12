//! One screen row of a buffer line: the info columns that start it and the
//! hand-off to the grid that ends it.
//!
//! A buffer line occupies as many rows as it takes. Each one begins with the
//! columns left of the text — the fold column, the sign column, the number
//! column or `'statuscolumn'`, then `'breakindent'` and `'showbreak'` — and
//! ends either because the row filled up ([`Cells::finish_screen_line`],
//! which starts the next one) or because the text ran out
//! ([`Cells::finish_line`], which does not).

#![forbid(unsafe_code)]

use super::*;
use crate::decoration::defs::VirtLineOverflow;
use crate::decoration::{HL_MODE_COMBINE, HL_MODE_REPLACE, VL_LEFTCOL, decor_virt_line_rows};
use crate::grid::{SLF_INC_VCOL, SLF_WRAP, grid_of_view, with_linebuf};
use crate::r#move::WinValid;
use crate::narrow::as_index;
use crate::option::cpo_has;
use crate::option::defs::CpoFlag;
use crate::winlayer::Buf;
use crate::winlayer::Win;

impl Cells {
    /// Draw everything left of the text on this screen row: the fold, sign and
    /// number columns or `'statuscolumn'`, then `'breakindent'` and
    /// `'showbreak'`.
    pub(super) fn draw_columns(
        &mut self,
        wlv: &mut WinLineVars,
        window: Win,
        f: &mut LineFrame<'_>,
    ) -> Step {
        if self.cul_screenline {
            wlv.cursorline_attr = 0;
            wlv.line_attr = self.line_attr_save;
            wlv.line_attr_lowprio = self.line_attr_lowprio_save;
        }
        debug_assert!(wlv.off == 0);

        if wlv.filler_todo > 0 {
            // How many of the filler rows still to draw are virtual lines
            // rather than diff filler: the virtual ones come last.
            let virt_rows_todo = wlv.filler_todo - (wlv.filler_lines - wlv.n_virt_lines);
            if virt_rows_todo > 0 {
                // The virtual line holding this row (`virt_lines_overflow`
                // "wrap" gives a line several), and where in it the row
                // starts, counted the same way the rows were.
                let target_row = self.total_virt_rows - virt_rows_todo;
                while self.virt_line_scan < self.virt_lines.len() {
                    let at = self.virt_lines[self.virt_line_scan];
                    let start_row = self.virt_line_start_row;
                    let mut skip = 0;
                    let found = with_decor_virt(at.link, |vt| {
                        let vl = &vt.data.lines()[at.line as usize];
                        let rows = decor_virt_line_rows(window, vl, None);
                        if target_row < start_row + rows {
                            let within = target_row - start_row;
                            decor_virt_line_rows(window, vl, Some((within, &mut skip)));
                            Ok(vl.flags)
                        } else {
                            Err(rows)
                        }
                    });
                    match found {
                        Ok(flags) => {
                            self.virt_line_index = Some(self.virt_line_scan);
                            self.virt_line_flags = flags;
                            self.virt_line_skip_cells = skip;
                            break;
                        }
                        Err(rows) => {
                            self.virt_line_start_row += rows;
                            self.virt_line_scan += 1;
                        }
                    }
                }
            }
        }

        if self.virt_line_index.is_some()
            && self.virt_line_flags & VL_LEFTCOL as ::core::ffi::c_int != 0
        {
            // A virtual line pinned to the left edge covers the columns.
        } else if f.statuscol.draw {
            wlv.draw_statuscol(
                window,
                wlv.row - wlv.startrow - wlv.filler_lines,
                f.col_rows,
                &mut f.statuscol,
            );
            if window.w_redr_statuscol() {
                return Step::Done;
            }
            if self.draw_text {
                // Evaluating 'statuscolumn' may have changed the line.
                self.recopy_line(window, wlv.lnum);
            }
        } else {
            wlv.draw_foldcolumn(window);
            // `w_scwidth` is zero when 'signcolumn' is "number".
            for sign_idx in 0..window.w_scwidth() {
                wlv.draw_sign(false, window, sign_idx);
            }
            wlv.draw_lnum_col(window);
        }

        self.text_start_col = wlv.off;

        if f.col_rows > 0 {
            return self.columns_only(wlv, window, f);
        }

        // The highlight active where the row wrapped carries on into the
        // indent and 'showbreak' — the text has not ended, there is just no
        // buffer text in those cells. Not a line decoration, though, for the
        // same reason as the 'linebreak' filler.
        let gap_attr = if attr_has_line_deco(self.gap_decor_attr) {
            0
        } else {
            self.gap_decor_attr
        };
        self.lc.prefix_vcol = wlv.vcol.get();
        if !window.w_briopt_sbr() {
            wlv.handle_breakindent(window, gap_attr);
        }
        wlv.handle_showbreak_and_filler(window, gap_attr);
        if window.w_briopt_sbr() {
            wlv.handle_breakindent(window, gap_attr);
        }
        self.lc.prefix_width = wlv.vcol.get() - self.lc.prefix_vcol;

        wlv.col = wlv.off;
        self.columns_todo = false;
        if wlv.filler_todo <= 0 {
            self.left_columns_width = wlv.off;
        }
        if self.has_decor && wlv.row == wlv.startrow + wlv.filler_lines {
            // Hide virtual text over text hidden by 'nowrap' or
            // 'smoothscroll'.
            decor_redraw_col(
                window,
                self.byte_col() - 1,
                wlv.off,
                true,
                self.decor_provider_end_col - 1,
            );
        }
        if wlv.col >= self.view_width {
            wlv.off = self.view_width;
            wlv.col = wlv.off;
            return Step::RowFull;
        }
        Step::Go
    }

    /// Finish a row when only the info columns are being redrawn.
    pub(super) fn columns_only(
        &mut self,
        wlv: &mut WinLineVars,
        window: Win,
        f: &mut LineFrame<'_>,
    ) -> Step {
        wlv_put_linebuf(
            window,
            wlv,
            wlv.off.min(self.view_width),
            false,
            self.bg_attr,
            0,
        );
        // More rows are needed when 'statuscolumn' is drawn, when
        // LineNrAbove or LineNrBelow differ from LineNr, or while there is
        // still filler.
        let more_rows = wlv.row + 1 - wlv.startrow < f.col_rows
            && (f.statuscol.draw
                || win_hl_attr(window, HLF_LNA) != win_hl_attr(window, HLF_N)
                || win_hl_attr(window, HLF_LNB) != win_hl_attr(window, HLF_N));
        if !more_rows && wlv.filler_todo <= 0 {
            return Step::Done;
        }
        wlv.row += 1;
        if wlv.row == f.endrow {
            return Step::Done;
        }
        wlv.filler_todo -= 1;
        self.virt_line_index = None;
        if wlv.filler_todo == 0 && (window.w_botfill() || !self.draw_text) {
            return Step::Done;
        }
        // Deliberately not `start_line`: the line buffer already holds
        // what the previous row drew and only the cursor is reset.
        wlv.col = 0;
        wlv.off = 0;
        Step::NextRow
    }

    /// Is the screen row full, with more of the line still to come?
    pub(super) fn row_is_full(&self, wlv: &WinLineVars, window: Win) -> bool {
        wlv.col >= self.view_width
            && (!self.has_foldtext || wlv.filler_todo > 0)
            && (wlv.col <= self.left_columns_width
                || self.byte() != b'\0'
                || wlv.filler_todo > 0
                || (window.wo_list() != 0
                    && window.read().w_p_lcs_chars.eol != 0
                    && self.lcs_eol_todo)
                || (wlv.extra_todo != 0 && (wlv.extra_fill != 0 || wlv.extra.byte() != b'\0'))
                || (self.may_have_inline_virt && wlv.has_more_inline_virt(self.byte_col())))
    }

    /// Hand the finished screen row to the grid and set up the next one.
    pub(super) fn finish_screen_line(
        &mut self,
        wlv: &mut WinLineVars,
        window: Win,
        buffer: Buf,
        f: &mut LineFrame<'_>,
        grid: GridView,
    ) -> Step {
        let grid_width = grid_of_view(window.w_grid()).cols();
        let wrap = self.is_wrapped                        // wrapping, not a folded line
            && wlv.filler_todo <= 0                       // not drawing filler
            && self.lcs_eol_todo                          // the "eol" is still to come
            && wlv.row != f.endrow - 1                    // not the last row shown
            && self.view_width == grid_width              // the window spans its grid
            && window.wo_rl() == 0; // not right-to-left

        let mut draw_col = wlv.col - wlv.boguscols;
        let span = as_index(wlv.off)..as_index(wlv.off + self.view_width - draw_col);
        with_linebuf(|line| line.vcols_mut()[span].fill(wlv.vcol - 1));

        // Fill the columns concealment pretended to use, so that
        // 'cursorline' still covers the whole row.
        if wlv.boguscols != 0 && (wlv.line_attr_lowprio != 0 || wlv.line_attr != 0) {
            let attr = hl_combine_attr(wlv.line_attr_lowprio, wlv.line_attr);
            with_linebuf(|line| {
                while draw_col < self.view_width {
                    let at = as_index(wlv.off);
                    line.chars_mut()[at] = schar_from_ascii(b' ');
                    line.attrs_mut()[at] = attr as ScreenAttr;
                    // The vcols were filled by the loop above.
                    wlv.off += 1;
                    draw_col += 1;
                }
            });
        }

        if let Some(line) = self.virt_line_index {
            let at = self.virt_lines[line];
            let overflow =
                with_decor_virt(at.link, |vt| vt.data.lines()[at.line as usize].overflow);
            let scroll = overflow == VirtLineOverflow::Scroll
                || (overflow == VirtLineOverflow::Auto && window.wo_wrap() == 0);
            if scroll {
                self.virt_line_skip_cells = window.w_leftcol().get();
            }
            buffer.draw_virt_text_item(
                if self.virt_line_flags & VL_LEFTCOL as ::core::ffi::c_int != 0 {
                    0
                } else {
                    self.text_start_col
                },
                VirtChunks::Line(at),
                HL_MODE_REPLACE,
                self.view_width,
                0,
                self.virt_line_skip_cells,
                true,
            );
        } else if wlv.filler_todo <= 0 {
            draw_col = draw_virt_text(window, buffer, self.text_start_col, draw_col, wlv);
        }

        wlv_put_linebuf(
            window,
            wlv,
            draw_col,
            true,
            self.bg_attr,
            if wrap {
                SLF_WRAP as ::core::ffi::c_int
            } else {
                0
            },
        );
        if wrap {
            let mut current_row = wlv.row;
            let mut dummy_col = 0;
            let current_grid = grid_adjust(grid, &mut current_row, &mut dummy_col);
            // Force a redraw of the first column of the next line.
            let off = current_grid.row_start(current_row + 1);
            current_grid.set_attr(off, -1 as ScreenAttr);
        }

        wlv.boguscols = 0;
        wlv.vcol_off_co = 0;
        wlv.row += 1;

        // Without wrapping, and with the filler done, there is no next row.
        if !self.is_wrapped && wlv.filler_todo <= 0 {
            return Step::Done;
        }
        // The window is too narrow to draw anything in: fill it with "@".
        if wlv.col <= self.left_columns_width {
            win_draw_end(
                window,
                schar_from_ascii(b'@'),
                true,
                wlv.row,
                window.w_view_height(),
                HLF_AT,
            );
            set_empty_rows(window, wlv.row);
            wlv.row = f.endrow;
        }
        // The line got too long for the screen.
        if wlv.row == f.endrow {
            wlv.row += 1;
            return Step::Done;
        }

        wlv.start_line(window);
        self.columns_todo = true;
        self.lcs_prec_todo = window.lcs_prec();
        if wlv.filler_todo <= 0 {
            wlv.need_showbreak = true;
        }
        if f.statuscol.draw && cpo_has(CpoFlag::NUMCOL) && wlv.row > wlv.startrow + wlv.filler_lines
        {
            // "n" in 'cpo': the status column is drawn on the first row
            // only.
            f.statuscol.draw = false;
        }
        wlv.filler_todo -= 1;
        self.virt_line_index = None;
        self.virt_line_flags = 0;
        // The filler lines are below the last line of the file, or there
        // is no text to draw for this line.
        if wlv.filler_todo == 0 && (window.w_botfill() || !self.draw_text) {
            return Step::Done;
        }
        Step::Go
    }

    /// The text has run out: fill the rest of the row for `'cursorcolumn'`,
    /// `'colorcolumn'`, a whole-line highlight or a terminal, draw the virtual
    /// texts and hand the row to the grid.
    pub(super) fn finish_line(
        &mut self,
        wlv: &mut WinLineVars,
        window: Win,
        buffer: Buf,
        f: &mut LineFrame<'_>,
    ) {
        if self.in_curline && wlv.col >= self.view_width {
            // A full last row has no next row for the cursor (see
            // `plines_win_nofold`).
            window.set_w_wcol(window.w_wcol().min(self.view_width - 1));
        }
        wlv.vcol = wlv
            .vcol
            .max(ColNr::new(self.start_vcol + wlv.col - window.col_off()));
        // Drop the bogus columns: 'cursorcolumn' wants drawing all the way
        // to the right edge.
        wlv.col -= wlv.boguscols;
        wlv.boguscols = 0;
        wlv.advance_color_col(window, wlv.hl_vcol());

        // Keep end-of-line virtual text separated from the line or a
        // displayed 'listchars' eol character.
        let eol_skip = ::core::ffi::c_int::from(
            self.eol_extra_cell == 0 && (self.lcs_eol_todo || window.wo_list() != 0),
        );
        if self.has_decor {
            decor_redraw_eol(window, &mut wlv.line_attr, wlv.col + eol_skip);
        }

        // Increasing virtual columns past the end of the line, so a click
        // out there lands somewhere sensible.
        with_linebuf(|line| {
            for i in wlv.col..self.view_width {
                line.vcols_mut()[as_index(wlv.off + (i - wlv.col))] = wlv.vcol + (i - wlv.col);
            }
        });

        if (window.wo_cuc() != 0
            && window.w_virtcol() >= ColNr::new(wlv.hl_vcol() - self.eol_extra_cell)
            && (window.w_virtcol().get() as isize)
                < self.view_width as ptrdiff_t * (wlv.row - wlv.startrow + 1) as ptrdiff_t
                    + self.start_vcol as ptrdiff_t
            && wlv.lnum != window.cursor().lnum())
            || wlv.color_col != NO_COLOR_COL
            || wlv.line_attr_lowprio != 0
            || wlv.line_attr != 0
            || wlv.diff_hlf != HLF_NONE
            || window.w_buffer().terminal().is_some()
        {
            self.fill_past_eol(wlv, window, f);
        }

        if !self.fold_vt.is_empty() {
            buffer.draw_virt_text_item(
                self.text_start_col,
                VirtChunks::Owned(&self.fold_vt),
                HL_MODE_COMBINE,
                self.view_width,
                0,
                0,
                false,
            );
        }
        wlv.col = draw_virt_text(window, buffer, self.text_start_col, wlv.col, wlv);
        // SLF_INC_VCOL fills grid->vcols[] with increasing columns, so
        // that "curswant" (or "coladd" under 'virtualedit') is right when
        // the user clicks past the end of the line.
        wlv_put_linebuf(
            window,
            wlv,
            wlv.col,
            true,
            self.bg_attr,
            SLF_INC_VCOL as ::core::ffi::c_int,
        );
        wlv.row += 1;

        // Record the cursor line's height while it is known, which saves a
        // `plines_win` later.
        if self.in_curline {
            Win::current().set_w_cline_row(wlv.startrow);
            Win::current().set_w_cline_height(wlv.row - wlv.startrow);
            Win::current().set_w_cline_folded(self.has_fold);
            Win::current()
                .set_w_valid(Win::current().w_valid() | (WinValid::CHEIGHT | WinValid::CROW));
        }
    }

    /// Draw the blanks past the end of the line that still carry a highlight.
    pub(super) fn fill_past_eol(
        &mut self,
        wlv: &mut WinLineVars,
        window: Win,
        f: &mut LineFrame<'_>,
    ) {
        let mut rightmost_vcol = get_rightmost_vcol(window, wlv.color_col);
        let cuc_attr = win_hl_attr(window, HLF_CUC);
        let mc_attr = win_hl_attr(window, HLF_MC);

        if wlv.diff_hlf == HLF_TXD || wlv.diff_hlf == HLF_TXA {
            wlv.diff_hlf = HLF_CHD;
            wlv.set_line_attr_for_diff(window);
        }
        let diff_attr = if wlv.diff_hlf != HLF_NONE {
            win_hl_attr(window, wlv.diff_hlf)
        } else {
            0
        };
        let base_attr = hl_combine_attr(wlv.line_attr_lowprio, diff_attr);
        if base_attr != 0 || wlv.line_attr != 0 || window.w_buffer().terminal().is_some() {
            // Something applies to the whole row, so there is no column to
            // stop at.
            rightmost_vcol = ::core::ffi::c_int::MAX;
        }

        while wlv.col < self.view_width {
            with_linebuf(|line| line.chars_mut()[as_index(wlv.off)] = schar_from_ascii(b' '));
            wlv.advance_color_col(window, wlv.hl_vcol());

            let mut col_attr = base_attr;
            if window.wo_cuc() != 0
                && wlv.hl_vcol() == window.w_virtcol().get()
                && wlv.lnum != window.cursor().lnum()
            {
                col_attr = hl_combine_attr(col_attr, cuc_attr);
            } else if wlv.is_color_col(window, wlv.hl_vcol()) {
                col_attr = hl_combine_attr(col_attr, mc_attr);
            }
            if window.w_buffer().terminal().is_some()
                && let Some(&term_attr) = usize::try_from(wlv.vcol)
                    .ok()
                    .and_then(|vcol| f.term_attrs.get(vcol))
            {
                col_attr = hl_combine_attr(col_attr, term_attr);
            }
            col_attr = hl_combine_attr(col_attr, wlv.line_attr);

            with_linebuf(|line| line.attrs_mut()[as_index(wlv.off)] = col_attr as ScreenAttr);
            // The vcols were filled by the loop in the caller.
            wlv.off += 1;
            wlv.col += 1;
            wlv.vcol += 1;

            if wlv.hl_vcol() > rightmost_vcol {
                break;
            }
        }
    }
}
