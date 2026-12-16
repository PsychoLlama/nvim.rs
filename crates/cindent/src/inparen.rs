//! Indenting a line inside unclosed parentheses.
//!
//! The 'cinoptions' letters that live here are `(` (`unclosed`, how far
//! from the line holding the `(`), `u` (`unclosed2`, per additional unclosed
//! `(`), `U` (`unclosed_noignore`), `w` (`unclosed_whiteok`), `W`
//! (`unclosed_wrapped`, for a `(` last on its line), `m` (`matching_paren`, a
//! `)` under its opener's line start), `M` (`paren_prev`, a `)` under the
//! previous line) and `k` (`if_for_while`, a different amount when the paren
//! belongs to an `if`/`for`/`while`).
//!
//! Two answers compete throughout: `amount`, the indent of the *line* the
//! paren is on, and `cur_amount`, the column of the paren (or of what follows
//! it).  Which one wins is the whole of the second half.

#![forbid(unsafe_code)]

use super::*;

impl<'a, T: Text + ?Sized> Scan<'a, T> {
    /// The indent for a line inside the unclosed paren at `our_paren_pos`.
    pub(crate) fn indent_in_parens(&mut self, line: &Line, our_paren_pos: Pos) -> i32 {
        let mut our_paren_pos = our_paren_pos;
        let mut cur_amount = i32::MAX;

        let mut amount = if line.starts_with(b')') && self.rules.amounts.close_paren_as_above {
            // Line up with the start of the matching paren's line.
            self.text.indent(self.cursor.lnum - 1)
        } else {
            // If the matching paren is more than one line away, use the
            // indent of a previous non-empty line that matches the *same*
            // paren -- a line under a different one is a different question.
            self.previous_line_under_same_paren(line, our_paren_pos, &mut cur_amount)
        };

        if amount == -1 {
            amount = self.align_with_unclosed_paren(line, &mut our_paren_pos, &mut cur_amount);
        }

        // Extra indent for a comment.  `c_indent` adds `comment` again for
        // the whole "inside something" branch, so a comment inside unclosed
        // parens gets it **twice**, as it does in Vim.
        if starts_comment(line.theline(), 0) {
            amount += self.rules.amounts.comment;
        }
        amount
    }

    /// The indent of the nearest non-empty line above that is under the *same*
    /// unclosed paren, or -1 when there is none.
    ///
    /// A line starting with `)` does not take that indent -- it only lowers
    /// `cur_amount`, so that the close paren cannot end up further right than the
    /// lines it closes.
    fn previous_line_under_same_paren(
        &mut self,
        line: &Line,
        our_paren_pos: Pos,
        cur_amount: &mut i32,
    ) -> i32 {
        let mut amount = -1;
        let mut lnum = line.cur_curpos.lnum - 1;
        while lnum > our_paren_pos.lnum {
            // A comment line, or a #define / #if continuation: ignore it.  The
            // `||` keeps upstream's order -- `preproc_start` runs only when the
            // line holds code, and its own line number is this scan's local.
            let no_code = {
                let text = self.line(lnum);
                self.rules.only_comment_left(&text, white(&text))
            };
            let skip = no_code || self.preproc_start(&mut lnum, &mut amount);
            if !skip {
                self.cursor.lnum = lnum;

                // Skip a comment or raw string.
                let trypos = self.comment_or_raw_string_start(None);
                if let Some(trypos) = trypos {
                    lnum = trypos.lnum + 1;
                } else {
                    let maxparen = self.max_paren_lines_from(&line.cur_curpos);
                    let trypos = self.find_match_paren(maxparen);
                    if let Some(trypos) = trypos
                        && trypos.lnum == our_paren_pos.lnum
                        && trypos.col == our_paren_pos.col
                    {
                        amount = self.text.indent(lnum);
                        if line.starts_with(b')') {
                            if our_paren_pos.lnum != lnum && *cur_amount > amount {
                                *cur_amount = amount;
                            }
                            amount = -1;
                        }
                        break;
                    }
                }
            }
            lnum -= 1;
        }
        amount
    }

    /// Line up with the unclosed paren itself: with the line it is on, with the
    /// character after it, or a fixed amount in from either.
    fn align_with_unclosed_paren(
        &mut self,
        line: &Line,
        our_paren_pos: &mut Pos,
        cur_amount: &mut i32,
    ) -> i32 {
        let mut ignore_paren_col = 0;
        let mut is_if_for_while = false;

        if self.rules.amounts.if_for_while != 0 {
            // Find the outermost opening paren on that line and ask whether
            // it belongs to an "if", "for" or "while".
            let cursor_save = self.cursor;
            let mut outermost = *our_paren_pos;
            loop {
                self.cursor.lnum = outermost.lnum;
                self.cursor.col = outermost.col;
                match self.find_match_paren(self.rules.amounts.max_paren_lines) {
                    Some(pos) if pos.lnum == outermost.lnum => outermost = pos,
                    _ => break,
                }
            }
            self.cursor = cursor_save;
            // `outermost` is a paren position in the current buffer, so the
            // cache answers with the line it sits on; `outermost.col` is this
            // function's own copy.
            is_if_for_while = self
                .rules
                .control_clause_before(&self.line(outermost.lnum), &mut outermost.col);
        }

        let (mut amount, at) = self.skip_label(our_paren_pos.lnum);
        let look_col = {
            let text = self.line(our_paren_pos.lnum);
            white_from(&text, at)
        };
        if byte_at(&self.line(our_paren_pos.lnum), look_col) == b'(' {
            // Ignore a '(' in front of the line that has a match *before* our
            // matching '(' -- a `(void)` cast, say.
            let save_lnum = self.cursor.lnum;
            self.cursor.lnum = our_paren_pos.lnum;
            self.cursor.col = ColNr::try_from(look_col).unwrap_or(ColNr::MAX - 1) + 1;
            let maxparen = i64::from(self.rules.amounts.max_paren_lines);
            let trypos = self.find_other_half(
                Target::Bracket(Codepoint::byte(b')')),
                &Limits {
                    skip_comments: true,
                    max_lines: maxparen,
                    ..Limits::default()
                },
            );
            if let Some(trypos) = trypos
                && trypos.lnum == our_paren_pos.lnum
                && trypos.col < our_paren_pos.col
            {
                ignore_paren_col = (trypos.col + 1).get();
            }
            self.cursor.lnum = save_lnum;
        }

        // "line up with the paren itself" applies to a zero `(` with no `k`
        // in play, and to a line whose own leading `(` is being ignored.
        let line_up_with_paren = || {
            self.rules.amounts.unclosed == 0 && !is_if_for_while
                || !self.rules.amounts.unclosed_counts_leading
                    && byte_at(&self.line(our_paren_pos.lnum), look_col) == b'('
                    && ignore_paren_col == 0
        };

        if line.starts_with(b')') || line_up_with_paren() {
            if !line.starts_with(b')') {
                *cur_amount = i32::MAX;
                let l = self.line(our_paren_pos.lnum);
                if self.rules.amounts.unclosed_wrapped != 0 && self.rules.ends_in(&l, 0, b"(") {
                    // The paren is the last non-white character of its line:
                    // indent one `W` level per nesting level instead.
                    let mut n = 1;
                    for col in 0..our_paren_pos.col.get() {
                        // `col` is below `our_paren_pos.col`, the column of a
                        // `(` found on this line, so it indexes inside it.
                        match byte_at(&l, usize::try_from(col).unwrap_or(usize::MAX)) {
                            b'(' | b'{' => n += 1,
                            b')' | b'}' if n > 1 => {
                                n -= 1;
                            }
                            _ => {}
                        }
                    }
                    our_paren_pos.col = ColNr::ZERO;
                    amount += n * self.rules.amounts.unclosed_wrapped;
                } else if self.rules.amounts.unclosed_keeps_white {
                    our_paren_pos.col += 1;
                } else {
                    let mut col = our_paren_pos.col + 1;
                    // `col` starts just past the `(`, and the terminator is not
                    // white space, so the walk cannot run off the end of `l`.
                    while is_white(byte_at(&l, usize::try_from(col).unwrap_or(usize::MAX))) {
                        col += 1;
                    }
                    // In case of trailing space, stay on the paren.
                    our_paren_pos.col =
                        if byte_at(&l, usize::try_from(col).unwrap_or(usize::MAX)) == 0 {
                            our_paren_pos.col + 1
                        } else {
                            col
                        };
                }
            }
            // How indented the paren is, or the character after it if the
            // block above moved onto one.
            if our_paren_pos.col > ColNr::ZERO {
                let vcol = self.text.column(our_paren_pos.lnum, our_paren_pos.col);
                *cur_amount = (*cur_amount).min(vcol);
            }
        }

        if line.starts_with(b')') && self.rules.amounts.close_paren_at_line_start {
            // 'cinoptions' `m`: line up with the start of the matching
            // paren's line, which `amount` already holds.
        } else if line_up_with_paren() {
            if *cur_amount != i32::MAX {
                amount = *cur_amount;
            }
        } else {
            // Add `u` for each '(' before our matching one, ignoring a
            // `(void)` before the line (`ignore_paren_col`).
            let mut col = our_paren_pos.col;
            while our_paren_pos.col > ColNr::new(ignore_paren_col) {
                our_paren_pos.col -= 1;
                // `our_paren_pos` is a position in the current buffer, its
                // column only walked back towards column 0, so the cache answers
                // with a byte of its own line.
                let byte = byte_at(
                    &self.line(our_paren_pos.lnum),
                    usize::try_from(our_paren_pos.col).unwrap_or(usize::MAX),
                );
                match byte {
                    b'(' => {
                        amount += self.rules.amounts.unclosed_nested;
                        col = our_paren_pos.col;
                    }
                    b')' => {
                        amount -= self.rules.amounts.unclosed_nested;
                        col = ColNr::MAX;
                    }
                    _ => {}
                }
            }

            // Use `(` once, when the first '(' is not inside braces.
            if col == ColNr::MAX {
                amount += self.rules.amounts.unclosed;
            } else {
                self.cursor.lnum = our_paren_pos.lnum;
                self.cursor.col = col;
                if self
                    .find_match_paren_after_brace(self.rules.amounts.max_paren_lines)
                    .is_some()
                {
                    amount += self.rules.amounts.unclosed_nested;
                } else if is_if_for_while {
                    amount += self.rules.amounts.if_for_while;
                } else {
                    amount += self.rules.amounts.unclosed;
                }
            }

            // For a line starting with ')' take the smaller of the two, so it
            // does not get more indent than the lines above:
            //     func_long_name(               if (x
            //       arg                                 && yy
            //       )         ^ not here           )    ^ not here
            amount = amount.min(*cur_amount);
        }
        amount
    }
}
