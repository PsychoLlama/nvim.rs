//! A parser for Vim script *expressions*: the text after `:echo`, or typed
//! at `<C-r>=`.
//!
//! It reads an expression into a syntax tree and says how to highlight it,
//! and it evaluates nothing: there are no variables here, no functions and
//! no editor. This is the parser behind Neovim's `nvim_parse_expression()`
//! and the colouring of an expression as it is typed on the command line.
//! It reads every text to the end and never fails; what is wrong with an
//! expression is a value beside the tree, not a refusal to build one.
//!
//! (An editor's interpreter does not use it. Vim evaluates an expression
//! while it reads it, and what some spellings mean depends on values:
//! `d.key` is a subscript if `d` is a dictionary. This parser keeps such a
//! thing as what it is in the text, a
//! [`ConcatOrSubscript`](NodeKind::ConcatOrSubscript).)
//!
//! # The tree
//!
//! [`parse`] reads one expression out of a string. The [`Ast`] is an arena
//! of [`Node`]s named by [`NodeId`]; each node has a [`NodeKind`] to match
//! on, a position, and at most two children.
//!
//! ```
//! use vimlexpr::{NodeKind, ParseFlags, VarScope};
//!
//! let ast = vimlexpr::parse("g:count + 1", ParseFlags::NONE);
//! assert!(ast.error().is_none());
//!
//! let plus = ast.root().expect("the text holds an expression");
//! assert_eq!(ast[plus].kind, NodeKind::BinaryPlus);
//! let operands: Vec<&NodeKind> = ast.children(plus).map(|id| &ast[id].kind).collect();
//! assert_eq!(
//!     operands,
//!     [
//!         &NodeKind::PlainIdentifier { scope: VarScope::Global, ident: b"count" },
//!         &NodeKind::Integer(1),
//!     ]
//! );
//! ```
//!
//! An expression that is wrong still has a tree, with
//! [`Missing`](NodeKind::Missing) standing where a value should have been,
//! and a [`ParseError`]: Vim's message for the first thing wrong, as the
//! untranslated message id an editor would look up, and where it is.
//!
//! ```
//! use vimlexpr::{ParseFlags, Position};
//!
//! let ast = vimlexpr::parse("[1, 2", ParseFlags::NONE);
//! let error = ast.error().unwrap();
//! assert_eq!(error.position, Position { line: 0, col: 0 });
//! assert_eq!(error.to_string(), "E697: Missing end of List ']': [1, 2");
//! ```
//!
//! # Highlighting
//!
//! [`highlight`] answers the stretches of the text to colour, each a
//! [`Group`] and whether the parser rejected it; [`Highlight::name`] is the
//! highlight group Neovim defines for the pair.
//!
//! ```
//! use vimlexpr::{Group, ParseFlags};
//!
//! let chunks = vimlexpr::highlight("&l:sw * 2", ParseFlags::NONE);
//! let names: Vec<(usize, usize, &str)> = chunks
//!     .iter()
//!     .map(|chunk| (chunk.start.col, chunk.end_col, chunk.name()))
//!     .collect();
//! assert_eq!(
//!     names,
//!     [
//!         (0, 1, "NvimOptionSigil"),
//!         (1, 2, "NvimOptionScope"),
//!         (2, 3, "NvimOptionScopeDelimiter"),
//!         (3, 5, "NvimOptionName"),
//!         (6, 7, "NvimMultiplication"),
//!         (8, 9, "NvimNumber"),
//!     ]
//! );
//! assert_eq!(chunks[5].group, Group::Number);
//! ```
//!
//! # The pieces
//!
//! [`Input`] is what both of those are made of: the text (one line or
//! several), a cursor, and the highlight log. [`Input::parse`] reads one
//! expression from the cursor and leaves it where the expression ended, so
//! the tree and the highlighting come out of one parse, and a second
//! expression can be parsed after the first ([`ParseFlags::MULTI`]).
//!
//! ```
//! use vimlexpr::{Input, ParseFlags};
//!
//! let mut input = Input::new("x == 1 ? 'one' : 'other'").with_highlights();
//! let ast = input.parse(ParseFlags::NONE);
//! let highlights = input.take_highlights();
//! assert_eq!(ast[ast.root().unwrap()].kind.name(), "Ternary");
//! assert_eq!(highlights.len(), 11);
//! assert_eq!(input.position().line, 1, "the whole line was read");
//! ```
//!
//! [`Lexer`] is the tokens alone ([`Token`], [`TokenKind`]), for a caller
//! that wants no tree.
//!
//! ```
//! use vimlexpr::{Lexer, NumberValue, TokenKind};
//!
//! let numbers: Vec<NumberValue> = Lexer::new("0x10 + 1.5e1")
//!     .filter_map(|token| match token.kind {
//!         TokenKind::Number { value, .. } => Some(value),
//!         _ => None,
//!     })
//!     .collect();
//! assert_eq!(numbers, [NumberValue::Integer(16), NumberValue::Float(15.0)]);
//! ```
//!
//! [`number`] is Vim's reader of integer literals, which the lexer uses and
//! an editor needs in a dozen other places.
//!
//! # Layout
//!
//! - `input` is [`Input`] and [`Position`]; `highlight` the [`Group`]s.
//! - `token` and `lexer` are the tokens and the scanner; `syntax` the
//!   scopes and operator names tokens and nodes share.
//! - `ast` is the tree, and the shunting yard that hangs an operator in it.
//! - `parse` is the state machine, one handler per class of token, and
//!   `strings` the decoding of a string literal.
//!
//! Original: `src/nvim/viml/parser/expressions.c`, Neovim, Apache-2.0.

#![forbid(unsafe_code)]

mod ast;
mod flags;
mod highlight;
mod input;
mod lexer;
pub mod number;
mod parse;
mod strings;
mod syntax;
mod token;

pub use self::ast::{Ast, FigureGuesses, Node, NodeId, NodeKind, ParseError};
pub use self::highlight::{Group, Highlight};
pub use self::input::{Input, Position};
pub use self::lexer::Lexer;
pub use self::parse::ParseFlags;
pub use self::syntax::{AssignOp, CaseStrategy, CompareOp, OptionScope, VarScope};
pub use self::token::{Intended, LexFlags, NumberValue, Token, TokenKind};

/// Parse the expression `text` holds: [`Input::parse`] over one line, from
/// its start.
///
/// The tree borrows `text`. A parse never fails outright: see
/// [`Ast::error`].
///
/// ```
/// use vimlexpr::{NodeKind, ParseFlags};
///
/// let ast = vimlexpr::parse("-x", ParseFlags::NONE);
/// let root = ast.root().unwrap();
/// assert_eq!(ast[root].kind, NodeKind::UnaryMinus);
///
/// // What `:let` takes is a grammar of its own.
/// assert!(vimlexpr::parse("x = 1", ParseFlags::NONE).error().is_some());
/// assert!(vimlexpr::parse("x = 1", ParseFlags::PARSE_LET).error().is_none());
/// ```
pub fn parse<T: AsRef<[u8]> + ?Sized>(text: &T, flags: ParseFlags) -> Ast<'_> {
    Input::new(text).parse(flags)
}

/// How to colour the expression `text` holds: the highlight log of
/// [`Input::parse`] over one line.
///
/// The chunks are in order and do not overlap; spacing between valid tokens
/// is in none of them.
///
/// ```
/// use vimlexpr::{Group, ParseFlags};
///
/// let chunks = vimlexpr::highlight("1 +", ParseFlags::NONE);
/// assert_eq!(chunks.len(), 2);
/// assert_eq!((chunks[1].group, chunks[1].invalid), (Group::BinaryPlus, false));
/// ```
pub fn highlight<T: AsRef<[u8]> + ?Sized>(text: &T, flags: ParseFlags) -> Vec<Highlight> {
    let mut input = Input::new(text).with_highlights();
    let _ = input.parse(flags);
    input.take_highlights()
}
