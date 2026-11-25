//! The vocabulary tokens and tree nodes share: scopes, and which operator an
//! operator token or node is.

#![forbid(unsafe_code)]

/// The namespace a variable name is qualified with, as in `g:name`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum VarScope {
    /// No `x:` prefix.
    #[default]
    Missing,
    /// `s:`, script-local.
    Script,
    /// `g:`, global.
    Global,
    /// `v:`, Vim's own.
    Vim,
    /// `b:`, buffer-local.
    Buffer,
    /// `w:`, window-local.
    Window,
    /// `t:`, tabpage-local.
    Tabpage,
    /// `l:`, function-local.
    Local,
    /// `a:`, a function argument.
    Arguments,
}

impl VarScope {
    /// The scope a letter before a colon names.
    pub const fn from_letter(letter: u8) -> Option<VarScope> {
        Some(match letter {
            b's' => VarScope::Script,
            b'g' => VarScope::Global,
            b'v' => VarScope::Vim,
            b'b' => VarScope::Buffer,
            b'w' => VarScope::Window,
            b't' => VarScope::Tabpage,
            b'l' => VarScope::Local,
            b'a' => VarScope::Arguments,
            _ => return None,
        })
    }

    /// The scope's letter; `None` for [`VarScope::Missing`].
    pub const fn letter(self) -> Option<u8> {
        Some(match self {
            VarScope::Missing => return None,
            VarScope::Script => b's',
            VarScope::Global => b'g',
            VarScope::Vim => b'v',
            VarScope::Buffer => b'b',
            VarScope::Window => b'w',
            VarScope::Tabpage => b't',
            VarScope::Local => b'l',
            VarScope::Arguments => b'a',
        })
    }
}

/// Which value of an option `&g:name` asks for.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum OptionScope {
    /// `&name`.
    #[default]
    Unspecified,
    /// `&g:name`.
    Global,
    /// `&l:name`.
    Local,
}

impl OptionScope {
    /// The scope a letter before a colon names.
    pub const fn from_letter(letter: u8) -> Option<OptionScope> {
        match letter {
            b'g' => Some(OptionScope::Global),
            b'l' => Some(OptionScope::Local),
            _ => None,
        }
    }

    /// The scope's letter; `None` for [`OptionScope::Unspecified`].
    pub const fn letter(self) -> Option<u8> {
        match self {
            OptionScope::Unspecified => None,
            OptionScope::Global => Some(b'g'),
            OptionScope::Local => Some(b'l'),
        }
    }
}

/// What a comparison operator asks of its operands. Each is half of a pair:
/// the token or node that carries one also says whether it is inverted
/// (`!=` is an inverted [`Equal`](CompareOp::Equal), `<` an inverted
/// [`GreaterOrEqual`](CompareOp::GreaterOrEqual)).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum CompareOp {
    /// `==`; inverted, `!=`.
    Equal,
    /// `=~`; inverted, `!~`.
    Matches,
    /// `>`; inverted, `<=`.
    Greater,
    /// `>=`; inverted, `<`.
    GreaterOrEqual,
    /// `is`; inverted, `isnot`.
    Identical,
}

impl CompareOp {
    /// The name `nvim_parse_expression()` reports it under.
    pub const fn name(self) -> &'static str {
        match self {
            CompareOp::Equal => "Equal",
            CompareOp::Matches => "Matches",
            CompareOp::Greater => "Greater",
            CompareOp::GreaterOrEqual => "GreaterOrEqual",
            CompareOp::Identical => "Identical",
        }
    }
}

/// How a comparison treats letter case: the `#` or `?` an operator may end
/// with.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum CaseStrategy {
    /// No suffix: 'ignorecase' decides.
    #[default]
    UseOption,
    /// `#`.
    MatchCase,
    /// `?`.
    IgnoreCase,
}

impl CaseStrategy {
    /// The name `nvim_parse_expression()` reports it under.
    pub const fn name(self) -> &'static str {
        match self {
            CaseStrategy::UseOption => "UseOption",
            CaseStrategy::MatchCase => "MatchCase",
            CaseStrategy::IgnoreCase => "IgnoreCase",
        }
    }
}

/// Which assignment operator.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum AssignOp {
    /// `=`.
    Plain,
    /// `+=`.
    Add,
    /// `-=`.
    Subtract,
    /// `.=`.
    Concat,
}

impl AssignOp {
    /// The name `nvim_parse_expression()` reports it under; plain `=` is
    /// reported there as no augmentation at all.
    pub const fn name(self) -> &'static str {
        match self {
            AssignOp::Plain => "Plain",
            AssignOp::Add => "Add",
            AssignOp::Subtract => "Subtract",
            AssignOp::Concat => "Concat",
        }
    }
}
