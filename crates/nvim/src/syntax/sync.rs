//! Finding a line whose syntax state is known — `:syntax sync`.
//!
//! [`syn_sync`] answers "where can parsing safely start for line N", which is
//! what keeps highlighting a line in the middle of a big file from costing a
//! parse of the whole file. Every strategy `:syntax sync` offers lives here:
//! a fixed number of lines back, `fromstart`, a C comment scan, line
//! continuations, and the `grouphere`/`groupthere` sync patterns.
//! [`syn_cmd_sync`] is the command that configures them.

#![forbid(unsafe_code)]

use crate::message_fmt::msg_bytes;
use crate::narrow::count_as_int;
use crate::option::SavedCpo;
use crate::regexp::{char_delim, skip_regexp_at};
use crate::semsg;
use crate::types::Failed;
use core::ffi::{CStr, c_int};
use unicode::WordSet;

use crate::charset::getdigits_int_at;
use crate::drawscreen::UPD_SOME_VALID;
use crate::drawscreen::redraw_curbuf_later;
use crate::ex_docmd::ends_excmd;
use crate::highlight_group::syn_check_group;
use crate::highlight_group::syn_name2id;
use crate::indent_c::find_start_comment;
use crate::input::state::GOT_INT;
use crate::memline::Lines;
use crate::optionstr::OptString;
use crate::os::input::line_breakcheck;
use crate::pos::MAXLNUM;
use crate::regexp::ExtMatchIo;
use crate::regexp::RE_MAGIC;
use crate::regexp::RegMMatch;
use crate::regexp::vim_regcomp;
use crate::syntax::EntryId;
use crate::syntax::KEYWORD_IDX;
use crate::syntax::SF_CCOMMENT;
use crate::syntax::SF_MATCH;
use crate::syntax::SPTYPE_START;
use crate::syntax::SynFlags;
use crate::syntax::SynState;
use crate::syntax::SyntaxError;
use crate::syntax::cur_syn_block;
use crate::syntax::id16;
use crate::syntax::name_in;
use crate::syntax::syn_clear_time;
use crate::syntax::syn_cmd_clear;
use crate::syntax::syn_cmd_list;
use crate::syntax::syn_cmd_match;
use crate::syntax::syn_cmd_region;
use crate::syntax::syn_stack_free_all;
use crate::types::ColNr;
use crate::types::ExArg;
use crate::types::LPos;
use crate::types::LineNr;
use crate::winlayer::Win;
use crate::winlayer::graph::{switch_buffer, switch_window};

/// Where a `:syntax sync match` matched, and what it said to do there.
#[derive(Debug)]
struct SyncPoint {
    /// The sync item's flags -- `grouphere` or `groupthere`.
    flags: SynFlags,
    /// The pattern index of the group to push, or negative for none.
    match_idx: c_int,
    /// Where the match itself began.
    lnum: LineNr,
    col: c_int,
    /// Where it ended.
    m_endpos: LPos,
}

impl SynState {
    /// Find a synchronisation point for line `start_lnum`, setting `current_lnum`
    /// and the current state to it.
    ///
    /// One of three methods, in this order: search backwards for the end of a
    /// C comment, search backwards for the `:syntax sync match` patterns, or simply
    /// start a given number of lines above.
    ///
    /// `last_valid` is the last cached state before `start_lnum` that is still
    /// trustworthy; running into it during the backward scan ends the search.
    pub(crate) fn sync(&mut self, window: Win, start_lnum: LineNr, last_valid: Option<EntryId>) {
        // Clear any current state that might be hanging around.
        self.invalidate_current_state();

        let start_lnum = self.sync_backoff(start_lnum);
        self.lnum = start_lnum;

        let flags = self.block().read().b_syn_sync_flags;
        if flags & SF_CCOMMENT != 0 {
            self.sync_by_ccomment(window, start_lnum);
        } else if flags & SF_MATCH != 0 {
            self.sync_by_match(start_lnum, last_valid);
        }
        self.validate_current_state();
    }

    /// How far above `start_lnum` parsing starts by default.
    ///
    /// At least "minlines" back, but further, so that scrolling backwards does not
    /// resync on every line: it then resyncs one line in N, where N is minlines
    /// times 1.5 -- or times 2 when minlines is small. Watch out for overflow when
    /// minlines is MAXLNUM.
    fn sync_backoff(&self, start_lnum: LineNr) -> LineNr {
        let minlines = self.block().read().b_syn_sync_minlines;
        if minlines > start_lnum.get() {
            return LineNr::ONE;
        }
        let mut back = if minlines == 1 {
            1
        } else if minlines < 10 {
            minlines * 2
        } else {
            minlines * 3 / 2
        };
        let maxlines = self.block().read().b_syn_sync_maxlines;
        if maxlines != 0 && back > maxlines {
            back = maxlines;
        }
        if back >= start_lnum.get() {
            LineNr::ONE
        } else {
            start_lnum - back
        }
    }

    /// Search backwards for the end of a C-style comment, and if the start line
    /// turns out to be inside one, push the syntax item that defines it.
    fn sync_by_ccomment(&mut self, window: Win, mut start_lnum: LineNr) {
        // `find_start_comment` works on the current buffer, so make syn_buf it
        // for a moment. The window moves without its buffer: the parser's buffer
        // is `syn_buf`, which need not be the one `window` shows.
        let saved_win = switch_window(window);
        let saved_buf = switch_buffer(self.buffer);

        // Skip lines that end in a backslash.
        while start_lnum > LineNr::ONE {
            if Lines::current().line(start_lnum - 1).last() != Some(&b'\\') {
                break;
            }
            start_lnum -= 1;
        }
        self.lnum = start_lnum;

        // Set the cursor to the start of the search.
        let cursor_save = window.w_cursor();
        window.cursor().set_lnum(start_lnum);
        window.cursor().set_col(ColNr::ZERO);

        // Restrict the search for the end of the comment to "maxlines".
        let maxlines = self.block().read().b_syn_sync_maxlines as c_int;
        if find_start_comment(maxlines).is_some() {
            let mut idx = count_as_int(self.block().read().patterns().len());
            while idx > 0 {
                idx -= 1;
                let block = self.block();
                let held = block.read();
                let spp = held.pattern(idx);
                if c_int::from(spp.sp_syn.id) == c_int::from(self.block().read().b_syn_sync_id)
                    && c_int::from(spp.sp_type) == SPTYPE_START
                {
                    self.validate_current_state();
                    self.push_current_state(idx);
                    self.update_si_attr(self.state_len() - 1);
                    break;
                }
                drop(held);
            }
        }

        window.set_w_cursor(cursor_save);
        saved_win.restore();
        saved_buf.restore();
    }

    /// Search backwards, one line at a time, for a `:syntax sync match`.
    fn sync_by_match(&mut self, start_lnum: LineNr, last_valid: Option<EntryId>) {
        let maxlines = self.block().read().b_syn_sync_maxlines;
        let break_lnum = if maxlines != 0 && start_lnum > LineNr::new(maxlines) {
            start_lnum - maxlines
        } else {
            LineNr::ZERO
        };

        let mut end_lnum = start_lnum;
        let mut lnum = start_lnum;
        loop {
            lnum -= 1;
            if lnum <= break_lnum {
                break;
            }

            // This can take a long time: stop when CTRL-C is pressed.
            line_breakcheck();
            if GOT_INT.get() {
                self.invalidate_current_state();
                self.lnum = start_lnum;
                break;
            }
            // Have we run into a saved state stack that is still valid?
            if let Some(id) = last_valid
                && lnum == self.block().read().b_sst.entry(id).lnum
            {
                self.load_current_state(id);
                break;
            }
            // Does the previous line have the line-continuation pattern?
            if lnum > LineNr::ONE && self.match_linecont(lnum - 1) {
                continue;
            }

            // Start with nothing on the state stack.
            self.validate_current_state();
            let found = self.scan_for_sync_point(lnum, end_lnum, start_lnum);

            let Some(found) = found else {
                end_lnum = lnum;
                self.invalidate_current_state();
                continue;
            };

            // Put the item the sync point named on the state stack. With no
            // item named, leave the stack empty.
            self.clear_current_state();
            if found.match_idx >= 0 {
                self.push_current_state(found.match_idx);
                self.update_si_attr(self.state_len() - 1);
            }
            if found.flags.has(SynFlags::SYNC_HERE) {
                // "grouphere": continue from the sync point match to the end of
                // that line, and start parsing at the next one.
                self.lnum = found.m_endpos.lnum;
                self.col = found.m_endpos.col;
                if self.state_len() > 0 {
                    let top = self.top();
                    let cur_si = self.item_mut(top);
                    cur_si.si_h_startpos.lnum = found.lnum;
                    cur_si.si_h_startpos.col = ColNr::new(found.col);
                    self.update_si_end(top, self.col.get(), true);
                    self.check_keepend();
                }
                self.finish_line(false);
                self.lnum += 1;
            } else {
                // "groupthere": parsing starts at the line we synced for, with
                // the item already in effect.
                self.lnum = start_lnum;
            }
            break;
        }

        // Ran into the start of the file, or exceeded the maximum number of
        // lines. (Every `break` above leaves `lnum` above `break_lnum`, so this
        // only fires on the loop's own exhaustion.)
        if lnum <= break_lnum {
            self.invalidate_current_state();
            self.lnum = break_lnum + 1;
        }
    }

    /// Parse lines `from`..`end_lnum` looking for a sync point, answering the last
    /// one found in them.
    ///
    /// The scan does not stop at the first sync point: it keeps looking further on
    /// in the line, so the one that wins is the closest to `end_lnum`.
    fn scan_for_sync_point(
        &mut self,
        from: LineNr,
        end_lnum: LineNr,
        start_lnum: LineNr,
    ) -> Option<SyncPoint> {
        let mut found: Option<SyncPoint> = None;
        self.lnum = from;
        while self.lnum < end_lnum {
            self.start_line();
            loop {
                let had_sync_point = self.finish_line(true);
                if !had_sync_point || self.state_len() == 0 {
                    break;
                }
                let cur_si = self.item(self.top());
                if cur_si.si_m_endpos.lnum > start_lnum {
                    // Ignore a match that reaches past where we started.
                    self.lnum = end_lnum;
                    break;
                }
                let (flags, match_idx) = if cur_si.si_idx < 0 {
                    (SynFlags::NONE, KEYWORD_IDX) // cannot happen?
                } else {
                    let block = self.block();
                    let held = block.read();
                    let spp = held.pattern(cur_si.si_idx);
                    let out = (spp.sp_flags, spp.sp_sync_idx);
                    drop(held);
                    out
                };
                let m_endpos = cur_si.si_m_endpos;
                found = Some(SyncPoint {
                    flags,
                    match_idx,
                    lnum: self.lnum,
                    col: self.col.get(),
                    m_endpos,
                });

                // Continue after the match, being aware of a zero-length one.
                if m_endpos.lnum > self.lnum {
                    self.lnum = m_endpos.lnum;
                    self.col = m_endpos.col;
                    if self.lnum >= end_lnum {
                        break;
                    }
                } else if m_endpos.col > self.col {
                    self.col = m_endpos.col;
                } else {
                    self.col += 1;
                }

                // syn_current_attr() skipped the check for an item that ends
                // here; do it now. Be careful not to go past the NUL.
                let prev_col = self.col;
                if !self.line_ends_at(self.col).0 {
                    self.col += 1;
                }
                self.check_state_ends();
                self.col = prev_col;
            }
            self.lnum += 1;
        }
        // A sync point whose item has no flags names nothing to sync on, which
        // upstream spells as `if (found_flags)` -- the zero case falls through
        // to the next line back.
        found.filter(|f| f.flags != SynFlags::NONE)
    }

    /// Match with the keyword characters `:syntax iskeyword` set, until
    /// [`SynState::restore_chartab`] is given what this answers.
    ///
    /// Nothing changes when the syntax has no `iskeyword` of its own. The
    /// buffer's 'iskeyword' is never touched: a match reads the syntax one
    /// through [`SynState::word_set`] and the regexp's host.
    pub(crate) fn install_syntax_chartab(&mut self) -> Option<WordSet> {
        let saved = self.words;
        let held = self.block().read();
        if !held.b_syn_isk.is_unset() {
            let installed = WordSet(held.b_syn_chartab);
            drop(held);
            self.words = Some(installed);
        }
        saved
    }

    /// Put back what [`SynState::install_syntax_chartab`] saved.
    pub(crate) fn restore_chartab(&mut self, saved: Option<WordSet>) {
        self.words = saved;
    }

    /// The keyword characters in force: see [`SynState::words`].
    #[inline]
    pub(crate) fn word_set(&self) -> WordSet {
        self.words
            .unwrap_or_else(|| WordSet(self.buffer.b_chartab()))
    }

    /// Does line `lnum` match the `:syntax sync linecont` pattern, i.e. does the
    /// line after it continue it?
    pub(crate) fn match_linecont(&mut self, lnum: LineNr) -> bool {
        if self.block().read().b_syn_linecont_prog.is_none() {
            return false;
        }
        let saved = self.install_syntax_chartab();

        let mut regmatch = RegMMatch {
            regprog: self.block().read().b_syn_linecont_prog.take(),
            startpos: [LPos {
                lnum: LineNr::ZERO,
                col: ColNr::ZERO,
            }; 10],
            endpos: [LPos {
                lnum: LineNr::ZERO,
                col: ColNr::ZERO,
            }; 10],
            rmm_matchcol: ColNr::ZERO,
            rmm_ic: self.block().read().b_syn_linecont_ic,
            rmm_maxcol: ColNr::ZERO,
        };
        let block = self.block();
        // A copy for the match, which reads the buffer (whose block this may
        // be), stored back after.
        let mut time = block.read().b_syn_linecont_time.get();
        let io = ExtMatchIo {
            input: None,
            output: None,
        };
        let r = self.syn_regexec(&mut regmatch, lnum, ColNr::ZERO, &mut time, io);
        let held = block.read();
        held.b_syn_linecont_prog.put(regmatch.regprog.take());
        held.b_syn_linecont_time.set(time);
        drop(held);

        self.restore_chartab(saved);
        r
    }
}

/// Which counted `:syntax sync` setting a keyword names, and where its digits
/// begin inside the upper-cased copy of it.
///
/// Upstream parses the number out of that copy rather than out of the command
/// line, at a fixed offset per keyword — hence the offsets here, which are the
/// keyword's length plus one for the `=`.
#[derive(Debug)]
struct SyncCount {
    digits_at: usize,
    field: SyncField,
}

/// The three counters `:syntax sync` keeps.
#[derive(Copy, Clone, Debug)]
enum SyncField {
    MinLines,
    MaxLines,
    LineBreaks,
}

/// The counted settings, matched on their **prefix**: a longer keyword with
/// the same start fails on the `=` test rather than on the name.
const SYNC_COUNTS: [(&CStr, SyncCount); 4] = [
    (
        c"LINES",
        SyncCount {
            digits_at: 6,
            field: SyncField::MinLines,
        },
    ),
    (
        c"MINLINES",
        SyncCount {
            digits_at: 9,
            field: SyncField::MinLines,
        },
    ),
    (
        c"MAXLINES",
        SyncCount {
            digits_at: 9,
            field: SyncField::MaxLines,
        },
    ),
    (
        c"LINEBREAKS",
        SyncCount {
            digits_at: 11,
            field: SyncField::LineBreaks,
        },
    ),
];

/// `:syntax sync {settings}`, `:syntax sync match|region|clear ..`, and with no
/// argument the sync listing.
pub(crate) fn syn_cmd_sync(args: &mut ExArg, _syncing: c_int) {
    let mut arg_start = args.line.arg;
    if ends_excmd(args.line.byte_at(arg_start)) {
        syn_cmd_list(args, 1);
        return;
    }

    // The setting word, upper-cased and NUL-terminated: `sync_count_key`
    // reads the digits of `minlines=10` straight out of it.
    let mut key: Vec<u8> = Vec::new();
    let mut illegal = false;
    let mut finished = false;

    while !ends_excmd(args.line.byte_at(arg_start)) {
        let mut arg_end = args.line.skip_to_white(arg_start);
        let mut next_arg = args.line.skip_white(arg_end);
        key.clear();
        key.extend_from_slice(args.line.slice_at(arg_start, arg_end - arg_start));
        key.make_ascii_uppercase();
        key.push(0);
        let word = &key[..key.len() - 1];

        if word == b"CCOMMENT" {
            if !args.skip {
                cur_syn_block().edit().b_syn_sync_flags |= SF_CCOMMENT;
            }
            if !ends_excmd(args.line.byte_at(next_arg)) {
                arg_end = args.line.skip_to_white(next_arg);
                if !args.skip {
                    let name = args.line.slice_at(next_arg, arg_end - next_arg);
                    cur_syn_block().edit().b_syn_sync_id = id16(syn_check_group(name));
                }
                next_arg = args.line.skip_white(arg_end);
            } else if !args.skip {
                cur_syn_block().edit().b_syn_sync_id = id16(syn_name2id(c"Comment"));
            }
        } else if let Some(count) = sync_count_key(word) {
            if word.get(count.digits_at - 1) != Some(&b'=')
                || !word.get(count.digits_at).is_some_and(u8::is_ascii_digit)
            {
                illegal = true;
                break;
            }
            let (n, _) = getdigits_int_at(&key, count.digits_at, false, 0);
            if !args.skip {
                let block = cur_syn_block();
                match count.field {
                    SyncField::MinLines => block.edit().b_syn_sync_minlines = n,
                    SyncField::MaxLines => block.edit().b_syn_sync_maxlines = n,
                    SyncField::LineBreaks => block.edit().b_syn_sync_linebreaks = n,
                }
            }
        } else if word == b"FROMSTART" {
            if !args.skip {
                cur_syn_block().edit().b_syn_sync_minlines = MAXLNUM.get();
                cur_syn_block().edit().b_syn_sync_maxlines = 0;
            }
        } else if word == b"LINECONT" {
            match sync_linecont(args, next_arg) {
                Ok(after) => next_arg = after,
                // Nothing said: E404 below, against the whole argument.
                Err(SyntaxError::Unexplained) => {
                    illegal = true;
                    break;
                }
                Err(why) => {
                    why.report();
                    finished = true;
                    break;
                }
            }
        } else {
            // Everything else is a subcommand of its own, run in syncing
            // mode; it consumes the rest of the line either way.
            args.line.arg = next_arg;
            if word == b"MATCH" {
                syn_cmd_match(args, 1);
            } else if word == b"REGION" {
                syn_cmd_region(args, 1);
            } else if word == b"CLEAR" {
                syn_cmd_clear(args, 1);
            } else {
                illegal = true;
            }
            finished = true;
            break;
        }
        arg_start = next_arg;
    }

    if illegal {
        let arg_start = msg_bytes(args.line.rest_of(arg_start));
        semsg!("E404: Illegal arguments: {arg_start}");
    } else if !finished {
        args.line.next = args.line.check_next(arg_start);
        redraw_curbuf_later(UPD_SOME_VALID);
        syn_stack_free_all(cur_syn_block()); // Need to recompute all syntax.
    }
}

/// Which counted setting `key` names.
fn sync_count_key(key: &[u8]) -> Option<&'static SyncCount> {
    SYNC_COUNTS
        .iter()
        .find(|(name, _)| key.starts_with(name.to_bytes()))
        .map(|(_, count)| count)
}

/// `:syntax sync linecont /{pattern}/` — the pattern whose match on a line
/// means the next one continues it.
///
/// Answers where the pattern ends. A missing pattern or delimiter is
/// [`SyntaxError::Unexplained`]: the caller reports E404 against the whole
/// argument.
fn sync_linecont(args: &ExArg, next_arg: usize) -> Result<usize, SyntaxError> {
    let delim = args.line.byte_at(next_arg);
    if delim == 0 {
        return Err(SyntaxError::Unexplained); // missing pattern
    }
    if cur_syn_block().read().b_syn_linecont_pat.is_some() {
        return Err(SyntaxError::LineContTwice);
    }
    let arg_end = next_arg + 1 + skip_regexp_at(args.line.tail(next_arg + 1), char_delim(delim), 1);
    if args.line.byte_at(arg_end) != delim {
        return Err(SyntaxError::Unexplained); // end delimiter not found
    }

    if !args.skip {
        let block = cur_syn_block();
        // Store the pattern and its compiled program. 'cpoptions' is
        // emptied first, to avoid the 'l' flag.
        let pat = name_in(args.line.slice_at(next_arg + 1, arg_end - next_arg - 1));
        let value = block.read().b_syn_ic;
        block.edit().b_syn_linecont_ic = value;
        let _cpo = SavedCpo::empty();
        block
            .edit()
            .b_syn_linecont_prog
            .put(vim_regcomp(&pat, RE_MAGIC));
        syn_clear_time(block.edit().b_syn_linecont_time.get_mut());

        if block.read().b_syn_linecont_prog.is_none() {
            // The compiler has said why.
            return Err(SyntaxError::Reported(Failed));
        }
        block.edit().b_syn_linecont_pat = Some(pat);
    }
    Ok(args.line.skip_white(arg_end + 1))
}
