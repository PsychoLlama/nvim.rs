//! The tree-sitter binding: `vim._ts_*` and the parser, tree, node, query
//! and cursor userdata.
//!
//! The tree-sitter objects are C objects with C lifetimes, held by the
//! userdata ([`Parser`](parser::Parser), [`Tree`](tree::Tree), [`Query`],
//! [`QueryCursor`](cursor::QueryCursor)) whose `__gc`
//! deletes them; a node or a match is a plain value whose userdatum keeps
//! the tree it points into alive through its environment table. Every Lua
//! stack operation goes through the [`Stack`]; the unsafe code left here is
//! the calls into libtree-sitter and the reads of what it hands back.

#![deny(unsafe_op_in_unsafe_fn)]
// Unsafe perimeter: the `crates/treesitter/src/` row in docs/perimeter.md.
#![allow(unsafe_code)]

use core::ffi::{CStr, c_char, c_uint, c_void};

use std::collections::BTreeMap;
use std::sync::OnceLock;

use globalcell::GlobalCell;
use luajit::abi::lua_Integer;
use luajit::stack::{At, Function, Stack, Userdata};

mod cursor;
mod init;
mod lang;
mod logger;
mod node;
mod parser;
mod query;
mod ranges;
mod tree;

pub use self::init::open;
pub use self::parser::CHUNK_SIZE;
pub use self::query::query_parse_count;

/// The C allocator's four functions, as tree-sitter takes them.
pub type Malloc = unsafe extern "C" fn(usize) -> *mut c_void;
/// See [`Malloc`].
pub type Calloc = unsafe extern "C" fn(usize, usize) -> *mut c_void;
/// See [`Malloc`].
pub type Realloc = unsafe extern "C" fn(*mut c_void, usize) -> *mut c_void;
/// See [`Malloc`].
pub type Free = unsafe extern "C" fn(*mut c_void);

/// What the binding asks of the program it is linked into: where
/// tree-sitter's memory comes from, and the text of a buffer a parser is
/// pointed at by number.
#[derive(Debug)]
pub struct Host {
    /// The allocator tree-sitter uses from [`open`] on.
    pub malloc: Malloc,
    /// See [`Self::malloc`].
    pub calloc: Calloc,
    /// See [`Self::malloc`].
    pub realloc: Realloc,
    /// Frees what [`Self::malloc`] and its kin answered, tree-sitter's own
    /// answers among them.
    pub free: Free,
    /// Whether a buffer has this number.
    pub buffer_exists: fn(buffer: i32) -> bool,
    /// Up to [`CHUNK_SIZE`] bytes of buffer `buffer` from `column` of line
    /// `row` (both from zero) on, with the line break after the line's end
    /// when the chunk reaches it: how many bytes went into `chunk`. Zero
    /// ends the text -- past the last line, or the buffer is gone.
    pub read_buffer: fn(buffer: i32, row: u32, column: u32, chunk: &mut [u8; CHUNK_SIZE]) -> usize,
}

/// The host [`open`] was given.
static HOST: OnceLock<&'static Host> = OnceLock::new();

/// The host.
///
/// # Panics
/// Before [`open`]: nothing here is reachable from Lua until then.
fn host() -> &'static Host {
    HOST.get()
        .expect("the tree-sitter binding is opened before it is used")
}

/// Whether what the value at `at` points into is all still there: the
/// first `depth` of its environment's tree, query and cursor (see
/// [`cursor`]). The environment keeps them from the collector, but plain
/// Lua can call one's `__gc` by hand (`getmetatable(tree).__gc(tree)`),
/// which frees what a node or a match then reads.
fn owners_live(stack: &mut Stack, at: At, depth: core::ffi::c_int) -> bool {
    stack.push_environment(at);
    let env = stack.top();
    let mut live = true;
    for index in 1..=depth {
        stack.raw_get_index(env, index);
        live &= match index {
            1 => stack.is_live_userdata::<tree::Tree>(At::TOP),
            2 => stack.is_live_userdata::<Query>(At::TOP),
            _ => stack.is_live_userdata::<cursor::QueryCursor>(At::TOP),
        };
        stack.pop(1);
    }
    stack.pop(1);
    live
}
use self::node::Node;
use self::query::Query;

// Opaque C types: layout unknown here, only ever used behind a pointer.
#[repr(C)]
#[derive(Debug)]
pub struct TSLanguage {
    _data: [u8; 0],
    _marker: ::core::marker::PhantomData<(*mut u8, ::core::marker::PhantomPinned)>,
}
#[repr(C)]
#[derive(Debug)]
pub struct TSParser {
    _data: [u8; 0],
    _marker: ::core::marker::PhantomData<(*mut u8, ::core::marker::PhantomPinned)>,
}
#[repr(C)]
#[derive(Debug)]
pub struct TSTree {
    _data: [u8; 0],
    _marker: ::core::marker::PhantomData<(*mut u8, ::core::marker::PhantomPinned)>,
}
#[repr(C)]
#[derive(Debug)]
pub struct TSQuery {
    _data: [u8; 0],
    _marker: ::core::marker::PhantomData<(*mut u8, ::core::marker::PhantomPinned)>,
}
#[repr(C)]
#[derive(Debug)]
pub struct TSQueryCursor {
    _data: [u8; 0],
    _marker: ::core::marker::PhantomData<(*mut u8, ::core::marker::PhantomPinned)>,
}
// The parse entry points run the parser's logger, and the logger calls back
// into Lua (`logger_cb`): a Lua error raised there unwinds out through
// tree-sitter's frames, so these three are declared as able to unwind.
unsafe extern "C-unwind" {
    fn ts_parser_parse(
        self_0: *mut TSParser,
        old_tree: *const TSTree,
        input: TSInput,
    ) -> *mut TSTree;
    fn ts_parser_parse_with_options(
        self_0: *mut TSParser,
        old_tree: *const TSTree,
        input: TSInput,
        parse_options: TSParseOptions,
    ) -> *mut TSTree;
    fn ts_parser_parse_string(
        self_0: *mut TSParser,
        old_tree: *const TSTree,
        string: *const c_char,
        length: u32,
    ) -> *mut TSTree;
}
unsafe extern "C" {
    fn ts_parser_new() -> *mut TSParser;
    fn ts_parser_delete(self_0: *mut TSParser);
    fn ts_parser_language(self_0: *const TSParser) -> *const TSLanguage;
    fn ts_parser_set_language(self_0: *mut TSParser, language: *const TSLanguage) -> bool;
    fn ts_parser_set_included_ranges(
        self_0: *mut TSParser,
        ranges: *const TSRange,
        count: u32,
    ) -> bool;
    fn ts_parser_included_ranges(self_0: *const TSParser, count: *mut u32) -> *const TSRange;
    fn ts_parser_reset(self_0: *mut TSParser);
    fn ts_parser_set_logger(self_0: *mut TSParser, logger: TSLogger);
    fn ts_tree_copy(self_0: *const TSTree) -> *mut TSTree;
    fn ts_tree_delete(self_0: *mut TSTree);
    fn ts_tree_root_node(self_0: *const TSTree) -> TSNode;
    fn ts_tree_included_ranges(self_0: *const TSTree, length: *mut u32) -> *mut TSRange;
    fn ts_tree_edit(self_0: *mut TSTree, edit: *const TSInputEdit);
    fn ts_tree_get_changed_ranges(
        old_tree: *const TSTree,
        new_tree: *const TSTree,
        length: *mut u32,
    ) -> *mut TSRange;
    fn ts_node_type(self_0: TSNode) -> *const c_char;
    fn ts_node_symbol(self_0: TSNode) -> TSSymbol;
    fn ts_node_start_byte(self_0: TSNode) -> u32;
    fn ts_node_start_point(self_0: TSNode) -> TSPoint;
    fn ts_node_end_byte(self_0: TSNode) -> u32;
    fn ts_node_end_point(self_0: TSNode) -> TSPoint;
    fn ts_node_string(self_0: TSNode) -> *mut c_char;
    fn ts_node_is_null(self_0: TSNode) -> bool;
    fn ts_node_is_named(self_0: TSNode) -> bool;
    fn ts_node_is_missing(self_0: TSNode) -> bool;
    fn ts_node_is_extra(self_0: TSNode) -> bool;
    fn ts_node_has_changes(self_0: TSNode) -> bool;
    fn ts_node_has_error(self_0: TSNode) -> bool;
    fn ts_node_parent(self_0: TSNode) -> TSNode;
    fn ts_node_child_with_descendant(self_0: TSNode, descendant: TSNode) -> TSNode;
    fn ts_node_child(self_0: TSNode, child_index: u32) -> TSNode;
    fn ts_node_field_name_for_child(self_0: TSNode, child_index: u32) -> *const c_char;
    fn ts_node_child_count(self_0: TSNode) -> u32;
    fn ts_node_named_child(self_0: TSNode, child_index: u32) -> TSNode;
    fn ts_node_named_child_count(self_0: TSNode) -> u32;
    fn ts_node_next_sibling(self_0: TSNode) -> TSNode;
    fn ts_node_prev_sibling(self_0: TSNode) -> TSNode;
    fn ts_node_next_named_sibling(self_0: TSNode) -> TSNode;
    fn ts_node_prev_named_sibling(self_0: TSNode) -> TSNode;
    fn ts_node_descendant_for_point_range(self_0: TSNode, start: TSPoint, end: TSPoint) -> TSNode;
    fn ts_node_named_descendant_for_point_range(
        self_0: TSNode,
        start: TSPoint,
        end: TSPoint,
    ) -> TSNode;
    fn ts_node_eq(self_0: TSNode, other: TSNode) -> bool;
    fn ts_query_new(
        language: *const TSLanguage,
        source: *const c_char,
        source_len: u32,
        error_offset: *mut u32,
        error_type: *mut TSQueryError,
    ) -> *mut TSQuery;
    fn ts_query_delete(self_0: *mut TSQuery);
    fn ts_query_pattern_count(self_0: *const TSQuery) -> u32;
    fn ts_query_capture_count(self_0: *const TSQuery) -> u32;
    fn ts_query_predicates_for_pattern(
        self_0: *const TSQuery,
        pattern_index: u32,
        step_count: *mut u32,
    ) -> *const TSQueryPredicateStep;
    fn ts_query_capture_name_for_id(
        self_0: *const TSQuery,
        index: u32,
        length: *mut u32,
    ) -> *const c_char;
    fn ts_query_string_value_for_id(
        self_0: *const TSQuery,
        index: u32,
        length: *mut u32,
    ) -> *const c_char;
    fn ts_query_disable_capture(self_0: *mut TSQuery, name: *const c_char, length: u32);
    fn ts_query_disable_pattern(self_0: *mut TSQuery, pattern_index: u32);
    fn ts_query_cursor_new() -> *mut TSQueryCursor;
    fn ts_query_cursor_delete(self_0: *mut TSQueryCursor);
    fn ts_query_cursor_exec(self_0: *mut TSQueryCursor, query: *const TSQuery, node: TSNode);
    fn ts_query_cursor_set_match_limit(self_0: *mut TSQueryCursor, limit: u32);
    fn ts_query_cursor_set_point_range(
        self_0: *mut TSQueryCursor,
        start_point: TSPoint,
        end_point: TSPoint,
    ) -> bool;
    fn ts_query_cursor_next_match(self_0: *mut TSQueryCursor, match_0: *mut TSQueryMatch) -> bool;
    fn ts_query_cursor_remove_match(self_0: *mut TSQueryCursor, match_id: u32);
    fn ts_query_cursor_next_capture(
        self_0: *mut TSQueryCursor,
        match_0: *mut TSQueryMatch,
        capture_index: *mut u32,
    ) -> bool;
    fn ts_query_cursor_set_max_start_depth(self_0: *mut TSQueryCursor, max_start_depth: u32);
    fn ts_language_symbol_count(self_0: *const TSLanguage) -> u32;
    fn ts_language_state_count(self_0: *const TSLanguage) -> u32;
    fn ts_language_field_count(self_0: *const TSLanguage) -> u32;
    fn ts_language_field_name_for_id(self_0: *const TSLanguage, id: TSFieldId) -> *const c_char;
    fn ts_language_supertypes(self_0: *const TSLanguage, length: *mut u32) -> *const TSSymbol;
    fn ts_language_subtypes(
        self_0: *const TSLanguage,
        supertype: TSSymbol,
        length: *mut u32,
    ) -> *const TSSymbol;
    fn ts_language_symbol_name(self_0: *const TSLanguage, symbol: TSSymbol) -> *const c_char;
    fn ts_language_symbol_type(self_0: *const TSLanguage, symbol: TSSymbol) -> TSSymbolType;
    fn ts_language_abi_version(self_0: *const TSLanguage) -> u32;
    fn ts_language_metadata(self_0: *const TSLanguage) -> *const TSLanguageMetadata;
    fn ts_language_is_wasm(_: *const TSLanguage) -> bool;
    fn ts_set_allocator(
        new_malloc: Option<unsafe extern "C" fn(usize) -> *mut c_void>,
        new_calloc: Option<unsafe extern "C" fn(usize, usize) -> *mut c_void>,
        new_realloc: Option<unsafe extern "C" fn(*mut c_void, usize) -> *mut c_void>,
        new_free: Option<unsafe extern "C" fn(*mut c_void) -> ()>,
    );
}
pub type TSSymbol = u16;
pub type TSFieldId = u16;
pub type TSDecodeFunction = Option<unsafe extern "C" fn(*const u8, u32, *mut i32) -> u32>;
pub type TSInputEncoding = c_uint;
pub const INPUT_ENCODING_UTF8: TSInputEncoding = 0;
pub type TSSymbolType = c_uint;
pub const SYMBOL_TYPE_AUXILIARY: TSSymbolType = 3;
pub const SYMBOL_TYPE_ANONYMOUS: TSSymbolType = 1;
#[repr(C)]
#[derive(Debug)]
pub struct TSPoint {
    pub row: u32,
    pub column: u32,
}
#[repr(C)]
#[derive(Debug)]
pub struct TSRange {
    pub start_point: TSPoint,
    pub end_point: TSPoint,
    pub start_byte: u32,
    pub end_byte: u32,
}
#[repr(C)]
#[derive(Debug)]
pub struct TSInput {
    pub payload: *mut c_void,
    pub read: Option<unsafe extern "C" fn(*mut c_void, u32, TSPoint, *mut u32) -> *const c_char>,
    pub encoding: TSInputEncoding,
    pub decode: TSDecodeFunction,
}
#[repr(C)]
#[derive(Debug)]
pub struct TSParseState {
    pub payload: *mut c_void,
    pub current_byte_offset: u32,
    pub has_error: bool,
}
#[repr(C)]
#[derive(Debug)]
pub struct TSParseOptions {
    pub payload: *mut c_void,
    pub progress_callback: Option<unsafe extern "C" fn(*mut TSParseState) -> bool>,
}
pub type TSLogType = c_uint;
pub const LOG_TYPE_LEX: TSLogType = 1;
pub const LOG_TYPE_PARSE: TSLogType = 0;
#[repr(C)]
#[derive(Debug)]
pub struct TSLogger {
    pub payload: *mut c_void,
    pub log: Option<unsafe extern "C-unwind" fn(*mut c_void, TSLogType, *const c_char) -> ()>,
}
#[repr(C)]
#[derive(Debug)]
pub struct TSInputEdit {
    pub start_byte: u32,
    pub old_end_byte: u32,
    pub new_end_byte: u32,
    pub start_point: TSPoint,
    pub old_end_point: TSPoint,
    pub new_end_point: TSPoint,
}
#[derive(Copy, Clone, Debug)]
#[repr(C)]
pub struct TSNode {
    pub context: [u32; 4],
    pub id: *const c_void,
    pub tree: *const TSTree,
}
#[derive(Copy, Clone, Debug)]
#[repr(C)]
pub struct TSQueryCapture {
    pub node: TSNode,
    pub index: u32,
}
#[derive(Copy, Clone, Debug)]
#[repr(C)]
pub struct TSQueryMatch {
    pub id: u32,
    pub pattern_index: u16,
    pub capture_count: u16,
    pub captures: *const TSQueryCapture,
}
pub type TSQueryPredicateStepType = c_uint;
pub const STEP_TYPE_STRING: TSQueryPredicateStepType = 2;
pub const STEP_TYPE_CAPTURE: TSQueryPredicateStepType = 1;
pub const STEP_TYPE_DONE: TSQueryPredicateStepType = 0;
#[repr(C)]
#[derive(Debug)]
pub struct TSQueryPredicateStep {
    pub type_0: TSQueryPredicateStepType,
    pub value_id: u32,
}
pub type TSQueryError = c_uint;
pub const QUERY_ERROR_CAPTURE: TSQueryError = 4;
pub const QUERY_ERROR_FIELD: TSQueryError = 3;
pub const QUERY_ERROR_NODE_TYPE: TSQueryError = 2;
pub const QUERY_ERROR_NONE: TSQueryError = 0;
#[repr(C)]
#[derive(Debug)]
pub struct TSLanguageMetadata {
    pub major_version: u8,
    pub minor_version: u8,
    pub patch_version: u8,
}

pub const TREE_SITTER_LANGUAGE_VERSION: u32 = 15;
pub const TREE_SITTER_MIN_COMPATIBLE_LANGUAGE_VERSION: u32 = 13;

/// The loaded parsers, by language name (with its NUL). Asked, never walked.
static LANGUAGES: GlobalCell<BTreeMap<Box<[u8]>, *mut TSLanguage>> =
    GlobalCell::new(BTreeMap::new());

/// Register `T`'s metatable with `methods`, the metatable its own
/// `__index`, unless a state already has it; leaves the stack as it was.
fn register_class<T: Userdata>(stack: &mut Stack, methods: &[Function]) {
    if stack.new_userdata_metatable::<T>() {
        stack.register_functions(methods);
        stack.push_value(At::TOP);
        stack.set_field(At::from_top(2), c"__index");
    }
    stack.pop(1);
}

/// `(u32)n`, as C converts a `lua_Integer`: its low 32 bits.
fn wrap_u32(n: lua_Integer) -> u32 {
    u32::try_from(n & 0xFFFF_FFFF).expect("masked to 32 bits")
}

/// A tree-sitter count or offset as a Lua integer.
fn integer(n: u32) -> lua_Integer {
    lua_Integer::try_from(n).expect("a 64-bit lua_Integer holds any u32")
}

/// The bytes of a C string tree-sitter answered, up to its NUL; none for a
/// null pointer.
///
/// # Safety
/// `string` is null or NUL-terminated, and outlives `'a`.
unsafe fn c_bytes<'a>(string: *const c_char) -> &'a [u8] {
    if string.is_null() {
        return b"";
    }
    // SAFETY: the caller's NUL-terminated string.
    unsafe { CStr::from_ptr(string) }.to_bytes()
}

/// `lua_pushstring`: the C string tree-sitter answered, or nil for a null
/// pointer.
///
/// # Safety
/// As [`c_bytes`].
unsafe fn push_c_string(stack: &mut Stack, string: *const c_char) {
    if string.is_null() {
        stack.push_nil();
    } else {
        // SAFETY: the caller's NUL-terminated string.
        stack.push_bytes(unsafe { c_bytes(string) });
    }
}

/// `bytes` up to its first NUL: what a C string read out of a Lua string
/// sees.
fn until_nul(bytes: &[u8]) -> &[u8] {
    bytes.split(|&byte| byte == 0).next().unwrap_or(bytes)
}
