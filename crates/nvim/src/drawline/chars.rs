//! Deciding which character goes in the next screen cell.
//!
//! This is the half of [`Cells`](super::Cells)'s pass that answers
//! [`Cells::cell_char`](super::Cells) — the other half, in
//! [`cells`](super::cells), decides what *attribute* it takes and where it
//! goes.
//!
//! There are four sources, tried in order:
//!
//! 1. a run already in progress — [`WinLineVars::extra_todo`] cells of either one
//!    repeated character ([`WinLineVars::extra_fill`]) or a string
//!    ([`WinLineVars::extra_text`]). Tabs, `<xx>` escapes, `'listchars'`
//!    replacements, the fold fill and inline virtual text all become one of
//!    these;
//! 2. a blank, while diff or virtual-line filler is being drawn;
//! 3. nothing at all, for a closed fold whose text is already placed;
//! 4. the buffer line itself, which is where the work is: the character is
//!    read, then syntax, decorations, spelling, `:terminal` attributes,
//!    `'linebreak'`, `'listchars'`, the non-printable forms and finally
//!    concealment each get a look at it.

#![forbid(unsafe_code)]

use super::*;
use crate::mbyte::Codepoint;

impl Cells {
    /// Put the next character in [`Cells::cell_char`].
    pub(super) fn next_char(&mut self, wlv: &mut WinLineVars, window: Win, f: &mut LineFrame<'_>) {
        if wlv.extra_todo > 0 {
            self.char_from_extra(wlv, window);
        } else if wlv.filler_todo > 0 {
            // Wait with reading text until the filler lines are done, but
            // still give the cell something to be.
            self.char_code = ::core::ffi::c_int::from(b' ');
            self.cell_char = ScreenChar::ascii(b' ');
        } else if self.has_foldtext || (self.has_fold && wlv.col >= self.view_width) {
            // The fold text is already placed; skip the buffer line.
            self.cell_char = ScreenChar::EMPTY;
        } else {
            self.char_from_buffer(wlv, window, f);
        }
    }

    /// Take one cell from the run in [`WinLineVars::extra_todo`].
    pub(super) fn char_from_extra(&mut self, wlv: &mut WinLineVars, window: Win) {
        if wlv.extra_fill != ScreenChar::EMPTY
            || (wlv.extra_todo == 1 && wlv.extra_last != ScreenChar::EMPTY)
        {
            // One character repeated, with an optional different last one.
            self.cell_char = if wlv.extra_todo == 1 && wlv.extra_last != ScreenChar::EMPTY {
                wlv.extra_last
            } else {
                wlv.extra_fill
            };
            self.compose_wide = false;
            self.char_code = schar_get_first_codepoint(self.cell_char);
            wlv.extra_todo -= 1;
        } else {
            (self.char_len, self.cell_char, self.char_code) = cluster_at(wlv.extra.rest());
            if self.cell_char.as_ascii().is_none() {
                self.compose_wide = composed_wide(wlv.extra.rest(), self.char_code);
            }
            // `char_len` is 0 at the end-of-line NUL.
            if self.char_len > wlv.extra_todo || self.char_len == 0 {
                self.char_len = 1;
            }

            if wlv.col >= self.view_width - 1 && self.cell_wide() {
                // A double-width character with one column left: show a
                // `>` and leave the pointer where it is, so the character
                // itself starts the next row.
                self.char_code = ::core::ffi::c_int::from(b'>');
                self.char_len = 1;
                self.cell_char = ScreenChar::ascii(b'>');
                self.overflow_attr = win_hl_attr(window, HLF_AT);
                if wlv.cursorline_attr != 0 {
                    self.overflow_attr = if wlv.line_attr_lowprio != 0 {
                        hl_combine_attr(wlv.cursorline_attr, self.overflow_attr)
                    } else {
                        hl_combine_attr(self.overflow_attr, wlv.cursorline_attr)
                    };
                }
            } else {
                wlv.extra_todo -= self.char_len;
                wlv.extra
                    .advance(usize::try_from(self.char_len).unwrap_or(0));
            }

            if wlv.filler_todo <= 0 && wlv.skip_cells > 0 && self.char_len > 1 {
                // A double-width character half scrolled off the left
                // edge: show a `<` for the half that is on screen.
                if wlv.extra_todo > 0 {
                    self.extra_todo_next = wlv.extra_todo;
                    self.extra_attr_next = Some(wlv.extra_attr);
                }
                wlv.extra_todo = 1;
                wlv.extra_fill = ScreenChar::ascii(MB_FILLER_CHAR);
                wlv.extra_last = ScreenChar::EMPTY;
                self.cell_char = ScreenChar::ascii(b' ');
                self.char_code = ::core::ffi::c_int::from(b' ');
                self.char_len = 1;
                wlv.n_attr += 1;
                wlv.extra_attr = win_hl_attr(window, HLF_AT);
            }
        }

        if wlv.extra_todo > 0 {
            return;
        }
        if self.extra_todo_next <= 0 {
            // The run is spent: put back the attributes the inline virtual
            // text displaced.
            if self.search_attr == 0 {
                self.search_attr = self.saved_search_attr;
                self.saved_search_attr = 0;
            }
            if self.area_attr == 0 && self.byte() != b'\0' {
                self.area_attr = self.saved_area_attr;
                self.saved_area_attr = 0;
            }
            if self.saved_decor_attr != 0 {
                self.decor_attr = self.saved_decor_attr;
                self.saved_decor_attr = 0;
            }
            if wlv.extra_is_virt_text {
                // `extra_attr` applies at this position but no further.
                wlv.reset_extra_attr = true;
                self.extra_attr_next = None;
            }
            wlv.extra_is_virt_text = false;
        } else {
            // A `<` filler interrupted a longer run; resume it.
            debug_assert!(
                wlv.extra_fill != ScreenChar::EMPTY || wlv.extra_last != ScreenChar::EMPTY
            );
            wlv.extra_fill = ScreenChar::EMPTY;
            wlv.extra_last = ScreenChar::EMPTY;
            wlv.extra_todo = self.extra_todo_next;
            self.extra_todo_next = 0;
            // `extra_attr` applies at this position; `extra_attr_next`
            // after it.
            wlv.reset_extra_attr = true;
            debug_assert!(self.extra_attr_next.is_some());
        }
    }

    /// Read the next character out of the buffer line and work out what it
    /// looks like on screen.
    pub(super) fn char_from_buffer(
        &mut self,
        wlv: &mut WinLineVars,
        window: Win,
        f: &mut LineFrame<'_>,
    ) {
        let prev_at = self.pos;

        // First byte of the next character.
        let first = self.byte();
        let mut c0 = ::core::ffi::c_int::from(first);
        if c0 == 0 {
            // No more cells to skip.
            wlv.skip_cells = 0;
        }

        (self.char_len, self.cell_char, self.char_code) = cluster_at(self.rest());
        if self.cell_char.as_ascii().is_none() {
            self.compose_wide = composed_wide(self.rest(), self.char_code);
        }
        // The character as read, whatever it is drawn as.
        let mb_c = self.char_code;

        // Overlong-encoded ASCII, or ASCII with a composing character, is
        // displayed normally — except a NUL.
        if self.char_len > 1 && self.char_code < 0x80 {
            c0 = self.char_code;
        }

        if (self.char_len == 1 && c0 >= 0x80)
            || (self.char_len >= 1 && self.char_code == 0)
            || (self.char_len > 1 && !::cells::is_printable(Codepoint::new(self.char_code)))
        {
            // An illegal UTF-8 byte shows as `<xx>`; an unprintable
            // character as `?` or its fullwidth form.
            let mut hex: CharDisplay = [0; CHAR_DISPLAY_LEN];
            let len = transchar_hex_into(&mut hex, Codepoint::new(self.char_code));
            let mut text = hex.map(|c| c.to_ne_bytes()[0]);
            let text = &mut text[..len];
            if window.wo_rl() != 0 {
                text.reverse();
            }
            // The first character is this cell; the rest is the run.
            self.char_code = c_char_info(text, 0).value;
            let first = c_cluster_len(text);
            wlv.extra.set(text);
            wlv.extra.advance(first);
            self.cell_char = ScreenChar::from_char(Codepoint::new(self.char_code));
            self.compose_wide = false;
            wlv.extra_todo = ::core::ffi::c_int::try_from(len - first).unwrap_or(0);
            wlv.extra_fill = ScreenChar::EMPTY;
            wlv.extra_last = ScreenChar::EMPTY;
            if self.area_attr == 0 && self.search_attr == 0 {
                wlv.n_attr = wlv.extra_todo + 1;
                wlv.extra_attr = win_hl_attr(window, HLF_8);
                self.attr_before_run = wlv.char_attr;
            }
        } else if self.char_len == 0 {
            // At the NUL that ends the line.
            self.char_len = 1;
        }

        // Extmark-conceal shows a replacement, or nothing (NUL).
        let disp_char = self.display_char(wlv, window);
        if wlv.col >= self.view_width - 1
            && disp_char != ScreenChar::EMPTY
            && schar_cells(disp_char) == 2
        {
            // A double-width character with one column left: show a `>`
            // and put the pointer back, so the character is drawn at the
            // start of the next row.
            if self.cc.extconceal && mb_c == ::core::ffi::c_int::from(TAB) {
                self.lc.tab_vcol = wlv.vcol.get();
            }
            self.cell_char = ScreenChar::ascii(b'>');
            self.char_code = ::core::ffi::c_int::from(b'>');
            self.char_len = 1;
            self.overflow_attr = win_hl_attr(window, HLF_AT);
            // Steps back before the line when the character is its first;
            // the step forward below undoes it.
            self.pos = self.pos.wrapping_sub(1);
            self.did_decrement_ptr = true;
        } else if first != b'\0' {
            // Not 0: the character is not the end of the line.
            self.pos += usize::try_from(self.char_len - 1).unwrap_or(0);
        }

        if wlv.skip_cells > 0 && self.char_len > 1 && wlv.extra_todo == 0 {
            // A double-width character half scrolled off the left edge
            // shows a `<`. Not for unprintable characters, which took the
            // branch above.
            wlv.extra_todo = 1;
            wlv.extra_fill = ScreenChar::ascii(MB_FILLER_CHAR);
            wlv.extra_last = ScreenChar::EMPTY;
            self.cell_char = ScreenChar::ascii(b' ');
            self.char_code = ::core::ffi::c_int::from(b' ');
            self.char_len = 1;
            if self.area_attr == 0 && self.search_attr == 0 {
                wlv.n_attr = wlv.extra_todo + 1;
                wlv.extra_attr = win_hl_attr(window, HLF_AT);
                self.attr_before_run = wlv.char_attr;
            }
        }
        self.pos = self.pos.wrapping_add(1);

        self.decor_attr = 0;
        if self.extra_check {
            self.slow_path(wlv, window, f, prev_at, mb_c);
        }

        if !::cells::is_printable(Codepoint::new(self.char_code)) {
            self.unprintable(wlv, window);
        }

        self.conceal(wlv, window);

        if wlv.skip_cells > 0 && self.did_decrement_ptr {
            // The `>` is not being shown, so put the pointer back or the
            // loop would not move on.
            self.pos += 1;
        }
    }

    /// Everything a character may need beyond being read: syntax and
    /// decoration attributes, spelling, `:terminal` colours, `'linebreak'` and
    /// the `'listchars'` space replacements.
    ///
    /// Reached only when the setup half decided the line needs it, which is
    /// what keeps a plain line's inner loop short. `prev_at` is where the
    /// character starts.
    pub(super) fn slow_path(
        &mut self,
        wlv: &mut WinLineVars,
        window: Win,
        f: &mut LineFrame<'_>,
        prev_at: usize,
        mb_c: ::core::ffi::c_int,
    ) {
        let no_plain_buffer =
            window.syntax().read().spell.b_p_spo_flags & OPT_SPO_FLAG_NOPLAINBUFFER != 0;
        let mut can_spell = !no_plain_buffer;

        // Not at the start of the line only because a double-width
        // character did not fit: then there is nothing to ask about yet.
        let at = self.byte_col();
        if self.has_syntax && at > 0 {
            self.syntax_attr(window, f, at, &mut can_spell);
        }

        let mut syntax_attr = 0;
        if self.has_decor && at > 0 {
            // Extmarks take precedence over syntax.
            syntax_attr = self.decor_attr;
            self.decor_attr = hl_combine_attr(self.decor_attr, self.extmark_attr);
            self.decor_conceal = decor_conceal().0;
            // The decoration only speaks when it has an opinion.
            can_spell = decor_spell().unwrap_or(can_spell);
        }

        self.attr_base = hl_combine_attr(self.fold_attr, self.decor_attr);
        wlv.char_attr = hl_combine_attr(self.attr_base, self.attr_pri);

        self.spell_at(wlv, window, f, prev_at, can_spell);
        if self.spell_attr != 0 {
            self.attr_base = hl_combine_attr(self.attr_base, self.spell_attr);
            wlv.char_attr = hl_combine_attr(self.attr_base, self.attr_pri);
        }

        if window.w_buffer().terminal().is_some() {
            let term_attr = usize::try_from(wlv.vcol)
                .ok()
                .and_then(|vcol| f.term_attrs.get(vcol))
                .copied()
                .unwrap_or(0);
            wlv.char_attr = hl_combine_attr(term_attr, wlv.char_attr);
        }

        // Gaps ('linebreak' filler, 'breakindent'/'showbreak' padding) show
        // no buffer text, so only an `hl_eol` decoration draws there, and no
        // line decoration (underline, strikethrough, overline): over blank
        // cells it looks like a broken line.
        let gap_attr = if self.has_decor {
            hl_combine_attr(syntax_attr, decor_hl_eol_attr())
        } else {
            self.decor_attr
        };
        self.gap_decor_attr = if attr_has_line_deco(gap_attr) {
            0
        } else {
            gap_attr
        };
        self.linebreak(wlv, window, mb_c);
        self.listchars(wlv, window, prev_at);
    }

    /// Ask the syntax state machine for this character's attribute, and for
    /// whether it is in the `@Spell` cluster.
    pub(super) fn syntax_attr(
        &mut self,
        window: Win,
        f: &LineFrame<'_>,
        at: ::core::ffi::c_int,
        can_spell: &mut bool,
    ) {
        // An error inside the syntax patterns turns highlighting off for
        // the buffer rather than being reported per character.
        let save_did_emsg = DID_EMSG.get();
        DID_EMSG.set(0);

        let has_spell = f.spv.spv_has_spell;
        let cell =
            window
                .buffer()
                .syntax_attr(ColNr::new(at - 1), has_spell.then_some(can_spell), false);
        self.decor_attr = cell.attr;

        if DID_EMSG.get() != 0 {
            window.set_syn_error();
            self.has_syntax = false;
        } else {
            DID_EMSG.set(save_did_emsg);
        }
        if window.syntax().read().syntax.b_syn_slow {
            self.has_syntax = false;
        }
        // A multi-line regexp may have moved the memline's line, but not
        // the copy.

        // No concealing past the end of the line: it would interfere with
        // the line highlighting.
        self.syntax_flags = if self.cell_char == ScreenChar::EMPTY {
            SynFlags::NONE
        } else {
            self.syntax_seqnr = cell.seqnr;
            cell.flags
        };
    }

    /// Spell-check the word starting at this character, unless the checker has
    /// already answered for it.
    ///
    /// The answer covers a whole word, so this runs once per word rather than
    /// once per cell: [`Cells::word_end`] is where the last answer reached and
    /// [`Cells::cur_checked_col`] is how far a word carried over from the
    /// previous buffer line already reached. `prev_at` is where the character
    /// starts.
    pub(super) fn spell_at(
        &mut self,
        wlv: &WinLineVars,
        window: Win,
        f: &mut LineFrame<'_>,
        prev_at: usize,
        can_spell: bool,
    ) {
        let mut at = self.byte_col();
        if !f.spv.spv_has_spell || at < self.word_end || at <= self.cur_checked_col {
            return;
        }
        self.spell_attr = 0;
        // No capital column at the end of the line, or when only white
        // space follows.
        let rest = self.line.text().get(prev_at..).unwrap_or_default();
        if self.cell_char == ScreenChar::EMPTY
            || rest.iter().all(|&c| c == b' ' || c == b'\t')
            || !can_spell
        {
            return;
        }

        let mut spell_hlf: Hlf;
        at -= self.char_len - 1;

        // Use the look-ahead buffer where it reaches: it carries the start
        // of the next line, so a word at the end of this one is checked
        // against what follows it. `in_next` is where in it the word starts.
        let prev_col = ::core::ffi::c_int::try_from(prev_at).unwrap_or(::core::ffi::c_int::MAX);
        let in_next = usize::try_from(prev_col - self.nextlinecol).ok();
        f.spv.spv_cap_col -= prev_col;
        // The text to the end of the buffer it is in, terminator included:
        // the look-ahead buffer, or the line.
        let text = match in_next {
            Some(off) => &f.nextline[off..],
            None => self.line.from(prev_at),
        };
        let spv = &mut *f.spv;
        let tmplen;
        (tmplen, spell_hlf) =
            window.spell_check(text, Some(&mut spv.spv_cap_col), spv.spv_unchanged);
        let len = ::core::ffi::c_int::try_from(tmplen).unwrap_or(::core::ffi::c_int::MAX);
        self.word_end = at + len;

        // In Insert mode do not highlight a word the cursor is touching.
        if spell_hlf != HLF_COUNT
            && STATE.get() & MODE_INSERT != 0
            && window.cursor().lnum() == wlv.lnum
            && window.cursor().col() >= ColNr::new(prev_col)
            && window.cursor().col() < ColNr::new(self.word_end)
        {
            spell_hlf = HLF_COUNT;
            SPELL_REDRAW_LNUM.set(wlv.lnum);
        }

        // Where in the look-ahead buffer the word starts, as a column of it.
        let next_col = in_next.map(|off| ::core::ffi::c_int::try_from(off).unwrap_or(0));
        if spell_hlf == HLF_COUNT
            && let Some(next_col) = next_col
            && next_col + len > self.nextline_idx
        {
            // The good word continues at the start of the next line.
            f.spv.spv_checked_lnum = wlv.lnum + 1;
            f.spv.spv_checked_col = next_col + len - self.nextline_idx;
        }

        if spell_hlf != HLF_COUNT {
            self.spell_attr = default_hl_attr(usize::try_from(spell_hlf).unwrap_or(0));
        }

        if f.spv.spv_cap_col > ColNr::ZERO {
            if let Some(next_col) = next_col
                && f.spv.spv_cap_col + next_col >= ColNr::new(self.nextline_idx)
            {
                // The word on the next line must start with a capital.
                f.spv.spv_capcol_lnum = wlv.lnum + 1;
                f.spv.spv_cap_col = f.spv.spv_cap_col + next_col - self.nextline_idx;
            } else {
                // Turn it back into a column of this line.
                f.spv.spv_cap_col += prev_col;
            }
        }
    }

    /// `'linebreak'`: when this character, `mb_c` as read, is the last blank
    /// before a word that will not fit, pad out to the end of the row so the
    /// word starts on the next one. Whether it breaks is `charsize_regular`'s
    /// to say, with extmark-conceal the characters as displayed.
    pub(super) fn linebreak(
        &mut self,
        wlv: &mut WinLineVars,
        window: Win,
        mb_c: ::core::ffi::c_int,
    ) {
        if window.wo_lbr() == 0 {
            return;
        }
        let lbr_char = if !self.cc.extconceal {
            mb_c
        } else if self.cc.disp_char == ScreenChar::EMPTY {
            0
        } else {
            schar_get_first_codepoint(self.cc.disp_char)
        };
        if !(lbr_char > 0 && lbr_char < 128 && vim_isbreak(Codepoint::new(lbr_char))) {
            return;
        }
        // With extmark-conceal the next byte shown decides.
        let has_conceal = !self.lc.spans.is_empty();
        if !has_conceal && vim_isbreak(Codepoint::from(self.byte())) {
            return;
        }
        // The character just read starts this far before its last byte.
        let Some(last) = self.pos.checked_sub(1) else {
            return;
        };
        let mb_off = head_off(self.line.with_nul(), last);
        let at = last - mb_off;

        // The inline virtual text at this character is drawn separately;
        // only what the following word holds counts.
        let chr = c_char_info(self.line.with_nul(), at).value;
        let (mut csarg, mut cstype) =
            CharsizeArg::new_skip_cur_text(window, wlv.lnum, self.line.text());
        if has_conceal {
            csarg.extconceal = Some(&self.lc.spans);
            csarg.extconceal_off = wlv.extconceal_off;
            cstype = CharsizeKind::Regular;
        }
        let vcol = wlv.vcol.get() + csarg.extconceal_off;
        let lbr_size = win_charsize(cstype, vcol, at, chr, &mut csarg);
        drop(csarg);
        if !lbr_size.linebreak {
            return;
        }
        wlv.extra_todo = lbr_size.width - 1;
        self.cc.lbr_body = lbr_size.body;
        self.cc.lbr_tail = lbr_size.tail;

        let tab = ::core::ffi::c_int::from(TAB);
        // Do not bleed an underline, strikethrough or overline into the
        // filler for the pushed-down word: over blank cells it looks like a
        // broken line. A background or reverse-video highlight reads fine
        // there, so it stays. A Tab keeps its own full-width highlight, and
        // search highlighting also stops when its match ends right here.
        // The decoration and area highlights come back after the filler
        // (the restore when `extra_todo` runs out).
        if mb_c != tab && wlv.extra_todo > 0 {
            if self.on_last_col || attr_has_line_deco(self.search_attr) {
                self.search_attr = 0;
            }
            if self.decor_attr != self.gap_decor_attr {
                self.saved_decor_attr = self.decor_attr;
                self.decor_attr = self.gap_decor_attr;
            }
            if attr_has_line_deco(self.area_attr) {
                self.saved_area_attr = self.area_attr;
                self.area_attr = 0;
            }
        }
        if mb_c == tab && wlv.extra_todo + wlv.col > self.view_width {
            let at = wlv.vcol + wlv.extconceal_off;
            wlv.extra_todo = window.w_buffer().tab_padding(at) - 1;
        }
        wlv.extra_fill = ScreenChar::ascii(if mb_off > 0 { MB_FILLER_CHAR } else { b' ' });
        wlv.extra_last = ScreenChar::EMPTY;
        if mb_c < 128 && ascii_iswhite(mb_c) {
            if mb_c == tab {
                // See "Tab alignment" in `unprintable`.
                wlv.fix_for_boguscols();
                if !self.cc.extconceal && window.wo_list() == 0 {
                    wlv.tab_absorb_extconceal();
                } else if !self.cc.extconceal
                    && window.lcs_tab1() != ScreenChar::EMPTY
                    && wlv.extconceal_off > 0
                {
                    // The 'list' Tab is drawn over the hidden cells, and
                    // absorbs them at "Tab alignment".
                    wlv.extra_todo += wlv.extconceal_off;
                }
            }
            if window.wo_list() == 0 {
                self.char_code = ::core::ffi::c_int::from(b' ');
                self.cell_char = ScreenChar::ascii(b' ');
            }
        }
    }

    /// `'list'`: replace a space, a non-breaking space or a run of spaces with
    /// the `'listchars'` character that stands for it. `prev_at` is where the
    /// character starts.
    pub(super) fn listchars(&mut self, wlv: &mut WinLineVars, window: Win, prev_at: usize) {
        if window.wo_list() != 0 {
            self.in_multispace = self.char_code == ::core::ffi::c_int::from(b' ')
                && (self.byte() == b' ' || (prev_at > 0 && self.line.byte(prev_at - 1) == b' '));
            if !self.in_multispace {
                self.multispace_pos = 0;
            }
        }

        let lcs = &window.read().w_p_lcs_chars;
        let at = isize::try_from(self.pos).unwrap_or(isize::MAX);

        // 'list': change 160 to "nbsp" and a space to "space" — but not
        // when a composing character follows, which `char_len` reveals.
        if window.wo_list() != 0
            && ((((self.char_code == 160 && self.char_len == 2)
                || (self.char_code == 0x202f && self.char_len == 3))
                && lcs.nbsp != ScreenChar::EMPTY)
                || (self.char_code == ::core::ffi::c_int::from(b' ')
                    && self.char_len == 1
                    && (lcs.space != ScreenChar::EMPTY
                        || (self.in_multispace && lcs.multispace.is_some()))
                    && at >= self.leadcol.get() as isize
                    && at <= self.trailcol.get() as isize))
        {
            if self.in_multispace
                && let Some(run) = lcs.multispace.as_deref()
            {
                self.cell_char = cycle_run(run, &mut self.multispace_pos);
                self.compose_wide = false;
            } else {
                self.cell_char = if self.char_code == ::core::ffi::c_int::from(b' ') {
                    lcs.space
                } else {
                    lcs.nbsp
                };
                self.compose_wide = false;
            }
            wlv.n_attr = 1;
            wlv.extra_attr = win_hl_attr(window, HLF_0);
            self.attr_before_run = wlv.char_attr;
            self.char_code = schar_get_first_codepoint(self.cell_char);
        }

        // Leading and trailing whitespace get their own characters, and
        // this one is honoured with 'nolist' too.
        if self.char_code == ::core::ffi::c_int::from(b' ')
            && self.char_len == 1
            && ((self.trailcol != ColNr::MAX && at > self.trailcol.get() as isize)
                || (self.leadcol != ColNr::ZERO && at < self.leadcol.get() as isize))
        {
            if self.leadcol != ColNr::ZERO
                && self.in_multispace
                && at < self.leadcol.get() as isize
                && let Some(run) = lcs.leadmultispace.as_deref()
            {
                self.cell_char = cycle_run(run, &mut self.multispace_pos);
                self.compose_wide = false;
            } else if at > self.trailcol.get() as isize && lcs.trail != ScreenChar::EMPTY {
                self.cell_char = lcs.trail;
                self.compose_wide = false;
            } else if at < self.leadcol.get() as isize && lcs.lead != ScreenChar::EMPTY {
                self.cell_char = lcs.lead;
                self.compose_wide = false;
            } else if self.leadcol != ColNr::ZERO && lcs.space != ScreenChar::EMPTY {
                self.cell_char = lcs.space;
                self.compose_wide = false;
            }
            wlv.n_attr = 1;
            wlv.extra_attr = win_hl_attr(window, HLF_0);
            self.attr_before_run = wlv.char_attr;
            self.char_code = schar_get_first_codepoint(self.cell_char);
        }
    }
}

/// The character of a 'listchars' "multispace:"/"leadmultispace:" run at
/// `pos`, stepping `pos` on and back to the start past the run's end --
/// where upstream's terminator stops it.
fn cycle_run(run: &[ScreenChar], pos: &mut ::core::ffi::c_int) -> ScreenChar {
    let at = usize::try_from(*pos).unwrap_or(0);
    let c = run.get(at).copied().unwrap_or(run[0]);
    *pos += 1;
    if usize::try_from(*pos).is_ok_and(|next| next >= run.len()) {
        *pos = 0;
    }
    c
}

/// The grapheme cluster at the start of `rest` -- the line from the read
/// cursor on, its NUL included: its length in bytes (0 at the NUL), the cell
/// it makes, and its first codepoint. `utfc_ptr2len` and `utfc_ptr2schar` in
/// one, with the cell for a lone printable-or-control ASCII byte read off
/// directly: a byte under 0x80 followed by another is a cluster of one.
#[inline(always)]
fn cluster_at(rest: &[u8]) -> (::core::ffi::c_int, ScreenChar, ::core::ffi::c_int) {
    if let [b, next, ..] = *rest
        && b.wrapping_sub(1) < 0x7f
        && next < 0x80
    {
        return (1, ScreenChar::ascii(b), ::core::ffi::c_int::from(b));
    }
    let (len, cell, first) = c_cluster_cell(rest);
    (
        ::core::ffi::c_int::try_from(len).unwrap_or(0),
        cell,
        first.get(),
    )
}

/// Whether the cluster at the start of `rest`, whose first codepoint is
/// `first`, is one a cell holds behind a space (it starts with a composing
/// character) and still takes two cells: its spacing marks do. Upstream's
/// drawline carries the text's width beside the cell (`mb_schar_width`);
/// here only this case differs from the cell's own width, which reads the
/// space as one ASCII cell.
#[inline(never)]
fn composed_wide(rest: &[u8], first: ::core::ffi::c_int) -> bool {
    first >= 0x80
        && crate::mbyte::utf_iscomposing_first(Codepoint::new(first))
        && c_cells_at(rest) > 1
}
