//! The per-cell attribute lookup — [`SynState::current_attr`].
//!
//! [`Buf::syntax_attr`] moves the state machine to a column and answers the
//! highlight attribute for it; [`SynState::current_attr`] is the step that
//! does the work. It repeatedly looks for a keyword and then for a pattern
//! that can match at the current column and is admitted by the containment
//! rules, pushes what it finds onto the state stack, and finally walks the
//! stack down to the innermost item whose highlight range covers the column.
//!
//! This is the hottest path in the module: it runs once per cell of every
//! highlighted line.

#![forbid(unsafe_code)]

use crate::mbyte::Codepoint;
use crate::narrow::count_as_int;
use crate::narrow::number_as_col;
use core::ffi::c_int;

use crate::ascii::ascii_iswhite;
use crate::charset::{is_word_at, vim_iswordc_buf};
use crate::highlight_group::syn_id2attr;
use crate::mbyte::head_off;
use crate::syntax::CurrentAttr;
use crate::syntax::IdList;
use crate::syntax::KEYWORD_IDX;
use crate::syntax::NextMatch;
use crate::syntax::PatOffsets;
use crate::syntax::SPO_HE_OFF;
use crate::syntax::SPO_HS_OFF;
use crate::syntax::SPO_LC_OFF;
use crate::syntax::SPO_ME_OFF;
use crate::syntax::SPO_MS_OFF;
use crate::syntax::SPO_RS_OFF;
use crate::syntax::SPTYPE_MATCH;
use crate::syntax::SPTYPE_START;
use crate::syntax::SYNSPL_DEFAULT;
use crate::syntax::SYNSPL_NOTOP;
use crate::syntax::SYNSPL_TOP;
use crate::syntax::SynBlockRef;
use crate::syntax::SynFlags;
use crate::syntax::SynGroup;
use crate::syntax::SynState;
use crate::syntax::id16;
use crate::syntax::limit_pos_zero;
use crate::syntax::with_parser;
use crate::types::ColNr;
use crate::types::LPos;
use crate::types::LineNr;
use crate::winlayer::Buf;

impl Buf {
    /// Highlight attributes for the character at `col`.
    ///
    /// [`Win::syntax_start`] must have been called for the line first. `col` is
    /// normally 0 for the first use in a line and increments by one each time;
    /// skipping characters and stopping before the end of the line are both
    /// allowed, but `col` may never go backwards.
    ///
    /// `can_spell`, when given, is set to whether spell checking applies there.
    /// `keep_state` keeps the state stack as it stands at `col` rather than
    /// closing the items that end there, which is what `synstack()` needs.
    ///
    /// `buffer` is the buffer of the window `syntax_start` was given: the caller
    /// has it in hand, and passing it spares a registry lookup per column.
    ///
    /// Answers [`get_syntax_info`]'s two as well, which the draw path wants for
    /// the same cell: asking for them separately would cost a second trip to the
    /// parser per column.
    // Out of line: inlined, the parser's take and put-back cost the draw loop
    // its register allocation (scrbench +0.04 % in `win_line` alone).
    #[inline(never)]
    pub(crate) fn syntax_attr(
        self,
        col: ColNr,
        can_spell: Option<&mut bool>,
        keep_state: bool,
    ) -> SyntaxCell {
        with_parser(|parser| {
            debug_assert!(
                parser.buf == self.try_id(),
                "`buffer` is the buffer being parsed"
            );
            parser.buffer = self;
            let attr = parser.attr_at(col, can_spell, keep_state);
            SyntaxCell {
                attr,
                flags: parser.current.flags,
                seqnr: parser.current.seqnr,
            }
        })
    }
}

/// What [`Buf::syntax_attr`] answers for one cell.
#[derive(Debug)]
pub(crate) struct SyntaxCell {
    /// The highlight attribute.
    pub(crate) attr: c_int,
    /// The `HL_*` flags of the item the cell is in.
    pub(crate) flags: SynFlags,
    /// That item's sequence number, which tells two runs of the same group
    /// apart.
    pub(crate) seqnr: c_int,
}

impl SynState {
    /// [`Buf::syntax_attr`]'s body. Inlined into it, so the per-column call
    /// pays one prologue rather than two.
    #[inline(always)]
    pub(crate) fn attr_at(
        &mut self,
        col: ColNr,
        mut can_spell: Option<&mut bool>,
        keep_state: bool,
    ) -> c_int {
        let Some(block) = self.parsed else {
            return 0; // never started
        };
        if let Some(can_spell) = can_spell.as_deref_mut() {
            *can_spell = default_can_spell(block);
        }
        if !block.read().b_sst.is_allocated() {
            return 0; // out of memory
        }

        // After 'synmaxcol' the attribute is always zero.
        let synmaxcol = self.buffer.b_p_smc();
        if synmaxcol > 0 && col >= number_as_col(synmaxcol) {
            self.clear_current_state();
            self.current.id = 0;
            self.current.trans_id = 0;
            self.current.flags = SynFlags::NONE;
            self.current.seqnr = 0;
            return 0;
        }
        if !self.stack_valid {
            self.validate_current_state();
        }

        // Skip from the current column to "col", answering the attributes
        // there.
        let mut attr = 0;
        while self.col <= col {
            let last = self.col == col;
            attr = self.current_attr(false, true, can_spell.as_deref_mut(), last && keep_state);
            self.col += 1;
        }
        attr
    }

    /// Syntax attributes for `lnum`/`col`, advancing the state stack to that
    /// column.
    ///
    /// `syncing` restricts matching to `:syntax sync` items; `displaying`
    /// says the answer will be drawn, which admits `display` items;
    /// `keep_state` leaves the items that end here on the stack.
    pub(crate) fn current_attr(
        &mut self,
        syncing: bool,
        displaying: bool,
        can_spell: Option<&mut bool>,
        keep_state: bool,
    ) -> c_int {
        let block = self.block();

        // No character, no attributes -- past end of line? Do try matching an
        // empty line, which could be the start of a region.
        self.sync_line();
        let (at_end, next_at_end) = self.line_ends_at(self.col);
        if at_end && self.col != ColNr::ZERO {
            // If we found a match after the last column, use it.
            if self.next_match.idx >= 0
                && self.next_match.col >= self.col
                && self.next_match.col != ColNr::MAX
            {
                self.push_next_match();
            }
            self.finished = true;
            self.state_stored = false;
            return 0;
        }
        // If the current or the next character is NUL, this finishes the line.
        if at_end || next_at_end {
            self.finished = true;
            self.state_stored = false;
        }
        if self.try_next_column {
            self.next_match.idx = -1;
            self.try_next_column = false;
        }

        // What the block holds, asked once: nothing below defines syntax.
        let (has_keywords, containedin, has_patterns) = {
            let held = block.read();
            (
                !held.b_keywtab.is_empty() || !held.b_keywtab_ic.is_empty(),
                held.b_syn_containedin != 0,
                !held.patterns().is_empty(),
            )
        };
        // Only check for keywords when not syncing and there are some.
        let do_keywords = !syncing && has_keywords;

        // Zero-width matches with a nextlist already used here, so the same
        // one cannot match twice in this column and loop forever.
        let mut zero_width: Vec<c_int> = Vec::new();

        // Use the `syntax iskeyword` option while matching.
        let mut buf_chartab = [0u64; 4];
        self.install_syntax_chartab(&mut buf_chartab);

        let mut zero_width_next_list = false;
        let mut cur_si: Option<c_int>;

        // Repeat matching keywords and patterns to find contained items at
        // the same column. Stops when there is no extra match here.
        loop {
            let mut found_match = false;
            let mut keep_next_list = false;
            let mut found_keyword = false;

            // 1. Only when there is no current state, or the current state
            //    may contain other things, do we need to look for keywords
            //    and patterns. Always look for contained items when some item
            //    has a `containedin=` (which costs extra time).
            cur_si = (self.state_len() != 0).then(|| self.top());
            if containedin || cur_si.is_none_or(|si| !self.item(si).si_cont_list.is_none()) {
                // 2. A keyword, if we are on a keyword character after a
                //    non-keyword one. Never while syncing.
                if do_keywords && let Some(si) = self.try_keyword(cur_si) {
                    cur_si = Some(si);
                    found_keyword = true;
                }

                // 3. A pattern, only if no keyword was found.
                if !found_keyword && has_patterns {
                    // If we have not looked yet, or we are past what we
                    // found, look for a match with any pattern.
                    if self.next_match.idx < 0 || self.next_match.col < self.col {
                        self.scan_patterns(syncing, displaying, cur_si, &zero_width);
                    }
                    // If we found a match at the current column, use it.
                    if self.next_match.idx >= 0 && self.next_match.col == self.col {
                        let zero_width_next = (self.next_match.m_endpos.lnum == self.lnum
                            && self.next_match.m_endpos.col == self.col)
                            .then(|| {
                                let held = block.read();
                                let lspp = held.pattern(self.next_match.idx);
                                let out = (!lspp.sp_next_list.is_none())
                                    .then(|| (lspp.sp_next_list.clone(), lspp.sp_flags));
                                drop(held);
                                out
                            })
                            .flatten();
                        if let Some((next_list, next_flags)) = zero_width_next {
                            // A zero-width item with a nextgroup: do not push
                            // it, just set the nextgroup -- and remember it,
                            // so it cannot match here again.
                            self.next_list = next_list;
                            self.next_flags = next_flags;
                            keep_next_list = true;
                            zero_width_next_list = true;
                            zero_width.push(self.next_match.idx);
                            self.next_match.idx = -1;
                        } else {
                            cur_si = Some(self.push_next_match());
                        }
                        found_match = true;
                    }
                }
            }

            // Handle searching for a nextgroup match.
            if !self.next_list.is_none() && !keep_next_list {
                // If a nextgroup was not found, keep looking for one when
                // this is an empty line and "skipempty" was given, or we are
                // on white space and "skipwhite" was given.
                if !found_match {
                    let white = self.next_flags.has(SynFlags::SKIPWHITE)
                        && ascii_iswhite(c_int::from(self.curline_byte(self.col)));
                    let empty = self.next_flags.has(SynFlags::SKIPEMPTY)
                        && self.curline_len() == ColNr::ZERO;
                    if white || empty {
                        break;
                    }
                }
                // Found: use it and keep looking for contained matches. Not
                // found: keep looking for a normal match. When the nextgroup
                // came from a zero-width item and nothing matched, do not
                // loop -- we would get stuck.
                self.next_list = IdList::NONE;
                self.next_match.idx = -1;
                if !zero_width_next_list {
                    found_match = true;
                }
            }
            if !found_match {
                break;
            }
        }

        self.restore_chartab(&buf_chartab);

        let sip = self.pick_current_attr(cur_si);
        if let Some(can_spell) = can_spell {
            *can_spell = match sip {
                Some(sip) if cur_si.is_some() => self.item_can_spell(sip),
                _ => default_can_spell(block),
            };
        }
        if cur_si.is_some() && !syncing && !keep_state {
            // Check whether the current state -- and the states before it --
            // end at the next column. Not while syncing: we would miss a
            // single-character match. The current column is checked first:
            // the item here may be an empty match, and a containing item
            // might end in this column too.
            self.check_state_ends();
            if self.state_len() > 0 && !self.line_ends_at(self.col).0 {
                self.col += 1;
                self.check_state_ends();
                self.col -= 1;
            }
        }

        // A nextgroup ends at end of line, unless "skipnl" or "skipempty".
        if !self.next_list.is_none()
            && !self.next_flags.has(SynFlags::SKIPNL | SynFlags::SKIPEMPTY)
            && let (false, true) = self.line_ends_at(self.col)
        {
            self.next_list = IdList::NONE;
        }

        self.current.attr
    }

    /// Try to match a keyword at the current column and push it if one
    /// matches.
    ///
    /// Answers the pushed item, or `None` when the column does not start a
    /// keyword or no keyword matches there.
    fn try_keyword(&mut self, cur_si: Option<c_int>) -> Option<c_int> {
        // Only on a keyword character that follows a non-keyword one.
        self.curline();
        let buffer = self.buffer;
        let line = self.line_bytes();
        let col = self.col.as_usize();
        if !word_char_at(line, col, buffer) {
            return None;
        }
        if col != 0 {
            // The character before: an ASCII byte starts its own.
            let prev = col - 1;
            let head = if line[prev] < 0x80 {
                prev
            } else {
                prev - head_off(line, prev)
            };
            if word_char_at(line, head, buffer) {
                return None;
            }
        }
        let kw = self.check_keyword_id(line, self.col.get(), cur_si)?;

        self.push_current_state(KEYWORD_IDX);
        let top = self.top();
        let seqnr = self.take_seqnr();
        let (lnum, col) = (self.lnum, self.col);
        let outer = (top > 0).then(|| {
            let outer = self.item(top - 1);
            (outer.si_flags, outer.si_attr, outer.si_trans_id)
        });
        let si = self.item_mut(top);
        si.si_m_startcol = col.get();
        si.si_h_startpos.lnum = lnum;
        si.si_h_startpos.col = ColNr::ZERO; // starts right away
        si.si_m_endpos.lnum = lnum;
        si.si_m_endpos.col = ColNr::new(kw.endcol);
        si.si_h_endpos.lnum = lnum;
        si.si_h_endpos.col = ColNr::new(kw.endcol);
        si.si_ends = 1;
        si.si_end_idx = 0;
        si.si_flags = kw.flags;
        si.si_seqnr = seqnr;
        si.si_cchar = kw.cchar;
        if let Some((flags, _, _)) = outer {
            si.si_flags |= flags.masked(SynFlags::CONCEAL);
        }
        si.si_id = kw.id;
        si.si_trans_id = kw.id;
        if kw.flags.has(SynFlags::TRANSP) {
            // Transparent: take the attributes of the item around it.
            let (attr, trans_id) = outer.map_or((0, 0), |(_, attr, trans_id)| (attr, trans_id));
            si.si_attr = attr;
            si.si_trans_id = trans_id;
        } else {
            si.si_attr = syn_id2attr(kw.id);
        }
        si.si_cont_list = IdList::NONE;
        si.si_next_list = kw.next_list;
        self.check_keepend();
        Some(top)
    }

    /// Look for the pattern that matches earliest at or after the current
    /// column and record it in `next_match`.
    ///
    /// Matching with a pattern takes a good deal of time, so this remembers
    /// per pattern where it last matched in this line
    /// (`sp_startcol`/`sp_line_id`) and skips any pattern that cannot beat
    /// the best match so far.
    fn scan_patterns(
        &mut self,
        syncing: bool,
        displaying: bool,
        cur_si: Option<c_int>,
        zero_width: &[c_int],
    ) {
        let block = self.block();
        self.next_match.idx = 0; // no match in this line yet
        self.next_match.col = ColNr::MAX;

        let mut idx = count_as_int(block.read().patterns().len());
        while idx > 0 {
            idx -= 1;
            // Everything the loop needs is copied out first: `find_endpos`
            // below reaches the pattern array again and writes into it, so
            // no borrow of it may be live across this body.
            let scan = PatScan::of(block, idx);
            if !self.pattern_admitted(idx, &scan, cur_si, syncing, displaying) {
                continue;
            }
            // Already tried in this line, and it cannot match before the
            // best match so far.
            if scan.line_id == self.line_id && scan.startcol >= self.next_match.col.get() {
                continue;
            }
            block.edit().pattern_mut(idx).sp_line_id = self.line_id;

            let lc_col = (self.col - scan.offsets.offsets[SPO_LC_OFF as usize]).max(ColNr::ZERO);
            let (matched, regmatch, captures) = self.run_pattern(idx, self.lnum, lc_col, None);
            if !matched {
                // No match in this line; try another pattern.
                block.edit().pattern_mut(idx).sp_startcol = ColNr::MAX;
                continue;
            }

            // The first column of the match.
            let pos = self.syn_add_start_off(scan.offsets, &regmatch, SPO_MS_OFF, -1);
            if pos.lnum > self.lnum {
                // Must have used the end of the match in a following line,
                // which we cannot handle.
                block.edit().pattern_mut(idx).sp_startcol = ColNr::MAX;
                continue;
            }
            let startcol = pos.col;
            // Remember the next column where this pattern matches in this
            // line.
            block.edit().pattern_mut(idx).sp_startcol = startcol;
            // A previously found match starts earlier: keep that one.
            if startcol >= self.next_match.col {
                continue;
            }
            // Matched this pattern here before: skip it, and retry in the
            // next column, because it may match from there.
            if self.did_match_already(idx, zero_width) {
                self.try_next_column = true;
                continue;
            }

            let mut endpos = regmatch.endpos[0];
            let mut hl_startpos = self.syn_add_start_off(scan.offsets, &regmatch, SPO_HS_OFF, -1);
            // The region start defaults to the end of the start match.
            let eos_pos = self.syn_add_end_off(scan.offsets, &regmatch, SPO_RS_OFF, 0);

            let mut flags = SynFlags::NONE;
            let mut eoe_pos = LPos {
                lnum: LineNr::ZERO,
                col: ColNr::ZERO,
            };
            let mut end_idx = 0;
            let mut hl_endpos = LPos {
                lnum: LineNr::ZERO,
                col: ColNr::ZERO,
            };

            if scan.ty == SPTYPE_START && scan.flags.has(SynFlags::ONELINE) {
                // A "oneline" must end in this line too. Look for the end
                // after the start match, and set every resulting position at
                // once.
                let end = self.find_endpos(idx, endpos, captures.as_deref());
                if end.m_endpos.lnum == LineNr::ZERO {
                    continue; // not found
                }
                endpos = end.m_endpos;
                hl_endpos = end.hl_endpos;
                eoe_pos = end.eoe_pos;
                end_idx = end.end_idx;
                if let Some(f) = end.flags {
                    flags = f;
                }
            } else if scan.ty == SPTYPE_MATCH {
                // For a "match" the size must be > 0 once the end offset has
                // been added -- except when syncing.
                hl_endpos = self.syn_add_end_off(scan.offsets, &regmatch, SPO_HE_OFF, 0);
                endpos = self.syn_add_end_off(scan.offsets, &regmatch, SPO_ME_OFF, 0);
                if endpos.lnum == self.lnum && endpos.col + c_int::from(syncing) < startcol {
                    // An empty match: may need to try again in the next
                    // column.
                    if regmatch.startpos[0].col == regmatch.endpos[0].col {
                        self.try_next_column = true;
                    }
                    continue;
                }
            }

            // Keep the best match so far. Highlighting must start after
            // startpos and end before endpos.
            if hl_startpos.lnum == self.lnum && hl_startpos.col < startcol {
                hl_startpos.col = startcol;
            }
            limit_pos_zero(&mut hl_endpos, endpos);

            self.next_match = NextMatch {
                idx,
                col: startcol,
                m_endpos: endpos,
                h_startpos: hl_startpos,
                h_endpos: hl_endpos,
                eos_pos,
                eoe_pos,
                end_idx,
                flags,
                extmatch: captures,
            };
        }
    }

    /// Can the pattern `spp` describes match here at all: is it the right
    /// kind of item, and do the containment rules admit it?
    ///
    /// This is one `if (A && B && C && D)` upstream, and every operand short
    /// circuits: `in_id_list` is the expensive one and runs last.
    #[inline]
    fn pattern_admitted(
        &self,
        idx: c_int,
        spp: &PatScan,
        cur_si: Option<c_int>,
        syncing: bool,
        displaying: bool,
    ) -> bool {
        if spp.syncing != syncing {
            return false;
        }
        if !displaying && spp.flags.has(SynFlags::DISPLAY) {
            return false;
        }
        if spp.ty != SPTYPE_MATCH && spp.ty != SPTYPE_START {
            return false;
        }
        let block = self.block();
        let held = block.read();
        let cont_in = &held.pattern(idx).sp_cont_in_list;
        let admitted = if !self.next_list.is_none() {
            // A pending `nextgroup=` admits only what it names.
            self.in_id_list(None, &self.next_list, spp.syn, cont_in, SynFlags::NONE)
        } else if let Some(cur_si) = cur_si {
            // Inside an item, only what its `contains=` names.
            let contains = &self.item(cur_si).si_cont_list;
            self.in_id_list(Some(cur_si), contains, spp.syn, cont_in, spp.flags)
        } else {
            // At the top level, anything that is not `contained`.
            !spp.flags.has(SynFlags::CONTAINED)
        };
        drop(held);
        admitted
    }

    /// Publish the attributes of the innermost item whose highlight range
    /// covers the current column into `current`, and answer that item.
    ///
    /// Answers `None` when `cur_si` is `None`, i.e. nothing matched here at
    /// all.
    fn pick_current_attr(&mut self, cur_si: Option<c_int>) -> Option<c_int> {
        let sub_char = self.current.sub_char;
        self.current = CurrentAttr {
            sub_char,
            ..CurrentAttr::NONE
        };
        cur_si?;
        // Use the attributes of the innermost item if we are inside its
        // highlighting; if not, of the item around it, and so on.
        let (lnum, col) = (self.lnum, self.col);
        let mut walked = None;
        let mut idx = self.top();
        while idx >= 0 {
            let sip = self.item(idx);
            walked = Some(idx);
            let started = lnum > sip.si_h_startpos.lnum
                || (lnum == sip.si_h_startpos.lnum && col >= sip.si_h_startpos.col);
            let not_ended = sip.si_h_endpos.lnum == LineNr::ZERO
                || lnum < sip.si_h_endpos.lnum
                || (lnum == sip.si_h_endpos.lnum && col < sip.si_h_endpos.col);
            if started && not_ended {
                self.current = CurrentAttr {
                    attr: sip.si_attr,
                    id: sip.si_id,
                    trans_id: sip.si_trans_id,
                    flags: sip.si_flags,
                    seqnr: sip.si_seqnr,
                    sub_char: sip.si_cchar,
                };
                break;
            }
            idx -= 1;
        }
        // When no item covered the column this is the outermost one the walk
        // touched -- upstream's `sip` after the loop, which the spell test
        // below reads `si_cont_list` from. Kept exactly, including the `None`
        // it holds when the stack is empty.
        walked
    }

    /// Whether spell checking should be done in the item the attribute walk
    /// left at `sip`.
    fn item_can_spell(&self, sip: c_int) -> bool {
        let block = self.block();
        let mut sps = SynGroup { inc_tag: 0, id: 0 };
        // The two cluster ids are looked up as bare groups: no `containedin=`.
        let no_cont_in = &IdList::NONE;
        let contains = &self.item(sip).si_cont_list;
        let trans_id = self.current.trans_id;
        if block.read().b_spell_cluster_id == 0 {
            // There is no @Spell cluster: spell check items without a
            // @NoSpell cluster.
            if block.read().b_nospell_cluster_id == 0 || trans_id == 0 {
                return block.read().b_syn_spell != SYNSPL_NOTOP;
            }
            sps.id = id16(block.read().b_nospell_cluster_id);
            return !self.in_id_list(Some(sip), contains, sps, no_cont_in, SynFlags::NONE);
        }
        // The @Spell cluster is defined: spell check in items carrying it,
        // but not when @NoSpell is there too. At the top level only spell
        // check when `:syntax spell toplevel` was used.
        if trans_id == 0 {
            return block.read().b_syn_spell == SYNSPL_TOP;
        }
        sps.id = id16(block.read().b_spell_cluster_id);
        let mut can = self.in_id_list(Some(sip), contains, sps, no_cont_in, SynFlags::NONE);
        if block.read().b_nospell_cluster_id != 0 {
            sps.id = id16(block.read().b_nospell_cluster_id);
            if self.in_id_list(Some(sip), contains, sps, no_cont_in, SynFlags::NONE) {
                can = false;
            }
        }
        can
    }

    /// Have we already matched pattern `idx` at the current column?
    ///
    /// Two places to look: an item already on the state stack that started
    /// here, and the list of zero-width items with a `nextgroup=` used in
    /// this column.
    fn did_match_already(&self, idx: c_int, gap: &[c_int]) -> bool {
        let (lnum, col) = (self.lnum, self.col);
        self.stack.iter().rev().any(|si| {
            si.si_m_startcol == col.get() && si.si_m_lnum == lnum.get() && si.si_idx == idx
        }) || gap.contains(&idx)
    }
}

/// Whether the character at byte `at` of `line` belongs to a word in
/// `buffer`: [`is_word_at`] with its ASCII case in line, because
/// [`SynState::try_keyword`] asks twice per cell.
#[inline(always)]
fn word_char_at(line: &[u8], at: usize, buffer: Buf) -> bool {
    match line.get(at) {
        Some(&lead) if lead < 0x80 => vim_iswordc_buf(Codepoint::from(lead), buffer),
        Some(_) => is_word_at(&line[at..], buffer),
        None => false,
    }
}

/// Whether spell checking is done outside every syntax item: only when there
/// is no `@Spell` cluster, or when `:syntax spell toplevel` was used.
fn default_can_spell(block: SynBlockRef) -> bool {
    if block.read().b_syn_spell == SYNSPL_DEFAULT {
        block.read().b_spell_cluster_id == 0
    } else {
        block.read().b_syn_spell == SYNSPL_TOP
    }
}

/// What [`SynState::scan_patterns`] needs from one pattern, copied out.
///
/// The loop calls `find_endpos`, which reaches the pattern array again and
/// writes into it, so no borrow of the array may be live across the body.
#[derive(Debug)]
struct PatScan {
    syncing: bool,
    flags: SynFlags,
    ty: c_int,
    line_id: c_int,
    startcol: c_int,
    syn: SynGroup,
    offsets: PatOffsets,
}

impl PatScan {
    fn of(block: SynBlockRef, idx: c_int) -> PatScan {
        let held = block.read();
        let spp = held.pattern(idx);
        let scan = PatScan {
            syncing: spp.sp_syncing,
            flags: spp.sp_flags,
            ty: c_int::from(spp.sp_type),
            line_id: spp.sp_line_id,
            startcol: spp.sp_startcol.get(),
            syn: spp.sp_syn,
            offsets: spp.offsets(),
        };
        drop(held);
        scan
    }
}
