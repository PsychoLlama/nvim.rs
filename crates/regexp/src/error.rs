//! What a pattern compile refuses, and how the refusal reads.
//!
//! The two compilers and the parsing they share answer a [`CompileError`]
//! where upstream printed and returned null. The texts are upstream's, byte
//! for byte, and each is written once, in [`render_error!`](crate::render_error):
//! the crate's own `Display` formats them as they stand, and a host that
//! translates its messages hands the same literals to its own formatter.
//!
//! So is the split between the refusals that blame the pattern and the ones
//! that do not (upstream's `rc_did_emsg`), which is what makes a search add
//! "E383: Invalid search string": [`CompileError::blames_pattern`].

#![forbid(unsafe_code)]

use core::ffi::c_int;
use core::fmt;

/// How a message spells a magic character: bare (`(`) or with the backslash
/// the current 'magic' level needs (`\(`). Each message decides which by its
/// own test, as upstream's do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spelled {
    Bare,
    Escaped,
}

impl Spelled {
    /// [`Spelled::Bare`] when `bare`.
    pub(crate) fn bare_if(bare: bool) -> Self {
        if bare { Self::Bare } else { Self::Escaped }
    }

    /// The backslash, or nothing.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Bare => "",
            Self::Escaped => "\\",
        }
    }
}

/// Which compiler refused: the two blame the pattern for different things.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Backtracking,
    Nfa,
}

/// Why a pattern does not compile. A character in a variant is the byte the
/// message shows.
#[derive(Clone, Copy, Debug)]
pub enum CompileError {
    /// `\z(` past the ninth.
    TooManyZGroups,
    /// `\(` past the ninth.
    TooManyGroups(Spelled),
    /// A `\z(` without its `\)`.
    UnmatchedZGroup,
    /// A `\%(` without its `\)`.
    UnmatchedNoCapture(Spelled),
    /// A `\(` without its `\)`.
    UnmatchedGroup(Spelled),
    /// A `\)` without its `\(`.
    UnmatchedClose(Spelled),
    /// The parser stopped before the end of the pattern ("can't happen").
    Trailing,
    /// `\@` followed by something that is not a lookaround.
    InvalidAfterAt(Spelled),
    /// More than ten complex `\{n,m}`.
    TooManyComplexBraces(Spelled),
    /// A multi after a multi: `**`.
    NestedStar(Spelled),
    /// A multi after a multi, the second one shown.
    Nested(Spelled, u8),
    /// `\_` followed by something that is not a class.
    InvalidUnderscore,
    /// A multi with nothing in front of it.
    FollowsNothing(Spelled, u8),
    /// `\N` before group N closed.
    IllegalBackReference,
    /// `\z(` outside a syntax region's start pattern.
    ZGroupNotAllowed,
    /// `\z1`..`\z9` outside a syntax region's skip and end patterns.
    ZRefNotAllowed,
    /// `\z` followed by something the backtracker does not know.
    InvalidAfterZ,
    /// A `\%[` without its `]`.
    MissingOptionalEnd(Spelled),
    /// `\%[]`.
    EmptyOptional(Spelled),
    /// `\%` followed by something the backtracker does not know.
    InvalidAfterPercent(Spelled),
    /// More `[` than the parser keeps track of ("cannot happen").
    TooManyBrackets,
    /// The program does not fit the backtracker's offsets.
    TooLong,
    /// Brackets nested deeper than the parsers recurse.
    TooComplex,
    /// A group or an alternation inside `\%[]`.
    InvalidInOptional(Spelled),
    /// The parser lost track of where an alternative ends.
    Internal,
    /// A `\{` whose bound does not parse.
    BraceSyntax(Spelled),
    /// A `\%d`/`\%x`/`\%o`/`\%u`/`\%U` without a number that fits.
    InvalidNumber(Spelled),
    /// A `[` without its `]`, under `RE_STRICT`.
    MissingBracket(Spelled),
    /// `\zs` or `\ze` with a multi.
    CannotRepeat { ze: bool },
    /// A range whose end comes before its start.
    ReverseRange,
    /// A range wider than the backtracker's collection allows.
    RangeTooLarge,
    /// A character above U+10FFFF in a collection.
    CodepointTooLarge,
    /// `\%.` followed by a number.
    NumberAfterDot(u8),
    /// `\%#=` inside the pattern, which has the digit.
    EngineNotAtStart(u8),
    /// `~` with no previous substitute string.
    NoPreviousSubstitute,
    /// The end of the pattern in the middle of an atom.
    PrematureEnd,
    /// A multi or a closing token where an atom belongs.
    Misplaced(u8),
    /// `\z` followed by something the NFA engine does not know.
    UnknownZOperator(u8),
    /// `\%` followed by something the NFA engine does not know.
    UnknownPercentOperator(u8),
    /// `\@` followed by something that is not a lookaround.
    UnknownAtOperator(u8),
    /// A `\{` whose bound does not parse, which the shared reader has said
    /// first.
    RepetitionLimits(Spelled),
    /// A multi after a multi.
    MultiAfterMulti,
    /// `\(` past the ninth.
    NfaTooManyGroups,
    /// The parser stopped before the end of the pattern.
    Termination,
    /// The postfix program asked for an operand that is not there.
    CannotPop,
    /// The postfix program left fragments over.
    StatesLeft,
    /// The second pass needed more states than the first counted.
    NotEnoughStates,
    /// `\_` followed by something that is not a class: its code.
    InvalidClass(i64),
    /// A class code the NFA engine has no item for.
    UnknownClass(c_int),
    /// `\z(` past the ninth.
    NfaTooManyZGroups,
    /// A `\%23l`-style number too large for its unit.
    PositionTooLarge,
    /// `\%l`, `\%c` or `\%v` with neither a number nor a `.`.
    MissingValue(u8),
    /// The NFA engine gave up without a word: a bound too wide to be worth
    /// its states under the automatic engine, which then hands the pattern
    /// to the backtracker, or a program that outgrew its first pass's count.
    Declined,
}

#[cfg(not(randomized_layout))]
const _: () = assert!(size_of::<CompileError>() <= 16);

impl CompileError {
    /// Whether `engine`'s refusal blames the pattern: what upstream's
    /// `rc_did_emsg` records. The two engines differ on `\%.5l` and on `~`.
    pub fn blames_pattern(&self, engine: Engine) -> bool {
        match self {
            Self::RepetitionLimits(_) => true,
            Self::NumberAfterDot(_) | Self::NoPreviousSubstitute => engine == Engine::Backtracking,
            Self::EngineNotAtStart(_)
            | Self::Misplaced(_)
            | Self::UnknownZOperator(_)
            | Self::UnknownPercentOperator(_)
            | Self::UnknownAtOperator(_)
            | Self::UnknownClass(_)
            | Self::CannotPop
            | Self::PositionTooLarge
            | Self::MissingValue(_)
            | Self::Declined => false,
            _ => true,
        }
    }
}

/// The text of a [`CompileError`](crate::CompileError), formatted by the
/// `format!`-shaped macro named `$fmt`: every message, written once.
///
/// ```
/// use regexp::CompileError;
/// let err = CompileError::TooManyZGroups;
/// let text: String = regexp::render_error!(err, format);
/// assert_eq!(text, err.to_string());
/// ```
///
/// A host that translates its messages names its own macro instead: each
/// arm hands it the literal (the message id) with the arguments bound as
/// the names the literal uses, so the macro has to accept inline named
/// arguments as `format!` does. The answer is whatever `$fmt` answers, and
/// a `String` for [`CompileError::Declined`](crate::CompileError::Declined),
/// which has no message.
#[macro_export]
macro_rules! render_error {
    ($err:expr, $fmt:ident) => {
        // Each literal is the message as upstream's `semsg()` spelled it,
        // named arguments and all: it is the msgid.
        match $err {
                $crate::CompileError::TooManyZGroups => $fmt!("E50: Too many \\z("),
                $crate::CompileError::TooManyGroups(spelled) => {
                    let prefix = spelled.prefix();
                    $fmt!("E51: Too many {prefix}(")
                }
                $crate::CompileError::UnmatchedZGroup => $fmt!("E52: Unmatched \\z("),
                $crate::CompileError::UnmatchedNoCapture(spelled) => {
                    let prefix = spelled.prefix();
                    $fmt!("E53: Unmatched {prefix}%(")
                }
                $crate::CompileError::UnmatchedGroup(spelled) => {
                    let prefix = spelled.prefix();
                    $fmt!("E54: Unmatched {prefix}(")
                }
                $crate::CompileError::UnmatchedClose(spelled) => {
                    let prefix = spelled.prefix();
                    $fmt!("E55: Unmatched {prefix})")
                }
                $crate::CompileError::Trailing => $fmt!("E488: Trailing characters"),
                $crate::CompileError::InvalidAfterAt(spelled) => {
                    let prefix = spelled.prefix();
                    $fmt!("E59: Invalid character after {prefix}@")
                }
                $crate::CompileError::TooManyComplexBraces(spelled) => {
                    let prefix = spelled.prefix();
                    $fmt!("E60: Too many complex {prefix}{{...}}s")
                }
                $crate::CompileError::NestedStar(spelled) => {
                    let prefix = spelled.prefix();
                    $fmt!("E61: Nested {prefix}*")
                }
                $crate::CompileError::Nested(spelled, c) => {
                    let prefix = spelled.prefix();
                    let c = ::core::primitive::char::from(c);
                    $fmt!("E62: Nested {prefix}{c}")
                }
                $crate::CompileError::InvalidUnderscore => $fmt!("E63: Invalid use of \\_"),
                $crate::CompileError::FollowsNothing(spelled, c) => {
                    let prefix = spelled.prefix();
                    let c = ::core::primitive::char::from(c);
                    $fmt!("E64: {prefix}{c} follows nothing")
                }
                $crate::CompileError::IllegalBackReference => $fmt!("E65: Illegal back reference"),
                $crate::CompileError::ZGroupNotAllowed => $fmt!("E66: \\z( not allowed here"),
                $crate::CompileError::ZRefNotAllowed => $fmt!("E67: \\z1 - \\z9 not allowed here"),
                $crate::CompileError::InvalidAfterZ => $fmt!("E68: Invalid character after \\z"),
                $crate::CompileError::MissingOptionalEnd(spelled) => {
                    let prefix = spelled.prefix();
                    $fmt!("E69: Missing ] after {prefix}%[")
                }
                $crate::CompileError::EmptyOptional(spelled) => {
                    let prefix = spelled.prefix();
                    $fmt!("E70: Empty {prefix}%[]")
                }
                $crate::CompileError::InvalidAfterPercent(spelled) => {
                    let prefix = spelled.prefix();
                    $fmt!("E71: Invalid character after {prefix}%")
                }
                $crate::CompileError::TooManyBrackets => $fmt!("E76: Too many ["),
                $crate::CompileError::TooLong => $fmt!("E339: Pattern too long"),
                $crate::CompileError::TooComplex => $fmt!("E74: Command too complex"),
                $crate::CompileError::InvalidInOptional(spelled) => {
                    let prefix = spelled.prefix();
                    $fmt!("E369: Invalid item in {prefix}%[]")
                }
                $crate::CompileError::Internal => $fmt!("E473: Internal error in regexp"),
                $crate::CompileError::BraceSyntax(spelled) | $crate::CompileError::RepetitionLimits(spelled) => {
                    let prefix = spelled.prefix();
                    $fmt!("E554: Syntax error in {prefix}{{...}}")
                }
                $crate::CompileError::InvalidNumber(spelled) => {
                    let prefix = spelled.prefix();
                    $fmt!("E678: Invalid character after {prefix}%[dxouU]")
                }
                $crate::CompileError::MissingBracket(spelled) => {
                    let prefix = spelled.prefix();
                    $fmt!("E769: Missing ] after {prefix}[")
                }
                $crate::CompileError::CannotRepeat { ze } => {
                    let what = if ze { "\\ze" } else { "\\zs" };
                    $fmt!("E888: (NFA regexp) cannot repeat {what}")
                }
                $crate::CompileError::ReverseRange => $fmt!("E944: Reverse range in character class"),
                $crate::CompileError::RangeTooLarge => $fmt!("E945: Range too large in character class"),
                $crate::CompileError::CodepointTooLarge => {
                    $fmt!("E1541: Value too large, max Unicode codepoint is U+10FFFF")
                }
                $crate::CompileError::NumberAfterDot(c) => {
                    let c = ::core::primitive::char::from(c);
                    $fmt!("E1204: No Number allowed after .: '\\%{c}'")
                }
                $crate::CompileError::EngineNotAtStart(which) => {
                    let which = ::core::primitive::char::from(which);
                    $fmt!("E1281: Atom '\\%#={which}' must be at the start of the pattern")
                }
                $crate::CompileError::NoPreviousSubstitute => $fmt!("E33: No previous substitute regular expression"),
                $crate::CompileError::PrematureEnd => $fmt!("E865: (NFA) Regexp end encountered prematurely"),
                $crate::CompileError::Misplaced(c) => {
                    let c = ::core::primitive::char::from(c);
                    $fmt!("E866: (NFA regexp) Misplaced {c}")
                }
                $crate::CompileError::UnknownZOperator(c) => {
                    let c = ::core::primitive::char::from(c);
                    $fmt!("E867: (NFA) Unknown operator '\\z{c}'")
                }
                $crate::CompileError::UnknownPercentOperator(c) => {
                    let c = ::core::primitive::char::from(c);
                    $fmt!("E867: (NFA) Unknown operator '\\%{c}'")
                }
                $crate::CompileError::UnknownAtOperator(op) => {
                    let op = ::core::primitive::char::from(op);
                    $fmt!("E869: (NFA) Unknown operator '\\@{op}'")
                }
                $crate::CompileError::MultiAfterMulti => $fmt!("E871: (NFA regexp) Can't have a multi follow a multi"),
                $crate::CompileError::NfaTooManyGroups => $fmt!("E872: (NFA regexp) Too many '('"),
                $crate::CompileError::Termination => $fmt!("E873: (NFA regexp) proper termination error"),
                $crate::CompileError::CannotPop => $fmt!("E874: (NFA) Could not pop the stack!"),
                $crate::CompileError::StatesLeft => $fmt!(
                    "E875: (NFA regexp) (While converting from postfix to NFA),too many states left on stack"
                ),
                $crate::CompileError::NotEnoughStates => {
                    $fmt!("E876: (NFA regexp) Not enough space to store the whole NFA ")
                }
                $crate::CompileError::InvalidClass(c) => $fmt!("E877: (NFA regexp) Invalid character class: {c}"),
                $crate::CompileError::UnknownClass(c) => $fmt!("INTERNAL: Unknown character class char: {}", c),
                $crate::CompileError::NfaTooManyZGroups => $fmt!("E879: (NFA regexp) Too many \\z("),
                $crate::CompileError::PositionTooLarge => $fmt!("E951: \\% value too large"),
                $crate::CompileError::MissingValue(c) => {
                    let c = ::core::primitive::char::from(c);
                    $fmt!("E1273: (NFA regexp) missing value in '\\%{c}'")
                }
                $crate::CompileError::Declined => ::std::string::String::new(),
        }
    };
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text: String = render_error!(*self, format);
        f.write_str(&text)
    }
}

impl core::error::Error for CompileError {}

/// What a compile step answers: what it built, or why the pattern is
/// refused.
pub(crate) type Compiled<T = ()> = Result<T, CompileError>;
