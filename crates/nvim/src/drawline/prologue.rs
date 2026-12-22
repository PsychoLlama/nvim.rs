//! `win_line`'s setup half: everything decided once for a buffer line, before
//! the character loop starts.
//!
//! Drawing one screen line is two jobs. This module is the first: work out
//! *what* the line is — which text, starting at which virtual column, with
//! which highlighting sources active — and leave the character loop with
//! nothing to decide per cell that could have been decided per line. The
//! answers arrive in two places: the shared [`WinLineVars`], which the column
//! and virtual-text drawers also read, and [`LineSetup`], which is the
//! character loop's own half of the contract.
//!
//! The order things happen in is load-bearing beyond the obvious data
//! dependencies: `win_hl_attr` hands out attribute ids as it is asked for
//! them, so a highlight looked up out of order gets a different id and the
//! whole grid's attribute numbering shifts. Every lookup here is where
//! upstream put it.

#![forbid(unsafe_code)]

use super::*;
use crate::decoration::MT_META_INLINE;
use crate::mbyte::Codepoint;
use crate::narrow::as_index;
use crate::narrow::count_as_int;
use crate::narrow::len_as_int;
use crate::normal::{VisualSelection, visual_active, visual_selection};
use crate::option::vars::P_SEL;
use crate::optionstr::OptString;
use crate::pos::MAXCOL;
use crate::spell::SMT_ALL;
use ::diffblocks::LineKind;

/// Work out everything about `wlv.lnum` that does not depend on which cell is
/// being drawn, and leave `wlv` ready for the character loop.
///
/// `col_rows` is non-zero when only the columns left of the text are being
/// redrawn, which skips most of this; `concealed` says the line is hidden
/// behind a decoration.
///
/// `wlv` must have been initialised for this line (`lnum`, `foldinfo`,
/// `startrow`).
pub(crate) fn prepare_line(
    wlv: &mut WinLineVars,
    window: Win,
    endrow: ::core::ffi::c_int,
    col_rows: ::core::ffi::c_int,
    concealed: bool,
    spv: &mut SpellVars,
    nextline: &mut SpellLookahead,
) -> LineSetup {
    let lnum = wlv.lnum;
    let mut s = LineSetup::new(window, wlv, concealed);

    if col_rows == 0 && s.draw_text {
        // `extra_check` is the character loop's "nothing here needs the
        // slow path" test; every source of per-character work sets it.
        s.extra_check = window.wo_lbr() != 0;
        s.start_syntax(window, lnum);
        s.check_decor_providers = true;

        // 'colorcolumn'; a terminal buffer never shows one.
        wlv.color_col =
            if window.w_buffer().terminal().is_none() && !window.read().w_p_cc_cols.is_empty() {
                0
            } else {
                NO_COLOR_COL
            };
        wlv.advance_color_col(window, (wlv.vcol - wlv.vcol_off_co).get());

        if window.w_buffer() == Win::current().w_buffer()
            && let Some(sel) = visual_selection()
        {
            s.visual_area(wlv, window, sel);
        } else if SEARCH_HL_MATCH.get()
            && window.raw() == Win::current_raw()
            && !s.has_foldtext
            && lnum >= Win::current().cursor().lnum()
            && lnum <= Win::current().cursor().lnum() + SEARCH_MATCH_LINES.get()
        {
            s.incsearch_area(wlv, window);
        }
    }

    s.bg_attr = win_bg_attr(window);
    s.diff_state(wlv, window);
    s.filler_lines(wlv, window);
    s.cursorline(wlv, window);
    s.signs_and_statuscolumn(wlv, window);
    s.line_attr_save = wlv.line_attr;
    s.line_attr_lowprio_save = wlv.line_attr_lowprio;

    if s.draw_text {
        s.line.fill(window.buffer(), lnum);
    }
    if spv.spv_has_spell && col_rows == 0 && s.draw_text {
        s.spell_line_start(window, lnum, spv, nextline);
    }

    s.lcs_eol = window.lcs_eol();
    s.lcs_prec_todo = window.lcs_prec();
    if window.wo_list() != 0 && !s.has_foldtext && s.draw_text {
        s.listchars_columns(window);
    }

    // 'nowrap', or 'wrap' with a line scrolled sideways: advance to the
    // first character that is on screen.
    s.start_vcol = if window.wo_wrap() != 0 {
        if wlv.startrow == 0 {
            window.w_skipcol().get()
        } else {
            0
        }
    } else {
        window.w_leftcol().get()
    };
    if s.has_foldtext {
        wlv.vcol = ColNr::new(s.start_vcol);
    } else if s.start_vcol > 0 && col_rows == 0 {
        s.skip_to_start_vcol(wlv, window, spv);
    }

    if s.check_decor_providers {
        let at = ColNr::try_from(s.pos).unwrap_or(ColNr::MAX);
        s.decor_provider_end_col =
            decor_providers_setup(endrow - wlv.startrow, s.start_vcol == 0, lnum, at, window);
        // A provider is Lua and may have changed the buffer under us.
        s.line.fill(window.buffer(), lnum);
    }

    decor_redraw_line(window, (lnum - 1).get());
    if !s.has_decor && decor_has_more_decorations(window, (lnum - 1).get()) {
        s.has_decor = true;
        s.extra_check = true;
    }
    // 'linebreak' looks ahead over what the next word displays.
    if window.wo_lbr() != 0
        && col_rows == 0
        && s.draw_text
        && !s.has_foldtext
        && line_has_extconceal(window, lnum)
    {
        conceal_spans_collect(window, (lnum - 1).get(), &mut s.lc.spans);
    }

    // An empty range never starts; doing it once here saves testing for it
    // on every character.
    wlv.inverted.drop_empty();

    if col_rows == 0 && s.draw_text && !s.has_foldtext {
        let at = ColNr::try_from(s.pos).unwrap_or(ColNr::MAX);
        // `|=`, not `||`: `prepare_search_hl_line` runs either way. A
        // multi-line regexp may move the memline's line, but not the copy.
        s.area_highlighting |= prepare_search_hl_line(
            window,
            lnum,
            at,
            &mut s.search_attr,
            &mut s.search_attr_from_match,
        );
    }

    // Insert-mode completion highlights the text it inserted.
    if STATE.get() & MODE_INSERT != 0
        && ins_compl_win_active(window)
        && (s.in_curline || ins_compl_lnum_in_range(lnum))
    {
        s.area_highlighting = true;
    }

    wlv.start_line(window);

    // The `:terminal` attributes themselves are filled in by the caller:
    // see [`LineSetup::has_terminal`].
    if window.w_buffer().terminal().is_some() {
        s.has_terminal = true;
        s.extra_check = true;
    }
    s.may_have_inline_virt = !s.has_foldtext && buf_meta_total(window.buffer(), MT_META_INLINE) > 0;

    s
}

impl LineSetup {
    /// The facts about the window and the line everything else is decided
    /// against, plus "nothing found yet" for the rest.
    fn new(window: Win, wlv: &WinLineVars, concealed: bool) -> Self {
        let has_fold = wlv.foldinfo.fi_level != 0 && wlv.foldinfo.fi_lines > 0;
        let has_foldtext = has_fold && window.read().w_onebuf_opt.wo_fdt.is_set();
        LineSetup {
            // First, because `win_hl_attr` hands out attribute ids in the
            // order it is asked for them.
            conceal_attr: win_hl_attr(window, HLF_CONCEAL),
            view_width: window.w_view_width(),
            view_height: window.w_view_height(),
            in_curline: window.raw() == Win::current_raw()
                && wlv.lnum == Win::current().cursor().lnum(),
            has_fold,
            has_foldtext,
            is_wrapped: window.wo_wrap() != 0 && !has_fold,
            // The line one past the end of the buffer exists only to carry
            // the filler lines below the last one.
            draw_text: !concealed && wlv.lnum != window.w_buffer().line_count() + 1,
            start_vcol: 0,
            bg_attr: 0,
            may_have_inline_virt: false,
            has_terminal: false,
            lc: LineConceal::new(window, wlv.lnum, has_fold),

            line: HeldLine::take(),
            pos: 0,
            trailcol: ColNr::MAX,
            leadcol: ColNr::ZERO,
            lcs_eol: ScreenChar::EMPTY,
            lcs_prec_todo: ScreenChar::EMPTY,
            in_multispace: false,
            multispace_pos: 0,

            area_highlighting: false,
            extra_check: false,
            has_syntax: false,
            has_decor: false,
            vi_attr: 0,
            search_attr: 0,
            search_attr_from_match: false,
            lnum_in_visual_area: false,
            cul_screenline: false,
            left_curline_col: 0,
            right_curline_col: 0,
            line_attr_save: 0,
            line_attr_lowprio_save: 0,

            line_changes: DiffLine::default(),
            change_index: None,
            change_start: MAXCOL,
            change_end: -1,

            statuscol: StatusCol::default(),
            virt_lines: ManuallyDrop::new(Vec::new()),
            total_virt_rows: 0,
            check_decor_providers: false,
            decor_provider_end_col: 0,

            nextlinecol: 0,
            nextline_idx: 0,
            spell_attr: 0,
            word_end: 0,
            cur_checked_col: 0,
        }
    }

    /// Start syntax highlighting for this line, unless the buffer's syntax has
    /// already gone wrong or has been found too slow.
    ///
    /// An error raised while parsing disables syntax for the buffer rather
    /// than being reported once per redraw.
    fn start_syntax(&mut self, window: Win, lnum: LineNr) {
        if !syntax_present(window)
            || window.syntax().read().syntax.b_syn_error
            || window.syntax().read().syntax.b_syn_slow
            || self.has_foldtext
        {
            return;
        }
        let save_did_emsg = DID_EMSG.get();
        DID_EMSG.set(0);
        window.syntax_start(lnum);
        if DID_EMSG.get() != 0 {
            window.set_syn_error();
        } else {
            DID_EMSG.set(save_did_emsg);
            if !window.syntax().read().syntax.b_syn_slow {
                self.has_syntax = true;
                self.extra_check = true;
            }
        }
    }

    /// The inverted range for an active Visual selection.
    fn visual_area(&mut self, wlv: &mut WinLineVars, window: Win, sel: VisualSelection) {
        let lnum = wlv.lnum;
        // Both ends by value: nothing here writes through either.
        let cursor = Win::current().w_cursor();
        let (mut top, bot) = if ltoreq(cursor, sel.anchor) {
            (cursor, sel.anchor)
        } else {
            (sel.anchor, cursor)
        };
        self.lnum_in_visual_area = lnum >= top.lnum && lnum <= bot.lnum;
        if sel.mode.is_block() {
            // Blockwise: the columns were worked out for the whole
            // selection when it last moved.
            if self.lnum_in_visual_area {
                wlv.inverted = Inversion::new(
                    vcol2disp_vcol(window, lnum, window.w_old_cursor_fcol()),
                    vcol2disp_vcol(window, lnum, window.w_old_cursor_lcol()),
                );
            }
        } else {
            if lnum > top.lnum && lnum <= bot.lnum {
                wlv.inverted = Inversion::new(ColNr::ZERO, ColNr::MAX);
            } else if lnum == top.lnum {
                wlv.inverted = if sel.mode.is_line() {
                    Inversion::new(ColNr::ZERO, ColNr::MAX)
                } else {
                    let from = getvvcol_disp(window, &mut top).0;
                    // On an empty line, invert the one cell past its end.
                    let to = if gchar_pos(&top) == Codepoint::NUL {
                        from + 1
                    } else {
                        ColNr::MAX
                    };
                    Inversion::new(from, to)
                };
            }
            if !sel.mode.is_line() && lnum == bot.lnum {
                if P_SEL.first_byte() == b'e' && bot.col == ColNr::ZERO && bot.coladd == 0 {
                    // 'selection' "exclusive" and the selection stops at
                    // the start of this line: none of it is here.
                    wlv.inverted = Inversion::NONE;
                } else if bot.col == ColNr::MAX {
                    wlv.inverted.set_to(ColNr::MAX);
                } else {
                    let mut pos = bot;
                    let to = if P_SEL.first_byte() == b'e' {
                        getvvcol_disp(window, &mut pos).0
                    } else {
                        getvvcol_disp(window, &mut pos).2 + 1
                    };
                    wlv.inverted.set_to(to);
                }
            }
        }

        if wlv.inverted.from().is_some() {
            self.area_highlighting = true;
            self.vi_attr = win_hl_attr(window, HLF_V);
        }
    }

    /// The inverted range for `'incsearch'` and `:s///c`.
    fn incsearch_area(&mut self, wlv: &mut WinLineVars, window: Win) {
        let lnum = wlv.lnum;
        let from = if lnum == Win::current().cursor().lnum() {
            let win = Win::current();
            getvcol_disp(win, &mut win.cursor().get()).0
        } else {
            ColNr::ZERO
        };
        let mut to = if lnum == Win::current().cursor().lnum() + SEARCH_MATCH_LINES.get() {
            let mut pos = Pos {
                lnum,
                col: SEARCH_MATCH_ENDCOL.get(),
                coladd: 0,
            };
            getvcol_disp(Win::current(), &mut pos).0
        } else {
            ColNr::MAX
        };
        // Do at least one character; the match can be past the end of the
        // line.
        if from == to && SEARCH_MATCH_ENDCOL.get() != ColNr::ZERO {
            to = from + 1;
        }
        wlv.inverted = Inversion::new(from, to);
        self.area_highlighting = true;
        self.vi_attr = win_hl_attr(window, HLF_I);
    }

    /// Diff-mode state for this line: how many filler lines it needs above it
    /// and which diff highlight its text takes.
    fn diff_state(&mut self, wlv: &mut WinLineVars, window: Win) {
        let status = diff_status(window, wlv.lnum);
        wlv.filler_lines = status.filler;
        // An added line, either because the status says so or because
        // the change scan found nothing to narrow it to.
        let is_added = match status.line {
            LineKind::Same => return,
            LineKind::Added => true,
            LineKind::Changed => {
                let is_added;
                (self.line_changes, is_added) = diff_find_change(window, wlv.lnum);
                is_added
            }
        };
        if is_added {
            wlv.diff_hlf = HLF_ADD;
        } else if self.line_changes.num_changes() > 0 {
            let (start, end, added) = self.line_changes.change(0);
            self.change_start = start;
            self.change_end = end;
            wlv.diff_hlf = if self.change_start != 0 {
                HLF_CHD // unchanged text on a changed line
            } else if added {
                HLF_TXA // added text on a changed line
            } else {
                HLF_TXD // changed text on a changed line
            };
            self.change_index = Some(0);
        } else {
            wlv.diff_hlf = HLF_CHD; // changed line
            self.change_index = Some(0);
        }
        self.area_highlighting = true;
    }

    /// Count the filler lines above this one — diff filler plus virtual lines.
    fn filler_lines(&mut self, wlv: &mut WinLineVars, window: Win) {
        wlv.n_virt_lines = window.virt_lines(
            (wlv.lnum - 1).get(),
            wlv.lnum.get(),
            Some(&mut wlv.n_virt_below),
            Some(&mut self.virt_lines),
            true,
        );
        self.total_virt_rows = wlv.n_virt_lines;
        wlv.filler_lines += wlv.n_virt_lines;
        if wlv.lnum == window.w_topline() {
            // The top line shows only as much filler as it is scrolled to;
            // count what is skipped, the virtual lines below the line above
            // first, so the 'statuscolumn' numbers its rows as if drawn.
            wlv.virt_below_skip = wlv.n_virt_below.min(wlv.n_virt_lines - window.w_topfill());
            wlv.n_virt_below -= wlv.virt_below_skip;
            wlv.filler_lines_skip = wlv.filler_lines - wlv.virt_below_skip - window.w_topfill();
            wlv.filler_lines = window.w_topfill();
            wlv.n_virt_lines = wlv.n_virt_lines.min(wlv.filler_lines);
        }
        wlv.filler_todo = wlv.filler_lines;
    }

    /// Apply `'cursorline'` to this line, if it is the cursor's.
    fn cursorline(&mut self, wlv: &mut WinLineVars, window: Win) {
        if window.wo_cul() == 0
            || u32::from(window.w_p_culopt_flags()) == OPT_CULOPT_FLAG_NUMBER
            || wlv.lnum != window.w_cursorline()
            // Not while Visual mode is active: it would stop being clear
            // what is selected.
            || (window.raw() == Win::current_raw() && visual_active())
        {
            return;
        }
        self.cul_screenline = self.is_wrapped
            && u32::from(window.w_p_culopt_flags()) & OPT_CULOPT_FLAG_SCREENLINE != 0;
        if self.cul_screenline {
            // Only the cursor's own screen row is highlighted, so the loop
            // needs that row's margins.
            (self.left_curline_col, self.right_curline_col) =
                window.cursorline_margins(self.lc.cursor_vcol);
        } else {
            wlv.apply_cursorline_highlight(window);
        }
        self.area_highlighting = true;
    }

    /// Collect the signs on this line, and either build the `'statuscolumn'`
    /// request or resolve the sign highlights the number column will use.
    fn signs_and_statuscolumn(&mut self, wlv: &mut WinLineVars, window: Win) {
        let mut sign_line_attr = 0;
        // TODO(bfredl, vigoux): line_attr should not take priority over
        // decoration.
        decor_redraw_signs(
            window,
            window.buffer(),
            (wlv.lnum - 1).get(),
            Some(&mut wlv.sign_attrs),
            Some(&mut sign_line_attr),
            Some(&mut wlv.sign_cul_attr),
            Some(&mut wlv.sign_num_attr),
        );

        if window.read().w_onebuf_opt.wo_stc.first_byte() != 0 {
            // 'statuscolumn' replaces the fold, sign and number columns;
            // the expression is evaluated per row by `draw_statuscol`.
            self.statuscol.draw = true;
            self.statuscol.lnum = wlv.lnum;
            self.statuscol.foldinfo = wlv.foldinfo;
            self.statuscol.width = window.col_off();
            self.statuscol.sign_cul_id = if use_cursor_line_highlight(window, wlv.lnum) {
                wlv.sign_cul_attr
            } else {
                0
            };
        } else if wlv.sign_cul_attr > 0 {
            wlv.sign_cul_attr = if use_cursor_line_highlight(window, wlv.lnum) {
                syn_id2attr(wlv.sign_cul_attr)
            } else {
                0
            };
        }
        if wlv.sign_num_attr > 0 {
            wlv.sign_num_attr = syn_id2attr(wlv.sign_num_attr);
        }
        if sign_line_attr > 0 {
            wlv.line_attr = syn_id2attr(sign_line_attr);
        }

        // The quickfix window highlights the entry the cursor is on.
        if window.shows_quickfix_buffer() && window.quickfix_current_line() == wlv.lnum {
            wlv.line_attr = win_hl_attr(window, HLF_QFL);
        }
        if wlv.line_attr_lowprio != 0 || wlv.line_attr != 0 {
            self.area_highlighting = true;
        }
    }

    /// Prepare the spell checker for this line: decide where a capital is
    /// required, and join the tail of this line to the start of the next one
    /// so that a word wrapping across the break ("et<line-break>al.") is still
    /// seen whole.
    ///
    fn spell_line_start(
        &mut self,
        window: Win,
        lnum: LineNr,
        spv: &mut SpellVars,
        nextline: &mut SpellLookahead,
    ) {
        self.extra_check = true;

        // A word wrapped from the previous line leaves the start of this
        // one already checked.
        if lnum == spv.spv_checked_lnum {
            self.cur_checked_col = spv.spv_checked_col;
        }
        // The previous line was not spell checked — the first line of an
        // updated region, or the line after a closed fold — so this one
        // has to decide for itself whether a capital is required.
        if spv.spv_capcol_lnum == LineNr::ZERO && check_need_cap(window, lnum, ColNr::ZERO) {
            spv.spv_cap_col = ColNr::ZERO;
        } else if lnum != spv.spv_capcol_lnum {
            spv.spv_cap_col = ColNr::NONE;
        }
        spv.spv_checked_lnum = LineNr::ZERO;

        // Trick: `spell_cat_line` skips a few characters for C/shell/Vim
        // comment leaders.
        nextline[SPELL_LOOKAHEAD] = 0;
        if lnum < window.w_buffer().line_count() {
            let mut lines = window.buffer().lines();
            let next = lines.line(lnum + 1);
            spell_cat_line(&mut nextline[SPELL_LOOKAHEAD..], &next, SPELL_LOOKAHEAD);
        }
        let line = self.line.text();

        // An empty line: check the first word of the next one for a
        // capital instead.
        let first = line
            .iter()
            .take_while(|&&c| c == b' ' || c == b'\t')
            .count();
        if first == line.len() {
            spv.spv_cap_col = ColNr::ZERO;
            spv.spv_capcol_lnum = lnum + 1;
        } else if spv.spv_cap_col == ColNr::ZERO {
            spv.spv_cap_col =
                ColNr::new(::core::ffi::c_int::try_from(first).unwrap_or(::core::ffi::c_int::MAX));
        }

        if nextline[SPELL_LOOKAHEAD] == 0 {
            // No next line, or it is empty.
            self.nextlinecol = MAXCOL;
            self.nextline_idx = 0;
            return;
        }
        let line_len = line.len();
        if line_len < SPELL_LOOKAHEAD {
            // Short line: use all of it, then move the next line's start
            // up against it.
            let tail = nextline[SPELL_LOOKAHEAD..]
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(SPELL_LOOKAHEAD - 1);
            nextline[..line_len].copy_from_slice(line);
            nextline.copy_within(SPELL_LOOKAHEAD..SPELL_LOOKAHEAD + tail + 1, line_len);
            self.nextlinecol = 0;
            self.nextline_idx = count_as_int(line_len) + 1;
        } else {
            // Long line: only its last `SPWORDLEN` bytes can matter.
            self.nextlinecol = count_as_int(line_len - SPELL_LOOKAHEAD);
            nextline[..SPELL_LOOKAHEAD].copy_from_slice(&line[line_len - SPELL_LOOKAHEAD..]);
            self.nextline_idx = SPWORDLEN + 1;
        }
    }

    /// Find the leading and trailing whitespace the `'listchars'` "lead" and
    /// "trail" marks apply to.
    fn listchars_columns(&mut self, window: Win) {
        if window.lcs_space() != ScreenChar::EMPTY
            || window.read().w_p_lcs_chars.multispace.is_some()
            || window.read().w_p_lcs_chars.leadmultispace.is_some()
            || window.lcs_trail() != ScreenChar::EMPTY
            || window.lcs_lead() != ScreenChar::EMPTY
            || window.lcs_nbsp() != ScreenChar::EMPTY
        {
            self.extra_check = true;
        }
        if window.lcs_trail() != ScreenChar::EMPTY {
            let rest = self.line.from(self.pos);
            let text = &rest[..rest.len().saturating_sub(1)];
            let trailcol = text.len()
                - text
                    .iter()
                    .rev()
                    .take_while(|&&c| ascii_iswhite(::core::ffi::c_int::from(c)))
                    .count();
            self.trailcol = ColNr::try_from(trailcol + self.pos).unwrap_or(ColNr::MAX);
        }
        if window.lcs_lead() != ScreenChar::EMPTY
            || window.read().w_p_lcs_chars.leadmultispace.is_some()
            || window.lcs_leadtab1() != ScreenChar::EMPTY
        {
            let rest = self.line.from(self.pos);
            let leadcol = rest
                .iter()
                .take_while(|&&c| ascii_iswhite(::core::ffi::c_int::from(c)))
                .count();
            self.leadcol = if rest.get(leadcol).is_none_or(|&c| c == 0) {
                // In a line of nothing but spaces they all count as
                // trailing.
                ColNr::ZERO
            } else {
                // The first column not filled with spaces.
                ColNr::try_from(leadcol + self.pos + 1).unwrap_or(ColNr::MAX)
            };
        }
    }

    /// Advance [`LineSetup::pos`] and `wlv.vcol` to the first character that is
    /// on screen, when the line is scrolled sideways or `w_skipcol` is set.
    fn skip_to_start_vcol(&mut self, wlv: &mut WinLineVars, window: Win, spv: &mut SpellVars) {
        let start_vcol = self.start_vcol;
        // A line drawn without text has nothing to conceal.
        let spans = if window.wo_wrap() != 0
            && self.line.byte(0) != b'\0'
            && line_has_extconceal(window, wlv.lnum)
        {
            let spans = line_conceal_spans(window, wlv.lnum);
            // The `_on_conceal` provider may have changed the line.
            self.line.fill(window.buffer(), wlv.lnum);
            spans
        } else {
            ConcealSpans::new()
        };
        let mut cs = CharSize::default();
        let line = self.line.with_nul();
        let (mut csarg, cstype) =
            CharsizeArg::new_extconceal(window, wlv.lnum, self.line.text(), &spans);
        csarg.max_head_vcol = start_vcol;
        // Counts the hidden cells too, see `WinLineVars::extconceal_off`.
        let mut vcol = wlv.vcol;
        let mut at = self.pos;
        let mut prev_at = at;
        let mut ci = c_char_info(line, at);
        let mut multispace = (self.in_multispace, self.multispace_pos);
        while vcol.get() - csarg.extconceal_off < start_vcol {
            cs = win_charsize(cstype, vcol.get(), at, ci.value, &mut csarg);
            vcol += cs.width;
            prev_at = at;
            if line.get(prev_at).is_none_or(|&c| c == 0) {
                break;
            }
            (at, ci) = c_next_cluster(line, at, ci);
            if window.wo_list() != 0 {
                multispace = window.track_multispace(line, self.leadcol, multispace, prev_at, at);
            }
        }
        let hidden = csarg.extconceal_off;
        drop(csarg);
        drop(spans);
        (self.in_multispace, self.multispace_pos) = multispace;
        wlv.vcol = vcol - hidden;
        wlv.extconceal_off = hidden;
        self.pos = at;

        // The end of the line can be left of the first displayed column
        // when 'cursorcolumn' or 'colorcolumn' is set, when 'virtualedit'
        // or Visual mode is active, or when a fold is being drawn — all of
        // which still have something to draw out there.
        if wlv.vcol < ColNr::new(start_vcol)
            && (window.wo_cuc() != 0
                || wlv.color_col != NO_COLOR_COL
                || virtual_active(window)
                || (visual_active() && window.w_buffer() == Win::current().w_buffer())
                || self.has_fold)
        {
            wlv.vcol = ColNr::new(start_vcol);
        }

        // A character that is only partly on screen: stand on it, and skip
        // the cells of it that are not.
        if wlv.vcol > ColNr::new(start_vcol) {
            wlv.vcol -= cs.width - cs.hidden;
            wlv.extconceal_off -= cs.hidden;
            self.pos = prev_at;
        }
        if start_vcol > wlv.vcol.get() {
            wlv.skip_cells = start_vcol - wlv.vcol.get() - cs.head;
        }

        // Adjust for inverted text that is, or starts, left of the screen.
        wlv.inverted.clip_left(wlv.vcol);

        // With a non-zero `w_skipcol` the first row still owes a
        // 'showbreak'.
        if window.wo_wrap() != 0 {
            wlv.need_showbreak = true;
        }

        if spv.spv_has_spell {
            self.spell_at_start_vcol(window, wlv.lnum);
        }
    }

    /// Work out whether the first character on screen is inside a badly
    /// spelled word, since the loop only ever starts a spell check at a word
    /// boundary.
    fn spell_at_start_vcol(&mut self, window: Win, lnum: LineNr) {
        let linecol = ColNr::try_from(self.pos).unwrap_or(ColNr::MAX);
        let mut spell_hlf: Hlf = HLF_COUNT;

        let saved_cursor = window.w_cursor();
        window.cursor().set_lnum(lnum);
        window.cursor().set_col(linecol);
        // Reads lines of its own, which moves the memline's but not the copy.
        let len = window.spell_move_to(FORWARD, SMT_ALL, true, Some(&mut spell_hlf));

        if len == 0 || window.cursor().col() > linecol {
            // No bad word at the line start: do not check again until the
            // end of a word.
            let end =
                spell_to_word_end(self.line.text().get(self.pos..).unwrap_or_default(), window);
            self.word_end = len_as_int(linecol.as_usize() + end + 1);
        } else {
            // Bad word found: its attribute applies to the end of it.
            self.word_end = (window.cursor().col() + len_as_int(len) + 1).get();
            if spell_hlf != HLF_COUNT {
                self.spell_attr = default_hl_attr(as_index(spell_hlf));
            }
        }
        window.set_w_cursor(saved_cursor);

        // Syntax highlighting has to be restarted for this line.
        if self.has_syntax {
            window.syntax_start(lnum);
        }
    }
}

impl Win {
    /// Track where in a run of consecutive spaces the skipped-over text has got
    /// to, so that `'listchars'` "multispace" resumes at the right glyph.
    ///
    /// `state` is (inside a run, how far into the pattern), `prev` the byte the
    /// character just skipped starts at and `next` the next one's, both in
    /// `line`, whose NUL is included.
    fn track_multispace(
        self,
        line: &[u8],
        leadcol: ColNr,
        state: (bool, ::core::ffi::c_int),
        prev: usize,
        next: usize,
    ) -> (bool, ::core::ffi::c_int) {
        let byte = |at: usize| line.get(at).copied().unwrap_or(0);
        let in_multispace =
            byte(prev) == b' ' && (byte(next) == b' ' || (prev > 0 && byte(prev - 1) == b' '));
        if !in_multispace {
            return (false, 0);
        }
        let lcs = &self.read().w_p_lcs_chars;
        let pattern = if next >= usize::try_from(leadcol).unwrap_or(0) {
            lcs.multispace.as_deref()
        } else {
            lcs.leadmultispace.as_deref()
        };
        let Some(pattern) = pattern else {
            return (true, state.1);
        };
        let mut pos = state.1 + 1;
        // Past the run's end is where upstream's terminator stops it.
        if usize::try_from(pos).is_ok_and(|pos| pos >= pattern.len()) {
            pos = 0;
        }
        (true, pos)
    }
}
