//! Running a pattern over the buffer.
//!
//! [`searchit`] is the one searcher underneath `/`, `?`, `n`, `N`, `*`,
//! `gd`, `:substitute`'s address form and the tag jumps: it walks lines
//! from a starting position in one direction, wrapping at the end of the
//! buffer when `'wrapscan'` is set. [`search_for_exact_line`] is the
//! unrelated plain-text line scanner insert-mode line completion uses.

#![forbid(unsafe_code)]

use super::*;
use crate::cstr;
use crate::mbyte::{strcmp_ic_in, strnicmp_in};
use crate::narrow::len_as_int;
use crate::option::cpo_has;
use crate::option::defs::{CpoFlag, ShmFlag};
use crate::pos::MAXCOL;
use crate::regexp::{LineMatcher, RE_SEARCH, walk_lines};
use crate::search::SearchFlags;
use crate::winlayer::{Buf, Win};
use core::ffi::CStr;
use core::ffi::c_int;

// The `SEARCH_*` option flags, retyped for this module: c2rust left the
// family as `c_uint` and `options` is a `c_int`.

/// One `vim_regexec_multi` result: where the match starts, where it ends
/// (both relative to the line the search was run from) and the number of
/// the first sub-pattern that took part.
#[derive(Clone, Copy, Debug)]
struct Found {
    start: LPos,
    end: LPos,
    submatch: u8,
}

/// Where the search started from, and how close to it a match may sit.
#[derive(Clone, Copy, Debug)]
struct StartPos {
    pos: Pos,
    /// Zero when a match at the start position itself counts; otherwise
    /// the length of the character there, so that a match has to be at
    /// least one character away.
    extra_col: c_int,
}

/// Everything a [`searchit`] line walk needs that does not change while it
/// runs.
#[derive(Debug)]
struct Searcher<'a, 'm> {
    buf: Buf,
    /// The compiled pattern, set up once to be run line after line.
    matcher: &'a mut LineMatcher<'m>,
    /// Timeout limit, if there is one.
    tm: Option<&'a ProfTime>,
    /// Set when the limit was passed.
    timed_out: bool,
    options: SearchFlags,
    /// `'cpo'` contains `c`: a repeated search continues from the end of
    /// the previous match rather than one character past its start.
    from_match_end: bool,
    /// `CALLED_EMSG` on entry — anything above it means an error was
    /// reported and the search must stop.
    called_emsg_before: c_int,
}

impl Searcher<'_, '_> {
    /// Whether one of the `SEARCH_*` option bits is set.
    #[inline(always)]
    fn opt(&self, flag: SearchFlags) -> bool {
        self.options.has(flag)
    }

    /// Run the pattern against line `lnum` from column `col`.
    #[inline(always)]
    fn exec(&mut self, lnum: LineNr, col: ColNr) -> LineNr {
        self.matcher.exec(lnum, col, &mut self.timed_out)
    }

    /// The match `exec` just reported.
    #[inline(always)]
    fn found(&mut self) -> Found {
        Found {
            start: self.matcher.start(0),
            end: self.matcher.end(0),
            submatch: first_submatch(self.matcher),
        }
    }

    /// The buffer's line cache.
    ///
    /// Read afresh at every use rather than held: `exec` hands the line to
    /// the matcher, which reads other lines of this same buffer for
    /// a multi-line pattern, so a slice taken before it is stale after it.
    /// That is the pointer upstream re-fetched by hand ("a multi-line search
    /// may have invalidated the pointer"), with the re-fetch made
    /// unnecessary instead of remembered.
    #[inline(always)]
    fn lines(&self) -> Lines {
        self.buf.lines()
    }

    /// The byte at column `col` of line `lnum`.
    ///
    /// NUL at the end of the line, and for a line past the end of the
    /// buffer -- which `\n\zs` can name, and which upstream answered with a
    /// static empty string.
    #[inline(always)]
    fn byte_at(&self, lnum: LineNr, col: ColNr) -> u8 {
        if lnum > self.buf.line_count() {
            return b'\0';
        }
        cstr::byte_at(&self.lines().line(lnum), usize::try_from(col).unwrap_or(0))
    }

    /// Whether an error was reported or the timeout was passed — either
    /// way the search stops where it is.
    #[inline(always)]
    fn aborted(&self) -> bool {
        CALLED_EMSG.get() > self.called_emsg_before || self.timed_out
    }

    /// Whether the timeout has been passed.
    #[inline(always)]
    fn out_of_time(&self) -> bool {
        self.tm.is_some_and(|tm| profile_passed_limit(*tm))
    }

    /// Advance `col` over the character at it, if there is one.
    #[inline(always)]
    fn step_over(&self, lnum: LineNr, col: ColNr) -> ColNr {
        if lnum > self.buf.line_count() {
            return col;
        }
        let at = usize::try_from(col).unwrap_or(0);
        let mut lines = self.lines();
        let line = lines.line(lnum);
        if at < line.len() {
            col + ColNr::try_from(cluster_len(&line[at..]))
                .unwrap_or(ColNr::ZERO)
                .get()
        } else {
            col
        }
    }

    /// Forward search in the line the search started in: the match has to
    /// lie after the start position. When it does not, look again — from
    /// the end of the match with `'cpo'`'s `c` (vi compatible), otherwise
    /// from one character on — until a match is past the start or the line
    /// runs out.
    ///
    /// Answers false when this line holds nothing usable.
    ///
    /// The loop only runs while the match starts in `lnum` itself, which is
    /// why every read below names that one line.
    fn skip_to_start_pos(
        &mut self,
        lnum: LineNr,
        found: &mut Found,
        nmatched: &mut LineNr,
        start: StartPos,
        first_match: bool,
    ) -> bool {
        while found.start.lnum == LineNr::ZERO
            && if self.opt(SearchFlags::END) && first_match {
                // A match landing on the NUL puts the cursor one back
                // afterwards; compare against that, or `/$` sticks at
                // the end of the line.
                *nmatched == LineNr::ONE && found.end.col - 1 < start.pos.col + start.extra_col
            } else {
                let on_nul = c_int::from(self.byte_at(lnum, found.start.col) == 0);
                found.start.col - on_nul < start.pos.col + start.extra_col
            }
        {
            let matchcol = if self.from_match_end {
                if *nmatched > LineNr::ONE {
                    // The end is in the next line, so there is no
                    // match in this one.
                    return false;
                }
                // For an empty match, advance one character.
                if found.end.col == found.start.col {
                    self.step_over(lnum, found.end.col)
                } else {
                    found.end.col
                }
            } else {
                // `rmm_matchcol` is the actual start of the match,
                // ignoring `\zs`.
                self.step_over(lnum, self.matcher.matchcol())
            };
            if matchcol == ColNr::ZERO && self.opt(SearchFlags::START) {
                return true;
            }
            if self.byte_at(lnum, matchcol) == b'\0' {
                return false;
            }
            *nmatched = self.exec(lnum, matchcol);
            if *nmatched == LineNr::ZERO {
                return false;
            }
            *found = self.found();
            // The loop only works while the match starts in this line:
            // above that, `line` would not be a buffer line.
            if found.start.lnum != LineNr::ZERO {
                return true;
            }
        }
        true
    }

    /// Backward search: take the last match in the line, or — in the line
    /// the search started in — the last one before the start position.
    ///
    /// Answers false when every match in the line is after the cursor.
    fn last_match_before(
        &mut self,
        lnum: LineNr,
        found: &mut Found,
        nmatched: &mut LineNr,
        start: StartPos,
        wrapped: bool,
    ) -> bool {
        let mut match_ok = false;
        // Remember a position before the start position; it is the
        // answer if it turns out to be the last match in the line.
        // After wrapping around, any position is acceptable.
        while wrapped || self.before_start_pos(lnum, start) {
            match_ok = true;
            *found = self.found();

            // A valid match; now see whether another one follows it.
            // Every read below is of the line the match starts in.
            let at = lnum + found.start.lnum.get();
            let matchcol = if self.from_match_end {
                if *nmatched > LineNr::ONE {
                    break;
                }
                // For an empty match, advance one character.
                if found.end.col == found.start.col {
                    self.step_over(at, found.end.col)
                } else {
                    found.end.col
                }
            } else {
                // Stop when the match is in a following line.
                if found.start.lnum > LineNr::ZERO {
                    break;
                }
                self.step_over(at, found.start.col)
            };
            if self.byte_at(at, matchcol) == b'\0' || {
                *nmatched = self.exec(at, matchcol);
                *nmatched == LineNr::ZERO
            } {
                // A search that timed out did find a match, but it may
                // be the wrong one — that is not good enough.
                if self.out_of_time() {
                    match_ok = false;
                }
                break;
            }
        }
        match_ok
    }

    /// Whether the match `exec` last reported begins (or, with
    /// `SearchFlags::END`, ends) before the start position.
    #[inline(always)]
    fn before_start_pos(&self, lnum: LineNr, start: StartPos) -> bool {
        if self.opt(SearchFlags::END) {
            let end = self.matcher.end(0);
            lnum + end.lnum.get() < start.pos.lnum
                || (lnum + end.lnum.get() == start.pos.lnum
                    && end.col - 1 < start.pos.col + start.extra_col)
        } else {
            let begin = self.matcher.start(0);
            lnum + begin.lnum.get() < start.pos.lnum
                || (lnum + begin.lnum.get() == start.pos.lnum
                    && begin.col < start.pos.col + start.extra_col)
        }
    }

    /// The search proper: from `pos`, the `count`th match in direction
    /// `dir`, wrapping round the buffer with `'wrapscan'`. Answers whether
    /// one was found, its first sub-pattern, and the line the walk stopped
    /// on.
    fn walk(
        &mut self,
        pos: &mut Pos,
        mut end_pos: Option<&mut Pos>,
        dir: Direction,
        mut count: c_int,
        stop_lnum: LineNr,
        mut extra_arg: Option<&mut SearchItArg>,
    ) -> (c_int, u8, LineNr) {
        let mut found;
        let mut submatch = 0;
        let mut first_match = true;
        let mut break_loop = false;
        // The line the walk stopped on; the "hit TOP" message reads it
        // after every loop has been left.
        let mut lnum: LineNr;

        loop {
            // Remember the start position, for detecting "no match".
            let start = self.start_pos(*pos, dir);

            found = 0;
            let mut at_first_line = true;
            if pos.lnum == LineNr::ZERO {
                // Correct lnum for when starting in line 0.
                pos.lnum = LineNr::ONE;
                pos.col = ColNr::ZERO;
                at_first_line = false;
            }

            // Start in the current line, unless searching backwards from
            // column 0 without accepting a match there — skipping back a
            // line is then free.
            if dir == BACKWARD && start.pos.col == ColNr::ZERO && !self.opt(SearchFlags::START) {
                lnum = pos.lnum - 1;
                at_first_line = false;
            } else {
                lnum = pos.lnum;
            }

            // Loop twice if 'wrapscan' is set.
            for wrapped in [false, true] {
                'lines: while lnum > LineNr::ZERO && lnum <= self.buf.line_count() {
                    // Stop after checking "stop_lnum", if it is set.
                    if stop_lnum != LineNr::ZERO
                        && if dir == FORWARD {
                            lnum > stop_lnum
                        } else {
                            lnum < stop_lnum
                        }
                    {
                        break 'lines;
                    }
                    // Stop after passing the time limit.
                    if self.out_of_time() {
                        break 'lines;
                    }

                    // Look for a match somewhere in line "lnum".
                    let col = if at_first_line && self.opt(SearchFlags::COL) {
                        pos.col
                    } else {
                        ColNr::ZERO
                    };
                    let mut nmatched = self.exec(lnum, col);
                    // Abort searching on an error (e.g., out of stack).
                    if self.aborted() {
                        break 'lines;
                    }

                    if nmatched == LineNr::ZERO {
                        fast_breakcheck(); // stop if ctrl-C typed
                        if GOT_INT.get() {
                            break 'lines;
                        }
                        // Cancel the search if a character was typed,
                        // for 'incsearch'. Checking too often would
                        // slow searching down too much.
                        if self.opt(SearchFlags::PEEK)
                            && ((lnum - pos.lnum) & 0x3f) == 0
                            && char_avail()
                        {
                            break_loop = true;
                            break 'lines;
                        }
                        if wrapped && lnum == start.pos.lnum {
                            // Second time round: stop where we started.
                            break 'lines;
                        }
                    } else {
                        // The match may be in another line, with `\zs`.
                        let mut m = self.found();

                        // Backward, there may only be a match after the
                        // cursor.
                        let usable = if dir == FORWARD {
                            !at_first_line
                                || self.skip_to_start_pos(
                                    lnum,
                                    &mut m,
                                    &mut nmatched,
                                    start,
                                    first_match,
                                )
                        } else {
                            self.last_match_before(lnum, &mut m, &mut nmatched, start, wrapped)
                        };
                        if usable {
                            self.record(lnum, m, pos, end_pos.as_deref_mut());
                            found = 1;
                            first_match = false;
                            submatch = m.submatch;

                            // Variables used for 'incsearch' highlighting.
                            SEARCH_MATCH_LINES.set(m.end.lnum - m.start.lnum);
                            SEARCH_MATCH_ENDCOL.set(m.end.col);
                            break 'lines;
                        }
                    }
                    lnum += dir;
                    at_first_line = false;
                }
                at_first_line = false;

                // Stop when 'wrapscan' is off, "stop_lnum" was given,
                // after an interrupt, after a match, and after looping
                // twice.
                if !p_ws()
                    || stop_lnum != LineNr::ZERO
                    || GOT_INT.get()
                    || self.aborted()
                    || break_loop
                    || found != 0
                    || wrapped
                {
                    break;
                }

                lnum = self.wrap_around(dir, extra_arg.as_deref_mut());
            }

            if GOT_INT.get() || self.aborted() || break_loop {
                break;
            }
            // Stop after "count" matches, or as soon as one is missed.
            count -= 1;
            if count <= 0 || found == 0 {
                break;
            }
        }
        (found, submatch, lnum)
    }

    /// Where one round of the walk starts from, and how close to it a match
    /// may sit: when a match at the start position is not acceptable,
    /// `extra_col` is the length of the character there. Not at MAXCOL
    /// though, where MAXCOL + 1 is zero.
    fn start_pos(&self, pos: Pos, dir: Direction) -> StartPos {
        let start_char_len = if pos.col == ColNr::MAX {
            0
        } else if pos.lnum >= LineNr::ONE
            && pos.lnum <= self.buf.line_count()
            && pos.col < ColNr::new(MAXCOL - 2)
        {
            // Watch out for "col" being MAXCOL - 2, used in a closed fold.
            let (lnum, col) = (pos.lnum, usize::try_from(pos.col).unwrap_or(0));
            let mut lines = self.buf.lines();
            let line = lines.line(lnum);
            if line.len() <= col {
                1
            } else {
                len_as_int(cluster_len(&line[col..]))
            }
        } else {
            1
        };
        let accept_at_start = self.opt(SearchFlags::START);
        StartPos {
            pos,
            extra_col: if dir == FORWARD {
                if accept_at_start { 0 } else { start_char_len }
            } else if accept_at_start {
                start_char_len
            } else {
                0
            },
        }
    }

    /// Continue at the other end of the buffer: answers the line to go on
    /// from. Says so unless 'shortmess' asks not to, or the search stat is
    /// going to be shown anyway (so SEARCH_COUNT must be absent); the
    /// message is remembered in keep_msg for a redraw.
    fn wrap_around(&self, dir: Direction, extra_arg: Option<&mut SearchItArg>) -> LineNr {
        let lnum = if dir == BACKWARD {
            self.buf.line_count()
        } else {
            LineNr::ONE
        };
        if !shortmess(ShmFlag::SEARCH)
            && shortmess(ShmFlag::SEARCHCOUNT)
            && self.opt(SearchFlags::MSG)
        {
            let msg = if dir == BACKWARD {
                TOP_BOT_MSG
            } else {
                BOT_TOP_MSG
            };
            give_warning(gettext(msg), true, false);
        }
        if let Some(extra) = extra_arg {
            extra.sa_wrapped = true;
        }
        lnum
    }

    /// Write a match out. With `SearchFlags::END` the position is the last
    /// character of the match and `end_pos` gets its start; otherwise the
    /// other way round. An empty match has no last character, so it is
    /// reported as its start either way.
    fn record(&self, lnum: LineNr, found: Found, pos: &mut Pos, end_pos: Option<&mut Pos>) {
        let empty = found.start.lnum == found.end.lnum && found.start.col == found.end.col;
        let (at, other) = if self.opt(SearchFlags::END) && !self.opt(SearchFlags::NOOF) && !empty {
            pos.lnum = lnum + found.end.lnum.get();
            pos.col = found.end.col;
            if found.end.col == ColNr::ZERO {
                // A match in the first column ends on the NUL of the
                // line before.
                if pos.lnum > LineNr::ONE {
                    pos.lnum -= 1;
                    pos.col = self.lines().line_len(pos.lnum);
                }
            } else {
                pos.col -= 1;
                if pos.lnum <= self.buf.line_count() {
                    // Step back off a trail byte onto the character's own
                    // first byte.
                    let col = usize::try_from(pos.col).unwrap_or(0);
                    let back = head_off(&self.lines().line(pos.lnum), col);
                    pos.col -= len_as_int(back);
                }
            }
            (pos, found.start)
        } else {
            pos.lnum = lnum + found.start.lnum.get();
            pos.col = found.start.col;
            (pos, found.end)
        };
        at.coladd = 0;
        if let Some(end_pos) = end_pos {
            end_pos.lnum = lnum + other.lnum.get();
            end_pos.col = other.col;
            end_pos.coladd = 0;
        }
    }
}

/// [`searchit`] once in the current window for the last pattern `pat_use`
/// names, from `pos`, answering the match in `pos`.
pub(crate) fn search_last_pattern(
    pos: &mut Pos,
    dir: Direction,
    options: SearchFlags,
    pat_use: c_int,
) -> Result<u8, SearchError> {
    let (win, buf) = (Some(Win::current()), Buf::current());
    searchit(
        win,
        buf,
        pos,
        None,
        dir,
        b"",
        1,
        options,
        pat_use,
        p_magic(),
        None,
    )
}

/// Search for the `count`th occurrence of `pat` in direction `dir`,
/// starting at `pos` and answering the position found in `pos`.
///
/// - `options & SearchFlags::MSG == 0`: no messages at all; `== SearchFlags::MSG`:
///   every message, including "not found".
/// - `options & SearchFlags::HIS`: put the pattern in the search history.
/// - `options & SearchFlags::END`: answer the end of the match.
/// - `options & SearchFlags::START`: accept a match at `pos` itself.
/// - `options & SearchFlags::KEEP`: do not remember the pattern.
/// - `options & SearchFlags::PEEK`: give up when a character is typed.
/// - `options & SearchFlags::COL`: start at `pos->col` rather than at zero.
///
/// `win` is the window to search in, `None` for a buffer without one;
/// `end_pos` gets the end of the match; `pat_use` is which remembered
/// pattern an empty `pat` means; `extra_arg` adds a line to stop after and
/// a deadline, and reports a timeout and a wrap.
///
/// Answers the index of the first matching sub-pattern plus one (one if
/// there was none), or why nothing was found -- having said what
/// `options` asked for.
#[allow(clippy::too_many_arguments)]
pub(crate) fn searchit(
    win: Option<Win>,
    buffer: Buf,
    pos: &mut Pos,
    end_pos: Option<&mut Pos>,
    dir: Direction,
    pat: &[u8],
    count: c_int,
    options: SearchFlags,
    pat_use: c_int,
    magic: bool,
    extra_arg: Option<&mut SearchItArg>,
) -> Result<u8, SearchError> {
    let found = search_buffer(
        win, buffer, pos, end_pos, dir, pat, count, options, pat_use, magic, extra_arg,
    );
    if let Err(err) = found {
        err.report(options);
    }
    found
}

/// [`searchit`]'s search, saying nothing.
#[allow(clippy::too_many_arguments)]
fn search_buffer(
    win: Option<Win>,
    buffer: Buf,
    pos: &mut Pos,
    end_pos: Option<&mut Pos>,
    dir: Direction,
    pat: &[u8],
    count: c_int,
    options: SearchFlags,
    pat_use: c_int,
    magic: bool,
    extra_arg: Option<&mut SearchItArg>,
) -> Result<u8, SearchError> {
    let mut regmatch = RegMMatch::default();
    let keep = options.masked(SearchFlags::HIS | SearchFlags::KEEP);
    search_regcomp(pat, RE_SEARCH, pat_use, keep, magic, &mut regmatch)
        .map_err(SearchError::Pattern)?;
    search_compiled(
        &mut regmatch,
        win,
        buffer,
        pos,
        end_pos,
        dir,
        count,
        options,
        extra_arg,
    )
}

/// [`searchit`] with a pattern the caller compiled with
/// [`search_regcomp`], for a run of searches of one pattern: each
/// `searchit` compiles its pattern afresh, which in a count of every match
/// in the buffer costs more than the matching. Says what `options` asks
/// for, as `searchit` does.
#[allow(clippy::too_many_arguments)]
pub(crate) fn searchit_compiled(
    regmatch: &mut RegMMatch,
    win: Option<Win>,
    buffer: Buf,
    pos: &mut Pos,
    end_pos: Option<&mut Pos>,
    dir: Direction,
    options: SearchFlags,
    extra_arg: Option<&mut SearchItArg>,
) -> Result<u8, SearchError> {
    let found = search_compiled(
        regmatch, win, buffer, pos, end_pos, dir, 1, options, extra_arg,
    );
    if let Err(err) = found {
        err.report(options);
    }
    found
}

/// [`search_buffer`] once the pattern is compiled into `regmatch`.
#[allow(clippy::too_many_arguments)]
fn search_compiled(
    regmatch: &mut RegMMatch,
    win: Option<Win>,
    buffer: Buf,
    pos: &mut Pos,
    end_pos: Option<&mut Pos>,
    dir: Direction,
    count: c_int,
    options: SearchFlags,
    mut extra_arg: Option<&mut SearchItArg>,
) -> Result<u8, SearchError> {
    // Stop after this line number, when it is not zero.
    let mut stop_lnum: LineNr = LineNr::ZERO;
    let (mut tm, mut timed_out) = (None, false);
    if let Some(extra) = &extra_arg {
        stop_lnum = extra.sa_stop_lnum;
        tm = extra.sa_tm;
        timed_out = extra.sa_timed_out;
    }

    // The pattern is set up once for the whole walk, not once per line.
    let walked = walk_lines(regmatch, win, &buffer, tm, |matcher| {
        let mut s = Searcher {
            buf: buffer,
            matcher,
            tm,
            timed_out,
            options,
            from_match_end: cpo_has(CpoFlag::SEARCH),
            called_emsg_before: CALLED_EMSG.get(),
        };

        let (found, submatch, lnum) = s.walk(
            pos,
            end_pos,
            dir,
            count,
            stop_lnum,
            extra_arg.as_deref_mut(),
        );
        (found, submatch, lnum, s.timed_out)
    });
    // `search_regcomp` left a program, so the walk ran.
    let (found, submatch, lnum, timed_out) = walked.unwrap_or((0, 0, pos.lnum, timed_out));

    if timed_out && let Some(extra) = extra_arg {
        extra.sa_timed_out = true;
    }

    if found == 0 {
        return Err(if GOT_INT.get() {
            SearchError::Interrupted
        } else if p_ws() {
            SearchError::NotFound(Edge::Wrapped)
        } else if lnum == LineNr::ZERO {
            SearchError::NotFound(Edge::Top)
        } else {
            SearchError::NotFound(Edge::Bottom)
        });
    }

    // A pattern like "\n\zs" may go past the last line.
    if pos.lnum > buffer.line_count() {
        pos.lnum = buffer.line_count();
        pos.col = buffer.lines().line_len(pos.lnum);
        if pos.col > ColNr::ZERO {
            pos.col -= 1;
        }
    }

    Ok(submatch + 1)
}

/// [`searchit`] once, for `pat` in `buffer` from `pos`, with no window and
/// no extra arguments. Answers whether it found one, with the match at `pos`
/// and its end at `end_pos`.
pub(crate) fn searchit_buf(
    buffer: Buf,
    pos: &mut Pos,
    end_pos: &mut Pos,
    dir: Direction,
    pat: &CStr,
    options: SearchFlags,
    pat_use: c_int,
) -> bool {
    let pat = pat.to_bytes();
    searchit(
        None,
        buffer,
        pos,
        Some(end_pos),
        dir,
        pat,
        1,
        options,
        pat_use,
        p_magic(),
        None,
    )
    .is_ok()
}

/// [`searchit`] once in the current window, for the search builtins: for
/// `pat` from `pos`, which answers the match, giving up past line
/// `stop_lnum` (when it is not zero) or at the deadline `deadline`.
///
/// Answers [`searchit`]'s: the first matching sub-pattern plus one.
pub(crate) fn search_in_current(
    pos: &mut Pos,
    dir: Direction,
    pat: &[u8],
    options: SearchFlags,
    magic: bool,
    stop_lnum: LineNr,
    deadline: &ProfTime,
) -> Result<u8, SearchError> {
    let mut extra = SearchItArg {
        sa_stop_lnum: stop_lnum,
        sa_tm: Some(deadline),
        ..SearchItArg::default()
    };
    let (win, buf) = (Some(Win::current()), Buf::current());
    searchit(
        win,
        buf,
        pos,
        None,
        dir,
        pat,
        1,
        options,
        RE_SEARCH,
        magic,
        Some(&mut extra),
    )
}

/// The number of the first sub-pattern that matched, or zero if none of
/// them did.
///
/// A `while`, not `(1..10).find(..)`: it runs after every match the walk
/// tries, and in a debug build -- the one the suites time -- the iterator
/// spelling is a dozen calls per group.
#[inline(always)]
fn first_submatch(matcher: &LineMatcher) -> u8 {
    let mut group = 1;
    while group < 10 {
        if matcher.start(usize::from(group)).lnum >= LineNr::ZERO {
            return group;
        }
        group += 1;
    }
    0
}

/// Search for a line starting with `pat`, ignoring leading white space,
/// from `pos` in direction `dir`; `pos` is left on the line found.
///
/// Blank lines match only while insert-mode completion is adding lines.
/// With `'ignorecase'` the pattern must be in lower case. The pattern stops
/// at a NUL.
///
/// Answers `Err` if no line was found; nothing is said.
pub(crate) fn search_for_exact_line(
    buffer: Buf,
    pos: &mut Pos,
    dir: Direction,
    pat: &[u8],
) -> Result<(), NoMatch> {
    let pat = cstr::until_nul(pat);
    let mut start: LineNr = LineNr::ZERO;
    let compl_len = ins_compl_len();
    if buffer.line_count() == LineNr::ZERO {
        return Err(NoMatch);
    }
    loop {
        pos.lnum += dir;
        if pos.lnum < LineNr::ONE {
            if !p_ws() {
                pos.lnum = LineNr::ONE;
                break;
            }
            pos.lnum = buffer.line_count();
            if !shortmess(ShmFlag::SEARCH) {
                give_warning(gettext(TOP_BOT_MSG), true, false);
            }
        } else if pos.lnum > buffer.line_count() {
            pos.lnum = LineNr::ONE;
            if !p_ws() {
                break;
            }
            if !shortmess(ShmFlag::SEARCH) {
                give_warning(gettext(BOT_TOP_MSG), true, false);
            }
        }
        if pos.lnum == start {
            break;
        }
        if start == LineNr::ZERO {
            start = pos.lnum;
        }

        let mut lines = buffer.lines();
        let line = lines.line(pos.lnum);
        let at = skip::white(&line);
        pos.col = ColNr::from_index(at);
        let text = cstr::until_nul(&line[at..]);

        if compl_status_adding() && !compl_status_sol() {
            // When adding lines the matching line may be empty; it is
            // not ignored, because it is the *next* line that is
            // wanted. -- Acevedo
            if strcmp_ic_in(p_ic(), text, pat) == 0 {
                return Ok(());
            }
        } else if at < line.len() {
            // Expanding lines or words; ignore empty lines.
            debug_assert!(compl_len >= 0);
            let n = usize::try_from(compl_len).unwrap_or(0);
            let (text, pat) = (&text[..n.min(text.len())], &pat[..n.min(pat.len())]);
            let same = if p_ic() {
                strnicmp_in(text, pat) == 0
            } else {
                text == pat
            };
            if same {
                return Ok(());
            }
        }
        drop(line);
    }
    Err(NoMatch)
}
