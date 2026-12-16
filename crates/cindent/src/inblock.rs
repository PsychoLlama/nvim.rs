//! Indenting a line inside an unclosed `{}` block.
//!
//! Two halves.  This file settles the *scope*: where the `{` is, how indented
//! the line holding it is, and what the line being indented is looking for --
//! 'cinoptions' `>` (`level`), `e`/`^` (where an imaginary brace sits), `{`
//! and `}` (`open_extra`/`close_extra`), `:`/`=` (`case`), `g`/`h`
//! (`scopedecl`), `b` (`case_break`), `N`/`E` (the C++ block openers).
//!
//! Then [`BlockScan::run`] walks *backwards* from the cursor to that `{}`,
//! and [`lookfor`](super::lookfor) decides what each line it passes means.
//! The state of that walk is [`BlockScan`], and every field of it is
//! something one of those decisions needs.

#![forbid(unsafe_code)]

use super::*;

/// Where on its line the `{` around a block is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Brace {
    /// The very first byte.
    InFirstColumn,
    /// The first after white space.
    AtStart,
    /// After other text.
    AtEnd,
}

/// What the backwards scan should do after looking at one line.
#[derive(PartialEq, Eq, Debug)]
pub(crate) enum Step {
    /// Upstream's `continue`: keep walking up.
    Again,
    /// Upstream's `break`: `amount` is the answer.
    Done,
}

/// The backwards scan inside a `{}` block, and everything it carries.
pub(crate) struct BlockScan<'b, 'a, T: ?Sized> {
    /// Where the walk is.
    pub scan: &'b mut Scan<'a, T>,
    /// The line being indented.
    pub line: &'b Line,
    /// The line the enclosing `{` is on -- the scan stops there.
    pub ourscope: LineNr,
    /// Where that `{` is, which `LookFor::Comma` and the paren test compare
    /// against.
    pub brace: Pos,
    /// Where the `{` sat on its line: [`Brace::InFirstColumn`], [`Brace::AtStart`]
    /// or [`Brace::AtEnd`].
    pub start_brace: Brace,

    /// The answer being built.
    pub amount: i32,
    /// The answer the scope alone implies, restored when the scan runs out.
    pub scope_amount: i32,
    /// The indent of the line last looked at, `MAXCOL` for "none yet".
    pub cur_amount: i32,
    /// The base for a continuation line, when one was computed.
    pub cont_amount: i32,
    /// 'cinoptions' `+`, which the C++ base-class arm zeroes mid-scan.
    pub ind_continuation: i32,
    /// How much `open_extra` the scope's amount already includes, so
    /// the C++ namespace arm can take it back off.
    pub added_to_amount: i32,

    /// What the scan is still searching for: see [`lookfor`](super::lookfor).
    pub lookfor: LookFor,
    /// How many `while (...)` ends are still waiting for their `do`.
    pub whilelevel: i32,
    /// 'cinoptions' `b`: a `break` may line up with its `case`.
    pub lookfor_break: bool,
    /// The scope opened at column 0, so a `namespace` may be above it.
    pub lookfor_cpp_namespace: bool,
    /// The line a raw string seen during the walk starts on; a line that
    /// *is* one must not become `LookFor::Unterminated`.
    pub raw_string_start: LineNr,
    /// `in_base_class_list`'s answer, cached across the walk.
    pub cache: BaseClassCache,
    /// The line being indented is a Javascript `key:` -- checked once, on the
    /// first line the scan reaches.
    pub js_cur_has_key: bool,
}

impl<T: Text + ?Sized> BlockScan<'_, '_, T> {
    /// Walk back from the cursor to `ourscope`, looking for something to line
    /// up with.
    fn run(mut self) -> i32 {
        self.scan.cursor = self.line.cur_curpos;
        loop {
            self.scan.cursor.lnum -= 1;
            self.scan.cursor.col = ColNr::ZERO;

            // Back at the start of our scope: line up with it.
            if self.scan.cursor.lnum <= self.ourscope {
                if self.at_scope_start() == Step::Done {
                    break;
                }
                continue;
            }
            if self.step() == Step::Done {
                break;
            }
        }
        self.amount
    }
}

impl<'a, T: Text + ?Sized> Scan<'a, T> {
    /// The indent for a line inside the `{}` block opened at `brace`.
    pub(crate) fn indent_in_block(&mut self, line: &Line, brace: Pos) -> i32 {
        let ourscope = brace.lnum;

        // How indented is the block in general?  If the brace was at the
        // start of its line, use that; otherwise take the line's own indent
        // and add the "imaginary indent" below.
        let (brace_at_line_start, brace_at_col0) = {
            let start = self.line(ourscope);
            (
                byte_at(&start, white(&start)) == b'{',
                start.first() == Some(&b'{'),
            )
        };
        let (mut amount, start_brace) = if brace_at_line_start {
            (
                self.text.column(brace.lnum, brace.col),
                if brace_at_col0 {
                    Brace::InFirstColumn
                } else {
                    Brace::AtStart
                },
            )
        } else {
            // The opening brace may have been on a continuation line; find
            // the start of *that*, by matching the rightmost paren.
            self.cursor.lnum = ourscope;
            let mut lnum = ourscope;
            let has_paren = self.find_last_paren(&self.line(ourscope), b'(', b')');
            if has_paren
                && let Some(trypos) = self.find_match_paren(self.rules.amounts.max_paren_lines)
            {
                lnum = trypos.lnum;
            }

            // It could have been something like
            //         case 1: if (asdf &&
            //                      ldfd) {
            //                  }
            let js_or_keep_case = self.rules.amounts.js || self.rules.amounts.keep_case_label;
            let starts_case = js_or_keep_case && {
                let cursor_lnum = self.cursor.lnum;
                let text = self.line(cursor_lnum);
                self.rules.is_case_label(&text, white(&text), false)
            };
            let amount = if starts_case {
                self.indent_here()
            } else if self.rules.amounts.js {
                self.text.indent(lnum)
            } else {
                self.skip_label(lnum).0
            };
            (amount, Brace::AtEnd)
        };

        // For Javascript, check whether the line starts with "key:".
        // The `&&` keeps the call behind the option.
        let js_cur_has_key = self.rules.amounts.js && self.rules.has_js_key(line.theline(), 0);

        // A closing brace is where we want to be already; some people want it
        // lined up with something other than the open brace.
        if line.starts_with(b'}') {
            return amount + self.rules.amounts.close_extra;
        }

        // An "else" wants its "if", a "while" its "do".
        let lookfor = if self.rules.is_else(line.theline(), 0) {
            LookFor::If
        } else if self.rules.starts_while(line.theline(), 0)
            && self.while_closes_do(line.cur_curpos.lnum)
        {
            LookFor::Do
        } else {
            LookFor::Initial
        };
        if lookfor != LookFor::Initial {
            self.cursor.lnum = line.cur_curpos.lnum;
            if self.find_match(lookfor, ourscope) {
                return self.indent_here();
            }
        }

        // Not an "else" or a "while-of-do" (or the match failed).  Set the
        // amount for the case where the search below finds nothing.
        let added_to_amount = 0;
        let mut lookfor_cpp_namespace = false;
        if start_brace == Brace::InFirstColumn {
            // A brace *really* at the left margin: use the imaginary
            // location of one, and look further back for a `namespace`.
            amount = self.rules.amounts.open_left_imagined;
            lookfor_cpp_namespace = true;
        } else if start_brace == Brace::AtEnd {
            amount += self.rules.amounts.open_imagined;
            let cursor_lnum = self.cursor.lnum;
            let text = self.line(cursor_lnum);
            let at = white(&text);
            if self.rules.opens_namespace(&text, at) {
                amount += self.rules.amounts.namespace;
            } else if self.rules.opens_extern_c(&text, at) {
                amount += self.rules.amounts.extern_c;
            }
            drop(text);
        } else {
            // Compensate for adding `open_extra` later.
            amount = (amount - self.rules.amounts.open_extra).max(0);
        }

        // What kind of line is being indented decides what to search for.
        let mut lookfor_break = false;
        let lookfor = if self.rules.is_case_label(line.theline(), 0, false) {
            amount += self.rules.amounts.case;
            LookFor::Case // a switch() label: find a previous one
        } else if self.rules.is_scope_decl(line.theline(), 0) {
            amount += self.rules.amounts.scope_decl;
            LookFor::ScopeDecl // private:, ...: the class declaration
        } else {
            // The `&&` keeps the call behind the option test.
            if self.rules.amounts.case_break && self.rules.is_break(line.theline(), 0) {
                lookfor_break = true;
            }
            amount += self.rules.amounts.level;
            LookFor::Initial
        };

        let rules = self.rules;
        let scan = BlockScan {
            scan: self,
            line,
            ourscope,
            brace,
            start_brace,
            amount,
            scope_amount: amount,
            cur_amount: i32::MAX,
            cont_amount: 0,
            // A copy: the C++ base-class arm sets it to zero mid-scan.
            ind_continuation: rules.amounts.continuation,
            added_to_amount,
            lookfor,
            whilelevel: 0,
            lookfor_break,
            lookfor_cpp_namespace,
            raw_string_start: LineNr::ZERO,
            cache: BaseClassCache {
                found: false,
                lpos: LPos {
                    lnum: LineNr::MAX,
                    col: ColNr::ZERO,
                },
            },
            js_cur_has_key,
        };
        scan.run()
    }
}
