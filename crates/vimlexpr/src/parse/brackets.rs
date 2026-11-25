//! Token handlers for `[`, `]`, `(`, `)` and the `,` and `:` separators that
//! only mean anything inside them (or inside a figure brace, or a ternary).
//!
//! The separators walk the AST stack looking for the construct they belong
//! to; failing to find one is what produces "Comma outside of call, lambda or
//! literal" and its colon counterpart.

#![forbid(unsafe_code)]

use super::{Flow, ParseType, Parser, Want};
use crate::ast::{Level, NodeKind, Slot, stack_top};
use crate::highlight::Group;

/// `,`: valid inside a call, a lambda argument list, a list or a dictionary.
pub(super) fn comma(p: &mut Parser) -> Flow {
    // `{a,,` gets here wanting a lambda argument, after the parse-type
    // reconciliation has already reported it.
    debug_assert!(
        !(p.want == Want::Value && p.cur_pt == ParseType::LambdaArguments) || p.ast.has_error(),
        "a comma among lambda arguments follows an argument, or an error stands"
    );
    if p.want == Want::Value {
        // Value level: a comma appearing here is not valid.
        // Note: in Vim string(,x) gives E116; that is not the case here.
        p.error("E15: Expected value, got comma: %.*s");
        p.put_missing();
    }
    if p.cur_pt == ParseType::LambdaArguments {
        let lambda_node = p.lambda_node();
        debug_assert!(
            p.ast.fig(lambda_node).guesses.lambda || p.ast.has_error(),
            "the open figure brace may still be a lambda, or an error stands"
        );
        p.select_figure_brace_type(lambda_node, NodeKind::Lambda, Group::Lambda);
    }
    if !comma_has_a_home(p) {
        p.error("E15: Comma outside of call, lambda or literal: %.*s");
    }
    let node = p.new_node(NodeKind::Comma);
    p.add_op_node(node);
    p.hl_token(Group::Comma);
    Flow::NextToken
}

/// Walk the AST stack for the construct this comma separates the parts of.
fn comma_has_a_home(p: &Parser) -> bool {
    if p.ast_stack.len() < 2 {
        return false;
    }
    let mut i: usize = 1;
    loop {
        if i >= p.ast_stack.len() {
            return true;
        }
        let node = p.ast.filled(p.ast_stack[p.ast_stack.len() - i - 1]);
        let lvl = p.ast.lvl(node);
        match p.ast.kind(node) {
            NodeKind::Lambda => {
                debug_assert!(
                    p.cur_pt == ParseType::LambdaArguments && p.want == Want::Operator,
                    "a comma inside a lambda separates its arguments"
                );
                return true;
            }
            NodeKind::DictLiteral | NodeKind::ListLiteral | NodeKind::Call => return true,
            NodeKind::Comma | NodeKind::Colon => {}
            _ if lvl > Level::Comma => {}
            _ => return false,
        }
        if i == p.ast_stack.len().wrapping_sub(1) {
            return false;
        }
        i = i.wrapping_add(1);
    }
}

/// The colon's message when no value precedes it.
const COLON_EXPECTED_VALUE: &str = "E15: Expected value, got colon: %.*s";

/// What a `:` belongs to, found by walking the AST stack.
#[derive(Debug, PartialEq, Eq)]
enum ColonHome {
    /// Nothing: a colon outside a dictionary or a ternary.
    Orphan,
    /// The second half of a ternary, which the walk has already entered.
    Ternary,
    /// A slice within a subscript.
    Subscript,
    /// A dictionary literal's key separator.
    Dict,
}

/// Walk the AST stack for what the colon at the cursor belongs to. Finding a
/// ternary closes its value and makes the colon's half the open one; finding
/// an unknown `{` makes it a dictionary.
fn colon_home(p: &mut Parser) -> ColonHome {
    if p.ast_stack.len() < 2 {
        return ColonHome::Orphan;
    }
    let mut can_be_ternary = true;
    // `i` stays below the stack's length: the walk answers at its last
    // entry rather than step past it.
    let mut i: usize = 1;
    loop {
        let node = p.ast.filled(p.ast_stack[p.ast_stack.len() - i - 1]);
        let lvl = p.ast.lvl(node);
        // Assumes the ternary's level is above the comma's.
        match p.ast.kind(node) {
            NodeKind::TernaryValue if can_be_ternary && !p.ast.got_colon(node) => {
                p.ast_stack.truncate(p.ast_stack.len() - i);
                match p.prev_spacing() {
                    Some(spacing) => {
                        let len = p.cur_token.len.wrapping_add(spacing.len);
                        p.ast.set_span(node, spacing.start, len);
                    }
                    None => p.ast.set_span(node, p.cur_token.start, p.cur_token.len),
                }
                p.ast.set_got_colon(node);
                p.add_value_if_missing(COLON_EXPECTED_VALUE);
                let first = p.ast.filled(Slot::Children(node));
                debug_assert!(
                    p.ast.next(first).is_none(),
                    "the first branch has no sibling yet"
                );
                p.ast_stack.push(Slot::Next(first));
                return ColonHome::Ternary;
            }
            NodeKind::UnknownFigure => {
                p.select_figure_brace_type(node, NodeKind::DictLiteral, Group::Dict);
                return ColonHome::Dict;
            }
            NodeKind::DictLiteral => return ColonHome::Dict,
            NodeKind::Subscript => return ColonHome::Subscript,
            NodeKind::Colon => return ColonHome::Orphan,
            _ => {}
        }
        if lvl < Level::TernaryValue {
            if lvl < Level::Comma {
                return ColonHome::Orphan;
            }
            can_be_ternary = false;
        }
        if i == p.ast_stack.len().wrapping_sub(1) {
            return ColonHome::Orphan;
        }
        i = i.wrapping_add(1);
    }
}

/// `:`: the second half of a ternary, a dictionary literal's key separator, or
/// a slice within a subscript.
pub(super) fn colon(p: &mut Parser) -> Flow {
    let home = colon_home(p);
    if home == ColonHome::Subscript {
        if p.want == Want::Value && matches!(p.enclosing_kind(), Some(NodeKind::Subscript)) {
            // Colon immediately following the subscript start: an empty
            // subscript part like a[:2].
            p.put_missing();
        } else {
            p.add_value_if_missing(COLON_EXPECTED_VALUE);
        }
        let node = p.new_node(NodeKind::Colon);
        p.add_op_node(node);
        p.hl_token(Group::SubscriptColon);
    } else {
        if home == ColonHome::Orphan {
            p.error("E15: Colon outside of dictionary or ternary operator: %.*s");
        }
        p.add_value_if_missing(COLON_EXPECTED_VALUE);
        if home == ColonHome::Ternary {
            p.hl_token(Group::TernaryColon);
        } else {
            let node = p.new_node(NodeKind::Colon);
            p.add_op_node(node);
            p.hl_token(Group::Colon);
        }
    }
    p.want = Want::Value;
    Flow::NextToken
}

/// `[`: a list literal where a value is wanted, a subscript where an operator
/// is. `]` closes whichever of the two the stack is inside.
pub(super) fn bracket(p: &mut Parser) -> Flow {
    if p.cur_is_closing() {
        return closing_bracket(p);
    }
    if p.want == Want::Value {
        // Value means list literal or list assignment.
        let node = p.new_node(NodeKind::ListLiteral);
        p.ast.set_slot(p.top_node_p, Some(node));
        p.ast_stack.push(Slot::Children(node));
        if p.cur_pt == ParseType::Assignment {
            // The additional assignment parse type makes it easy to forbid
            // nested lists.
            p.pt_stack.push(ParseType::SingleAssignment);
        } else if p.cur_pt == ParseType::SingleAssignment {
            p.error("E475: Nested lists not allowed when assigning: %.*s");
        }
        p.hl_token(Group::List);
        return Flow::NextToken;
    }
    // Operator means subscript, also in an assignment. But there a subscript
    // may be pretty much any expression, so an expression entry has to be
    // pushed.
    if p.after_spacing() {
        return p.op_missing();
    }
    let node = p.new_node(NodeKind::Subscript);
    p.add_op_node(node);
    p.hl_token(Group::SubscriptBracket);
    if p.cur_pt.is_assignment() {
        debug_assert!(p.want == Want::Value, "a value is wanted");
        // Subtract 1 for the empty slot at the top.
        p.asgn_level = p.ast_stack.len().wrapping_sub(1);
        p.pt_stack.push(ParseType::Expr);
    }
    Flow::NextToken
}

fn closing_bracket(p: &mut Parser) -> Flow {
    // Always drop the topmost value:
    //
    // 1. When a value is not wanted the topmost item is a *finished* left
    //    operand, which may as well be "[@a]" and needs not be finished again.
    // 2. Otherwise it is an empty slot, which nobody wants.
    p.ast_stack.truncate(p.ast_stack.len() - 1);
    let new_top_node_p: Slot;
    let mut unexpected = false;
    if p.ast_stack.is_empty() {
        let node = p.new_node(NodeKind::ListLiteral);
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
                NodeKind::ListLiteral | NodeKind::Comma | NodeKind::Colon
            )
        {
            // It is OK to want a value if
            //
            // 1. it is an empty list literal, in which case the top node is
            //    ListLiteral;
            // 2. it is a list literal with a trailing comma, in which case the
            //    top node is that comma;
            // 3. it is a subscript with a colon but without one of the values,
            //    e.g. "a[:]" or "a[1:]", in which case the top node is a colon.
            p.error("E15: Expected value, got closing bracket: %.*s");
        }
        let mut slot;
        loop {
            slot = p.ast_stack.pop().expect("the stack is not empty");
            if p.ast_stack.is_empty()
                || matches!(
                    p.ast.kind(p.ast.filled(slot)),
                    NodeKind::ListLiteral | NodeKind::Subscript
                )
            {
                break;
            }
        }
        new_top_node_p = slot;
        let new_top_node = p.ast.filled(new_top_node_p);
        match p.ast.kind(new_top_node) {
            NodeKind::ListLiteral => {
                if p.cur_pt.is_assignment() && p.ast.first_child(new_top_node).is_none() {
                    p.error("E475: Unable to assign to empty list: %.*s");
                }
                p.hl_token(Group::List);
            }
            NodeKind::Subscript => p.hl_token(Group::SubscriptBracket),
            _ => {
                // No bracket opened this one: assume everything so far was
                // meant to be enclosed in [], as the branch above and an
                // unexpected `)` do. Left as it was, the next operator would
                // take a finished `1 2` (or an unfinished `a is`) for an open
                // one and splice itself into it.
                let node = p.new_node(NodeKind::ListLiteral);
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
        p.hl_token(Group::List);
    }
    p.ast_stack.push(new_top_node_p);
    p.want = Want::Operator;
    if p.ast_stack.len() <= p.asgn_level {
        // Usually exactly that level, but a closer that does not match the
        // innermost opener (`[a{b]`, or one with nothing to close at all)
        // unwinds past it.
        p.asgn_level = 0;
        if p.cur_pt == ParseType::Assignment {
            debug_assert!(p.ast.has_error(), "an error stands");
        } else if p.cur_pt == ParseType::Expr
            && p.pt_stack.len() > 1
            && p.pt_stack[p.pt_stack.len() - 2].is_assignment()
        {
            p.pt_stack.truncate(p.pt_stack.len() - 1);
        }
    }
    if p.cur_pt == ParseType::SingleAssignment && p.ast_stack.len() == 1 {
        p.pt_stack.truncate(p.pt_stack.len() - 1);
    }
    Flow::NextToken
}

/// `(`: a nested expression where a value is wanted, a function call where an
/// operator is. `)` closes whichever of the two the stack is inside.
pub(super) fn parenthesis(p: &mut Parser) -> Flow {
    if p.cur_is_closing() {
        return closing_parenthesis(p);
    }
    match p.want {
        Want::Value => {
            let node = p.new_node(NodeKind::Nested);
            p.ast.set_slot(p.top_node_p, Some(node));
            p.ast_stack.push(Slot::Children(node));
            p.hl_token(Group::NestingParenthesis);
        }
        Want::Operator => {
            // For some reason "function (args)" is a function call, but
            // "(funcref) (args)" is not. As far as I remember this somehow
            // involves compatibility and Bram was commenting that this is
            // intentionally inconsistent and he is not very happy with the
            // situation himself.
            if p.after_spacing()
                && !matches!(
                    p.ast.kind(p.ast.filled(p.top_node_p)),
                    NodeKind::PlainIdentifier { .. }
                        | NodeKind::ComplexIdentifier
                        | NodeKind::CurlyBracesIdentifier
                )
            {
                return p.op_missing();
            }
            let node = p.new_node(NodeKind::Call);
            p.add_op_node(node);
            p.hl_token(Group::CallingParenthesis);
        }
    }
    p.want = Want::Value;
    Flow::NextToken
}

fn closing_parenthesis(p: &mut Parser) -> Flow {
    if p.want == Want::Value {
        if matches!(p.enclosing_kind(), Some(NodeKind::Call)) {
            // Function call without arguments, this is not an error. But
            // further code does not expect empty slots.
            p.ast_stack.truncate(p.ast_stack.len() - 1);
        } else {
            p.error("E15: Expected value, got parenthesis: %.*s");
            let node = p.new_node(NodeKind::Missing);
            p.ast.set_len(node, 0);
            p.ast.set_slot(p.top_node_p, Some(node));
        }
    } else {
        // Always drop the topmost value: it is a *finished* left operand,
        // which may as well be "(@a)" and needs not be finished again.
        p.ast_stack.truncate(p.ast_stack.len() - 1);
    }
    let is_bracket = |p: &Parser, slot: Slot| {
        matches!(
            p.ast.kind(p.ast.filled(slot)),
            NodeKind::Nested | NodeKind::Call
        )
    };
    let mut new_top_node_p: Option<Slot> = None;
    while !p.ast_stack.is_empty() && !new_top_node_p.is_some_and(|slot| is_bracket(p, slot)) {
        new_top_node_p = p.ast_stack.pop();
    }
    let new_top_node_p = match new_top_node_p {
        Some(slot) if is_bracket(p, slot) => {
            if matches!(p.ast.kind(p.ast.filled(slot)), NodeKind::Nested) {
                p.hl_token(Group::NestingParenthesis);
            } else {
                p.hl_token(Group::CallingParenthesis);
            }
            slot
        }
        popped => {
            // The "always drop the topmost value" branch has got rid of the
            // single value the stack had, so there is nothing known to
            // enclose. Correct this.
            let slot = popped.unwrap_or(p.top_node_p);
            p.error("E15: Unexpected closing parenthesis: %.*s");
            p.hl_token(Group::NestingParenthesis);
            let node = p.ast.new_node(NodeKind::Nested);
            p.ast.set_span(node, p.cur_token.start, 0);
            // Unexpected closing parenthesis: assume everything was meant to
            // be enclosed in ().
            let operand = p.ast.slot(slot);
            p.ast.set_children(node, operand);
            p.ast.set_slot(slot, Some(node));
            debug_assert!(p.ast.next(node).is_none(), "the wrapper has no sibling");
            slot
        }
    };
    p.ast_stack.push(new_top_node_p);
    p.want = Want::Operator;
    Flow::NextToken
}
