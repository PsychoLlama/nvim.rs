//! The C++ shapes: `namespace`, `extern "C"` and a base-class list.
//!
//! Three 'cinoptions' letters live here.  `N` (`namespace`) and `E`
//! (`extern_c`) are the two block openers whose contents upstream
//! does not want indented, and both are recognised from the *opening* line.
//! `k` (`base_class`) is the harder one: [`in_base_class_list`](Scan::in_base_class_list)
//! decides whether a line is inside a constructor's initialiser list or a
//! class's base clause, which needs a scan back to the `class`/`:` that
//! started it -- so it caches its answer in the [`BaseClassCache`] its
//! caller owns.
//!
//! | C | here |
//! | --- | --- |
//! | `cin_is_cpp_namespace` | [`opens_namespace`](Rules::opens_namespace) |
//! | `cin_is_cpp_extern_c` | [`opens_extern_c`](Rules::opens_extern_c) |
//! | `in_base_class_list` | [`in_base_class_list`](Scan::in_base_class_list) |

#![forbid(unsafe_code)]

use super::*;

/// What [`Scan::in_base_class_list`] found, for the lines above it.
#[derive(Debug)]
pub(crate) struct BaseClassCache {
    /// Whether there is a base class list.
    pub found: bool,
    /// Where it starts; the column is 0 when the line after is to be
    /// indented from its own start.
    pub lpos: LPos,
}

impl Rules<'_> {
    /// Whether `line[at..]` opens a `namespace` block -- 'cinoptions' `N`.
    ///
    /// `inline` and `export` may precede it in any order, and the name may be a
    /// C++17 nested one (`a::b::c`), but *two* names in a row is not a namespace
    /// declaration: that is what `has_name`/`has_name_start` are tracking.
    pub(crate) fn opens_namespace(&self, line: &[u8], at: usize) -> bool {
        let mut at = self.code_at(line, at);
        let mut has_name = false;
        let mut has_name_start = false;

        // Skip over "inline" and "export" in any order.
        loop {
            let tail = &line[at.min(line.len())..];
            if !(tail.starts_with(b"inline") || tail.starts_with(b"export"))
                || self.is_word(byte_at(line, at + 6))
            {
                break;
            }
            at += 6;
            at = self.code_at(line, white_from(line, at));
        }

        if !line[at.min(line.len())..].starts_with(b"namespace")
            || self.is_word(byte_at(line, at + 9))
        {
            return false;
        }
        at += 9;
        let mut at = self.code_at(line, white_from(line, at));

        loop {
            let c = byte_at(line, at);
            if c == 0 {
                break;
            }
            if is_white(c) {
                has_name = true; // found the end of a name
                at = self.code_at(line, white_from(line, at));
            } else if c == b'{' {
                break;
            } else if self.is_word(c) {
                if has_name {
                    return false; // a word character after a finished name
                }
                has_name_start = true;
                at += 1;
            } else if c == b':'
                && byte_at(line, at + 1) == b':'
                && self.is_word(byte_at(line, at + 2))
            {
                if !has_name_start || has_name {
                    return false;
                }
                at += 3; // C++17 nested namespace
            } else {
                return false;
            }
        }
        true
    }

    /// Whether `line[at..]` opens an `extern "C"` or `extern "C++"` linkage block
    /// -- 'cinoptions' `E`.
    pub(crate) fn opens_extern_c(&self, line: &[u8], at: usize) -> bool {
        let at = self.code_at(line, at);
        if !line[at.min(line.len())..].starts_with(b"extern") || self.is_word(byte_at(line, at + 6))
        {
            return false;
        }
        let at = at + 6;
        let mut at = self.code_at(line, white_from(line, at));

        let mut has_string_literal = false;
        loop {
            let c = byte_at(line, at);
            if c == 0 {
                break;
            }
            let tail = &line[at.min(line.len())..];
            if is_white(c) {
                at = self.code_at(line, at + white(tail));
            } else if c == b'{' {
                break;
            } else if let Some(lang) = [&b"\"C\""[..], &b"\"C++\""[..]]
                .into_iter()
                .find(|lang| tail.starts_with(lang))
            {
                if has_string_literal {
                    return false; // only one linkage string
                }
                has_string_literal = true;
                at += lang.len();
            } else {
                return false;
            }
        }
        has_string_literal
    }
}

impl<'a, T: Text + ?Sized> Scan<'a, T> {
    /// Whether the cursor's line is inside a C++ base-class list or a
    /// constructor's initialiser list -- 'cinoptions' `k`.
    ///
    /// ```text
    /// class MyClass :
    ///      baseClass               <-- here
    /// class MyClass : public baseClass,
    ///      anotherBaseClass        <-- here
    /// MyClass::MyClass(...) :
    ///      baseClass(...)          <-- here (constructor-initialization)
    /// ```
    ///
    /// This is a lot of guessing -- `cond ? func() : foo` is the shape it must
    /// not mistake for one -- so it first walks back to a line it can trust as a
    /// statement boundary (`#`, empty, ending in `;`, or holding a brace) and
    /// then scans *forward* from there to the cursor, tracking whether it has
    /// seen a `class`/`struct` or a `)` that a following `:` would belong to.
    ///
    /// `cached` holds the answer and the column to line up with; the scan is
    /// re-run only once the cursor has moved above the line it was computed for,
    /// which is exactly how the backwards scan in `engine` walks.
    pub(crate) fn in_base_class_list(&self, cached: &mut BaseClassCache) -> bool {
        let mut lnum = self.cursor.lnum;
        if cached.lpos.lnum <= lnum {
            return cached.found; // use the cached result
        }
        cached.lpos.col = ColNr::ZERO;

        {
            let line = self.line(lnum);
            let at = white(&line);
            if byte_at(&line, at) == b'#' {
                return false; // skip #define FOO x ? (x) : x
            }
            if self.rules.only_comment_left(&line, at) {
                return false;
            }
            drop(line);
        }

        let mut cpp_base_class = false;
        let mut lookfor_ctor_init = false;
        let mut class_or_struct = false;

        // Walk back to a line starting with '#', empty, ending in ';' or
        // holding a '{' or '}', and start below it.  That handles:
        //    a = cond ?
        //          func() :
        //               asdf;
        //    Foo::Foo (int one, int two)
        //            : something(4),
        //            somethingelse(3)
        //    {}
        while lnum > LineNr::ONE {
            let line = self.line(lnum - 1);
            let mut at = white(&line);
            let stop = if byte_at(&line, at) == b'#' || byte_at(&line, at) == 0 {
                true
            } else {
                while byte_at(&line, at) != 0 {
                    at = self.rules.code_at(&line, at);
                    if byte_at(&line, at) == b'{'
                        || byte_at(&line, at) == b'}'
                        || (byte_at(&line, at) == b';'
                            && self.rules.only_comment_left(&line, at + 1))
                    {
                        break;
                    }
                    if byte_at(&line, at) != 0 {
                        at += 1;
                    }
                }
                byte_at(&line, at) != 0
            };
            drop(line);
            if stop {
                break;
            }
            lnum -= 1;
        }

        cached.lpos.lnum = lnum;
        let mut at = 0usize;
        loop {
            let line = self.line(lnum);
            // Whether the next line is wanted too.
            let more = loop {
                if byte_at(&line, at) == 0 {
                    if lnum == self.cursor.lnum {
                        break false;
                    }
                    lnum += 1; // continue into the cursor's line
                    at = 0;
                    break true;
                }
                if at == 0 {
                    // Do not recognise "case (foo):" as a base class.
                    if self.rules.is_case_label(&line, 0, false) {
                        break false;
                    }
                    at = self.rules.code_at(&line, 0);
                    if byte_at(&line, at) == 0 {
                        continue;
                    }
                }

                // Past the test above, `at` is never on the line's end, so
                // `at + 1` is at worst one past it -- which is what every step
                // below rests on.
                let c = byte_at(&line, at);
                if c == b'"' || (c == b'R' && byte_at(&line, at + 1) == b'"') {
                    at = string_end_at(&line, at) + 1;
                } else if c == b':' {
                    if byte_at(&line, at + 1) == b':' {
                        // A double colon: no longer a constructor initialisation.
                        lookfor_ctor_init = false;
                        at = self.rules.code_at(&line, at + 2);
                    } else {
                        if lookfor_ctor_init || class_or_struct {
                            // The start of a base-class declaration or of a
                            // constructor initialisation.
                            cpp_base_class = true;
                            lookfor_ctor_init = false;
                            class_or_struct = false;
                            cached.lpos.col = ColNr::ZERO;
                        }
                        at = self.rules.code_at(&line, at + 1);
                    }
                } else if let Some(word) = [&b"class"[..], &b"struct"[..]]
                    .into_iter()
                    .find(|word| self.rules.starts_with_word(&line, at, word))
                {
                    class_or_struct = true;
                    lookfor_ctor_init = false;
                    at = self.rules.code_at(&line, at + word.len());
                } else {
                    if c == b'{' || c == b'}' || c == b';' {
                        cpp_base_class = false;
                        lookfor_ctor_init = false;
                        class_or_struct = false;
                    } else if c == b')' {
                        // "):" is assumed to be a constructor initialisation.
                        class_or_struct = false;
                        lookfor_ctor_init = true;
                    } else if c == b'?' {
                        // Do not see the '() :' after a '?' as a constructor init.
                        return false;
                    } else if !self.rules.is_ident(c) {
                        // Not an identifier: we are wrong.
                        class_or_struct = false;
                        lookfor_ctor_init = false;
                    } else if cached.lpos.col == ColNr::ZERO {
                        lookfor_ctor_init = false;
                        // The first statement starts here; line up with it.
                        if cpp_base_class {
                            cached.lpos.col = ColNr::try_from(at).unwrap_or(ColNr::MAX);
                        }
                    }

                    // When the line ends in a comma, do not align with it.
                    if lnum == self.cursor.lnum
                        && c == b','
                        && self.rules.only_comment_left(&line, at + 1)
                    {
                        cached.lpos.col = ColNr::ZERO;
                    }
                    at = self.rules.code_at(&line, at + 1);
                }
            };
            drop(line);
            if !more {
                break;
            }
        }

        cached.found = cpp_base_class;
        if cpp_base_class {
            cached.lpos.lnum = lnum;
        }
        cpp_base_class
    }

    /// The indent for a line inside a base-class or initialiser list, given the
    /// column [`in_base_class_list`](Scan::in_base_class_list) chose (0 meaning "nothing to line up with").
    pub(crate) fn base_class_amount(&mut self, col: i32) -> i32 {
        let mut amount = if col == 0 {
            let mut amount = self.indent_here();
            let cursor_lnum = self.cursor.lnum;
            let has_paren = self.find_last_paren(&self.line(cursor_lnum), b'(', b')');
            if let Some(trypos) = has_paren
                .then(|| self.find_match_paren(self.rules.amounts.max_paren_lines))
                .flatten()
            {
                amount = self.text.indent(trypos.lnum);
            }
            let cursor_lnum = self.cursor.lnum;
            if !self.rules.ends_in(&self.line(cursor_lnum), 0, b",") {
                amount += self.rules.amounts.base_class;
            }
            amount
        } else {
            self.text.column(self.cursor.lnum, ColNr::new(col))
        };
        if amount < self.rules.amounts.base_class {
            amount = self.rules.amounts.base_class;
        }
        amount
    }
}
