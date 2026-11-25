//! What the lexer produces.

#![forbid(unsafe_code)]

use crate::input::Position;
use crate::number::Radix;
use crate::syntax::{AssignOp, CaseStrategy, CompareOp, OptionScope, VarScope};

crate::flags::flag_set! {
    /// What the lexer should make of the few spellings that depend on
    /// where in an expression they stand. The parser sets these from its
    /// own state; a caller lexing on its own picks them once.
    pub struct LexFlags: u8;

    /// Do not read `g:` and its like as a scope: the name ends before the
    /// colon. This is how a name is read where an operator is expected, so
    /// that the colon of `a ? b:c` stays the ternary's.
    const FORBID_SCOPE = 1 << 0;
    /// Read `1.5` and `1.5e-3` as one float. Without it the number ends at
    /// the dot, which is how `a.1.2` (two subscripts) is read.
    const ALLOW_FLOAT = 1 << 1;
    /// Read `is` and `isnot` as names rather than as comparison operators:
    /// where a value is expected they can only be names.
    const IS_NOT_CMP = 1 << 2;
    /// Make the characters that end a command (NUL, newline, a lone `|`)
    /// invalid tokens instead of [`TokenKind::EndOfCommand`].
    const FORBID_EOC = 1 << 3;
}

/// One token: where it is, how long it is, and what it is.
///
/// `Copy`: three words and a small tag, and the parser keeps the previous
/// one beside the current.
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct Token {
    /// Where the token starts.
    pub start: Position,
    /// How many bytes it covers, all on one line.
    pub len: usize,
    /// What it is.
    pub kind: TokenKind,
}

/// The value of a number literal.
#[derive(Copy, Clone, PartialEq, Debug)]
pub enum NumberValue {
    /// An integer, saturated at `u64::MAX`.
    Integer(u64),
    /// A float.
    Float(f64),
}

/// What an invalid token was nevertheless trying to be, which is what the
/// parser goes on to treat it as.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Intended {
    /// Control characters, standing where spacing could.
    Spacing,
    /// A lone `|` where the end of a command is not allowed.
    Or,
    /// A character no token starts with.
    Identifier,
    /// `&` with no option name after it; `scope` is what an `&g:` or `&l:`
    /// had already named.
    Option {
        /// The scope prefix, if one was read.
        scope: OptionScope,
    },
}

/// What a token is, with whatever its spelling says beyond that.
#[derive(Copy, Clone, PartialEq, Debug)]
pub enum TokenKind {
    /// Not a token. The parser reports `message` and carries on as if it
    /// had read `intended`.
    Invalid {
        /// What it stands in for.
        intended: Intended,
        /// Vim's message for it: a msgid, untranslated, in which `%.*s`
        /// stands for the rest of the line from the token on.
        message: &'static str,
    },
    /// A run of spaces and tabs.
    Spacing,
    /// The end of the expression: the end of the input, or a NUL, a newline
    /// or a lone `|` (none of which the cursor moves past: the token's
    /// length says how to step over one).
    EndOfCommand,
    /// `?`.
    Question,
    /// `:`.
    Colon,
    /// `||`.
    Or,
    /// `&&`.
    And,
    /// `==`, `!=`, `=~`, `!~`, `>`, `>=`, `<`, `<=`, `is`, `isnot`, each
    /// with an optional `#` or `?`.
    Comparison {
        /// The operator, up to inversion.
        op: CompareOp,
        /// The case suffix.
        case: CaseStrategy,
        /// Whether the operator is the inverse of `op`.
        invert: bool,
    },
    /// `+`.
    Plus,
    /// `-`.
    Minus,
    /// `.`.
    Dot,
    /// `*`.
    Multiply,
    /// `/`.
    Divide,
    /// `%`.
    Modulo,
    /// `!`.
    Not,
    /// A number literal.
    Number {
        /// What it is worth.
        value: NumberValue,
        /// The base it is written in; a float is decimal.
        radix: Radix,
        /// How many leading bytes spell the base: two for `0x`, `0b` and
        /// `0o`, one for the zero of a leading-zero octal, none otherwise.
        prefix_len: usize,
    },
    /// `'…'`.
    SingleQuotedString {
        /// Whether the closing quote was found on the line.
        closed: bool,
    },
    /// `"…"`.
    DoubleQuotedString {
        /// Whether the closing quote was found on the line.
        closed: bool,
    },
    /// `&name`, `&g:name`, `&l:name`.
    Option {
        /// The scope prefix.
        scope: OptionScope,
        /// Where the name starts, counted from the start of the token:
        /// past the `&`, and past its `g:`/`l:` when there is one.
        name_offset: usize,
        /// How long the name is.
        name_len: usize,
    },
    /// `@x`.
    Register {
        /// The byte after the `@`; `None` when the `@` ends the line.
        name: Option<u8>,
    },
    /// `$NAME`; the name is the token less its first byte, and may be
    /// empty.
    Environment,
    /// A variable or function name.
    Identifier {
        /// Its `x:` prefix, which is part of the token.
        scope: VarScope,
        /// Whether the name holds a `#`, as `autoload#function` does.
        autoload: bool,
    },
    /// `[` or `]`.
    Bracket {
        /// Whether this is the closing one.
        closing: bool,
    },
    /// `{` or `}`.
    FigureBrace {
        /// Whether this is the closing one.
        closing: bool,
    },
    /// `(` or `)`.
    Parenthesis {
        /// Whether this is the closing one.
        closing: bool,
    },
    /// `,`.
    Comma,
    /// `->`.
    Arrow,
    /// `=`, `+=`, `-=`, `.=`.
    Assignment(AssignOp),
}

impl Intended {
    /// A token kind of the class this names, for the parser to dispatch on.
    pub(crate) fn as_kind(self) -> TokenKind {
        match self {
            Intended::Spacing => TokenKind::Spacing,
            Intended::Or => TokenKind::Or,
            Intended::Identifier => TokenKind::Identifier {
                scope: VarScope::Missing,
                autoload: false,
            },
            Intended::Option { scope } => TokenKind::Option {
                scope,
                name_offset: 0,
                name_len: 0,
            },
        }
    }
}
