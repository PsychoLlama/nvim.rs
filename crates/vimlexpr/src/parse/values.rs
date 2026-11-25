//! Token handlers for the leaves of the tree: registers, options,
//! environment variables, numbers, identifiers and quoted strings.
//!
//! Every one of them is only valid where a value is wanted; in operator
//! position they either report a missing operator or, for a plain identifier
//! with no scope, join the preceding identifier into a curly-braces name.

#![forbid(unsafe_code)]

use super::{Flow, Parser, Want};
use crate::ast::NodeKind;
use crate::highlight::Group;
use crate::number::Radix;
use crate::syntax::{OptionScope, VarScope};
use crate::token::{Intended, NumberValue, TokenKind};

/// `@a`.
pub(super) fn register(p: &mut Parser) -> Flow {
    if p.want == Want::Operator {
        // Register in operator position: e.g. @a @a
        return p.op_missing();
    }
    let name = match p.cur_token.kind {
        TokenKind::Register { name } => name,
        _ => None,
    };
    let node = p.new_node(NodeKind::Register { name });
    p.ast.set_slot(p.top_node_p, Some(node));
    p.want = Want::Operator;
    p.hl_token(Group::Register);
    Flow::NextToken
}

/// `&opt`, `&g:opt`, `&l:opt`.
pub(super) fn option(p: &mut Parser) -> Flow {
    if p.want == Want::Operator {
        return p.op_missing();
    }
    let at = p.cur_token.start.col;
    let (scope, ident) = match p.cur_token.kind {
        TokenKind::Option {
            scope,
            name_offset,
            name_len,
        } => (scope, p.line_slice(at + name_offset, name_len)),
        // `&`, or `&g:` with nothing after it: there is no name, so the
        // node points just past the sigil and its scope and spans nothing.
        TokenKind::Invalid {
            intended: Intended::Option { scope },
            ..
        } => {
            assert!(
                p.cur_token.len == 1
                    || p.cur_token.len == 3 && p.line_byte(at.wrapping_add(2)) == b':',
                "an option with no name is its sigil, or its sigil and scope"
            );
            (scope, p.line_slice(at.wrapping_add(p.cur_token.len), 0))
        }
        _ => unreachable!("an option token, or an invalid one meant as an option"),
    };
    let node = p.new_node(NodeKind::Option { scope, ident });
    p.ast.set_slot(p.top_node_p, Some(node));
    p.want = Want::Operator;
    p.hl_at(p.cur_token.start, 1, Group::OptionSigil);
    let scope_shift: usize = if scope == OptionScope::Unspecified {
        0
    } else {
        2
    };
    if scope_shift != 0 {
        p.hl_at(p.cur_token.start.shifted(1), 1, Group::OptionScope);
        p.hl_at(p.cur_token.start.shifted(2), 1, Group::OptionScopeDelimiter);
    }
    p.hl_at(
        p.cur_token.start.shifted(scope_shift.wrapping_add(1)),
        p.cur_token.len.wrapping_sub(scope_shift.wrapping_add(1)),
        Group::OptionName,
    );
    Flow::NextToken
}

/// `$VAR`.
pub(super) fn environment(p: &mut Parser) -> Flow {
    if p.want == Want::Operator {
        return p.op_missing();
    }
    let ident = p.line_slice(p.cur_token.start.col + 1, p.cur_token.len - 1);
    let node = p.new_node(NodeKind::Environment { ident });
    if ident.is_empty() {
        p.error("E15: Environment variable name missing");
    }
    p.ast.set_slot(p.top_node_p, Some(node));
    p.want = Want::Operator;
    p.hl_at(p.cur_token.start, 1, Group::EnvironmentSigil);
    p.hl_at(
        p.cur_token.start.shifted(1),
        p.cur_token.len.wrapping_sub(1),
        Group::EnvironmentName,
    );
    Flow::NextToken
}

/// An integer or float literal -- or a dictionary key, when it follows a dot.
pub(super) fn number(p: &mut Parser) -> Flow {
    if p.want != Want::Value {
        return p.op_missing();
    }
    let node = if p.node_is_key {
        let ident = p.line_slice(p.cur_token.start.col, p.cur_token.len);
        let node = p.new_node(NodeKind::PlainKey { ident });
        p.hl_token(Group::IdentifierKey);
        node
    } else {
        let TokenKind::Number {
            value,
            radix,
            prefix_len,
        } = p.cur_token.kind
        else {
            unreachable!("a number token is a number however it is read")
        };
        match value {
            NumberValue::Float(value) => {
                let node = p.new_node(NodeKind::Float(value));
                p.hl_token(Group::Float);
                node
            }
            NumberValue::Integer(value) => {
                let node = p.new_node(NodeKind::Integer(value));
                // Upstream's table of prefix lengths has no row for `0o`,
                // so all of such a literal is highlighted as its digits.
                let prefix_len = if radix == Radix::Octal && prefix_len == 2 {
                    0
                } else {
                    prefix_len
                };
                p.hl_at(p.cur_token.start, prefix_len, Group::NumberPrefix);
                p.hl_at(
                    p.cur_token.start.shifted(prefix_len),
                    p.cur_token.len.wrapping_sub(prefix_len),
                    Group::Number,
                );
                node
            }
        }
    };
    p.want = Want::Operator;
    p.ast.set_slot(p.top_node_p, Some(node));
    Flow::NextToken
}

/// A bare or scoped identifier: `name`, `g:name`, or a dictionary key.
pub(super) fn plain_identifier(p: &mut Parser) -> Flow {
    // An invalid token meant as an identifier has no scope.
    let scope = match p.cur_token.kind {
        TokenKind::Identifier { scope, .. } => scope,
        _ => VarScope::Missing,
    };
    if p.want == Want::Value {
        p.want = Want::Operator;
        let scope_shift: usize = if scope == VarScope::Missing { 0 } else { 2 };
        let ident = p.line_slice(
            p.cur_token.start.col + scope_shift,
            p.cur_token.len - scope_shift,
        );
        let node = p.new_node(if p.node_is_key {
            NodeKind::PlainKey { ident }
        } else {
            NodeKind::PlainIdentifier { scope, ident }
        });
        p.ast.set_slot(p.top_node_p, Some(node));
        if scope_shift != 0 {
            debug_assert!(!p.node_is_key, "a key has no scope");
            p.hl_at(p.cur_token.start, 1, Group::IdentifierScope);
            p.hl_at(
                p.cur_token.start.shifted(1),
                1,
                Group::IdentifierScopeDelimiter,
            );
        }
        p.hl_at(
            p.cur_token.start.shifted(scope_shift),
            p.cur_token.len.wrapping_sub(scope_shift),
            if p.node_is_key {
                Group::IdentifierKey
            } else {
                Group::IdentifierName
            },
        );
        return Flow::NextToken;
    }
    if scope != VarScope::Missing {
        return p.op_missing();
    }
    // Operator position: this may only be another part of a curly braces
    // name, and only under the conditions `open_complex_identifier` checks.
    let Some(slot) = p.open_complex_identifier() else {
        return p.op_missing();
    };
    let ident = p.line_slice(p.cur_token.start.col, p.cur_token.len);
    let node = p.new_node(NodeKind::PlainIdentifier { scope, ident });
    p.want = Want::Operator;
    p.ast.set_slot(slot, Some(node));
    p.hl_token(Group::IdentifierName);
    Flow::NextToken
}

/// A single- or double-quoted string literal.
pub(super) fn quoted_string(p: &mut Parser) -> Flow {
    let (is_double, closed) = match p.cur_token.kind {
        TokenKind::DoubleQuotedString { closed } => (true, closed),
        TokenKind::SingleQuotedString { closed } => (false, closed),
        _ => unreachable!("a string token is a string however it is read"),
    };
    if !closed {
        // It is weird, but Vim has two identical error messages with different
        // error numbers: "E114: Missing quote" and "E115: Missing quote".
        p.error(if is_double {
            "E114: Missing double quote: %.*s"
        } else {
            "E115: Missing single quote: %.*s"
        });
    }
    if p.want == Want::Operator {
        return p.op_missing();
    }
    let value = p.decode_quoted_string();
    let node = p.new_node(if is_double {
        NodeKind::DoubleQuotedString { value }
    } else {
        NodeKind::SingleQuotedString { value }
    });
    p.ast.set_slot(p.top_node_p, Some(node));
    p.want = Want::Operator;
    Flow::NextToken
}
