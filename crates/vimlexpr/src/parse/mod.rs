//! The state machine behind [`Input::parse`].
//!
//! One token at a time is pulled from the lexer and handed to a handler
//! picked by its class; the handlers live in the submodules (`operators`,
//! `values`, `brackets`, `figure`) and speak to the parse through
//! [`Parser`], which owns everything the loop threads between them, and
//! [`Flow`], which is how a handler tells the loop what to do next.

#![forbid(unsafe_code)]

mod brackets;
mod figure;
mod operators;
mod values;

use crate::ast::{Ast, NodeId, NodeKind, Slot, stack_top};
use crate::highlight::Group;
use crate::input::{Input, Position};
use crate::strings::parse_quoted_string;
use crate::syntax::VarScope;
use crate::token::{LexFlags, Token, TokenKind};

crate::flags::flag_set! {
    /// How an expression is to be parsed.
    pub struct ParseFlags: u8;

    /// Several expressions may follow one another, as `:echo`'s arguments
    /// do: stop at the first token that cannot continue the expression
    /// instead of reporting a missing operator. The cursor is left on that
    /// token, for the next parse.
    const MULTI = 1 << 0;
    /// The characters that end a command (NUL, newline, a lone `|`) are
    /// errors rather than the end of the expression, as they are when the
    /// expression is typed at `<C-r>=`.
    const DISALLOW_EOC = 1 << 1;
    /// Parse what `:let` takes: an lvalue (a name, a subscript, a
    /// curly-braces name or one list of them), an assignment operator and
    /// then an expression.
    const PARSE_LET = 1 << 2;
}

/// What is being parsed at some depth: an expression, or one of the
/// narrower grammars a construct brings with it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ParseType {
    /// A plain expression.
    Expr,
    /// A lambda's argument list, until a figure brace proves not to be one.
    LambdaArguments,
    /// An assignment lvalue.
    Assignment,
    /// One lvalue inside a list of them, where no further list may nest.
    SingleAssignment,
}

impl ParseType {
    /// Whether this is either of the lvalue grammars.
    fn is_assignment(self) -> bool {
        matches!(self, ParseType::Assignment | ParseType::SingleAssignment)
    }
}

/// What the parser expects next.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Want {
    /// An operator, or the end of the expression.
    Operator,
    /// A value.
    Value,
}

/// What a token handler wants the driver to do next.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Flow {
    /// The token is consumed: record it as the previous one and advance the
    /// reader past it.
    NextToken,
    /// Run the token through the dispatcher again. Something the dispatch
    /// depends on changed -- the class it is dispatched as (an invalid token
    /// reports what it was meant to be), or the wanted node after an
    /// operator was spliced in ahead of it.
    Reprocess,
    /// Stop parsing and return what has been built. Deliberately *without*
    /// consuming the token: with [`ParseFlags::MULTI`] the caller resumes
    /// here with a second expression.
    Stop,
}

/// Everything the token loop threads between its stages.
///
/// The first block lives for the whole parse; the second is refreshed for
/// each token before the handlers see it.
#[derive(Debug)]
struct Parser<'a, 's> {
    /// Reader and highlight state, owned by the caller.
    input: &'s mut Input<'a>,
    /// The AST being built, handed back when the parse ends.
    ast: Ast<'a>,
    flags: ParseFlags,

    /// The current branch of the AST:
    ///
    /// - item 0 is the root slot;
    /// - item i is the previous item's last child.
    ///
    /// While the parser wants a value the last item is empty; otherwise it
    /// holds the last *finished* value, e.g. `1` or `+(1, 1)`.
    ast_stack: Vec<Slot>,
    /// What is being parsed: a plain expression, an assignment lvalue, or a
    /// lambda's argument list.
    pt_stack: Vec<ParseType>,
    want: Want,
    /// The token before the current one; `None` before the first.
    prev_token: Option<Token>,
    highlighted_prev_spacing: bool,
    /// The figure brace node of each [`ParseType::LambdaArguments`] entry on
    /// `pt_stack`, innermost last. Upstream kept only the innermost, so a
    /// brace opened inside an argument list that already failed (`{a,{,`)
    /// lost the outer one while its entry stayed on the stack.
    lambda_nodes: Vec<NodeId>,
    /// Stack depth at which the assignment lvalue started, so that closing
    /// its last bracket can pop the assignment parse type again.
    asgn_level: usize,

    /// The token being processed.
    cur_token: Token,
    /// The class the token is dispatched as; only its variant is read. Not
    /// always `cur_token.kind`: an invalid token is re-dispatched as
    /// whatever it was trying to be.
    dispatch: TokenKind,
    /// Whether anything about this token has been rejected. Drives the
    /// choice between a group's two highlight names, and handlers flip it
    /// mid-token expecting later highlights to follow.
    is_invalid: bool,
    /// Lexer flags derived from the parse state, fixed for this token even
    /// when it is dispatched more than once.
    lexer_flags: LexFlags,
    /// Whether the enclosing node is an as-yet-undecided `d.key`.
    is_concat_or_subscript: bool,
    /// The line the token was read from.
    line: &'a [u8],
    /// The slot the token's value node goes into: the top of the AST stack.
    top_node_p: Slot,
    /// Whether this token is a dictionary key rather than a value.
    node_is_key: bool,
    /// The parse type in force for this token.
    cur_pt: ParseType,
}

impl<'a, 's> Parser<'a, 's> {
    fn new(input: &'s mut Input<'a>, flags: ParseFlags) -> Self {
        let mut pt_stack = vec![ParseType::Expr];
        if flags.has(ParseFlags::PARSE_LET) {
            pt_stack.push(ParseType::Assignment);
        }
        let blank = Token {
            start: Position::default(),
            len: 0,
            kind: TokenKind::EndOfCommand,
        };
        Parser {
            input,
            ast: Ast::new(),
            flags,
            ast_stack: vec![Slot::Root],
            pt_stack,
            want: Want::Value,
            prev_token: None,
            highlighted_prev_spacing: false,
            lambda_nodes: Vec::new(),
            asgn_level: 0,
            cur_token: blank,
            dispatch: blank.kind,
            is_invalid: false,
            lexer_flags: LexFlags::NONE,
            is_concat_or_subscript: false,
            line: &[],
            top_node_p: Slot::Root,
            node_is_key: false,
            cur_pt: ParseType::Expr,
        }
    }

    /// The innermost parse type.
    fn pt_top(&self) -> ParseType {
        self.pt_stack[self.pt_stack.len() - 1]
    }

    /// Whether another expression could follow this one. `:echo @a @a` is
    /// valid; `:echo (@a @a)` is not.
    fn may_have_next_expr(&self) -> bool {
        self.ast_stack.len() == 1
    }

    /// Peek at the next token with the flags this parse state calls for.
    fn peek_token(&self) -> Token {
        let by_want = match self.want {
            Want::Operator => LexFlags::FORBID_SCOPE,
            Want::Value => LexFlags::IS_NOT_CMP,
        };
        self.input.peek_token(by_want | self.lexer_flags)
    }

    /// The spacing token right before the current one, if that is what
    /// precedes it.
    fn prev_spacing(&self) -> Option<Token> {
        self.prev_token
            .filter(|token| token.kind == TokenKind::Spacing)
    }

    /// Whether spacing separates the current token from the one before it.
    fn after_spacing(&self) -> bool {
        self.prev_spacing().is_some()
    }

    /// Whether the current token is a closing bracket, brace or
    /// parenthesis.
    fn cur_is_closing(&self) -> bool {
        matches!(
            self.cur_token.kind,
            TokenKind::Bracket { closing: true }
                | TokenKind::FigureBrace { closing: true }
                | TokenKind::Parenthesis { closing: true }
        )
    }

    /// Whether the current token is a bare name: no scope, no `#`.
    fn cur_is_bare_identifier(&self) -> bool {
        matches!(
            self.cur_token.kind,
            TokenKind::Identifier {
                scope: VarScope::Missing,
                autoload: false,
            }
        )
    }

    /// How many highlight chunks have been recorded so far; `None` when the
    /// caller asked for no highlighting.
    fn highlight_count(&self) -> Option<usize> {
        self.input.highlight_count()
    }

    /// Rewrite the highlight group of a chunk already recorded, as the guess
    /// at what a figure brace is narrows. A no-op without highlighting.
    fn recolour(&mut self, index: usize, group: Group) {
        self.input.recolour(index, group, self.is_invalid);
    }

    /// `len` bytes of the line the current token came from, from `col`. The
    /// lines are the caller's for the whole parse, so a node may hold on to
    /// this.
    fn line_slice(&self, col: usize, len: usize) -> &'a [u8] {
        &self.line[col..col + len]
    }

    /// The byte at `col` of the line the current token came from.
    fn line_byte(&self, col: usize) -> u8 {
        self.line[col]
    }

    /// Highlight the whole current token.
    fn hl_token(&mut self, group: Group) {
        self.hl_at(self.cur_token.start, self.cur_token.len, group);
    }

    /// Highlight a stretch of the line, as valid or invalid as the current
    /// token is at this moment.
    fn hl_at(&mut self, pos: Position, len: usize, group: Group) {
        self.input.highlight(pos, len, group, self.is_invalid);
    }

    /// Allocate a node spanning the current token, and the spacing before
    /// it if there was any.
    fn new_node(&mut self, kind: NodeKind<'a>) -> NodeId {
        let node = self.ast.new_node(kind);
        match self.prev_spacing() {
            Some(spacing) => {
                let len = self.cur_token.len.wrapping_add(spacing.len);
                self.ast.set_span(node, spacing.start, len);
            }
            None => self
                .ast
                .set_span(node, self.cur_token.start, self.cur_token.len),
        }
        node
    }

    /// Reject the token and record `message` as the parse error, unless an
    /// earlier error already stands.
    fn error(&mut self, message: &'static str) {
        self.error_at(message, self.cur_token.start);
    }

    /// As [`Self::error`], reported at an explicit position.
    fn error_at(&mut self, message: &'static str, at: Position) {
        self.is_invalid = true;
        self.ast.set_error(self.input, message, at);
    }

    /// Hand an operator node to the shunting yard; a value is wanted next.
    fn add_op_node(&mut self, node: NodeId) {
        self.is_invalid |= !self.ast.handle_bop(self.input, &mut self.ast_stack, node);
        self.want = Want::Value;
    }

    /// Stand a Missing node in for the value an operator was expecting, as
    /// in `* 5`.
    fn add_value_if_missing(&mut self, message: &'static str) {
        if self.want == Want::Value {
            self.error(message);
            self.put_missing();
        }
    }

    /// Put a Missing node of no length where a value is wanted; an operator
    /// is wanted next.
    fn put_missing(&mut self) {
        let node = self.new_node(NodeKind::Missing);
        self.ast.set_len(node, 0);
        self.ast.set_slot(self.top_node_p, Some(node));
        self.want = Want::Operator;
    }

    /// The figure brace whose lambda argument list is open: `cur_pt` is
    /// [`ParseType::LambdaArguments`].
    #[track_caller]
    fn lambda_node(&self) -> NodeId {
        *self
            .lambda_nodes
            .last()
            .expect("an open lambda argument list has its figure brace")
    }

    /// Close the innermost lambda argument list: its parse type (on top of
    /// `pt_stack`) and its figure brace.
    fn pop_lambda_arguments(&mut self) {
        debug_assert!(
            self.pt_top() == ParseType::LambdaArguments,
            "lambda arguments are open"
        );
        self.pt_stack.truncate(self.pt_stack.len() - 1);
        self.lambda_nodes.truncate(self.lambda_nodes.len() - 1);
    }

    /// Two values in a row, as in `:echo @a @a`.
    ///
    /// With [`ParseFlags::MULTI`] and nothing but the root on the stack the
    /// caller gets to start a second expression at this token; otherwise an
    /// OpMissing operator is spliced in and the token is dispatched again,
    /// this time in value position.
    fn op_missing(&mut self) -> Flow {
        if self.flags.has(ParseFlags::MULTI) && self.may_have_next_expr() {
            return Flow::Stop;
        }
        debug_assert!(
            self.ast.slot(self.top_node_p).is_some(),
            "a value precedes the missing operator"
        );
        self.error("E15: Missing operator: %.*s");
        let node = self.new_node(NodeKind::OpMissing);
        self.ast.set_len(node, 0);
        self.add_op_node(node);
        Flow::Reprocess
    }

    /// Commit a figure brace node to a kind now that it is known, and
    /// recolour its opening brace to match.
    fn select_figure_brace_type(&mut self, node: NodeId, new_kind: NodeKind<'a>, group: Group) {
        assert!(
            matches!(self.ast.kind(node), NodeKind::UnknownFigure)
                || *self.ast.kind(node) == new_kind,
            "the node is still an unknown figure brace, or already the new kind"
        );
        self.ast.set_kind(node, new_kind);
        self.recolour(self.ast.fig(node).opening_hl_idx, group);
    }

    /// Open a complex identifier -- `a{b}c` and friends -- around the value
    /// already on the stack, and answer the slot the caller's new
    /// identifier node goes into.
    ///
    /// `None` means this cannot be a part of a complex identifier after all,
    /// and the caller must report a missing operator: either there is
    /// spacing before it, or what precedes it is not an identifier.
    fn open_complex_identifier(&mut self) -> Option<Slot> {
        debug_assert!(self.want == Want::Operator, "an operator is wanted");
        if self.after_spacing() {
            return None;
        }
        match self.ast.kind(self.ast.filled(self.top_node_p)) {
            // TODO(ZyX-I): Extend syntax to allow ${expr}. This is needed to
            // handle environment variables like those bash uses for
            // `export -f`: their names consist not only of alphanumeric
            // characters.
            NodeKind::ComplexIdentifier
            | NodeKind::PlainIdentifier { .. }
            | NodeKind::CurlyBracesIdentifier => {}
            _ => return None,
        }
        let node = self.new_node(NodeKind::ComplexIdentifier);
        self.ast.set_len(node, 0);
        let operand = self.ast.slot(self.top_node_p);
        self.ast.set_children(node, operand);
        self.ast.set_slot(self.top_node_p, Some(node));
        let slot = Slot::Next(operand.expect("an identifier precedes it"));
        self.ast_stack.push(slot);
        debug_assert!(self.ast.slot(slot).is_none(), "the new slot is empty");
        Some(slot)
    }

    /// The kind of the node the slot one below the top of the stack holds.
    fn enclosing_kind(&self) -> Option<&NodeKind<'a>> {
        (self.ast_stack.len() > 1).then(|| {
            self.ast
                .kind(self.ast.filled(stack_top(&self.ast_stack, 1)))
        })
    }

    /// The whole parse: one iteration of the loop per token.
    fn run(&mut self) {
        loop {
            let (in_subscript, in_concat) = match self.enclosing_kind() {
                Some(NodeKind::ConcatOrSubscript) => (true, true),
                Some(NodeKind::Concat) => (false, true),
                _ => (false, false),
            };
            self.is_concat_or_subscript = self.want == Want::Value && in_subscript;
            let allow_float = self.want == Want::Value && !in_concat;
            self.lexer_flags = LexFlags::FORBID_EOC.when(self.flags.has(ParseFlags::DISALLOW_EOC))
                | LexFlags::ALLOW_FLOAT.when(allow_float);
            self.cur_token = self.peek_token();
            if self.cur_token.kind == TokenKind::EndOfCommand {
                break;
            }
            self.dispatch = self.cur_token.kind;
            self.is_invalid = matches!(self.dispatch, TokenKind::Invalid { .. });
            let flow = loop {
                match self.process_token() {
                    Flow::Reprocess => {}
                    flow => break flow,
                }
            };
            if flow == Flow::Stop {
                break;
            }
            self.prev_token = Some(self.cur_token);
            self.highlighted_prev_spacing = false;
            self.input.advance(self.cur_token.len);
        }
        self.finish();
    }

    /// Refresh the per-token state and hand the token to its class handler.
    fn process_token(&mut self) -> Flow {
        // May use different flags this time.
        self.cur_token = self.peek_token();
        if self.dispatch == TokenKind::Spacing {
            if self.is_invalid {
                self.hl_token(Group::Spacing);
            }
            // Otherwise do not do anything: let regular spacing be highlighted
            // as normal. This also allows later to highlight spacing as
            // invalid.
            return Flow::NextToken;
        } else if let (true, Some(spacing), false) = (
            self.is_invalid,
            self.prev_spacing(),
            self.highlighted_prev_spacing,
        ) {
            self.hl_at(spacing.start, spacing.len, Group::Spacing);
            self.is_invalid = false;
            self.highlighted_prev_spacing = true;
        }
        self.line = self
            .input
            .line(self.cur_token.start.line)
            .expect("a token comes from a line of the input");
        self.top_node_p = stack_top(&self.ast_stack, 0);
        self.check_stack_invariants();

        // Note: in Vim whether expression "cond?d.a:2" is valid depends both
        // on "cond" and whether "d" is a dictionary: the expression is valid
        // if the condition is true and "d" is a dictionary. This parser does
        // not allow such ambiguity, especially because it simply can't:
        // whether "d" is a dictionary is not known at parsing time.
        //
        // Here the example will always contain a concat with "a:2" sucking the
        // colon, making the expression invalid both because there is no longer
        // a spare colon for the ternary and because concatenating a dictionary
        // with anything is not valid.
        self.node_is_key = self.is_concat_or_subscript
            && (self.cur_is_bare_identifier()
                || matches!(self.cur_token.kind, TokenKind::Number { .. }))
            && !self.after_spacing();
        if self.is_concat_or_subscript && !self.node_is_key {
            // Note: in Vim "d. a" (this is the reason behind the spacing part
            // of the condition) as well as any other "d.{expr}" where
            // "{expr}" does not look like a key is invalid whenever "d"
            // happens to be a dictionary. Since the parser has no idea
            // whether the preceding expression is actually a dictionary it
            // can't outright reject anything, so it turns ConcatOrSubscript
            // into Concat instead.
            let enclosing = self.ast.filled(stack_top(&self.ast_stack, 1));
            self.ast.set_kind(enclosing, NodeKind::Concat);
        }
        if let Some(flow) = self.reconcile_parse_type() {
            return flow;
        }
        self.cur_pt = self.pt_top();
        debug_assert_eq!(
            self.lambda_nodes.len(),
            self.pt_stack
                .iter()
                .filter(|&&pt| pt == ParseType::LambdaArguments)
                .count(),
            "one figure brace per open lambda argument list"
        );
        self.dispatch()
    }

    /// The stack invariants upstream checked under `#ifndef NDEBUG`: item 0
    /// is the root slot, and item i + 1 points at item i's *last* child.
    ///
    /// Debug-only, as upstream's is. The walk is linear in the depth of the
    /// stack and runs once per token, so leaving it on makes every parse
    /// quadratic in its nesting: at 8,000 nested parentheses it is **98% of
    /// the run** -- 1,630 ms of 1,658.
    fn check_stack_invariants(&self) {
        if !cfg!(debug_assertions) {
            return;
        }
        let want_value = self.want == Want::Value;
        let ast = &self.ast;
        debug_assert!(
            want_value == ast.slot(self.top_node_p).is_none(),
            "the top slot is empty exactly while a value is wanted"
        );
        debug_assert!(
            self.ast_stack[0] == Slot::Root,
            "the stack starts at the root slot"
        );
        let last = self.ast_stack.len().saturating_sub(1);
        for (i, (&slot, &next)) in self.ast_stack.iter().zip(&self.ast_stack[1..]).enumerate() {
            let item_null = want_value && i + 1 == last;
            let node = ast.filled(slot);
            let first = ast.first_child(node);
            let second = first.and_then(|first| ast.next(first));
            debug_assert!(
                next == Slot::Children(node)
                    && (if item_null {
                        first.is_none()
                    } else {
                        first.is_some() && second.is_none()
                    })
                    || first.is_some_and(|first| next == Slot::Next(first))
                        && (if item_null {
                            second.is_none()
                        } else {
                            second.is_some_and(|second| ast.next(second).is_none())
                        }),
                "item {i} + 1 is the last child slot of item {i}"
            );
        }
    }

    /// Pop parse type stack items that this token proves wrong: an
    /// as-yet-undecided figure brace that cannot be a lambda after all, or an
    /// assignment lvalue that this token cannot be part of.
    fn reconcile_parse_type(&mut self) -> Option<Flow> {
        let is_single_assignment = self.pt_top() == ParseType::SingleAssignment;
        let tok = self.dispatch;
        match self.pt_top() {
            ParseType::LambdaArguments => {
                let is_arrow = tok == TokenKind::Arrow;
                if self.want == Want::Operator && tok != TokenKind::Comma && !is_arrow
                    || self.want == Want::Value && !self.cur_is_bare_identifier() && !is_arrow
                {
                    let lambda_node = self.lambda_node();
                    self.ast.forbid_lambda(lambda_node);
                    let first = self.ast.first_child(lambda_node);
                    if first.is_some_and(|first| *self.ast.kind(first) == NodeKind::Comma) {
                        // A comma child means the parser has already seen at
                        // least "{arg1,", so the node cannot possibly be
                        // anything but a lambda.
                        //
                        // Vim may give E121 or E720 here, but neither looks
                        // right: both are results of reevaluating a
                        // possibly-lambda node as a dictionary, and that is not
                        // going to happen.
                        self.error("E15: Expected lambda arguments list or arrow: %.*s");
                    } else {
                        // Else it may appear that the possibly-lambda node is
                        // actually a dictionary or a curly-braces-name
                        // identifier.
                        self.pop_lambda_arguments();
                    }
                }
            }
            ParseType::SingleAssignment | ParseType::Assignment => {
                let is_bracket = matches!(tok, TokenKind::Bracket { .. });
                let is_identifier = matches!(tok, TokenKind::Identifier { .. });
                let is_opening_figure =
                    matches!(tok, TokenKind::FigureBrace { .. }) && !self.cur_is_closing();
                if self.want == Want::Value
                    && !is_bracket
                    && !is_identifier
                    && !is_opening_figure
                    && !(self.node_is_key && matches!(tok, TokenKind::Number { .. }))
                    && !matches!(
                        tok,
                        TokenKind::Environment
                            | TokenKind::Option { .. }
                            | TokenKind::Register { .. }
                    )
                {
                    self.error("E15: Expected value part of assignment lvalue: %.*s");
                    self.pt_stack.truncate(self.pt_stack.len() - 1);
                } else if self.want == Want::Operator
                    && !is_bracket
                    && !is_opening_figure
                    && tok != TokenKind::Dot
                    && (tok != TokenKind::Comma || !is_single_assignment)
                    && !matches!(tok, TokenKind::Assignment(_))
                    // Curly brace identifiers: these contain a plain identifier
                    // or another curly brace where an operator is wanted.
                    && !((is_identifier || is_opening_figure) && !self.after_spacing())
                {
                    if self.flags.has(ParseFlags::MULTI) && self.may_have_next_expr() {
                        return Some(Flow::Stop);
                    }
                    self.error("E15: Expected assignment operator or subscript: %.*s");
                    self.pt_stack.truncate(self.pt_stack.len() - 1);
                }
                debug_assert!(!self.pt_stack.is_empty(), "the expression entry stays");
            }
            ParseType::Expr => {}
        }
        None
    }

    /// Hand the token to the handler for its class.
    fn dispatch(&mut self) -> Flow {
        match self.dispatch {
            TokenKind::Spacing | TokenKind::EndOfCommand => {
                unreachable!("the token loop handles these itself")
            }
            TokenKind::Invalid { .. } => {
                let TokenKind::Invalid { intended, message } = self.cur_token.kind else {
                    unreachable!("an invalid token is invalid however often it is read")
                };
                self.error_at(message, self.cur_token.start);
                // Dispatch it again as whatever it was trying to be.
                self.dispatch = intended.as_kind();
                Flow::Reprocess
            }
            TokenKind::Register { .. } => values::register(self),
            TokenKind::Option { .. } => values::option(self),
            TokenKind::Environment => values::environment(self),
            TokenKind::Number { .. } => values::number(self),
            TokenKind::Identifier { .. } => values::plain_identifier(self),
            TokenKind::DoubleQuotedString { .. } | TokenKind::SingleQuotedString { .. } => {
                values::quoted_string(self)
            }
            TokenKind::Plus => operators::plus(self),
            TokenKind::Minus => operators::minus(self),
            TokenKind::Or => operators::or(self),
            TokenKind::And => operators::and(self),
            TokenKind::Multiply | TokenKind::Divide | TokenKind::Modulo => {
                operators::multiplication(self)
            }
            TokenKind::Not => operators::not(self),
            TokenKind::Comparison { .. } => operators::comparison(self),
            TokenKind::Dot => operators::dot(self),
            TokenKind::Question => operators::question(self),
            TokenKind::Arrow => operators::arrow(self),
            TokenKind::Assignment(_) => operators::assignment(self),
            TokenKind::Comma => brackets::comma(self),
            TokenKind::Colon => brackets::colon(self),
            TokenKind::Bracket { .. } => brackets::bracket(self),
            TokenKind::Parenthesis { .. } => brackets::parenthesis(self),
            TokenKind::FigureBrace { .. } => figure::figure_brace(self),
        }
    }

    /// Decode the current token's string literal, noting what Vim would
    /// complain of in it.
    fn decode_quoted_string(&mut self) -> Option<Vec<u8>> {
        let literal = parse_quoted_string(self.input, self.cur_token, self.is_invalid);
        for at in literal.bad_keys {
            self.ast.note_bad_key_escape(at);
        }
        literal.value
    }

    /// End of the expression: report whatever the stack was still waiting for.
    fn finish(&mut self) {
        // LambdaArguments is excepted because its presence means a better
        // error message comes out of the other branch.
        if self.want == Want::Value && self.pt_top() != ParseType::LambdaArguments {
            let pos = self.input.position();
            self.error_at("E15: Expected value, got EOC: %.*s", pos);
            return;
        }
        if self.ast_stack.len() == 1 {
            return;
        }
        // Something may be wrong, check whether it really is. The root slot
        // is never dropped, so "!= 1" is the same as "> 1".
        //
        // The topmost item is a *finished* value -- it may hold an already
        // finished nested expression -- so it must not be analyzed.
        self.ast_stack.truncate(self.ast_stack.len() - 1);
        while !self.ast.has_error() {
            let Some(slot) = self.ast_stack.pop() else {
                break;
            };
            // This should only happen when a value was wanted.
            let node = self.ast.filled(slot);
            // TODO(ZyX-I): Rehighlight as invalid?
            let message = match self.ast.kind(node) {
                // The error should've been already reported.
                NodeKind::OpMissing | NodeKind::Missing => continue,
                NodeKind::Call => "E116: Missing closing parenthesis for function call: %.*s",
                NodeKind::Nested => "E110: Missing closing parenthesis for nested expression: %.*s",
                // For whatever reason "[1" yields "E696: Missing comma in
                // list" in Vim while "[1," yields E697.
                NodeKind::ListLiteral => "E697: Missing end of List ']': %.*s",
                // The same problem as with the list literal, E722 (missing
                // comma) vs E723, but additionally just "{" yields only E15.
                NodeKind::DictLiteral => "E723: Missing end of Dictionary '}': %.*s",
                NodeKind::UnknownFigure => "E15: Missing closing figure brace: %.*s",
                NodeKind::Lambda => "E15: Missing closing figure brace for lambda: %.*s",
                // Upstream `abort()`s here, on the premise that until the
                // trailing "}" a curly braces identifier cannot be told from a
                // Dict and so can never be left unfinished on the stack. The
                // premise is false: a `{` in *operator* position is a curly
                // braces name from the moment it is lexed (see
                // `figure::figure_brace`'s else arm), so any unterminated one
                // reaches this loop. `nvim_parse_expression('a{b')` -- no
                // flags -- killed the process. It is an unclosed figure brace
                // like any other; say so.
                NodeKind::CurlyBracesIdentifier => "E15: Missing closing figure brace: %.*s",
                // These are plain values and not containers; they can only
                // show up in the topmost stack element, which was
                // unconditionally popped above.
                NodeKind::Integer(_)
                | NodeKind::Float(_)
                | NodeKind::SingleQuotedString { .. }
                | NodeKind::DoubleQuotedString { .. }
                | NodeKind::Option { .. }
                | NodeKind::Environment { .. }
                | NodeKind::Register { .. }
                | NodeKind::PlainIdentifier { .. }
                | NodeKind::PlainKey { .. } => unreachable!("a plain value is only ever on top"),
                // Actually Vim throws E109 in more cases.
                NodeKind::TernaryValue if !self.ast.got_colon(node) => {
                    "E109: Missing ':' after '?': %.*s"
                }
                // Everything else is either only valid inside something that
                // has to be closed -- and so is caught later -- or is fine to
                // see in the stack.
                _ => continue,
            };
            let start = self.ast.start(node);
            self.error_at(message, start);
        }
    }
}

impl<'a> Input<'a> {
    /// Parse one expression from the cursor on, leaving the cursor where
    /// the parse stopped: at the end of the input, on the character that
    /// ended the command, or (with [`ParseFlags::MULTI`]) on the token the
    /// next expression starts with.
    ///
    /// Nothing is evaluated, and a parse never fails: there is a tree for
    /// whatever was read, and [`Ast::error`] says what was first wrong with
    /// it. The tree borrows the input's lines.
    ///
    /// ```
    /// use vimlexpr::{Input, ParseFlags};
    ///
    /// // `:echo`'s arguments: expressions one after another.
    /// let mut input = Input::new("'a' 42 [x]");
    /// let mut roots = Vec::new();
    /// while input.position().line == 0 {
    ///     let ast = input.parse(ParseFlags::MULTI);
    ///     assert!(ast.error().is_none());
    ///     roots.push(ast[ast.root().unwrap()].kind.name());
    /// }
    /// assert_eq!(roots, ["SingleQuotedString", "Integer", "ListLiteral"]);
    /// ```
    pub fn parse(&mut self, flags: ParseFlags) -> Ast<'a> {
        let mut parser = Parser::new(self, flags);
        parser.run();
        parser.ast.check_children();
        parser.ast
    }
}
