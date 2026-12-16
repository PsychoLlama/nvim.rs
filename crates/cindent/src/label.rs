//! Indent amounts read off a line rather than computed.
//!
//! [`skip_label`](Scan::skip_label) and [`indent_after_label`](Scan::indent_after_label) answer "how indented is this
//! line, not counting a jump label in front of it"; [`after_label`](Rules::after_label) is the
//! offset of the text past one.  [`first_id_amount`](Scan::first_id_amount) is 'cinoptions' `+`'s
//! continuation base -- the column of the first identifier after a type --
//! and [`equal_amount`](Scan::equal_amount) the column after a trailing `=`, which is what a
//! `\`-continued assignment lines up with.
//!
//! | C | here |
//! | --- | --- |
//! | `cin_first_id_amount` | [`first_id_amount`](Scan::first_id_amount) |
//! | `cin_get_equal_amount` | [`equal_amount`](Scan::equal_amount) |

#![forbid(unsafe_code)]

use super::*;

/// How many bytes of `text` come before the first space or tab.
pub(crate) fn to_white(text: &[u8]) -> usize {
    text.iter().take_while(|&&byte| !is_white(byte)).count()
}

impl Rules<'_> {
    /// The first non-white non-comment character after a `:` label in `line`.
    ///
    /// ```text
    ///    case 234:    a = b;
    ///                 ^
    /// ```
    ///
    /// `::` is C++ scope resolution, and a `:` that opens *another* `case` is not
    /// the end of this label.  `None` when there is nothing after one.
    pub(crate) fn after_label(&self, line: &[u8]) -> Option<usize> {
        let mut at = 0usize;
        while byte_at(line, at) != 0 {
            if byte_at(line, at) == b':' {
                if byte_at(line, at + 1) == b':' {
                    at += 1; // skip over "::" for C++
                } else if !self.is_case_label(line, at + 1, false) {
                    break;
                }
            } else if byte_at(line, at) == b'\''
                && byte_at(line, at + 1) != 0
                && byte_at(line, at + 2) == b'\''
            {
                at += 2; // skip over 'x'
            }
            at += 1;
        }
        if byte_at(line, at) == 0 {
            return None;
        }
        let at = self.code_at(line, at + 1);
        (byte_at(line, at) != 0).then_some(at)
    }
}

impl<'a, T: Text + ?Sized> Scan<'a, T> {
    /// The screen column the code *after* a label on line `lnum` starts at, or 0
    /// when there is nothing after it.
    pub(crate) fn indent_after_label(&self, lnum: LineNr) -> i32 {
        let Some(at) = self.rules.after_label(&self.line(lnum)) else {
            return 0;
        };
        self.text
            .column(lnum, ColNr::try_from(at).unwrap_or(ColNr::MAX))
    }

    /// The indent of line `lnum` ignoring any case or jump label, with the offset
    /// of the text the amount belongs to.
    ///
    /// ```text
    ///   label:     if (asdf && asdfasdf)
    ///              ^
    /// ```
    pub(crate) fn skip_label(&mut self, lnum: LineNr) -> (i32, usize) {
        let cursor_save = self.cursor;
        self.cursor.lnum = lnum;
        // The chain re-enters at `is_jump_label`, so the borrow the two tests in
        // front of it take is dropped before it runs.
        let labelled = {
            let line = self.line(lnum);
            self.rules.is_case_label(&line, 0, false) || self.rules.is_scope_decl(&line, 0)
        } || self.is_jump_label();

        let answer = if labelled {
            let amount = self.indent_after_label(lnum);
            // Upstream falls back to the start of the line when there is nothing
            // after the label, "just in case".
            (
                amount,
                self.rules.after_label(&self.line(lnum)).unwrap_or(0),
            )
        } else {
            (self.indent_here(), 0)
        };

        self.cursor = cursor_save;
        answer
    }

    /// The screen column of the first variable name after a type in a
    /// declaration -- 'cinoptions' `+`'s base for a continued declaration.
    ///
    /// ```text
    ///  int     a,                  the column of "a"
    ///  static struct foo    b,     the column of "b"
    ///  enum bla    c,              the column of "c"
    /// ```
    ///
    /// Zero when the line does not look like a declaration.
    pub(crate) fn first_id_amount(&self) -> i32 {
        let lnum = self.cursor.lnum;
        let line = self.line(lnum);
        let mut at = white(&line);

        // Step over the storage class and the type's first word, so that the
        // identifier the answer is about is what `at` ends on.
        let mut len = to_white(&line[at..]);
        if len == 6 && line[at..].starts_with(b"static") {
            at += 6;
            at += white(&line[at..]);
            len = to_white(&line[at..]);
        }
        let word = &line[at..];
        if len == 6 && word.starts_with(b"struct") {
            at += 6;
            at += white(&line[at..]);
        } else if len == 4 && word.starts_with(b"enum") {
            at += 4;
            at += white(&line[at..]);
        } else if (len == 8 && word.starts_with(b"unsigned"))
            || (len == 6 && word.starts_with(b"signed"))
        {
            // `unsigned`/`signed` only prefixes a type; take the type with it.
            let after = at + len + white(&line[at + len..]);
            let rest = &line[after..];
            let takes_type = [&b"int"[..], b"long", b"short", b"char"]
                .into_iter()
                .any(|kw| rest.starts_with(kw) && is_white(byte_at(rest, kw.len())));
            if takes_type {
                at = after;
            }
        }

        let mut len = 0usize;
        while self.rules.is_ident(byte_at(&line, at + len)) {
            len += 1;
        }
        if len == 0
            || !is_white(byte_at(&line, at + len))
            || self.rules.only_comment_left(&line, at)
        {
            return 0;
        }

        let at = at + len + white(&line[at + len..]);
        drop(line);
        self.text
            .column(lnum, ColNr::try_from(at).unwrap_or(ColNr::MAX))
    }

    /// The screen column of the first non-blank after an `=` on line `lnum`.
    ///
    /// ```text
    ///       char *foo = "here";
    ///                    ^
    /// ```
    ///
    /// Zero when there is no useful `=`, and **-1** when the line *above* `lnum`
    /// ends in a backslash -- the assignment started further up, so this line's
    /// `=` is not the one to line up with.
    pub(crate) fn equal_amount(&self, lnum: LineNr) -> i32 {
        if lnum > LineNr::ONE && ends_in_backslash(&self.line(lnum - 1)) {
            return -1;
        }

        let line = self.line(lnum);
        let mut at = 0usize;
        while byte_at(&line, at) != 0 && !b"=;{}\"'".contains(&byte_at(&line, at)) {
            if starts_comment(&line, at) {
                at = self.rules.code_at(&line, at);
            } else {
                at += 1;
            }
        }
        if byte_at(&line, at) != b'=' {
            return 0;
        }

        let mut at = at + 1;
        at += white(&line[at.min(line.len())..]);
        if self.rules.only_comment_left(&line, at) {
            return 0;
        }
        if byte_at(&line, at) == b'"' {
            at += 1; // nice alignment for continued strings
        }
        drop(line);
        self.text
            .column(lnum, ColNr::try_from(at).unwrap_or(ColNr::MAX))
    }
}
