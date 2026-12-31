//! Cells that stand for something other than the character under them.
//!
//! A Tab becomes a run of blanks or `'listchars'` "tab" characters; an
//! unprintable character becomes `^X` or `<xx>`; the line break itself can
//! become a `'listchars'` "eol" or a highlighted blank; a row that starts or
//! stops part-way through the line gets the "precedes" and "extends" markers;
//! a closed fold replaces the whole line with its `'foldtext'`; and a
//! concealed run becomes one stand-in character followed by nothing at all.
//!
//! What these have in common is that they all set up a run in
//! [`WinLineVars::extra_todo`] and hand the first cell of it back to the loop.

#![forbid(unsafe_code)]

use super::*;
use crate::decoration::conceal_replacement;
use crate::grid::with_linebuf;
use crate::mbyte::Codepoint;
use crate::narrow::{as_index, count_as_int};
use crate::normal::{visual_active, visual_anchor, visual_mode};

impl Cells {
    /// Show the `'listchars'` "precedes" character in column zero of a row
    /// that starts part-way into the line.
    pub(super) fn draw_precedes(&mut self, wlv: &mut WinLineVars, window: Win) {
        let scrolled = if window.wo_wrap() != 0 {
            let skipcol = window.w_skipcol();
            skipcol > ColNr::ZERO && wlv.row == 0
        } else {
            window.w_leftcol() > ColNr::ZERO
        };
        if self.lcs_prec_todo == ScreenChar::EMPTY
            || window.wo_list() == 0
            || !scrolled
            || wlv.filler_todo > 0
            || wlv.skip_cells > 0
            || self.cell_char == ScreenChar::EMPTY
        {
            return;
        }
        self.lcs_prec_todo = ScreenChar::EMPTY;
        if self.cell_wide() {
            // The "precedes" character overwrites a double-width one;
            // fill up its other half.
            wlv.extra_fill = ScreenChar::ascii(MB_FILLER_CHAR);
            wlv.extra_last = ScreenChar::EMPTY;
            if wlv.extra_todo > 0 {
                self.extra_todo_next = wlv.extra_todo;
                self.extra_attr_next = Some(wlv.extra_attr);
                wlv.n_attr = (wlv.n_attr + 1).max(2);
            } else {
                wlv.n_attr = 2;
            }
            wlv.extra_todo = 1;
            wlv.extra_attr = win_hl_attr(window, HLF_AT);
        }
        self.cell_char = window.lcs_prec();
        self.compose_wide = false;
        self.char_code = schar_get_first_codepoint(self.cell_char);
        self.attr_before_prec = wlv.char_attr;
        wlv.char_attr = win_hl_attr(window, HLF_AT);
        self.prec_attr_todo = 1;
    }

    /// Show the `'listchars'` "extends" character in the last column when the
    /// line goes on past the right edge.
    pub(super) fn draw_extends(&mut self, wlv: &mut WinLineVars, window: Win) {
        let lcs_ext = get_lcs_ext(window);
        if lcs_ext == ScreenChar::EMPTY
            || wlv.filler_todo > 0
            || wlv.col != self.view_width - 1
            || self.has_foldtext
        {
            return;
        }
        if self.has_decor
            && self.byte() == b'\0'
            && self.lcs_eol == ScreenChar::EMPTY
            && self.lcs_eol_todo
        {
            // Tricky: there might be a virtual text just *after* the last
            // character.
            decor_redraw_col(
                window,
                self.byte_col(),
                -1,
                false,
                self.decor_provider_end_col - 1,
            );
        }
        if self.byte() != b'\0'
            || (self.lcs_eol != ScreenChar::EMPTY && self.lcs_eol_todo)
            || (wlv.extra_todo > 0
                && (wlv.extra_fill != ScreenChar::EMPTY || wlv.extra.byte() != b'\0'))
            || (self.may_have_inline_virt && wlv.has_more_inline_virt(self.byte_col()))
        {
            self.cell_char = lcs_ext;
            self.compose_wide = false;
            wlv.char_attr = win_hl_attr(window, HLF_AT);
            self.char_code = schar_get_first_codepoint(self.cell_char);
        }
    }

    /// Render `'foldtext'` into the scratch buffer and set up the `'fold'`
    /// fill that follows it.
    pub(super) fn fold_text(&mut self, wlv: &mut WinLineVars, window: Win) {
        if self.draw_folded
            && self.has_foldtext
            && wlv.extra_todo == 0
            && wlv.col == self.text_start_col
        {
            let lnume = wlv.lnum + wlv.foldinfo.fi_lines - 1;
            let mut scratch = [b' '; FOLD_TEXT_LEN as usize];
            match get_foldtext(window, wlv.lnum, lnume, wlv.foldinfo, &mut scratch) {
                FoldText::Scratch => wlv.extra.set(&scratch),
                FoldText::Chunks(chunks) => {
                    // The line's own, freed when it is done; nothing was
                    // in the slot, so nothing is dropped here.
                    self.fold_vt = ManuallyDrop::new(chunks);
                    wlv.extra.set(&scratch);
                }
                FoldText::Owned(text) => wlv.extra.set(text.as_bytes_with_nul()),
            }
            let text_len = wlv.extra.rest().len() - 1;
            wlv.extra_todo = ::core::ffi::c_int::try_from(text_len).unwrap_or(0);
            wlv.extra_fill = ScreenChar::EMPTY;
            wlv.extra_last = ScreenChar::EMPTY;
            // Evaluating 'foldtext' may have changed the line.
            self.recopy_line(window, wlv.lnum);
        }

        // Fill the rest of the row with the 'fold' fillchar — after the
        // fold text, or after the "eol" listchar for a transparent one.
        if self.draw_folded
            && wlv.extra_todo == 0
            && wlv.col < self.view_width
            && (self.has_foldtext
                || (self.byte() == b'\0'
                    && (window.wo_list() == 0
                        || !self.lcs_eol_todo
                        || self.lcs_eol == ScreenChar::EMPTY)))
        {
            wlv.extra_fill = window.fcs_fold();
            wlv.extra_last = ScreenChar::EMPTY;
            wlv.extra_todo = self.view_width - wlv.col;
            // Search highlighting stops at the first filler character.
            self.search_attr = 0;
        }

        if self.draw_folded && wlv.extra_todo != 0 && wlv.col >= self.view_width {
            // Truncate the folding.
            wlv.extra_todo = 0;
        }
    }

    /// Invert one cell past the end of the text, for a Visual selection that
    /// includes the line break or an `'hlsearch'` match that ends there.
    pub(super) fn highlight_at_eol(&mut self, wlv: &mut WinLineVars, window: Win) {
        if self.cell_char != ScreenChar::EMPTY || self.eol_extra_cell != 0 {
            return;
        }
        // Does the previous column start a search match?
        let prevcol_hl_flag = get_prevcol_hl_flag(window, ColNr::new(self.byte_col() - 1));
        let want = self.lcs_eol_todo
            && ((self.area_attr != 0
                && wlv.inverted.starts_at(wlv.vcol)
                && (!visual_mode().is_block()
                    || wlv.lnum == visual_anchor().lnum
                    || wlv.lnum == Win::current().cursor().lnum()))
                || prevcol_hl_flag);
        if !want {
            return;
        }
        if wlv.col >= self.view_width {
            // At the window boundary, highlight the last character
            // instead — better than nothing.
            wlv.off -= 1;
            wlv.col -= 1;
        } else {
            // Add a blank character to highlight.
            with_linebuf(|line| line.glyphs_mut()[as_index(wlv.off)] = ScreenChar::ascii(b' '));
        }
        if self.area_attr == 0 && !self.has_fold {
            // Use the attributes of the highest-priority match.
            get_search_match_hl(window, ColNr::new(self.byte_col()), &mut wlv.char_attr);
        }
        let eol_attr = if wlv.cursorline_attr != 0 {
            hl_combine_attr(wlv.cursorline_attr, wlv.char_attr)
        } else {
            wlv.char_attr
        };
        with_linebuf(|line| {
            line.attrs_mut()[as_index(wlv.off)] = eol_attr as ScreenAttr;
            line.vcols_mut()[as_index(wlv.off)] = wlv.vcol;
        });
        wlv.col += 1;
        wlv.off += 1;
        wlv.vcol += 1;
        self.eol_extra_cell = 1;
    }

    /// A character that cannot be put on the screen as itself: a Tab, the NUL
    /// that ends the line, or something that shows as `^X` or `<xx>`.
    pub(super) fn unprintable(&mut self, wlv: &mut WinLineVars, window: Win) {
        if self.char_code == ::core::ffi::c_int::from(TAB)
            && (window.wo_list() == 0 || window.lcs_tab1() != ScreenChar::EMPTY)
        {
            self.tab(wlv, window);
        } else if self.cell_char == ScreenChar::EMPTY && self.wants_eol_cell(wlv, window) {
            self.eol_cell(wlv, window);
        } else if self.cell_char != ScreenChar::EMPTY {
            self.escaped(wlv, window);
        } else if visual_active()
            && (visual_mode().is_block() || visual_mode().is_char())
            && virtual_active(window)
            && wlv.inverted.runs_past(wlv.vcol)
            && wlv.col < self.view_width
        {
            // With 'virtualedit' the selection can run past the end of the
            // line; draw a blank for it.
            self.char_code = ::core::ffi::c_int::from(b' ');
            self.cell_char = ScreenChar::from_char(Codepoint::new(self.char_code));
            self.compose_wide = false;
            // Put the pointer back at the NUL.
            self.pos -= 1;
        }
    }

    /// Turn a Tab into the cells it occupies.
    pub(super) fn tab(&mut self, wlv: &mut WinLineVars, window: Win) {
        let lcs = &window.read().w_p_lcs_chars;
        let (mut lcs_tab1, mut lcs_tab2, mut lcs_tab3) = (lcs.tab1, lcs.tab2, lcs.tab3);
        if window.wo_list() != 0
            && lcs.leadtab1 != ScreenChar::EMPTY
            && self.byte_col() < self.leadcol.get()
        {
            lcs_tab1 = lcs.leadtab1;
            lcs_tab2 = lcs.leadtab2;
            lcs_tab3 = lcs.leadtab3;
        }

        // The Tab's width depends on the column. A Tab at the start of a
        // row is sized before the row's 'showbreak'/'breakindent' (see
        // `charsize_regular`).
        let mut vcol_adjusted = wlv.vcol.get();
        if vcol_adjusted == self.lc.prefix_vcol + self.lc.prefix_width && window.wo_wrap() != 0 {
            vcol_adjusted = self.lc.prefix_vcol;
        }
        if self.lc.tab_vcol >= 0 {
            // A wide replacement's filler must not change the source Tab's
            // width.
            vcol_adjusted = self.lc.tab_vcol;
            self.lc.tab_vcol = -1;
        }
        // Tab stops count the cells hidden by extmark-conceal.
        vcol_adjusted += wlv.extconceal_off;
        let mut tab_len = window.w_buffer().tab_padding(ColNr::new(vcol_adjusted)) - 1;
        // What concealing swallowed before the Tab, which it makes up for.
        let concealed = wlv.vcol_off_co + wlv.extconceal_off;

        if window.wo_lbr() == 0 || window.wo_list() == 0 {
            wlv.extra_todo = tab_len;
        } else {
            let saved_nextra = wlv.extra_todo;
            if concealed > 0 {
                // There are characters to conceal.
                tab_len += concealed;
            }
            // The bogus columns from before `fix_for_boguscols` above.
            if lcs_tab1 != ScreenChar::EMPTY && wlv.old_boguscols > 0 && wlv.extra_todo > tab_len {
                tab_len += wlv.extra_todo - tab_len;
            }
            if tab_len > 0 {
                // With 'linebreak' the Tab is spelled out rather than
                // repeated, so it needs a buffer of its own.
                //
                // Both corrections below are genuinely negative sometimes
                // — a one-byte "tab3" after a two-byte "tab2", and an
                // `extra_todo` shorter than the Tab — so the running total is
                // signed. Upstream lets `size_t` wrap through the same
                // arithmetic and relies on the total coming back positive.
                let tab2_len = schar_len(lcs_tab2).cast_signed();
                let mut len = tab_len as isize * tab2_len;
                if lcs_tab3 != ScreenChar::EMPTY {
                    len += schar_len(lcs_tab3).cast_signed() - tab2_len;
                }
                if wlv.extra_todo > 0 {
                    len += (wlv.extra_todo - tab_len) as isize;
                }
                let len = len.cast_unsigned();
                self.cell_char = lcs_tab1;
                self.compose_wide = false;
                self.char_code = schar_get_first_codepoint(self.cell_char);
                let buf = wlv.extra.set_room(len);
                buf[..len].fill(b' ');
                let mut rest: &mut [u8] = buf;
                for i in 0..tab_len {
                    if rest[0] == b'\0' {
                        tab_len = i;
                        break;
                    }
                    // The last cell takes "tab3" when there is one.
                    let lcs_here = if lcs_tab3 != ScreenChar::EMPTY && i == (tab_len - 1) {
                        lcs_tab3
                    } else {
                        lcs_tab2
                    };
                    let slen = schar_get_adv(&mut rest, lcs_here);
                    wlv.extra_todo +=
                        count_as_int(slen) - ::core::ffi::c_int::from(saved_nextra > 0);
                }
                if concealed > 0 {
                    // `fix_for_boguscols` below adds it back.
                    wlv.extra_todo -= concealed;
                }
            }
        }

        {
            let vc_saved = concealed;
            // Tab alignment has to be the same whatever 'conceallevel'
            // says, so a Tab compensates for every concealed character
            // before it and resets the counters. That is also why a Tab
            // can be wider than 'tabstop'.
            wlv.fix_for_boguscols();
            if !self.cc.extconceal {
                wlv.tab_absorb_extconceal();
            }
            // Put back what the line below needs to get the Tab's own
            // highlight right.
            if wlv.extra_todo == (tab_len + vc_saved)
                && window.wo_list() != 0
                && window.read().w_p_lcs_chars.tab1 != ScreenChar::EMPTY
            {
                tab_len += vc_saved;
            }
        }

        if window.wo_list() != 0 {
            self.cell_char = if wlv.extra_todo == 0 && lcs_tab3 != ScreenChar::EMPTY {
                lcs_tab3
            } else {
                lcs_tab1
            };
            self.compose_wide = false;
            if window.wo_lbr() != 0 && wlv.extra.byte() != b'\0' {
                // Using the run's text from above.
                wlv.extra_fill = ScreenChar::EMPTY;
            } else {
                wlv.extra_fill = lcs_tab2;
            }
            wlv.extra_last = lcs_tab3;
            wlv.n_attr = tab_len + 1;
            wlv.extra_attr = win_hl_attr(window, HLF_0);
            self.attr_before_run = wlv.char_attr;
        } else {
            wlv.extra_last = ScreenChar::EMPTY;
            wlv.extra_fill = ScreenChar::ascii(b' ');
            self.cell_char = ScreenChar::ascii(b' ');
        }
        self.char_code = schar_get_first_codepoint(self.cell_char);
    }

    /// Draw an unprintable character in its `^X` or `<xx>` form.
    pub(super) fn escaped(&mut self, wlv: &mut WinLineVars, window: Win) {
        let shown = transchar_buf(window.buffer_or_none(), Codepoint::new(self.char_code));
        let len = shown.iter().position(|&c| c == 0).unwrap_or(shown.len());
        let mut shown = shown;
        let text = &mut shown[..len];
        if wlv.extra_todo == 0 {
            wlv.extra_todo = u8::try_from(self.char_code).map_or(0, byte2cells) - 1;
        }
        if DY_FLAGS.get() & OPT_DY_FLAG_UHEX != 0 && window.wo_rl() != 0 {
            // Reverse "<12>".
            text.reverse();
        }
        (wlv.extra_fill, wlv.extra_last) = (ScreenChar::EMPTY, ScreenChar::EMPTY);
        // The first byte is this cell; the rest is the run.
        let unprintable = self.char_code;
        let first = text.first().copied().unwrap_or(0);
        self.char_code = ::core::ffi::c_int::from(first);
        let tail = text.get(1..).unwrap_or_default();
        if window.wo_lbr() != 0 {
            // With 'linebreak' the escape has to be padded out to the
            // width the character would have had -- or cut to it, as
            // upstream's terminator cuts it.
            let room = usize::try_from(wlv.extra_todo).unwrap_or(0);
            let buf = wlv.extra.set_room(room);
            buf[..room].fill(b' ');
            let kept = tail.len().min(room);
            buf[..kept].copy_from_slice(&tail[..kept]);
        } else {
            wlv.extra_todo = u8::try_from(unprintable).map_or(0, byte2cells) - 1;
            wlv.extra.set(tail);
        }
        wlv.n_attr = wlv.extra_todo + 1;
        wlv.extra_attr = win_hl_attr(window, HLF_8);
        self.attr_before_run = wlv.char_attr;
        self.cell_char = ScreenChar::ascii(first);
    }

    /// Should a cell be drawn for the line break itself?
    ///
    /// Either because `'list'` asks for one, or because a Visual or
    /// `'incsearch'` range includes the break and needs somewhere to show it.
    pub(super) fn wants_eol_cell(&self, wlv: &WinLineVars, window: Win) -> bool {
        (window.wo_list() != 0
            || (wlv.inverted.reaches_eol(wlv.vcol)
                && !visual_mode().is_block()
                && wlv.col < self.view_width))
            && self.lcs_eol_todo
            && self.lcs_eol != ScreenChar::EMPTY
    }

    /// Draw the `'listchars'` "eol" character, or a highlighted blank standing
    /// for the line break.
    pub(super) fn eol_cell(&mut self, wlv: &mut WinLineVars, window: Win) {
        // For a diff line the highlighting continues after the "$".
        if wlv.diff_hlf == HLF_NONE && wlv.line_attr == 0 && wlv.line_attr_lowprio == 0 {
            if !(self.area_highlighting
                && virtual_active(window)
                && wlv.inverted.runs_past(wlv.vcol))
            {
                // Under 'virtualedit' a Visual selection may extend past
                // the end of the line, and then the run has to survive.
                wlv.extra.set(b"");
            }
            wlv.extra_todo = 0;
        }
        self.cell_char =
            if window.wo_list() != 0 && window.read().w_p_lcs_chars.eol != ScreenChar::EMPTY {
                window.lcs_eol()
            } else {
                ScreenChar::ascii(b' ')
            };
        self.compose_wide = false;
        self.lcs_eol_todo = false;
        // Put the pointer back at the NUL.
        self.pos -= 1;
        wlv.extra_attr = win_hl_attr(window, HLF_AT);
        wlv.n_attr = 1;
        self.char_code = schar_get_first_codepoint(self.cell_char);
    }

    /// Concealment: either replace the first character of a concealed run with
    /// one stand-in character, or drop the cell entirely.
    pub(super) fn conceal(&mut self, wlv: &mut WinLineVars, window: Win) {
        let cc = self.cc.clone();
        let syntax_conceal = self.syntax_flags.has(SynFlags::CONCEAL);
        let wants_conceal = self.lc.enabled
            && !(cc.extconceal && self.did_decrement_ptr)
            && !self.line_break_past_edge(wlv)
            && (cc.reflow || syntax_conceal || self.has_match_conc > 0 || self.decor_conceal > 0);
        if !wants_conceal {
            self.prev_syntax_id = 0;
            self.is_concealing = false;
            return;
        }

        wlv.char_attr = self.conceal_attr;
        // A match, then an extmark, then the syntax item supplies the
        // replacement.
        let (_, decor_char, decor_attr) = decor_conceal();
        let match_cchar = self.has_match_conc != 0 && self.match_conc != 0;
        let decor_cchar =
            !match_cchar && self.decor_conceal != 0 && decor_char != ScreenChar::EMPTY;
        let cchar = if match_cchar {
            ScreenChar::from_char(Codepoint::new(self.match_conc))
        } else if decor_cchar {
            decor_char
        } else if syntax_conceal && syn_get_sub_char() != 0 {
            ScreenChar::from_char(Codepoint::new(syn_get_sub_char()))
        } else {
            ScreenChar::EMPTY
        };
        // The first character of a concealed run shows the stand-in; the
        // rest of the run shows nothing.
        let is_start = (self.prev_syntax_id != self.syntax_seqnr && syntax_conceal)
            || self.has_match_conc > 1
            || self.decor_conceal > 1;
        let replacement = if cc.reflow {
            cc.cchar
        } else {
            conceal_replacement(window, is_start, cchar)
        };
        if replacement == ScreenChar::EMPTY {
            if wlv.skip_cells == 0 {
                self.is_concealing = true;
                wlv.skip_cells = 1;
            }
            return;
        }

        if cc.extconceal && cc.lbr_body > 0 {
            wlv.extra_todo = cc.lbr_body - 1;
        } else if self.cell_wide() {
            // The first concealed character is double-width, so one more
            // virtual column goes with it.
            wlv.extra_todo += 1;
        }
        self.cell_char = replacement;
        self.compose_wide = false;
        if (decor_cchar || (cc.reflow && decor_char != ScreenChar::EMPTY)) && decor_attr != 0 {
            wlv.char_attr = decor_attr;
        } else if cc.reflow && cc.attr != 0 {
            wlv.char_attr = cc.attr;
        }
        if cc.reflow || (self.decor_conceal > 0 && cc.has_slot) {
            self.cc.replacement_extra = schar_cells(replacement) - 1;
        }
        self.char_code = schar_get_first_codepoint(self.cell_char);
        self.prev_syntax_id = self.syntax_seqnr;

        if cc.reflow {
            // Source cells less replacement cells: negative for a wider
            // replacement.
            wlv.extconceal_off += wlv.extra_todo - self.cc.replacement_extra;
        } else {
            if wlv.extra_todo > 0 {
                wlv.vcol_off_co += wlv.extra_todo;
            }
            wlv.vcol += wlv.extra_todo;
            if self.is_wrapped && wlv.extra_todo > 0 {
                wlv.boguscols += wlv.extra_todo;
                wlv.col += wlv.extra_todo;
            }
        }
        // A replacement before a 'linebreak' still pads out the row.
        wlv.extra_todo = if cc.extconceal { cc.lbr_tail } else { 0 };
        if wlv.extra_todo > 0 {
            wlv.extra_fill = ScreenChar::ascii(b' ');
            wlv.extra_last = ScreenChar::EMPTY;
        }
        wlv.n_attr = 0;
    }
}
