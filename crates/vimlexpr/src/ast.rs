//! The tree a parse builds, and the shunting-yard step that attaches a
//! binary operator to it.
//!
//! # Slots
//!
//! Upstream's AST stack holds `ExprASTNode **`s: the root pointer, or some
//! node's `children` or `next` field, each the place the next value goes.
//! Here the nodes live in one arena and name each other by [`NodeId`], and
//! a stack item is a [`Slot`] naming the same three places.

#![forbid(unsafe_code)]

use core::fmt;
use core::ops::Index;

use crate::input::{Input, Position};
use crate::syntax::{AssignOp, CaseStrategy, CompareOp, OptionScope, VarScope};

/// A node of an [`Ast`], by its place in the arena.
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub struct NodeId(usize);

/// What a node is, with what it carries.
///
/// The shape of the tree is in the node's children ([`Ast::children`]),
/// never in here: a [`Call`](NodeKind::Call)'s first child is what is
/// called and its second, if any, the arguments; several arguments (or
/// list items, or dictionary pairs) are a right-leaning chain of
/// [`Comma`](NodeKind::Comma)s.
///
/// The tree is of the *text*, error recovery included: the parser stands
/// [`Missing`](NodeKind::Missing) and [`OpMissing`](NodeKind::OpMissing) in
/// where something should have been, and wraps what an unmatched closing
/// bracket closed in the node its opening one would have made.
#[derive(Clone, PartialEq, Debug)]
pub enum NodeKind<'a> {
    /// A value that is not there, as before the `*` of `* 5`. Also the
    /// absent lower bound of the slice `a[:2]`, which is no error.
    Missing,
    /// The operator that is not there between two values, as in `1 2`.
    OpMissing,
    /// `cond ? …`: the condition, then a
    /// [`TernaryValue`](NodeKind::TernaryValue).
    Ternary,
    /// The two branches of a ternary.
    TernaryValue,
    /// `@a`.
    Register {
        /// The byte after the `@`; `None` when nothing follows it.
        name: Option<u8>,
    },
    /// `value[index]` or `value[from:to]` (a [`Colon`](NodeKind::Colon)).
    Subscript,
    /// `[…]`.
    ListLiteral,
    /// `+value`.
    UnaryPlus,
    /// `a + b`.
    BinaryPlus,
    /// `(…)`.
    Nested,
    /// `function(arguments)`.
    Call,
    /// A variable or function name.
    PlainIdentifier {
        /// Its `x:` prefix.
        scope: VarScope,
        /// The name, without the prefix.
        ident: &'a [u8],
    },
    /// The `key` of `dict.key`.
    PlainKey {
        /// The key.
        ident: &'a [u8],
    },
    /// A name made of parts, `a{b}c`: two of them, the second possibly
    /// another of these.
    ComplexIdentifier,
    /// A `{` that never turned out to be anything: see
    /// [`Node::figure_guesses`].
    UnknownFigure,
    /// `{arguments -> body}`: the arguments, if any, then an
    /// [`Arrow`](NodeKind::Arrow) holding the body.
    Lambda,
    /// `{key: value, …}`.
    DictLiteral,
    /// The `{expr}` part of a curly-braces name.
    CurlyBracesIdentifier,
    /// `a, b`.
    Comma,
    /// `key: value` in a dictionary, `from:to` in a subscript.
    Colon,
    /// The `->` of a lambda.
    Arrow,
    /// A comparison.
    Comparison {
        /// The operator, up to inversion.
        op: CompareOp,
        /// Its `#` or `?` suffix.
        case: CaseStrategy,
        /// Whether the operator is the inverse of `op`.
        invert: bool,
    },
    /// `a . b`: a concatenation.
    Concat,
    /// `a.b`, which is a concatenation or a dictionary subscript depending
    /// on what `a` turns out to hold.
    ConcatOrSubscript,
    /// An integer literal, saturated at `u64::MAX`.
    Integer(u64),
    /// A float literal.
    Float(f64),
    /// `'…'`.
    SingleQuotedString {
        /// What the literal stands for. `None` for one with nothing
        /// between its quotes.
        value: Option<Vec<u8>>,
    },
    /// `"…"`.
    DoubleQuotedString {
        /// What the literal stands for, escapes decoded. `None` where
        /// upstream's size estimate for it comes to nothing, which is an
        /// empty literal and a few degenerate ones.
        value: Option<Vec<u8>>,
    },
    /// `a || b`.
    Or,
    /// `a && b`.
    And,
    /// `-value`.
    UnaryMinus,
    /// `a - b`.
    BinaryMinus,
    /// `!value`.
    Not,
    /// `a * b`.
    Multiplication,
    /// `a / b`.
    Division,
    /// `a % b`.
    Mod,
    /// `&name`.
    Option {
        /// Its `g:` or `l:` prefix.
        scope: OptionScope,
        /// The name; empty when it is missing.
        ident: &'a [u8],
    },
    /// `$NAME`.
    Environment {
        /// The name; empty when it is missing.
        ident: &'a [u8],
    },
    /// `lvalue = value` and its augmented forms, which only a parse with
    /// [`ParseFlags::PARSE_LET`](crate::ParseFlags::PARSE_LET) accepts.
    Assignment(AssignOp),
}

/// The precedence levels, loosest first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Level {
    Invalid,
    ComplexIdentifier,
    Parens,
    Assignment,
    Arrow,
    Comma,
    Colon,
    TernaryValue,
    Ternary,
    Or,
    And,
    Comparison,
    Addition,
    Multiplication,
    Unary,
    Subscript,
    Value,
}

/// Which way operators of one level group.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Assoc {
    No,
    Left,
    Right,
}

impl NodeKind<'_> {
    /// The name `nvim_parse_expression()` reports this kind of node under.
    ///
    /// ```
    /// let ast = vimlexpr::parse("a.b", vimlexpr::ParseFlags::NONE);
    /// let root = ast.root().unwrap();
    /// assert_eq!(ast[root].kind.name(), "ConcatOrSubscript");
    /// ```
    pub const fn name(&self) -> &'static str {
        match self {
            NodeKind::Missing => "Missing",
            NodeKind::OpMissing => "OpMissing",
            NodeKind::Ternary => "Ternary",
            NodeKind::TernaryValue => "TernaryValue",
            NodeKind::Register { .. } => "Register",
            NodeKind::Subscript => "Subscript",
            NodeKind::ListLiteral => "ListLiteral",
            NodeKind::UnaryPlus => "UnaryPlus",
            NodeKind::BinaryPlus => "BinaryPlus",
            NodeKind::Nested => "Nested",
            NodeKind::Call => "Call",
            NodeKind::PlainIdentifier { .. } => "PlainIdentifier",
            NodeKind::PlainKey { .. } => "PlainKey",
            NodeKind::ComplexIdentifier => "ComplexIdentifier",
            NodeKind::UnknownFigure => "UnknownFigure",
            NodeKind::Lambda => "Lambda",
            NodeKind::DictLiteral => "DictLiteral",
            NodeKind::CurlyBracesIdentifier => "CurlyBracesIdentifier",
            NodeKind::Comma => "Comma",
            NodeKind::Colon => "Colon",
            NodeKind::Arrow => "Arrow",
            NodeKind::Comparison { .. } => "Comparison",
            NodeKind::Concat => "Concat",
            NodeKind::ConcatOrSubscript => "ConcatOrSubscript",
            NodeKind::Integer(_) => "Integer",
            NodeKind::Float(_) => "Float",
            NodeKind::SingleQuotedString { .. } => "SingleQuotedString",
            NodeKind::DoubleQuotedString { .. } => "DoubleQuotedString",
            NodeKind::Or => "Or",
            NodeKind::And => "And",
            NodeKind::UnaryMinus => "UnaryMinus",
            NodeKind::BinaryMinus => "BinaryMinus",
            NodeKind::Not => "Not",
            NodeKind::Multiplication => "Multiplication",
            NodeKind::Division => "Division",
            NodeKind::Mod => "Mod",
            NodeKind::Option { .. } => "Option",
            NodeKind::Environment { .. } => "Environment",
            NodeKind::Assignment(_) => "Assignment",
        }
    }

    /// The precedence level a node of this kind binds at, and which way it
    /// associates with its equals.
    fn props(&self) -> (Level, Assoc) {
        match self {
            NodeKind::Missing => (Level::Invalid, Assoc::No),
            NodeKind::OpMissing => (Level::Multiplication, Assoc::No),
            NodeKind::Ternary => (Level::Ternary, Assoc::Right),
            NodeKind::TernaryValue => (Level::TernaryValue, Assoc::Right),
            NodeKind::Subscript
            | NodeKind::ListLiteral
            | NodeKind::Nested
            | NodeKind::Call
            | NodeKind::Lambda
            | NodeKind::DictLiteral => (Level::Parens, Assoc::No),
            NodeKind::UnknownFigure => (Level::Parens, Assoc::Left),
            NodeKind::UnaryPlus | NodeKind::UnaryMinus | NodeKind::Not => (Level::Unary, Assoc::No),
            NodeKind::BinaryPlus | NodeKind::BinaryMinus | NodeKind::Concat => {
                (Level::Addition, Assoc::Left)
            }
            NodeKind::Register { .. }
            | NodeKind::PlainIdentifier { .. }
            | NodeKind::PlainKey { .. }
            | NodeKind::Integer(_)
            | NodeKind::Float(_)
            | NodeKind::SingleQuotedString { .. }
            | NodeKind::DoubleQuotedString { .. }
            | NodeKind::Option { .. }
            | NodeKind::Environment { .. } => (Level::Value, Assoc::No),
            NodeKind::ComplexIdentifier => (Level::Value, Assoc::Left),
            NodeKind::CurlyBracesIdentifier => (Level::ComplexIdentifier, Assoc::Left),
            NodeKind::Comma => (Level::Comma, Assoc::Right),
            NodeKind::Colon => (Level::Colon, Assoc::No),
            NodeKind::Arrow => (Level::Arrow, Assoc::No),
            NodeKind::Comparison { .. } => (Level::Comparison, Assoc::Right),
            NodeKind::ConcatOrSubscript => (Level::Subscript, Assoc::Left),
            NodeKind::Or => (Level::Or, Assoc::Left),
            NodeKind::And => (Level::And, Assoc::Left),
            NodeKind::Multiplication | NodeKind::Division | NodeKind::Mod => {
                (Level::Multiplication, Assoc::Left)
            }
            NodeKind::Assignment(_) => (Level::Assignment, Assoc::Left),
        }
    }

    /// How many children a node of this kind may have.
    fn max_children(&self) -> usize {
        match self {
            NodeKind::Missing
            | NodeKind::Register { .. }
            | NodeKind::PlainIdentifier { .. }
            | NodeKind::PlainKey { .. }
            | NodeKind::Integer(_)
            | NodeKind::Float(_)
            | NodeKind::SingleQuotedString { .. }
            | NodeKind::DoubleQuotedString { .. }
            | NodeKind::Option { .. }
            | NodeKind::Environment { .. } => 0,
            NodeKind::ListLiteral
            | NodeKind::UnaryPlus
            | NodeKind::Nested
            | NodeKind::UnknownFigure
            | NodeKind::DictLiteral
            | NodeKind::CurlyBracesIdentifier
            | NodeKind::UnaryMinus
            | NodeKind::Not => 1,
            NodeKind::OpMissing
            | NodeKind::Ternary
            | NodeKind::TernaryValue
            | NodeKind::Subscript
            | NodeKind::BinaryPlus
            | NodeKind::Call
            | NodeKind::ComplexIdentifier
            | NodeKind::Lambda
            | NodeKind::Comma
            | NodeKind::Colon
            | NodeKind::Arrow
            | NodeKind::Comparison { .. }
            | NodeKind::Concat
            | NodeKind::ConcatOrSubscript
            | NodeKind::Or
            | NodeKind::And
            | NodeKind::BinaryMinus
            | NodeKind::Multiplication
            | NodeKind::Division
            | NodeKind::Mod
            | NodeKind::Assignment(_) => 2,
        }
    }
}

/// What a `{` could still have been when the parser last looked at it.
///
/// A figure brace starts out as any of a dictionary, a lambda and a
/// curly-braces name, and the parser strikes guesses out as it reads on.
/// For a node that did become one of the three this is history; for an
/// [`UnknownFigure`](NodeKind::UnknownFigure) it is what was left, and all
/// three are struck for a `}` that nothing opened.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct FigureGuesses {
    /// A dictionary literal.
    pub dict: bool,
    /// A lambda.
    pub lambda: bool,
    /// A curly-braces name.
    pub ident: bool,
}

/// A figure brace's bookkeeping: its guesses, and which highlight chunk its
/// opening brace is, so that the chunk can be recoloured as the guess
/// narrows.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub(crate) struct Figure {
    pub(crate) guesses: FigureGuesses,
    pub(crate) opening_hl_idx: usize,
}

/// One node of the tree.
#[derive(Clone, PartialEq, Debug)]
pub struct Node<'a> {
    /// What the node is.
    pub kind: NodeKind<'a>,
    /// Where its own token starts -- the operator of a binary node, the
    /// opening bracket of a container -- or the spacing before that token
    /// when there is some.
    pub start: Position,
    /// The length of that token and the spacing before it. Zero for a node
    /// the parser made up ([`Missing`](NodeKind::Missing),
    /// [`OpMissing`](NodeKind::OpMissing),
    /// [`ComplexIdentifier`](NodeKind::ComplexIdentifier), the wrapper
    /// around an unmatched closing bracket).
    pub len: usize,
    /// The first child; the second, if any, is its `next`.
    first_child: Option<NodeId>,
    /// The next sibling.
    next: Option<NodeId>,
    /// Meaningful for the four figure-brace kinds.
    figure: Figure,
    /// Whether a TernaryValue has seen its `:`.
    got_colon: bool,
}

impl Node<'_> {
    /// The node's first child.
    pub fn first_child(&self) -> Option<NodeId> {
        self.first_child
    }

    /// The node's next sibling.
    pub fn next_sibling(&self) -> Option<NodeId> {
        self.next
    }

    /// For a node a `{` made (a dictionary, a lambda, a curly-braces name
    /// or an [`UnknownFigure`](NodeKind::UnknownFigure)), what the brace
    /// could still have been when the parse ended.
    pub fn figure_guesses(&self) -> Option<&FigureGuesses> {
        matches!(
            self.kind,
            NodeKind::UnknownFigure
                | NodeKind::Lambda
                | NodeKind::DictLiteral
                | NodeKind::CurlyBracesIdentifier
        )
        .then_some(&self.figure.guesses)
    }
}

/// Why a parse failed, and where.
///
/// Only the first thing wrong with an expression is reported; the tree is
/// built to the end regardless.
///
/// ```
/// let ast = vimlexpr::parse("1 + * 2", vimlexpr::ParseFlags::NONE);
/// let error = ast.error().unwrap();
/// assert_eq!(error.message, "E15: Unexpected multiplication-like operator: %.*s");
/// assert_eq!(error.arg, Some(&b"* 2"[..]));
/// assert_eq!(error.to_string(), "E15: Unexpected multiplication-like operator: * 2");
/// ```
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ParseError<'a> {
    /// Vim's message: a msgid, untranslated, in which `%.*s` (most have
    /// one) stands for [`arg`](Self::arg).
    pub message: &'static str,
    /// The rest of the line from where the error was found; `None` when
    /// the error is past the last line.
    pub arg: Option<&'a [u8]>,
    /// Where the error was found.
    pub position: Position,
}

impl fmt::Display for ParseError<'_> {
    /// The message with its argument filled in, lossily where the text is
    /// not UTF-8.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.message.split_once("%.*s") {
            Some((before, after)) => {
                let arg = String::from_utf8_lossy(self.arg.unwrap_or_default());
                write!(f, "{before}{arg}{after}")
            }
            None => f.write_str(self.message),
        }
    }
}

impl core::error::Error for ParseError<'_> {}

/// A parsed expression: the tree, and the error if the parse found one.
///
/// The nodes live in one arena and name each other by [`NodeId`]: the
/// parser splices operators in above values it has already built, which an
/// owned tree of boxes could only do by walking down from the root each
/// time. The tree borrows the parsed text, which its identifiers and its
/// error point into.
///
/// There is a tree whether or not there is an error, and no tree only for
/// an input with nothing in it.
///
/// ```
/// use vimlexpr::{NodeKind, ParseFlags};
///
/// let ast = vimlexpr::parse("max([1, n])", ParseFlags::NONE);
/// let call = ast.root().unwrap();
/// let [function, arguments] = ast.children(call).collect::<Vec<_>>()[..] else {
///     panic!("a call of something with arguments");
/// };
/// assert!(matches!(ast[function].kind, NodeKind::PlainIdentifier { ident: b"max", .. }));
/// assert_eq!(ast[arguments].kind, NodeKind::ListLiteral);
/// ```
#[derive(Clone, Debug)]
pub struct Ast<'a> {
    error: Option<ParseError<'a>>,
    nodes: Vec<Node<'a>>,
    root: Option<NodeId>,
    bad_key_escapes: Vec<Position>,
}

/// A place a node can hang from: the root of the tree, a node's first
/// child, or a node's next sibling.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum Slot {
    Root,
    Children(NodeId),
    Next(NodeId),
}

/// The slot `back` places down from the top of the AST stack; `back` of zero
/// is the top. Panics on an empty stack, where the C read one slot before the
/// buffer.
pub(crate) fn stack_top(stack: &[Slot], back: usize) -> Slot {
    stack[stack.len() - 1 - back]
}

impl<'a> Ast<'a> {
    /// The root of the tree; `None` when the input held no expression.
    pub fn root(&self) -> Option<NodeId> {
        self.root
    }

    /// The first thing wrong with the expression, if anything was.
    pub fn error(&self) -> Option<&ParseError<'a>> {
        self.error.as_ref()
    }

    /// The node `id` names.
    ///
    /// # Panics
    ///
    /// When `id` is another tree's and this one has no such node.
    pub fn node(&self, id: NodeId) -> &Node<'a> {
        &self.nodes[id.0]
    }

    /// A node's children, first to last. No node has more than two.
    pub fn children(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        core::iter::successors(self.node(id).first_child, |&child| self.node(child).next)
    }

    /// Where a double-quoted string holds a `\<Char-…>` escape with no
    /// usable number in it (`"\<Char->"`, `"\<Char-12x>"`).
    ///
    /// The parser treats one as any other escape it does not know, and
    /// that is all it does about it; Vim also says `E474: Invalid argument`
    /// for each, which is why they are listed.
    pub fn bad_key_escapes(&self) -> &[Position] {
        &self.bad_key_escapes
    }

    /// An empty tree with no error.
    pub(crate) fn new() -> Self {
        Ast {
            error: None,
            nodes: Vec::new(),
            root: None,
            bad_key_escapes: Vec::new(),
        }
    }

    fn node_mut(&mut self, id: NodeId) -> &mut Node<'a> {
        &mut self.nodes[id.0]
    }

    /// A fresh node of the given kind, with no children and no sibling. Its
    /// span is the caller's to fill in.
    pub(crate) fn new_node(&mut self, kind: NodeKind<'a>) -> NodeId {
        let id = NodeId(self.nodes.len());
        self.nodes.push(Node {
            kind,
            start: Position::default(),
            len: 0,
            first_child: None,
            next: None,
            figure: Figure::default(),
            got_colon: false,
        });
        id
    }

    /// What kind of node `id` is.
    pub(crate) fn kind(&self, id: NodeId) -> &NodeKind<'a> {
        &self.node(id).kind
    }

    pub(crate) fn set_kind(&mut self, id: NodeId, kind: NodeKind<'a>) {
        self.node_mut(id).kind = kind;
    }

    /// Where in the input the node starts.
    pub(crate) fn start(&self, id: NodeId) -> Position {
        self.node(id).start
    }

    pub(crate) fn set_span(&mut self, id: NodeId, start: Position, len: usize) {
        let node = self.node_mut(id);
        node.start = start;
        node.len = len;
    }

    pub(crate) fn set_len(&mut self, id: NodeId, len: usize) {
        self.node_mut(id).len = len;
    }

    /// The node's first child.
    pub(crate) fn first_child(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).first_child
    }

    pub(crate) fn set_children(&mut self, id: NodeId, children: Option<NodeId>) {
        self.node_mut(id).first_child = children;
    }

    /// The node's next sibling.
    pub(crate) fn next(&self, id: NodeId) -> Option<NodeId> {
        self.node(id).next
    }

    /// Whatever hangs from `slot`; `None` while the parser is still waiting
    /// for the value that goes there.
    pub(crate) fn slot(&self, slot: Slot) -> Option<NodeId> {
        match slot {
            Slot::Root => self.root,
            Slot::Children(id) => self.node(id).first_child,
            Slot::Next(id) => self.node(id).next,
        }
    }

    /// The node hanging from a slot the parser knows to be filled.
    #[track_caller]
    pub(crate) fn filled(&self, slot: Slot) -> NodeId {
        self.slot(slot).expect("the slot holds a node")
    }

    pub(crate) fn set_slot(&mut self, slot: Slot, node: Option<NodeId>) {
        match slot {
            Slot::Root => self.root = node,
            Slot::Children(id) => self.node_mut(id).first_child = node,
            Slot::Next(id) => self.node_mut(id).next = node,
        }
    }

    /// A figure brace node's guesses at what it will turn out to be.
    pub(crate) fn fig(&self, id: NodeId) -> &Figure {
        &self.node(id).figure
    }

    pub(crate) fn set_fig(&mut self, id: NodeId, figure: Figure) {
        self.node_mut(id).figure = figure;
    }

    /// Strike "lambda" from a figure brace's guesses.
    pub(crate) fn forbid_lambda(&mut self, id: NodeId) {
        self.node_mut(id).figure.guesses.lambda = false;
    }

    /// Whether a TernaryValue node has seen its `:` yet.
    pub(crate) fn got_colon(&self, id: NodeId) -> bool {
        self.node(id).got_colon
    }

    pub(crate) fn set_got_colon(&mut self, id: NodeId) {
        self.node_mut(id).got_colon = true;
    }

    /// The precedence level a node binds at.
    pub(crate) fn lvl(&self, id: NodeId) -> Level {
        self.kind(id).props().0
    }

    /// Which way a node of equal precedence associates.
    fn ass(&self, id: NodeId) -> Assoc {
        self.kind(id).props().1
    }

    /// Whether the parse has already reported an error. The first one wins.
    pub(crate) fn has_error(&self) -> bool {
        self.error.is_some()
    }

    /// Record `message` as the parse error, unless an earlier one already
    /// stands.
    pub(crate) fn set_error(&mut self, input: &Input<'a>, message: &'static str, at: Position) {
        if self.has_error() {
            return;
        }
        let arg = input.line(at.line).map(|line| {
            assert!(
                at.col <= line.len(),
                "an error is at a position within its line"
            );
            &line[at.col..]
        });
        self.error = Some(ParseError {
            message,
            arg,
            position: at,
        });
    }

    /// Note a `\<Char-…>` escape whose number is unusable.
    pub(crate) fn note_bad_key_escape(&mut self, at: Position) {
        self.bad_key_escapes.push(at);
    }

    /// The child-count invariants upstream checked as it freed the tree:
    /// no node has more children than its kind allows. Only the last is a
    /// hard `assert!`, as it was in the transpiled body.
    pub(crate) fn check_children(&self) {
        for (index, node) in self.nodes.iter().enumerate() {
            let Some(first) = node.first_child else {
                continue;
            };
            let max_children = node.kind.max_children();
            debug_assert!(max_children > 0, "a leaf has no children");
            let second = self.node(first).next;
            assert!(
                if max_children == 1 {
                    second.is_none()
                } else {
                    second.is_none_or(|second| self.node(second).next.is_none())
                },
                "node {index} has no more children than its kind allows"
            );
        }
    }

    /// The shunting yard: splice a binary operator into the tree at the
    /// right precedence, and answer whether the result is valid. The parser
    /// wants a value next either way.
    pub(crate) fn handle_bop(
        &mut self,
        input: &Input<'a>,
        ast_stack: &mut Vec<Slot>,
        bop_node: NodeId,
    ) -> bool {
        let mut ret = true;
        let mut top_node_p: Option<Slot> = None;
        let mut top_node_lvl = Level::Invalid;
        let mut top_node_ass = Assoc::No;
        debug_assert!(!ast_stack.is_empty(), "the stack holds the root slot");
        // A call and a subscript are written as brackets rather than as
        // operators, so their own level says nothing about how tightly they
        // bind.
        let bop_node_lvl = if matches!(self.kind(bop_node), NodeKind::Call | NodeKind::Subscript) {
            Level::Subscript
        } else {
            self.lvl(bop_node)
        };
        // Unwind the branch as far as this operator outranks it.
        loop {
            let new_top_node_p = stack_top(ast_stack, 0);
            let new_top_node = self.filled(new_top_node_p);
            let new_top_node_lvl = self.lvl(new_top_node);
            let new_top_node_ass = self.ass(new_top_node);
            if top_node_p.is_some()
                && (bop_node_lvl > new_top_node_lvl
                    || bop_node_lvl == new_top_node_lvl && new_top_node_ass == Assoc::No)
            {
                break;
            }
            ast_stack.truncate(ast_stack.len() - 1);
            top_node_p = Some(new_top_node_p);
            top_node_lvl = new_top_node_lvl;
            top_node_ass = new_top_node_ass;
            if bop_node_lvl == top_node_lvl && top_node_ass == Assoc::Right {
                break;
            }
            if ast_stack.is_empty() {
                break;
            }
        }
        let top_node_p = top_node_p.expect("the loop ran at least once");
        let top_node = self.filled(top_node_p);
        if top_node_ass != Assoc::Right || top_node_lvl != bop_node_lvl {
            // The operator takes the whole of what was unwound as its left
            // operand, and stands where that used to. A non-associative node
            // of the same level only gets here as a finished operand (the
            // first thing unwound), and is taken whole too.
            self.set_slot(top_node_p, Some(bop_node));
            self.set_children(bop_node, Some(top_node));
            debug_assert!(
                self.next(top_node).is_none(),
                "the left operand has no sibling yet"
            );
            ast_stack.push(top_node_p);
            ast_stack.push(Slot::Next(top_node));
        } else {
            // Right-associative and equal: the operator steals the right
            // operand of the one above it and becomes that operand instead.
            let top_children = self
                .first_child(top_node)
                .expect("a right-associative operator has its left operand");
            let stolen = self.next(top_children).expect(
                "a right-associative operator unwound past has its right operand \
                 (a closer with nothing to close wraps an unfinished one)",
            );
            self.set_children(bop_node, Some(stolen));
            self.set_slot(Slot::Next(top_children), Some(bop_node));
            let left = self.filled(Slot::Children(bop_node));
            debug_assert!(
                self.next(left).is_none(),
                "the left operand has no sibling yet"
            );
            ast_stack.push(top_node_p);
            ast_stack.push(Slot::Next(top_children));
            ast_stack.push(Slot::Next(left));
            if matches!(self.kind(bop_node), NodeKind::Comparison { .. }) {
                let start = self.start(bop_node);
                self.set_error(input, "E15: Operator is not associative: %.*s", start);
                ret = false;
            }
        }
        ret
    }
}

impl<'a> Index<NodeId> for Ast<'a> {
    type Output = Node<'a>;

    /// [`Ast::node`].
    fn index(&self, id: NodeId) -> &Node<'a> {
        self.node(id)
    }
}
