//! Indenting a line that is not inside anything at all.
//!
//! At the top level everything should basically match the line above, except
//! for the lines just after a function declaration, which are K&R-style
//! parameters and do get indented.  The 'cinoptions' letters here are `f`
//! (`first_open`, the column of a function's opening brace), `t`
//! (`func_type`, a line that is a function's return type), `p` (`param`, K&R
//! parameters), `+` (`continuation`) and `i` (`cpp_baseclass`).

#![forbid(unsafe_code)]

use super::*;

impl<'a, T: Text + ?Sized> Scan<'a, T> {
    /// The indent for a line at the top level.
    pub(crate) fn indent_at_top_level(&mut self, line: &Line) -> i32 {
        // A line starting with an open brace forgets any prevailing indent
        // and looks like the start of a function.
        if line.starts_with(b'{') {
            return self.rules.amounts.first_open;
        }

        // If the NEXT line is a function declaration, this one is its type
        // specification.  Not for a comment, a terminated line, or one
        // holding a brace: `void f() {\n if (1)`.
        //
        // `lnum + 1` is a line of the buffer because the `ml_line_count` test
        // guards it -- the chain is left whole so that it keeps doing so, and so
        // that the search only runs once the cheap text tests have passed.
        let theline = line.theline();
        let is_func_type = line.cur_curpos.lnum < self.text.line_count()
            && !self.rules.only_comment_left(theline, 0)
            && !theline.contains(&b'{')
            && !theline.contains(&b'}')
            && !self.rules.ends_in(theline, 0, b":")
            && !self.rules.ends_in(theline, 0, b",")
            && self.is_func_decl(line.cur_curpos.lnum + 1, line.cur_curpos.lnum + 1)
            && self.rules.terminator(theline, 0, false, true) == 0;
        if is_func_type {
            return self.rules.amounts.func_type;
        }

        let mut amount = self.search_backwards(line);

        // Extra indent for a comment.
        if starts_comment(line.theline(), 0) {
            amount += self.rules.amounts.comment;
        }

        // Extra indent when the previous line ended in a backslash:
        //          "asdfasdf\
        //              here";
        //        char *foo = "asdf\
        //                     here";
        if line.cur_curpos.lnum > LineNr::ONE {
            // `lnum - 1` is at least 1, so it is a line of the buffer.
            let above = line.cur_curpos.lnum - 1;
            let continued = ends_in_backslash(&self.line(above));
            if continued {
                match self.equal_amount(above) {
                    n if n > 0 => amount = n,
                    0 => amount += self.rules.amounts.continuation,
                    _ => {}
                }
            }
        }
        amount
    }

    /// Search backwards until something recognisable turns up.
    fn search_backwards(&mut self, line: &Line) -> i32 {
        let mut amount = 0;
        let mut cache = BaseClassCache {
            found: false,
            lpos: LPos {
                lnum: LineNr::MAX,
                col: ColNr::ZERO,
            },
        };

        self.cursor = line.cur_curpos;
        while self.cursor.lnum > LineNr::ONE {
            self.cursor.lnum -= 1;
            self.cursor.col = ColNr::ZERO;

            // In a comment or raw string now: skip to the start of it.
            if let Some(trypos) = self.comment_or_raw_string_start(None) {
                self.cursor.lnum = trypos.lnum + 1;
                self.cursor.col = ColNr::ZERO;
                continue;
            }

            // The start of a C++ base-class declaration or constructor
            // initialisation?
            if self.rules.amounts.base_class != 0 && self.in_base_class_list(&mut cache) {
                return self.base_class_amount(cache.lpos.col.get());
            }
            // Skip preprocessor directives and blank lines.  `preproc_start`
            // may move the cursor's line number, so the text is read after it.
            let skipped = self.skip_preproc(&mut amount) || {
                let cursor_lnum = self.cursor.lnum;
                self.rules.only_comment_left(&self.line(cursor_lnum), 0)
            };
            if skipped {
                continue;
            }

            // A previous line ending in ',' means one level of indentation:
            //     int foo,
            //         bar;
            // Do this before checking for '}', for the sake of
            //     enum foobar
            //     {
            //       ...
            //     } foo,
            //       bar;
            let cursor_lnum = self.cursor.lnum;
            let (continued, ends_in_comma) = {
                let l = self.line(cursor_lnum);
                (ends_in_backslash(&l), self.rules.ends_in(&l, 0, b","))
            };
            if ends_in_comma || continued {
                // Take us back to the opening paren.
                let has_paren = self.find_last_paren(&self.line(cursor_lnum), b'(', b')');
                let opening = has_paren
                    .then(|| self.find_match_paren(self.rules.amounts.max_paren_lines))
                    .flatten();
                if let Some(trypos) = opening {
                    self.cursor = trypos;
                }

                // A line ending in ',' that is a continuation line: go back
                // to the first line with a backslash --
                //     char *foo = "bla\
                //               bla",
                //          here;
                while !continued && self.cursor.lnum > LineNr::ONE {
                    let above = self.cursor.lnum - 1;
                    if !ends_in_backslash(&self.line(above)) {
                        break;
                    }
                    self.cursor.lnum -= 1;
                    self.cursor.col = ColNr::ZERO;
                }

                amount = self.indent_here();
                if amount == 0 {
                    amount = self.first_id_amount();
                }
                if amount == 0 {
                    amount = self.rules.amounts.continuation;
                }
                return amount;
            }

            // A function declaration, and not in a comment: the left margin.
            if self.is_func_decl(line.cur_curpos.lnum, LineNr::ZERO) {
                return amount;
            }

            // The closing '}' of a previous function, for 'cinoptions' `fs`;
            // or a line ending in '};' (maybe followed by comments) --
            //     char *string_array[] = { "foo",
            //         /* x */ "b};ar" }; /* foobar */
            // Both put the current line at column 0.  A previous line ending in
            // '[' is probably an array constant:
            //     something = [
            //         234,  <- extra indent
            let cursor_lnum = self.cursor.lnum;
            let (closes, opens_array) = {
                let l = self.line(cursor_lnum);
                (
                    byte_at(&l, white(&l)) == b'}' || self.rules.ends_in(&l, 0, b"};"),
                    self.rules.ends_in(&l, 0, b"["),
                )
            };
            if closes {
                return amount;
            }
            if opens_array {
                return self.indent_here() + self.rules.amounts.continuation;
            }

            // A line holding only a semicolon that belongs to a previous line
            // ending in '}', e.g. before an #endif: do not increase indent.
            let lone_semicolon = {
                let l = self.line(cursor_lnum);
                let at = white(&l);
                let out = byte_at(&l, at) == b';' && self.rules.only_comment_left(&l, at + 1);
                drop(l);
                out
            };
            if lone_semicolon {
                let curpos_save = self.cursor;
                while self.cursor.lnum > LineNr::ONE {
                    self.cursor.lnum -= 1;
                    let lnum = self.cursor.lnum;
                    let no_code = self.rules.only_comment_left(&self.line(lnum), 0);
                    let keep_going = no_code || self.skip_preproc(&mut amount);
                    if !keep_going {
                        break;
                    }
                }
                // Upstream reads the line `cin_ispreproc_cont` last left it on,
                // which is the cursor's own either way.
                let lnum = self.cursor.lnum;
                if lnum > LineNr::ZERO && self.rules.ends_in(&self.line(lnum), 0, b"}") {
                    return amount;
                }
                self.cursor = curpos_save;
            }

            // If the PREVIOUS line is a function declaration, this line (and
            // the ones after it) are parameters.
            if self.is_func_decl(self.cursor.lnum, LineNr::ZERO) {
                return self.rules.amounts.param;
            }

            // A previous line ending in ';' whose own predecessor ends in ','
            // or '\': indent to column zero --
            //     int foo,
            //         bar;
            //     indent_to_0 here;
            let cursor_lnum = self.cursor.lnum;
            if self.rules.ends_in(&self.line(cursor_lnum), 0, b";") {
                let above = self.line(cursor_lnum - 1);
                if self.rules.ends_in(&above, 0, b",") || ends_in_backslash(&above) {
                    return amount;
                }
            }

            // Nothing interesting: use this line's indent.  Position on the
            // rightmost paren first, so that matching it takes us to the
            // start of the line.
            self.find_last_paren(&self.line(cursor_lnum), b'(', b')');
            if let Some(trypos) = self.find_match_paren(self.rules.amounts.max_paren_lines) {
                self.cursor = trypos;
            }
            return self.indent_here();
        }
        amount
    }
}
