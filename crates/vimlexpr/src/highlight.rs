//! How the parser says a stretch of the input should be coloured.

#![forbid(unsafe_code)]

use crate::input::Position;

/// Declare [`Group`]: each variant, and its two highlight group names.
macro_rules! groups {
    ($( $(#[$meta:meta])* $Variant:ident, )+) => {
        /// What a highlighted stretch of an expression is.
        ///
        /// Each has two highlight group names, `Nvim<Group>` and
        /// `NvimInvalid<Group>` for a stretch the parser rejected:
        /// [`Group::name`]. Vim links them to a small tree of parents
        /// (`NvimNumber` to `Number`, `NvimInvalid` to `Error`, ...), which
        /// is an editor's business and not recorded here.
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum Group {
            $( $(#[$meta])* $Variant, )+
        }

        impl Group {
            /// Every group, in declaration order.
            pub const ALL: &'static [Group] = &[$( Group::$Variant, )+];

            /// The highlight group that colours this, or the one that
            /// colours it as an error when `invalid`.
            ///
            /// ```
            /// use vimlexpr::Group;
            ///
            /// assert_eq!(Group::Number.name(false), "NvimNumber");
            /// assert_eq!(Group::Number.name(true), "NvimInvalidNumber");
            /// ```
            pub const fn name(self, invalid: bool) -> &'static str {
                match (self, invalid) {
                    $(
                        (Group::$Variant, false) => concat!("Nvim", stringify!($Variant)),
                        (Group::$Variant, true) => concat!("NvimInvalid", stringify!($Variant)),
                    )+
                }
            }
        }
    };
}

groups! {
    /// White space the parser objected to; spacing between valid tokens is
    /// not highlighted at all.
    Spacing,
    /// `@a`.
    Register,
    /// The `&` of an option.
    OptionSigil,
    /// The `g` or `l` of `&g:name`.
    OptionScope,
    /// The `:` of `&g:name`.
    OptionScopeDelimiter,
    /// An option's name.
    OptionName,
    /// The `$` of an environment variable.
    EnvironmentSigil,
    /// An environment variable's name.
    EnvironmentName,
    /// The scope letter of `g:name`.
    IdentifierScope,
    /// The `:` of `g:name`.
    IdentifierScopeDelimiter,
    /// A variable or function name.
    IdentifierName,
    /// The key of `dict.key`.
    IdentifierKey,
    /// An integer's digits.
    Number,
    /// The `0x`, `0b` or leading `0` of an integer.
    NumberPrefix,
    /// A floating-point literal.
    Float,
    /// A sign in front of a value.
    UnaryPlus,
    /// A negation in front of a value.
    UnaryMinus,
    /// `!`.
    Not,
    /// `+` between two values.
    BinaryPlus,
    /// `-` between two values.
    BinaryMinus,
    /// `||`.
    Or,
    /// `&&`.
    And,
    /// `*`.
    Multiplication,
    /// `/`.
    Division,
    /// `%`.
    Mod,
    /// A comparison operator, less its case modifier.
    Comparison,
    /// The `#` or `?` that ends a comparison operator.
    ComparisonModifier,
    /// `.` with spacing before it.
    Concat,
    /// `.` right after a value, which may be a dictionary subscript.
    ConcatOrSubscript,
    /// The `?` of a ternary.
    Ternary,
    /// The `:` of a ternary.
    TernaryColon,
    /// The `->` of a lambda.
    Arrow,
    /// `=`.
    PlainAssignment,
    /// `+=`.
    AssignmentWithAddition,
    /// `-=`.
    AssignmentWithSubtraction,
    /// `.=`.
    AssignmentWithConcatenation,
    /// `,`.
    Comma,
    /// The `:` between a dictionary's key and value.
    Colon,
    /// The `:` of a slice.
    SubscriptColon,
    /// The brackets of a subscript.
    SubscriptBracket,
    /// The brackets of a list literal.
    List,
    /// The braces of a dictionary literal.
    Dict,
    /// The braces of a lambda.
    Lambda,
    /// The braces of a curly-braces name.
    Curly,
    /// A brace the parser could not classify.
    FigureBrace,
    /// The parentheses around a nested expression.
    NestingParenthesis,
    /// The parentheses of a call.
    CallingParenthesis,
    /// The quotes of a single-quoted string.
    SingleQuote,
    /// What a single-quoted string holds, between its escapes.
    SingleQuotedBody,
    /// A `''` inside a single-quoted string.
    SingleQuotedQuote,
    /// The quotes of a double-quoted string.
    DoubleQuote,
    /// What a double-quoted string holds, between its escapes.
    DoubleQuotedBody,
    /// A backslash escape the string decoder understood.
    DoubleQuotedEscape,
    /// A backslash escape it did not.
    DoubleQuotedUnknownEscape,
}

/// One highlighted stretch of a line: the bytes `[start.col, end_col)` of
/// line `start.line`.
///
/// Chunks come out in order and never overlap; what lies between two of
/// them (spacing, mostly) has no highlighting of its own.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Highlight {
    /// Where the stretch starts.
    pub start: Position,
    /// The column just past its last byte.
    pub end_col: usize,
    /// What the stretch is.
    pub group: Group,
    /// Whether the parser rejected it.
    pub invalid: bool,
}

impl Highlight {
    /// The highlight group to colour the stretch with:
    /// [`Group::name`] of [`group`](Self::group) and
    /// [`invalid`](Self::invalid).
    pub const fn name(&self) -> &'static str {
        self.group.name(self.invalid)
    }
}
