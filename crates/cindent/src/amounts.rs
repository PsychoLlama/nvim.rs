//! 'cinoptions': how far to indent what.

#![forbid(unsafe_code)]

use crate::rules::{byte_at, number};

/// The largest amount 'cinoptions' takes.
const MAX_AMOUNT: i32 = 9999;

/// 'cinoptions', parsed. Each field names its letter.
///
/// The `s` suffix and most of the defaults are multiples of 'shiftwidth', so
/// the amounts go stale when it changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Amounts {
    /// `>`: The indent inside a block.
    pub level: i32,
    /// `e`: Where a `{` ending a line is imagined.
    pub open_imagined: i32,
    /// `n`: Extra when no `{` precedes the line.
    pub no_brace: i32,
    /// `f`: The column of a function's first `{`.
    pub first_open: i32,
    /// `{`: Extra for a leftmost open brace.
    pub open_extra: i32,
    /// `}`: Extra for the matching close brace.
    pub close_extra: i32,
    /// `^`: Where a column-0 `{` is imagined.
    pub open_left_imagined: i32,
    /// `L`: Shift for a jump label; <0 = column 1.
    pub jump_label: i32,
    /// `:`: `case xx` from the `switch`.
    pub case: i32,
    /// `=`: The code from its `case xx:`.
    pub case_code: i32,
    /// `b`: Line a trailing `break` up with `case`.
    pub case_break: bool,
    /// `g`: `private:` from the class declaration.
    pub scope_decl: i32,
    /// `h`: The code from its `private:`.
    pub scope_decl_code: i32,
    /// `p`: K&R-style parameters.
    pub param: i32,
    /// `t`: A function's type specification.
    pub func_type: i32,
    /// `i`: A base class / constructor init.
    pub base_class: i32,
    /// `+`: A continuation line.
    pub continuation: i32,
    /// `(`: From the line with the open paren.
    pub unclosed: i32,
    /// `u`: For a paren that is itself unclosed.
    pub unclosed_nested: i32,
    /// `U`: Do not ignore a leading `(`.
    pub unclosed_counts_leading: bool,
    /// `W`: A `(` last on its line.
    pub unclosed_wrapped: i32,
    /// `w`: Keep white space after a `(`.
    pub unclosed_keeps_white: bool,
    /// `m`: A `)` under its `(`'s line start.
    pub close_paren_at_line_start: bool,
    /// `M`: A `)` under the previous line.
    pub close_paren_as_above: bool,
    /// `/`: Extra for a comment.
    pub comment: i32,
    /// `c`: From a comment opener with nothing after.
    pub in_comment: i32,
    /// `C`: Use `c` even when something follows.
    pub in_comment_always: bool,
    /// `)`: Lines to search for an open paren.
    pub max_paren_lines: i32,
    /// `*`: Lines to search for an open comment.
    pub max_comment_lines: i32,
    /// `j`: Java braces.
    pub java: bool,
    /// `J`: JS object properties are not labels.
    pub js: bool,
    /// `l`: Blocked `case` bodies.
    pub keep_case_label: bool,
    /// `N`: C++ `namespace`.
    pub namespace: i32,
    /// `k`: Conditions of if()/for()/while().
    pub if_for_while: i32,
    /// `#`: `#` comments.
    pub hash_comment: i32,
    /// `E`: C++ `extern "C"`.
    pub extern_c: i32,
    /// `P`: `#pragma` directives.
    pub pragma: bool,
}

impl Amounts {
    /// What 'cinoptions' is when it is empty.
    pub const fn new(shiftwidth: i32) -> Self {
        Self {
            level: shiftwidth,
            open_imagined: 0,
            no_brace: 0,
            first_open: 0,
            open_extra: 0,
            close_extra: 0,
            open_left_imagined: 0,
            jump_label: -1,
            case: shiftwidth,
            case_code: shiftwidth,
            case_break: false,
            scope_decl: shiftwidth,
            scope_decl_code: shiftwidth,
            param: shiftwidth,
            func_type: shiftwidth,
            base_class: shiftwidth,
            continuation: shiftwidth,
            unclosed: shiftwidth.saturating_mul(2),
            unclosed_nested: shiftwidth,
            unclosed_counts_leading: false,
            unclosed_wrapped: 0,
            unclosed_keeps_white: false,
            close_paren_at_line_start: false,
            close_paren_as_above: false,
            comment: 0,
            in_comment: 3,
            in_comment_always: false,
            max_paren_lines: 20,
            max_comment_lines: 70,
            java: false,
            js: false,
            keep_case_label: false,
            namespace: 0,
            if_for_while: 0,
            hash_comment: 0,
            extern_c: 0,
            pragma: false,
        }
    }

    /// Parse 'cinoptions'.
    ///
    /// Each item is a letter, optionally followed by `-`, then a number
    /// optionally suffixed by `s` meaning "multiples of 'shiftwidth'" (with
    /// an optional `.N` fraction of one). An unknown letter is ignored, its
    /// number with it. [`amounts_fit`] says whether to accept `option` at
    /// all.
    pub fn parse(option: &[u8], shiftwidth: i32) -> Self {
        let mut amounts = Self::new(shiftwidth);
        let width = i64::from(shiftwidth);
        let mut i = 0;
        while let Some(&letter) = option.get(i) {
            i += 1;
            let negative = byte_at(option, i) == b'-';
            i += usize::from(negative);

            let digits_start = i;
            let (digits, used) = number(&option[i..]);
            i += used;
            let mut amount = i64::from(digits);

            // ".5s" means a fraction.
            let mut divider = 0_i64;
            let mut fraction = 0_i64;
            if byte_at(option, i) == b'.' {
                i += 1;
                while let digit @ b'0'..=b'9' = byte_at(option, i) {
                    i += 1;
                    fraction = fraction
                        .saturating_mul(10)
                        .saturating_add(i64::from(digit - b'0'));
                    divider = divider.max(1).saturating_mul(10);
                }
            }
            if byte_at(option, i) == b's' {
                if i == digits_start {
                    amount = width; // just "s" is one 'shiftwidth'
                } else {
                    amount *= width;
                    if divider != 0 {
                        amount +=
                            width.saturating_mul(fraction).saturating_add(divider / 2) / divider;
                    }
                }
                i += 1;
            }
            if negative {
                amount = -amount;
            }
            let bound = i64::from(i32::MAX);
            let amount = i32::try_from(amount.clamp(-bound - 1, bound));
            amounts.set(letter, amount.expect("clamped into an i32's range"));

            if byte_at(option, i) == b',' {
                i += 1;
            }
        }
        amounts
    }

    /// Set what `letter` names.
    fn set(&mut self, letter: u8, amount: i32) {
        match letter {
            b'>' => self.level = amount,
            b'e' => self.open_imagined = amount,
            b'n' => self.no_brace = amount,
            b'f' => self.first_open = amount,
            b'{' => self.open_extra = amount,
            b'}' => self.close_extra = amount,
            b'^' => self.open_left_imagined = amount,
            b'L' => self.jump_label = amount,
            b':' => self.case = amount,
            b'=' => self.case_code = amount,
            b'b' => self.case_break = amount != 0,
            b'g' => self.scope_decl = amount,
            b'h' => self.scope_decl_code = amount,
            b'p' => self.param = amount,
            b't' => self.func_type = amount,
            b'i' => self.base_class = amount,
            b'+' => self.continuation = amount,
            b'(' => self.unclosed = amount,
            b'u' => self.unclosed_nested = amount,
            b'U' => self.unclosed_counts_leading = amount != 0,
            b'W' => self.unclosed_wrapped = amount,
            b'w' => self.unclosed_keeps_white = amount != 0,
            b'm' => self.close_paren_at_line_start = amount != 0,
            b'M' => self.close_paren_as_above = amount != 0,
            b'/' => self.comment = amount,
            b'c' => self.in_comment = amount,
            b'C' => self.in_comment_always = amount != 0,
            b')' => self.max_paren_lines = amount,
            b'*' => self.max_comment_lines = amount,
            b'j' => self.java = amount != 0,
            b'J' => self.js = amount != 0,
            b'l' => self.keep_case_label = amount != 0,
            b'N' => self.namespace = amount,
            b'k' => self.if_for_while = amount,
            b'#' => self.hash_comment = amount,
            b'E' => self.extern_c = amount,
            b'P' => self.pragma = amount != 0,
            _ => {}
        }
    }
}

/// Whether every number in a 'cinoptions' value is one the indenter can
/// use: a whole part of at most [`MAX_AMOUNT`] and a fraction of at most
/// four digits. An amount is an indent, and a larger one only ever built a
/// line of megabytes of white space; the line counts (`)`, `*`) never need
/// that many either.
///
/// Every digit run is checked, wherever it sits, so the test does not have
/// to agree with [`Amounts::parse`] on which byte is a letter.
pub fn amounts_fit(value: &[u8]) -> bool {
    let mut i = 0;
    while i < value.len() {
        if !value[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < value.len() && value[i].is_ascii_digit() {
            i += 1;
        }
        let digits = &value[start..i];
        let fits = if start > 0 && value[start - 1] == b'.' {
            digits.len() <= 4
        } else {
            let significant = &digits[digits.iter().take_while(|&&d| d == b'0').count()..];
            significant.len() <= 4
                && significant
                    .iter()
                    .fold(0, |n, &d| n * 10 + i32::from(d - b'0'))
                    <= MAX_AMOUNT
        };
        if !fits {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_up_to_the_tab_stop_bound_fit() {
        for value in [
            &b""[..],
            b">4,n-2,{.5s",
            b">9999,(09999",
            b"c.2500s",
            b"Z9",
            b"g0,)200,*500",
        ] {
            assert!(amounts_fit(value), "{}", String::from_utf8_lossy(value));
        }
        for value in [
            &b">10000"[..],
            b">2147483647",
            b"n-99999",
            b">1.99999s",
            b"(4,)100000",
        ] {
            assert!(!amounts_fit(value), "{}", String::from_utf8_lossy(value));
        }
    }

    #[test]
    fn an_amount_counts_shiftwidths_after_an_s() {
        let parse = |option: &str| Amounts::parse(option.as_bytes(), 4);
        assert_eq!(parse(""), Amounts::new(4));
        assert_eq!(parse(">s").level, 4);
        assert_eq!(parse(">2s,n-s").level, 8);
        assert_eq!(parse(">2s,n-s").no_brace, -4);
        assert_eq!(parse("(0,W.5s").unclosed, 0);
        assert_eq!(parse("(0,W.5s").unclosed_wrapped, 2);
        assert_eq!(parse(">1.25s").level, 5);
        assert!(parse("j1").java);
        // The letter is unknown, what follows is not.
        assert_eq!(parse("Z9,>7").level, 7);
    }
}
