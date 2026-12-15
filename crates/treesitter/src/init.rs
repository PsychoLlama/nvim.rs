//! Registering the whole `vim._ts_*` surface on the main state.
//!
//! [`open`] builds the six metatables and sets the module
//! functions on the table on top. The two `*_language_version` functions
//! report the ABI range this build accepts.

#![deny(unsafe_op_in_unsafe_fn)]
// Unsafe perimeter: the `crates/treesitter/src/` row in docs/perimeter.md.
#![allow(unsafe_code)]

use core::ffi::c_int;

use crate::{HOST, Host};

use super::cursor::{
    Match, QUERY_CURSOR_METHODS, QUERY_MATCH_METHODS, QueryCursor, create_query_cursor,
};
use super::lang::{add_language, has_language, inspect_language, remove_language};
use super::node::NODE_METHODS;
use super::parser::{PARSER_METHODS, Parser, create_parser};
use super::query::{QUERY_METHODS, parse_query};
use super::tree::{TREE_METHODS, Tree};
use super::{
    Node, Query, TREE_SITTER_LANGUAGE_VERSION, TREE_SITTER_MIN_COMPATIBLE_LANGUAGE_VERSION,
    register_class, ts_set_allocator,
};
use luajit::lua_functions;
use luajit::stack::{Raise, Stack};

lua_functions! {
    /// The module functions, set on the `vim` table.
    enum TreesitterFunctions in TREESITTER_FUNCTIONS {
        0 => c"_create_ts_parser": create_parser,
        1 => c"_create_ts_querycursor": create_query_cursor,
        2 => c"_ts_add_language_from_object": add_language,
        3 => c"_ts_has_language": has_language,
        4 => c"_ts_remove_language": remove_language,
        5 => c"_ts_inspect_language": inspect_language,
        6 => c"_ts_parse_query": parse_query,
        7 => c"_ts_get_language_version": language_version,
        8 => c"_ts_get_minimum_language_version": minimum_language_version,
    }
}

/// `vim._ts_get_language_version()`.
fn language_version(stack: &mut Stack) -> Result<c_int, Raise> {
    stack.push_number(f64::from(TREE_SITTER_LANGUAGE_VERSION));
    Ok(1)
}

/// `vim._ts_get_minimum_language_version()`.
fn minimum_language_version(stack: &mut Stack) -> Result<c_int, Raise> {
    stack.push_number(f64::from(TREE_SITTER_MIN_COMPATIBLE_LANGUAGE_VERSION));
    Ok(1)
}

/// Register the metatables, route tree-sitter's allocations through the
/// editor's allocator, and set the module functions on the table on top.
pub fn open(stack: &mut Stack, host: &'static Host) {
    // Every state is opened with the one host.
    HOST.get_or_init(|| host);
    register_class::<Parser>(stack, PARSER_METHODS);
    register_class::<Tree>(stack, TREE_METHODS);
    register_class::<Node>(stack, NODE_METHODS);
    register_class::<Query>(stack, QUERY_METHODS);
    register_class::<QueryCursor>(stack, QUERY_CURSOR_METHODS);
    register_class::<Match>(stack, QUERY_MATCH_METHODS);
    // SAFETY: four functions with the C allocator's contracts, which
    // tree-sitter calls from here on.
    unsafe {
        ts_set_allocator(
            Some(host.malloc),
            Some(host.calloc),
            Some(host.realloc),
            Some(host.free),
        );
    }
    stack.register_functions(TREESITTER_FUNCTIONS);
}
