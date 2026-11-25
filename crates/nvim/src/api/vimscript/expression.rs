//! `nvim_parse_expression()`: an expression as an AST.
//!
//! The parser's whole output rendered as data: the length consumed, the error
//! if the parse failed, the highlight chunks when `hl` is set, and the AST
//! itself -- walked iteratively with an explicit stack rather than recursively,
//! because an expression nests arbitrarily deep.
//!
//! Every container here is sized *exactly* before it is filled: `arena_dict`
//! and `arena_array` take a capacity and the pushes must add up to it, which
//! is what [`node_dict_size`] is for and what the assertions at the two exits
//! check.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use super::*;
use crate::api_error;
use crate::message_fmt::msg_bytes;
use crate::narrow::len_as_integer;
use crate::types::DictBuilder;
use core::ffi::{CStr, c_int, c_uint};

pub fn nvim_parse_expression(
    expr: ApiString,
    flags: ApiString,
    hl: Boolean,
) -> Result<ApiDict, Error> {
    let pflags = parse_flags(&flags)?;

    // One line; a null string is no line at all, as a null `data` ended
    // upstream's reader before it began.
    let line = [expr.as_bytes()];
    let mut input = Input::from_lines(if expr.is_null() { &[] } else { &line });
    if hl {
        input = input.with_highlights();
    }
    let east = viml::parse(&mut input, pflags);

    // "len" and "ast", plus "error" and "highlight" when they apply.
    let ret_size = 2 + size_t::from(east.error().is_some()) + size_t::from(hl);
    let mut ret = DictBuilder::with_capacity(ret_size);
    // A multi-line expression stops at the end of the first line.
    let end = input.position();
    let consumed = if end.line == 1 { expr.len() } else { end.col };
    ret.insert(c"len", Object::integer(len_as_integer(consumed)));

    if let Some(err) = east.error() {
        let mut err_dict = DictBuilder::with_capacity(2);
        let message = viml::error_message(err);
        let arg = err.arg.map_or(ApiString::NULL, ApiString::from_bytes);
        err_dict.insert(
            c"message",
            Object::string(ApiString::from_bytes(message.as_bytes())),
        );
        err_dict.insert(c"arg", Object::string(arg));
        ret.insert(c"error", Object::dict(err_dict));
    }

    if hl {
        let colors = input.take_highlights();
        let mut hl_arr = Vec::with_capacity(colors.len());
        for chunk in &colors {
            let chunk_arr = vec![
                Object::integer(len_as_integer(chunk.start.line)),
                Object::integer(len_as_integer(chunk.start.col)),
                Object::integer(len_as_integer(chunk.end_col)),
                name(chunk.name()),
            ];
            hl_arr.push(Object::array(chunk_arr));
        }
        ret.insert(c"highlight", Object::array(hl_arr));
    }

    ret.insert(c"ast", convert_ast(&east));
    debug_assert!(ret.len() == ret.capacity(), "ret.len() == ret.capacity()");
    Ok(ret.into())
}

/// One of the parser's names, as a string object.
fn name(name: &'static str) -> Object {
    Object::string(ApiString::from_bytes(name.as_bytes()))
}

/// The `flags` argument as [`ParseFlags`], or which character was not one.
fn parse_flags(flags: &ApiString) -> Result<ParseFlags, Error> {
    let mut pflags = ParseFlags::NONE;
    for &ch in flags.as_bytes() {
        match ch {
            b'm' => pflags |= ParseFlags::MULTI,
            b'E' => pflags |= ParseFlags::DISALLOW_EOC,
            b'l' => pflags |= ParseFlags::PARSE_LET,
            // A NUL has no `%c` spelling worth printing.
            0 => {
                let code = c_uint::from(ch);
                return Err(api_error!(
                    ERROR_TYPE_VALIDATION,
                    "Invalid flag: '\\0' ({code})"
                ));
            }
            _ => {
                // The C prints the flag as a `char`'s `%u`.
                let code = c_int::from(ch.cast_signed()).cast_unsigned();
                let shown = msg_bytes(core::slice::from_ref(&ch));
                return Err(api_error!(
                    ERROR_TYPE_VALIDATION,
                    "Invalid flag: '{shown}' ({code})"
                ));
            }
        }
    }
    Ok(pflags)
}

/// The tree rendered as nested dictionaries, `nil` for an empty parse.
///
/// Iterative, because an expression nests as deep as the input says: each
/// node is entered once, its children rendered first, and its dictionary
/// built when it is left from the rendered children on top of `done`.
fn convert_ast(east: &Ast<'_>) -> Object {
    #[derive(Debug)]
    enum Step {
        Enter(NodeId),
        Leave(NodeId),
    }
    let Some(root) = east.root() else {
        return Object::Nil;
    };
    let mut steps = vec![Step::Enter(root)];
    let mut done: Vec<Object> = Vec::new();
    while let Some(step) = steps.pop() {
        match step {
            Step::Enter(id) => {
                steps.push(Step::Leave(id));
                // Pushed last to first, so the first child is rendered first.
                let children: Vec<NodeId> = east.children(id).collect();
                steps.extend(children.into_iter().rev().map(Step::Enter));
            }
            Step::Leave(id) => {
                let node = east.node(id);
                let mut ret_node = DictBuilder::with_capacity(node_dict_size(node));
                let num_children = east.children(id).count();
                if num_children != 0 {
                    let children = done.split_off(done.len() - num_children);
                    let mut children_array = Vec::with_capacity(num_children);
                    for child in children {
                        children_array.push(child);
                    }
                    ret_node.insert(c"children", Object::array(children_array));
                }
                finish_node(node, &mut ret_node);
                debug_assert!(
                    ret_node.len() == ret_node.capacity(),
                    "the node dictionary was sized for exactly the keys it holds"
                );
                done.push(Object::dict(ret_node));
            }
        }
    }
    debug_assert!(done.len() == 1, "the walk renders the root last");
    done.pop().unwrap_or(Object::Nil)
}

/// How many pairs [`finish_node`] will put in a node's dictionary. The three
/// every node gets are "type", "start" and "len".
fn node_dict_size(node: &Node<'_>) -> size_t {
    let own = match node.kind {
        // scope and ident.
        NodeKind::Option { .. } | NodeKind::PlainIdentifier { .. } => 2,
        // cmp_type, ccs_strategy and invert.
        NodeKind::Comparison { .. } => 3,
        NodeKind::PlainKey { .. }
        | NodeKind::Environment { .. }
        | NodeKind::Register { .. }
        | NodeKind::Integer(_)
        | NodeKind::Float(_)
        | NodeKind::DoubleQuotedString { .. }
        | NodeKind::SingleQuotedString { .. }
        | NodeKind::Assignment(_) => 1,
        _ => 0,
    };
    3 + size_t::from(node.first_child().is_some()) + own
}

/// The pairs a node contributes once its children have been rendered: the
/// three every node has, then whatever its own kind carries. `ret_node`
/// was sized by [`node_dict_size`].
fn finish_node(node: &Node<'_>, ret_node: &mut DictBuilder) {
    let put = |dict: &mut DictBuilder, key: &'static CStr, value: Object| {
        dict.insert(key, value);
    };
    let bytes = |value: &[u8]| Object::string(ApiString::from_bytes(value));
    // A scope is reported as its letter's code, and as zero when there is
    // none.
    let letter = |letter: Option<u8>| Object::integer(Integer::from(letter.unwrap_or(0)));

    put(ret_node, c"type", name(node.kind.name()));

    let start_array = vec![
        Object::integer(len_as_integer(node.start.line)),
        Object::integer(len_as_integer(node.start.col)),
    ];
    put(ret_node, c"start", Object::array(start_array));
    put(ret_node, c"len", Object::integer(len_as_integer(node.len)));

    match &node.kind {
        NodeKind::DoubleQuotedString { value } | NodeKind::SingleQuotedString { value } => {
            // An unterminated or empty literal may have no body at all.
            let str = value
                .as_deref()
                .map_or(Object::string(ApiString::NULL), bytes);
            put(ret_node, c"svalue", str);
        }
        NodeKind::Option { scope, ident } => {
            put(ret_node, c"scope", letter(scope.letter()));
            put(ret_node, c"ident", bytes(ident));
        }
        NodeKind::PlainIdentifier { scope, ident } => {
            put(ret_node, c"scope", letter(scope.letter()));
            put(ret_node, c"ident", bytes(ident));
        }
        NodeKind::PlainKey { ident } | NodeKind::Environment { ident } => {
            put(ret_node, c"ident", bytes(ident));
        }
        NodeKind::Register { name } => {
            // A lone `@` names no register, which is -1 on the wire.
            let name = name.map_or(-1, Integer::from);
            put(ret_node, c"name", Object::integer(name));
        }
        NodeKind::Comparison { op, case, invert } => {
            put(ret_node, c"cmp_type", name(op.name()));
            put(ret_node, c"ccs_strategy", name(case.name()));
            put(ret_node, c"invert", Object::boolean(*invert));
        }
        NodeKind::Float(value) => {
            put(ret_node, c"fvalue", Object::float(*value));
        }
        NodeKind::Integer(value) => {
            // The lexer's value is unsigned; the wire's is not.
            let value = Integer::try_from(*value).unwrap_or(Integer::MAX);
            put(ret_node, c"ivalue", Object::integer(value));
        }
        NodeKind::Assignment(op) => {
            // Plain "=" has no augmentation: a null string rather than a
            // name.
            let augmentation = match op {
                AssignOp::Plain => Object::string(ApiString::NULL),
                op => name(op.name()),
            };
            put(ret_node, c"augmentation", augmentation);
        }
        _ => {}
    }
}
