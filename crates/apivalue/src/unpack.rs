//! Deserialisation of API objects from msgpack.
//!
//! [`BodyWalk`] is the codec's tree walk ([`Parser`]) building owned
//! [`Object`]s as the tokens arrive: each node of the walk holds the object
//! it is building, and hands it to its parent when it is complete. A caller
//! that streams feeds a `Parser<Building>` of its own; [`unpack`] is the
//! walk over a value that is all there.

use core::ffi::CStr;

use msgpack::{Kind, Node, Parser, Stop, Token};

use crate::key::DictKey;
use crate::object::{ApiDict, Integer, KeyValuePair, Object};
use crate::pack::{EXT_BUFFER, EXT_TABPAGE, EXT_WINDOW};
use crate::string::ApiString;

/// The most bytes an extension object's payload may take before it is
/// rejected: a msgpack uint is at most a tag plus eight bytes.
const EXT_PAYLOAD_MAX: usize = 9;

/// How many elements a container header may reserve room for up front.
/// The length is the peer's word, so a header claiming four billion items
/// grows its vector as the items arrive instead of asking for it all at once.
const RESERVE_MAX: usize = 1 << 16;

/// Why [`unpack`] refused its input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnpackError {
    /// The value nests deeper than the walk goes.
    TooDeep,
    /// The bytes end inside the value.
    Incomplete,
    /// The bytes are not msgpack.
    Invalid,
    /// There are bytes left after the value.
    Trailing,
}

impl UnpackError {
    /// The refusal as the API words it.
    pub const fn message(self) -> &'static CStr {
        match self {
            UnpackError::TooDeep => c"object was too deep to unpack",
            UnpackError::Incomplete => c"incomplete msgpack string",
            UnpackError::Invalid => c"invalid msgpack string",
            UnpackError::Trailing => c"trailing data in msgpack string",
        }
    }
}

impl core::fmt::Display for UnpackError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.message().to_string_lossy())
    }
}

impl core::error::Error for UnpackError {}

/// Decodes one complete msgpack value.
///
/// Unlike the streaming path this needs the whole value up front; anything
/// left over is an error rather than the start of the next message.
pub fn unpack(data: &[u8]) -> Result<Object, UnpackError> {
    let mut parser = Parser::<Building>::new();
    let mut value = Object::Nil;
    let mut rest = data;
    let result = parser.parse(&mut rest, &mut BodyWalk::new(&mut value));

    Err(match result {
        Err(Stop::Full) => UnpackError::TooDeep,
        Err(Stop::Pending) => UnpackError::Incomplete,
        Err(Stop::Invalid) => UnpackError::Invalid,
        Ok(()) if !rest.is_empty() => UnpackError::Trailing,
        Ok(()) | Err(Stop::Stopped) => return Ok(value),
    })
}

/// The `Object` a scalar token stands for, or `None` when the token opens a
/// container, a payload or a chunk instead.
///
/// Pure: a token is a value.
#[inline]
pub fn scalar_object(token: Token) -> Option<Object> {
    Some(match token {
        Token::Nil => Object::Nil,
        Token::Bool(value) => Object::Boolean(value),
        Token::Int(_) | Token::Uint(_) => {
            Object::Integer(unpack_integer_token(token).expect("token is an integer"))
        }
        Token::Float(value) => Object::Float(value),
        _ => return None,
    })
}

/// What a node of the body walk is building.
#[derive(Default, Debug)]
pub enum Building {
    /// Nothing: a chunk, which writes into its parent, or a scalar, which
    /// was handed to its parent the moment it was read.
    #[default]
    Nothing,
    /// A finished value on its way to its parent.
    Value(Object),
    /// An array being filled, frozen into an [`Array`](crate::Array) when it is done.
    Array(Vec<Object>),
    /// A map being filled, frozen into an [`ApiDict`] when it is done.
    Dict(Vec<KeyValuePair>),
    /// A `str` or `bin` that is a map's key short enough to sit in the
    /// key itself, collected straight into one.
    Key(DictKey),
    /// A longer key's bytes so far. Collected apart because its length is
    /// the peer's claim, which must not size the key before the bytes
    /// arrive.
    LongKey(Vec<u8>),
    /// A string value's bytes so far.
    Text(Vec<u8>),
    /// An extension object: its payload so far, and the value it decodes
    /// to — nil until the last chunk lands, or for good once it overflows.
    /// Boxed: it is rare, and every node would otherwise carry its payload.
    Ext(Box<ExtPayload>),
}

/// An extension object being assembled; see [`Building::Ext`].
#[derive(Debug)]
pub struct ExtPayload {
    bytes: [u8; EXT_PAYLOAD_MAX],
    value: Object,
}

/// The body walk: every node builds its object in its own `data` and hands
/// it to its parent on the way out; the root's lands in `result`. A scalar
/// is handed over on the way in, as it is complete the moment it is read.
#[derive(Debug)]
pub struct BodyWalk<'a> {
    result: &'a mut Object,
}

impl<'a> BodyWalk<'a> {
    /// A walk whose root value lands in `result`.
    pub const fn new(result: &'a mut Object) -> Self {
        Self { result }
    }

    /// Hand a finished value to `parent`, or make it the result when there
    /// is none. `is_key` says that the parent is a map expecting a key.
    #[inline]
    fn store(&mut self, parent: Option<&mut Node<Building>>, value: Building, is_key: bool) {
        let Some(parent) = parent else {
            if let Some(value) = finished(value) {
                *self.result = value;
            }
            return;
        };
        match &mut parent.data {
            Building::Array(items) => {
                items.push(finished(value).unwrap_or(Object::Nil));
            }
            Building::Dict(entries) => {
                if is_key {
                    // Only a string can be a key; anything else leaves the
                    // entry's key empty, as it always has.
                    let key = match value {
                        Building::Key(key) => key,
                        Building::LongKey(bytes) => DictKey::new(&bytes),
                        _ => DictKey::EMPTY,
                    };
                    entries.push(KeyValuePair {
                        key,
                        value: Object::Nil,
                    });
                } else if let Some(entry) = entries.last_mut() {
                    entry.value = finished(value).unwrap_or(Object::Nil);
                }
            }
            // A blob's only children are its chunks, which wrote themselves
            // in on the way down.
            _ => {}
        }
    }
}

impl msgpack::Decode<Building> for BodyWalk<'_> {
    #[inline]
    fn enter(&mut self, token: Token, parents: &mut [Node<Building>], chunk: &[u8]) -> Building {
        let parent = parents.last_mut();
        // Whether the parent is a map that is about to be handed a key: on
        // the way in, before the pop has flipped its phase.
        let is_key = parent
            .as_ref()
            .is_some_and(|parent| parent.kind() == Kind::Map && !parent.key_visited);
        if let Some(object) = scalar_object(token) {
            self.store(parent, Building::Value(object), is_key);
            return Building::Nothing;
        }
        let len = token.count().unwrap_or(0) as usize;
        match token.kind() {
            // A key goes straight into its slot's own storage; a value
            // collects into a string the API will hand out terminated.
            // The length is the peer's claim, and the bytes may still be on
            // their way: reserve no more than a step of it up front.
            Kind::Bin | Kind::Str if is_key && len <= DictKey::INLINE_MAX => {
                Building::Key(DictKey::zeroed(len))
            }
            Kind::Bin | Kind::Str if is_key => {
                Building::LongKey(Vec::with_capacity(len.min(RESERVE_MAX)))
            }
            // One more than the payload: the terminator the string ends in.
            Kind::Bin | Kind::Str => Building::Text(Vec::with_capacity(len.min(RESERVE_MAX) + 1)),
            Kind::Ext => Building::Ext(Box::new(ExtPayload {
                bytes: [0; EXT_PAYLOAD_MAX],
                value: Object::Nil,
            })),
            Kind::Array => Building::Array(Vec::with_capacity(len.min(RESERVE_MAX))),
            Kind::Map => Building::Dict(Vec::with_capacity(len.min(RESERVE_MAX))),
            Kind::Chunk => {
                copy_chunk(parent.expect("a chunk always has a parent"), chunk);
                Building::Nothing
            }
            _ => Building::Nothing,
        }
    }

    #[inline]
    fn exit(&mut self, node: Node<Building>, parents: &mut [Node<Building>]) {
        if matches!(node.data, Building::Nothing) {
            return;
        }
        let parent = parents.last_mut();
        // The pop has already flipped the phase: a map that now expects a
        // value has just been handed its key.
        let is_key = parent.as_ref().is_some_and(|parent| parent.key_visited);
        self.store(parent, node.data, is_key);
    }
}

/// The object a completed node built, if it built one.
#[inline]
fn finished(data: Building) -> Option<Object> {
    match data {
        Building::Value(value) => Some(value),
        // Free when the header told the truth: the vector was sized to it.
        Building::Array(items) => Some(Object::array(items)),
        Building::Dict(entries) => Some(Object::dict(ApiDict::from(entries))),
        Building::Ext(ext) => Some(ext.value),
        Building::Text(text) => Some(Object::string(ApiString::from_vec(text))),
        Building::Key(_) | Building::LongKey(_) | Building::Nothing => None,
    }
}

/// Copies one chunk into whatever its parent is collecting.
///
/// A string or blob appends to its bytes; an extension accumulates into its
/// fixed payload buffer and becomes a handle once the last chunk lands. A
/// payload longer than [`EXT_PAYLOAD_MAX`] decodes as nil rather than
/// failing the message.
#[inline]
fn copy_chunk(parent: &mut Node<Building>, chunk: &[u8]) {
    let pos = parent.pos;
    let total = parent.token.body_len() as usize;
    let ext_type = match parent.token {
        Token::Ext { ty, .. } => ty,
        _ => 0,
    };
    match &mut parent.data {
        Building::Text(text) => text.extend_from_slice(chunk),
        Building::Key(key) => key.bytes_mut()[pos..pos + chunk.len()].copy_from_slice(chunk),
        Building::LongKey(bytes) => bytes.extend_from_slice(chunk),
        Building::Ext(ext) => {
            if pos + chunk.len() > EXT_PAYLOAD_MAX {
                ext.value = Object::Nil;
                return;
            }
            ext.bytes[pos..pos + chunk.len()].copy_from_slice(chunk);
            if pos + chunk.len() >= total {
                ext.value = ext_object(&ext.bytes[..total], ext_type);
            }
        }
        _ => unreachable!("a chunk's parent is a string, a blob or an extension"),
    }
}

/// Turns a complete extension payload into the handle it stands for.
///
/// Only the three handle types are recognised; anything else — including a
/// payload that is not a plain unsigned integer — decodes as nil rather than
/// failing the message.
#[inline]
fn ext_object(payload: &[u8], ext_type: u8) -> Object {
    let Ok((Token::Uint(handle), _)) = msgpack::decode(payload) else {
        return Object::Nil;
    };
    let handle = handle.cast_signed();
    match i8::try_from(ext_type) {
        Ok(EXT_BUFFER) => Object::Buffer(handle),
        Ok(EXT_WINDOW) => Object::Window(handle),
        Ok(EXT_TABPAGE) => Object::Tabpage(handle),
        _ => Object::Nil,
    }
}

/// The value of an integer token, whichever sign it was encoded with.
#[inline]
pub fn unpack_integer_token(token: Token) -> Option<Integer> {
    match token {
        // One past `i64::MAX` wraps, as it always has here.
        Token::Uint(value) => Some(value.cast_signed()),
        Token::Int(value) => Some(value),
        _ => None,
    }
}
