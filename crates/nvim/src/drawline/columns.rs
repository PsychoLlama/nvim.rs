//! Everything drawn to the left of the text.
//!
//! In window order: the fold column ([`WinLineVars::draw_foldcolumn`],
//! [`fill_foldcolumn`]), the sign column ([`WinLineVars::draw_sign`]), the
//! number column ([`WinLineVars::draw_lnum_col`]) — or, when `'statuscolumn'`
//! is set, one expression replacing all three
//! ([`WinLineVars::draw_statuscol`]) — followed by the `'breakindent'` and
//! `'showbreak'` padding a wrapped line's continuation rows start with
//! ([`WinLineVars::handle_breakindent`],
//! [`WinLineVars::handle_showbreak_and_filler`]).
//!
//! [`WinLineVars::draw_col_buf`] and [`WinLineVars::draw_col_fill`] are the two
//! primitives all of them emit through: one copies a string into the line
//! buffer a character at a time, the other repeats one character. Both advance
//! [`WinLineVars::off`], so the order the callers run in *is* the column order
//! on screen.

#![forbid(unsafe_code)]

use super::*;
use crate::decoration::{SCL_NUM, SIGN_WIDTH};
use crate::diff::diff_check_fill;
use crate::drawscreen::state::display_tick;
use crate::grid::with_linebuf;
use crate::r#move::WinValid;
use crate::narrow::{as_index, count_as_int};
use crate::option::cpo_has;
use crate::option::defs::CpoFlag;
use crate::optionstr::OptString;
use crate::path::MAXPATHL;
use crate::statusline::defs::StcVirtnum;
use crate::winlayer::Win;
use ::statusline::{Highlight, Layer};
use std::io::Write as _;

/// The widest a `'statuscolumn'` may grow the number column to.
///
/// Upstream's `MAX_STCWIDTH`: a full-width line number, every sign the sign
/// column can show, and the widest fold column.
pub(crate) const MAX_STCWIDTH: ::core::ffi::c_int =
    MAX_NUMBERWIDTH + SIGN_SHOW_MAX * SIGN_WIDTH as ::core::ffi::c_int + 9;

/// The widest `'foldcolumn'` (and so the size of the arrays
/// [`fill_foldcolumn`] fills).
const MAX_FOLDCOLUMN: usize = 9;

// ---------------------------------------------------------------------------
// The two emit primitives
// ---------------------------------------------------------------------------

impl WinLineVars {
    /// Copy the first `len` bytes of `text` into the line buffer, one
    /// character per cell (a Tab expanding to its padding), stopping at the
    /// right edge. A multibyte character starting just before `len` is drawn
    /// whole from the bytes after it; `text` ends at its end or a NUL.
    ///
    /// `inc_vcol` says the text counts as buffer virtual columns — true only
    /// for `'showbreak'`, which is the one thing in the left columns that
    /// participates in `'colorcolumn'`. Otherwise the cells take `fold_vcol`'s
    /// entries in turn when there is one (the fold column's `-2`/`-3` markers,
    /// so a `'statuscolumn'` `%C` segment stays clickable; `-1` past its end)
    /// and `-1` when there is not.
    pub(crate) fn draw_col_buf(
        &mut self,
        window: Win,
        text: &[u8],
        len: usize,
        attr: ::core::ffi::c_int,
        fold_vcol: Option<&[ColNr]>,
        inc_vcol: bool,
    ) {
        let mut fold_vcol = fold_vcol.map(<[ColNr]>::iter);
        let mut at = 0;
        while at < len && self.off < window.w_view_width() {
            let (cells, taken) = with_linebuf(|line| {
                line_putchar(
                    window.buffer(),
                    text.get(at..).unwrap_or_default(),
                    &mut line.glyphs_mut()[as_index(self.off)..],
                    window.w_view_width() - self.off,
                    self.off,
                )
            });
            at += taken;
            let myattr = if inc_vcol {
                self.color_col_attr(window, attr)
            } else {
                attr
            };
            for _ in 0..cells {
                let vcol = if inc_vcol {
                    let at = self.vcol;
                    self.vcol += 1;
                    at
                } else if let Some(fold_vcol) = &mut fold_vcol {
                    fold_vcol.next().copied().unwrap_or(ColNr::NONE)
                } else {
                    ColNr::NONE
                };
                let at = as_index(self.off);
                with_linebuf(|line| {
                    line.attrs_mut()[at] = myattr as ScreenAttr;
                    line.vcols_mut()[at] = vcol;
                });
                self.off += 1;
            }
        }
    }

    /// Repeat one character for `width` cells.
    ///
    /// The virtual column of each cell is deliberately left alone:
    /// [`WinLineVars::start_line`] already set the whole line buffer to `-1`,
    /// and a filled column is never buffer text.
    #[inline]
    pub(crate) fn draw_col_fill(
        &mut self,
        fillchar: ScreenChar,
        width: ::core::ffi::c_int,
        attr: ::core::ffi::c_int,
    ) {
        with_linebuf(|line| {
            for _ in 0..width {
                let at = as_index(self.off);
                line.glyphs_mut()[at] = fillchar;
                line.attrs_mut()[at] = attr as ScreenAttr;
                self.off += 1;
            }
        });
    }
}

// ---------------------------------------------------------------------------
// The fold column
// ---------------------------------------------------------------------------

/// Whether the `CursorLineSign`/`CursorLineFold` highlights apply to `lnum`:
/// 'cursorline' alone decides, whatever 'cursorlineopt' says.
pub fn use_cursor_line_highlight(window: Win, lnum: LineNr) -> bool {
    window.wo_cul() != 0 && lnum == window.w_cursorline()
}

/// The glyph for a fold-column cell that is inside a fold but is neither the
/// fold's opening nor its closing marker.
///
/// `'fillchars'` `foldsep` when the column really is the outermost level
/// shown, `foldinner` when that is set, and otherwise a *digit*: with a
/// `'foldcolumn'` narrower than the nesting, the number says how deep the
/// column is, and `>` once that runs past nine.
#[inline]
fn foldcolumn_sep_char(
    first_level: ::core::ffi::c_int,
    i: ::core::ffi::c_int,
    window: Win,
) -> ScreenChar {
    if first_level == 1 {
        window.fcs_foldsep()
    } else if window.fcs_foldinner() != ScreenChar::EMPTY {
        window.fcs_foldinner()
    } else if first_level + i <= 9 {
        ScreenChar::ascii(b"0123456789"[as_index(first_level + i)])
    } else {
        ScreenChar::ascii(b'>')
    }
}

/// The `fdc` fold-column cells for `lnum`: each is a glyph and the pseudo
/// virtual column mouse handling reads back for it (`-1` outside every fold,
/// `-2` on the closed-fold marker, `-3` inside a fold).
///
/// `is_virt` marks a filler line — a diff filler or a virtual line. Those are
/// drawn *above* their buffer line, so a line that opens a fold must show the
/// fold column of the line before it, not its own opening marker.
fn fold_column_cells(
    window: Win,
    foldinfo: FoldInfo,
    lnum: LineNr,
    fdc: ::core::ffi::c_int,
    is_virt: bool,
) -> [(ScreenChar, ColNr); MAX_FOLDCOLUMN] {
    let closed = foldinfo.fi_level != 0 && foldinfo.fi_lines > 0;
    let level = foldinfo.fi_level;
    // Too narrow for the nesting: start at the lowest level that fits and
    // use digits for the depth.
    let first_level = (level - fdc - ::core::ffi::c_int::from(closed) + 1).max(1);
    let closedcol = fdc.min(level);
    // A filler line shows the fold column of the line above, so the
    // `foldopen`/`foldclose` markers are not drawn twice. That is the
    // same computation one level out.
    let outer = if is_virt && foldinfo.fi_level != 0 && foldinfo.fi_lnum == lnum {
        let outer_level = (foldinfo.fi_low_level - 1).max(0);
        Some((outer_level, (outer_level - fdc + 1).max(1)))
    } else {
        None
    };

    let mut cells = [(ScreenChar::EMPTY, ColNr::ZERO); MAX_FOLDCOLUMN];
    for (i, cell) in cells.iter_mut().enumerate().take(as_index(fdc)) {
        let i = count_as_int(i);
        let mut symbol = if i >= level {
            ScreenChar::ascii(b' ')
        } else if i == closedcol - 1 && closed {
            window.fcs_foldclosed()
        } else if foldinfo.fi_lnum == lnum && first_level + i >= foldinfo.fi_low_level {
            window.fcs_foldopen()
        } else {
            foldcolumn_sep_char(first_level, i, window)
        };
        if let Some((outer_level, outer_first_level)) = outer {
            symbol = if i >= outer_level {
                ScreenChar::ascii(b' ')
            } else {
                foldcolumn_sep_char(outer_first_level, i, window)
            };
        }
        let vcol = if i >= level {
            -1
        } else if i == closedcol - 1 && closed {
            -2
        } else {
            -3
        };
        *cell = (symbol, ColNr::new(vcol));
    }
    cells
}

/// Fill a caller's arrays with the fold column's first `fdc` cells, for
/// `'statuscolumn'`'s `%C`. `fdc` may not exceed [`MAX_FOLDCOLUMN`], and
/// both arrays must have `fdc` entries.
pub fn fill_foldcolumn(
    window: Win,
    foldinfo: FoldInfo,
    lnum: LineNr,
    fdc: ::core::ffi::c_int,
    is_virt: bool,
    out_vcol: &mut [ColNr],
    out_buffer: &mut [ScreenChar],
) {
    let cells = fold_column_cells(window, foldinfo, lnum, fdc, is_virt);
    for (i, &(symbol, vcol)) in cells.iter().enumerate().take(as_index(fdc)) {
        out_vcol[i] = vcol;
        out_buffer[i] = symbol;
    }
}

impl WinLineVars {
    /// Draw the `'foldcolumn'`, if there is one.
    pub(crate) fn draw_foldcolumn(&mut self, window: Win) {
        let fdc = compute_foldcolumn(window, 0);
        if fdc <= 0 {
            return;
        }
        let attr = win_hl_attr(
            window,
            if use_cursor_line_highlight(window, self.lnum) {
                HLF_CLF
            } else {
                HLF_FC
            },
        );
        let is_virt = self.filler_todo > 0;
        let cells = fold_column_cells(window, self.foldinfo, self.lnum, fdc, is_virt);
        for &(symbol, vcol) in cells.iter().take(as_index(fdc)) {
            put_cell(self.off, symbol, attr, vcol);
            self.off += 1;
        }
    }
}

// ---------------------------------------------------------------------------
// The sign column
// ---------------------------------------------------------------------------

impl WinLineVars {
    /// Draw sign `sign_idx`, or blank cells if there is no sign here.
    ///
    /// `nrcol` means the sign goes in the *number* column (`'signcolumn'` is
    /// `number`), which is wider and is only ever asked for when there really
    /// is a sign — [`WinLineVars::draw_lnum_col`] tests that first.
    pub(crate) fn draw_sign(&mut self, nrcol: bool, window: Win, sign_idx: ::core::ffi::c_int) {
        let sattr = self.sign_attrs[as_index(sign_idx)];
        let scl_attr = win_hl_attr(
            window,
            if use_cursor_line_highlight(window, self.lnum) {
                HLF_CLS
            } else {
                HLF_SC
            },
        );

        if sattr.text[0] == ScreenChar::EMPTY
            || self.row != self.startrow + self.filler_lines
            || self.filler_todo > 0
        {
            // No sign on this row. The number column never gets here:
            // `draw_lnum_col` only asks for `nrcol` when there is a sign.
            debug_assert!(!nrcol);
            self.draw_col_fill(
                ScreenChar::ascii(b' '),
                SIGN_WIDTH as ::core::ffi::c_int,
                scl_attr,
            );
            return;
        }

        let fill = if nrcol {
            number_width(window) + 1
        } else {
            SIGN_WIDTH as ::core::ffi::c_int
        };
        let attr = if self.sign_cul_attr != 0 {
            self.sign_cul_attr
        } else if sattr.hl_id != 0 {
            syn_id2attr(sattr.hl_id)
        } else {
            0
        };
        // Blank the whole column first, then overwrite the two cells the
        // sign text occupies: in the number column the sign is drawn at
        // the right, with the extra width padding it on the left.
        self.draw_col_fill(
            ScreenChar::ascii(b' '),
            fill,
            hl_combine_attr(scl_attr, attr),
        );
        let sign_pos =
            self.off - SIGN_WIDTH as ::core::ffi::c_int - ::core::ffi::c_int::from(nrcol);
        debug_assert!(sign_pos >= 0);
        with_linebuf(|line| {
            let chars = &mut line.glyphs_mut()[as_index(sign_pos)..];
            chars[0] = sattr.text[0];
            chars[1] = sattr.text[1];
        });
    }
}

// ---------------------------------------------------------------------------
// The number column
// ---------------------------------------------------------------------------

/// Render the line number into `buf`, right-aligned in `numberwidth` columns
/// with a trailing space.
///
/// With `'number'` and `'relativenumber'` both set, the cursor line shows its
/// absolute number *left*-aligned instead — that is what makes it stand out
/// from the relative numbers around it.
#[inline]
fn line_number_str(window: Win, lnum: LineNr, buf: &mut [u8; 32]) {
    let (num, left) = if window.wo_nu() != 0 && window.wo_rnu() == 0 {
        (lnum.get(), false)
    } else {
        let rel = get_cursor_rel_lnum(window, lnum).abs();
        if rel == 0 && window.wo_nu() != 0 && window.wo_rnu() != 0 {
            (lnum.get(), true)
        } else {
            (rel, false)
        }
    };
    let width = usize::try_from(number_width(window)).unwrap_or(0);
    // `snprintf`'s bound: the text is cut to leave room for the NUL.
    let mut out = &mut buf[..31];
    let _ = if left {
        write!(out, "{num:<width$} ")
    } else {
        write!(out, "{num:>width$} ")
    };
    let end = 31 - out.len();
    buf[end] = b'\0';
}

impl WinLineVars {
    /// Whether `CursorLineNr` applies to this row's number column.
    ///
    /// It does on the first screen row of the cursor line, and on the
    /// continuation rows only when `'cursorlineopt'` also contains "line" —
    /// otherwise the highlight follows the number itself, not the column.
    fn use_cursor_line_nr(&self, window: Win) -> bool {
        let culopt = u32::from(window.w_p_culopt_flags());
        window.wo_cul() != 0
            && self.lnum == window.w_cursorline()
            && culopt & OPT_CULOPT_FLAG_NUMBER != 0
            && (self.row == self.startrow + self.filler_lines
                || (self.row > self.startrow + self.filler_lines
                    && culopt & OPT_CULOPT_FLAG_LINE != 0))
    }

    /// The number-column attribute: the right `LineNr*` highlight with the
    /// highest-priority sign `numhl` combined in.
    pub(crate) fn line_number_attr(&mut self, window: Win) -> ::core::ffi::c_int {
        let mut numhl_attr = self.sign_num_attr;
        if self.n_virt_lines - self.filler_todo < self.n_virt_below {
            // A virtual line belonging to the line above takes *its* sign
            // numhl. Looked up once and cached: this runs per row.
            numhl_attr = match self.prev_num_attr {
                Some(attr) => attr,
                None => {
                    // `decor_redraw_signs` fills in the first sign's
                    // `numhl`; with no sign it leaves upstream's -1, which
                    // is looked up again on the next row.
                    let mut attr = -1;
                    decor_redraw_signs(
                        window,
                        window.buffer(),
                        (self.lnum - 2).get(),
                        None,
                        None,
                        None,
                        Some(&mut attr),
                    );
                    if attr > 0 {
                        attr = syn_id2attr(attr);
                    }
                    if attr != -1 {
                        self.prev_num_attr = Some(attr);
                    }
                    attr
                }
            };
        }

        let hlf = if self.use_cursor_line_nr(window) {
            // TODO(vim): can CursorLine stand in when CursorLineNr is unset?
            HLF_CLN
        } else if window.wo_rnu() != 0 && self.lnum < window.cursor().lnum() {
            HLF_LNA
        } else if window.wo_rnu() != 0 && self.lnum > window.cursor().lnum() {
            HLF_LNB
        } else {
            HLF_N
        };
        hl_combine_attr(win_hl_attr(window, hlf), numhl_attr)
    }

    /// Draw the number column: the absolute or relative line number on the
    /// first row of a buffer line, blanks on its continuation rows unless
    /// `'cpoptions'` contains "n".
    pub(crate) fn draw_lnum_col(&mut self, window: Win) {
        let has_cpo_n = cpo_has(CpoFlag::NUMCOL);
        if window.wo_nu() == 0 && window.wo_rnu() == 0 {
            return;
        }
        if self.row != self.startrow + self.filler_lines && has_cpo_n {
            return;
        }
        // With "n" in 'cpoptions' there is no number column on a wrapped
        // line — but 'breakindent' assumes there is one anyway.
        if has_cpo_n
            && window.wo_bri() == 0
            && window.w_skipcol() > ColNr::ZERO
            && self.lnum == window.w_topline()
        {
            return;
        }

        let first_row = self.row == self.startrow + self.filler_lines;
        // 'signcolumn'=number: a sign on this line replaces the number.
        if window.w_minscwidth() == SCL_NUM
            && self.sign_attrs[0].text[0] != ScreenChar::EMPTY
            && first_row
            && self.filler_todo <= 0
        {
            self.draw_sign(true, window, 0);
            return;
        }

        let width = number_width(window) + 1;
        let attr = self.line_number_attr(window);
        let both = window.wo_nu() != 0 && window.wo_rnu() != 0;
        if !(first_row && (window.w_skipcol() == ColNr::ZERO || self.row > 0 || both)) {
            // A continuation row, or the first row of a line whose top is
            // scrolled off with 'smoothscroll': blank.
            self.draw_col_fill(ScreenChar::ascii(b' '), width, attr);
            return;
        }

        let mut buf = [0u8; 32];
        line_number_str(window, self.lnum, &mut buf);
        if window.w_skipcol() > ColNr::ZERO && self.startrow == 0 {
            // Part of this line is scrolled off above: say so by filling
            // the number's padding with dashes.
            for c in buf.iter_mut() {
                if *c != b' ' {
                    break;
                }
                *c = b'-';
            }
        }
        if window.wo_rl() != 0 {
            // Mirror the number itself, between its padding and the space
            // after it.
            let is_white = |c: &u8| *c == b' ' || *c == b'\t';
            let start = buf.iter().position(|c| !is_white(c)).unwrap_or(buf.len());
            let len = buf[start..]
                .iter()
                .position(|c| is_white(c) || *c == b'\0')
                .unwrap_or(buf.len() - start);
            mirror_ascii(&mut buf[start..start + len]);
        }
        self.draw_col_buf(
            window,
            &buf,
            usize::try_from(width).unwrap_or(0),
            attr,
            None,
            false,
        );
    }
}

// ---------------------------------------------------------------------------
// 'statuscolumn'
// ---------------------------------------------------------------------------

impl WinLineVars {
    /// Build and draw the `'statuscolumn'` string for this row.
    ///
    /// Each row gets a `v:virtnum` of its own: 0 on a buffer line's first
    /// row, positive on its wrapped continuation rows, and on its filler rows
    /// -1, -2, ... counting on through the virtual lines below it, which are
    /// drawn with the next line (69160854c5; `comp_pos` numbers a clicked
    /// row the same way).
    ///
    /// The expression can come out wider than the column it was sized for, in
    /// which case this widens `w_nrwidth` and asks for another redraw rather
    /// than truncating; an expression that *errors* resets `'statuscolumn'`
    /// altogether, and the number column goes back to `number_width`.
    ///
    /// `stc` is the line's request, which `build_statuscol_str` fills in.
    pub(crate) fn draw_statuscol(
        &mut self,
        window: Win,
        col_rows: ::core::ffi::c_int,
        stc: &mut StatusCol,
    ) {
        // Filler lines belonging to the line above report that line's
        // number.
        let lnum = self.lnum
            - LineNr::new(i32::from(
                self.n_virt_lines - self.filler_todo < self.n_virt_below,
            ));

        // Count the filler rows' `v:virtnum` down from where the last row of
        // the same line left it, starting over for a new line or redraw.
        // Only above the top line can the line above have virtual lines
        // below it that were scrolled off.
        let last = window.read().w_stc_virtnum.clone();
        let tick = display_tick.get();
        let reset = last.tick != tick || LineNr::new(lnum) != last.lnum;
        let mut reset_virt = if LineNr::new(lnum) == self.lnum {
            self.filler_lines_skip
        } else {
            self.virt_below_skip
        };
        if reset && LineNr::new(lnum) < window.w_topline() {
            let mut virt_below_prev = 0;
            let virt_lines_prev =
                window.virt_lines(lnum - 1, lnum, Some(&mut virt_below_prev), None, true);
            let diff_fill_prev = diff_check_fill(window, LineNr::new(lnum - 1));
            reset_virt += virt_lines_prev + diff_fill_prev - virt_below_prev;
        }
        let filler_virtnum = if reset { -reset_virt } else { last.virtnum }
            - ::core::ffi::c_int::from(self.filler_todo > 0);
        let virtnum = if self.filler_todo > 0 {
            filler_virtnum
        } else {
            self.row - self.startrow - self.filler_lines
        };
        // `v:relnum` is only set on the first row, the first non-filler row
        // and the first filler row belonging to the line.
        let relnum = if virtnum == -reset_virt - 1 || virtnum == 0 {
            get_cursor_rel_lnum(window, LineNr::new(lnum)).abs()
        } else {
            -1
        };
        window.edit().w_stc_virtnum = StcVirtnum {
            tick,
            lnum: LineNr::new(lnum),
            virtnum: filler_virtnum,
        };

        if window.w_statuscol_line_count() != window.w_nrwidth_line_count() {
            // The line count changed. Estimate the full width by building
            // with the largest line number there can be, and widen before
            // anything is drawn.
            window.set_w_statuscol_line_count(window.w_nrwidth_line_count());
            let width = build_statuscol_str(
                window,
                window.w_nrwidth_line_count(),
                window.w_nrwidth_line_count(),
                0,
                stc,
                &self.sign_attrs,
            )
            .width;
            if width > stc.width {
                let addwidth = (width - stc.width).min(MAX_STCWIDTH - stc.width);
                window.set_w_nrwidth(window.w_nrwidth() + addwidth);
                window.set_w_nrwidth_width(window.w_nrwidth());
                if col_rows > 0 {
                    // Only the columns were being redrawn; the text has to
                    // move too now.
                    window.set_w_redr_statuscol(true);
                    window.edit().w_stc_virtnum.lnum = LineNr::ZERO;
                    return;
                }
                stc.width += addwidth;
                window.set_w_valid(window.w_valid().without(WinValid::WCOL));
            }
        }

        let built = build_statuscol_str(
            window,
            LineNr::new(lnum),
            LineNr::new(relnum),
            virtnum,
            stc,
            &self.sign_attrs,
        );
        let width = built.width;
        let was_reset = window.read().w_onebuf_opt.wo_stc.first_byte() == 0;
        if was_reset || (width > stc.width && stc.width < MAX_STCWIDTH) {
            if was_reset {
                // 'statuscolumn' was reset because the expression failed.
                window.set_w_nrwidth_line_count(LineNr::ZERO);
                window.set_w_nrwidth(
                    ::core::ffi::c_int::from(window.wo_nu() != 0 || window.wo_rnu() != 0)
                        * number_width(window),
                );
            } else {
                window.set_w_nrwidth(
                    window.w_nrwidth() + (width - stc.width).min(MAX_STCWIDTH - stc.width),
                );
                window.set_w_nrwidth_width(window.w_nrwidth());
            }
            window.set_w_redr_statuscol(true);
            window.edit().w_stc_virtnum.lnum = LineNr::ZERO;
            return;
        }

        // Draw each segment with the highlight `build_statuscol_str`
        // recorded for it. A `hlrec` entry marks where a new highlight
        // *starts*, so each pass draws the text up to it and then works
        // out the attribute the next stretch takes.
        let scl_attr = win_hl_attr(
            window,
            if use_cursor_line_highlight(window, self.lnum) {
                HLF_CLS
            } else {
                HLF_SC
            },
        );
        let num_attr = self.line_number_attr(window);
        let mut cur_attr = num_attr;
        let mut fold_vcol: Option<&[ColNr]> = None;
        let mut transbuf = [0u8; MAXPATHL as usize];
        let text = &built.text;
        let mut p = 0;
        // A last turn past the runs draws the rest of the text.
        for run in built.hl.iter().map(Some).chain(core::iter::once(None)) {
            // A negative length is "to the end", as upstream's `ssize_t`.
            let textlen = run.map_or(text.len(), |run| run.start).checked_sub(p);
            let src = text.get(p..).unwrap_or_default();
            let translen = transstr_into(src, textlen, &mut transbuf, true);
            // `transbuf` is NUL-terminated after `translen`.
            self.draw_col_buf(window, &transbuf, translen, cur_attr, fold_vcol, false);
            let Some(run) = run else { break };
            // The sign segment takes the sign column's highlight and the
            // number segments the number column's; the fold segment takes
            // none, because `fill_foldcolumn` gave it its own through the
            // user highlight below.
            let base = match run.layer {
                Layer::SignColumn => scl_attr,
                Layer::FoldColumn => 0,
                Layer::Line | Layer::Combined => num_attr,
            };
            let user = match run.highlight {
                Highlight::Group(group) => syn_id2attr(group),
                Highlight::Default | Highlight::User(_) => 0,
            };
            cur_attr = hl_combine_attr(base, user);
            fold_vcol = (run.layer == Layer::FoldColumn).then_some(&stc.fold_vcol[..]);
            p = run.start;
        }
        self.draw_col_fill(ScreenChar::ascii(b' '), stc.width - width, cur_attr);
    }
}

// ---------------------------------------------------------------------------
// 'breakindent' and 'showbreak'
// ---------------------------------------------------------------------------

impl WinLineVars {
    /// Indent a wrapped line's continuation row to match its first row.
    /// `gap_attr` is the highlight still active where the row wrapped.
    pub(crate) fn handle_breakindent(&mut self, window: Win, gap_attr: ::core::ffi::c_int) {
        if window.wo_bri() != 0
            && (self.row > self.startrow + self.filler_lines || self.need_showbreak)
        {
            let attr = if self.diff_hlf != HLF_NONE {
                hl_combine_attr(gap_attr, win_hl_attr(window, self.diff_hlf))
            } else {
                gap_attr
            };
            let mut lines = window.buffer().lines();
            let mut num = get_breakindent_win(window, &lines.line(self.lnum));
            if self.row == self.startrow {
                // The first row of a line whose top is scrolled off: the
                // indent is measured from the second row's left edge.
                num -= win_col_off2(window);
                if self.extra_todo < 0 {
                    num = 0;
                }
            }

            let vcol_before = self.vcol;
            for _ in 0..num {
                // These really are vcols: the indent counts as part of the
                // line for 'colorcolumn' and for the highlighted area.
                let myattr = self.color_col_attr(window, attr);
                put_cell(self.off, ScreenChar::ascii(b' '), myattr, self.vcol);
                self.vcol += 1;
                self.off += 1;
            }

            // Move the start and end of the highlighted area past the
            // indent. The end needs it when 'linebreak' is also set.
            self.inverted.skip_padding(vcol_before, self.vcol);
        }

        if window.w_skipcol() > ColNr::ZERO
            && self.startrow == 0
            && window.wo_wrap() != 0
            && window.w_briopt_sbr()
        {
            self.need_showbreak = false;
        }
    }

    /// Fill a filler line, and draw `'showbreak'` at the start of a wrapped
    /// line's continuation row. `gap_attr` is the highlight still active
    /// where the row wrapped.
    pub(crate) fn handle_showbreak_and_filler(
        &mut self,
        window: Win,
        gap_attr: ::core::ffi::c_int,
    ) {
        let remaining = window.w_view_width() - self.off;
        if self.filler_todo > self.filler_lines - self.n_virt_lines {
            // A virtual line: its text is drawn by the decoration code, so
            // all this owes is the background.
            // TODO(bfredl): check this doesn't inhibit TUI-style
            //               clear-to-end-of-line.
            self.draw_col_fill(ScreenChar::ascii(b' '), remaining, 0);
        } else if self.filler_todo > 0 {
            // A "deleted" diff line.
            self.draw_col_fill(window.fcs_diff(), remaining, win_hl_attr(window, HLF_DED));
        }

        if window.has_showbreak() && self.need_showbreak {
            // 'showbreak' over the still-active highlight over
            // 'cursorline', 'showbreak' winning.
            let attr = hl_combine_attr(self.cursorline_attr, gap_attr);
            let attr = hl_combine_attr(attr, win_hl_attr(window, HLF_AT));
            let vcol_before = self.vcol;
            window
                .with_showbreak(|sbr| self.draw_col_buf(window, sbr, sbr.len(), attr, None, true));

            // As in `handle_breakindent`: move the highlighted area past
            // what was just drawn.
            self.inverted.skip_padding(vcol_before, self.vcol);
        }

        if window.w_skipcol() == ColNr::ZERO
            || self.startrow > 0
            || window.wo_wrap() == 0
            || !window.w_briopt_sbr()
        {
            self.need_showbreak = false;
        }
    }
}
