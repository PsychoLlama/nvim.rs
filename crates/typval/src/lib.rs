//! Vimscript's value model: the [`TypVal`] and the containers it holds
//! (lists, dictionaries, blobs, partials), their counted handles, locks,
//! copies and comparisons.
//!
//! What a value needs from the program it lives in -- messages, the user's
//! interrupt, function and Lua reference counts, variable-name rules -- it
//! asks a [`ValueHost`], which the program [`install`]s before it makes its
//! first value. Until then a quiet stand-in answers (nothing is reported,
//! nothing is interrupted): a crate's own tests run under it.

#![deny(unsafe_op_in_unsafe_fn)]
// A test holds a guard across the asserts that read it. The lint that ties
// a guard to its last use (`significant_drop_tightening`, Cargo.toml) checks
// the library code in the non-test pass, so it stands down where only tests
// are compiled with it.
#![cfg_attr(test, allow(clippy::significant_drop_tightening))]

use self::roots::{RootId, root_dict, root_list, unroot_dict, unroot_list};
use apivalue::luaref::NOREF as LUA_NOREF;
pub use apivalue::object::LuaRef;
use globalcell::GlobalCell;
use i18n::gettext;
pub use logmsg::Failed;

/// A Vimscript Float.
pub type Float = f64;

/// E16, which a range an index cannot satisfy reports.
pub static E_INVRANGE: &::core::ffi::CStr = c"E16: Invalid range";
/// E741, a locked value refusing a change.
pub static E_VALUE_IS_LOCKED: &::core::ffi::CStr = c"E741: Value is locked";
/// E741 naming the value.
pub static E_VALUE_IS_LOCKED_STR: &::core::ffi::CStr = c"E741: Value is locked: %.*s";
/// E742, a fixed value refusing a change.
pub static E_CANNOT_CHANGE_VALUE: &::core::ffi::CStr = c"E742: Cannot change value";
/// E742 naming the value.
pub static E_CANNOT_CHANGE_VALUE_OF_STR: &::core::ffi::CStr = c"E742: Cannot change value of %.*s";

// The crate's own tests run on the allocator its strings require
// (`memory::Malloc`): a `Vec` they adopt is freed with `free`.
#[cfg(test)]
#[global_allocator]
static TEST_GLOBAL: ::memory::Malloc = ::memory::Malloc;

mod depth;
mod narrow;
#[cfg(test)]
mod test_lock;
#[cfg(test)]
pub(crate) use self::test_lock::test_lock;

// The carve of the transpiled module; see each child's docs.
pub mod defs;
pub use self::defs::*;
mod host;
pub use self::host::host;
pub use self::host::{FuncPtr, Function, ValueHost, install, want_reads_released};
pub(crate) use self::host::{func_ref_name, func_unref_name, interrupted, lua_release};
mod access;
pub use self::access::*;
mod handle;
pub use self::handle::*;
mod edit;
pub use self::edit::ReadScope;
pub use self::edit::{Edit, Lent, Read};
mod frame;
pub use self::frame::CallFrame;
mod list;
pub use self::list::*;
mod listops;
pub use self::listops::*;
mod listrange;
pub use self::listrange::*;
mod watcher;
pub use self::watcher::*;
pub(crate) mod callback;
pub mod roots;
pub use self::callback::{callback_copy, callback_free, callback_put};
mod dict;
pub use self::dict::*;
mod dictitem;
pub use self::dictitem::*;
mod blob;
pub use self::blob::*;
mod partial;
pub use self::partial::*;
mod value;
pub use self::value::*;
mod check;
pub use self::check::*;
mod get;
pub use self::get::*;
mod release;
mod store;
pub use self::store::DictTab;
mod string;
/// The refcount an item that must never be freed carries.
pub const DO_NOT_FREE_CNT: ::core::ffi::c_int = 1073741823;
/// `DictItem::di_flags` bits: read-only, read-only in the sandbox, fixed
/// (cannot be deleted) and locked.
pub const DI_FLAGS_RO: u8 = 1;
pub const DI_FLAGS_RO_SBX: u8 = 2;
pub const DI_FLAGS_FIX: u8 = 4;
pub const DI_FLAGS_LOCK: u8 = 8;
/// Enough for any number this module formats, plus its NUL.
pub const NUMBUFLEN: usize = 65;
pub type DictListType = ::core::ffi::c_uint;
pub const DICT2_LIST_ITEMS: DictListType = 2;
pub const DICT2_LIST_VALUES: DictListType = 1;
pub const DICT2_LIST_KEYS: DictListType = 0;
pub const INT8_MIN: ::core::ffi::c_int = -128 as ::core::ffi::c_int;
pub const TV_TRANSLATE: ::core::ffi::c_ulong = u64::MAX;
/// The two `name_len` sentinels the `var_check_*` family accepts in place of
/// a real length: translate the name and measure it, or just measure it.
pub const TV_CSTRING: usize = usize::MAX - 1;
static E_VARIABLE_NESTED_TOO_DEEP_FOR_UNLOCK: &::core::ffi::CStr =
    c"E743: Variable nested too deep for (un)lock";
static E_USING_INVALID_VALUE_AS_STRING: &::core::ffi::CStr =
    c"E908: Using an invalid value as a String";
static E_STRING_REQUIRED_FOR_ARGUMENT_NR: &::core::ffi::CStr =
    c"E1174: String required for argument %d";
static E_NON_EMPTY_STRING_REQUIRED_FOR_ARGUMENT_NR: &::core::ffi::CStr =
    c"E1175: Non-empty string required for argument %d";
static E_DICT_REQUIRED_FOR_ARGUMENT_NR: &::core::ffi::CStr =
    c"E1206: Dictionary required for argument %d";
static E_NUMBER_REQUIRED_FOR_ARGUMENT_NR: &::core::ffi::CStr =
    c"E1210: Number required for argument %d";
static E_LIST_REQUIRED_FOR_ARGUMENT_NR: &::core::ffi::CStr =
    c"E1211: List required for argument %d";
static E_BOOL_REQUIRED_FOR_ARGUMENT_NR: &::core::ffi::CStr =
    c"E1212: Bool required for argument %d";
static E_FLOAT_OR_NUMBER_REQUIRED_FOR_ARGUMENT_NR: &::core::ffi::CStr =
    c"E1219: Float or Number required for argument %d";
static E_STRING_OR_NUMBER_REQUIRED_FOR_ARGUMENT_NR: &::core::ffi::CStr =
    c"E1220: String or Number required for argument %d";
static E_STRING_OR_LIST_REQUIRED_FOR_ARGUMENT_NR: &::core::ffi::CStr =
    c"E1222: String or List required for argument %d";
static E_LIST_OR_BLOB_REQUIRED_FOR_ARGUMENT_NR: &::core::ffi::CStr =
    c"E1226: List or Blob required for argument %d";
static E_BLOB_REQUIRED_FOR_ARGUMENT_NR: &::core::ffi::CStr =
    c"E1238: Blob required for argument %d";
static E_STRING_LIST_OR_BLOB_REQUIRED_FOR_ARGUMENT_NR: &::core::ffi::CStr =
    c"E1252: String, List or Blob required for argument %d";
static E_STRING_OR_FUNCTION_REQUIRED_FOR_ARGUMENT_NR: &::core::ffi::CStr =
    c"E1256: String or function required for argument %d";
static E_NON_NULL_DICT_REQUIRED_FOR_ARGUMENT_NR: &::core::ffi::CStr =
    c"E1297: Non-NULL Dictionary required for argument %d";
/// `TV_INITIAL_VALUE`: the `VAR_UNKNOWN` a `TypVal` is initialised to and
/// left as after being moved out of.  c2rust wrote the designated
/// initialiser out at every use site.
///
/// A `const` rather than the bare [`TypVal::Unknown`] because a repeated
/// array (`[TV_INITIAL_VALUE; 21]`, every argument frame in the interpreter)
/// needs a constant on its left, the element type not being `Copy`.
pub const TV_INITIAL_VALUE: TypVal = TypVal::Unknown;

pub static TV_IN_FREE_UNREF_ITEMS: GlobalCell<bool> = GlobalCell::new(false);
/// How many submatches a `\=` replacement expression is handed: `\0`
/// through `\9`.
pub const SL_SIZE: usize = 10;
static TV_EQUAL_RECURSE_LIMIT: GlobalCell<::core::ffi::c_int> = GlobalCell::new(0);
/// What a value that has no Number form is called when one is asked for,
/// by its kind. The empty entries are the kinds that do have one.
static NUM_ERRORS: [&::core::ffi::CStr; 11] = [
    c"E685: using an invalid value as a Number",
    c"",
    c"",
    c"E703: Using a Funcref as a Number",
    c"E745: Using a List as a Number",
    c"E728: Using a Dictionary as a Number",
    c"E805: Using a Float as a Number",
    c"",
    c"",
    c"E703: Using a Funcref as a Number",
    c"E974: Using a Blob as a Number",
];
/// [`NUM_ERRORS`] for a String.
static STR_ERRORS: [&::core::ffi::CStr; 11] = [
    E_USING_INVALID_VALUE_AS_STRING,
    c"",
    c"",
    c"E729: Using a Funcref as a String",
    c"E730: Using a List as a String",
    c"E731: Using a Dictionary as a String",
    c"",
    c"",
    c"",
    c"E729: Using a Funcref as a String",
    c"E976: Using a Blob as a String",
];
