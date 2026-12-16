//! What a line of C (or Lisp) is made of: where a string ends, and where a
//! comment starts.
//!
//! Everything here answers a byte offset into the line it was given. A read
//! past the line's end is a NUL, as if the line were a C string.

#![forbid(unsafe_code)]

use pos::{ColNr, Pos};

use crate::Text;

/// The byte at `at`, a NUL past the end.
#[inline]
pub(crate) fn byte_at(line: &[u8], at: usize) -> u8 {
    line.get(at).copied().unwrap_or(0)
}

/// How many leading bytes of `text` are spaces or tabs.
pub(crate) fn white(text: &[u8]) -> usize {
    text.iter()
        .take_while(|&&byte| matches!(byte, b' ' | b'\t'))
        .count()
}

/// Step over the run of `"string"`s and `'c'` constants starting at
/// `line[at]`, answering the offset upstream's pointer walk ends on.
///
/// Strings concatenate (`"date""time"`), which is why this is a loop, and the
/// walk deliberately ends one byte *past* the closing quote -- upstream's
/// `for (;; p++)` runs its increment on every `continue`.  Ending on the
/// terminator steps back one, so the answer is always a byte of the line.
///
/// `at` at the end of the line therefore answers the byte *before* it.  That
/// is upstream's own arithmetic; do not call this on an empty line, where the
/// answer would have to be negative.
pub fn string_end_at(line: &[u8], at: usize) -> usize {
    let mut p = at;
    loop {
        if byte_at(line, p) == b'\'' {
            // 'c', '\n' or '\000'.
            if byte_at(line, p + 1) == 0 {
                break; // ' at end of line
            }
            let mut i = 2;
            if byte_at(line, p + 1) == b'\\' && byte_at(line, p + 2) != 0 {
                i += 1;
                while byte_at(line, p + i - 1).is_ascii_digit() {
                    i += 1;
                }
            }
            // Check for the trailing '.
            if byte_at(line, p + i - 1) == 0 || byte_at(line, p + i) != b'\'' {
                break;
            }
            p += i;
        } else if byte_at(line, p) == b'"' {
            p += 1;
            while byte_at(line, p) != 0 {
                if byte_at(line, p) == b'\\' && byte_at(line, p + 1) != 0 {
                    p += 1;
                } else if byte_at(line, p) == b'"' {
                    break; // end of string
                }
                p += 1;
            }
            if byte_at(line, p) != b'"' {
                break;
            }
        } else if byte_at(line, p) == b'R' && byte_at(line, p + 1) == b'"' {
            // Raw string: R"[delim](...)[delim]"
            let delim = p + 2;
            let Some(delim_len) = line
                .get(delim..)
                .and_then(|t| t.iter().position(|&b| b == b'('))
            else {
                break;
            };
            p += 3;
            while byte_at(line, p) != 0 {
                if byte_at(line, p) == b')'
                    && line[p + 1..].starts_with(&line[delim..delim + delim_len])
                    && byte_at(line, p + delim_len + 1) == b'"'
                {
                    p += delim_len + 1;
                    break;
                }
                p += 1;
            }
            if byte_at(line, p) != b'"' {
                break;
            }
        } else {
            break; // no string found
        }
        p += 1;
    }
    // Back up off the terminator, as upstream does.
    if byte_at(line, p) == 0 {
        p.saturating_sub(1)
    } else {
        p
    }
}

/// Whether `line[col]` is inside a C string.
pub fn is_pos_in_string(line: &[u8], col: ColNr) -> bool {
    let mut p = 0usize;
    while p < line.len() && ColNr::try_from(p).unwrap_or(ColNr::MAX) < col {
        // `p < line.len()` is upstream's `*p`, so the walk below cannot be
        // the "back up off the terminator" case and `p` strictly grows.
        p = string_end_at(line, p) + 1;
    }
    ColNr::try_from(p).unwrap_or(ColNr::MAX) > col
}

/// The byte column a `//` comment starts at on `line`, if it has one.
///
/// In `lisp` the comment character is `;` instead, and neither a
/// `#\;` nor a `;` inside a string counts.
pub fn line_comment(line: &[u8], lisp: bool) -> Option<usize> {
    // `at` scans from the start; a byte read past the end is the line's own
    // terminator, which stops every test below.
    let mut at = 0usize;
    if lisp {
        // Skip Lispish one-line comments.
        if !line.contains(&b';') {
            return None; // there are no comments
        }
        let mut in_str = false; // inside of a string
        loop {
            let off = line[at..].iter().position(|&b| b == b'"' || b == b';')?;
            at += off;
            if line[at] == b'"' {
                if in_str {
                    if at == 0 || line[at - 1] != b'\\' {
                        in_str = false; // skip an escaped quote
                    }
                } else if at == 0
                    // skip the #\" form
                    || (at >= 2 && line[at - 1] != b'\\' && line[at - 2] != b'#')
                {
                    in_str = true;
                }
            } else if !in_str
                && (at < 2 || (line[at - 1] != b'\\' && line[at - 2] != b'#'))
                && !is_pos_in_string(line, ColNr::from_index(at))
            {
                break; // found!
            }
            at += 1;
        }
    } else {
        // Scan the line once, stepping over strings, char constants and raw
        // strings, rather than asking `is_pos_in_string` about each '/'
        // (which rescans from the start: quadratic on a line of slashes).
        while at < line.len() {
            // Only a quote, an 'R' (raw string) or a '/' can change the
            // answer; `string_end_at` returns any other byte's offset as
            // it is, so the bytes between are skipped in one search.
            at += line[at..]
                .iter()
                .position(|&b| matches!(b, b'\'' | b'"' | b'R' | b'/'))
                .unwrap_or(line.len() - at);
            if at >= line.len() {
                return None;
            }
            at = string_end_at(line, at);
            if at >= line.len() {
                return None;
            }
            // Accept a double '/', unless it is preceded by '*' and
            // followed by '*', because "*//*" ends one comment and
            // starts the next.
            if line[at] == b'/'
                && byte_at(line, at + 1) == b'/'
                && (at == 0 || line[at - 1] != b'*' || byte_at(line, at + 2) != b'*')
            {
                return Some(at);
            }
            at += 1;
        }
        return None;
    }
    Some(at)
}

/// Whether a raw string starting one byte before `startpos` ends
/// between `startpos` and `endpos`.
///
/// The scan reads every line between the two positions, including the one
/// `startpos` is on: a caller must hold none.
pub(crate) fn raw_string_ends<T: Text + ?Sized>(text: &T, startpos: &Pos, endpos: &Pos) -> bool {
    let (start_lnum, start_col) = (startpos.lnum, startpos.col.as_usize());
    let (end_lnum, end_col) = (endpos.lnum, endpos.col.as_usize());
    // The delimiter runs from just after the quote to the '(' -- or, when
    // the line has none, to its end. A copy, because the scan below reads
    // other lines out of the same cache.
    let delim = {
        let linep = text.line(start_lnum);
        let tail = &linep[(start_col + 1).min(linep.len())..];
        let out = tail[..tail.iter().position(|&b| b == b'(').unwrap_or(tail.len())].to_vec();
        drop(linep);
        out
    };

    for lnum in start_lnum.through(end_lnum) {
        let line = text.line(lnum);
        let mut at = if lnum == start_lnum {
            (start_col + 1).min(line.len())
        } else {
            0
        };
        let stop = if lnum == end_lnum {
            end_col.min(line.len())
        } else {
            line.len()
        };
        while at < stop {
            if line[at] == b')'
                && line[at + 1..].starts_with(&delim)
                && byte_at(&line, at + 1 + delim.len()) == b'"'
            {
                return true;
            }
            at += 1;
        }
        drop(line);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skip(s: &str) -> isize {
        // The offset form never answers a negative, so the empty case --
        // upstream's "back up onto the byte before the argument" -- is read
        // off the saturating answer instead.
        if s.is_empty() {
            return -1;
        }
        string_end_at(s.as_bytes(), 0).cast_signed()
    }

    #[test]
    fn skip_string_stops_past_a_closing_quote() {
        // Upstream's loop increment runs on every continue, so the walk ends
        // one byte past the string -- unless that byte is the terminator, in
        // which case it steps back onto the quote.
        assert_eq!(skip("\"abc\" x"), 5);
        assert_eq!(skip("\"abc\""), 4);
        assert_eq!(skip("plain"), 0);
        // The empty tail: upstream steps off the NUL onto the byte *before*
        // the argument.
        assert_eq!(skip(""), -1);
        // From the middle of a line, the answer is an offset into the whole
        // of it: the walk is the same one, only its origin moves.
        assert_eq!(string_end_at(b"x = \"abc\" y", 4), 9);
        // At the end of a line, upstream steps back onto the last byte.
        assert_eq!(string_end_at(b"code", 4), 3);
    }

    #[test]
    fn skip_string_concatenates() {
        assert_eq!(skip("\"date\"\"time\"!"), 12);
    }

    #[test]
    fn skip_string_takes_escapes_and_char_constants() {
        assert_eq!(skip("\"a\\\"b\" "), 6);
        assert_eq!(skip("'c' "), 3);
        assert_eq!(skip("'\\n' "), 4);
        // An *octal* escape is not recognised: upstream's digit scan opens
        // at `i = 3` and then adds one per digit, so it looks for the
        // closing quote one byte past where it is (O-B15-18).  Reproduced.
        assert_eq!(skip("'\\0' "), 0);
        assert_eq!(skip("'\\000' "), 0);
        // No digit count works: the closing quote of `'\\<k digits>'` is at
        // `2 + k` and the scan always looks at `3 + k`.  A non-digit escape
        // is fine, which is what localises the defect to the digit loop.
        assert_eq!(skip("'\\0000' "), 0);
        assert_eq!(skip("'\\\\' "), 4);
        // An unterminated char constant is not one.
        assert_eq!(skip("'abc"), 0);
        assert_eq!(skip("'"), 0);
    }

    #[test]
    fn skip_string_takes_raw_strings() {
        assert_eq!(skip("R\"d(x)d\" "), 8);
        assert_eq!(skip("R\"(x)\" "), 6);
        // No `(` after the delimiter: not a raw string at all.
        assert_eq!(skip("R\"nope"), 0);
        // The closing delimiter never arrives.
        assert_eq!(skip("R\"d(xxx"), 6);
    }

    #[test]
    fn a_line_comment_is_not_in_a_string() {
        assert_eq!(line_comment(b"a; // b", false), Some(3));
        assert_eq!(line_comment(b"\"//\" // b", false), Some(5));
        assert_eq!(line_comment(b"/* a *//* b */", false), None);
        assert_eq!(line_comment(b"(a) ; b", true), Some(4));
        assert_eq!(line_comment(b"(a \";\")", true), None);
        assert_eq!(line_comment(b"(a // b)", true), None);
    }
}
