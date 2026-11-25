//! The token handler for `{` and `}`.
//!
//! A figure brace is the parser's one genuinely ambiguous token: at `{` it
//! could still turn out to be a dictionary literal, a lambda, or a
//! curly-braces name, so the node is created as UnknownFigure and narrowed
//! later -- by the arrow, by a colon, or at the closing brace. The opening
//! brace's highlight chunk is rewritten each time the guess narrows, which is
//! what `opening_hl_idx` is for.

#![forbid(unsafe_code)]

use super::{Flow, ParseType, Parser, Want};
use crate::ast::{Figure, FigureGuesses, NodeId, NodeKind, Slot, stack_top};
use crate::highlight::Group;

/// A brace that can only be a curly-braces name.
const ONLY_IDENT: FigureGuesses = FigureGuesses {
    dict: false,
    lambda: false,
    ident: true,
};

/// A brace that may be any of the three.
const ANYTHING: FigureGuesses = FigureGuesses {
    dict: true,
    lambda: true,
    ident: true,
};

/// A closing brace nothing opened.
const NOTHING: FigureGuesses = FigureGuesses {
    dict: false,
    lambda: false,
    ident: false,
};

/// Give `node` the bookkeeping of a figure brace whose brace has *not* been
/// highlighted yet: the guesses still on the table, and the index the
/// brace's highlight chunk is about to take, so that the guess can be
/// recoloured as it narrows.
///
/// Upstream leaves `opening_hl_idx` uninitialised whenever the caller asked
/// for no highlighting, and in the unexpected-closing-brace arm it leaves it
/// uninitialised outright. Every read of it is behind the same check and the
/// arm that reads it is unreachable for that node, so filling it in here is
/// unobservable.
fn unhighlighted(p: &mut Parser, node: NodeId, guesses: FigureGuesses) {
    let opening_hl_idx = p.highlight_count().unwrap_or(0);
    p.ast.set_fig(
        node,
        Figure {
            guesses,
            opening_hl_idx,
        },
    );
}

/// As [`unhighlighted`], for a brace whose chunk has just been recorded.
fn highlighted(p: &mut Parser, node: NodeId, guesses: FigureGuesses) {
    let opening_hl_idx = p.highlight_count().map_or(0, |count| count - 1);
    p.ast.set_fig(
        node,
        Figure {
            guesses,
            opening_hl_idx,
        },
    );
}

pub(super) fn figure_brace(p: &mut Parser) -> Flow {
    if p.cur_is_closing() {
        return closing_figure_brace(p);
    }
    if p.want == Want::Value {
        p.hl_token(Group::FigureBrace);
        // Value: may be any of a lambda, a dictionary literal and a curly
        // braces name. Though if this is an assignment it may only be a curly
        // braces name.
        let in_assignment = p.cur_pt.is_assignment();
        let node = if in_assignment {
            let node = p.new_node(NodeKind::CurlyBracesIdentifier);
            highlighted(p, node, ONLY_IDENT);
            p.pt_stack.push(ParseType::Expr);
            node
        } else {
            let node = p.new_node(NodeKind::UnknownFigure);
            highlighted(p, node, ANYTHING);
            node
        };
        p.ast.set_slot(p.top_node_p, Some(node));
        p.ast_stack.push(Slot::Children(node));
        if !in_assignment {
            // Upstream opens a lambda argument list unconditionally, but the
            // assignment arm above has already decided the node is a curly
            // braces name -- a `:let` lvalue cannot be a lambda. Every
            // consumer of that parse type then assumes the figure node is
            // still a *candidate* lambda, and on that path it is not: `,`
            // trips an assertion (compiled out upstream, so a curly braces
            // name silently became a Lambda) and `->` walks the AST stack
            // for a Lambda/UnknownFigure that is not there, popping past the
            // bottom. Both were reachable from a plain
            // `nvim_parse_expression(.., 'l', ..)`.
            //
            // Not opening it is the identity on every input that parsed
            // before: the reconciliation at the top of the loop drops the
            // entry for every token except a bare identifier, `,` and `->`
            // -- and `,`/`->` are exactly the two that misbehaved.
            p.pt_stack.push(ParseType::LambdaArguments);
            p.lambda_nodes.push(node);
        }
    } else {
        // Operator: this may only be a part of a curly braces name.
        let Some(slot) = p.open_complex_identifier() else {
            return p.op_missing();
        };
        let node = p.new_node(NodeKind::CurlyBracesIdentifier);
        // The opening brace is highlighted at the end of this arm, so its
        // chunk is the next one to be recorded.
        unhighlighted(p, node, ONLY_IDENT);
        p.ast_stack.push(Slot::Children(node));
        if p.cur_pt.is_assignment() {
            p.pt_stack.push(ParseType::Expr);
        }
        p.want = Want::Value;
        p.ast.set_slot(slot, Some(node));
        p.hl_token(Group::Curly);
    }
    if p.cur_pt.is_assignment() && !p.pt_top().is_assignment() {
        // Subtract 1 for the empty slot at the top.
        debug_assert!(p.want == Want::Value, "a value is wanted");
        p.asgn_level = p.ast_stack.len().wrapping_sub(1);
    }
    Flow::NextToken
}

/// Whether a node is one a `{` makes.
fn is_figure(kind: &NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::UnknownFigure
            | NodeKind::DictLiteral
            | NodeKind::CurlyBracesIdentifier
            | NodeKind::Lambda
    )
}

fn closing_figure_brace(p: &mut Parser) -> Flow {
    // Always drop the topmost value:
    //
    // 1. When a value is not wanted the topmost item is a *finished* left
    //    operand, which may as well be "{@a}" and needs not be finished again.
    // 2. Otherwise it is an empty slot, which nobody wants.
    p.ast_stack.truncate(p.ast_stack.len() - 1);
    let new_top_node_p: Slot;
    let mut unexpected = false;
    if p.ast_stack.is_empty() {
        let node = p.new_node(NodeKind::UnknownFigure);
        unhighlighted(p, node, NOTHING);
        p.ast.set_len(node, 0);
        if p.want != Want::Value {
            let operand = p.ast.slot(p.top_node_p);
            p.ast.set_children(node, operand);
        }
        p.ast.set_slot(p.top_node_p, Some(node));
        new_top_node_p = p.top_node_p;
        unexpected = true;
    } else {
        if p.want == Want::Value
            && !matches!(
                p.ast.kind(p.ast.filled(stack_top(&p.ast_stack, 0))),
                NodeKind::UnknownFigure | NodeKind::Comma
            )
        {
            // The top being UnknownFigure may occur for an empty dictionary
            // literal, while Comma is expected in a non-empty one.
            p.error("E15: Expected value, got closing figure brace: %.*s");
        }
        let mut slot;
        loop {
            slot = p.ast_stack.pop().expect("the stack is not empty");
            if p.ast_stack.is_empty() || is_figure(p.ast.kind(p.ast.filled(slot))) {
                break;
            }
        }
        new_top_node_p = slot;
        let new_top_node = p.ast.filled(new_top_node_p);
        match p.ast.kind(new_top_node) {
            NodeKind::UnknownFigure => {
                if p.ast.first_child(new_top_node).is_none() {
                    // No children of a curly braces node indicates an empty
                    // dictionary.
                    debug_assert!(p.want == Want::Value, "a value is wanted");
                    debug_assert!(
                        p.ast.fig(new_top_node).guesses.dict,
                        "an empty figure brace may still be a dictionary"
                    );
                    p.select_figure_brace_type(new_top_node, NodeKind::DictLiteral, Group::Dict);
                    p.hl_token(Group::Dict);
                } else if p.ast.fig(new_top_node).guesses.ident {
                    p.select_figure_brace_type(
                        new_top_node,
                        NodeKind::CurlyBracesIdentifier,
                        Group::Curly,
                    );
                    p.hl_token(Group::Curly);
                } else {
                    // If by this time the type of the node has not already been
                    // guessed, but it definitely is not a curly braces name,
                    // then it is invalid for sure.
                    p.error_at(
                        "E15: Don't know what figure brace means: %.*s",
                        p.ast.start(new_top_node),
                    );
                    // Reset the opening brace to the invalid figure brace.
                    p.recolour(p.ast.fig(new_top_node).opening_hl_idx, Group::FigureBrace);
                    p.hl_token(Group::FigureBrace);
                }
            }
            NodeKind::DictLiteral => p.hl_token(Group::Dict),
            NodeKind::CurlyBracesIdentifier => p.hl_token(Group::Curly),
            NodeKind::Lambda => p.hl_token(Group::Lambda),
            _ => {
                // No brace opened this one: enclose everything so far in a
                // figure brace that is none of the three, as the branch above
                // does (see `closing_bracket`).
                let node = p.new_node(NodeKind::UnknownFigure);
                unhighlighted(p, node, NOTHING);
                p.ast.set_len(node, 0);
                p.ast.set_children(node, Some(new_top_node));
                p.ast.set_slot(new_top_node_p, Some(node));
                unexpected = true;
            }
        }
    }
    if unexpected {
        debug_assert!(p.ast_stack.is_empty(), "the stack was unwound whole");
        p.error("E15: Unexpected closing figure brace: %.*s");
        p.hl_token(Group::FigureBrace);
    }
    p.ast_stack.push(new_top_node_p);
    p.want = Want::Operator;
    if p.ast_stack.len() <= p.asgn_level {
        // Usually exactly that level, but a closer that does not match the
        // innermost opener (`[a{b]`, or one with nothing to close at all)
        // unwinds past it.
        if p.cur_pt == ParseType::Expr
            && p.pt_stack.len() > 1
            && p.pt_stack[p.pt_stack.len() - 2].is_assignment()
        {
            p.pt_stack.truncate(p.pt_stack.len() - 1);
            p.asgn_level = 0;
        }
    }
    Flow::NextToken
}
