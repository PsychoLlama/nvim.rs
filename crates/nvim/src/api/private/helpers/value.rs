//! What the editor reads out of an `Object`: the API's own description,
//! a type's name, a boolean, a highlight group, a chunked message.
//!
//! The value itself -- what it owns, and how it is released and copied --
//! is the `nvim-apivalue` crate's.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::api::private::metadata::PACKED_API_METADATA;
use crate::api::private::validate::{err_bad_value, err_expected};
use crate::global_cell::GlobalCell;
use crate::highlight_group::{HLF_E, highlight_num_groups, syn_check_group};
use crate::message::HlMessageChunk;
use crate::msgpack_rpc::unpacker::unpack;
use crate::narrow::number_as_int;
use crate::types::api::{OBJECT_TYPE_BUFFER, OBJECT_TYPE_TABPAGE, OBJECT_TYPE_WINDOW};
use crate::types::{
    ApiString, Array, Error, HlMessage, OBJECT_TYPE_ARRAY, OBJECT_TYPE_BOOLEAN, OBJECT_TYPE_DICT,
    OBJECT_TYPE_FLOAT, OBJECT_TYPE_INTEGER, OBJECT_TYPE_LUA_REF, OBJECT_TYPE_NIL,
    OBJECT_TYPE_STRING, Object, ObjectType,
};
use core::ffi::{CStr, c_int};

// -- Metadata --------------------------------------------------------------

/// The API description, as the `nvim_get_api_info` reply carries it.
/// Unpacked from the blob on first use and then shared.
///
/// The answer is a copy: the tree is a dictionary of a few hundred entries
/// and the caller owns whatever it is given, so handing out the shared one
/// would mean handing out something it must not free.
pub(crate) fn api_metadata() -> Object {
    static METADATA: GlobalCell<Object> = GlobalCell::new(Object::Nil);
    if METADATA.with(Object::is_nil) {
        let unpacked = unpack(PACKED_API_METADATA);
        if !unpacked.as_ref().is_ok_and(|o| o.as_dict().is_some()) {
            std::process::abort();
        }
        METADATA.set(unpacked.expect("the check above accepted a Dict"));
    }
    METADATA.with(Object::clone)
}

/// [`api_metadata`] still packed, for a caller that is going to forward it
/// over the wire unchanged.
pub(crate) fn api_metadata_raw() -> ApiString {
    ApiString::from_bytes(PACKED_API_METADATA)
}

// -- Object conversion -----------------------------------------------------

/// The name of `t` as the API's documentation and error messages spell it.
pub(crate) fn api_typename(t: ObjectType) -> &'static CStr {
    match t {
        OBJECT_TYPE_NIL => c"nil",
        OBJECT_TYPE_BOOLEAN => c"Boolean",
        OBJECT_TYPE_INTEGER => c"Integer",
        OBJECT_TYPE_FLOAT => c"Float",
        OBJECT_TYPE_STRING => c"String",
        OBJECT_TYPE_ARRAY => c"Array",
        OBJECT_TYPE_DICT => c"Dict",
        OBJECT_TYPE_LUA_REF => c"Function",
        OBJECT_TYPE_BUFFER => c"Buffer",
        OBJECT_TYPE_WINDOW => c"Window",
        OBJECT_TYPE_TABPAGE => c"Tabpage",
        _ => unreachable!("an ObjectType is one of the nine above, not {t}"),
    }
}

/// `obj` as a boolean. An integer is true when nonzero and nil takes
/// `nil_value`; anything else refuses, naming `what`.
pub(crate) fn api_object_to_bool(
    obj: &Object,
    what: &CStr,
    nil_value: bool,
) -> Result<bool, Error> {
    if let Some(on) = obj.as_boolean() {
        return Ok(on);
    }
    if let Some(number) = obj.as_integer() {
        return Ok(number != 0);
    }
    if obj.is_nil() {
        return Ok(nil_value);
    }
    Err(err_expected(what, c"boolean", None))
}

/// `obj` as a highlight group id, defining the group if it was named and does
/// not exist yet. Zero for the empty name and for an id out of range.
pub(crate) fn object_to_hl_id(obj: &Object, what: &CStr) -> Result<c_int, Error> {
    if let Some(str) = obj.as_string() {
        if str.is_empty() {
            return Ok(0);
        }
        return Ok(syn_check_group(str.as_bytes()));
    }
    if let Some(number) = obj.as_integer() {
        let known = highlight_num_groups();
        let id = number_as_int(number);
        return Ok(if (1..=known).contains(&id) { id } else { 0 });
    }
    Err(err_bad_value(c"hl_group", what))
}

/// Parse `[[text, hl], …]` — the shape `nvim_echo` and friends take — into
/// `hl_msg`, refusing at the first bad chunk. What it managed to push before
/// refusing stays in `hl_msg`, which the caller owns and frees either way.
pub(crate) fn parse_hl_msg(
    hl_msg: &mut HlMessage,
    chunks: &Array,
    is_err: bool,
) -> Result<(), Error> {
    for item in chunks {
        let Some(chunk) = item.as_array() else {
            let (want, got) = (api_typename(OBJECT_TYPE_ARRAY), api_typename(item.kind()));
            return Err(err_expected(c"chunk", want, Some(got)));
        };
        let head = (1..=2).contains(&chunk.len()).then(|| &chunk[0]);
        let Some(text) = head.and_then(Object::as_string) else {
            return Err(Error::validation(
                c"Invalid chunk: expected Array with 1 or 2 Strings",
            ));
        };
        let text = text.clone();
        let hl_id = if chunk.len() == 2 {
            object_to_hl_id(&chunk[1], c"text highlight")?
        } else if is_err {
            HLF_E
        } else {
            0
        };
        hl_msg.push(HlMessageChunk { text, hl_id });
    }
    Ok(())
}
