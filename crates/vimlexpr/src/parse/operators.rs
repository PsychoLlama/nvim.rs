//! Token handlers for the operators: the arithmetic, logical, comparison and
//! assignment tokens, plus the ternary and the lambda arrow.

#![forbid(unsafe_code)]

use super::{Flow, ParseType, Parser, Want};
use crate::ast::{NodeKind, Slot, stack_top};
use crate::highlight::Group;
use crate::syntax::{AssignOp, CaseStrategy, CompareOp};
use crate::token::TokenKind;

/// `+`: a unary sign where a value is wanted, an addition where an operator
/// is.
pub(super) fn plus(p: &mut Parser) -> Flow {
    if p.want == Want::Value {
        // Value level: assume unary operator.
        let node = p.new_node(NodeKind::UnaryPlus);
        p.ast.set_slot(p.top_node_p, Some(node));
        p.ast_stack.push(Slot::Children(node));
        p.hl_token(Group::UnaryPlus);
    } else {
        let node = p.new_node(NodeKind::BinaryPlus);
        p.add_op_node(node);
        p.hl_token(Group::BinaryPlus);
    }
    p.want = Want::Value;
    Flow::NextToken
}

/// `-`: a unary sign where a value is wanted, a subtraction where an operator
/// is.
pub(super) fn minus(p: &mut Parser) -> Flow {
    if p.want == Want::Value {
        // Value level: assume unary operator.
        let node = p.new_node(NodeKind::UnaryMinus);
        p.ast.set_slot(p.top_node_p, Some(node));
        p.ast_stack.push(Slot::Children(node));
        p.hl_token(Group::UnaryMinus);
    } else {
        let node = p.new_node(NodeKind::BinaryMinus);
        p.add_op_node(node);
        p.hl_token(Group::BinaryMinus);
    }
    p.want = Want::Value;
    Flow::NextToken
}

/// `||`.
pub(super) fn or(p: &mut Parser) -> Flow {
    p.add_value_if_missing("E15: Unexpected or operator: %.*s");
    let node = p.new_node(NodeKind::Or);
    p.hl_token(Group::Or);
    p.add_op_node(node);
    Flow::NextToken
}

/// `&&`.
pub(super) fn and(p: &mut Parser) -> Flow {
    p.add_value_if_missing("E15: Unexpected and operator: %.*s");
    let node = p.new_node(NodeKind::And);
    p.hl_token(Group::And);
    p.add_op_node(node);
    Flow::NextToken
}

/// `*`, `/` and `%`.
pub(super) fn multiplication(p: &mut Parser) -> Flow {
    p.add_value_if_missing("E15: Unexpected multiplication-like operator: %.*s");
    let (kind, group) = match p.cur_token.kind {
        TokenKind::Divide => (NodeKind::Division, Group::Division),
        TokenKind::Modulo => (NodeKind::Mod, Group::Mod),
        _ => (NodeKind::Multiplication, Group::Multiplication),
    };
    let node = p.new_node(kind);
    p.hl_token(group);
    p.add_op_node(node);
    Flow::NextToken
}

/// `!`.
pub(super) fn not(p: &mut Parser) -> Flow {
    if p.want == Want::Operator {
        return p.op_missing();
    }
    let node = p.new_node(NodeKind::Not);
    p.ast.set_slot(p.top_node_p, Some(node));
    p.ast_stack.push(Slot::Children(node));
    p.hl_token(Group::Not);
    Flow::NextToken
}

/// `==`, `<`, `=~` and the rest, with their optional `#`/`?` case modifier.
pub(super) fn comparison(p: &mut Parser) -> Flow {
    p.add_value_if_missing("E15: Expected value, got comparison operator: %.*s");
    let (op, case, invert) = match p.cur_token.kind {
        TokenKind::Comparison { op, case, invert } => (op, case, invert),
        _ => (CompareOp::Equal, CaseStrategy::UseOption, false),
    };
    let node = p.new_node(NodeKind::Comparison { op, case, invert });
    p.add_op_node(node);
    if case != CaseStrategy::UseOption {
        p.hl_at(
            p.cur_token.start,
            p.cur_token.len.wrapping_sub(1),
            Group::Comparison,
        );
        p.hl_at(
            p.cur_token.start.shifted(p.cur_token.len.wrapping_sub(1)),
            1,
            Group::ComparisonModifier,
        );
    } else {
        p.hl_token(Group::Comparison);
    }
    p.want = Want::Value;
    Flow::NextToken
}

/// `.`: concatenation, or a subscript when there is no spacing before it.
pub(super) fn dot(p: &mut Parser) -> Flow {
    p.add_value_if_missing("E15: Unexpected dot: %.*s");
    let node = if p.after_spacing() {
        if p.cur_pt == ParseType::Assignment {
            p.error("E15: Cannot concatenate in assignments: %.*s");
        }
        let node = p.new_node(NodeKind::Concat);
        p.hl_token(Group::Concat);
        node
    } else {
        let node = p.new_node(NodeKind::ConcatOrSubscript);
        p.hl_token(Group::ConcatOrSubscript);
        node
    };
    p.add_op_node(node);
    Flow::NextToken
}

/// `?`: opens a ternary, whose second operand is a TernaryValue node waiting
/// for its colon.
pub(super) fn question(p: &mut Parser) -> Flow {
    p.add_value_if_missing("E15: Expected value, got question mark: %.*s");
    let node = p.new_node(NodeKind::Ternary);
    p.add_op_node(node);
    p.hl_token(Group::Ternary);
    let ter_val_node = p.new_node(NodeKind::TernaryValue);
    let first = p.ast.filled(Slot::Children(node));
    debug_assert!(
        p.ast.next(first).is_none(),
        "the condition has no sibling yet"
    );
    debug_assert!(
        stack_top(&p.ast_stack, 0) == Slot::Next(first),
        "the top slot is the one after the condition"
    );
    p.ast
        .set_slot(stack_top(&p.ast_stack, 0), Some(ter_val_node));
    p.ast_stack.push(Slot::Children(ter_val_node));
    Flow::NextToken
}

/// `->`: closes a lambda's argument list, or is reported as misplaced.
pub(super) fn arrow(p: &mut Parser) -> Flow {
    // A closer may have unwound the AST stack past an argument list that had
    // already failed (`{a,]->`), leaving its parse type behind: that list is
    // gone, and this arrow is outside of it.
    while p.cur_pt == ParseType::LambdaArguments {
        let lambda_node = p.lambda_node();
        if p.ast_stack
            .iter()
            .any(|&slot| p.ast.slot(slot) == Some(lambda_node))
        {
            break;
        }
        debug_assert!(
            p.ast.has_error(),
            "only a failed argument list is left behind"
        );
        p.pop_lambda_arguments();
        p.cur_pt = p.pt_top();
    }
    if p.cur_pt == ParseType::LambdaArguments {
        let lambda_node = p.lambda_node();
        p.pop_lambda_arguments();
        if p.want == Want::Value {
            // Wanting a value means a trailing comma and an empty slot at
            // the top of the stack.
            p.ast_stack.truncate(p.ast_stack.len() - 1);
        }
        // Down to the brace, which the loop above found on the stack.
        while p.ast.slot(stack_top(&p.ast_stack, 0)) != Some(lambda_node) {
            p.ast_stack.truncate(p.ast_stack.len() - 1);
        }
        p.select_figure_brace_type(lambda_node, NodeKind::Lambda, Group::Lambda);
        let node = p.new_node(NodeKind::Arrow);
        match p.ast.first_child(lambda_node) {
            None => {
                debug_assert!(p.want == Want::Value, "a value is wanted");
                p.ast.set_children(lambda_node, Some(node));
                p.ast_stack.push(Slot::Children(lambda_node));
            }
            Some(first) => {
                debug_assert!(
                    p.ast.next(first).is_none(),
                    "the arguments have no sibling yet"
                );
                p.ast.set_slot(Slot::Next(first), Some(node));
                p.ast_stack.push(Slot::Next(first));
            }
        }
        p.ast_stack.push(Slot::Children(node));
    } else {
        // Only the first branch is valid.
        p.add_value_if_missing("E15: Unexpected arrow: %.*s");
        p.error("E15: Arrow outside of lambda: %.*s");
        let node = p.new_node(NodeKind::Arrow);
        p.add_op_node(node);
    }
    p.want = Want::Value;
    p.hl_token(Group::Arrow);
    Flow::NextToken
}

/// `=`, `+=`, `-=` and `.=`: only valid while parsing an assignment lvalue.
pub(super) fn assignment(p: &mut Parser) -> Flow {
    if p.cur_pt == ParseType::Assignment {
        p.pt_stack.truncate(p.pt_stack.len() - 1);
    } else if p.cur_pt == ParseType::SingleAssignment {
        p.pt_stack.truncate(p.pt_stack.len() - 2);
        p.error("E475: Expected closing bracket to end list assignment lvalue: %.*s");
    } else {
        p.error("E15: Misplaced assignment: %.*s");
    }
    debug_assert!(!p.pt_stack.is_empty(), "the expression entry stays");
    // A misplaced `=` can also come among lambda arguments (`{a,=`), after
    // the parse-type reconciliation has reported them.
    debug_assert!(
        p.pt_top() == ParseType::Expr || p.ast.has_error(),
        "an expression is being parsed, or an error stands"
    );
    p.add_value_if_missing("E15: Unexpected assignment: %.*s");
    let op = match p.cur_token.kind {
        TokenKind::Assignment(op) => op,
        _ => AssignOp::Plain,
    };
    let node = p.new_node(NodeKind::Assignment(op));
    p.hl_token(match op {
        AssignOp::Plain => Group::PlainAssignment,
        AssignOp::Add => Group::AssignmentWithAddition,
        AssignOp::Subtract => Group::AssignmentWithSubtraction,
        AssignOp::Concat => Group::AssignmentWithConcatenation,
    });
    p.add_op_node(node);
    Flow::NextToken
}
