//! Finding the enclosing bracket, and the matching keyword.
//!
//! [`find_match_paren`](Scan::find_match_paren)/[`find_match_char`](Scan::find_match_char) search backwards for an unclosed
//! `(`/`[`, [`find_start_brace`](Scan::find_start_brace) for an unclosed `{` that is not inside a
//! comment or a paren, both bounded by 'cinoptions' `)N`
//! (`max_paren_lines`).  [`find_last_paren`](Scan::find_last_paren) puts the cursor on the rightmost
//! unmatched bracket of a line first, which is what makes the backwards
//! search start in the right place.  [`find_match`](Scan::find_match) is the other kind of
//! matching: the `if` an `else` belongs to, or the `do` a `while` closes.
//!
//! Every answer here is a `Pos` by value: the searches call `findmatch`
//! more than once and each one used to overwrite the last answer's storage.
//!
//! | C | here |
//! | --- | --- |
//! | `cin_skip2pos` | [`first_code_col`](Scan::first_code_col) |

#![forbid(unsafe_code)]

use super::*;

impl<'a, T: Text + ?Sized> Scan<'a, T> {
    /// The column `trypos.col` sits at once comments and strings before it are
    /// stepped over -- so a `{` inside a comment answers a column past its own,
    /// which is how the searches below reject it.
    pub(crate) fn first_code_col(&self, trypos: Pos) -> i32 {
        let line = self.line(trypos.lnum);
        let limit = usize::try_from(trypos.col).expect("a paren column is never negative");
        let mut at = 0usize;
        while byte_at(&line, at) != 0 && at < limit {
            if starts_comment(&line, at) {
                at = self.rules.code_at(&line, at);
            } else {
                let past = string_end_at(&line, at);
                at = if past == at { at + 1 } else { past };
            }
        }
        drop(line);
        i32::try_from(at).expect("a column within a line fits an int")
    }

    /// The `{` opening the block the cursor is in, or null.
    ///
    /// A `{` inside a `//` or `/* */` comment is ignored -- which is what makes
    /// the three lines of `foo()\n{\n}` indent -- and the search resumes from
    /// the start of whatever comment or raw string swallowed it.
    pub(crate) fn find_start_brace(&mut self) -> Option<Pos> {
        let cursor_save = self.cursor;
        let mut trypos;
        loop {
            trypos = self.find_other_half(
                Target::Bracket(Codepoint::byte(b'{')),
                &Limits {
                    stop_at_block: true,
                    skip_comments: true,
                    ..Limits::default()
                },
            );
            let Some(brace) = trypos else {
                break;
            };
            self.cursor = brace;

            // The comment search runs only when the `{` really sits at
            // `brace.col`, and the `&&` chain is left whole so that it keeps
            // doing so.
            let mut pos = None;
            let uncommented = self.first_code_col(brace) == brace.col.get() && {
                pos = self.comment_or_raw_string_start(None);
                pos.is_none()
            };
            if uncommented {
                break;
            }
            if let Some(pos) = pos {
                self.cursor = pos;
            }
        }
        self.cursor = cursor_save;
        trypos
    }

    /// The unclosed `(` above the cursor, or null.
    pub(crate) fn find_match_paren(&mut self, ind_maxparen: i32) -> Option<Pos> {
        self.find_match_char(b'(', ind_maxparen)
    }

    /// The unclosed `c` above the cursor, or null, ignoring one inside a comment
    /// or a raw string.
    ///
    /// When the match turns out to be inside one, the search restarts from the
    /// *start* of that comment with the remaining budget -- `ind_maxparen` less
    /// the lines already walked -- so the total distance searched stays bounded
    /// however many comments are in the way.
    pub(crate) fn find_match_char(&mut self, c: u8, ind_maxparen: i32) -> Option<Pos> {
        let cursor_save = self.cursor;
        let mut ind_maxp_wk = ind_maxparen;

        let found = loop {
            let limit = i64::from(ind_maxp_wk);
            let found = self.find_other_half(
                Target::Bracket(Codepoint::from(c)),
                &Limits {
                    skip_comments: true,
                    max_lines: limit,
                    ..Limits::default()
                },
            );
            let Some(trypos) = found else {
                break None;
            };

            // Is the match inside a `//` comment?
            if self.first_code_col(trypos) > trypos.col.get() {
                ind_maxp_wk = ind_maxparen - (cursor_save.lnum - trypos.lnum);
                if ind_maxp_wk <= 0 {
                    break None;
                }
                self.cursor = trypos.with_col(ColNr::ZERO);
                continue;
            }

            self.cursor = trypos;

            let enclosing = self.comment_or_raw_string_start(None);
            let Some(trypos_wk) = enclosing else {
                break Some(trypos);
            };
            ind_maxp_wk = ind_maxparen - (cursor_save.lnum - trypos_wk.lnum);
            if ind_maxp_wk <= 0 {
                break None;
            }
            self.cursor = trypos_wk;
        };

        self.cursor = cursor_save;
        found
    }

    /// [`find_match_paren`](Scan::find_match_paren), but null when an unmatched `{` is closer.
    pub(crate) fn find_match_paren_after_brace(&mut self, ind_maxparen: i32) -> Option<Pos> {
        let trypos = self.find_match_paren(ind_maxparen)?;
        let brace_is_further_down = self.find_start_brace().is_some_and(|brace| {
            if trypos.lnum != brace.lnum {
                trypos.lnum < brace.lnum
            } else {
                trypos.col < brace.col
            }
        });
        (!brace_is_further_down).then_some(trypos)
    }

    /// 'cinoptions' `)N` corrected for how far *below* the cursor `startpos` is.
    ///
    /// Searching for a match above the cursor from a position below it would
    /// otherwise get a longer reach than the option allows, and could find a
    /// paren the option was meant to exclude.  Only a `startpos` below the cursor
    /// and within half the budget shortens it.
    pub(crate) fn max_paren_lines_from(&self, startpos: &Pos) -> i32 {
        let maxparen = self.rules.amounts.max_paren_lines;
        let n = startpos.lnum - self.cursor.lnum;
        if n > 0 && n < maxparen / 2 {
            maxparen - n
        } else {
            maxparen
        }
    }

    /// Put the cursor's column on the last unmatched `end` in `line`, answering
    /// whether there was one.
    ///
    /// Brackets inside comments and strings do not count, which is what the two
    /// skips at the top of the loop are for.
    pub(crate) fn find_last_paren(&mut self, line: &[u8], start: u8, end: u8) -> bool {
        let mut retval = false;
        let mut open_count = 0;
        self.cursor.col = ColNr::ZERO; // default is start of line

        let mut at = 0usize;
        while byte_at(line, at) != 0 {
            at = self.rules.code_at(line, at); // brackets in comments
            if byte_at(line, at) == 0 {
                break; // the line ends in a comment
            }
            at = string_end_at(line, at); // ... and in quotes
            let c = byte_at(line, at);
            if c == start {
                open_count += 1;
            } else if c == end {
                if open_count > 0 {
                    open_count -= 1;
                } else {
                    self.cursor.col =
                        ColNr::try_from(at).expect("a column within a line fits a ColNr");
                    retval = true;
                }
            }
            at += 1;
        }
        retval
    }

    /// Search back from the cursor for the `if` an `else` belongs to
    /// (`LookFor::If`) or the `do` a `while` closes, stopping at `ourscope`.
    ///
    /// Both directions are one walk with two counters: an `else` that is not an
    /// `else if` needs one more `if`, a `do`-`while` needs one more `do`, and a
    /// line whose enclosing brace is not `ourscope`'s is in a different scope and
    /// is skipped whole.
    pub(crate) fn find_match(&mut self, lookfor: LookFor, ourscope: LineNr) -> bool {
        let (mut elselevel, mut whilelevel) = if lookfor == LookFor::If {
            (1, 0)
        } else {
            (0, 1)
        };

        self.cursor.col = ColNr::ZERO;

        while self.cursor.lnum > ourscope + 1 {
            self.cursor.lnum -= 1;
            self.cursor.col = ColNr::ZERO;

            // Upstream tests the four in this order and stops at the first that
            // answers; the `while`-of-`do` half that re-enters is asked last, so
            // the borrow the other three take is dropped before it runs.
            let (starts_while_of_do, interesting) = {
                let line = self.line(self.cursor.lnum);
                let look = self.rules.code_at(&line, 0);
                let out = (
                    self.rules.starts_while(&line, look),
                    self.rules.is_else(&line, look)
                        || self.rules.is_if(&line, look)
                        || self.rules.is_do(&line, look),
                );
                drop(line);
                out
            };
            let interesting =
                interesting || (starts_while_of_do && self.while_closes_do(self.cursor.lnum));
            if !interesting {
                continue;
            }

            // Outside the braces entirely, or enclosed by a brace further
            // back than ours: out of scope either way.
            let Some(theirscope) = self.find_start_brace() else {
                return false;
            };
            if theirscope.lnum < ourscope {
                return false;
            }
            // Enclosed by a *deeper* brace: a different scope, ignore it.
            if theirscope.lnum > ourscope {
                continue;
            }

            // `find_start_brace` may have unlocked the line, so it is read
            // again -- and dropped again before the `while`-of-`do` search.
            let (starts_while_of_do, is_else_line, plain_else, is_if_line, is_do_line) = {
                let line = self.line(self.cursor.lnum);
                let look = self.rules.code_at(&line, 0);
                let out = (
                    self.rules.starts_while(&line, look),
                    self.rules.is_else(&line, look),
                    // An `else` that is not an `else if` needs one more `if`.
                    // Upstream reads four bytes on from `look` itself, which for
                    // `} else` is the middle of the word; reproduced.
                    !self.rules.is_if(&line, self.rules.code_at(&line, look + 4)),
                    self.rules.is_if(&line, look),
                    self.rules.is_do(&line, look),
                );
                drop(line);
                out
            };

            // Looking for an `if`, ignore the `if`s and `else`s of a deeper
            // do-while loop.
            if !(lookfor == LookFor::If && whilelevel != 0) {
                if is_else_line {
                    if plain_else {
                        elselevel += 1;
                    }
                    continue;
                }
                if is_if_line {
                    elselevel -= 1;
                    // Once the `if` is found, `while`s stop getting in the way.
                    if elselevel == 0 && lookfor == LookFor::If {
                        whilelevel = 0;
                    }
                }
            }

            if starts_while_of_do && self.while_closes_do(self.cursor.lnum) {
                whilelevel += 1;
                continue;
            }
            if is_do_line {
                whilelevel -= 1;
            }

            // All the `else`s used up: this is the one.
            if elselevel <= 0 && whilelevel <= 0 {
                return true;
            }
        }
        false
    }
}
