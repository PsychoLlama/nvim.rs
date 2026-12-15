#![forbid(unsafe_code)]

//! The API's types as the editor names them.
//!
//! The values -- `Object` and what it owns -- are the `nvim-apivalue`
//! crate's, re-exported here under the paths the tree has always used.
//! What is defined here is the editor's own: the handle aliases, an
//! error's kinds, and an RPC message's.

use super::Handle;
use crate::message::HlMessageChunk;

pub use apivalue::{
    ApiDict, Array, Boolean, DictBuilder, Integer, KeyValuePair, LuaRef, OBJECT_TYPE_ARRAY,
    OBJECT_TYPE_BOOLEAN, OBJECT_TYPE_BUFFER, OBJECT_TYPE_DICT, OBJECT_TYPE_FLOAT,
    OBJECT_TYPE_INTEGER, OBJECT_TYPE_LUA_REF, OBJECT_TYPE_NIL, OBJECT_TYPE_STRING,
    OBJECT_TYPE_TABPAGE, OBJECT_TYPE_WINDOW, Object, ObjectType,
};

#[derive(Debug)]
pub struct AdditionalDataBuilder {
    pub size: usize,
    pub capacity: usize,
    pub items: *mut ::core::ffi::c_char,
}
pub type BufferHandle = Handle;
pub type ErrorType = ::core::ffi::c_int;
/// What an [`Error`](super::Error) carries, and the one value that means it
/// carries nothing. Every module that reports an API error needs these.
pub const ERROR_TYPE_NONE: ErrorType = -1;
pub const ERROR_TYPE_EXCEPTION: ErrorType = 0;
pub const ERROR_TYPE_VALIDATION: ErrorType = 1;
pub type HLGroupID = Integer;
/// A message made of chunks, each with its own highlight, each owning its
/// text. Upstream's kvec of `HlMessageChunk`.
pub type HlMessage = Vec<HlMessageChunk>;
pub type MessageType = ::core::ffi::c_int;
pub(crate) const MESSAGE_TYPE_NOTIFICATION: MessageType = 2;
pub(crate) const MESSAGE_TYPE_REDRAW_EVENT: MessageType = 3;
pub(crate) const MESSAGE_TYPE_RESPONSE: MessageType = 1;
pub(crate) const MESSAGE_TYPE_REQUEST: MessageType = 0;
pub type TabpageHandle = Handle;
pub type WindowHandle = Handle;
