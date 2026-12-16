//! Where a comment or a string starts, and how to step over one.
//!
//! Every recogniser in this family has to answer over *code*, so each one
//! opens by calling [`cin_skipcomment`], and the ones that walk a whole line
//! call [`skip_string`] too.  The `find_start_*` half is the other direction:
//! given the cursor, `findmatchlimit` backwards for the `/*` or the
//! `R"delim(` that encloses it, bounded by 'cinoptions' `*N`
//! (`b_ind_maxcomment`).  [`ind_find_start_comment_or_raw_string`] is the pair asked at once --
//! Comment Or Raw String -- and answers whichever starts later.
//!
//! Everything here is written over `&[u8]` and answers a byte *offset* into
//! the line it was given, so it is ordinary safe code with tests.  The C
//! names, for anyone reading upstream beside this:
//!
//! | C | here |
//! | --- | --- |
//! | `cin_skipcomment` | [`code_at`] |
//! | `skip_string` | [`string_end_at`] |
//! | `cin_skip_comment_and_string` | [`code_or_string_at`] |
//! | `cin_nocode` | [`only_comment_left`] |
//! | `cin_iscomment` | [`starts_comment`] |
//! | `cin_islinecomment` | [`starts_line_comment`] |

#![forbid(unsafe_code)]

use super::*;
use crate::winlayer::{Buf, Win};
use core::ffi::c_int;

/// Where the comment enclosing the cursor starts, bounded by 'cinoptions'
/// `*N`.
pub(crate) fn ind_find_start_comment() -> Option<Pos> {
    find_start_comment(Buf::current().b_ind_maxcomment())
}

/// Search backwards from the cursor for the `/*` that opens the comment it is
/// inside, giving up `ind_maxcomment` lines back.
///
/// A `/*` that is itself inside a string does not open a comment, so on
/// finding one the search restarts *below* that line -- which is what the
/// shrinking `cur_maxcomment` expresses.
pub fn find_start_comment(ind_maxcomment: c_int) -> Option<Pos> {
    let mut cur_maxcomment = int64_t::from(ind_maxcomment);
    loop {
        let pos = findmatchlimit(
            None,
            Target::Comment { past_others: false },
            &Limits {
                direction: Some(Direction::Backward),
                max_lines: cur_maxcomment,
                ..Limits::default()
            },
        )?;
        // `findmatchlimit` found `pos` in the current buffer, so the cache
        // answers with the line it sits on.
        if !is_pos_in_string(&Lines::current().line(pos.lnum), pos.col) {
            return Some(pos);
        }
        cur_maxcomment = int64_t::from(Win::current().cursor().lnum() - pos.lnum - 1);
        if cur_maxcomment <= 0 {
            return None;
        }
    }
}

/// [`find_start_comment`] for a raw string literal's `R"delim(` instead.
pub(crate) fn find_start_rawstring(ind_maxcomment: c_int) -> Option<Pos> {
    let mut cur_maxcomment = ind_maxcomment;
    loop {
        let pos = findmatchlimit(
            None,
            Target::RawString,
            &Limits {
                direction: Some(Direction::Backward),
                max_lines: int64_t::from(cur_maxcomment),
                ..Limits::default()
            },
        )?;
        // `findmatchlimit` found `pos` in the current buffer, so the cache
        // answers with the line it sits on.
        if !is_pos_in_string(&Lines::current().line(pos.lnum), pos.col) {
            return Some(pos);
        }
        cur_maxcomment = (Win::current().cursor().lnum() - pos.lnum - 1) as c_int;
        if cur_maxcomment <= 0 {
            return None;
        }
    }
}

/// Comment Or Raw String: whichever of the two encloses the cursor.
///
/// If both answer, the later one wins -- the earlier one contains it, so the
/// cursor is really inside the later.  `is_raw` is set to the line number
/// when the answer is a raw string, which is how `get_c_indent` knows not to
/// treat that line as an unterminated statement.
pub(crate) fn ind_find_start_comment_or_raw_string(is_raw: Option<&mut LineNr>) -> Option<Pos> {
    let comment_pos = find_start_comment(Buf::current().b_ind_maxcomment());
    let rs_pos = find_start_rawstring(Buf::current().b_ind_maxcomment());

    let raw_wins = match (comment_pos, rs_pos) {
        (None, _) => true,
        (Some(comment), Some(raw)) => lt(raw, comment),
        (Some(_), None) => false,
    };
    if raw_wins {
        if let Some(is_raw) = is_raw
            && let Some(raw) = rs_pos
        {
            *is_raw = raw.lnum;
        }
        return rs_pos;
    }
    comment_pos
}

/// Whether 'cinoptions' `#N` is on, i.e. a `#` starts a comment.
///
/// `false` where there is no buffer, which is the library test harness and
/// nothing else -- and is also the option's default.
fn hash_comments() -> bool {
    Buf::current_or_none().is_some_and(|buffer| buffer.b_ind_hash_comment() != 0)
}

/// The offset of the first byte of code at or after `at`: white space and C
/// comments -- and, with 'cinoptions' `#N`, Perl/shell `#` comments -- are
/// stepped over.
pub(crate) fn code_at(line: &[u8], at: usize) -> usize {
    code_from(line, at, hash_comments())
}

/// [`code_at`] with the `#` rule spelled out rather than read off the buffer.
///
/// The `#` form requires a space in front of it, so that `$#array` is not
/// read as a comment.
fn code_from(line: &[u8], at: usize, hash_comment: bool) -> usize {
    let mut p = at.min(line.len());
    while byte_at(line, p) != 0 {
        let prev = p;
        while ascii_iswhite(c_int::from(byte_at(line, p))) {
            p += 1;
        }
        // A Perl/shell `#` comment runs to end of line.
        if hash_comment && p != prev && byte_at(line, p) == b'#' {
            return line.len();
        }
        if byte_at(line, p) != b'/' {
            break;
        }
        p += 1;
        if byte_at(line, p) == b'/' {
            // A `//` comment runs to end of line.
            return line.len();
        }
        if byte_at(line, p) != b'*' {
            break;
        }
        p += 1;
        while byte_at(line, p) != 0 {
            if byte_at(line, p) == b'*' && byte_at(line, p + 1) == b'/' {
                p += 2;
                break;
            }
            p += 1;
        }
    }
    p
}

/// Whether there is no code left at `at`: white space and comments are not
/// code.
pub(crate) fn only_comment_left(line: &[u8], at: usize) -> bool {
    code_at(line, at) >= line.len()
}

/// The nearest `//` comment above the cursor, skipping blank lines.
pub(crate) fn find_line_comment() -> Option<Pos> {
    let mut pos = Win::current().w_cursor();
    let mut lines = Lines::current();
    loop {
        pos.lnum -= 1;
        if pos.lnum <= LineNr::ZERO {
            return None;
        }
        let line = lines.line(pos.lnum);
        let col = skip::white(&line);
        if starts_line_comment(&line, col) {
            return Some(pos.with_col(ColNr::try_from(col).unwrap_or(ColNr::MAX)));
        }
        if col < line.len() {
            return None; // code before it: not a comment line
        }
    }
}

/// Step over comments *and* strings together, in either order.
///
/// They interleave: `"string0" /*comment*/ "string1"` is one run, and neither
/// skipper alone gets past it.
pub(crate) fn code_or_string_at(line: &[u8], at: usize) -> usize {
    let mut p = at;
    loop {
        let before = p;
        p = code_at(line, p);
        if p < line.len() {
            p = string_end_at(line, p);
        }
        if p == before {
            return p;
        }
    }
}

/// The start of a C or C++ comment.
pub(crate) fn starts_comment(line: &[u8], at: usize) -> bool {
    byte_at(line, at) == b'/' && matches!(byte_at(line, at + 1), b'*' | b'/')
}

/// The start of a `//` comment.
pub(crate) fn starts_line_comment(line: &[u8], at: usize) -> bool {
    byte_at(line, at) == b'/' && byte_at(line, at + 1) == b'/'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skip_comment(s: &[u8], hash_comment: bool) -> usize {
        code_from(s, 0, hash_comment)
    }

    #[test]
    fn skip_comment_takes_white_space_and_both_comment_forms() {
        assert_eq!(skip_comment(b"  code", false), 2);
        assert_eq!(skip_comment(b"/* c */x", false), 7);
        assert_eq!(skip_comment(b"/* a */ /* b */x", false), 15);
        assert_eq!(skip_comment(b"// c", false), 4);
        // An unterminated /* eats the rest of the line.
        assert_eq!(skip_comment(b"/* c", false), 4);
    }

    #[test]
    fn skip_comment_needs_a_space_before_a_hash() {
        assert_eq!(skip_comment(b" # c", true), 4);
        assert_eq!(skip_comment(b" # c", false), 1);
        // `$#array` has no space in front of the `#`, so it is code.
        assert_eq!(skip_comment(b"$#array", true), 0);
    }
}
