//! When two lines count as equal.

use unicode::text::{CBytes, cluster_len_in, head_off_in};
use unicode::{Codepoint, arabic::is_lam_alef, char_at, encode_char, strnicmp_in};

/// The differences that do not matter.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Rules {
    /// Upper and lower case are the same.
    pub ignore_case: bool,
    /// A line with nothing but white space is equal to any other line.
    pub ignore_blank_lines: bool,
    /// It does not matter how much white space there is, but there must be some.
    pub ignore_white_amount: bool,
    /// White space does not matter.
    pub ignore_white: bool,
    /// White space at the end of a line does not matter.
    pub ignore_white_at_end: bool,
}

/// The byte at `at`, a NUL past the end.
#[inline]
pub(crate) fn byte_at(text: &[u8], at: usize) -> u8 {
    text.get(at).copied().unwrap_or(0)
}

/// Is this a space or a tab?
#[inline]
pub(crate) fn is_white(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t')
}

/// How many bytes of white space `text` starts with.
pub(crate) fn white_len(text: &[u8]) -> usize {
    text.iter().take_while(|&&byte| is_white(byte)).count()
}

/// How many bytes the character at the start of `text` takes, with all that
/// combines with it.
pub(crate) fn cluster_len(text: &[u8]) -> usize {
    cluster_len_in(CBytes(text), 0, is_lam_alef)
}

/// Where the character starts that `at` is in.
fn cluster_start(text: &[u8], at: usize) -> usize {
    at - head_off_in(text, at.min(text.len()), is_lam_alef)
}

/// Room for any character: 21 bytes and a NUL.
pub(crate) const CHAR_ROOM: usize = 22;

impl Rules {
    /// Does any white space not matter?
    fn ignores_white(self) -> bool {
        self.ignore_white_amount || self.ignore_white || self.ignore_white_at_end
    }

    /// Is the white space at the starts of `a` and `b` to be skipped?
    fn skips_white(self, a: u8, b: u8) -> bool {
        let (a, b) = (is_white(a), is_white(b));
        self.ignore_white_amount && a && b || self.ignore_white && (a || b)
    }

    /// The length of the character that `a` and `b` both start with. The end of
    /// a text is a character of one byte.
    fn common_char(self, a: &[u8], b: &[u8]) -> Option<usize> {
        let len = cluster_len(a);
        if len != cluster_len(b) {
            return None;
        }
        let is_equal = if len > 1 {
            a[..len] == b[..len] || self.ignore_case && char_at(a).fold() == char_at(b).fold()
        } else {
            let (a, b) = (byte_at(a, 0), byte_at(b, 0));
            a == b || self.ignore_case && a.eq_ignore_ascii_case(&b)
        };
        is_equal.then_some(len.max(1))
    }

    /// Do two lines count as equal?
    pub fn are_equal(self, a: &[u8], b: &[u8]) -> bool {
        if self.ignore_blank_lines && (white_len(a) == a.len() || white_len(b) == b.len()) {
            return true;
        }
        if !self.ignores_white() {
            return if self.ignore_case {
                strnicmp_in(a, b) == 0
            } else {
                a == b
            };
        }

        let (mut a, mut b) = (a, b);
        while let (Some(&first_a), Some(&first_b)) = (a.first(), b.first()) {
            if self.skips_white(first_a, first_b) {
                a = &a[white_len(a)..];
                b = &b[white_len(b)..];
            } else if let Some(len) = self.common_char(a, b) {
                a = &a[len..];
                b = &b[len..];
            } else {
                break;
            }
        }
        // Whatever is ignored, white space at the end is too.
        white_len(a) == a.len() && white_len(b) == b.len()
    }

    /// Where `a` and `b` start to differ. With white space ignored these can be
    /// different offsets.
    pub(crate) fn first_difference(self, a: &[u8], b: &[u8]) -> (usize, usize) {
        let (mut at_a, mut at_b) = (0, 0);
        while at_a < a.len() {
            let rest = &b[at_b.min(b.len())..];
            if self.skips_white(a[at_a], byte_at(rest, 0)) {
                at_a += white_len(&a[at_a..]);
                at_b += white_len(rest);
            } else if let Some(len) = self.common_char(&a[at_a..], rest) {
                at_a += len;
                at_b += len;
            } else {
                break;
            }
        }
        (cluster_start(a, at_a), cluster_start(b, at_b))
    }

    /// Where the last difference between `a` and `b` ends in `a`, when they are
    /// equal up to `from_a` and `from_b`.
    pub(crate) fn end_of_difference(
        self,
        a: &[u8],
        b: &[u8],
        from_a: usize,
        from_b: usize,
    ) -> usize {
        // One past the byte that is looked at. The first is the end of the line.
        let (mut end_a, mut end_b) = (a.len() + 1, b.len() + 1);
        while end_a > from_a && end_b > from_b {
            if self.skips_white(byte_at(a, end_a - 1), byte_at(b, end_b - 1)) {
                while end_a > from_a && is_white(byte_at(a, end_a - 1)) {
                    end_a -= 1;
                }
                while end_b > from_b && is_white(byte_at(b, end_b - 1)) {
                    end_b -= 1;
                }
                continue;
            }
            let start_a = cluster_start(a, end_a - 1);
            let start_b = cluster_start(b, end_b - 1);
            let Some(len) = self.common_char(&a[start_a..], &b[start_b..]) else {
                break;
            };
            end_a = end_a.saturating_sub(len);
            end_b = end_b.saturating_sub(len);
        }
        end_a
    }

    /// Add a line to what [`Engine`](crate::Engine) is given. That knows
    /// nothing of case, so a line gets its case taken away here if it does not
    /// matter. The length stays the same.
    pub fn write_line(self, line: &[u8], out: &mut Vec<u8>) {
        if self.ignore_case {
            fold_line(line, out);
        } else {
            let start = out.len();
            out.extend_from_slice(line);
            // A NL stands for a NUL, and is one in a file.
            for byte in out[start..].iter_mut().filter(|byte| **byte == b'\n') {
                *byte = 0;
            }
        }
        out.push(b'\n');
    }
}

/// Add `line` to `out` with each character folded, unless that takes a
/// different number of bytes.
fn fold_line(line: &[u8], out: &mut Vec<u8>) {
    let mut at = 0;
    while at < line.len() {
        let rest = &line[at..];
        if rest[0] == b'\n' {
            out.push(0);
            at += 1;
            continue;
        }
        let len = cluster_len(rest);
        let c = char_at(rest);
        let mut room = [0; CHAR_ROOM];
        let folded = encode_char(c.fold(), &mut room);
        // A byte that is no character takes less than the character it would be.
        if folded == c.utf8_len() && folded <= len {
            out.extend_from_slice(&room[..folded]);
            out.extend_from_slice(&rest[folded..len]);
        } else {
            out.extend_from_slice(&rest[..len]);
        }
        at += len;
    }
}

/// `c` folded, as bytes.
pub(crate) fn folded(c: Codepoint, room: &mut [u8; CHAR_ROOM]) -> &[u8] {
    let len = encode_char(c.fold(), room);
    &room[..len]
}
