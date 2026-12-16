//! What each line the backwards scan passes means.
//!
//! [`BlockScan`]'s `lookfor` is the state: what the scan is still searching
//! for.  It starts as `Initial` (or `Case`/`ScopeDecl`
//! when the line being indented is a label), and each line it walks past
//! either answers the question, refines it, or is skipped.
//!
//! | state | what the scan is looking for |
//! | --- | --- |
//! | `Initial` | anything at all -- nothing has been decided |
//! | `Terminated` | a *terminated* statement, to line up with |
//! | `Unterminated` | the start of the unterminated statement above |
//! | `EnumOrInit` | whether a run of `,` lines is a declaration or an initialiser |
//! | `Case` / `ScopeDecl` | a previous `case`/`private:` label |
//! | `NoBreak` / `Any` | as above, past a lone `break` ('cinoptions' `b`) |
//! | `BaseClass` | a base-class list before an opening brace |
//! | `JsKey` / `Comma` | the Javascript object-literal shapes |
//!
//! Each method here answers [`Step`]: `Again` is upstream's `continue`,
//! `Done` its `break`, at which point `amount` is the answer.

#![forbid(unsafe_code)]

use super::*;

/// What a backwards scan is still looking for; the table above says what
/// each is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LookFor {
    Initial,
    /// The `if` of an `else`.
    If,
    /// The `do` of a `while`.
    Do,
    Case,
    Any,
    Terminated,
    Unterminated,
    ScopeDecl,
    NoBreak,
    BaseClass,
    EnumOrInit,
    JsKey,
    Comma,
}

/// How many lines above a `{` in the first column may hold its `namespace`.
const FIND_NAMESPACE_LIM: i32 = 20;

impl<T: Text + ?Sized> BlockScan<'_, '_, T> {
    /// A continuation line's amount: the remembered base, or one more level.
    fn continuation(&mut self) {
        if self.cont_amount > 0 {
            self.amount = self.cont_amount;
        } else {
            self.amount += self.ind_continuation;
        }
    }

    /// Put the cursor one line *below* `lnum`, so that the scan's next
    /// decrement lands on `lnum` itself.
    fn resume_at(&mut self, lnum: LineNr) {
        self.scan.cursor.lnum = lnum + 1;
        self.scan.cursor.col = ColNr::ZERO;
    }

    /// The scan reached the line the enclosing `{` is on.
    ///
    /// Two states keep going past it: `LookFor::EnumOrInit`, which has to
    /// decide whether the run of `,`-terminated lines was a declaration (add
    /// a continuation) or an initialiser (do not), and the C++ namespace
    /// hunt, which looks a further [`FIND_NAMESPACE_LIM`] lines back.
    pub(crate) fn at_scope_start(&mut self) -> Step {
        if self.lookfor == LookFor::EnumOrInit {
            return self.at_scope_start_enum_or_init();
        }
        if self.lookfor == LookFor::Unterminated {
            self.continuation();
            return Step::Done;
        }

        if self.lookfor != LookFor::Terminated
            && self.lookfor != LookFor::BaseClass
            && self.lookfor != LookFor::Comma
        {
            self.amount = self.scope_amount;
            if self.line.starts_with(b'{') {
                self.amount += self.scan.rules.amounts.open_extra;
                self.added_to_amount = self.scan.rules.amounts.open_extra;
            }
        }

        if self.lookfor_cpp_namespace {
            let lnum = self.scan.cursor.lnum;
            if lnum == self.ourscope {
                return Step::Again;
            }
            if lnum == LineNr::ZERO || lnum < self.ourscope - FIND_NAMESPACE_LIM {
                return Step::Done;
            }

            if let Some(trypos) = self.scan.comment_or_raw_string_start(None) {
                self.resume_at(trypos.lnum);
                return Step::Again;
            }

            if self.scan.skip_preproc(&mut self.amount) {
                return Step::Again;
            }

            // Finally, the actual check for "namespace".
            let cursor_lnum = self.scan.cursor.lnum;
            let l = self.scan.line(cursor_lnum);
            if self.scan.rules.opens_namespace(&l, 0) {
                self.amount += self.scan.rules.amounts.namespace - self.added_to_amount;
                return Step::Done;
            }
            if self.scan.rules.opens_extern_c(&l, 0) {
                self.amount += self.scan.rules.amounts.extern_c - self.added_to_amount;
                return Step::Done;
            }
            if self.scan.rules.only_comment_left(&l, 0) {
                return Step::Again;
            }
        }
        Step::Done
    }

    /// [`at_scope_start`](Self::at_scope_start) for `LookFor::EnumOrInit`.
    ///
    /// ```text
    /// int x,
    ///     here;   <-- a declaration: add a continuation
    /// enum { a,
    ///        here  <-- an initialiser: do not
    /// ```
    fn at_scope_start_enum_or_init(&mut self) -> Step {
        let lnum = self.scan.cursor.lnum;
        if lnum == LineNr::ZERO || lnum < self.ourscope - self.scan.rules.amounts.max_paren_lines {
            // Nothing found (abusing `max_paren_lines` as the limit):
            // assume a terminated line, i.e. a variable initialisation.
            if self.cont_amount > 0 {
                self.amount = self.cont_amount;
            } else if !self.scan.rules.amounts.js {
                self.amount += self.ind_continuation;
            }
            return Step::Done;
        }

        if let Some(trypos) = self.scan.comment_or_raw_string_start(None) {
            self.resume_at(trypos.lnum);
            return Step::Again;
        }

        // The chain stays whole: `preproc_start` may move the cursor's line
        // number on before the text is read.
        let skipped = self.scan.skip_preproc(&mut self.amount) || {
            let cursor_lnum = self.scan.cursor.lnum;
            self.scan
                .rules
                .only_comment_left(&self.scan.line(cursor_lnum), 0)
        };
        if skipped {
            return Step::Again;
        }

        let cursor_lnum = self.scan.cursor.lnum;
        let terminated = self
            .scan
            .rules
            .terminator(&self.scan.line(cursor_lnum), 0, false, true);

        // At top level and looking like a function declaration: done, it
        // is a variable declaration.
        let is_var_decl = self.start_brace != Brace::InFirstColumn
            || !self.scan.is_func_decl(self.scan.cursor.lnum, LineNr::ZERO);
        if is_var_decl {
            // Terminated with another ',': a continued initialisation, so
            // no extra indent.
            // TODO(vim): does not work if a function declaration is split
            // over several lines -- `is_func_decl` says no then.
            if terminated == b',' {
                return Step::Done;
            }
            // An enum declaration or an assignment: done.
            if terminated != b';' && self.scan.is_enum_or_init() {
                return Step::Done;
            }
            if terminated == 0 || terminated == b'{' {
                return Step::Again;
            }
        }

        if terminated != b';' {
            // Skip parens and braces: position on the rightmost paren so
            // that matching it takes us to the start of the line.
            let mut trypos = None;
            let cursor_lnum = self.scan.cursor.lnum;
            if self
                .scan
                .find_last_paren(&self.scan.line(cursor_lnum), b'(', b')')
            {
                trypos = self
                    .scan
                    .find_match_paren(self.scan.rules.amounts.max_paren_lines);
            }
            let cursor_lnum = self.scan.cursor.lnum;
            if trypos.is_none()
                && self
                    .scan
                    .find_last_paren(&self.scan.line(cursor_lnum), b'{', b'}')
            {
                trypos = self.scan.find_start_brace();
            }
            if let Some(trypos) = trypos {
                self.resume_at(trypos.lnum);
                return Step::Again;
            }
        }

        // A variable declaration, so add indentation:
        //     int a,
        //        b;
        self.continuation();
        Step::Done
    }

    /// One line of the backwards scan, above `ourscope`.
    pub(crate) fn step(&mut self) -> Step {
        // In a comment or raw string now: skip to the start of it.
        let trypos = self
            .scan
            .comment_or_raw_string_start(Some(&mut self.raw_string_start));
        if let Some(trypos) = trypos {
            self.resume_at(trypos.lnum);
            return Step::Again;
        }

        // A switch() label or a C++ scope declaration may be what we line
        // up relative to.
        let cursor_lnum = self.scan.cursor.lnum;
        let (iscase, isscopedecl) = {
            let l = self.scan.line(cursor_lnum);
            (
                self.scan.rules.is_case_label(&l, 0, false),
                self.scan.rules.is_scope_decl(&l, 0),
            )
        };
        if iscase || isscopedecl {
            return self.on_label(iscase);
        }

        // Looking for a switch() label or scope declaration: ignore other
        // lines and skip `{}` blocks whole.
        if self.lookfor == LookFor::Case || self.lookfor == LookFor::ScopeDecl {
            let has_brace = self
                .scan
                .find_last_paren(&self.scan.line(cursor_lnum), b'{', b'}');
            if has_brace && let Some(trypos) = self.scan.find_start_brace() {
                self.resume_at(trypos.lnum);
            }
            return Step::Again;
        }

        // Ignore jump labels with nothing after them.
        if !self.scan.rules.amounts.js && self.scan.is_jump_label() {
            let cursor_lnum = self.scan.cursor.lnum;
            let text = self.scan.line(cursor_lnum);
            let nothing_after = self
                .scan
                .rules
                .after_label(&text)
                .is_none_or(|after| self.scan.rules.only_comment_left(&text, after));
            drop(text);
            if nothing_after {
                return Step::Again;
            }
        }

        // Ignore #defines, comments and empty lines.  The chain stays whole:
        // `preproc_start` may move the cursor's line number on before the
        // text is read.
        let skipped = self.scan.skip_preproc(&mut self.amount) || {
            let cursor_lnum = self.scan.cursor.lnum;
            self.scan
                .rules
                .only_comment_left(&self.scan.line(cursor_lnum), 0)
        };
        if skipped {
            return Step::Again;
        }

        // The start of a C++ base-class declaration or constructor
        // initialisation?
        let mut is_baseclass = false;
        if self.lookfor != LookFor::Terminated && self.scan.rules.amounts.base_class > 0 {
            is_baseclass = self.scan.in_base_class_list(&mut self.cache);
        }
        if is_baseclass {
            if self.lookfor == LookFor::Unterminated {
                self.continuation();
            } else if self.line.starts_with(b'{') {
                // Need to find the start of the declaration.
                self.lookfor = LookFor::Unterminated;
                self.ind_continuation = 0;
                return Step::Again;
            } else {
                self.amount = self.scan.base_class_amount(self.cache.lpos.col.get());
            }
            return Step::Done;
        }
        if self.lookfor == LookFor::BaseClass {
            // Only interested in whether there is a base-class
            // declaration or initialisation before the opening brace.
            let cursor_lnum = self.scan.cursor.lnum;
            return if self
                .scan
                .rules
                .terminator(&self.scan.line(cursor_lnum), 0, true, false)
                != 0
            {
                Step::Done
            } else {
                Step::Again
            };
        }

        // What happens next depends on the line being terminated.  A ','
        // only terminates if there is another unterminated statement
        // behind it:
        //   123,
        //   sizeof
        //      here
        let cursor_lnum = self.scan.cursor.lnum;
        let terminated = self
            .scan
            .rules
            .terminator(&self.scan.line(cursor_lnum), 0, false, true);

        if self.js_cur_has_key {
            self.js_cur_has_key = false; // only check the first line
            if self.scan.rules.amounts.js && terminated == b',' {
                // Inside a Javascript object:
                //   key: something,  <- align with this
                //   key: something
                // or:
                //   key: something +  <- align with this
                //       something,
                //   key: something
                self.lookfor = LookFor::JsKey;
            }
        }
        if self.lookfor == LookFor::JsKey
            && self.scan.rules.has_js_key(&self.scan.line(cursor_lnum), 0)
        {
            self.amount = self.scan.indent_here();
            return Step::Done;
        }
        if self.lookfor == LookFor::Comma {
            if self.brace.lnum >= self.scan.cursor.lnum {
                return Step::Done;
            }
            if terminated == b',' {
                // The line below is the one that starts a (possibly
                // broken) line ending in a comma.
                return Step::Done;
            }
            self.amount = self.scan.indent_here();
            if self.scan.cursor.lnum - 1 == self.ourscope {
                // The line above starts the scope, so this line is the
                // one that starts the comma-terminated line.
                return Step::Done;
            }
        }

        if terminated == 0 || (self.lookfor != LookFor::Unterminated && terminated == b',') {
            self.on_unterminated(terminated)
        } else if self.scan.ends_a_do_while(terminated) {
            self.on_while_of_do_end()
        } else {
            self.on_terminated()
        }
    }

    /// The line is a `case`/`default` label or a scope declaration.
    fn on_label(&mut self, iscase: bool) -> Step {
        // Only a cpp base class is still of interest.
        if self.lookfor == LookFor::BaseClass {
            return Step::Done;
        }
        // Looking for a "do", labels are not interesting.
        if self.whilelevel > 0 {
            return Step::Again;
        }

        //  case xx:
        //      c = 99 +        <- this indent plus continuation
        // ->          here;
        if self.lookfor == LookFor::Unterminated || self.lookfor == LookFor::EnumOrInit {
            self.continuation();
            return Step::Done;
        }

        // case xx: <- line up with this case
        //     x = 333;
        // case yy:
        if (iscase && self.lookfor == LookFor::Case)
            || (iscase && self.lookfor_break)
            || (!iscase && self.lookfor == LookFor::ScopeDecl)
        {
            // Check that this label is not for another switch().
            let brace = self.scan.find_start_brace();
            if brace.is_none_or(|trypos| trypos.lnum == self.ourscope) {
                self.amount = self.scan.indent_here();
                return Step::Done;
            }
            return Step::Again;
        }

        let n = self.scan.indent_after_label(self.scan.cursor.lnum);

        //   case xx: if (cond)         <- line up with this if
        //                y = y + 1;
        // ->         s = 99;
        //
        //   case xx:
        //       if (cond)          <- line up with this line
        //           y = y + 1;
        // ->    s = 99;
        if self.lookfor == LookFor::Terminated {
            if n != 0 {
                self.amount = n;
            }
            if !self.lookfor_break {
                return Step::Done;
            }
        }

        //   case xx: x = x + 1;        <- line up with this x
        // ->         y = y + 1;
        //
        //   case xx: if (cond)         <- line up with this if
        // ->              y = y + 1;
        if n != 0 {
            self.amount = n;
            let cursor_lnum = self.scan.cursor.lnum;
            let text = self.scan.line(cursor_lnum);
            let cinword = self
                .scan
                .rules
                .after_label(&text)
                .is_some_and(|after| self.scan.rules.starts_with_keyword(&text[after..]));
            drop(text);
            if cinword {
                self.amount += if self.line.starts_with(b'{') {
                    self.scan.rules.amounts.open_extra
                } else {
                    self.scan.rules.amounts.level + self.scan.rules.amounts.no_brace
                };
            }
            return Step::Done;
        }

        // Try to get the indent of a statement before the label.  If
        // nothing is found, line up relative to the label.
        //      break;              <- may line up with this line
        //   case xx:
        // ->   y = 1;
        self.scope_amount = self.scan.indent_here()
            + if iscase {
                self.scan.rules.amounts.case_code
            } else {
                self.scan.rules.amounts.scope_decl_code
            };
        self.lookfor = if self.scan.rules.amounts.case_break {
            LookFor::NoBreak
        } else {
            LookFor::Any
        };
        Step::Again
    }

    /// The line is after a `while (cond);` -- ignore everything until the
    /// matching `do`.
    fn on_while_of_do_end(&mut self) -> Step {
        // An unterminated line after a `while ();` lines up with the last
        // one:
        //      while (cond);
        //      100 +               <- line up with this one
        // ->           here;
        if self.lookfor == LookFor::Unterminated || self.lookfor == LookFor::EnumOrInit {
            self.continuation();
            return Step::Done;
        }
        if self.whilelevel == 0 {
            self.lookfor = LookFor::Terminated;
            self.amount = self.scan.indent_here();
            if self.line.starts_with(b'{') {
                self.amount += self.scan.rules.amounts.open_extra;
            }
        }
        self.whilelevel += 1;
        Step::Again
    }

    /// The line is a terminated "normal" statement.
    fn on_terminated(&mut self) -> Step {
        let cursor_lnum = self.scan.cursor.lnum;
        let (isbreak, isdo) = {
            let l = self.scan.line(cursor_lnum);
            (
                // Skip a lone `break` before a switch label: it may be lined
                // up with the label ('cinoptions' `b`).
                self.lookfor == LookFor::NoBreak && self.scan.rules.is_break(&l, white(&l)),
                // Handle a "do {" line.
                self.whilelevel > 0 && self.scan.rules.is_do(&l, self.scan.rules.code_at(&l, 0)),
            )
        };
        if isbreak {
            self.lookfor = LookFor::Any;
            return Step::Again;
        }
        if isdo {
            self.amount = self.scan.indent_here();
            self.whilelevel -= 1;
            return Step::Again;
        }

        // A terminated line above an unterminated one: add the amount for
        // a continuation line.
        //   x = 1;
        //   y = foo +
        // ->       here;
        if self.lookfor == LookFor::Unterminated || self.lookfor == LookFor::EnumOrInit {
            self.continuation();
            return Step::Done;
        }

        // A terminated line above a terminated one, or an "if" line: use
        // the amount of the line below us.
        //   x = 1;                         x = 1;
        //   if (asdf)                  y = 2;
        //       while (asdf)         ->here;
        //          here;
        // ->foo;
        if self.lookfor == LookFor::Terminated {
            if !self.lookfor_break && self.whilelevel == 0 {
                return Step::Done;
            }
            return Step::Again;
        }

        // The first line above the one being indented is terminated.  To
        // know what to do, look further back for another terminated line.
        self.walk_back_over_terminated()
    }

    /// Upstream's `term_again`: step from a terminated line onto whatever
    /// encloses it, repeating while that is another block's end.
    fn walk_back_over_terminated(&mut self) -> Step {
        loop {
            // Position on the rightmost paren so that matching it takes
            // us to the start of the line.  Helps for:
            //     func(asdr,
            //              asdfasdf);
            //     here;
            let cursor_lnum = self.scan.cursor.lnum;
            if self
                .scan
                .find_last_paren(&self.scan.line(cursor_lnum), b'(', b')')
            {
                let trypos = self
                    .scan
                    .find_match_paren(self.scan.rules.amounts.max_paren_lines);
                if let Some(trypos) = trypos {
                    // Check whether we are on a case label now; that is
                    // handled above.
                    //         case xx:  if ( asdf &&
                    //                          asdf)
                    self.scan.cursor = trypos;
                    let labelled = {
                        let l = self.scan.line(trypos.lnum);
                        self.scan.rules.is_case_label(&l, 0, false)
                            || self.scan.rules.is_scope_decl(&l, 0)
                    };
                    if labelled {
                        // Look at this line again.
                        self.resume_at(self.scan.cursor.lnum);
                        return Step::Again;
                    }
                }
            }

            // When aligning with the case statement, do not align with a
            // statement after it.
            //  case 1: {   <-- do not use this { position
            //        stat;
            //  }
            //  case 2:
            //        stat;
            // }
            let cursor_lnum = self.scan.cursor.lnum;
            let iscase = self.scan.rules.amounts.keep_case_label
                && self
                    .scan
                    .rules
                    .is_case_label(&self.scan.line(cursor_lnum), 0, false);

            // The indent of the current line, ignoring any jump label.
            let (amount, at) = self.scan.skip_label(cursor_lnum);
            self.amount = amount;
            if self.line.starts_with(b'{') {
                self.amount += self.scan.rules.amounts.open_extra;
            }
            // See the remark above: only add `open_extra` when the
            // line does not itself start with a '{'.
            let (opens_brace, is_else_line) = {
                let l = self.scan.line(cursor_lnum);
                let at = white_from(&l, at);
                let out = (
                    byte_at(&l, at) == b'{',
                    byte_at(&l, at) != b'}' && self.scan.rules.is_else(&l, at),
                );
                drop(l);
                out
            };
            if opens_brace {
                self.amount -= self.scan.rules.amounts.open_extra;
            }
            self.lookfor = if iscase {
                LookFor::Any
            } else {
                LookFor::Terminated
            };

            // A terminated line starting with "else" needs the scope of
            // *that* else, so skip to the matching "if".  With
            // `whilelevel != 0` keep looking for a "do {" instead.
            if self.lookfor == LookFor::Terminated && is_else_line && self.whilelevel == 0 {
                let unmatched = self
                    .scan
                    .find_start_brace()
                    .is_none_or(|pos| !self.scan.find_match(LookFor::If, pos.lnum));
                if unmatched {
                    return Step::Done;
                }
                return Step::Again;
            }

            // At the end of a block: skip to the start of that block.  The
            // borrow ends with the statement; the hunt runs only when a
            // brace was found.
            let cursor_lnum = self.scan.cursor.lnum;
            let has_brace = self
                .scan
                .find_last_paren(&self.scan.line(cursor_lnum), b'{', b'}');
            if has_brace && let Some(trypos) = self.scan.find_start_brace() {
                self.scan.cursor = trypos;
                // If not "else {", check for terminated again; but
                // skip the block for "} else {".
                let term_again = {
                    let l = self.scan.line(trypos.lnum);
                    let at = self.scan.rules.code_at(&l, 0);
                    let out = byte_at(&l, at) == b'}' || !self.scan.rules.is_else(&l, at);
                    drop(l);
                    out
                };
                if term_again {
                    continue;
                }
                // Look at this line again.
                self.resume_at(self.scan.cursor.lnum);
            }
            return Step::Again;
        }
    }

    /// The line is *not* terminated (or ends in a `,` that does not count).
    fn on_unterminated(&mut self, terminated: u8) -> Step {
        let cursor_lnum = self.scan.cursor.lnum;
        let opens_bracket = self.lookfor != LookFor::EnumOrInit && {
            let l = self.scan.line(cursor_lnum);
            // The line holds code -- `only_comment_left` was false -- so
            // upstream's `l[strlen(l) - 1]` is in bounds.
            byte_at(&l, white(&l)) == b'[' || l.last() == Some(&b'[')
        };
        if opens_bracket {
            self.amount += self.ind_continuation;
        }

        // In the middle of a paren thing: go back to the line that starts
        // it, to get the right prevailing indent --
        //     if ( foo &&
        //              bar )
        // Position on the rightmost paren so that matching it takes us to
        // the start of the line, and ignore a match before the block.  The
        // borrow ends with the statement.
        self.scan
            .find_last_paren(&self.scan.line(cursor_lnum), b'(', b')');
        let mut trypos = self
            .scan
            .find_match_paren(self.scan.max_paren_lines_from(&self.line.cur_curpos));
        if let Some(pos) = trypos
            && (pos.lnum < self.brace.lnum
                || (pos.lnum == self.brace.lnum && pos.col < self.brace.col))
        {
            trypos = None;
        }

        // Looking for a ',' means matching braces count too.
        if trypos.is_none() && terminated == b',' {
            let cursor_lnum = self.scan.cursor.lnum;
            // The hunt runs only when a brace was found.
            if self
                .scan
                .find_last_paren(&self.scan.line(cursor_lnum), b'{', b'}')
            {
                trypos = self.scan.find_start_brace();
            }
        }

        if let Some(trypos) = trypos {
            // Check whether we are on a case label now; that is handled
            // above.
            //     case xx:  if ( asdf &&
            //                        asdf)
            self.scan.cursor = trypos;
            let labelled = {
                let l = self.scan.line(trypos.lnum);
                self.scan.rules.is_case_label(&l, 0, false) || self.scan.rules.is_scope_decl(&l, 0)
            };
            if labelled {
                // Look at this line again.
                self.resume_at(self.scan.cursor.lnum);
                return Step::Again;
            }
        }

        // Skip over continuation lines to find the one to take the indent
        // from --
        //     char *usethis = "bla\
        //               bla",
        //          here;
        if terminated == b',' {
            while self.scan.cursor.lnum > LineNr::ONE {
                // `lnum - 1` is at least 1, so it is a line of the buffer.
                let above = self.scan.cursor.lnum - 1;
                if !ends_in_backslash(&self.scan.line(above)) {
                    break;
                }
                self.scan.cursor.lnum -= 1;
                self.scan.cursor.col = ColNr::ZERO;
            }
        }

        // The indent and the offset of the current line's text, ignoring
        // any jump label.
        let cursor_lnum = self.scan.cursor.lnum;
        let at = if self.scan.rules.amounts.js {
            self.cur_amount = self.scan.indent_here();
            0
        } else {
            let (amount, label_end) = self.scan.skip_label(cursor_lnum);
            self.cur_amount = amount;
            label_end
        };

        // Just above the line being indented and it starts with a '{':
        // line up with this line.
        //          while (not)
        // ->       {
        //          }
        if terminated != b',' && self.lookfor != LookFor::Terminated && self.line.starts_with(b'{')
        {
            self.amount = self.cur_amount;
            // Only add `open_extra` when the line does not itself
            // start with a '{', which must have a match on the same line
            // (the same scope).  Probably:
            //        { 1, 2 },
            // ->     { 3, 4 }
            let opens_brace = {
                let l = self.scan.line(cursor_lnum);
                byte_at(&l, white_from(&l, at)) == b'{'
            };
            if !opens_brace {
                self.amount += self.scan.rules.amounts.open_extra;
            }
            if self.scan.rules.amounts.base_class != 0 && !self.scan.rules.amounts.js {
                // Have to look back for a cpp base-class declaration or
                // initialisation.
                self.lookfor = LookFor::BaseClass;
                return Step::Again;
            }
            return Step::Done;
        }

        // After an "if", "while", etc.  Also allow "   } else".
        let cinword = {
            let l = self.scan.line(cursor_lnum);
            (self.scan.rules.starts_with_keyword(&l[at.min(l.len())..]))
                || self.scan.rules.is_else(&l, white_from(&l, at))
        };
        if cinword {
            self.after_cinword()
        } else {
            self.after_plain_unterminated(terminated)
        }
    }

    /// The unterminated line above is an `if`/`while`/`for`/`else`.
    fn after_cinword(&mut self) -> Step {
        // An unterminated line after an `if ()` lines up with the last
        // one:
        //   if (cond)
        //             100 +
        // ->              here;
        if self.lookfor == LookFor::Unterminated || self.lookfor == LookFor::EnumOrInit {
            self.continuation();
            return Step::Done;
        }

        // Just above the line being indented: finished.
        //            while (not)
        // ->             here;
        // Otherwise this indent is usable once the line before it is
        // terminated:
        //        yyy;
        //        if (stat)
        //            while (not)
        //                xxx;
        // ->     here;
        self.amount = self.cur_amount;
        if self.line.starts_with(b'{') {
            self.amount += self.scan.rules.amounts.open_extra;
        }
        if self.lookfor != LookFor::Terminated {
            self.amount += self.scan.rules.amounts.level + self.scan.rules.amounts.no_brace;
            return Step::Done;
        }

        // Expecting the `while ()` after a `do`: line up with the
        // `while()`.
        //     do
        //            x = 1;
        // ->  here
        let cursor_lnum = self.scan.cursor.lnum;
        let (isdo, is_else_line, at) = {
            let l = self.scan.line(cursor_lnum);
            let at = white(&l);
            let out = (
                self.scan.rules.is_do(&l, at),
                self.scan.rules.is_else(&l, at) && byte_at(&l, at) == b'}',
                at,
            );
            drop(l);
            out
        };
        if isdo {
            if self.whilelevel == 0 {
                return Step::Done;
            }
            self.whilelevel -= 1;
        }

        // Searching for a terminated line: do not use the one between the
        // "if" and the matching "else"; use the scope of *this* "else".
        // With `whilelevel != 0` keep looking for a "do {".
        let iselse = { self.scan.rules.is_else(&self.scan.line(cursor_lnum), at) };
        if iselse && self.whilelevel == 0 {
            // For "} else", find the opening brace of the enclosing
            // scope, not the one from "if () {".
            if is_else_line {
                self.scan.cursor.col = ColNr::try_from(at).unwrap_or(ColNr::MAX - 1) + 1;
            }
            let unmatched = self
                .scan
                .find_start_brace()
                .is_none_or(|pos| !self.scan.find_match(LookFor::If, pos.lnum));
            if unmatched {
                return Step::Done;
            }
        }
        Step::Again
    }

    /// The unterminated line above is an ordinary statement.
    fn after_plain_unterminated(&mut self, terminated: u8) -> Step {
        // Two unterminated lines in a row: line up with the last one.
        //   c = 99 +
        //            100 +
        // ->         here;
        if self.lookfor == LookFor::Unterminated {
            // A line ending in a comma gets extra indent.
            if terminated == b',' {
                self.amount += self.ind_continuation;
            }
            return Step::Done;
        }

        if self.lookfor == LookFor::EnumOrInit {
            // Two lines ending in ',': line up with the lowest -- but
            // check for a cpp base-class declaration first, if this is an
            // opening brace or we are only looking for enums.
            if terminated == b',' {
                if self.scan.rules.amounts.base_class == 0 {
                    return Step::Done;
                }
                self.lookfor = LookFor::BaseClass;
                return Step::Again;
            }
            // Ignore unterminated lines in between, but reduce indent.
            self.amount = self.amount.min(self.cur_amount);
            return Step::Again;
        }

        // The first unterminated line in a row: this line may be what to
        // line up with, so remember its indent.
        //          100 +
        // ->       here;
        let cursor_lnum = self.scan.cursor.lnum;
        self.amount = self.cur_amount;

        let ends_in_bracket = self.scan.rules.amounts.js && terminated == b',' && {
            let l = self.scan.line(cursor_lnum);
            // Upstream reads `l[strlen(l) - 2]`, the byte before the last.
            byte_at(&l, white(&l)) == b']' || l.len().checked_sub(2).is_some_and(|i| l[i] == b']')
        };
        if ends_in_bracket {
            return Step::Done;
        }

        // If the previous line ends in ',', decide whether we are in an
        // initialisation or an enum --
        //     struct xxx =
        //     {
        //          sizeof a,
        //          124 };
        // -- or in an ordinary continuation line.  Only when no other
        // statement has been found yet.
        if self.lookfor == LookFor::Initial && terminated == b',' {
            if !self.scan.rules.amounts.js {
                self.lookfor = LookFor::EnumOrInit;
                self.cont_amount = self.scan.first_id_amount();
                return Step::Again;
            }
            // Javascript: search for a line ending in a comma and line up
            // with the line below it (which may be this one).
            //     some = [
            //         1,     <- line up here
            //         2,
            //     some = [
            //         3 +    <- line up here
            //           4 *
            //            5,
            //         6,
            let commented = {
                let l = self.scan.line(cursor_lnum);
                starts_comment(&l, white(&l))
            };
            if commented {
                return Step::Done;
            }
            self.lookfor = LookFor::Comma;
            if let Some(trypos) = self
                .scan
                .find_match_char(b'[', self.scan.rules.amounts.max_paren_lines)
            {
                if trypos.lnum == self.scan.cursor.lnum - 1 {
                    // The current line is the first inside [], so line up
                    // with it.
                    return Step::Done;
                }
                self.ourscope = trypos.lnum;
            }
            return Step::Again;
        }

        if self.lookfor == LookFor::Initial && ends_in_backslash(&self.scan.line(cursor_lnum)) {
            self.cont_amount = self.scan.equal_amount(self.scan.cursor.lnum);
        }
        if self.lookfor != LookFor::Terminated
            && self.lookfor != LookFor::JsKey
            && self.lookfor != LookFor::Comma
            && self.raw_string_start != self.scan.cursor.lnum
        {
            self.lookfor = LookFor::Unterminated;
        }
        Step::Again
    }
}
