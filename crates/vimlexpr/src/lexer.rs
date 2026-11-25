//! Scanning one token out of the input.
//!
//! [`Input::next_token`] asks for the rest of the current line and hands
//! those bytes to [`scan`]; a token never crosses a line.

#![forbid(unsafe_code)]

use unicode::cluster_len;

use crate::input::{Input, Position};
use crate::number::{self, Bases, Radix};
use crate::syntax::{AssignOp, CaseStrategy, CompareOp, OptionScope, VarScope};
use crate::token::{Intended, LexFlags, NumberValue, Token, TokenKind};

/// Whether `byte` is the `#` that separates the parts of an autoload name,
/// `foo#bar`.
fn is_autoload_separator(byte: u8) -> bool {
    byte == b'#'
}

/// A byte a name is made of.
fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The index of the first byte at or after `from` that `accept` rejects, or
/// the end of the line.
fn scan_while(line: &[u8], from: usize, accept: impl Fn(u8) -> bool) -> usize {
    let mut i = from;
    while i < line.len() && accept(line[i]) {
        i += 1;
    }
    i
}

/// Scale `num` by ten raised to `exponent`, by repeated squaring.
#[inline(always)]
fn scale_number(num: f64, exponent: u64, exponent_negative: bool) -> f64 {
    if num == 0.0 || exponent == 0 {
        return num;
    }
    let mut exp = exponent;
    let mut p_base = 10.0;
    let mut ret = num;
    while exp != 0 {
        if exp & 1 != 0 {
            if exponent_negative {
                ret /= p_base;
            } else {
                ret *= p_base;
            }
        }
        exp >>= 1;
        p_base *= p_base;
    }
    ret
}

/// Consume the case-sensitivity marker a comparison operator may end with,
/// and answer the strategy it names.
///
/// Upstream tests `strchr("?#", c)`, which also answers non-NULL for a NUL:
/// a NUL byte here is consumed as "no marker". Only the token's length
/// shows it.
fn scan_case(len: &mut usize, line: &[u8]) -> CaseStrategy {
    let case = match line.get(*len) {
        Some(b'?') => CaseStrategy::IgnoreCase,
        Some(b'#') => CaseStrategy::MatchCase,
        Some(b'\0') => CaseStrategy::UseOption,
        _ => return CaseStrategy::UseOption,
    };
    *len += 1;
    case
}

/// `&` was not followed by an option name. `scope` is what an `&g:` prefix
/// named, which the highlighting still covers.
fn option_name_missing(scope: OptionScope) -> TokenKind {
    TokenKind::Invalid {
        intended: Intended::Option { scope },
        message: "E112: Option name missing: %.*s",
    }
}

/// A number literal: an integer in whichever base its prefix names, or a
/// float when [`LexFlags::ALLOW_FLOAT`] lets one through.
fn scan_number(line: &[u8], flags: LexFlags) -> (usize, TokenKind) {
    let mut is_float = false;
    let mut frac_start: usize = 0;
    let mut frac_end: usize = 0;
    let mut exp_start: usize = 0;
    let mut exp_negative = false;
    let mut len = scan_while(line, 1, |b| b.is_ascii_digit());
    if flags.has(LexFlags::ALLOW_FLOAT) {
        let integer_len = len;
        if line.len() > len + 1 && line[len] == b'.' && line[len + 1].is_ascii_digit() {
            len += 1;
            frac_start = len;
            frac_end = len;
            is_float = true;
            while len < line.len() && line[len].is_ascii_digit() {
                // Trailing zeroes in the fraction add nothing to the
                // significand, so they are left out of `frac_end`.
                if line[len] != b'0' {
                    frac_end = len + 1;
                }
                len += 1;
            }
            let has_exponent = line.len() > len + 1
                && (line[len] == b'e' || line[len] == b'E')
                && ((line.len() > len + 2
                    && (line[len + 1] == b'+' || line[len + 1] == b'-')
                    && line[len + 2].is_ascii_digit())
                    || line[len + 1].is_ascii_digit());
            if has_exponent {
                len += 1;
                exp_negative = line[len] == b'-';
                if exp_negative || line[len] == b'+' {
                    len += 1;
                }
                exp_start = len;
                len = scan_while(line, len, |b| b.is_ascii_digit());
            }
        }
        // A `.` or a letter right after the number means this was not a
        // float after all: `1.2.3` is a concatenation, `1.2x` a syntax error.
        if line.len() > len && (line[len] == b'.' || line[len].is_ascii_alphabetic()) {
            len = integer_len;
            is_float = false;
        }
    }
    if !is_float {
        let parsed = number::read(line, Bases::ALL, false);
        let radix = Radix::of_prefix(parsed.prefix);
        let prefix_len = match parsed.prefix {
            0 => 0,
            b'0' => 1,
            _ => 2,
        };
        return (
            parsed.len,
            TokenKind::Number {
                value: NumberValue::Integer(parsed.magnitude),
                radix,
                prefix_len,
            },
        );
    }
    // Vim used to call string2float, i.e. strtod(), which is
    // locale-dependent and takes no length. This is uClibc's approach
    // instead: accumulate the digits ignoring the decimal point, then use
    // the point's position to scale the result when applying the exponent.
    // TODO(ZyX-I): detect overflows
    let mut significand: f64 = 0.0;
    let frac_size = u64::try_from(frac_end - frac_start).unwrap_or(u64::MAX);
    for (i, &byte) in line[..frac_end].iter().enumerate() {
        if i == frac_start - 1 {
            continue; // the decimal point
        }
        significand = significand * 10.0 + f64::from(byte - b'0');
    }
    let mut exp_part: u64 = if exp_start != 0 {
        number::read(&line[exp_start..len], Bases::NONE, false).magnitude
    } else {
        0
    };
    if exp_negative {
        exp_part = exp_part.wrapping_add(frac_size);
    } else if exp_part < frac_size {
        exp_negative = true;
        exp_part = frac_size.wrapping_sub(exp_part);
    } else {
        exp_part = exp_part.wrapping_sub(frac_size);
    }
    (
        len,
        TokenKind::Number {
            value: NumberValue::Float(scale_number(significand, exp_part, exp_negative)),
            radix: Radix::Decimal,
            prefix_len: 0,
        },
    )
}

/// A name: a variable or function, possibly scoped (`g:foo`) or autoloaded
/// (`foo#bar`) -- or the `is`/`isnot` comparison operators, which are
/// spelled like one.
fn scan_identifier(line: &[u8], flags: LexFlags) -> (usize, TokenKind) {
    let mut scope = VarScope::Missing;
    let mut autoload = false;
    let mut len = scan_while(line, 1, is_ident);
    if !flags.has(LexFlags::IS_NOT_CMP) && (&line[..len] == b"is" || &line[..len] == b"isnot") {
        let invert = len == 5;
        let case = scan_case(&mut len, line);
        return (
            len,
            TokenKind::Comparison {
                op: CompareOp::Identical,
                case,
                invert,
            },
        );
    }
    let scope_letter = VarScope::from_letter(line[0]);
    if let (1, Some(b':'), Some(letter), false) = (
        len,
        line.get(1),
        scope_letter,
        flags.has(LexFlags::FORBID_SCOPE),
    ) {
        len += 1;
        scope = letter;
        // The scan above stopped at the first `#` so that `is#` could be read
        // as a comparison; from here autoload characters belong to the name.
        //
        // The ambiguity that leaves is the lexer's to hand on: `is#Foo(1)` is
        // a call of `is#Foo()`, `1is#Foo(1)` is `1 is# Foo(1)`. Only the
        // parser, which has the context, can tell them apart.
        len = scan_while(line, len, |b| is_ident(b) || is_autoload_separator(b));
        autoload = line[2..len].iter().copied().any(is_autoload_separator);
    } else if line.get(len).copied().is_some_and(is_autoload_separator) {
        autoload = true;
        len = scan_while(line, len, |b| is_ident(b) || is_autoload_separator(b));
    }
    (len, TokenKind::Identifier { scope, autoload })
}

/// `&&`, or an option name with an optional `g:`/`l:` scope.
fn scan_option(line: &[u8]) -> (usize, TokenKind) {
    if line.get(1) == Some(&b'&') {
        return (2, TokenKind::And);
    }
    if !line.get(1).is_some_and(u8::is_ascii_alphabetic) {
        return (1, option_name_missing(OptionScope::Unspecified));
    }
    let mut len = 1;
    let (name_offset, scope) = match (OptionScope::from_letter(line[1]), line.get(2)) {
        (Some(scope), Some(b':')) => {
            len += 2;
            (3, scope)
        }
        _ => (1, OptionScope::Unspecified),
    };
    let name = &line[name_offset..];
    let name_len = if name.len() >= 4 && name[0] == b't' && name[1] == b'_' {
        // `t_XY`: a termcap option, whose name is always two bytes after the
        // prefix whether or not they are letters.
        4
    } else {
        let name_len = scan_while(name, 0, |b| b.is_ascii_alphabetic());
        if name_len == 0 {
            return (len, option_name_missing(scope));
        }
        name_len
    };
    (
        len + name_len,
        TokenKind::Option {
            scope,
            name_offset,
            name_len,
        },
    )
}

/// A single-quoted string, which ends at the first `'` that is not doubled.
fn scan_single_quoted(line: &[u8]) -> (usize, TokenKind) {
    let mut len = 1;
    let mut closed = false;
    while len < line.len() && !closed {
        if line[len] == b'\'' {
            if len + 1 < line.len() && line[len + 1] == b'\'' {
                len += 1;
            } else {
                closed = true;
            }
        }
        len += 1;
    }
    (len, TokenKind::SingleQuotedString { closed })
}

/// A double-quoted string, which ends at the first `"` that is not escaped.
fn scan_double_quoted(line: &[u8]) -> (usize, TokenKind) {
    let mut len = 1;
    let mut closed = false;
    while len < line.len() && !closed {
        if line[len] == b'\\' {
            if len + 1 < line.len() {
                len += 1;
            }
        } else if line[len] == b'"' {
            closed = true;
        }
        len += 1;
    }
    (len, TokenKind::DoubleQuotedString { closed })
}

/// `!` and `=`: unary not, assignment, and the (in)equality and regex-match
/// comparisons the two of them begin.
fn scan_bang_or_equals(line: &[u8]) -> (usize, TokenKind) {
    let invert = line[0] == b'!';
    let plain = if invert {
        TokenKind::Not
    } else {
        TokenKind::Assignment(AssignOp::Plain)
    };
    let op = match line.get(1) {
        None => return (1, plain),
        Some(b'=') => Some(CompareOp::Equal),
        Some(b'~') => Some(CompareOp::Matches),
        Some(_) => None,
    };
    match op {
        Some(op) => {
            let mut len = 2;
            let case = scan_case(&mut len, line);
            (len, TokenKind::Comparison { op, case, invert })
        }
        // `!?`, `!#`, `=?` and `=#`: upstream consumes the marker though
        // nothing reads it back, and the token's length shows it.
        None => {
            let mut len = 1;
            scan_case(&mut len, line);
            (len, plain)
        }
    }
}

/// `<` and `>`, with or without a trailing `=`.
fn scan_ordering(line: &[u8]) -> (usize, TokenKind) {
    let has_eq_sign = line.get(1) == Some(&b'=');
    let mut len = 1 + usize::from(has_eq_sign);
    let case = scan_case(&mut len, line);
    let invert = line[0] == b'<';
    let op = if invert ^ has_eq_sign {
        CompareOp::GreaterOrEqual
    } else {
        CompareOp::Greater
    };
    (len, TokenKind::Comparison { op, case, invert })
}

/// Scan one token out of `line`, the input from the cursor to the end of the
/// current line, which is not empty. Answers its length and what it is.
fn scan(line: &[u8], flags: LexFlags) -> (usize, TokenKind) {
    let first = line[0];
    let followed_by = |byte: u8| line.get(1) == Some(&byte);
    match first {
        b'(' | b')' => (
            1,
            TokenKind::Parenthesis {
                closing: first == b')',
            },
        ),
        b'[' | b']' => (
            1,
            TokenKind::Bracket {
                closing: first == b']',
            },
        ),
        b'{' | b'}' => (
            1,
            TokenKind::FigureBrace {
                closing: first == b'}',
            },
        ),
        b'?' => (1, TokenKind::Question),
        b':' => (1, TokenKind::Colon),
        b',' => (1, TokenKind::Comma),
        b'*' => (1, TokenKind::Multiply),
        b'/' => (1, TokenKind::Divide),
        b'%' => (1, TokenKind::Modulo),
        b' ' | b'\t' => (
            scan_while(line, 1, |b| b == b' ' || b == b'\t'),
            TokenKind::Spacing,
        ),
        // The control characters, less NUL, TAB and NL, which have their own
        // arms. Upstream's case list stops at 0x1a, so ESC and the four above
        // it fall through to "unidentified character" -- as they do here.
        0x01..=0x08 | 0x0b..=0x1a => (
            scan_while(line, 1, |b| b < b' '),
            TokenKind::Invalid {
                intended: Intended::Spacing,
                message: "E15: Invalid control character present in input: %.*s",
            },
        ),
        b'0'..=b'9' => scan_number(line, flags),
        b'$' => (scan_while(line, 1, is_ident), TokenKind::Environment),
        b'a'..=b'z' | b'A'..=b'Z' | b'_' => scan_identifier(line, flags),
        b'&' => scan_option(line),
        b'@' => match line.get(1) {
            Some(&name) => (2, TokenKind::Register { name: Some(name) }),
            None => (1, TokenKind::Register { name: None }),
        },
        b'\'' => scan_single_quoted(line),
        b'"' => scan_double_quoted(line),
        b'!' | b'=' => scan_bang_or_equals(line),
        b'>' | b'<' => scan_ordering(line),
        b'-' if followed_by(b'>') => (2, TokenKind::Arrow),
        b'-' if followed_by(b'=') => (2, TokenKind::Assignment(AssignOp::Subtract)),
        b'-' => (1, TokenKind::Minus),
        b'+' if followed_by(b'=') => (2, TokenKind::Assignment(AssignOp::Add)),
        b'+' => (1, TokenKind::Plus),
        b'.' if followed_by(b'=') => (2, TokenKind::Assignment(AssignOp::Concat)),
        b'.' => (1, TokenKind::Dot),
        // The Ex command ended, so the expression does too.
        b'\0' | b'\n' => {
            if flags.has(LexFlags::FORBID_EOC) {
                (
                    1,
                    TokenKind::Invalid {
                        intended: Intended::Spacing,
                        message: "E15: Unexpected EOC character: %.*s",
                    },
                )
            } else {
                (1, TokenKind::EndOfCommand)
            }
        }
        b'|' if followed_by(b'|') => (2, TokenKind::Or),
        b'|' => {
            if flags.has(LexFlags::FORBID_EOC) {
                // Note: `<C-r>=1 | 2<CR>` yields 1 in Vim, with no error at
                // all. That is deliberately not what happens here.
                (
                    1,
                    TokenKind::Invalid {
                        intended: Intended::Or,
                        message: "E15: Unexpected EOC character: %.*s",
                    },
                )
            } else {
                (1, TokenKind::EndOfCommand)
            }
        }
        _ => (
            // The whole character, composing marks included, without
            // reading past the line's end.
            cluster_len(line),
            TokenKind::Invalid {
                intended: Intended::Identifier,
                message: "E15: Unidentified character: %.*s",
            },
        ),
    }
}

impl Input<'_> {
    /// The token at the cursor, which is left where it was.
    ///
    /// ```
    /// use vimlexpr::{Input, LexFlags, TokenKind};
    ///
    /// let mut input = Input::new("->");
    /// assert_eq!(input.peek_token(LexFlags::NONE).kind, TokenKind::Arrow);
    /// assert_eq!(input.next_token(LexFlags::NONE).kind, TokenKind::Arrow);
    /// assert_eq!(input.next_token(LexFlags::NONE).kind, TokenKind::EndOfCommand);
    /// ```
    pub fn peek_token(&self, flags: LexFlags) -> Token {
        let start = self.position();
        let (len, kind) = match self.remaining_line() {
            // A line that has run out, or no line at all.
            None | Some([]) => (0, TokenKind::EndOfCommand),
            Some(line) => scan(line, flags),
        };
        Token { start, len, kind }
    }

    /// The token at the cursor, moving the cursor past it: at most to the
    /// start of the next line, since no token crosses one.
    ///
    /// At the end of the input this answers
    /// [`EndOfCommand`](TokenKind::EndOfCommand) of no length, however often
    /// it is asked.
    pub fn next_token(&mut self, flags: LexFlags) -> Token {
        let token = self.peek_token(flags);
        // Nothing was read off an input that has ended, and the cursor
        // stays on the line past it.
        if self.remaining_line().is_some() {
            self.advance(token.len);
        }
        token
    }
}

/// The tokens of one expression, read with one set of flags.
///
/// The iterator ends at the end of the expression: the end of the input, or
/// the NUL, newline or lone `|` that ends a command, which is left unread
/// ([`Lexer::position`] says where). Spacing is a token like any other.
///
/// Which token some spellings are depends on where in the expression they
/// stand ([`LexFlags`]), which a lexer alone cannot know; this reads all of
/// them the one way its flags say. [`parse`](crate::parse) is what tracks
/// the context.
///
/// ```
/// use vimlexpr::{CompareOp, Lexer, TokenKind};
///
/// let lexer = Lexer::new("a isnot# 0x1F");
/// let texts: Vec<&[u8]> = lexer.clone().map(|token| lexer.text(&token)).collect();
/// assert_eq!(texts, [&b"a"[..], b" ", b"isnot#", b" ", b"0x1F"]);
///
/// let kinds: Vec<TokenKind> = lexer.map(|token| token.kind).collect();
/// assert!(matches!(
///     kinds[2],
///     TokenKind::Comparison { op: CompareOp::Identical, invert: true, .. }
/// ));
/// ```
#[derive(Clone, Debug)]
pub struct Lexer<'a> {
    input: Input<'a>,
    flags: LexFlags,
}

impl<'a> Lexer<'a> {
    /// A lexer over one line of text, reading floats as floats
    /// ([`LexFlags::ALLOW_FLOAT`]).
    pub fn new<T: AsRef<[u8]> + ?Sized>(text: &'a T) -> Self {
        Self::over(Input::new(text))
    }

    /// A lexer over an input, from wherever its cursor is.
    pub fn over(input: Input<'a>) -> Self {
        Lexer {
            input,
            flags: LexFlags::ALLOW_FLOAT,
        }
    }

    /// The same lexer, reading with `flags` instead.
    #[must_use]
    pub fn with_flags(mut self, flags: LexFlags) -> Self {
        self.flags = flags;
        self
    }

    /// Where the next token starts.
    pub fn position(&self) -> Position {
        self.input.position()
    }

    /// The bytes `token` covers.
    pub fn text(&self, token: &Token) -> &'a [u8] {
        self.input.text(token.start, token.len)
    }

    /// The input, with its cursor where the lexer has got to.
    pub fn into_input(self) -> Input<'a> {
        self.input
    }
}

impl Iterator for Lexer<'_> {
    type Item = Token;

    fn next(&mut self) -> Option<Token> {
        let token = self.input.peek_token(self.flags);
        if token.kind == TokenKind::EndOfCommand {
            return None;
        }
        self.input.advance(token.len);
        Some(token)
    }
}
