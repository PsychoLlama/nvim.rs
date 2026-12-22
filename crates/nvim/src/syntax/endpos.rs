//! Where a region ends, and the low-level matching primitives.
//!
//! [`SynState::find_endpos`] is the search for a region's end: the first END pattern that
//! matches after the START, with any SKIP pattern's matches stepped over, and
//! the `matchgroup=` end highlight worked out. Around it sit the primitives the
//! rest of the state machine matches with -- [`SynState::syn_regexec`] (a timed
//! `vim_regexec_multi`), [`SynState::check_keyword_id`] (the keyword hash
//! lookup), and [`SynState::syn_add_start_off`]/[`SynState::syn_add_end_off`], which apply the seven `ms=`/`me=`/
//! `hs=`/`he=`/`rs=`/`re=`/`lc=` offsets to a match.

#![forbid(unsafe_code)]

use crate::narrow::as_index;
use crate::narrow::number_as_col;
use crate::narrow::{count_as_int, len_as_int};
use core::ffi::c_int;

use crate::charset::display::foldcase;
use crate::charset::is_word_in;
use crate::cstr;
use crate::mbyte::{c_cluster_len, head_off};
use crate::memline::Lines;
use crate::memline::ml_get_buf_len;
use crate::profile::profile_add;
use crate::profile::profile_cmp;
use crate::profile::profile_end;
use crate::profile::profile_start;
use crate::regexp::ExtMatch;
use crate::regexp::ExtMatchIo;
use crate::regexp::ExtMatchRef;
use crate::regexp::RegMMatch;
use crate::regexp::vim_regexec_syntax;
use crate::syntax::IdList;
use crate::syntax::KeyEntry;
use crate::syntax::MAXKEYWLEN;
use crate::syntax::PatOffsets;
use crate::syntax::SPO_COUNT;
use crate::syntax::SPO_HE_OFF;
use crate::syntax::SPO_LC_OFF;
use crate::syntax::SPO_ME_OFF;
use crate::syntax::SPO_RE_OFF;
use crate::syntax::SPTYPE_END;
use crate::syntax::SPTYPE_SKIP;
use crate::syntax::SPTYPE_START;
use crate::syntax::SYN_TIME_ON;
use crate::syntax::SynFlags;
use crate::syntax::SynState;
use crate::types::ColNr;
use crate::types::LPos;
use crate::types::LineNr;
use crate::types::SynTime;
use crate::winlayer::Win;
use crate::winlayer::WinId;

/// What [`SynState::find_endpos`] found.
///
/// `m_endpos.lnum == 0` is the "no END pattern matched in this line" answer,
/// and then every other field is meaningless -- the region continues into the
/// next line. That spelling is upstream's, and callers test it directly.
#[derive(Debug)]
pub(crate) struct RegionEnd {
    /// End of the match: where the region stops.
    pub(crate) m_endpos: LPos,
    /// End of the highlighting, which a `me=`/`he=` offset can pull in front
    /// of the match end.
    pub(crate) hl_endpos: LPos,
    /// End of the END pattern's own match, for the `matchgroup=` item that
    /// highlights it.
    pub(crate) eoe_pos: LPos,
    /// Index of the END pattern when it has a `matchgroup=` of its own, else
    /// 0.
    pub(crate) end_idx: c_int,
    /// The flags of the END pattern that matched. `None` when none did; the
    /// caller keeps whatever flags it already had.
    pub(crate) flags: Option<SynFlags>,
}

impl RegionEnd {
    /// The "no end in this line" answer.
    const fn none() -> Self {
        let zero = LPos {
            lnum: LineNr::ZERO,
            col: ColNr::ZERO,
        };
        RegionEnd {
            m_endpos: zero,
            hl_endpos: zero,
            eoe_pos: zero,
            end_idx: 0,
            flags: None,
        }
    }
}

impl SynState {
    /// Run pattern `idx`'s program over `lnum` from `col`, into a fresh match.
    ///
    /// `ext` is what the pattern's `\z1`..`\z9` match: the captures of the
    /// region's start pattern, when this is one of its skip or end patterns.
    /// Answers whether it matched, the match, and the pattern's own `\z(`
    /// captures when it is a start pattern that has some.
    ///
    /// The engine may hand back a *different* program (`vim_regexec_multi` can
    /// recompile), so the answer is written back into the pattern, and each
    /// pattern is timed into its own `sp_time`.
    pub(crate) fn run_pattern(
        &mut self,
        idx: c_int,
        lnum: LineNr,
        col: ColNr,
        ext: Option<&ExtMatch>,
    ) -> (bool, RegMMatch, Option<ExtMatchRef>) {
        let mut regmatch = empty_regmmatch();
        // A negative leading context (`lc=-1`) starts the search after the
        // current column, which can be past the end of the line: nothing
        // matches there. (Upstream reads past the line's NUL.)
        if col > ml_get_buf_len(self.buffer, lnum) {
            return (false, regmatch, None);
        }
        let block = self.block();
        // The program and the timing are taken out for the match, which
        // reads the buffer (whose block this may be), and put back after:
        // both are cells, so neither side needs more than a read.
        let held = block.read();
        let spp = held.pattern(idx);
        regmatch.rmm_ic = spp.sp_ic;
        regmatch.regprog = spp.sp_prog.take();
        let mut time = spp.sp_time.get();
        drop(held);
        let mut captures = None;
        let io = ExtMatchIo {
            input: ext,
            output: Some(&mut captures),
        };
        let matched = self.syn_regexec(&mut regmatch, lnum, col, &mut time, io);
        let held = block.read();
        let spp = held.pattern(idx);
        spp.sp_prog.put(regmatch.regprog.take());
        spp.sp_time.set(time);
        drop(held);
        (matched, regmatch, captures)
    }

    /// Find the end of the start/skip/end region `idx` after `startpos`.
    ///
    /// Only looks in `startpos.lnum`; if no END pattern matches there the region
    /// continues into the next line and the answer is [`RegionEnd::none`]. Also
    /// handles a match item that continued from a previous line.
    ///
    /// `start_ext` are the `\z(` submatches of the START pattern, which the END
    /// and SKIP patterns may refer to with `\z1`..`\z9`.
    pub(crate) fn find_endpos(
        &mut self,
        mut idx: c_int,
        startpos: LPos,
        start_ext: Option<&ExtMatch>,
    ) -> RegionEnd {
        // Just in case we are invoked for a keyword.
        if idx < 0 {
            return RegionEnd::none();
        }

        // Check for being called with a START pattern. Can happen with a match
        // that continues to the next line because it contained a region.
        // Upstream answers `hl_endpos = startpos` here, which no caller reads:
        // both test `m_endpos.lnum` first, and it is 0.
        if c_int::from(self.block().read().pattern(idx).sp_type) != SPTYPE_START {
            let mut end = RegionEnd::none();
            end.hl_endpos = startpos;
            return end;
        }

        // Find the SKIP or first END pattern after the last START pattern. The
        // patterns of one `:syntax region` are stored consecutively, START(s)
        // then an optional SKIP then the ENDs.
        while c_int::from(self.block().read().pattern(idx).sp_type) == SPTYPE_START {
            idx += 1;
        }
        let skip_idx = if c_int::from(self.block().read().pattern(idx).sp_type) == SPTYPE_SKIP {
            idx += 1;
            Some(idx - 1)
        } else {
            None
        };

        let saved = self.install_syntax_chartab();

        let start_idx = idx;
        let mut matchcol = startpos.col;
        let answer = self.find_endpos_scan(start_idx, skip_idx, startpos, &mut matchcol, start_ext);

        self.restore_chartab(saved);
        answer
    }

    /// The search loop of [`find_endpos`]: try every END pattern from `start_idx`,
    /// step `matchcol` over anything the SKIP pattern claims, and repeat.
    fn find_endpos_scan(
        &mut self,
        start_idx: c_int,
        skip_idx: Option<c_int>,
        startpos: LPos,
        matchcol: &mut ColNr,
        ext: Option<&ExtMatch>,
    ) -> RegionEnd {
        loop {
            let Some((best_idx, best)) = self.best_end_match(start_idx, startpos, *matchcol, ext)
            else {
                // All end patterns tried with no match: the item continues
                // until end-of-line.
                return RegionEnd::none();
            };
            if let Some(skip_idx) = skip_idx {
                match self.skip_past(skip_idx, startpos, best.startpos[0], *matchcol, ext) {
                    Skipped::No => {}
                    // The skip match reaches the end of the line (or the next
                    // one): no end pattern can match in this line after all.
                    Skipped::PastLine => return RegionEnd::none(),
                    Skipped::To(col) => {
                        *matchcol = col;
                        continue; // start with the first end pattern again
                    }
                }
            }
            return self.end_positions(best_idx, &best, startpos);
        }
    }

    /// The END pattern that matches first at or after `matchcol`, with its match.
    fn best_end_match(
        &mut self,
        start_idx: c_int,
        startpos: LPos,
        matchcol: ColNr,
        ext: Option<&ExtMatch>,
    ) -> Option<(c_int, RegMMatch)> {
        let mut best: Option<(c_int, RegMMatch)> = None;
        let mut idx = start_idx;
        while idx < count_as_int(self.block().read().patterns().len()) {
            let spp = self.block();
            let held = spp.read();
            let spp = held.pattern(idx);
            if c_int::from(spp.sp_type) != SPTYPE_END {
                break; // past the last END pattern of this region
            }
            let lc_col = (matchcol.get() - spp.sp_offsets[SPO_LC_OFF as usize]).max(0);

            let (matched, regmatch, _) =
                self.run_pattern(idx, startpos.lnum, ColNr::new(lc_col), ext);
            let col = regmatch.startpos[0].col;
            drop(held);
            if matched && best.as_ref().is_none_or(|(_, b)| col < b.startpos[0].col) {
                best = Some((idx, regmatch));
            }
            idx += 1;
        }
        best
    }
}

/// What the SKIP pattern did to the search position.
#[derive(Debug)]
enum Skipped {
    /// It did not match before the end pattern; use the end pattern.
    No,
    /// It ran to the next line, or included the end of this one.
    PastLine,
    /// Resume the end-pattern search at this column.
    To(ColNr),
}

impl SynState {
    /// Does the SKIP pattern match before the best END pattern's match?
    fn skip_past(
        &mut self,
        skip_idx: c_int,
        startpos: LPos,
        best_start: LPos,
        matchcol: ColNr,
        ext: Option<&ExtMatch>,
    ) -> Skipped {
        let offsets = self.block().read().pattern(skip_idx).offsets();
        let lc_col = (matchcol.get() - offsets.offsets[SPO_LC_OFF as usize]).max(0);
        let (matched, regmatch, _) =
            self.run_pattern(skip_idx, startpos.lnum, ColNr::new(lc_col), ext);
        if !matched || regmatch.startpos[0].col > best_start.col {
            return Skipped::No;
        }

        // Add the offset to the skip pattern's match.
        let pos = self.syn_add_end_off(offsets, &regmatch, SPO_ME_OFF, 1);
        if pos.lnum > startpos.lnum {
            // The skip pattern goes on to the next line, so there is no match
            // with an end pattern in this line.
            return Skipped::PastLine;
        }
        let line_len = ml_get_buf_len(self.buffer, startpos.lnum);

        // Take care of an empty match or a negative offset.
        let col = if pos.col <= matchcol {
            matchcol + 1
        } else if pos.col <= regmatch.endpos[0].col {
            pos.col
        } else {
            // Be careful not to jump over the NUL at the end of the line.
            let mut col = regmatch.endpos[0].col;
            while col < line_len && col < pos.col {
                col += 1;
            }
            col
        };
        if col >= line_len {
            // The skip pattern includes end-of-line.
            Skipped::PastLine
        } else {
            Skipped::To(col)
        }
    }

    /// Turn the winning END match into the four positions the caller wants.
    fn end_positions(&self, best_idx: c_int, best: &RegMMatch, startpos: LPos) -> RegionEnd {
        let block = self.block();
        let held = block.read();
        let spp = held.pattern(best_idx);
        let offsets = spp.offsets();

        // Match from the start pattern to the end pattern, corrected for the
        // end pattern's match and highlight offsets. Neither may end before
        // the start.
        let mut m_endpos = self.syn_add_end_off(offsets, best, SPO_ME_OFF, 1);
        if m_endpos.lnum == startpos.lnum && m_endpos.col < startpos.col {
            m_endpos.col = startpos.col;
        }
        let mut eoe_pos = self.syn_add_end_off(offsets, best, SPO_HE_OFF, 1);
        if eoe_pos.lnum == startpos.lnum && eoe_pos.col < startpos.col {
            eoe_pos.col = startpos.col;
        }
        limit_pos(&mut eoe_pos, m_endpos);

        let (hl_endpos, end_idx, m_endpos) =
            if spp.sp_syn_match_id != spp.sp_syn.id && spp.sp_syn_match_id != 0 {
                // The end group is highlighted differently: the highlighting
                // stops where the `matchgroup=` item takes over, and the match
                // is then turned into that item.
                let flagged = c_int::from(offsets.flags) & (1 << (SPO_RE_OFF + SPO_COUNT)) != 0;
                let base = if flagged {
                    best.endpos[0]
                } else {
                    best.startpos[0]
                };
                let mut hl_endpos = LPos {
                    lnum: base.lnum,
                    col: base.col + offsets.offsets[SPO_RE_OFF as usize],
                };
                if hl_endpos.lnum == startpos.lnum && hl_endpos.col < startpos.col {
                    hl_endpos.col = startpos.col;
                }
                limit_pos(&mut hl_endpos, m_endpos);
                (hl_endpos, best_idx, hl_endpos)
            } else {
                (eoe_pos, 0, m_endpos)
            };

        let end = RegionEnd {
            m_endpos,
            hl_endpos,
            eoe_pos,
            end_idx,
            flags: Some(spp.sp_flags),
        };
        drop(held);
        end
    }
}

/// An empty `RegMMatch`, which `vim_regexec_multi` fills in.
pub(crate) const fn empty_regmmatch() -> RegMMatch {
    RegMMatch {
        regprog: None,
        startpos: [LPos {
            lnum: LineNr::ZERO,
            col: ColNr::ZERO,
        }; 10],
        endpos: [LPos {
            lnum: LineNr::ZERO,
            col: ColNr::ZERO,
        }; 10],
        rmm_matchcol: ColNr::ZERO,
        rmm_ic: 0,
        rmm_maxcol: ColNr::ZERO,
    }
}

/// Limit `pos` not to be after `limit`.
pub(crate) fn limit_pos(pos: &mut LPos, limit: LPos) {
    if pos.lnum > limit.lnum {
        *pos = limit;
    } else if pos.lnum == limit.lnum && pos.col > limit.col {
        pos.col = limit.col;
    }
}

/// [`limit_pos`], but a `pos` of line 0 -- "not set" -- takes the limit.
pub(crate) fn limit_pos_zero(pos: &mut LPos, limit: LPos) {
    if pos.lnum == LineNr::ZERO {
        *pos = limit;
    } else {
        limit_pos(pos, limit);
    }
}

impl SynState {
    /// Apply the `me=`/`he=`/`re=` end offset `idx` of `spp` to `regmatch`.
    ///
    /// `extra` is added when the offset is measured from the *start* of the match
    /// (`me=s+1`), which is how "one past" is spelled for a region's end.
    pub(crate) fn syn_add_end_off(
        &self,
        spp: PatOffsets,
        regmatch: &RegMMatch,
        idx: c_int,
        extra: c_int,
    ) -> LPos {
        let flagged = c_int::from(spp.flags) & (1 << idx) != 0;
        let base = if flagged {
            regmatch.startpos[0]
        } else {
            regmatch.endpos[0]
        };
        let off = spp.offsets[as_index(idx)] + if flagged { extra } else { 0 };

        let col = if base.lnum > self.line_count() {
            // Watch out for a match with the last NL in the buffer. Matters for
            // "rs=e+2" when there is a matchgroup.
            0
        } else {
            self.walk_chars(base.lnum, base.col, off).get()
        };
        LPos {
            lnum: base.lnum,
            col: ColNr::new(col),
        }
    }

    /// Apply the `ms=`/`hs=`/`rs=` start offset `idx` of `spp` to `regmatch`.
    ///
    /// Differs from [`syn_add_end_off`] in three ways, all upstream's: the offset
    /// flag lives in the *upper* half of `sp_off_flags`, a set flag means the
    /// offset is measured from the match *end* rather than its start, and a
    /// position past the last line is clamped to the end of the last line instead
    /// of to column 0.
    pub(crate) fn syn_add_start_off(
        &self,
        spp: PatOffsets,
        regmatch: &RegMMatch,
        idx: c_int,
        extra: c_int,
    ) -> LPos {
        let flagged = c_int::from(spp.flags) & (1 << (idx + SPO_COUNT)) != 0;
        let base = if flagged {
            regmatch.endpos[0]
        } else {
            regmatch.startpos[0]
        };
        let off = spp.offsets[as_index(idx)] + if flagged { extra } else { 0 };

        let (lnum, col) = if base.lnum > self.line_count() {
            // A "\n" at the end of the pattern may take us below the last line.
            let lnum = self.line_count();
            (lnum, ml_get_buf_len(self.buffer, lnum))
        } else {
            (base.lnum, base.col)
        };
        LPos {
            lnum,
            col: self.walk_chars(lnum, col, off),
        }
    }

    /// Step `off` characters forward (or backward) from `col` in line `lnum`,
    /// stopping at the line's ends. Answers the resulting column.
    fn walk_chars(&self, lnum: LineNr, col: ColNr, off: c_int) -> ColNr {
        if off == 0 {
            return col;
        }
        let mut lines = Lines::in_buffer(self.buffer);
        let line = lines.line(lnum);
        let mut at = col.as_usize().min(line.len());
        let mut left = off;
        if off > 0 {
            while left > 0 && at < line.len() {
                at += c_cluster_len(&line[at..]);
                left -= 1;
            }
        } else {
            while left < 0 && at > 0 {
                at -= head_off(&line, at - 1) + 1;
                left += 1;
            }
        }
        drop(line);
        ColNr::from_index(at)
    }

    /// Length of the line being parsed.
    #[inline]
    pub(crate) fn curline_len(&mut self) -> ColNr {
        ColNr::try_from(self.curline().len()).unwrap_or(ColNr::MAX)
    }

    /// The byte at `col` of the line being parsed, NUL at and past its end.
    pub(crate) fn curline_byte(&mut self, col: ColNr) -> u8 {
        cstr::byte_at(self.curline(), col.as_usize())
    }

    /// Whether `col`, and `col + 1`, are at or past the end of the line
    /// being parsed: upstream's tests for the NUL there, which a line holds
    /// only at its end (the memline stores a NUL byte as an `NL`).
    #[inline]
    pub(crate) fn line_ends_at(&mut self, col: ColNr) -> (bool, bool) {
        let len = self.curline_len();
        (col >= len, col + 1 >= len)
    }

    /// Number of lines in the buffer being parsed.
    pub(crate) fn line_count(&self) -> LineNr {
        self.buffer.line_count()
    }

    /// `vim_regexec_multi` in the syntax buffer, timed into `time` when
    /// `:syntime` is on.
    ///
    /// Answers whether there was a match, and on a match shifts `regmatch`'s
    /// positions from pattern-relative to buffer-absolute line numbers.
    pub(crate) fn syn_regexec(
        &mut self,
        regmatch: &mut RegMMatch,
        lnum: LineNr,
        col: ColNr,
        time: &mut SynTime,
        io: ExtMatchIo<'_>,
    ) -> bool {
        let timing = SYN_TIME_ON.get();
        let start = if timing { profile_start() } else { 0 };

        if regmatch.regprog.is_none() {
            // A previous vim_regexec_multi() tried the NFA engine, got
            // NFA_TOO_EXPENSIVE, and compiling with the other engine failed.
            return false;
        }
        // The window and buffer the parser was started for -- the window may
        // have gone, the buffer never has once the parse has begun.
        let (win, buf) = (self.win.and_then(WinId::get), self.buffer);
        regmatch.rmm_maxcol = number_as_col(buf.b_p_smc());
        let mut timed_out = false;
        let tm = self.deadline.as_ref();
        let words = self.word_set();
        let r = vim_regexec_syntax(
            regmatch,
            win,
            buf,
            lnum,
            col,
            tm,
            Some(&mut timed_out),
            io,
            words,
        );

        if timing {
            let took = profile_end(start);
            time.total = profile_add(time.total, took);
            // `profile_cmp(a, b)` is negative when `a` is the *larger* time, so
            // this really does keep the slowest.
            if profile_cmp(took, time.slowest) < 0 {
                time.slowest = took;
            }
            time.count += 1;
            if r > LineNr::ZERO {
                time.match_0 += 1;
            }
        }
        if timed_out
            && let Some(block) = win.map(Win::syntax)
            && !block.read().b_syn_slow
        {
            block.edit().b_syn_slow = true;
            // Said once the parser is put back: see `with_parser`.
            self.too_slow = true;
        }

        if r > LineNr::ZERO {
            regmatch.startpos[0].lnum += lnum.get();
            regmatch.endpos[0].lnum += lnum.get();
            return true;
        }
        false
    }
}

/// A keyword the hash tables claimed.
#[derive(Debug)]
pub(crate) struct KeywordMatch {
    /// Highlight group id of the keyword.
    pub(crate) id: c_int,
    /// Column of the character after the keyword.
    pub(crate) endcol: c_int,
    /// The keyword's `HL_*` flags.
    pub(crate) flags: SynFlags,
    /// Its `nextgroup=` list.
    pub(crate) next_list: IdList,
    /// Its `cchar=` conceal substitution character.
    pub(crate) cchar: c_int,
}

impl SynState {
    /// Check one position in a line for a matching keyword.
    ///
    /// `line` is the parser's line of the parser's buffer, and a keyword
    /// character starts at `startcol` -- the caller has
    /// established that a keyword can start there. `cur_si`, when it is
    /// `Some`, is the current item of the state stack.
    pub(crate) fn check_keyword_id(
        &self,
        line: &[u8],
        startcol: c_int,
        cur_si: Option<c_int>,
    ) -> Option<KeywordMatch> {
        // Find the first character after the keyword; the first character was
        // already checked by the caller. The walk stops at the end of the
        // line at the latest: past it there is no word character.
        let text = &line[as_index(startcol)..];
        let words = self.word_set();
        let mut kwlen = 0;
        loop {
            kwlen += c_cluster_len(&text[kwlen..]);
            if !is_word_in(&text[kwlen..], &words) {
                break;
            }
        }
        if kwlen > MAXKEYWLEN as usize {
            return None;
        }
        let keyword = &text[..kwlen];

        let held = self.block().read();
        let mut found = None;
        if !held.b_keywtab.is_empty() {
            found = self.match_keyword(held.b_keywtab.lookup(keyword), cur_si);
        }
        if found.is_none() && !held.b_keywtab_ic.is_empty() {
            let folded = foldcase(keyword, Some(MAXKEYWLEN as usize + 1));
            found = self.match_keyword(held.b_keywtab_ic.lookup(&folded), cur_si);
        }
        let entry = found?;
        let out = Some(KeywordMatch {
            id: c_int::from(entry.syn.id),
            endcol: startcol + len_as_int(kwlen),
            flags: entry.flags,
            next_list: entry.next_list.clone(),
            cchar: entry.conceal_char,
        });
        drop(held);
        out
    }

    /// The first of a keyword's `entries` that the containment rules admit
    /// here.
    ///
    /// There can be several entries with the same text and different
    /// attributes, newest first. `next_list` (a pending `nextgroup=`)
    /// overrides everything; otherwise a keyword is accepted at the top level
    /// when it is not `contained`, and inside an item when that item's
    /// `contains=` list names it.
    fn match_keyword<'a>(
        &self,
        mut entries: impl Iterator<Item = &'a KeyEntry>,
        cur_si: Option<c_int>,
    ) -> Option<&'a KeyEntry> {
        entries.find(|entry| {
            let (syn, cont_in, flags) = (entry.syn, &entry.cont_in_list, entry.flags);
            if !self.next_list.is_none() {
                self.in_id_list(None, &self.next_list, syn, cont_in, SynFlags::NONE)
            } else if let Some(cur_si) = cur_si {
                let contains = &self.item(cur_si).si_cont_list;
                self.in_id_list(Some(cur_si), contains, syn, cont_in, flags)
            } else {
                !flags.has(SynFlags::CONTAINED)
            }
        })
    }
}
