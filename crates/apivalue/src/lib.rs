//! The Nvim API's values, and their encoding on the wire.
//!
//! Everything an `nvim_*` function takes or answers is an [`Object`]: nil,
//! a boolean, an integer, a float, a [string](ApiString), an [`Array`], a
//! [dictionary](ApiDict), a buffer, window or tabpage handle, or a
//! reference to a Lua value. A value owns its whole tree and releases it
//! when it drops.
//!
//! - [`object`], [`string`], [`key`]: the values themselves.
//! - [`builders`]: [`Object`]'s constructors, and the fixed-capacity
//!   [`ArrayBuf`] and [`DictBuf`].
//! - [`pack`]: an object as msgpack, into a [`PackerBuffer`] whose owner
//!   says where full blocks go.
//! - [`unpack`](mod@unpack): msgpack as an object -- [`unpack()`] for a
//!   value that is all there, [`BodyWalk`] for a stream.
//! - [`luaref`]: what the host does for the one kind of value this crate
//!   cannot own by itself.
//!
//! The msgpack-RPC *session* -- which request a response answers, which
//! handler a method names -- is not here: the envelope is `nvim-msgpack`'s
//! and the dispatch is the editor's.

pub mod builders;
pub mod key;
pub mod luaref;
pub mod object;
pub mod pack;
pub mod string;
pub mod unpack;

pub use builders::{ArrayBuf, DictBuf};
pub use key::DictKey;
pub use luaref::LuaRefs;
pub use object::{
    ApiDict, Array, Boolean, DictBuilder, Float, Integer, KeyValuePair, LuaRef, OBJECT_TYPE_ARRAY,
    OBJECT_TYPE_BOOLEAN, OBJECT_TYPE_BUFFER, OBJECT_TYPE_DICT, OBJECT_TYPE_FLOAT,
    OBJECT_TYPE_INTEGER, OBJECT_TYPE_LUA_REF, OBJECT_TYPE_NIL, OBJECT_TYPE_STRING,
    OBJECT_TYPE_TABPAGE, OBJECT_TYPE_WINDOW, Object, ObjectType,
};
pub use pack::PackerBuffer;
pub use string::ApiString;
pub use unpack::{BodyWalk, Building, UnpackError, unpack};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::{mpack_object, pack_to_bytes};

    /// A value of every kind the wire carries, nested both ways.
    fn sample() -> Object {
        let mut dict = DictBuilder::with_capacity(3);
        dict.insert("short", Object::integer(-7));
        dict.insert(
            "a key too long to sit in the pair itself",
            Object::float(1.5),
        );
        dict.insert("handles", {
            Object::array(vec![
                Object::buffer(3),
                Object::window(1000),
                Object::tabpage(2),
            ])
        });
        Object::array(vec![
            Object::Nil,
            Object::boolean(true),
            Object::integer(i64::MIN),
            Object::literal("text"),
            Object::string(ApiString::from_bytes(&[b'x'; 300])),
            Object::array(Vec::new()),
            Object::dict(dict),
        ])
    }

    #[test]
    fn a_packed_value_unpacks_to_itself() {
        let mut value = sample();
        let bytes = pack_to_bytes::<()>(|packer| mpack_object(&mut value, packer));
        let back = unpack(&bytes).expect("what the packer wrote is msgpack");
        assert_eq!(format!("{back:?}"), format!("{:?}", sample()));
    }

    #[test]
    fn a_truncated_value_is_incomplete_and_a_longer_one_trails() {
        let mut value = sample();
        let mut bytes = pack_to_bytes::<()>(|packer| mpack_object(&mut value, packer));
        assert_eq!(
            unpack(&bytes[..bytes.len() - 1]).err(),
            Some(UnpackError::Incomplete)
        );
        bytes.push(0xc0);
        assert_eq!(unpack(&bytes).err(), Some(UnpackError::Trailing));
        assert_eq!(unpack(&[0xc1]).err(), Some(UnpackError::Invalid));
    }

    #[test]
    fn a_deep_tree_drops_without_recursing() {
        let mut value = Object::Nil;
        for _ in 0..200_000 {
            value = Object::array(vec![value]);
        }
        drop(value);
    }

    #[test]
    fn a_lua_reference_is_a_number_without_a_host() {
        // No host is installed in this process: the reference copies as it
        // stands, drops without a release, and packs as its hint.
        let mut value = Object::luaref(41);
        assert_eq!(value.clone().into_luaref(), Some(41));
        let bytes = pack_to_bytes::<()>(|packer| mpack_object(&mut value, packer));
        assert_eq!(
            unpack(&bytes).ok().and_then(Object::into_string),
            Some(ApiString::from("<Lua 41>"))
        );
        assert_eq!(value.as_luaref(), Some(luaref::NOREF));
    }
}
