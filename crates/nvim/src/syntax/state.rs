//! The per-line driver.
//!
//! [`Win::syntax_start`] is the entry point every reader goes through: it
//! points the parser at a window/buffer, finds a state to start from (the
//! cache in `stack.rs`, or a `syn_sync` scan) and parses forward to the wanted
//! line. [`SynState::finish_line`] is one line of that walk,
//! [`SynState::start_line`] resets the per-line state, and
//! [`SynState::update_ends`] recomputes where the items on the stack end
//! after the state was loaded from the cache.

#![forbid(unsafe_code)]

use crate::syntax::EntryId;
use crate::syntax::IdList;
use crate::syntax::SPTYPE_MATCH;
use crate::syntax::SYNFLD_MINIMUM;
use crate::syntax::SynFlags;
use crate::syntax::SynState;
use crate::syntax::host::Host;
use crate::types::ColNr;
use crate::types::LPos;
use crate::types::LineNr;
use core::ffi::c_int;

impl<H: Host> SynState<H> {
    /// Start parsing line `lnum` of `host`'s buffer: find a state to start
    /// from (the cache, or a sync scan) and parse forward to the line.
    pub(crate) fn start(&mut self, host: H, lnum: LineNr) {
        self.current.sub_char = 0;
        let changedtick = host.changedtick();
        if !self.host.is_some_and(|old| old.same_target(host)) || self.changedtick != changedtick {
            self.invalidate_current_state();
        }
        self.host = Some(host);
        self.changedtick = changedtick;
        // A change since the last call may have left the line copy behind.
        self.line_changed_since(changedtick);

        self.stack_alloc();
        let block = self.host();
        block.edit().b_sst_lasttick = host.display_tick();

        // If the state at the end of the previous line is useful, store it.
        if self.stack_valid && self.lnum < lnum && self.lnum < host.line_count() {
            self.finish_line(false);
            if !self.state_stored {
                self.lnum += 1;
                self.store_current_state();
            }
            // If lnum is now "lnum", keep the current state -- which happens
            // very often. Otherwise work it out below.
            if self.lnum != lnum {
                self.invalidate_current_state();
            }
        } else {
            self.invalidate_current_state();
        }

        // Try to synchronise from a saved state, but only if "lnum" is
        // neither before one nor too far beyond one.
        let mut last_valid = None;
        if !self.stack_valid {
            let mut last_min_valid = None;
            let minlines = block.read().b_syn_sync_minlines;
            for id in block.read().b_sst.used() {
                let held = block.read();
                let entry = held.b_sst.entry(id);
                if entry.lnum > lnum {
                    break;
                }
                if entry.change_lnum == LineNr::ZERO {
                    last_valid = Some(id);
                    if entry.lnum >= lnum - minlines {
                        last_min_valid = Some(id);
                    }
                }
                drop(held);
            }
            if let Some(id) = last_min_valid {
                self.load_current_state(id);
            }
        }

        // Still nothing: re-synchronise.
        let first_stored = if self.stack_valid {
            self.lnum
        } else {
            self.sync(lnum, last_valid);
            LineNr::new(if self.lnum == LineNr::ONE {
                1 // the first line is always valid, whatever "minlines" says
            } else {
                // "minlines" lines have to be parsed before a state can be
                // considered valid enough to store.
                (self.lnum + block.read().b_syn_sync_minlines).get()
            })
        };

        // Advance from the sync point or the saved state to the wanted line,
        // saving some entries along the way to sync with later on.
        let dist = self.store_distance();
        let mut prev = None;
        while self.lnum < lnum {
            self.start_line();
            self.finish_line(false);
            self.lnum += 1;
            if self.lnum >= first_stored {
                prev = self.record_line(prev, lnum, dist);
            }

            // This can take a long time: stop when CTRL-C is pressed. The
            // current state is then wrong.
            if host.interrupted() {
                self.lnum = lnum;
                break;
            }
        }
        self.start_line();
    }

    /// How many lines apart to store cache entries for lines that are not
    /// displayed. Displayed lines get one each; the rest share what is left.
    pub(crate) fn store_distance(&self) -> i32 {
        let entries = c_int::try_from(self.host().read().b_sst.len())
            .expect("the cache is a few thousand entries at most");
        let rows = self.host().rows();
        if entries <= rows {
            999999
        } else {
            self.line_count().get() / (entries - rows) + 1
        }
    }

    /// After parsing up to `lnum`, either adopt the cached state for this
    /// line or store the one just computed. Answers the cache entry to carry
    /// into the next line.
    ///
    /// When the cached entry for this line matches what we parsed, every
    /// entry below it that was only waiting on a change *before* this line
    /// becomes valid again -- which is what turns one re-parse into a whole
    /// valid tail.
    fn record_line(
        &mut self,
        mut prev: Option<EntryId>,
        lnum: LineNr,
        dist: i32,
    ) -> Option<EntryId> {
        let parsed_lnum = self.lnum;
        let block = self.host();
        if prev.is_none() {
            prev = block.read().b_sst.find(parsed_lnum - 1);
        }
        let sp = {
            let held = block.read();
            let cache = &held.b_sst;
            let mut sp = prev.or(cache.first());
            while let Some(id) = sp
                && cache.entry(id).lnum < parsed_lnum
            {
                sp = cache.next(id);
            }
            drop(held);
            sp
        };

        if let Some(id) = sp
            && block.read().b_sst.entry(id).lnum == parsed_lnum
            && self.syn_stack_equal(id)
        {
            let mut prev = id;
            let mut sp = Some(id);
            while let Some(id) = sp
                && block.read().b_sst.entry(id).change_lnum <= parsed_lnum
            {
                let mut held = block.edit();
                let entry = held.b_sst.entry_mut(id);
                if entry.lnum <= lnum {
                    prev = id; // a valid state before the desired line
                } else if entry.change_lnum == LineNr::ZERO {
                    break; // past the states that depend on a change
                }
                entry.change_lnum = LineNr::ZERO;
                drop(held);
                sp = block.read().b_sst.next(id);
            }
            self.load_current_state(prev);
            return Some(prev);
        }

        // Store the state at this line when it is the first one, the line we
        // are parsing for, or far enough from the last stored one.
        if prev.is_none_or(|prev| {
            parsed_lnum == lnum || parsed_lnum >= block.read().b_sst.entry(prev).lnum + dist
        }) {
            return self.store_current_state();
        }
        prev
    }

    /// Empty the state stack. It stays valid, as upstream's `ga_clear`
    /// leaves it.
    pub(crate) fn clear_current_state(&mut self) {
        self.stack.clear();
    }

    /// Reset the per-line state before parsing a line.
    pub(crate) fn start_line(&mut self) {
        self.finished = false;
        self.col = ColNr::ZERO;

        // The end of a start/skip/end that continues from the previous line
        // needs updating, and so do regions with "keepend".
        if self.state_len() > 0 {
            self.update_ends(true);
            self.check_state_ends();
        }

        self.next_match.idx = -1;
        self.line_id += 1;
        self.next_seqnr = 1;
    }

    /// Recompute where the items on the stack end.
    ///
    /// `startofline` says we are at the start of a line, in which case the
    /// innermost item is always updated; otherwise the update is forced only
    /// on the items with "keepend", because they influence what they contain.
    pub(crate) fn update_ends(&mut self, startofline: bool) {
        let block = self.host();
        if startofline {
            // A match carried over from a previous line with a contained
            // region ends as soon as that region ends, so drop the end it has
            // and mark it as continued.
            let lnum = self.lnum;
            for cur_si in &mut self.stack {
                if cur_si.si_idx >= 0
                    && c_int::from(block.read().pattern(cur_si.si_idx).sp_type) == SPTYPE_MATCH
                    && cur_si.si_m_endpos.lnum < lnum
                {
                    cur_si.si_flags |= SynFlags::MATCHCONT;
                    cur_si.si_m_endpos = LPos {
                        lnum: LineNr::ZERO,
                        col: ColNr::ZERO,
                    };
                    cur_si.si_h_endpos = cur_si.si_m_endpos;
                    cur_si.si_ends = 1;
                }
            }
        }

        // Start from the innermost "extend" item, as check_keepend does: a
        // "keepend" outside it does nothing. If "extend" has just been
        // removed (`!startofline`) the normal regions inside a "keepend" need
        // updating too, because "extend" could have extended those as well.
        let mut i = self.top();
        if self.keepend_level >= 0 {
            while i > self.keepend_level {
                if self.item(i).si_flags.has(SynFlags::EXTEND) {
                    break;
                }
                i -= 1;
            }
        }

        let mut seen_keepend = false;
        while i < self.state_len() {
            let innermost = i == self.top();
            let lnum = self.lnum;
            let cur_si = self.item_mut(i);
            if cur_si.si_flags.has(SynFlags::KEEPEND)
                || (seen_keepend && !startofline)
                || (innermost && startofline)
            {
                // Highlighting starts in column 0.
                cur_si.si_h_startpos.col = ColNr::ZERO;
                cur_si.si_h_startpos.lnum = lnum;

                let (matchcont, keepend) = (
                    cur_si.si_flags.has(SynFlags::MATCHCONT),
                    cur_si.si_flags.has(SynFlags::KEEPEND),
                );
                if !matchcont {
                    self.update_si_end(i, self.col.get(), !startofline);
                }
                if !startofline && keepend {
                    seen_keepend = true;
                }
            }
            i += 1;
        }
        self.check_keepend();
    }

    /// Throw the state away and mark it invalid.
    pub(crate) fn invalidate_current_state(&mut self) {
        self.clear_current_state();
        self.stack_valid = false;
        self.next_list = IdList::NONE;
        self.keepend_level = -1;
        self.forget_line();
    }

    /// Mark the state valid and ready to be pushed onto. A stack that is
    /// already valid keeps whatever it holds, as upstream's does.
    pub(crate) fn validate_current_state(&mut self) {
        self.stack_valid = true;
    }

    /// Parse to the end of the current line without answering any
    /// attributes; only the state at the end of the line is wanted.
    ///
    /// May start anywhere in the line, as long as the state is valid. While
    /// syncing, answers whether a sync point was found.
    pub(crate) fn finish_line(&mut self, syncing: bool) -> bool {
        while !self.finished {
            self.current_attr(syncing, false, None, false);

            if syncing && self.state_len() != 0 {
                // Check for a match with a sync item.
                let si_idx = self.item(self.top()).si_idx;
                if si_idx >= 0
                    && self
                        .host()
                        .read()
                        .pattern(si_idx)
                        .sp_flags
                        .has(SynFlags::SYNC_HERE | SynFlags::SYNC_THERE)
                {
                    return true;
                }

                // current_attr() skipped the check for an item that ends
                // here; do it now. Be careful not to go past the NUL.
                let prev_col = self.col;
                if !self.line_ends_at(self.col).0 {
                    self.col += 1;
                }
                self.check_state_ends();
                self.col = prev_col;
            }
            self.col += 1;
        }
        false
    }
}

impl<H: Host> SynState<H> {
    /// Stop parsing syntax above line `lnum`.
    ///
    /// If the stored state at or below this line depended on a change before
    /// it, it now depends on the line below the last parsed one. The window
    /// looks like: the line which changed, the displayed lines, then `lnum`
    /// -- the line below the window.
    pub(crate) fn end_parsing(&mut self, lnum: LineNr) {
        let block = self.host();
        let mut sp = block.read().b_sst.find(lnum);
        if let Some(id) = sp
            && block.read().b_sst.entry(id).lnum < lnum
        {
            sp = block.read().b_sst.next(id);
        }
        if let Some(id) = sp
            && block.read().b_sst.entry(id).change_lnum != LineNr::ZERO
        {
            block.edit().b_sst.entry_mut(id).change_lnum = lnum;
        }
    }

    /// Has the syntax at the start of `lnum` changed since last time?
    ///
    /// Only called just after the last column of the previous line, to
    /// decide whether the next line has to be redrawn too.
    pub(crate) fn check_changed(&mut self, lnum: LineNr) -> bool {
        // Only worth checking when `lnum` is just below the line we last
        // parsed and there is a saved state for it.
        if !self.stack_valid || lnum != self.lnum + 1 {
            return true;
        }
        let block = self.host();
        let Some(sp) = block
            .read()
            .b_sst
            .find(lnum)
            .filter(|&id| block.read().b_sst.entry(id).lnum == lnum)
        else {
            return true;
        };

        // Finish the previous line, which is needed when not all of it was
        // drawn, and compare with the state saved for this one.
        self.finish_line(false);
        let changed = !self.syn_stack_equal(sp);

        // Store the current state for later use.
        self.lnum += 1;
        self.store_current_state();
        changed
    }

    /// How many `fold` items are open at the current position.
    fn cur_foldlevel(&self) -> i32 {
        c_int::try_from(
            self.stack
                .iter()
                .filter(|si| si.si_flags.has(SynFlags::FOLD))
                .count(),
        )
        .unwrap_or(c_int::MAX)
    }

    /// The fold level of line `lnum`, for `'foldmethod'=syntax`: the `fold`
    /// items open at its start, or with `:syntax foldlevel minimum` the
    /// lowest level in the line that a higher one follows.
    pub(crate) fn fold_level(&mut self, host: H, lnum: LineNr) -> i32 {
        self.start(host, lnum);

        // Start with the fold level at the start of the line.
        let mut level = self.cur_foldlevel();

        if host.read().b_syn_foldlevel == SYNFLD_MINIMUM {
            // Find the lowest fold level that is followed by a higher one.
            let mut low_level = level;
            while !self.finished {
                self.current_attr(false, false, None, false);
                let cur_level = self.cur_foldlevel();
                if cur_level < low_level {
                    low_level = cur_level;
                } else if cur_level > low_level {
                    level = low_level;
                }
                self.col += 1;
            }
        }
        level
    }
}
